//! File Hash / Checksum window: computes MD5, SHA-256, and SHA-512 on a background thread
//! with cancellation, paste-to-verify matching, and one-click copy.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, Render, Window, WindowBounds, WindowOptions,
    div, prelude::*, px, size,
};
use sha2::{Digest, Sha256, Sha512};

use crate::text_input::TextInput;
use crate::theme;

#[derive(Clone, Debug)]
struct HashResults {
    bytes: u64,
    md5: String,
    sha256: String,
    sha512: String,
}

/// Opens a dedicated File Hash / Checksum window for `path`.
pub(crate) fn open(path: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(640.), px(460.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| HashView::new(path, cx)),
    );
}

struct HashView {
    path: PathBuf,
    computing: bool,
    results: Option<HashResults>,
    error: Option<String>,
    copied_msg: Option<String>,
    verify_input: Entity<TextInput>,
    cancel: Arc<AtomicBool>,
}

impl HashView {
    fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let verify_input = cx.new(|cx| TextInput::new("Paste expected hash to verify…", cx));
        cx.observe(&verify_input, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            path,
            computing: false,
            results: None,
            error: None,
            copied_msg: None,
            verify_input,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        view.start_hash(cx);
        view
    }

    fn start_hash(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.computing = true;
        self.error = None;
        self.copied_msg = None;
        let path = self.path.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { compute_hashes(&path, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.computing = false;
                match outcome {
                    Ok(res) => view.results = Some(res),
                    Err(msg) => view.error = Some(msg),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_value(&mut self, label: &'static str, value: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(value));
        self.copied_msg = Some(format!("Copied {label} to clipboard."));
        cx.notify();
    }

    fn hash_row(
        &self,
        id: &'static str,
        label: &'static str,
        value: &str,
        matched: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let val_copy = value.to_owned();
        div()
            .p(theme::s_12())
            .rounded(theme::r_8())
            .bg(if matched {
                theme::signal_wash()
            } else {
                theme::surface()
            })
            .border_1()
            .border_color(if matched {
                theme::signal_line()
            } else {
                theme::line()
            })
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
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .child(
                                div()
                                    .text_size(theme::fs_11())
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::text_muted())
                                    .child(label),
                            )
                            .when(matched, |d| {
                                d.child(
                                    div()
                                        .px(theme::s_8())
                                        .py(px(1.))
                                        .rounded(theme::R_FULL)
                                        .bg(theme::signal())
                                        .text_size(px(10.))
                                        .font_weight(theme::FW_STRONG)
                                        .text_color(gpui::white())
                                        .child("MATCH"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(id)
                            .px(theme::s_8())
                            .py(theme::s_2())
                            .rounded(theme::r_4())
                            .bg(theme::card())
                            .border_1()
                            .border_color(theme::line())
                            .hover(|s| s.bg(theme::wash()))
                            .cursor_pointer()
                            .text_size(theme::fs_11())
                            .text_color(theme::text())
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.copy_value(label, val_copy.clone(), cx);
                            }))
                            .child("Copy"),
                    ),
            )
            .child(
                div()
                    .text_size(theme::fs_11())
                    .font_family(theme::mono_font())
                    .text_color(theme::text())
                    .child(value.to_owned()),
            )
            .into_any_element()
    }
}

impl Render for HashView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file_name = self
            .path
            .file_name()
            .map_or_else(
                || self.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
        let expected = self
            .verify_input
            .read(cx)
            .text()
            .trim()
            .to_ascii_lowercase();

        let (md5_match, sha256_match, sha512_match) = match (&self.results, expected.is_empty()) {
            (Some(r), false) => (
                r.md5.eq_ignore_ascii_case(&expected),
                r.sha256.eq_ignore_ascii_case(&expected),
                r.sha512.eq_ignore_ascii_case(&expected),
            ),
            _ => (false, false, false),
        };
        let any_match = md5_match || sha256_match || sha512_match;

        div()
            .size_full()
            .p(theme::s_20())
            .bg(theme::card())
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
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::fs_15())
                                    .font_weight(theme::FW_STRONG)
                                    .child(format!("Checksums — {file_name}")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::fs_11())
                                    .text_color(theme::text_muted())
                                    .child(self.path.display().to_string()),
                            ),
                    )
                    .when(self.computing, |d| {
                        d.child(
                            div()
                                .id("hash-cancel")
                                .px(theme::s_12())
                                .py(theme::s_4())
                                .rounded(theme::r_4())
                                .bg(theme::surface())
                                .border_1()
                                .border_color(theme::line())
                                .cursor_pointer()
                                .text_size(theme::fs_12())
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    view.cancel.store(true, Ordering::Relaxed);
                                    view.computing = false;
                                    cx.notify();
                                }))
                                .child("Cancel"),
                        )
                    }),
            )
            .child(if self.computing {
                div()
                    .p(theme::s_24())
                    .rounded(theme::r_8())
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::line())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child("Computing MD5, SHA-256, and SHA-512…")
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
            } else if let Some(res) = self.results.clone() {
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(self.hash_row("hash-copy-md5", "MD5", &res.md5, md5_match, cx))
                    .child(self.hash_row("hash-copy-sha256", "SHA-256", &res.sha256, sha256_match, cx))
                    .child(self.hash_row("hash-copy-sha512", "SHA-512", &res.sha512, sha512_match, cx))
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .text_color(theme::text_muted())
                            .child(format!("{} bytes hashed", res.bytes)),
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_4())
                    .child(
                        div()
                            .text_size(theme::fs_11())
                            .font_weight(theme::FW_STRONG)
                            .text_color(theme::text_muted())
                            .child("Verify against expected hash"),
                    )
                    .child(
                        div()
                            .px(theme::s_12())
                            .py(theme::s_8())
                            .rounded(theme::r_4())
                            .bg(theme::surface())
                            .border_1()
                            .border_color(if !expected.is_empty() && !self.computing {
                                if any_match {
                                    theme::signal_line()
                                } else {
                                    theme::danger_line()
                                }
                            } else {
                                theme::line()
                            })
                            .child(self.verify_input.clone()),
                    )
                    .when(!expected.is_empty() && self.results.is_some(), |d| {
                        d.child(
                            div()
                                .text_size(theme::fs_11())
                                .text_color(if any_match {
                                    theme::signal()
                                } else {
                                    theme::danger()
                                })
                                .child(if any_match {
                                    "Verified: matches one of the computed checksums."
                                } else {
                                    "Mismatch: does not match MD5, SHA-256, or SHA-512."
                                }),
                        )
                    }),
            )
            .when_some(self.copied_msg.clone(), |d, msg| {
                d.child(
                    div()
                        .text_size(theme::fs_11())
                        .text_color(theme::signal())
                        .child(msg),
                )
            })
    }
}

fn compute_hashes(path: &PathBuf, cancel: &AtomicBool) -> Result<HashResults, String> {
    if path.is_dir() {
        return Err(
            "Select a single file to compute checksums — folders cannot be hashed directly."
                .to_owned(),
        );
    }
    let mut file = File::open(path).map_err(|e| format!("Could not open file: {e}"))?;
    let mut md5_ctx = md5::Context::new();
    let mut sha256_ctx = Sha256::new();
    let mut sha512_ctx = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".to_owned());
        }
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        let chunk = &buf[..n];
        md5_ctx.consume(chunk);
        sha256_ctx.update(chunk);
        sha512_ctx.update(chunk);
    }

    Ok(HashResults {
        bytes: total,
        md5: format!("{:x}", md5_ctx.finalize()),
        sha256: to_hex(&sha256_ctx.finalize()),
        sha512: to_hex(&sha512_ctx.finalize()),
    })
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
