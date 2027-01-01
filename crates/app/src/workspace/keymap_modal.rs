//! Keyboard Shortcuts reference window: lists all bindable commands and their active keys.

use gpui::{
    App, Context, Entity, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};

use crate::settings::SettingsStore;
use crate::text_input::TextInput;
use crate::theme;

/// Opens a dedicated Keyboard Shortcuts reference window.
pub(crate) fn open(cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(640.), px(520.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        |_, cx| cx.new(KeymapView::new),
    );
}

struct KeymapView {
    filter_input: Entity<TextInput>,
}

impl KeymapView {
    fn new(cx: &mut Context<Self>) -> Self {
        let filter_input = cx.new(|cx| TextInput::new("Filter commands or keys…", cx));
        cx.observe(&filter_input, |_, _, cx| cx.notify()).detach();
        Self { filter_input }
    }
}

impl Render for KeymapView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter_input.read(cx).text().trim().to_ascii_lowercase();
        let shortcuts = SettingsStore::global(cx).read(cx).settings.shortcuts.clone();
        let rows: Vec<(String, Option<String>)> = crate::commands::palette_order(&[])
            .into_iter()
            .map(|c| {
                let label = c.label();
                let key = crate::commands::shown_key(c, &shortcuts, cx);
                (label, key)
            })
            .filter(|(label, key)| {
                query.is_empty()
                    || label.to_ascii_lowercase().contains(&query)
                    || key
                        .as_deref()
                        .is_some_and(|k| k.to_ascii_lowercase().contains(&query))
            })
            .collect();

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
                            .child("Keyboard Shortcuts"),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child(format!("{} command(s) shown. Customize shortcuts in Settings.", rows.len())),
                    ),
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
            .child(
                div()
                    .id("keymap-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_col()
                    .children(rows.into_iter().map(|(label, key)| {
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
                            .child(div().text_color(theme::text()).child(label))
                            .when_some(key, |d, k| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px(theme::s_8())
                                        .py(px(1.))
                                        .rounded(theme::r_4())
                                        .bg(theme::card())
                                        .border_1()
                                        .border_color(theme::line())
                                        .font_family(theme::mono_font())
                                        .text_size(theme::fs_11())
                                        .text_color(theme::text_muted())
                                        .child(k),
                                )
                            })
                    })),
            )
    }
}
