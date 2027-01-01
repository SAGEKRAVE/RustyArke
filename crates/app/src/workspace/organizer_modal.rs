//! Smart Organizer window backed by `arke_core::organize`: preview-first auto-sorting
//! into category subfolders with full undo support.

use std::path::PathBuf;
use std::time::SystemTime;

use arke_core::organize::{
    FileCategory, OrganizeRule, OrganizeUndo, PlannedStep, RuleAction, RuleCondition, apply_moves,
    preview_plan, undo_moves,
};
use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};

use crate::theme;

/// Opens a dedicated Smart Organizer window for `root`.
pub(crate) fn open(root: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(720.), px(540.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|_| OrganizerView::new(root)),
    );
}

fn default_rules() -> Vec<OrganizeRule> {
    let cat_rule = |name: &str, cat: FileCategory, folder: &str| OrganizeRule {
        name: name.to_owned(),
        enabled: true,
        auto_run: false,
        conditions: vec![RuleCondition::Category(cat)],
        action: RuleAction::MoveToSubfolder(folder.to_owned()),
    };
    vec![
        cat_rule("Images", FileCategory::Images, "Images"),
        cat_rule("Videos", FileCategory::Videos, "Videos"),
        cat_rule("Audio", FileCategory::Audio, "Audio"),
        cat_rule("Documents", FileCategory::Documents, "Documents"),
        cat_rule("Archives", FileCategory::Archives, "Archives"),
        cat_rule("Code", FileCategory::Code, "Code"),
    ]
}

struct OrganizerView {
    root: PathBuf,
    rules: Vec<OrganizeRule>,
    plan: Vec<PlannedStep>,
    last_undo: Option<OrganizeUndo>,
    status: Option<String>,
    error: Option<String>,
}

impl OrganizerView {
    fn new(root: PathBuf) -> Self {
        let rules = default_rules();
        let plan = preview_plan(&root, &rules, SystemTime::now()).unwrap_or_default();
        Self {
            root,
            rules,
            plan,
            last_undo: None,
            status: None,
            error: None,
        }
    }

    fn refresh_plan(&mut self) {
        match preview_plan(&self.root, &self.rules, SystemTime::now()) {
            Ok(plan) => {
                self.plan = plan;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Preview failed: {e}")),
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.plan.is_empty() {
            return;
        }
        match apply_moves(&self.plan) {
            Ok(undo) => {
                let count = undo.moves.len();
                self.last_undo = Some(undo);
                self.status = Some(format!("Organized {count} file(s). Click Undo to revert."));
                self.error = None;
                self.refresh_plan();
            }
            Err(e) => self.error = Some(format!("Organize failed: {e}")),
        }
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(rec) = self.last_undo.take() else {
            return;
        };
        match undo_moves(&rec) {
            Ok(()) => {
                self.status = Some("Reverted last organize run.".to_owned());
                self.error = None;
                self.refresh_plan();
            }
            Err(e) => {
                self.last_undo = Some(rec);
                self.error = Some(format!("Undo failed: {e}"));
            }
        }
        cx.notify();
    }
}

impl Render for OrganizerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.plan.len();
        let has_undo = self.last_undo.is_some();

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
                                    .child("Smart Organizer"),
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
                            .when(has_undo, |d| {
                                d.child(
                                    div()
                                        .id("org-undo")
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
                                            view.undo(cx);
                                        }))
                                        .child("Undo Last Run"),
                                )
                            })
                            .child(
                                div()
                                    .id("org-apply")
                                    .px(theme::s_12())
                                    .py(theme::s_4())
                                    .rounded(theme::r_4())
                                    .bg(theme::signal())
                                    .text_size(theme::fs_12())
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(gpui::white())
                                    .when(count == 0, |d| d.opacity(0.5))
                                    .when(count > 0, |d| {
                                        d.cursor_pointer().on_click(cx.listener(
                                            |view, _: &ClickEvent, _, cx| {
                                                view.apply(cx);
                                            },
                                        ))
                                    })
                                    .child(format!("Apply ({count})")),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(theme::s_8())
                    .children(self.rules.iter().enumerate().map(|(ix, rule)| {
                        let on = rule.enabled;
                        div()
                            .id(("org-rule", ix))
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .rounded(theme::R_FULL)
                            .border_1()
                            .border_color(if on {
                                theme::signal_line()
                            } else {
                                theme::line()
                            })
                            .bg(if on {
                                theme::signal_wash()
                            } else {
                                theme::surface()
                            })
                            .cursor_pointer()
                            .text_size(theme::fs_11())
                            .text_color(if on {
                                theme::signal()
                            } else {
                                theme::text_muted()
                            })
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                if let Some(r) = view.rules.get_mut(ix) {
                                    r.enabled = !r.enabled;
                                    view.refresh_plan();
                                    cx.notify();
                                }
                            }))
                            .child(rule.name.clone())
                    })),
            )
            .when_some(self.status.clone(), |d, msg| {
                d.child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::signal())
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
            .child(if self.plan.is_empty() {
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
                    .child("No files match the selected categories in this folder.")
                    .into_any_element()
            } else {
                div()
                    .id("org-preview-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .children(self.plan.iter().map(|step| {
                        let file_name = step
                            .src
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        let dest_name = step
                            .dst
                            .as_ref()
                            .and_then(|d| d.parent().and_then(|p| p.file_name()))
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        div()
                            .px(theme::s_12())
                            .py(theme::s_8())
                            .border_b_1()
                            .border_color(theme::line())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme::s_12())
                            .text_size(theme::fs_12())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::text())
                                    .child(file_name),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px(theme::s_8())
                                    .py(px(1.))
                                    .rounded(theme::R_FULL)
                                    .bg(theme::card())
                                    .border_1()
                                    .border_color(theme::line())
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(format!("-> {dest_name}/")),
                            )
                    }))
                    .into_any_element()
            })
            .child(
                div()
                    .text_size(theme::fs_11())
                    .text_color(theme::text_muted())
                    .child("Skips partial downloads, hidden files, and symlinks. Never overwrites existing files."),
            )
    }
}
