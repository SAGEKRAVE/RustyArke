//! Undo History window: displays recent reversible file operations from `UndoHistory`.

use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};
use rust_i18n::t;

use crate::explorer::ops::UndoHistory;
use crate::theme;

/// Opens a dedicated Undo History window listing recent reversible operations.
pub(crate) fn open(cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(520.), px(420.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        |_, cx| cx.new(|_| UndoHistoryView),
    );
}

struct UndoHistoryView;

impl Render for UndoHistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<(u64, String)> = UndoHistory::snapshot(cx);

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
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::s_2())
                            .child(
                                div()
                                    .text_size(theme::fs_15())
                                    .font_weight(theme::FW_STRONG)
                                    .child("Undo History"),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child("Recent reversible file operations across tabs and windows."),
                            ),
                    )
                    .child(
                        div()
                            .id("undo-history-refresh")
                            .px(theme::s_12())
                            .py(theme::s_4())
                            .rounded(theme::r_4())
                            .bg(theme::surface())
                            .border_1()
                            .border_color(theme::line())
                            .hover(|s| s.bg(theme::wash()))
                            .cursor_pointer()
                            .text_size(theme::fs_12())
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.notify()))
                            .child("Refresh"),
                    ),
            )
            .child(if items.is_empty() {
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
                    .child("No reversible operations recorded yet.")
                    .into_any_element()
            } else {
                div()
                    .id("undo-history-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .children(items.into_iter().enumerate().map(|(ix, (id, verb))| {
                        let label = t!(&verb).into_owned();
                        div()
                            .id(("undo-row", ix))
                            .px(theme::s_12())
                            .py(theme::s_8())
                            .border_b_1()
                            .border_color(theme::line())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme::s_12())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme::s_8())
                                    .child(
                                        div()
                                            .text_size(theme::fs_11())
                                            .font_family(theme::mono_font())
                                            .text_color(theme::text_muted())
                                            .child(format!("#{id}")),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::fs_12())
                                            .text_color(theme::text())
                                            .child(label),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("undo-row-btn", ix))
                                    .px(theme::s_8())
                                    .py(theme::s_2())
                                    .rounded(theme::r_4())
                                    .bg(theme::card())
                                    .border_1()
                                    .border_color(theme::line())
                                    .hover(|s| s.bg(theme::wash()))
                                    .cursor_pointer()
                                    .text_size(theme::fs_11())
                                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                        for handle in cx.windows() {
                                            if let Some(root) =
                                                handle.downcast::<crate::workspace::Workspace>()
                                            {
                                                let _ = root.update(cx, |ws, _, cx| {
                                                    ws.active_view().update(cx, |view, cx| {
                                                        view.undo_op(id, cx);
                                                    });
                                                });
                                                break;
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child("Undo"),
                            )
                    }))
                    .into_any_element()
            })
    }
}
