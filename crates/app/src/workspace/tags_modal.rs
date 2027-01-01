//! File Tags window backed by `arke_core::tags`: assign/remove color tags on items and
//! browse all tagged files/folders filtered by color.

use std::path::PathBuf;

use arke_core::tags::{TagColor, TagStore};
use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};

use crate::theme;

fn tags_file_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join("RustyArke")
        .join("tags.json")
}

/// Opens a dedicated File Tags window targeting `target` (if any).
pub(crate) fn open(target: Option<PathBuf>, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(620.), px(480.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|_| TagsView::new(target)),
    );
}

struct TagsView {
    store_path: PathBuf,
    store: TagStore,
    target: Option<PathBuf>,
    filter: Option<TagColor>,
    status: Option<String>,
}

impl TagsView {
    fn new(target: Option<PathBuf>) -> Self {
        let store_path = tags_file_path();
        let store = TagStore::load(&store_path);
        Self {
            store_path,
            store,
            target,
            filter: None,
            status: None,
        }
    }

    fn set_tag(&mut self, color: TagColor, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.store.set(&target, color);
        if let Err(e) = self.store.save(&self.store_path) {
            self.status = Some(format!("Failed to save tag: {e}"));
        } else {
            self.status = Some(format!("Tagged as {}.", color.label()));
        }
        cx.notify();
    }

    fn clear_tag(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.store.remove(&target);
        let _ = self.store.save(&self.store_path);
        self.status = Some("Removed tag.".to_owned());
        cx.notify();
    }

    fn remove_path_tag(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.store.remove(&path);
        let _ = self.store.save(&self.store_path);
        cx.notify();
    }
}

impl Render for TagsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current_tag = self.target.as_ref().and_then(|p| self.store.get(p));
        let mut tagged_items: Vec<(TagColor, PathBuf)> = Vec::new();
        for color in TagColor::ALL {
            if self.filter.is_some() && self.filter != Some(color) {
                continue;
            }
            for p in self.store.paths_with(color) {
                tagged_items.push((color, p));
            }
        }
        tagged_items.sort_by(|a, b| a.1.cmp(&b.1));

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
                    .flex_col()
                    .gap(theme::s_2())
                    .child(
                        div()
                            .text_size(theme::fs_15())
                            .font_weight(theme::FW_STRONG)
                            .child("File Tags"),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child("Assign color tags locally for quick organization."),
                    ),
            )
            .when_some(self.target.clone(), |d, target| {
                d.child(
                    div()
                        .p(theme::s_12())
                        .rounded(theme::r_8())
                        .bg(theme::card())
                        .border_1()
                        .border_color(theme::line())
                        .flex()
                        .flex_col()
                        .gap(theme::s_8())
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::fs_12())
                                .font_weight(theme::FW_STRONG)
                                .child(target.display().to_string()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(theme::s_8())
                                .children(TagColor::ALL.into_iter().enumerate().map(|(ix, color)| {
                                    let active = current_tag == Some(color);
                                    div()
                                        .id(("tag-set", ix))
                                        .px(theme::s_8())
                                        .py(theme::s_4())
                                        .rounded(theme::R_FULL)
                                        .border_1()
                                        .border_color(if active {
                                            theme::signal_line()
                                        } else {
                                            theme::line()
                                        })
                                        .bg(if active {
                                            theme::signal_wash()
                                        } else {
                                            theme::surface()
                                        })
                                        .hover(|s| s.bg(theme::wash()))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(theme::s_4())
                                        .text_size(theme::fs_11())
                                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                            view.set_tag(color, cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(10.))
                                                .h(px(10.))
                                                .rounded(theme::R_FULL)
                                                .bg(gpui::rgb(color.rgb_hex())),
                                        )
                                        .child(color.label())
                                }))
                                .when(current_tag.is_some(), |d| {
                                    d.child(
                                        div()
                                            .id("tag-clear")
                                            .px(theme::s_8())
                                            .py(theme::s_4())
                                            .rounded(theme::r_4())
                                            .bg(theme::surface())
                                            .border_1()
                                            .border_color(theme::line())
                                            .cursor_pointer()
                                            .text_size(theme::fs_11())
                                            .text_color(theme::text_muted())
                                            .on_click(cx.listener(
                                                |view, _: &ClickEvent, _, cx| {
                                                    view.clear_tag(cx);
                                                },
                                            ))
                                            .child("Clear"),
                                    )
                                }),
                        ),
                )
            })
            .when_some(self.status.clone(), |d, msg| {
                d.child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::signal())
                        .child(msg),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(theme::s_4())
                    .child(
                        div()
                            .id("tag-filter-all")
                            .px(theme::s_8())
                            .py(theme::s_2())
                            .rounded(theme::R_FULL)
                            .border_1()
                            .border_color(if self.filter.is_none() {
                                theme::signal_line()
                            } else {
                                theme::line()
                            })
                            .bg(if self.filter.is_none() {
                                theme::signal_wash()
                            } else {
                                theme::surface()
                            })
                            .cursor_pointer()
                            .text_size(theme::fs_11())
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                view.filter = None;
                                cx.notify();
                            }))
                            .child("All"),
                    )
                    .children(TagColor::ALL.into_iter().enumerate().map(|(ix, color)| {
                        let active = self.filter == Some(color);
                        div()
                            .id(("tag-filter", ix))
                            .px(theme::s_8())
                            .py(theme::s_2())
                            .rounded(theme::R_FULL)
                            .border_1()
                            .border_color(if active {
                                theme::signal_line()
                            } else {
                                theme::line()
                            })
                            .bg(if active {
                                theme::signal_wash()
                            } else {
                                theme::surface()
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(theme::s_4())
                            .text_size(theme::fs_11())
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.filter = Some(color);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(8.))
                                    .h(px(8.))
                                    .rounded(theme::R_FULL)
                                    .bg(gpui::rgb(color.rgb_hex())),
                            )
                            .child(color.label())
                    })),
            )
            .child(if tagged_items.is_empty() {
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
                    .child("No tagged items yet.")
                    .into_any_element()
            } else {
                div()
                    .id("tags-list-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .children(tagged_items.into_iter().enumerate().map(|(ix, (color, path))| {
                        let p_rm = path.clone();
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
                                    .flex()
                                    .items_center()
                                    .gap(theme::s_8())
                                    .child(
                                        div()
                                            .w(px(10.))
                                            .h(px(10.))
                                            .flex_none()
                                            .rounded(theme::R_FULL)
                                            .bg(gpui::rgb(color.rgb_hex())),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(theme::fs_12())
                                            .text_color(theme::text())
                                            .child(path.display().to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("tag-rm", ix))
                                    .flex_none()
                                    .px(theme::s_8())
                                    .py(theme::s_2())
                                    .rounded(theme::r_4())
                                    .bg(theme::card())
                                    .border_1()
                                    .border_color(theme::line())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        view.remove_path_tag(p_rm.clone(), cx);
                                    }))
                                    .child("Remove"),
                            )
                    }))
                    .into_any_element()
            })
    }
}
