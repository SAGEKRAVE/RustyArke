//! Duplicate File Finder window: two-stage scan (group by size -> SHA-256 only collisions)
//! on a background thread, showing reclaimable space and allowing safe removal of duplicates.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};
use sha2::{Digest, Sha256};

use crate::theme;

#[derive(Clone, Debug)]
struct DupeGroup {
    hash_short: String,
    file_size: u64,
    paths: Vec<PathBuf>,
}

/// Opens a dedicated Duplicate File Finder window scanning `root`.
pub(crate) fn open(root: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(760.), px(560.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| DupesView::new(root, cx)),
    );
}

struct DupesView {
    root: PathBuf,
    scanning: bool,
    groups: Vec<DupeGroup>,
    status: Option<String>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

impl DupesView {
    fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root,
            scanning: false,
            groups: Vec::new(),
            status: None,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        view.start_scan(cx);
        view
    }

    fn start_scan(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.scanning = true;
        self.groups.clear();
        self.status = None;
        self.error = None;
        let root = self.root.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { scan_duplicates(&root, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.scanning = false;
                match outcome {
                    Ok(groups) => {
                        let extra: usize = groups.iter().map(|g| g.paths.len().saturating_sub(1)).sum();
                        let reclaim: u64 = groups
                            .iter()
                            .map(|g| g.file_size * (g.paths.len().saturating_sub(1) as u64))
                            .sum();
                        view.status = Some(if groups.is_empty() {
                            "No duplicate files found.".to_owned()
                        } else {
                            format!(
                                "Found {} group(s) ({extra} duplicate copies, {} reclaimable).",
                                groups.len(),
                                format_bytes(reclaim)
                            )
                        });
                        view.groups = groups;
                    }
                    Err(msg) => view.error = Some(msg),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_duplicate(&mut self, group_ix: usize, path_ix: usize, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get_mut(group_ix) else {
            return;
        };
        if group.paths.len() <= 1 || path_ix >= group.paths.len() {
            return;
        }
        let target = group.paths.remove(path_ix);
        match fs::remove_file(&target) {
            Ok(()) => {
                self.status = Some(format!("Deleted duplicate: {}", target.display()));
                self.error = None;
                self.groups.retain(|g| g.paths.len() > 1);
            }
            Err(e) => {
                group.paths.insert(path_ix, target);
                self.error = Some(format!("Could not delete file: {e}"));
            }
        }
        cx.notify();
    }
}

impl Render for DupesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total_reclaim: u64 = self
            .groups
            .iter()
            .map(|g| g.file_size * (g.paths.len().saturating_sub(1) as u64))
            .sum();

        div()
            .size_full()
            .p(theme::s_20())
            .bg(theme::paper())
            .text_color(theme::text())
            .flex()
            .flex_col()
            .gap(theme::s_12())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_12())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_2())
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::fs_15())
                                    .font_weight(theme::FW_STRONG)
                                    .child("Duplicate File Finder"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(self.root.display().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .when(!self.groups.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px(theme::s_8())
                                        .py(theme::s_4())
                                        .rounded(theme::R_FULL)
                                        .bg(theme::signal_wash())
                                        .text_size(theme::fs_11())
                                        .font_weight(theme::FW_STRONG)
                                        .text_color(theme::signal())
                                        .child(format!("{} reclaimable", format_bytes(total_reclaim))),
                                )
                            })
                            .child(
                                div()
                                    .id("dupes-rescan")
                                    .px(theme::s_12())
                                    .py(theme::s_4())
                                    .rounded(theme::r_4())
                                    .bg(theme::surface())
                                    .border_1()
                                    .border_color(theme::line())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .text_size(theme::fs_12())
                                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                        if view.scanning {
                                            view.cancel.store(true, Ordering::Relaxed);
                                            view.scanning = false;
                                        } else {
                                            view.start_scan(cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(if self.scanning { "Cancel" } else { "Rescan" }),
                            ),
                    ),
            )
            .when_some(self.status.clone(), |d, msg| {
                d.child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::text_muted())
                        .child(msg),
                )
            })
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(theme::s_8())
                        .rounded(theme::r_4())
                        .bg(theme::danger_wash(false))
                        .border_1()
                        .border_color(theme::danger_line())
                        .text_size(theme::fs_11())
                        .text_color(theme::danger())
                        .child(err),
                )
            })
            .child(if self.scanning {
                div()
                    .flex_1()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child("Scanning file sizes and SHA-256 checksums…")
                    .into_any_element()
            } else if self.groups.is_empty() {
                div()
                    .flex_1()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child("No duplicate files found in this folder.")
                    .into_any_element()
            } else {
                div()
                    .id("dupes-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .children(self.groups.iter().enumerate().map(|(g_ix, group)| {
                        div()
                            .rounded(theme::r_8())
                            .bg(theme::card())
                            .border_1()
                            .border_color(theme::line())
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px(theme::s_12())
                                    .py(theme::s_4())
                                    .bg(theme::surface())
                                    .border_b_1()
                                    .border_color(theme::line())
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(format!(
                                        "{} copies • {} each",
                                        group.paths.len(),
                                        format_bytes(group.file_size)
                                    ))
                                    .child(
                                        div()
                                            .font_family(theme::mono_font())
                                            .child(format!("sha256:{}", group.hash_short)),
                                    ),
                            )
                            .children(group.paths.iter().enumerate().map(|(p_ix, path)| {
                                div()
                                    .px(theme::s_12())
                                    .py(theme::s_8())
                                    .border_b_1()
                                    .border_color(theme::line())
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme::s_8())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(theme::fs_12())
                                            .text_color(theme::text())
                                            .child(path.display().to_string()),
                                    )
                                    .child(
                                        div()
                                            .id(("dupe-del", g_ix * 1000 + p_ix))
                                            .flex_none()
                                            .px(theme::s_8())
                                            .py(theme::s_2())
                                            .rounded(theme::r_4())
                                            .bg(theme::danger_wash(false))
                                            .border_1()
                                            .border_color(theme::danger_line())
                                            .hover(|s| s.bg(theme::danger_wash(true)))
                                            .cursor_pointer()
                                            .text_size(theme::fs_11())
                                            .text_color(theme::danger())
                                            .on_click(cx.listener(
                                                move |view, _: &ClickEvent, _, cx| {
                                                    view.remove_duplicate(g_ix, p_ix, cx);
                                                },
                                            ))
                                            .child("Delete"),
                                    )
                            }))
                    }))
                    .into_any_element()
            })
    }
}

fn scan_duplicates(root: &Path, cancel: &AtomicBool) -> Result<Vec<DupeGroup>, String> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut visited: usize = 0;
    const MAX_FILES: usize = 25_000;
    collect_files(root, &mut by_size, &mut visited, MAX_FILES, cancel)?;

    let mut groups = Vec::new();
    for (size, paths) in by_size {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_owned());
        }
        if size == 0 || paths.len() < 2 {
            continue;
        }
        let mut by_hash: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for p in paths {
            if cancel.load(Ordering::Relaxed) {
                return Err("Scan cancelled.".to_owned());
            }
            if let Ok(hash) = sha256_file(&p, cancel) {
                by_hash.entry(hash).or_default().push(p);
            }
        }
        for (hash, dupes) in by_hash {
            if dupes.len() >= 2 {
                let mut short = String::with_capacity(12);
                for b in &hash[..6] {
                    use std::fmt::Write;
                    let _ = write!(&mut short, "{b:02x}");
                }
                groups.push(DupeGroup {
                    hash_short: short,
                    file_size: size,
                    paths: dupes,
                });
            }
        }
    }
    groups.sort_by_key(|g| {
        std::cmp::Reverse(g.file_size.saturating_mul(g.paths.len().saturating_sub(1) as u64))
    });
    Ok(groups)
}

fn collect_files(
    dir: &Path,
    by_size: &mut HashMap<u64, Vec<PathBuf>>,
    visited: &mut usize,
    max_files: usize,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled.".to_owned());
    }
    if *visited >= max_files {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in rd.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_owned());
        }
        if *visited >= max_files {
            break;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files(&path, by_size, visited, max_files, cancel)?;
        } else if meta.is_file() {
            *visited += 1;
            by_size.entry(meta.len()).or_default().push(path);
        }
    }
    Ok(())
}

fn sha256_file(path: &Path, cancel: &AtomicBool) -> Result<[u8; 32], String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_owned());
        }
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}
