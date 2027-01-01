//! Git Status Inspector window backed by `arke_core::git_status`.

use std::path::PathBuf;
use std::process::Command;

use arke_core::git_status::{GitFileState, GitRepoStatus, parse_porcelain_v2_z, repo_root};
use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};

use crate::theme;

/// Opens a dedicated Git Status Inspector window for the repo containing `dir`.
pub(crate) fn open(dir: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(680.), px(500.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| GitStatusView::new(dir, cx)),
    );
}

struct GitStatusView {
    dir: PathBuf,
    loading: bool,
    status: Option<GitRepoStatus>,
    error: Option<String>,
}

impl GitStatusView {
    fn new(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            dir,
            loading: false,
            status: None,
            error: None,
        };
        view.refresh(cx);
        view
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let dir = self.dir.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let Some(root) = repo_root(&dir) else {
                        return Err("This folder is not inside a Git repository.".to_owned());
                    };
                    let mut cmd = Command::new("git");
                    cmd.arg("-C")
                        .arg(&root)
                        .args(["status", "--porcelain=v2", "-z", "--branch"]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                    }
                    let output = cmd
                        .output()
                        .map_err(|e| format!("Failed to run git: {e}"))?;
                    if !output.status.success() {
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        return Err(format!("git status failed: {}", stderr.trim()));
                    }
                    Ok(parse_porcelain_v2_z(root, &output.stdout))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                match outcome {
                    Ok(st) => view.status = Some(st),
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for GitStatusView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                                    .flex()
                                    .items_center()
                                    .gap(theme::s_8())
                                    .child(
                                        div()
                                            .text_size(theme::fs_15())
                                            .font_weight(theme::FW_STRONG)
                                            .child("Git Status"),
                                    )
                                    .when_some(self.status.as_ref(), |d, st| {
                                        let ab = if st.ahead > 0 || st.behind > 0 {
                                            format!("  +{}/-{}", st.ahead, st.behind)
                                        } else {
                                            String::new()
                                        };
                                        d.child(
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
                                                .child(format!("{}{ab}", st.branch)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(
                                        self.status
                                            .as_ref()
                                            .map_or_else(
                                                || self.dir.display().to_string(),
                                                |s| s.root.display().to_string(),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("git-status-refresh")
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
                                view.refresh(cx);
                            }))
                            .child("Refresh"),
                    ),
            )
            .child(if self.loading {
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
                    .child("Checking repository status…")
                    .into_any_element()
            } else if let Some(err) = &self.error {
                div()
                    .p(theme::s_12())
                    .rounded(theme::r_8())
                    .bg(theme::danger_wash(false))
                    .border_1()
                    .border_color(theme::danger_line())
                    .text_size(theme::fs_12())
                    .text_color(theme::danger())
                    .child(err.clone())
                    .into_any_element()
            } else if let Some(st) = &self.status {
                let mut rows: Vec<(PathBuf, GitFileState)> = st
                    .files
                    .iter()
                    .filter(|&(_, &state)| state != GitFileState::Ignored)
                    .map(|(p, &s)| (p.clone(), s))
                    .collect();
                rows.sort_by(|a, b| a.0.cmp(&b.0));

                if rows.is_empty() {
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
                        .child("Working tree clean.")
                        .into_any_element()
                } else {
                    div()
                        .id("git-status-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .rounded(theme::r_8())
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::line())
                        .flex()
                        .flex_col()
                        .children(rows.into_iter().map(|(path, state)| {
                            let color = match state {
                                GitFileState::Conflicted | GitFileState::Deleted => theme::danger(),
                                GitFileState::Added | GitFileState::Modified | GitFileState::Renamed => {
                                    theme::signal()
                                }
                                GitFileState::Untracked | GitFileState::Ignored => {
                                    theme::text_muted()
                                }
                            };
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
                                        .font_family(theme::mono_font())
                                        .text_color(theme::text())
                                        .child(path.display().to_string()),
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
                                        .text_color(color)
                                        .child(state.label()),
                                )
                        }))
                        .into_any_element()
                }
            } else {
                div().into_any_element()
            })
    }
}
