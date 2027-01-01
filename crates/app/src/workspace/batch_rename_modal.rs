//! Batch rename window backed by `arke_core::batch_rename::compute_batch`.

use std::path::PathBuf;

use arke_core::batch_rename::{RenameCase, RenameMode, RenameValidationError, compute_batch};
use gpui::{
    App, ClickEvent, Context, Entity, Render, Window, WindowBounds, WindowOptions, div, prelude::*,
    px, size,
};

use crate::text_input::TextInput;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Pattern,
    FindReplace,
    Case,
    PrefixSuffix,
}

/// Opens a dedicated Batch Rename window for `names` inside `dir`.
pub(crate) fn open(dir: PathBuf, names: Vec<String>, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(640.), px(520.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| BatchRenameView::new(dir, names, cx)),
    );
}

struct BatchRenameView {
    dir: PathBuf,
    names: Vec<String>,
    tab: Tab,
    case: RenameCase,
    include_ext: bool,
    primary_input: Entity<TextInput>,
    secondary_input: Entity<TextInput>,
    status: Option<String>,
}

impl BatchRenameView {
    fn new(dir: PathBuf, names: Vec<String>, cx: &mut Context<Self>) -> Self {
        let primary_input = cx.new(|cx| {
            let mut input = TextInput::new("Pattern / Find / Prefix", cx);
            input.set_text("{name}_{n:03}", cx);
            input
        });
        let secondary_input = cx.new(|cx| TextInput::new("Replace / Suffix", cx));
        Self {
            dir,
            names,
            tab: Tab::Pattern,
            case: RenameCase::Lower,
            include_ext: false,
            primary_input,
            secondary_input,
            status: None,
        }
    }

    fn mode(&self, cx: &App) -> RenameMode {
        let a = self.primary_input.read(cx).text().to_owned();
        let b = self.secondary_input.read(cx).text().to_owned();
        match self.tab {
            Tab::Pattern => RenameMode::Pattern {
                pattern: a,
                start: 1,
                step: 1,
            },
            Tab::FindReplace => RenameMode::FindReplace {
                find: a,
                replace: b,
                case_insensitive: true,
            },
            Tab::Case => RenameMode::Case(self.case),
            Tab::PrefixSuffix => RenameMode::PrefixSuffix {
                prefix: a,
                suffix: b,
            },
        }
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preview = compute_batch(&self.names, &self.mode(cx), self.include_ext, &[]);
        if preview.iter().any(Result::is_err) {
            self.status = Some("Fix validation errors before applying.".to_owned());
            cx.notify();
            return;
        }
        let pairs: Vec<(PathBuf, PathBuf)> = self
            .names
            .iter()
            .zip(preview.into_iter().flatten())
            .filter(|(old, new)| *old != new)
            .map(|(old, new)| (self.dir.join(old), self.dir.join(new)))
            .collect();
        let mut renamed = 0usize;
        for (src, dst) in pairs {
            if let Err(err) = std::fs::rename(&src, &dst) {
                self.status = Some(format!("Failed on {}: {err}", src.display()));
                cx.notify();
                return;
            }
            renamed += 1;
        }
        self.status = Some(format!("Renamed {renamed} item(s)."));
        window.remove_window();
    }
}

impl Render for BatchRenameView {
    #[expect(clippy::too_many_lines, reason = "GPUI render method")]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = compute_batch(&self.names, &self.mode(cx), self.include_ext, &[]);
        let has_err = preview.iter().any(Result::is_err);

        let tab_btn = |id: &'static str, label: &'static str, tab: Tab| {
            let active = self.tab == tab;
            div()
                .id(id)
                .px(theme::s_8())
                .py(theme::s_4())
                .rounded(theme::r_4())
                .when(active, |d| d.bg(theme::surface()))
                .text_size(theme::fs_12())
                .font_weight(if active {
                    theme::FW_STRONG
                } else {
                    gpui::FontWeight::NORMAL
                })
                .cursor_pointer()
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    v.tab = tab;
                    cx.notify();
                }))
                .child(label)
        };

        div()
            .size_full()
            .p(theme::s_16())
            .bg(theme::surface())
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
                            .text_size(theme::fs_14())
                            .font_weight(theme::FW_STRONG)
                            .child(format!("Batch rename ({} items)", self.names.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(theme::s_4())
                            .child(tab_btn("br-pat", "Pattern", Tab::Pattern))
                            .child(tab_btn("br-fr", "Find/Replace", Tab::FindReplace))
                            .child(tab_btn("br-case", "Case", Tab::Case))
                            .child(tab_btn("br-ps", "Prefix/Suffix", Tab::PrefixSuffix)),
                    ),
            )
            .when(self.tab != Tab::Case, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(theme::s_8())
                        .child(div().flex_1().child(self.primary_input.clone()))
                        .when(
                            matches!(self.tab, Tab::FindReplace | Tab::PrefixSuffix),
                            |d| d.child(div().flex_1().child(self.secondary_input.clone())),
                        ),
                )
            })
            .when(self.tab == Tab::Case, |d| {
                d.child(
                    div().flex().gap(theme::s_8()).children(
                        [
                            ("Lower", RenameCase::Lower),
                            ("Upper", RenameCase::Upper),
                            ("Title", RenameCase::Title),
                        ]
                        .into_iter()
                        .map(|(lbl, c)| {
                            div()
                                .id(("br-c", c as usize))
                                .px(theme::s_8())
                                .py(theme::s_4())
                                .rounded(theme::r_4())
                                .when(self.case == c, |d| d.bg(theme::surface()))
                                .text_size(theme::fs_12())
                                .cursor_pointer()
                                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                    v.case = c;
                                    cx.notify();
                                }))
                                .child(lbl)
                        }),
                    ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(theme::s_4())
                    .children(self.names.iter().zip(preview).take(14).map(|(old, res)| {
                        let (right, is_err) = match res {
                            Ok(new) => (new, false),
                            Err(RenameValidationError::Empty) => ("<empty>".to_owned(), true),
                            Err(RenameValidationError::InvalidChars) => {
                                ("<invalid chars>".to_owned(), true)
                            }
                            Err(RenameValidationError::Collision) => {
                                ("<collision>".to_owned(), true)
                            }
                        };
                        div()
                            .flex()
                            .justify_between()
                            .text_size(theme::fs_12())
                            .child(old.clone())
                            .child(
                                div()
                                    .text_color(if is_err {
                                        gpui::rgb(0xE5484D)
                                    } else {
                                        theme::text_muted()
                                    })
                                    .child(format!("-> {right}")),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(self.status.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .id("br-apply")
                            .px(theme::s_12())
                            .py(theme::s_4())
                            .rounded(theme::r_4())
                            .bg(theme::surface())
                            .text_size(theme::fs_12())
                            .font_weight(theme::FW_STRONG)
                            .when(!has_err, |d| {
                                d.cursor_pointer().on_click(cx.listener(
                                    |v, _: &ClickEvent, window, cx| {
                                        v.apply(window, cx);
                                    },
                                ))
                            })
                            .child("Apply"),
                    ),
            )
    }
}
