//! Read-only Archive Browser window backed by `arke_core::archive::list_path`.

use std::path::PathBuf;

use arke_core::archive::{ArchiveListing, archive_kind, list_path};
use gpui::{
    App, Context, Entity, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};

use crate::text_input::TextInput;
use crate::theme;

const MAX_ITEMS: usize = 2000;

/// Opens a dedicated Archive Browser window for `archive_path`.
pub(crate) fn open(archive_path: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(740.), px(540.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| ArchiveView::new(archive_path, cx)),
    );
}

struct ArchiveView {
    path: PathBuf,
    loading: bool,
    listing: Option<ArchiveListing>,
    error: Option<String>,
    filter_input: Entity<TextInput>,
}

impl ArchiveView {
    fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let filter_input = cx.new(|cx| TextInput::new("Filter entries…", cx));
        cx.observe(&filter_input, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            path,
            loading: false,
            listing: None,
            error: None,
            filter_input,
        };
        view.load(cx);
        view
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let name = self
            .path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let Some(kind) = archive_kind(&name) else {
            self.error = Some(
                "Select a supported archive file (.zip, .7z, .tar, .tar.gz, .tar.xz, .rar, .iso)."
                    .to_owned(),
            );
            return;
        };
        self.loading = true;
        self.error = None;
        let path = self.path.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let decode = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                    list_path(kind, &path, MAX_ITEMS, &decode).map(ArchiveListing::into_tree_order)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                match outcome {
                    Ok(listing) => view.listing = Some(listing),
                    Err(e) => view.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ArchiveView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file_name = self
            .path
            .file_name()
            .map_or_else(
                || self.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
        let query = self.filter_input.read(cx).text().trim().to_ascii_lowercase();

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
                                    .child(format!("Archive — {file_name}")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(self.path.display().to_string()),
                            ),
                    )
                    .when_some(self.listing.as_ref(), |d, l| {
                        d.child(
                            div()
                                .px(theme::s_8())
                                .py(theme::s_4())
                                .rounded(theme::R_FULL)
                                .bg(theme::surface())
                                .border_1()
                                .border_color(theme::line())
                                .text_size(theme::fs_11())
                                .text_color(theme::text_muted())
                                .child(format!(
                                    "{} files • {} folders • {}",
                                    l.files,
                                    l.dirs,
                                    format_bytes(l.size)
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .px(theme::s_12())
                    .py(theme::s_4())
                    .rounded(theme::r_4())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .child(self.filter_input.clone()),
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
                    .child("Reading archive directory…")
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
            } else if let Some(listing) = &self.listing {
                let items: Vec<_> = listing
                    .items
                    .iter()
                    .filter(|it| query.is_empty() || it.path.to_ascii_lowercase().contains(&query))
                    .collect();
                if items.is_empty() {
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
                        .child("No matching entries.")
                        .into_any_element()
                } else {
                    div()
                        .id("archive-list-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .rounded(theme::r_8())
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::line())
                        .flex()
                        .flex_col()
                        .children(items.into_iter().map(|it| {
                            let is_dir = it.is_dir;
                            div()
                                .px(theme::s_12())
                                .py(theme::s_4())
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
                                        .text_color(if is_dir {
                                            theme::signal()
                                        } else {
                                            theme::text()
                                        })
                                        .child(it.path.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::fs_11())
                                        .text_color(theme::text_muted())
                                        .child(if is_dir {
                                            "Folder".to_owned()
                                        } else {
                                            format_bytes(it.size)
                                        }),
                                )
                        }))
                        .into_any_element()
                }
            } else {
                div().into_any_element()
            })
    }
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
