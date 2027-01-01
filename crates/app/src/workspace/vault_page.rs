//! Encrypted Vault page: create, register, select, and unlock RustyArke vaults.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use arke_core::vault::{UnlockedVault, VaultEntry, VaultEntryKind, VaultError, Zeroizing};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    MouseButton, MouseDownEvent, Pixels, Point, Render, RenderImage, ScrollEvent, Window,
    div, img, prelude::*, px, svg,
};

use super::Workspace;
use crate::assets::Icon;
use crate::settings::{RegisteredVault, SettingsStore};
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

#[derive(Default)]
struct PendingMoveToVault(Vec<PathBuf>);

impl gpui::Global for PendingMoveToVault {}

#[derive(Clone)]
struct ActivityItem {
    label: String,
    at: Instant,
}

#[derive(Default)]
struct VaultSession {
    selected: usize,
    unlocked: Option<Arc<UnlockedVault>>,
    unlocked_name: Option<String>,
    nav_stack: Vec<(String, String)>,
    last_activity: Option<Instant>,
    auto_lock_gen: u64,
    auto_lock_paused: bool,
    paused_remaining: Option<Duration>,
    extra_time: Duration,
    failed_attempts: HashMap<PathBuf, (u32, Instant)>,
    activity: Vec<ActivityItem>,
}

impl gpui::Global for VaultSession {}

fn format_countdown(d: Duration) -> String {
    let total = d.as_secs();
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn remaining_auto_lock(s: &VaultSession, default_mins: u32) -> Option<Duration> {
    if s.auto_lock_paused {
        return s.paused_remaining;
    }
    if default_mins == 0 && s.extra_time.is_zero() {
        return None;
    }
    let last_act = s.last_activity.unwrap_or_else(Instant::now);
    let total = Duration::from_secs(u64::from(default_mins) * 60) + s.extra_time;
    Some(total.saturating_sub(last_act.elapsed()))
}

fn clone_session(s: &VaultSession) -> VaultSession {
    VaultSession {
        selected: s.selected,
        unlocked: s.unlocked.clone(),
        unlocked_name: s.unlocked_name.clone(),
        nav_stack: s.nav_stack.clone(),
        last_activity: s.last_activity,
        auto_lock_gen: s.auto_lock_gen,
        auto_lock_paused: s.auto_lock_paused,
        paused_remaining: s.paused_remaining,
        extra_time: s.extra_time,
        failed_attempts: s.failed_attempts.clone(),
        activity: s.activity.clone(),
    }
}

fn record_session_activity(cx: &mut App, label: impl Into<String>) {
    let mut session = cx
        .try_global::<VaultSession>()
        .map_or_else(VaultSession::default, clone_session);
    session.activity.insert(
        0,
        ActivityItem {
            label: label.into(),
            at: Instant::now(),
        },
    );
    session.activity.truncate(8);
    cx.set_global(session);
}

fn format_ago(at: Instant) -> String {
    let secs = at.elapsed().as_secs();
    if secs < 10 {
        "Just now".to_owned()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else {
        format!("{} hr ago", secs / 3600)
    }
}

fn start_global_auto_lock_ticker(cx: &mut App, epoch: u64) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let keep_going = cx.update(|cx| {
                let Some(s) = cx.try_global::<VaultSession>() else {
                    return false;
                };
                if s.auto_lock_gen != epoch {
                    return false;
                }
                let Some(unlocked) = s.unlocked.clone() else {
                    return false;
                };
                let mins = SettingsStore::try_global(cx)
                    .and_then(|st| {
                        st.read(cx)
                            .settings
                            .vaults
                            .iter()
                            .find(|v| v.path == unlocked.root())
                            .map(|v| v.auto_lock_minutes)
                    })
                    .unwrap_or(15);
                if !s.auto_lock_paused {
                    if let Some(rem) = remaining_auto_lock(s, mins) {
                        if rem.is_zero() {
                            let mut next = clone_session(s);
                            next.unlocked = None;
                            next.unlocked_name = None;
                            next.nav_stack.clear();
                            next.last_activity = None;
                            next.auto_lock_gen = s.auto_lock_gen.wrapping_add(1);
                            next.auto_lock_paused = false;
                            next.paused_remaining = None;
                            next.extra_time = Duration::ZERO;
                            next.activity.insert(
                                0,
                                ActivityItem {
                                    label: "Vault auto-locked".to_owned(),
                                    at: Instant::now(),
                                },
                            );
                            next.activity.truncate(8);
                            cx.set_global(next);
                            for handle in cx.windows() {
                                if let Some(root) = handle.downcast::<Workspace>() {
                                    let _ = root.update(cx, |ws, _, cx| {
                                        if let Some(page) = &ws.pages.vault {
                                            page.view.update(cx, VaultView::sync_from_session);
                                        }
                                    });
                                }
                            }
                            return false;
                        }
                    }
                }
                for handle in cx.windows() {
                    if let Some(root) = handle.downcast::<Workspace>() {
                        let _ = root.update(cx, |ws, _, cx| {
                            if let Some(page) = &ws.pages.vault {
                                page.view.update(cx, |_, cx| cx.notify());
                            }
                        });
                    }
                }
                true
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// Queues ordinary files/folders to be moved into a vault and opens the Vault page.
pub(crate) fn queue_move_to_vault(paths: Vec<PathBuf>, cx: &mut App) {
    cx.set_global(PendingMoveToVault(paths));
    for handle in cx.windows() {
        if let Some(root) = handle.downcast::<Workspace>() {
            let _ = root.update(cx, |ws, window, cx| {
                ws.open_vault(false, window, cx);
                if let Some(page) = &ws.pages.vault {
                    page.view.update(cx, VaultView::consume_pending_move);
                }
            });
            break;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    ListUnlock,
    Create,
    AddExisting,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserView {
    List,
    GridSmall,
    GridMedium,
    GridLarge,
}

impl BrowserView {
    fn zoom_in(self) -> Self {
        match self {
            Self::List => Self::GridSmall,
            Self::GridSmall => Self::GridMedium,
            Self::GridMedium | Self::GridLarge => Self::GridLarge,
        }
    }

    fn zoom_out(self) -> Self {
        match self {
            Self::List | Self::GridSmall => Self::List,
            Self::GridMedium => Self::GridSmall,
            Self::GridLarge => Self::GridMedium,
        }
    }
}

enum PreviewState {
    Loading {
        id: String,
        name: String,
    },
    Image {
        id: String,
        name: String,
        size: u64,
        dims: (u32, u32),
        image: Arc<RenderImage>,
    },
    Text {
        id: String,
        name: String,
        size: u64,
        content: String,
        truncated: bool,
    },
    Unsupported {
        id: String,
        name: String,
        size: u64,
        reason: String,
    },
    Error {
        id: String,
        name: String,
        message: String,
    },
}

const PREVIEW_MAX_BYTES: u64 = 25 * 1024 * 1024;
const PREVIEW_MAX_TEXT_CHARS: usize = 64 * 1024;

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
}

fn is_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "md"
            | "markdown"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "csv"
            | "log"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "rs"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "py"
            | "html"
            | "htm"
            | "css"
            | "sql"
            | "sh"
            | "ps1"
            | "bat"
            | "cmd"
            | "c"
            | "h"
            | "cpp"
            | "go"
            | "java"
    )
}

pub(super) struct VaultPage {
    view: Entity<VaultView>,
    pub(super) owner: super::pages::Owner,
}

pub(crate) struct VaultView {
    mode: Mode,
    selected: usize,
    unlocked: Option<Arc<UnlockedVault>>,
    unlocked_name: Option<String>,
    unlocked_entries: Vec<VaultEntry>,
    nav_stack: Vec<(String, String)>,
    selected_entry_id: Option<String>,
    browser_view: BrowserView,
    preview_open: bool,
    preview: Option<PreviewState>,
    context_menu: Option<(String, Point<Pixels>)>,
    show_settings: bool,
    extend_menu_open: bool,
    new_folder_open: bool,
    rename_entry_id: Option<String>,
    active_ops: usize,
    pending_lock: bool,
    relocate_cancel: Option<Arc<AtomicBool>>,
    pending_move: Vec<PathBuf>,
    move_picker_open: bool,
    move_out_open: bool,
    transfer_cancel: Option<Arc<AtomicBool>>,
    status_msg: Option<String>,
    last_activity: Instant,
    auto_lock_gen: u64,
    failed_attempts: HashMap<PathBuf, (u32, Instant)>,
    busy: bool,
    error: Option<String>,
    name_input: Entity<TextInput>,
    path_input: Entity<TextInput>,
    pass_input: Entity<TextInput>,
    confirm_input: Entity<TextInput>,
    cur_pass_input: Entity<TextInput>,
    new_pass_input: Entity<TextInput>,
    new_pass_confirm_input: Entity<TextInput>,
    existing_name_input: Entity<TextInput>,
    existing_path_input: Entity<TextInput>,
    new_folder_input: Entity<TextInput>,
    rename_input: Entity<TextInput>,
    settings_name_input: Entity<TextInput>,
    relocate_dest_input: Entity<TextInput>,
    export_dest_input: Entity<TextInput>,
    search_input: Entity<TextInput>,
    focus: FocusHandle,
}

impl VaultView {
    fn new(cx: &mut Context<Self>) -> Self {
        let has_vaults = !SettingsStore::global(cx)
            .read(cx)
            .settings
            .vaults
            .is_empty();
        let default_root = default_vault_parent().join("My Vault");
        let name_input = cx.new(|cx| {
            let mut input = TextInput::new("Vault name (e.g. My Vault)", cx);
            input.set_text("My Vault", cx);
            input
        });
        let path_input = cx.new(|cx| {
            let mut input = TextInput::new("Storage folder path", cx);
            input.set_text(&default_root.display().to_string(), cx);
            input
        });
        let pass_input = cx.new(|cx| {
            let mut input = TextInput::new("Password (at least 12 characters)", cx);
            input.set_masked(true, cx);
            input
        });
        let confirm_input = cx.new(|cx| {
            let mut input = TextInput::new("Confirm password", cx);
            input.set_masked(true, cx);
            input
        });
        let cur_pass_input = cx.new(|cx| {
            let mut input = TextInput::new("Current password", cx);
            input.set_masked(true, cx);
            input
        });
        let new_pass_input = cx.new(|cx| {
            let mut input = TextInput::new("New password (at least 12 characters)", cx);
            input.set_masked(true, cx);
            input
        });
        let new_pass_confirm_input = cx.new(|cx| {
            let mut input = TextInput::new("Confirm new password", cx);
            input.set_masked(true, cx);
            input
        });
        let existing_name_input = cx.new(|cx| TextInput::new("Vault name", cx));
        let existing_path_input = cx.new(|cx| TextInput::new("Existing vault folder path", cx));
        let new_folder_input = cx.new(|cx| TextInput::new("New folder name", cx));
        let rename_input = cx.new(|cx| TextInput::new("New name", cx));
        let restored = cx.try_global::<VaultSession>().map(|s| {
            (
                s.selected,
                s.unlocked.clone(),
                s.unlocked_name.clone(),
                s.nav_stack.clone(),
                s.last_activity,
                s.auto_lock_gen,
                s.failed_attempts.clone(),
            )
        });
        let (selected, unlocked, unlocked_name, nav_stack, last_activity, auto_lock_gen, failed_attempts) =
            restored.unwrap_or((0, None, None, Vec::new(), None, 0, HashMap::new()));
        let mut settings_name_init = String::new();
        if let Some(name) = &unlocked_name {
            settings_name_init = name.clone();
        }
        let settings_name_input = cx.new(|cx| {
            let mut input = TextInput::new("Vault display name", cx);
            if !settings_name_init.is_empty() {
                input.set_text(&settings_name_init, cx);
            }
            input
        });
        let relocate_dest_input =
            cx.new(|cx| TextInput::new("Destination folder path (must not exist yet)", cx));
        let default_export = default_export_parent();
        let export_dest_input = cx.new(|cx| {
            let mut input = TextInput::new("Destination folder for restored items", cx);
            input.set_text(&default_export.display().to_string(), cx);
            input
        });
        let search_input = cx.new(|cx| TextInput::new("Filter files…", cx));
        cx.observe(&search_input, |_, _, cx| cx.notify()).detach();
        let initial_pending = cx
            .try_global::<PendingMoveToVault>()
            .map_or_else(Vec::new, |g| g.0.clone());
        if !initial_pending.is_empty() {
            cx.set_global(PendingMoveToVault(Vec::new()));
        }

        cx.subscribe(&pass_input, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Confirm) && this.unlocked.is_none() {
                match this.mode {
                    Mode::ListUnlock => this.start_unlock(cx),
                    Mode::Create => this.start_create(cx),
                    Mode::AddExisting => {}
                }
            }
        })
        .detach();
        cx.subscribe(&confirm_input, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Confirm)
                && this.unlocked.is_none()
                && this.mode == Mode::Create
            {
                this.start_create(cx);
            }
        })
        .detach();
        cx.subscribe(
            &new_pass_confirm_input,
            |this: &mut Self, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Confirm) && this.unlocked.is_some() {
                    this.start_change_password(cx);
                }
            },
        )
        .detach();

        let has_initial_pending = !initial_pending.is_empty();
        let mut view = Self {
            mode: if has_vaults || unlocked.is_some() {
                Mode::ListUnlock
            } else {
                Mode::Create
            },
            selected,
            unlocked,
            unlocked_name,
            unlocked_entries: Vec::new(),
            nav_stack,
            selected_entry_id: None,
            browser_view: BrowserView::List,
            preview_open: true,
            preview: None,
            context_menu: None,
            show_settings: false,
            extend_menu_open: false,
            new_folder_open: false,
            rename_entry_id: None,
            active_ops: 0,
            pending_lock: false,
            relocate_cancel: None,
            pending_move: initial_pending,
            move_picker_open: has_initial_pending,
            move_out_open: false,
            transfer_cancel: None,
            status_msg: None,
            last_activity: last_activity.unwrap_or_else(Instant::now),
            auto_lock_gen,
            failed_attempts,
            busy: false,
            error: None,
            name_input,
            path_input,
            pass_input,
            confirm_input,
            cur_pass_input,
            new_pass_input,
            new_pass_confirm_input,
            existing_name_input,
            existing_path_input,
            new_folder_input,
            rename_input,
            settings_name_input,
            relocate_dest_input,
            export_dest_input,
            search_input,
            focus: cx.focus_handle(),
        };
        if view.unlocked.is_some() {
            view.refresh_entries();
            view.touch_activity();
            view.persist_session(cx);
        }
        view
    }

    fn persist_session(&self, cx: &mut App) {
        let prev = cx.try_global::<VaultSession>();
        let activity = prev.map_or_else(Vec::new, |s| s.activity.clone());
        let auto_lock_paused = prev.is_some_and(|s| s.auto_lock_paused);
        let paused_remaining = prev.and_then(|s| s.paused_remaining);
        let extra_time = prev.map_or(Duration::ZERO, |s| s.extra_time);
        cx.set_global(VaultSession {
            selected: self.selected,
            unlocked: self.unlocked.clone(),
            unlocked_name: self.unlocked_name.clone(),
            nav_stack: self.nav_stack.clone(),
            last_activity: self.unlocked.as_ref().map(|_| self.last_activity),
            auto_lock_gen: self.auto_lock_gen,
            auto_lock_paused,
            paused_remaining,
            extra_time,
            failed_attempts: self.failed_attempts.clone(),
            activity,
        });
    }

    fn toggle_pause_auto_lock(&mut self, cx: &mut Context<Self>) {
        let default_mins = self
            .current_vault_setting(cx)
            .map_or(15, |v| v.auto_lock_minutes);
        let Some(mut next) = cx.try_global::<VaultSession>().map(clone_session) else {
            return;
        };
        if next.auto_lock_paused {
            // Resume from saved remaining time
            next.auto_lock_paused = false;
            if let Some(rem) = next.paused_remaining.take() {
                let base = Duration::from_secs(u64::from(default_mins) * 60);
                next.extra_time = rem.saturating_sub(base);
                let elapsed_needed = base.saturating_sub(rem);
                self.last_activity = Instant::now() - elapsed_needed;
                next.last_activity = Some(self.last_activity);
            }
            cx.set_global(next);
            record_session_activity(cx, "Auto-lock resumed");
        } else {
            let rem = remaining_auto_lock(&next, default_mins);
            next.auto_lock_paused = true;
            next.paused_remaining = rem;
            cx.set_global(next);
            record_session_activity(cx, "Auto-lock paused");
        }
        cx.notify();
    }

    fn extend_auto_lock(&mut self, add: Duration, cx: &mut Context<Self>) {
        let default_mins = self
            .current_vault_setting(cx)
            .map_or(15, |v| v.auto_lock_minutes);
        let Some(mut next) = cx.try_global::<VaultSession>().map(clone_session) else {
            return;
        };
        if next.auto_lock_paused {
            let cur = next.paused_remaining.unwrap_or(Duration::ZERO);
            next.paused_remaining = Some(cur + add);
        } else {
            if default_mins == 0 && next.extra_time.is_zero() {
                self.last_activity = Instant::now();
                next.last_activity = Some(self.last_activity);
            }
            next.extra_time += add;
        }
        let mins = add.as_secs() / 60;
        self.extend_menu_open = false;
        self.status_msg = Some(format!(
            "Auto-lock extended by {mins}m (temporary for this session)."
        ));
        cx.set_global(next);
        record_session_activity(cx, format!("Auto-lock extended by {mins}m"));
        cx.notify();
    }

    fn sync_from_session(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = cx.try_global::<VaultSession>() {
            if s.unlocked.is_none() && self.unlocked.is_some() {
                self.unlocked = None;
                self.unlocked_name = None;
                self.unlocked_entries.clear();
                self.nav_stack.clear();
                self.selected_entry_id = None;
                self.preview = None;
                self.context_menu = None;
                self.show_settings = false;
                self.status_msg = Some("Vault locked after idle timeout.".to_owned());
                cx.notify();
            }
        }
    }

    fn consume_pending_move(&mut self, cx: &mut Context<Self>) {
        if let Some(g) = cx.try_global::<PendingMoveToVault>()
            && !g.0.is_empty()
        {
            self.pending_move = g.0.clone();
            self.move_picker_open = true;
            cx.set_global(PendingMoveToVault(Vec::new()));
            self.error = None;
            cx.notify();
        }
    }

    fn touch_activity(&mut self) {
        self.last_activity = Instant::now();
    }

    fn current_parent_id(&self) -> Option<&str> {
        self.nav_stack.last().map(|(id, _)| id.as_str())
    }

    fn refresh_entries(&mut self) {
        let Some(vault) = &self.unlocked else {
            self.unlocked_entries.clear();
            return;
        };
        match vault.list_dir(self.current_parent_id()) {
            Ok(entries) => {
                self.unlocked_entries = entries;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(friendly_error(&err));
            }
        }
    }

    fn enter_unlocked(&mut self, vault: UnlockedVault, name: String, cx: &mut Context<Self>) {
        self.unlocked = Some(Arc::new(vault));
        self.unlocked_name = Some(name.clone());
        self.nav_stack.clear();
        self.selected_entry_id = None;
        self.show_settings = false;
        self.new_folder_open = false;
        self.rename_entry_id = None;
        self.pending_lock = false;
        self.status_msg = None;
        self.error = None;
        self.touch_activity();
        self.settings_name_input
            .update(cx, |i, cx| i.set_text(&name, cx));
        self.refresh_entries();
        self.start_auto_lock_ticker(cx);
        self.persist_session(cx);
        if let Some(mut s) = cx.try_global::<VaultSession>().map(clone_session) {
            s.auto_lock_paused = false;
            s.paused_remaining = None;
            s.extra_time = Duration::ZERO;
            cx.set_global(s);
        }
        record_session_activity(cx, format!("Unlocked \"{}\"", name));
        if !self.pending_move.is_empty() && !self.move_picker_open {
            self.start_move_into_vault(cx);
        }
    }

    fn start_auto_lock_ticker(&mut self, cx: &mut Context<Self>) {
        self.auto_lock_gen = self.auto_lock_gen.wrapping_add(1);
        let epoch = self.auto_lock_gen;
        self.persist_session(cx);
        start_global_auto_lock_ticker(cx, epoch);
    }

    fn current_vault_setting(&self, cx: &App) -> Option<RegisteredVault> {
        let store = SettingsStore::try_global(cx)?;
        let vaults = &store.read(cx).settings.vaults;
        if let Some(unlocked) = &self.unlocked {
            vaults.iter().find(|v| v.path == unlocked.root()).cloned()
        } else {
            vaults.get(self.selected).cloned()
        }
    }

    fn clear_passwords(&mut self, cx: &mut Context<Self>) {
        self.pass_input.update(cx, |i, cx| i.set_text("", cx));
        self.confirm_input.update(cx, |i, cx| i.set_text("", cx));
        self.cur_pass_input.update(cx, |i, cx| i.set_text("", cx));
        self.new_pass_input.update(cx, |i, cx| i.set_text("", cx));
        self.new_pass_confirm_input
            .update(cx, |i, cx| i.set_text("", cx));
    }

    fn remaining_cooldown(&self, path: &PathBuf) -> Option<Duration> {
        let &(_, allowed_at) = self.failed_attempts.get(path)?;
        let now = Instant::now();
        if allowed_at > now {
            Some(allowed_at.duration_since(now))
        } else {
            None
        }
    }

    fn record_auth_failure(&mut self, path: PathBuf, cx: &mut Context<Self>) -> Duration {
        let entry = self
            .failed_attempts
            .entry(path)
            .or_insert((0, Instant::now()));
        entry.0 = entry.0.saturating_add(1);
        let cooldown = backoff_duration(entry.0);
        entry.1 = Instant::now() + cooldown;
        if !cooldown.is_zero() {
            let wait = cooldown;
            cx.spawn(async move |this, cx| {
                let mut left = wait.as_secs().max(1);
                while left > 0 {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    left = left.saturating_sub(1);
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
        }
        cooldown
    }

    fn request_lock(&mut self, cx: &mut Context<Self>) {
        if self.active_ops > 0 {
            self.pending_lock = true;
            self.status_msg = Some(
                "Waiting for active vault operation to reach a safe boundary before locking…"
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        self.lock(cx);
    }

    fn lock(&mut self, cx: &mut Context<Self>) {
        let prev_name = self.unlocked_name.clone();
        self.unlocked = None;
        self.unlocked_name = None;
        self.unlocked_entries.clear();
        self.nav_stack.clear();
        self.selected_entry_id = None;
        self.preview = None;
        self.context_menu = None;
        self.new_folder_open = false;
        self.rename_entry_id = None;
        self.pending_lock = false;
        self.auto_lock_gen = self.auto_lock_gen.wrapping_add(1);
        self.extend_menu_open = false;
        self.error = None;
        self.clear_passwords(cx);
        self.persist_session(cx);
        if let Some(mut s) = cx.try_global::<VaultSession>().map(clone_session) {
            s.auto_lock_paused = false;
            s.paused_remaining = None;
            s.extra_time = Duration::ZERO;
            cx.set_global(s);
        }
        if let Some(name) = prev_name {
            record_session_activity(cx, format!("Locked \"{}\"", name));
        }
        cx.notify();
    }

    fn start_create(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name_input.read(cx).text().trim().to_owned();
        let path_str = self.path_input.read(cx).text().trim().to_owned();
        let pass = self.pass_input.read(cx).text().as_bytes().to_vec();
        let confirm = self.confirm_input.read(cx).text().as_bytes().to_vec();

        if name.is_empty() {
            self.error = Some("Enter a vault name.".to_owned());
            cx.notify();
            return;
        }
        if path_str.is_empty() {
            self.error = Some("Enter a storage folder path.".to_owned());
            cx.notify();
            return;
        }
        if pass.len() < 12 {
            self.error = Some("Password must be at least 12 characters.".to_owned());
            cx.notify();
            return;
        }
        if pass != confirm {
            self.error = Some("Passwords do not match.".to_owned());
            cx.notify();
            return;
        }

        let path = PathBuf::from(path_str);
        self.busy = true;
        self.error = None;
        self.clear_passwords(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let mut pw = Zeroizing::new(pass);
            let res = cx
                .background_executor()
                .spawn(async move { arke_core::vault::create(&path, &mut pw) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match res {
                    Ok(vault) => {
                        let reg = RegisteredVault {
                            name: name.clone(),
                            path: vault.root().to_path_buf(),
                            auto_lock_minutes: 15,
                            lock_on_win_lock: true,
                            lock_on_exit: true,
                        };
                        SettingsStore::global(cx).update(cx, |s, cx| {
                            s.update(
                                |st| {
                                    if !st.vaults.iter().any(|v| v.path == reg.path) {
                                        st.vaults.push(reg);
                                    }
                                },
                                cx,
                            );
                        });
                        view.selected = SettingsStore::global(cx)
                            .read(cx)
                            .settings
                            .vaults
                            .len()
                            .saturating_sub(1);
                        view.mode = Mode::ListUnlock;
                        view.enter_unlocked(vault, name, cx);
                    }
                    Err(err) => {
                        view.error = Some(friendly_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_unlock(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let vaults = SettingsStore::global(cx).read(cx).settings.vaults.clone();
        let Some(target) = vaults.get(self.selected).cloned() else {
            self.error = Some("Select a vault to unlock.".to_owned());
            cx.notify();
            return;
        };
        if let Some(rem) = self.remaining_cooldown(&target.path) {
            let secs = rem.as_secs().max(1);
            self.error = Some(format!(
                "Too many failed attempts. Wait {secs}s before trying again."
            ));
            cx.notify();
            return;
        }
        let pass = self.pass_input.read(cx).text().as_bytes().to_vec();
        if pass.is_empty() {
            self.error = Some("Enter the vault password.".to_owned());
            cx.notify();
            return;
        }

        self.busy = true;
        self.error = None;
        self.clear_passwords(cx);
        cx.notify();

        let path = target.path.clone();
        let path_for_result = path.clone();
        let name = target.name;
        cx.spawn(async move |this, cx| {
            let mut pw = Zeroizing::new(pass);
            let res = cx
                .background_executor()
                .spawn(async move { arke_core::vault::unlock(&path, &mut pw) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match res {
                    Ok(vault) => {
                        view.failed_attempts.remove(&path_for_result);
                        view.enter_unlocked(vault, name, cx);
                    }
                    Err(err) => {
                        if matches!(err, VaultError::Authentication) {
                            let cooldown = view.record_auth_failure(path_for_result, cx);
                            if cooldown.is_zero() {
                                view.error = Some(friendly_error(&err));
                            } else {
                                view.error = Some(format!(
                                    "Incorrect password. Try again in {}s.",
                                    cooldown.as_secs()
                                ));
                            }
                        } else {
                            view.error = Some(friendly_error(&err));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_existing(&mut self, cx: &mut Context<Self>) {
        let name = self.existing_name_input.read(cx).text().trim().to_owned();
        let path_str = self.existing_path_input.read(cx).text().trim().to_owned();
        if path_str.is_empty() {
            self.error = Some("Enter the folder path of an existing vault.".to_owned());
            cx.notify();
            return;
        }
        let path = PathBuf::from(path_str);
        if !arke_core::vault::is_vault(&path) {
            self.error =
                Some("That folder does not contain a valid RustyArke vault header.".to_owned());
            cx.notify();
            return;
        }
        let label = if name.is_empty() {
            path.file_name()
                .map_or_else(|| "Vault".to_owned(), |n| n.to_string_lossy().into_owned())
        } else {
            name
        };
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    if !st.vaults.iter().any(|v| v.path == path) {
                        st.vaults.push(RegisteredVault {
                            name: label,
                            path,
                            auto_lock_minutes: 15,
                            lock_on_win_lock: true,
                            lock_on_exit: true,
                        });
                    }
                },
                cx,
            );
        });
        self.selected = SettingsStore::global(cx)
            .read(cx)
            .settings
            .vaults
            .len()
            .saturating_sub(1);
        self.mode = Mode::ListUnlock;
        self.error = None;
        cx.notify();
    }

    #[expect(clippy::too_many_lines, reason = "GPUI form layout")]
    fn render_create(&self, cx: &mut Context<Self>) -> AnyElement {
        let pass_len = self.pass_input.read(cx).text().len();
        let (strength, strength_color, filled_bars) = if pass_len == 0 {
            ("Enter at least 12 characters", theme::text_muted(), 0)
        } else if pass_len < 12 {
            ("Too short (minimum 12 characters)", theme::danger(), 1)
        } else if pass_len < 16 {
            (
                "Good length (12+ characters)",
                theme::blend(theme::signal(), theme::text(), 0.25),
                2,
            )
        } else {
            ("Strong length (16+ characters)", theme::signal(), 3)
        };
        let has_vaults = !SettingsStore::global(cx)
            .read(cx)
            .settings
            .vaults
            .is_empty();

        div()
            .flex()
            .flex_col()
            .gap(theme::s_16())
            .max_w(px(720.))
            .child(vault_hero_banner(
                "Create Encrypted Vault",
                "Protect sensitive files inside a local AES-256-GCM encrypted safe.",
                false,
                div().into_any_element(),
            ))
            .child(
                div()
                    .p(theme::s_20())
                    .rounded(theme::r_8())
                    .bg(theme::card())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child("Files inside a vault are encrypted with AES-256-GCM and a key derived from your password using Argon2id. Password loss means permanent data loss — there is no cloud recovery or backdoor."),
                    )
                    .child(field("Vault name", self.name_input.clone()))
                    .child(field("Location", self.path_input.clone()))
                    .child(field("Password", self.pass_input.clone()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_4())
                            .child(
                                div()
                                    .flex()
                                    .gap(theme::s_4())
                                    .children((0..3).map(|i| {
                                        let active = i < filled_bars;
                                        div()
                                            .flex_1()
                                            .h(px(4.))
                                            .rounded(theme::R_FULL)
                                            .bg(if active {
                                                strength_color
                                            } else {
                                                theme::wash()
                                            })
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(strength_color)
                                    .child(strength),
                            ),
                    )
                    .child(field("Confirm password", self.confirm_input.clone()))
                    .children(self.error.as_ref().map(error_banner))
                    .child(
                        div()
                            .pt(theme::s_4())
                            .flex()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-create-submit",
                                if self.busy { "Creating…" } else { "Create Vault" },
                                true,
                                !self.busy,
                                cx.listener(|v, _: &ClickEvent, _, cx| v.start_create(cx)),
                            ))
                            .when(has_vaults, |d| {
                                d.child(action_btn(
                                    "vault-create-cancel",
                                    "Back to vaults",
                                    false,
                                    !self.busy,
                                    cx.listener(|v, _: &ClickEvent, _, cx| {
                                        v.mode = Mode::ListUnlock;
                                        v.error = None;
                                        cx.notify();
                                    }),
                                ))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_add_existing(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(theme::s_16())
            .max_w(px(720.))
            .child(vault_hero_banner(
                "Add Existing Vault",
                "Register an existing RustyArke encrypted vault directory from disk.",
                false,
                div().into_any_element(),
            ))
            .child(
                div()
                    .p(theme::s_20())
                    .rounded(theme::r_8())
                    .bg(theme::card())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .child(field(
                        "Display name (optional)",
                        self.existing_name_input.clone(),
                    ))
                    .child(field("Vault folder path", self.existing_path_input.clone()))
                    .children(self.error.as_ref().map(error_banner))
                    .child(
                        div()
                            .pt(theme::s_4())
                            .flex()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-add-submit",
                                "Add Vault",
                                true,
                                true,
                                cx.listener(|v, _: &ClickEvent, _, cx| v.add_existing(cx)),
                            ))
                            .child(action_btn(
                                "vault-add-cancel",
                                "Cancel",
                                false,
                                true,
                                cx.listener(|v, _: &ClickEvent, _, cx| {
                                    v.mode = Mode::ListUnlock;
                                    v.error = None;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    #[expect(clippy::too_many_lines, reason = "GPUI vault dashboard layout")]
    fn render_list_unlock(&self, cx: &mut Context<Self>) -> AnyElement {
        let vaults = SettingsStore::global(cx).read(cx).settings.vaults.clone();
        if vaults.is_empty() {
            return self.render_create(cx);
        }
        let selected_vault = vaults.get(self.selected).cloned();
        let activity: Vec<ActivityItem> = cx
            .try_global::<VaultSession>()
            .map_or_else(Vec::new, |s| s.activity.clone());
        let auto_lock_mins = selected_vault
            .as_ref()
            .map_or(15, |v| v.auto_lock_minutes);
        let auto_lock_label = if auto_lock_mins == 0 {
            "Manual only".to_owned()
        } else {
            format!("{auto_lock_mins} min idle")
        };

        let status_panel = div()
            .w(px(230.))
            .flex_none()
            .p(theme::s_16())
            .rounded(theme::r_8())
            .bg(theme::surface())
            .border_1()
            .border_color(theme::line())
            .flex()
            .flex_col()
            .gap(theme::s_12())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .font_weight(theme::FW_STRONG)
                            .text_color(theme::text())
                            .child("Vault Status"),
                    )
                    .child(
                        div()
                            .px(theme::s_8())
                            .py(theme::s_2())
                            .rounded(theme::R_FULL)
                            .bg(theme::wash())
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child("Locked"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_4())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(theme::fs_12())
                            .child(div().text_color(theme::text_muted()).child("Registered"))
                            .child(
                                div()
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::text())
                                    .child(format!(
                                        "{} {}",
                                        vaults.len(),
                                        if vaults.len() == 1 { "Vault" } else { "Vaults" }
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(theme::fs_12())
                            .child(div().text_color(theme::text_muted()).child("Auto-Lock"))
                            .child(
                                div()
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::text())
                                    .child(auto_lock_label.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_1()
                            .child(action_btn(
                                "vault-new-btn",
                                "+ New",
                                true,
                                !self.busy,
                                cx.listener(|v, _: &ClickEvent, _, cx| {
                                    v.mode = Mode::Create;
                                    v.error = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(action_btn(
                                "vault-add-btn",
                                "Add…",
                                false,
                                !self.busy,
                                cx.listener(|v, _: &ClickEvent, _, cx| {
                                    v.mode = Mode::AddExisting;
                                    v.error = None;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .gap(theme::s_20())
            .w_full()
            .max_w(px(1080.))
            .child(vault_hero_banner(
                "Vault",
                "Your private space. Store sensitive files locally and protect them with your password.",
                false,
                status_panel,
            ))
            .children(self.status_msg.as_ref().map(info_banner))
            .when(!self.pending_move.is_empty() && !self.move_picker_open, |d| {
                d.child(self.render_pending_move_locked(cx))
            })
            .when_some(selected_vault, |d, v| {
                let cooldown = self.remaining_cooldown(&v.path);
                let btn_label = if self.busy {
                    "Unlocking…".to_owned()
                } else if let Some(rem) = cooldown {
                    format!("Wait {}s…", rem.as_secs().max(1))
                } else {
                    "Unlock Vault".to_owned()
                };
                let enabled = !self.busy && cooldown.is_none();
                d.child(
                    div()
                        .w_full()
                        .rounded(theme::r_8())
                        .bg(theme::card())
                        .border_1()
                        .border_color(theme::line())
                        .overflow_hidden()
                        .flex()
                        .items_stretch()
                        .child(
                            div()
                                .w(px(260.))
                                .flex_none()
                                .p(theme::s_24())
                                .bg(theme::blend(theme::surface(), theme::signal(), 0.05))
                                .border_r_1()
                                .border_color(theme::line())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(vault_door_emblem(false, 128.)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .p(theme::s_24())
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap(theme::s_12())
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(theme::s_4())
                                        .child(
                                            div()
                                                .text_size(px(17.))
                                                .font_weight(theme::FW_STRONG)
                                                .text_color(theme::text())
                                                .child(format!("Unlock \"{}\"", v.name)),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme::fs_12())
                                                .text_color(theme::text_muted())
                                                .child("Enter your password to access your encrypted files."),
                                        ),
                                )
                                .child(field("Password", self.pass_input.clone()))
                                .children(self.error.as_ref().map(error_banner))
                                .child(
                                    div()
                                        .id("vault-unlock-submit")
                                        .w_full()
                                        .py(theme::s_12())
                                        .rounded(theme::r_4())
                                        .bg(theme::signal())
                                        .hover(|s| s.bg(theme::accent_hover()))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(theme::s_8())
                                        .text_size(theme::fs_13())
                                        .font_weight(theme::FW_STRONG)
                                        .text_color(gpui::white())
                                        .when(!enabled, |d| d.opacity(0.5))
                                        .when(enabled, |d| {
                                            d.cursor_pointer().on_click(cx.listener(
                                                |view, _: &ClickEvent, _, cx| {
                                                    view.start_unlock(cx);
                                                },
                                            ))
                                        })
                                        .child(
                                            svg()
                                                .path(Icon::Lock.path())
                                                .size(px(14.))
                                                .text_color(gpui::white()),
                                        )
                                        .child(btn_label),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(theme::fs_14())
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::text())
                                    .child("Your Vaults"),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(format!("{} registered", vaults.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(theme::s_12())
                            .children(vaults.iter().enumerate().map(|(ix, v)| {
                                let active = ix == self.selected;
                                div()
                                    .id(("vault-row", ix))
                                    .flex_1()
                                    .min_w(px(300.))
                                    .p(theme::s_16())
                                    .rounded(theme::r_8())
                                    .border_1()
                                    .border_color(if active {
                                        theme::signal_line()
                                    } else {
                                        theme::line()
                                    })
                                    .bg(theme::card())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme::s_12())
                                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        view.selected = ix;
                                        view.error = None;
                                        view.persist_session(cx);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(theme::s_12())
                                            .child(vault_door_emblem(false, 48.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(theme::s_2())
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(theme::s_8())
                                                            .child(
                                                                div()
                                                                    .text_size(theme::fs_13())
                                                                    .font_weight(theme::FW_STRONG)
                                                                    .text_color(theme::text())
                                                                    .child(v.name.clone()),
                                                            )
                                                            .when(active, |d| {
                                                                d.child(
                                                                    div()
                                                                        .px(theme::s_4())
                                                                        .py(px(1.))
                                                                        .rounded(theme::r_4())
                                                                        .bg(theme::wash())
                                                                        .text_size(px(10.))
                                                                        .text_color(theme::text_muted())
                                                                        .child("Selected"),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(theme::fs_11())
                                                            .text_color(theme::text_muted())
                                                            .child(v.path.display().to_string()),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(theme::s_8())
                                            .py(theme::s_2())
                                            .rounded(theme::R_FULL)
                                            .bg(theme::surface())
                                            .border_1()
                                            .border_color(theme::line())
                                            .text_size(theme::fs_11())
                                            .text_color(theme::text_muted())
                                            .child("Locked"),
                                    )
                            }))
                            .child(
                                div()
                                    .id("vault-card-create-new")
                                    .flex_1()
                                    .min_w(px(260.))
                                    .p(theme::s_16())
                                    .rounded(theme::r_8())
                                    .border_1()
                                    .border_dashed()
                                    .border_color(theme::line_strong())
                                    .bg(theme::surface())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(theme::s_12())
                                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                                        v.mode = Mode::Create;
                                        v.error = None;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .w(px(36.))
                                            .h(px(36.))
                                            .rounded(theme::R_FULL)
                                            .bg(theme::wash())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(Icon::Plus.path())
                                                    .size(px(16.))
                                                    .text_color(theme::text()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(theme::fs_13())
                                                    .font_weight(theme::FW_STRONG)
                                                    .text_color(theme::text())
                                                    .child("Create New Vault"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme::fs_11())
                                                    .text_color(theme::text_muted())
                                                    .child("Add another encrypted safe"),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(theme::s_16())
                    .child(
                        div()
                            .flex_1()
                            .p(theme::s_16())
                            .rounded(theme::r_8())
                            .bg(theme::card())
                            .border_1()
                            .border_color(theme::line())
                            .flex()
                            .flex_col()
                            .gap(theme::s_12())
                            .child(
                                div()
                                    .text_size(theme::fs_13())
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::text())
                                    .child("Recent Activity"),
                            )
                            .child(if activity.is_empty() {
                                div()
                                    .py(theme::s_8())
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child("No vault activity in this session yet.")
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(theme::s_8())
                                    .children(activity.iter().take(4).map(|item| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(theme::fs_12())
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(theme::s_8())
                                                    .child(
                                                        div()
                                                            .w(px(6.))
                                                            .h(px(6.))
                                                            .rounded(theme::R_FULL)
                                                            .bg(theme::signal()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(theme::text())
                                                            .child(item.label.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme::fs_11())
                                                    .text_color(theme::text_muted())
                                                    .child(format_ago(item.at)),
                                            )
                                    }))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .w(px(300.))
                            .flex_none()
                            .p(theme::s_16())
                            .rounded(theme::r_8())
                            .bg(theme::card())
                            .border_1()
                            .border_color(theme::line())
                            .flex()
                            .flex_col()
                            .gap(theme::s_8())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme::s_8())
                                    .child(
                                        svg()
                                            .path(Icon::Lock.path())
                                            .size(px(16.))
                                            .text_color(theme::signal()),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::fs_13())
                                            .font_weight(theme::FW_STRONG)
                                            .text_color(theme::text())
                                            .child("Keep it secure"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child(format!(
                                        "Your vault stays unlocked while you move files between folders and auto-locks after {auto_lock_label}."
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(theme::s_8())
                    .border_t_1()
                    .border_color(theme::line())
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(theme::s_24())
                    .child(trust_item("End-to-End Encryption"))
                    .child(trust_item("Fast Local Access"))
                    .child(trust_item("Your Privacy, Our Priority")),
            )
            .into_any_element()
    }

    fn open_folder(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        self.touch_activity();
        self.nav_stack.push((id, name));
        self.selected_entry_id = None;
        self.preview = None;
        self.context_menu = None;
        self.new_folder_open = false;
        self.rename_entry_id = None;
        self.refresh_entries();
        self.persist_session(cx);
        cx.notify();
    }

    fn navigate_up(&mut self, cx: &mut Context<Self>) {
        if self.nav_stack.pop().is_some() {
            self.touch_activity();
            self.selected_entry_id = None;
            self.new_folder_open = false;
            self.rename_entry_id = None;
            self.refresh_entries();
            self.persist_session(cx);
            cx.notify();
        }
    }

    fn navigate_to_crumb(&mut self, depth: usize, cx: &mut Context<Self>) {
        self.touch_activity();
        self.nav_stack.truncate(depth);
        self.selected_entry_id = None;
        self.preview = None;
        self.context_menu = None;
        self.new_folder_open = false;
        self.rename_entry_id = None;
        self.refresh_entries();
        cx.notify();
    }

    fn commit_new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(vault) = self.unlocked.clone() else {
            return;
        };
        self.touch_activity();
        let name = self.new_folder_input.read(cx).text().trim().to_owned();
        let parent_id = self.current_parent_id().map(str::to_owned);
        match vault.create_folder(parent_id.as_deref(), &name) {
            Ok(entry) => {
                self.new_folder_open = false;
                self.new_folder_input.update(cx, |i, cx| i.set_text("", cx));
                self.selected_entry_id = Some(entry.id);
                self.refresh_entries();
            }
            Err(err) => {
                self.error = Some(friendly_error(&err));
            }
        }
        cx.notify();
    }

    fn start_rename_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_entry_id.clone() else {
            return;
        };
        let Some(name) = self
            .unlocked_entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.name.clone())
        else {
            return;
        };
        self.touch_activity();
        self.rename_entry_id = Some(id);
        self.new_folder_open = false;
        self.rename_input.update(cx, |i, cx| i.set_text(&name, cx));
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let (Some(vault), Some(id)) = (self.unlocked.clone(), self.rename_entry_id.clone()) else {
            return;
        };
        self.touch_activity();
        let new_name = self.rename_input.read(cx).text().trim().to_owned();
        match vault.rename_entry(&id, &new_name) {
            Ok(()) => {
                self.rename_entry_id = None;
                self.refresh_entries();
            }
            Err(err) => {
                self.error = Some(friendly_error(&err));
            }
        }
        cx.notify();
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(vault), Some(id)) = (self.unlocked.clone(), self.selected_entry_id.clone())
        else {
            return;
        };
        self.touch_activity();
        match vault.delete_entry(&id) {
            Ok(()) => {
                self.selected_entry_id = None;
                self.refresh_entries();
            }
            Err(err) => {
                self.error = Some(friendly_error(&err));
            }
        }
        cx.notify();
    }

    fn start_move_into_vault(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.pending_move.is_empty() {
            return;
        }
        let Some(vault) = self.unlocked.clone() else {
            return;
        };
        self.touch_activity();
        let sources = std::mem::take(&mut self.pending_move);
        let parent_id = self.current_parent_id().map(str::to_owned);
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer_cancel = Some(Arc::clone(&cancel));
        self.busy = true;
        self.active_ops += 1;
        self.error = None;
        self.status_msg = Some(format!(
            "Encrypting and verifying {} item(s) into vault…",
            sources.len()
        ));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let cancel_bg = Arc::clone(&cancel);
            let report = cx
                .background_executor()
                .spawn(async move {
                    vault.move_paths_into_vault(
                        parent_id.as_deref(),
                        &sources,
                        &cancel_bg,
                        |_done, _total, _name| {},
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.active_ops = view.active_ops.saturating_sub(1);
                view.transfer_cancel = None;
                view.refresh_entries();
                let summary = format!(
                    "Moved {} file(s) and {} folder(s) into vault.{}{}",
                    report.moved_files,
                    report.moved_folders,
                    if report.cancelled {
                        " Cancelled; remaining originals were preserved."
                    } else {
                        ""
                    },
                    if report.failures.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " {} item(s) failed and remain intact at source.",
                            report.failures.len()
                        )
                    }
                );
                view.status_msg = Some(summary);
                let total_moved = report.moved_files + report.moved_folders;
                if total_moved > 0 {
                    record_session_activity(cx, format!("Moved {total_moved} item(s) into vault"));
                }
                if let Some((path, why)) = report.failures.first() {
                    view.error = Some(format!("{} ({why})", path.display()));
                }
                if view.pending_lock && view.active_ops == 0 {
                    view.lock(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_transfer(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.transfer_cancel {
            cancel.store(true, Ordering::Relaxed);
            self.status_msg =
                Some("Cancelling transfer; current file will stop safely…".to_owned());
            cx.notify();
        }
    }

    fn start_move_out_of_vault(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (Some(vault), Some(entry_id)) = (self.unlocked.clone(), self.selected_entry_id.clone())
        else {
            return;
        };
        let dest_str = self.export_dest_input.read(cx).text().trim().to_owned();
        if dest_str.is_empty() {
            self.error = Some("Enter a destination folder path.".to_owned());
            cx.notify();
            return;
        }
        self.touch_activity();
        let dest_dir = PathBuf::from(dest_str);
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer_cancel = Some(Arc::clone(&cancel));
        self.busy = true;
        self.active_ops += 1;
        self.move_out_open = false;
        self.error = None;
        self.status_msg =
            Some("Decrypting, authenticating, and flushing to temporary file…".to_owned());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let cancel_bg = Arc::clone(&cancel);
            let res = cx
                .background_executor()
                .spawn(
                    async move { vault.move_entry_out_of_vault(&entry_id, &dest_dir, &cancel_bg) },
                )
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.active_ops = view.active_ops.saturating_sub(1);
                view.transfer_cancel = None;
                view.refresh_entries();
                match res {
                    Ok(published) => {
                        view.selected_entry_id = None;
                        view.status_msg =
                            Some(format!("Moved out of vault to {}.", published.display()));
                    }
                    Err(err) => {
                        view.status_msg = None;
                        view.error = Some(friendly_error(&err));
                    }
                }
                if view.pending_lock && view.active_ops == 0 {
                    view.lock(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_move_picker_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let vaults = SettingsStore::global(cx).read(cx).settings.vaults.clone();
        let count = self.pending_move.len();
        let unlocked_path = self.unlocked.as_ref().map(|v| v.root().to_path_buf());
        let folder_suffix = if self.nav_stack.is_empty() {
            String::new()
        } else {
            let crumbs: Vec<&str> = self.nav_stack.iter().map(|(_, n)| n.as_str()).collect();
            format!(" / {}", crumbs.join(" / "))
        };
        let preview_names: Vec<String> = self
            .pending_move
            .iter()
            .take(3)
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        let preview_label = if preview_names.is_empty() {
            format!(
                "{count} {}",
                if count == 1 { "item" } else { "items" }
            )
        } else if count > 3 {
            format!("{} (+{} more)", preview_names.join(", "), count - 3)
        } else {
            preview_names.join(", ")
        };

        div()
            .id("vault-move-picker-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000099))
            .flex()
            .items_center()
            .justify_center()
            .p(theme::s_24())
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                view.move_picker_open = false;
                view.pending_move.clear();
                cx.notify();
            }))
            .on_key_down(cx.listener(|view, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    view.move_picker_open = false;
                    view.pending_move.clear();
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .id("vault-move-picker-card")
                    .w(px(480.))
                    .max_w_full()
                    .p(theme::s_20())
                    .rounded(theme::r_8())
                    .bg(theme::card())
                    .border_1()
                    .border_color(theme::line_strong())
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .on_click(|_: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_4())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(theme::fs_15())
                                            .font_weight(theme::FW_STRONG)
                                            .text_color(theme::text())
                                            .child("Move to Vault"),
                                    )
                                    .child(
                                        div()
                                            .px(theme::s_8())
                                            .py(theme::s_2())
                                            .rounded(theme::R_FULL)
                                            .bg(theme::wash())
                                            .text_size(theme::fs_11())
                                            .text_color(theme::text_muted())
                                            .child(format!(
                                                "{count} {}",
                                                if count == 1 { "item" } else { "items" }
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child(format!("Choose a vault for: {preview_label}")),
                            ),
                    )
                    .child(if vaults.is_empty() {
                        div()
                            .p(theme::s_16())
                            .rounded(theme::r_8())
                            .bg(theme::surface())
                            .border_1()
                            .border_color(theme::line())
                            .flex()
                            .flex_col()
                            .gap(theme::s_8())
                            .child(
                                div()
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child("No vaults registered yet. Create a vault first to move these files."),
                            )
                            .child(action_btn(
                                "vault-picker-create-first",
                                "Create Vault",
                                true,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.move_picker_open = false;
                                    view.mode = Mode::Create;
                                    cx.notify();
                                }),
                            ))
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_8())
                            .children(vaults.iter().enumerate().map(|(ix, v)| {
                                let is_open = unlocked_path.as_ref() == Some(&v.path);
                                let dest_hint = if is_open && !folder_suffix.is_empty() {
                                    format!("{}{}", v.path.display(), folder_suffix)
                                } else {
                                    v.path.display().to_string()
                                };
                                div()
                                    .id(("vault-picker-row", ix))
                                    .p(theme::s_12())
                                    .rounded(theme::r_8())
                                    .border_1()
                                    .border_color(if is_open {
                                        theme::signal_line()
                                    } else {
                                        theme::line()
                                    })
                                    .bg(theme::surface())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme::s_12())
                                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                        view.move_picker_open = false;
                                        view.selected = ix;
                                        view.error = None;
                                        let target_path = SettingsStore::global(cx)
                                            .read(cx)
                                            .settings
                                            .vaults
                                            .get(ix)
                                            .map(|r| r.path.clone());
                                        let same_open = view
                                            .unlocked
                                            .as_ref()
                                            .is_some_and(|u| Some(u.root()) == target_path.as_deref());
                                        if same_open {
                                            view.start_move_into_vault(cx);
                                        } else {
                                            if view.unlocked.is_some() {
                                                view.lock(cx);
                                            }
                                            view.mode = Mode::ListUnlock;
                                            view.persist_session(cx);
                                            let pass_focus = view.pass_input.read(cx).focus_handle(cx);
                                            window.focus(&pass_focus, cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(theme::s_12())
                                            .min_w_0()
                                            .flex_1()
                                            .child(vault_door_emblem(is_open, 38.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(1.))
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_size(theme::fs_13())
                                                            .font_weight(theme::FW_STRONG)
                                                            .text_color(theme::text())
                                                            .child(v.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(theme::fs_11())
                                                            .text_color(theme::text_muted())
                                                            .child(dest_hint),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(theme::s_8())
                                            .py(theme::s_2())
                                            .rounded(theme::R_FULL)
                                            .bg(if is_open {
                                                theme::signal_wash()
                                            } else {
                                                theme::wash()
                                            })
                                            .text_size(theme::fs_11())
                                            .font_weight(if is_open {
                                                theme::FW_STRONG
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(if is_open {
                                                theme::signal()
                                            } else {
                                                theme::text_muted()
                                            })
                                            .child(if is_open { "Move Now" } else { "Unlock & Move" }),
                                    )
                            }))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt(theme::s_4())
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child("Press Esc to cancel"),
                            )
                            .child(action_btn(
                                "vault-move-picker-cancel",
                                "Cancel",
                                false,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.move_picker_open = false;
                                    view.pending_move.clear();
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_pending_move_locked(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p(theme::s_12())
            .rounded(theme::r_8())
            .bg(theme::surface())
            .flex()
            .items_center()
            .justify_between()
            .gap(theme::s_12())
            .child(
                div()
                    .text_size(theme::fs_12())
                    .child(format!(
                        "Move to Vault: {} item(s) waiting. Select and unlock a vault below to review and confirm.",
                        self.pending_move.len()
                    )),
            )
            .child(action_btn(
                "vault-cancel-pending-move",
                "Cancel Move",
                false,
                true,
                cx.listener(|view, _: &ClickEvent, _, cx| {
                    view.pending_move.clear();
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn render_pending_move_unlocked(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p(theme::s_12())
            .rounded(theme::r_8())
            .bg(theme::surface())
            .flex()
            .flex_col()
            .gap(theme::s_8())
            .child(
                div()
                    .text_size(theme::fs_13())
                    .font_weight(theme::FW_STRONG)
                    .child(format!(
                        "Confirm Move to Vault ({} item(s))",
                        self.pending_move.len()
                    )),
            )
            .child(
                div()
                    .text_size(theme::fs_11())
                    .text_color(theme::text_muted())
                    .child("Each file is encrypted with AES-256-GCM, flushed, and authenticated before its original is removed. Symlinks, junctions, reparse points, and special files are rejected. Password loss means permanent data loss, and external apps/backups/SSD remnants may retain prior plaintext copies."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(action_btn(
                        "vault-confirm-move-in",
                        "Confirm Move to Vault",
                        true,
                        !self.busy,
                        cx.listener(|view, _: &ClickEvent, _, cx| view.start_move_into_vault(cx)),
                    ))
                    .child(action_btn(
                        "vault-cancel-move-in",
                        "Cancel",
                        false,
                        !self.busy,
                        cx.listener(|view, _: &ClickEvent, _, cx| {
                            view.pending_move.clear();
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn start_change_password(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(vault) = self.unlocked.clone() else {
            return;
        };
        let path = vault.root().to_path_buf();
        if let Some(rem) = self.remaining_cooldown(&path) {
            let secs = rem.as_secs().max(1);
            self.error = Some(format!(
                "Too many failed attempts. Wait {secs}s before trying again."
            ));
            cx.notify();
            return;
        }
        let cur = self.cur_pass_input.read(cx).text().as_bytes().to_vec();
        let new_pw = self.new_pass_input.read(cx).text().as_bytes().to_vec();
        let confirm = self
            .new_pass_confirm_input
            .read(cx)
            .text()
            .as_bytes()
            .to_vec();
        if cur.is_empty() {
            self.error = Some("Enter your current vault password.".to_owned());
            cx.notify();
            return;
        }
        if new_pw.len() < 12 {
            self.error = Some("New password must contain at least 12 characters.".to_owned());
            cx.notify();
            return;
        }
        if new_pw != confirm {
            self.error = Some("New password and confirmation do not match.".to_owned());
            cx.notify();
            return;
        }

        self.busy = true;
        self.active_ops = self.active_ops.saturating_add(1);
        self.error = None;
        self.status_msg = Some("Re-wrapping vault key with new password…".to_owned());
        self.clear_passwords(cx);
        cx.notify();

        let path_for_result = path;
        cx.spawn(async move |this, cx| {
            let mut cur_z = Zeroizing::new(cur);
            let mut new_z = Zeroizing::new(new_pw);
            let res = cx
                .background_executor()
                .spawn(async move { vault.change_password(&mut cur_z, &mut new_z) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.active_ops = view.active_ops.saturating_sub(1);
                match res {
                    Ok(()) => {
                        view.failed_attempts.remove(&path_for_result);
                        view.status_msg = Some("Vault password updated successfully.".to_owned());
                        view.touch_activity();
                        view.persist_session(cx);
                        record_session_activity(cx, "Vault password updated");
                    }
                    Err(err) => {
                        view.status_msg = None;
                        if matches!(err, VaultError::Authentication) {
                            let cooldown = view.record_auth_failure(path_for_result, cx);
                            if cooldown.is_zero() {
                                view.error = Some("Current password is incorrect.".to_owned());
                            } else {
                                view.error = Some(format!(
                                    "Current password is incorrect. Try again in {}s.",
                                    cooldown.as_secs()
                                ));
                            }
                        } else {
                            view.error = Some(friendly_error(&err));
                        }
                    }
                }
                if view.pending_lock && view.active_ops == 0 {
                    view.pending_lock = false;
                    view.lock(cx);
                    return;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_vault_name(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        let new_name = self.settings_name_input.read(cx).text().trim().to_owned();
        if new_name.is_empty() {
            self.error = Some("Vault name cannot be empty.".to_owned());
            cx.notify();
            return;
        }
        self.touch_activity();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    if let Some(v) = st.vaults.iter_mut().find(|v| v.path == current.path) {
                        v.name.clone_from(&new_name);
                    }
                },
                cx,
            );
        });
        if self.unlocked.is_some() {
            self.unlocked_name = Some(new_name);
        }
        self.status_msg = Some("Vault name updated.".to_owned());
        self.error = None;
        cx.notify();
    }

    fn set_auto_lock_minutes(&mut self, minutes: u32, cx: &mut Context<Self>) {
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        self.touch_activity();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    if let Some(v) = st.vaults.iter_mut().find(|v| v.path == current.path) {
                        v.auto_lock_minutes = minutes;
                    }
                },
                cx,
            );
        });
        cx.notify();
    }

    fn toggle_win_lock(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        self.touch_activity();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    if let Some(v) = st.vaults.iter_mut().find(|v| v.path == current.path) {
                        v.lock_on_win_lock = !v.lock_on_win_lock;
                    }
                },
                cx,
            );
        });
        cx.notify();
    }

    fn toggle_lock_on_exit(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        self.touch_activity();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    if let Some(v) = st.vaults.iter_mut().find(|v| v.path == current.path) {
                        v.lock_on_exit = !v.lock_on_exit;
                    }
                },
                cx,
            );
        });
        cx.notify();
    }

    fn start_relocate(&mut self, move_vault: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        let dest_str = self.relocate_dest_input.read(cx).text().trim().to_owned();
        if dest_str.is_empty() {
            self.error = Some("Enter a destination folder path.".to_owned());
            cx.notify();
            return;
        }
        let src = current.path.clone();
        let dest = PathBuf::from(&dest_str);
        if dest == src {
            self.error =
                Some("Destination must be different from the current location.".to_owned());
            cx.notify();
            return;
        }
        self.touch_activity();
        let cancel = Arc::new(AtomicBool::new(false));
        self.relocate_cancel = Some(Arc::clone(&cancel));
        self.busy = true;
        self.active_ops += 1;
        self.error = None;
        self.status_msg = Some(if move_vault {
            "Copying, verifying, and moving encrypted vault…".to_owned()
        } else {
            "Copying and verifying encrypted vault…".to_owned()
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let src_bg = src.clone();
            let dest_bg = dest.clone();
            let cancel_bg = Arc::clone(&cancel);
            let res = cx
                .background_executor()
                .spawn(async move {
                    arke_core::vault::relocate_vault_storage(
                        &src_bg, &dest_bg, move_vault, &cancel_bg,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.active_ops = view.active_ops.saturating_sub(1);
                view.relocate_cancel = None;
                match res {
                    Ok(()) => {
                        if move_vault {
                            SettingsStore::global(cx).update(cx, |s, cx| {
                                s.update(
                                    |st| {
                                        if let Some(v) =
                                            st.vaults.iter_mut().find(|v| v.path == src)
                                        {
                                            v.path.clone_from(&dest);
                                        }
                                    },
                                    cx,
                                );
                            });
                            if view.unlocked.is_some() {
                                // Re-lock so the unlocked capability cannot hold a stale root path.
                                view.lock(cx);
                                view.status_msg = Some(format!(
                                    "Vault moved and verified at {}. Unlock again to browse.",
                                    dest.display()
                                ));
                                cx.notify();
                                return;
                            }
                            view.status_msg =
                                Some(format!("Vault moved and verified at {}.", dest.display()));
                        } else {
                            view.status_msg =
                                Some(format!("Encrypted vault copied to {}.", dest.display()));
                        }
                    }
                    Err(err) => {
                        view.status_msg = None;
                        view.error = Some(friendly_error(&err));
                    }
                }
                if view.pending_lock && view.active_ops == 0 {
                    view.lock(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_relocate(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.relocate_cancel {
            cancel.store(true, Ordering::Relaxed);
            self.status_msg = Some("Cancelling vault operation…".to_owned());
            cx.notify();
        }
    }

    fn remove_vault_registration(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current_vault_setting(cx) else {
            return;
        };
        if self.active_ops > 0 {
            self.error = Some("Wait for active operations to finish before removing.".to_owned());
            cx.notify();
            return;
        }
        let target_path = current.path;
        self.lock(cx);
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.vaults.retain(|v| v.path != target_path);
                },
                cx,
            );
        });
        let remaining = SettingsStore::global(cx).read(cx).settings.vaults.len();
        self.selected = self.selected.min(remaining.saturating_sub(1));
        self.show_settings = false;
        self.mode = if remaining == 0 {
            Mode::Create
        } else {
            Mode::ListUnlock
        };
        self.status_msg = Some(
            "Vault removed from RustyArke list. Encrypted files on disk were NOT deleted."
                .to_owned(),
        );
        cx.notify();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "GPUI unlocked vault header + content"
    )]
    fn render_unlocked(&self, vault: &UnlockedVault, cx: &mut Context<Self>) -> AnyElement {
        let name = self
            .unlocked_name
            .clone()
            .unwrap_or_else(|| "Vault".to_owned());
        let mins = self
            .current_vault_setting(cx)
            .map_or(15, |v| v.auto_lock_minutes);
        let (is_paused, remaining) = cx.try_global::<VaultSession>().map_or((false, None), |s| {
            (s.auto_lock_paused, remaining_auto_lock(s, mins))
        });
        let lock_tip = if is_paused {
            match remaining {
                Some(r) => format!("Auto-lock paused ({})", format_countdown(r)),
                None => "Auto-lock paused".to_owned(),
            }
        } else if let Some(r) = remaining {
            format!("Auto locks in {}", format_countdown(r))
        } else {
            "Auto-lock: manual".to_owned()
        };

        div()
            .flex()
            .flex_col()
            .gap(theme::s_12())
            .size_full()
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::blend(theme::card(), theme::signal(), 0.05))
                    .border_1()
                    .border_color(theme::signal_line())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_12())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_12())
                            .child(vault_door_emblem(true, 42.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(theme::s_4())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(theme::s_8())
                                            .child(
                                                div()
                                                    .text_size(theme::fs_14())
                                                    .font_weight(theme::FW_STRONG)
                                                    .text_color(theme::text())
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .px(theme::s_8())
                                                    .py(theme::s_2())
                                                    .rounded(theme::R_FULL)
                                                    .bg(theme::signal_wash())
                                                    .border_1()
                                                    .border_color(theme::signal_line())
                                                    .text_size(theme::fs_11())
                                                    .font_weight(theme::FW_STRONG)
                                                    .text_color(theme::signal())
                                                    .child("Unlocked"),
                                            )
                                            .child(
                                                div()
                                                    .px(theme::s_8())
                                                    .py(theme::s_2())
                                                    .rounded(theme::R_FULL)
                                                    .bg(theme::surface())
                                                    .border_1()
                                                    .border_color(theme::line())
                                                    .text_size(theme::fs_11())
                                                    .text_color(if is_paused {
                                                        theme::signal()
                                                    } else {
                                                        theme::text_muted()
                                                    })
                                                    .child(lock_tip),
                                            )
                                            .child(action_btn(
                                                "vault-pause-autolock",
                                                if is_paused {
                                                    "Resume Auto Lock"
                                                } else {
                                                    "Pause Auto Lock"
                                                },
                                                is_paused,
                                                true,
                                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                                    view.toggle_pause_auto_lock(cx);
                                                }),
                                            ))
                                            .child(action_btn(
                                                "vault-extend-autolock-toggle",
                                                "Extend Time",
                                                self.extend_menu_open,
                                                true,
                                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                                    view.extend_menu_open = !view.extend_menu_open;
                                                    cx.notify();
                                                }),
                                            )),
                                    )
                                    .when(self.extend_menu_open, |d| {
                                        d.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(theme::s_4())
                                                .pt(theme::s_2())
                                                .child(
                                                    div()
                                                        .text_size(theme::fs_11())
                                                        .text_color(theme::text_muted())
                                                        .child("Add temporarily:"),
                                                )
                                                .child(action_btn(
                                                    "vault-ext-5",
                                                    "+5m",
                                                    false,
                                                    true,
                                                    cx.listener(|v, _: &ClickEvent, _, cx| {
                                                        v.extend_auto_lock(
                                                            Duration::from_secs(5 * 60),
                                                            cx,
                                                        );
                                                    }),
                                                ))
                                                .child(action_btn(
                                                    "vault-ext-15",
                                                    "+15m",
                                                    false,
                                                    true,
                                                    cx.listener(|v, _: &ClickEvent, _, cx| {
                                                        v.extend_auto_lock(
                                                            Duration::from_secs(15 * 60),
                                                            cx,
                                                        );
                                                    }),
                                                ))
                                                .child(action_btn(
                                                    "vault-ext-30",
                                                    "+30m",
                                                    false,
                                                    true,
                                                    cx.listener(|v, _: &ClickEvent, _, cx| {
                                                        v.extend_auto_lock(
                                                            Duration::from_secs(30 * 60),
                                                            cx,
                                                        );
                                                    }),
                                                ))
                                                .child(action_btn(
                                                    "vault-ext-60",
                                                    "+1h",
                                                    false,
                                                    true,
                                                    cx.listener(|v, _: &ClickEvent, _, cx| {
                                                        v.extend_auto_lock(
                                                            Duration::from_secs(60 * 60),
                                                            cx,
                                                        );
                                                    }),
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_size(theme::fs_11())
                                            .text_color(theme::text_muted())
                                            .child(vault.root().display().to_string()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-settings-toggle",
                                if self.show_settings {
                                    "Back to Files"
                                } else {
                                    "Vault Settings"
                                },
                                false,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.touch_activity();
                                    view.show_settings = !view.show_settings;
                                    view.error = None;
                                    cx.notify();
                                }),
                            ))
                            .child(action_btn(
                                "vault-lock-btn",
                                if self.pending_lock {
                                    "Locking…"
                                } else {
                                    "Lock Vault"
                                },
                                true,
                                !self.pending_lock,
                                cx.listener(|view, _: &ClickEvent, _, cx| view.request_lock(cx)),
                            )),
                    ),
            )
            .children(self.status_msg.as_ref().map(info_banner))
            .children(self.error.as_ref().map(error_banner))
            .when(self.busy && self.transfer_cancel.is_some(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .child(action_btn(
                            "vault-transfer-cancel",
                            "Cancel Transfer",
                            false,
                            true,
                            cx.listener(|view, _: &ClickEvent, _, cx| view.cancel_transfer(cx)),
                        )),
                )
            })
            .when(
                !self.pending_move.is_empty() && !self.move_picker_open && !self.show_settings,
                |d| d.child(self.render_pending_move_unlocked(cx)),
            )
            .child(if self.show_settings {
                self.render_vault_settings(cx)
            } else {
                self.render_browser(cx)
            })
            .into_any_element()
    }

    fn request_preview(&mut self, entry: VaultEntry, cx: &mut Context<Self>) {
        if entry.kind != VaultEntryKind::File {
            return;
        }
        let Some(vault) = self.unlocked.clone() else {
            return;
        };
        let already = match &self.preview {
            Some(PreviewState::Loading { id, .. })
            | Some(PreviewState::Image { id, .. })
            | Some(PreviewState::Text { id, .. })
            | Some(PreviewState::Unsupported { id, .. })
            | Some(PreviewState::Error { id, .. }) => id == &entry.id,
            None => false,
        };
        if already && self.preview_open {
            return;
        }
        self.preview_open = true;
        let id = entry.id.clone();
        let name = entry.name.clone();
        let size = entry.size;
        let ext = std::path::Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();

        if !is_image_ext(&ext) && !is_text_ext(&ext) {
            self.preview = Some(PreviewState::Unsupported {
                id,
                name,
                size,
                reason: "Inline preview supports images and text/code files. Move out of vault to open in an external app.".to_owned(),
            });
            cx.notify();
            return;
        }
        if size > PREVIEW_MAX_BYTES {
            self.preview = Some(PreviewState::Unsupported {
                id,
                name,
                size,
                reason: format!("File is larger than {} MB preview limit.", PREVIEW_MAX_BYTES / (1024 * 1024)),
            });
            cx.notify();
            return;
        }

        self.preview = Some(PreviewState::Loading {
            id: id.clone(),
            name: name.clone(),
        });
        cx.notify();

        let id_bg = id.clone();
        let name_bg = name.clone();
        let ext_bg = ext;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let (_entry, bytes) = vault.decrypt_entry_bytes(&id_bg, PREVIEW_MAX_BYTES)?;
                    if is_image_ext(&ext_bg) {
                        let dyn_img = image::load_from_memory(&bytes).map_err(|_| VaultError::InvalidFormat)?;
                        let mut rgba = dyn_img.to_rgba8();
                        let dims = (rgba.width(), rgba.height());
                        for px in rgba.pixels_mut() {
                            px.0.swap(0, 2);
                        }
                        let render_img = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));
                        Ok::<_, VaultError>((Some((dims, render_img)), None))
                    } else {
                        let text = String::from_utf8_lossy(&bytes);
                        let truncated = text.len() > PREVIEW_MAX_TEXT_CHARS;
                        let snippet = if truncated {
                            text.chars().take(PREVIEW_MAX_TEXT_CHARS).collect::<String>()
                        } else {
                            text.into_owned()
                        };
                        Ok((None, Some((snippet, truncated))))
                    }
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                let still_wanted = matches!(
                    &view.preview,
                    Some(PreviewState::Loading { id: cur, .. }) if cur == &id
                );
                if !still_wanted || view.unlocked.is_none() {
                    return;
                }
                match outcome {
                    Ok((Some((dims, image)), _)) => {
                        view.preview = Some(PreviewState::Image {
                            id,
                            name: name_bg,
                            size,
                            dims,
                            image,
                        });
                    }
                    Ok((_, Some((content, truncated)))) => {
                        view.preview = Some(PreviewState::Text {
                            id,
                            name: name_bg,
                            size,
                            content,
                            truncated,
                        });
                    }
                    Ok((None, None)) => {
                        view.preview = Some(PreviewState::Unsupported {
                            id,
                            name: name_bg,
                            size,
                            reason: "Unsupported preview format.".to_owned(),
                        });
                    }
                    Err(err) => {
                        view.preview = Some(PreviewState::Error {
                            id,
                            name: name_bg,
                            message: friendly_error(&err),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_preview_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = &self.preview else {
            return div()
                .w(px(320.))
                .flex_none()
                .rounded(theme::r_8())
                .bg(theme::card())
                .border_1()
                .border_color(theme::line())
                .p(theme::s_20())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme::s_8())
                .child(
                    svg()
                        .path(Icon::Lock.path())
                        .size(px(28.))
                        .text_color(theme::text_muted()),
                )
                .child(
                    div()
                        .text_size(theme::fs_13())
                        .font_weight(theme::FW_STRONG)
                        .text_color(theme::text())
                        .child("In-Memory Preview"),
                )
                .child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::text_muted())
                        .child("Click any image or text file to preview securely without writing to disk."),
                )
                .into_any_element();
        };

        let header_name = match state {
            PreviewState::Loading { name, .. }
            | PreviewState::Image { name, .. }
            | PreviewState::Text { name, .. }
            | PreviewState::Unsupported { name, .. }
            | PreviewState::Error { name, .. } => name.clone(),
        };

        let content_el: AnyElement = match state {
            PreviewState::Loading { .. } => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .child("Decrypting in memory…")
                .into_any_element(),
            PreviewState::Image {
                dims, size, image, ..
            } => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(theme::s_8())
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .rounded(theme::r_4())
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::line())
                        .p(theme::s_8())
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(
                            img(Arc::clone(image))
                                .max_w_full()
                                .max_h_full()
                                .object_fit(gpui::ObjectFit::Contain),
                        ),
                )
                .child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::text_muted())
                        .child(format!(
                            "{} × {} px • {} • In-RAM only",
                            dims.0,
                            dims.1,
                            format_bytes(*size)
                        )),
                )
                .into_any_element(),
            PreviewState::Text {
                size,
                content,
                truncated,
                ..
            } => {
                let copy_text = content.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .id("vault-preview-text-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(theme::s_12())
                            .rounded(theme::r_4())
                            .bg(theme::surface())
                            .border_1()
                            .border_color(theme::line())
                            .text_size(theme::fs_11())
                            .font_family(theme::mono_font())
                            .text_color(theme::text())
                            .child(content.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme::s_8())
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(format!(
                                        "{}{} • In-RAM only",
                                        format_bytes(*size),
                                        if *truncated { " (first 64 KB)" } else { "" }
                                    )),
                            )
                            .child(action_btn(
                                "vault-preview-copy-text",
                                "Copy Text",
                                false,
                                true,
                                cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    view.status_msg = Some("Copied preview text to clipboard.".to_owned());
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element()
            }
            PreviewState::Unsupported { size, reason, .. } => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme::s_8())
                .p(theme::s_12())
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .font_weight(theme::FW_STRONG)
                        .text_color(theme::text())
                        .child(format_bytes(*size)),
                )
                .child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::text_muted())
                        .child(reason.clone()),
                )
                .into_any_element(),
            PreviewState::Error { message, .. } => error_banner(message),
        };

        div()
            .w(px(340.))
            .flex_none()
            .min_h_0()
            .rounded(theme::r_8())
            .bg(theme::card())
            .border_1()
            .border_color(theme::line())
            .p(theme::s_12())
            .flex()
            .flex_col()
            .gap(theme::s_8())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs_12())
                            .font_weight(theme::FW_STRONG)
                            .text_color(theme::text())
                            .child(header_name),
                    )
                    .child(action_btn(
                        "vault-preview-close",
                        "Close",
                        false,
                        true,
                        cx.listener(|view, _: &ClickEvent, _, cx| {
                            view.preview_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(content_el)
            .into_any_element()
    }

    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (entry_id, pos) = self.context_menu.clone()?;
        let entry = self
            .unlocked_entries
            .iter()
            .find(|e| e.id == entry_id)?
            .clone();
        let is_folder = entry.kind == VaultEntryKind::Folder;
        let text_to_copy = match &self.preview {
            Some(PreviewState::Text { id, content, .. }) if id == &entry.id => Some(content.clone()),
            _ => None,
        };
        let entry_open = entry.clone();
        let entry_name = entry.name.clone();
        let id_rename = entry.id.clone();
        let id_move_out = entry.id.clone();
        let id_delete = entry.id.clone();

        let item_btn = |id: &'static str,
                        label: &'static str,
                        danger: bool,
                        on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>| {
            div()
                .id(id)
                .px(theme::s_12())
                .py(theme::s_8())
                .rounded(theme::r_4())
                .cursor_pointer()
                .hover(|s| {
                    s.bg(if danger {
                        theme::danger_wash(false)
                    } else {
                        theme::wash()
                    })
                })
                .text_size(theme::fs_12())
                .text_color(if danger {
                    theme::danger()
                } else {
                    theme::text()
                })
                .on_click(on_click)
                .child(label)
        };

        let menu = div()
            .id("vault-context-menu")
            .w(px(196.))
            .p(theme::s_4())
            .rounded(theme::r_8())
            .bg(theme::card())
            .border_1()
            .border_color(theme::line_strong())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(item_btn(
                "vault-ctx-open",
                if is_folder { "Open Folder" } else { "Preview" },
                false,
                Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.context_menu = None;
                    view.selected_entry_id = Some(entry_open.id.clone());
                    if is_folder {
                        view.open_folder(entry_open.id.clone(), entry_open.name.clone(), cx);
                    } else {
                        view.request_preview(entry_open.clone(), cx);
                    }
                })),
            ))
            .child(item_btn(
                "vault-ctx-copy-name",
                "Copy Name",
                false,
                Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.context_menu = None;
                    cx.write_to_clipboard(ClipboardItem::new_string(entry_name.clone()));
                    view.status_msg = Some("Copied name to clipboard.".to_owned());
                    cx.notify();
                })),
            ))
            .when_some(text_to_copy, |d, content| {
                d.child(item_btn(
                    "vault-ctx-copy-text",
                    "Copy Text Content",
                    false,
                    Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        view.context_menu = None;
                        cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                        view.status_msg = Some("Copied text content to clipboard.".to_owned());
                        cx.notify();
                    })),
                ))
            })
            .child(div().h(px(1.)).my(px(2.)).bg(theme::line()))
            .child(item_btn(
                "vault-ctx-rename",
                "Rename",
                false,
                Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.context_menu = None;
                    view.selected_entry_id = Some(id_rename.clone());
                    view.start_rename_selected(cx);
                })),
            ))
            .when(!is_folder, |d| {
                d.child(item_btn(
                    "vault-ctx-move-out",
                    "Move out of Vault…",
                    false,
                    Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        view.context_menu = None;
                        view.selected_entry_id = Some(id_move_out.clone());
                        view.move_out_open = true;
                        cx.notify();
                    })),
                ))
            })
            .child(div().h(px(1.)).my(px(2.)).bg(theme::line()))
            .child(item_btn(
                "vault-ctx-delete",
                "Delete",
                true,
                Box::new(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.context_menu = None;
                    view.selected_entry_id = Some(id_delete.clone());
                    view.delete_selected(cx);
                })),
            ));

        Some(
            div()
                .id("vault-ctx-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                    view.context_menu = None;
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    view.context_menu = None;
                    cx.notify();
                }))
                .child(gpui::deferred(gpui::anchored().position(pos).child(menu)))
                .into_any_element(),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "GPUI vault browser table and actions"
    )]
    fn render_browser(&self, cx: &mut Context<Self>) -> AnyElement {
        let vault_name = self
            .unlocked_name
            .clone()
            .unwrap_or_else(|| "Vault".to_owned());
        let has_selection = self.selected_entry_id.is_some();
        let can_up = !self.nav_stack.is_empty();
        let query = self.search_input.read(cx).text().trim().to_ascii_lowercase();
        let entries: Vec<VaultEntry> = self
            .unlocked_entries
            .iter()
            .filter(|e| query.is_empty() || e.name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect();
        let view_mode = self.browser_view;
        let items_surface: AnyElement = self.render_browser_items(&entries, view_mode, &query, cx);
        let view_btn = |id: &'static str, label: &'static str, target: BrowserView| {
            action_btn(
                id,
                label,
                view_mode == target,
                true,
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.browser_view = target;
                    cx.notify();
                }),
            )
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(theme::s_8())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_4())
                            .child(action_btn(
                                "vault-up-btn",
                                "Up",
                                false,
                                can_up,
                                cx.listener(|view, _: &ClickEvent, _, cx| view.navigate_up(cx)),
                            ))
                            .child(
                                div()
                                    .id("vault-crumb-root")
                                    .px(theme::s_8())
                                    .py(theme::s_4())
                                    .rounded(theme::r_4())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::wash()))
                                    .text_size(theme::fs_12())
                                    .font_weight(theme::FW_STRONG)
                                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                        view.navigate_to_crumb(0, cx);
                                    }))
                                    .child(vault_name),
                            )
                            .children(self.nav_stack.iter().enumerate().map(|(i, (_, label))| {
                                let depth = i + 1;
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme::s_4())
                                    .child(
                                        div()
                                            .text_size(theme::fs_12())
                                            .text_color(theme::text_muted())
                                            .child("/"),
                                    )
                                    .child(
                                        div()
                                            .id(("vault-crumb", depth))
                                            .px(theme::s_8())
                                            .py(theme::s_4())
                                            .rounded(theme::r_4())
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme::wash()))
                                            .text_size(theme::fs_12())
                                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                                view.navigate_to_crumb(depth, cx);
                                            }))
                                            .child(label.clone()),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-new-folder-btn",
                                "New Folder",
                                false,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.touch_activity();
                                    view.new_folder_open = !view.new_folder_open;
                                    view.rename_entry_id = None;
                                    cx.notify();
                                }),
                            ))
                            .child(action_btn(
                                "vault-rename-btn",
                                "Rename",
                                false,
                                has_selection,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.start_rename_selected(cx);
                                }),
                            ))
                            .child(action_btn(
                                "vault-move-out-btn",
                                "Move out of Vault",
                                false,
                                has_selection && !self.busy,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.touch_activity();
                                    view.move_out_open = !view.move_out_open;
                                    view.new_folder_open = false;
                                    view.rename_entry_id = None;
                                    cx.notify();
                                }),
                            ))
                            .child(action_btn(
                                "vault-delete-btn",
                                "Delete",
                                false,
                                has_selection && !self.busy,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.delete_selected(cx);
                                }),
                            )),
                    ),
            )
            .when(self.move_out_open, |d| {
                d.child(
                    div()
                        .p(theme::s_8())
                        .rounded(theme::r_4())
                        .bg(theme::surface())
                        .flex()
                        .flex_col()
                        .gap(theme::s_8())
                        .child(
                            div()
                                .text_size(theme::fs_11())
                                .text_color(theme::text_muted())
                                .child("Decrypts to a temporary file, authenticates full content, flushes, and publishes without overwriting existing files before removing from the vault."),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .child(div().flex_1().child(self.export_dest_input.clone()))
                                .child(action_btn(
                                    "vault-move-out-ok",
                                    "Confirm Move Out",
                                    true,
                                    !self.busy,
                                    cx.listener(|view, _: &ClickEvent, _, cx| {
                                        view.start_move_out_of_vault(cx);
                                    }),
                                )),
                        ),
                )
            })
            .when(self.new_folder_open, |d| {
                d.child(
                    div()
                        .p(theme::s_8())
                        .rounded(theme::r_4())
                        .bg(theme::surface())
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .child(div().flex_1().child(self.new_folder_input.clone()))
                        .child(action_btn(
                            "vault-new-folder-ok",
                            "Create",
                            true,
                            true,
                            cx.listener(|view, _: &ClickEvent, _, cx| view.commit_new_folder(cx)),
                        )),
                )
            })
            .when(self.rename_entry_id.is_some(), |d| {
                d.child(
                    div()
                        .p(theme::s_8())
                        .rounded(theme::r_4())
                        .bg(theme::surface())
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .child(div().flex_1().child(self.rename_input.clone()))
                        .child(action_btn(
                            "vault-rename-ok",
                            "Save Name",
                            true,
                            true,
                            cx.listener(|view, _: &ClickEvent, _, cx| view.commit_rename(cx)),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_4())
                            .child(
                                div()
                                    .w(px(180.))
                                    .px(theme::s_8())
                                    .py(theme::s_4())
                                    .rounded(theme::r_4())
                                    .bg(theme::surface())
                                    .border_1()
                                    .border_color(theme::line())
                                    .child(self.search_input.clone()),
                            )
                            .child(view_btn("vault-view-list", "List", BrowserView::List))
                            .child(view_btn("vault-view-sm", "Sm", BrowserView::GridSmall))
                            .child(view_btn("vault-view-md", "Md", BrowserView::GridMedium))
                            .child(view_btn("vault-view-lg", "Lg", BrowserView::GridLarge))
                            .child(action_btn(
                                "vault-preview-toggle",
                                if self.preview_open {
                                    "Hide Preview"
                                } else {
                                    "Preview"
                                },
                                self.preview_open,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.preview_open = !view.preview_open;
                                    if view.preview_open {
                                        if let Some(sel) = view.selected_entry_id.clone() {
                                            if let Some(entry) = view
                                                .unlocked_entries
                                                .iter()
                                                .find(|e| e.id == sel)
                                                .cloned()
                                            {
                                                view.request_preview(entry, cx);
                                            }
                                        }
                                    }
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(theme::s_12())
                    .on_scroll(cx.listener(|view, ev: &ScrollEvent, _, cx| {
                        if ev.modifiers.control || ev.modifiers.platform {
                            let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                            if dy > 0.0 {
                                view.browser_view = view.browser_view.zoom_in();
                                cx.notify();
                                cx.stop_propagation();
                            } else if dy < 0.0 {
                                view.browser_view = view.browser_view.zoom_out();
                                cx.notify();
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .rounded(theme::r_8())
                            .bg(theme::surface())
                            .border_1()
                            .border_color(theme::line())
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .when(view_mode == BrowserView::List, |d| {
                                d.child(
                                    div()
                                        .px(theme::s_12())
                                        .py(theme::s_8())
                                        .border_b_1()
                                        .border_color(theme::line())
                                        .flex()
                                        .items_center()
                                        .text_size(theme::fs_11())
                                        .font_weight(theme::FW_STRONG)
                                        .text_color(theme::text_muted())
                                        .child(div().flex_1().child("Name"))
                                        .child(div().w(px(100.)).child("Type"))
                                        .child(div().w(px(90.)).child("Size")),
                                )
                            })
                            .child(items_surface),
                    )
                    .when(self.preview_open, |d| {
                        d.child(self.render_preview_pane(cx))
                    }),
            )
            .child(
                div()
                    .text_size(theme::fs_11())
                    .text_color(theme::text_muted())
                    .child(format!(
                        "{} item(s) • Ctrl + Scroll to resize • Right-click for menu • Previews stay in RAM only",
                        entries.len()
                    )),
            )
            .into_any_element()
    }

    fn render_browser_items(
        &self,
        entries: &[VaultEntry],
        view_mode: BrowserView,
        query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if entries.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(theme::s_24())
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .child(if query.is_empty() {
                    "This vault folder is empty. Create a folder or use “Move to Vault” on ordinary files."
                } else {
                    "No items match your filter."
                })
                .into_any_element()
        } else if view_mode == BrowserView::List {
            div()
                .id("vault-browser-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(entries.iter().enumerate().map(|(idx, entry)| {
                    let is_sel = self.selected_entry_id.as_deref() == Some(&entry.id);
                    let id = entry.id.clone();
                    let id_open = entry.id.clone();
                    let id_ctx = entry.id.clone();
                    let name_open = entry.name.clone();
                    let entry_preview = entry.clone();
                    let is_folder = entry.kind == VaultEntryKind::Folder;
                    let icon = if is_folder {
                        Icon::Folder
                    } else {
                        Icon::PageLine
                    };
                    let kind_label = if is_folder { "Folder" } else { "Encrypted file" };
                    let size_label = if is_folder {
                        "—".to_owned()
                    } else {
                        format_bytes(entry.size)
                    };
                    div()
                        .id(("vault-row", idx))
                        .px(theme::s_12())
                        .py(theme::s_8())
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(theme::selection()))
                        .when(!is_sel, |d| d.hover(|s| s.bg(theme::wash())))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                                view.touch_activity();
                                view.selected_entry_id = Some(id_ctx.clone());
                                view.context_menu = Some((id_ctx.clone(), ev.position));
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        )
                        .on_click(cx.listener(move |view, e: &ClickEvent, _, cx| {
                            view.touch_activity();
                            view.context_menu = None;
                            if e.click_count() >= 2 && is_folder {
                                view.open_folder(id_open.clone(), name_open.clone(), cx);
                            } else {
                                view.selected_entry_id = Some(id.clone());
                                if !is_folder && view.preview_open {
                                    view.request_preview(entry_preview.clone(), cx);
                                }
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .child(
                                    svg()
                                        .path(icon.path())
                                        .size(theme::icon())
                                        .flex_none()
                                        .text_color(if is_folder {
                                            theme::signal()
                                        } else {
                                            theme::text_muted()
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme::fs_13())
                                        .child(entry.name.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(100.))
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(kind_label),
                        )
                        .child(
                            div()
                                .w(px(90.))
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(size_label),
                        )
                }))
                .into_any_element()
        } else {
            let (tile_w, icon_sz) = match view_mode {
                BrowserView::GridSmall => (128.0_f32, 28.0_f32),
                BrowserView::GridMedium => (164.0_f32, 40.0_f32),
                BrowserView::GridLarge | BrowserView::List => (212.0_f32, 56.0_f32),
            };
            div()
                .id("vault-browser-grid-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(theme::s_12())
                .flex()
                .flex_wrap()
                .items_start()
                .content_start()
                .gap(theme::s_12())
                .children(entries.iter().enumerate().map(|(idx, entry)| {
                    let is_sel = self.selected_entry_id.as_deref() == Some(&entry.id);
                    let id = entry.id.clone();
                    let id_open = entry.id.clone();
                    let id_ctx = entry.id.clone();
                    let name_open = entry.name.clone();
                    let entry_preview = entry.clone();
                    let is_folder = entry.kind == VaultEntryKind::Folder;
                    let icon = if is_folder {
                        Icon::Folder
                    } else {
                        Icon::PageLine
                    };
                    div()
                        .id(("vault-tile", idx))
                        .w(px(tile_w))
                        .p(theme::s_12())
                        .rounded(theme::r_8())
                        .border_1()
                        .border_color(if is_sel {
                            theme::signal_line()
                        } else {
                            theme::line()
                        })
                        .bg(if is_sel {
                            theme::signal_wash()
                        } else {
                            theme::card()
                        })
                        .hover(|s| s.bg(theme::wash()))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(theme::s_8())
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                                view.touch_activity();
                                view.selected_entry_id = Some(id_ctx.clone());
                                view.context_menu = Some((id_ctx.clone(), ev.position));
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        )
                        .on_click(cx.listener(move |view, e: &ClickEvent, _, cx| {
                            view.touch_activity();
                            view.context_menu = None;
                            if e.click_count() >= 2 && is_folder {
                                view.open_folder(id_open.clone(), name_open.clone(), cx);
                            } else {
                                view.selected_entry_id = Some(id.clone());
                                if !is_folder && view.preview_open {
                                    view.request_preview(entry_preview.clone(), cx);
                                }
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .w(px(icon_sz + 18.))
                                .h(px(icon_sz + 18.))
                                .rounded(theme::r_8())
                                .bg(theme::surface())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(icon.path())
                                        .size(px(icon_sz))
                                        .text_color(if is_folder {
                                            theme::signal()
                                        } else {
                                            theme::text_muted()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_center()
                                .text_size(theme::fs_12())
                                .text_color(theme::text())
                                .child(entry.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(theme::text_muted())
                                .child(if is_folder {
                                    "Folder".to_owned()
                                } else {
                                    format_bytes(entry.size)
                                }),
                        )
                }))
                .into_any_element()
        }
    }

    #[expect(clippy::too_many_lines, reason = "GPUI per-vault settings form")]
    fn render_vault_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(cfg) = self.current_vault_setting(cx) else {
            return div().into_any_element();
        };
        let timeouts = [
            (0u32, "Manual only"),
            (5, "5 min"),
            (15, "15 min"),
            (30, "30 min"),
            (60, "1 hour"),
        ];

        div()
            .flex()
            .flex_col()
            .gap(theme::s_12())
            .max_w(px(620.))
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .font_weight(theme::FW_STRONG)
                            .child("Identity & Storage"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(theme::s_8())
                            .child(div().flex_1().child(field("Vault name", self.settings_name_input.clone())))
                            .child(action_btn(
                                "vault-save-name",
                                "Save Name",
                                true,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| view.save_vault_name(cx)),
                            )),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child(format!("Location: {}", cfg.path.display())),
                    ),
            )
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .font_weight(theme::FW_STRONG)
                            .child("Auto-Lock Triggers"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .children(timeouts.into_iter().map(|(mins, label)| {
                                let active = cfg.auto_lock_minutes == mins;
                                action_btn(
                                    if mins == 0 {
                                        "vault-timeout-0"
                                    } else if mins == 5 {
                                        "vault-timeout-5"
                                    } else if mins == 15 {
                                        "vault-timeout-15"
                                    } else if mins == 30 {
                                        "vault-timeout-30"
                                    } else {
                                        "vault-timeout-60"
                                    },
                                    label,
                                    active,
                                    true,
                                    cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        view.set_auto_lock_minutes(mins, cx);
                                    }),
                                )
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-win-lock-toggle",
                                if cfg.lock_on_win_lock {
                                    "Lock on Windows lock: On"
                                } else {
                                    "Lock on Windows lock: Off"
                                },
                                cfg.lock_on_win_lock,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| view.toggle_win_lock(cx)),
                            ))
                            .child(action_btn(
                                "vault-exit-lock-toggle",
                                if cfg.lock_on_exit {
                                    "Lock on app exit: On"
                                } else {
                                    "Lock on app exit: Off"
                                },
                                cfg.lock_on_exit,
                                true,
                                cx.listener(|view, _: &ClickEvent, _, cx| view.toggle_lock_on_exit(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .font_weight(theme::FW_STRONG)
                            .child("Change Password"),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child("Re-wraps the vault master key with a new password without re-encrypting your files."),
                    )
                    .child(field("Current password", self.cur_pass_input.clone()))
                    .child(field("New password", self.new_pass_input.clone()))
                    .child(field("Confirm new password", self.new_pass_confirm_input.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-change-password",
                                if self.busy {
                                    "Updating…"
                                } else {
                                    "Update Password"
                                },
                                true,
                                !self.busy,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.start_change_password(cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .font_weight(theme::FW_STRONG)
                            .child("Move or Copy Encrypted Vault"),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child("Copies ciphertext and verifies the header and file sizes before committing. Moving removes the old folder only after verification succeeds."),
                    )
                    .child(field("Destination folder path", self.relocate_dest_input.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(action_btn(
                                "vault-copy-storage",
                                "Copy Vault",
                                false,
                                !self.busy,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.start_relocate(false, cx);
                                }),
                            ))
                            .child(action_btn(
                                "vault-move-storage",
                                "Move Vault",
                                true,
                                !self.busy,
                                cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.start_relocate(true, cx);
                                }),
                            ))
                            .when(self.busy && self.relocate_cancel.is_some(), |d| {
                                d.child(action_btn(
                                    "vault-relocate-cancel",
                                    "Cancel",
                                    false,
                                    true,
                                    cx.listener(|view, _: &ClickEvent, _, cx| {
                                        view.cancel_relocate(cx);
                                    }),
                                ))
                            }),
                    ),
            )
            .child(
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_12())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_2())
                            .child(
                                div()
                                    .text_size(theme::fs_13())
                                    .font_weight(theme::FW_STRONG)
                                    .child("Remove from RustyArke"),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child("Unregisters this vault from RustyArke without deleting encrypted files on disk."),
                            ),
                    )
                    .child(action_btn(
                        "vault-remove-reg",
                        "Remove",
                        false,
                        !self.busy,
                        cx.listener(|view, _: &ClickEvent, _, cx| {
                            view.remove_vault_registration(cx);
                        }),
                    )),
            )
            .into_any_element()
    }
}

impl Focusable for VaultView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for VaultView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if let Some(vault) = &self.unlocked {
            self.render_unlocked(vault, cx)
        } else {
            match self.mode {
                Mode::Create => self.render_create(cx),
                Mode::AddExisting => self.render_add_existing(cx),
                Mode::ListUnlock => self.render_list_unlock(cx),
            }
        };
        let ctx_menu = self.render_context_menu(cx);
        div()
            .relative()
            .track_focus(&self.focus)
            .size_full()
            .p(theme::s_24())
            .text_color(theme::text())
            .on_key_down(cx.listener(|view, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && view.context_menu.is_some() {
                    view.context_menu = None;
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(body)
            .when(self.move_picker_open && !self.pending_move.is_empty(), |d| {
                d.child(self.render_move_picker_modal(cx))
            })
            .children(ctx_menu)
    }
}

impl Workspace {
    pub(super) fn vault_open(&self) -> bool {
        self.pages
            .vault
            .as_ref()
            .is_some_and(|p| self.shows(&p.owner))
    }

    pub(super) fn close_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.pages.vault.take() {
            self.dismiss_page(&page.owner, window, cx);
        }
    }

    pub(super) fn open_vault(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.pages.vault.as_ref().map(|p| p.owner.clone());
        if self.go_to_page(existing.as_ref(), window, cx) {
            return;
        }
        if new_tab {
            self.open_page_tab(window, cx);
        } else {
            self.clear_pages_here();
        }
        self.show_vault(window, cx);
        let view = self.active_view().clone();
        if view.update(cx, |e, _| e.enter_page(arke_core::NavPage::Vault, new_tab)) {
            self.note_navigation(view.entity_id(), cx);
        }
    }

    pub(super) fn show_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.owner_here(false, cx);
        let view = cx.new(VaultView::new);
        let focus = view.read(cx).focus.clone();
        self.pages.vault = Some(VaultPage { view, owner });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn vault_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.pages
            .vault
            .as_ref()
            .filter(|p| self.shows(&p.owner))
            .map(|p| p.view.read(cx).focus.clone())
    }

    pub(super) fn render_vault_page(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let page = self.pages.vault.as_ref().filter(|p| self.shows(&p.owner))?;
        let in_title = Self::tabs_in_title(cx);
        let top_bar = (!in_title).then(|| {
            let middle = Self::page_title_middle(
                "Vault".to_owned(),
                Icon::Lock,
                None,
                ["vault-drag", "vault-drag-end"],
                &cx.entity().downgrade(),
                window,
                cx,
            );
            div()
                .h(theme::h_bar())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                .pr(theme::s_8())
                .children(Self::page_lead(cx))
                .children(middle)
                .children(Self::page_caption(window, cx))
        });
        Some(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .children(top_bar)
                .child(div().flex_1().min_h_0().child(page.view.clone()))
                .into_any_element(),
        )
    }
}

fn backoff_duration(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::ZERO,
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(5),
        4 => Duration::from_secs(15),
        5 => Duration::from_secs(30),
        _ => Duration::from_secs(60),
    }
}

fn default_export_parent() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join("RestoredFromVault")
}

fn default_vault_parent() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join("RustyArkeVaults")
}

fn friendly_error(err: &VaultError) -> String {
    match err {
        VaultError::Exists => "A folder or file already exists at that destination.".to_owned(),
        VaultError::InvalidFormat => {
            "This folder is missing a valid RustyArke vault header or uses an unsupported format."
                .to_owned()
        }
        VaultError::Authentication => {
            "Incorrect password or authenticated vault data was modified.".to_owned()
        }
        VaultError::WeakPassword => "Password must contain at least 12 characters.".to_owned(),
        VaultError::Random => "Operating system random generator failed.".to_owned(),
        VaultError::Io(e) => format!("Filesystem error: {e}"),
        VaultError::Kdf => "Key derivation failed.".to_owned(),
        VaultError::InvalidName => {
            "Name cannot be empty, '.'/'..', or contain path separators.".to_owned()
        }
        VaultError::NameConflict => {
            "An item with that name already exists in this folder.".to_owned()
        }
        VaultError::NotFound => "The requested vault item could not be found.".to_owned(),
        VaultError::UnsupportedFileType => {
            "Symlinks, junctions, reparse points, and special files are not supported in vaults."
                .to_owned()
        }
        VaultError::Cancelled => "Vault operation was cancelled.".to_owned(),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn field(label: &'static str, input: Entity<TextInput>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(
            div()
                .text_size(theme::fs_12())
                .font_weight(theme::FW_STRONG)
                .text_color(theme::text())
                .child(label),
        )
        .child(
            div()
                .px(theme::s_12())
                .py(theme::s_8())
                .rounded(theme::r_4())
                .bg(theme::wash())
                .border_1()
                .border_color(theme::line())
                .child(input),
        )
        .into_any_element()
}

fn vault_door_emblem(unlocked: bool, size: f32) -> AnyElement {
    let inset = (size * 0.12).max(4.0);
    let dial = size * 0.56;
    let spoke_len = dial * 0.88;
    let spoke_w = (size * 0.045).max(2.0);
    let hinge_w = (size * 0.08).max(3.0);
    let hinge_h = (size * 0.16).max(6.0);
    let icon_sz = (dial * 0.42).max(12.0);
    let frame_bg = theme::blend(theme::surface(), theme::text(), 0.06);
    let door_bg = theme::blend(theme::card(), theme::text(), 0.02);
    let dial_bg = theme::blend(theme::surface(), theme::signal(), if unlocked { 0.16 } else { 0.08 });
    let edge = if unlocked {
        theme::signal_line()
    } else {
        theme::line_strong()
    };

    div()
        .relative()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded(px((size * 0.18).max(7.0)))
        .bg(frame_bg)
        .border_1()
        .border_color(edge)
        .flex()
        .items_center()
        .justify_center()
        // Left steel hinges
        .child(
            div()
                .absolute()
                .left(px(-hinge_w * 0.45))
                .top(px(size * 0.22))
                .w(px(hinge_w))
                .h(px(hinge_h))
                .rounded(px(2.))
                .bg(edge),
        )
        .child(
            div()
                .absolute()
                .left(px(-hinge_w * 0.45))
                .bottom(px(size * 0.22))
                .w(px(hinge_w))
                .h(px(hinge_h))
                .rounded(px(2.))
                .bg(edge),
        )
        // Recessed inner vault door
        .child(
            div()
                .w(px(size - inset * 2.0))
                .h(px(size - inset * 2.0))
                .rounded(px((size * 0.12).max(5.0)))
                .bg(door_bg)
                .border_1()
                .border_color(theme::line())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .w(px(dial))
                        .h(px(dial))
                        .rounded(theme::R_FULL)
                        .bg(dial_bg)
                        .border_1()
                        .border_color(edge)
                        .flex()
                        .items_center()
                        .justify_center()
                        // Wheel spokes
                        .child(
                            div()
                                .absolute()
                                .w(px(spoke_len))
                                .h(px(spoke_w))
                                .rounded(theme::R_FULL)
                                .bg(edge),
                        )
                        .child(
                            div()
                                .absolute()
                                .w(px(spoke_w))
                                .h(px(spoke_len))
                                .rounded(theme::R_FULL)
                                .bg(edge),
                        )
                        // Center hub & lock icon
                        .child(
                            div()
                                .relative()
                                .w(px(dial * 0.62))
                                .h(px(dial * 0.62))
                                .rounded(theme::R_FULL)
                                .bg(theme::card())
                                .border_1()
                                .border_color(edge)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(Icon::Lock.path())
                                        .size(px(icon_sz))
                                        .text_color(theme::signal()),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn trust_item(label: &'static str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(theme::s_8())
        .child(
            svg()
                .path(Icon::Lock.path())
                .size(px(13.))
                .text_color(theme::signal()),
        )
        .child(
            div()
                .text_size(theme::fs_11())
                .text_color(theme::text_muted())
                .child(label),
        )
        .into_any_element()
}

fn security_chip(label: &'static str) -> AnyElement {
    div()
        .px(theme::s_8())
        .py(theme::s_2())
        .rounded(theme::R_FULL)
        .bg(theme::surface())
        .border_1()
        .border_color(theme::line())
        .text_size(theme::fs_11())
        .text_color(theme::text_muted())
        .child(label)
        .into_any_element()
}

fn vault_hero_banner(
    title: &'static str,
    subtitle: &'static str,
    unlocked: bool,
    right_panel: AnyElement,
) -> AnyElement {
    div()
        .p(theme::s_24())
        .rounded(theme::r_8())
        .bg(theme::card())
        .border_1()
        .border_color(theme::line())
        .flex()
        .items_center()
        .justify_between()
        .gap(theme::s_24())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(theme::s_20())
                .child(vault_door_emblem(unlocked, 76.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .child(
                                    div()
                                        .text_size(px(24.))
                                        .font_weight(theme::FW_STRONG)
                                        .text_color(theme::text())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .px(theme::s_8())
                                        .py(theme::s_2())
                                        .rounded(theme::R_FULL)
                                        .bg(theme::wash())
                                        .text_size(theme::fs_11())
                                        .text_color(theme::text_muted())
                                        .child("Encrypted"),
                                ),
                        )
                        .child(
                            div()
                                .text_size(theme::fs_13())
                                .text_color(theme::text_muted())
                                .child(subtitle),
                        )
                        .child(
                            div()
                                .pt(theme::s_4())
                                .flex()
                                .flex_wrap()
                                .gap(theme::s_8())
                                .child(security_chip("AES-256-GCM"))
                                .child(security_chip("Argon2id KDF"))
                                .child(security_chip("Zero-Knowledge Local")),
                        ),
                ),
        )
        .child(right_panel)
        .into_any_element()
}

fn error_banner(msg: &String) -> AnyElement {
    div()
        .p(theme::s_12())
        .rounded(theme::r_4())
        .bg(theme::danger_wash(false))
        .border_1()
        .border_color(theme::danger_line())
        .text_size(theme::fs_12())
        .text_color(theme::danger())
        .child(msg.clone())
        .into_any_element()
}

fn info_banner(msg: &String) -> AnyElement {
    div()
        .p(theme::s_12())
        .rounded(theme::r_4())
        .bg(theme::signal_wash())
        .border_1()
        .border_color(theme::signal_line())
        .text_size(theme::fs_12())
        .text_color(theme::text())
        .child(msg.clone())
        .into_any_element()
}

fn action_btn(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    primary: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(theme::s_12())
        .py(theme::s_8())
        .rounded(theme::r_4())
        .border_1()
        .border_color(if primary {
            theme::signal_line()
        } else {
            theme::line()
        })
        .bg(if primary {
            theme::signal_wash()
        } else {
            theme::surface()
        })
        .hover(|s| s.bg(theme::wash()))
        .text_size(theme::fs_12())
        .text_color(theme::text())
        .font_weight(if primary {
            theme::FW_STRONG
        } else {
            gpui::FontWeight::NORMAL
        })
        .when(!enabled, |d| d.opacity(0.5))
        .when(enabled, |d| d.cursor_pointer().on_click(on_click))
        .child(label.into())
        .into_any_element()
}
