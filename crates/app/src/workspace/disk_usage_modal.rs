//! Disk usage treemap window backed by `arke_core::disk_usage::scan_tree`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::disk_usage::{DiskNode, UsageMetric, scan_tree};
use arke_core::treemap::Rect;
use gpui::{
    App, ClickEvent, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};

use crate::theme;

const PALETTE: [u32; 8] = [
    0x2B5B84, 0x3A7D44, 0x8F4E8B, 0xB86B2B, 0x2F7E79, 0x7A5C3E, 0x4E6196, 0x9E4747,
];

/// Opens a dedicated Disk Usage Treemap window for `root`.
pub(crate) fn open(root: PathBuf, cx: &mut App) {
    let bounds = WindowBounds::Windowed(gpui::Bounds::centered(None, size(px(800.), px(620.)), cx));
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| DiskUsageView::new(root, cx)),
    );
}

struct DiskUsageView {
    root_path: PathBuf,
    tree: Option<DiskNode>,
    trail: Vec<usize>,
    metric: UsageMetric,
    cancel: Arc<AtomicBool>,
    scanning: bool,
}

impl DiskUsageView {
    fn new(root_path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root_path,
            tree: None,
            trail: Vec::new(),
            metric: UsageMetric::Logical,
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: false,
        };
        view.start_scan(cx);
        view
    }

    fn start_scan(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.scanning = true;
        let root = self.root_path.clone();
        let metric = self.metric;
        cx.spawn(async move |this, cx| {
            let node = cx
                .background_executor()
                .spawn(async move { scan_tree(&root, 4096, metric, &cancel).ok() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.tree = node;
                view.trail.clear();
                view.scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn current_node(&self) -> Option<&DiskNode> {
        let mut cur = self.tree.as_ref()?;
        for &ix in &self.trail {
            cur = cur.children.get(ix)?;
        }
        Some(cur)
    }
}

impl Render for DiskUsageView {
    #[expect(clippy::too_many_lines, reason = "GPUI render method")]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current_node();
        let total = current.map_or(0, |n| n.bytes(self.metric));
        let title_path = current.map_or_else(
            || self.root_path.display().to_string(),
            |n| n.path.display().to_string(),
        );

        let rects: Vec<(usize, String, u64, bool, Rect)> = current.map_or_default(|node| {
            node.treemap_children(Rect::new(0.0, 0.0, 760.0, 320.0), self.metric)
                .into_iter()
                .enumerate()
                .map(|(ix, (child, rect))| {
                    (
                        ix,
                        child.name.clone(),
                        child.bytes(self.metric),
                        child.is_dir,
                        rect.inset(1.5),
                    )
                })
                .collect()
        });

        let top_items: Vec<(String, u64, bool)> = current.map_or_default(|node| {
            node.children
                .iter()
                .take(12)
                .map(|c| (c.name.clone(), c.bytes(self.metric), c.is_dir))
                .collect()
        });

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
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(theme::fs_14())
                                    .font_weight(theme::FW_STRONG)
                                    .child(format!("Disk usage — {title_path}")),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child(if self.scanning {
                                        "Scanning…".to_owned()
                                    } else {
                                        format!("Total: {}", format_bytes(total))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(theme::s_8())
                            .when(!self.trail.is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("du-up")
                                        .px(theme::s_12())
                                        .py(theme::s_4())
                                        .rounded(theme::r_4())
                                        .bg(theme::surface())
                                        .cursor_pointer()
                                        .text_size(theme::fs_12())
                                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                                            v.trail.pop();
                                            cx.notify();
                                        }))
                                        .child("Up"),
                                )
                            })
                            .child(
                                div()
                                    .id("du-metric")
                                    .px(theme::s_12())
                                    .py(theme::s_4())
                                    .rounded(theme::r_4())
                                    .bg(theme::surface())
                                    .cursor_pointer()
                                    .text_size(theme::fs_12())
                                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                                        v.metric = match v.metric {
                                            UsageMetric::Logical => UsageMetric::OnDisk,
                                            UsageMetric::OnDisk => UsageMetric::Logical,
                                        };
                                        v.start_scan(cx);
                                    }))
                                    .child(match self.metric {
                                        UsageMetric::Logical => "Metric: Logical",
                                        UsageMetric::OnDisk => "Metric: On Disk",
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w(px(760.))
                    .h(px(320.))
                    .bg(theme::surface())
                    .rounded(theme::r_4())
                    .overflow_hidden()
                    .children(
                        rects
                            .into_iter()
                            .filter(|(_, _, _, _, r)| r.w >= 4.0 && r.h >= 4.0)
                            .map(|(ix, name, bytes, is_dir, r)| {
                                let color = PALETTE[ix % PALETTE.len()];
                                div()
                                    .id(("du-rect", ix))
                                    .absolute()
                                    .left(px(r.x))
                                    .top(px(r.y))
                                    .w(px(r.w))
                                    .h(px(r.h))
                                    .bg(gpui::rgb(color))
                                    .rounded(theme::r_4())
                                    .p(theme::s_4())
                                    .overflow_hidden()
                                    .when(is_dir, |d| {
                                        d.cursor_pointer().on_click(cx.listener(
                                            move |v, _: &ClickEvent, _, cx| {
                                                v.trail.push(ix);
                                                cx.notify();
                                            },
                                        ))
                                    })
                                    .when(r.w >= 64.0 && r.h >= 24.0, |d| {
                                        d.child(
                                            div()
                                                .text_size(theme::fs_11())
                                                .text_color(gpui::rgb(0xFFFFFF))
                                                .child(format!("{name} ({})", format_bytes(bytes))),
                                        )
                                    })
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(theme::s_4())
                    .children(top_items.into_iter().map(|(name, bytes, is_dir)| {
                        div()
                            .flex()
                            .justify_between()
                            .text_size(theme::fs_12())
                            .child(format!("{}{name}", if is_dir { "[Dir] " } else { "" }))
                            .child(format_bytes(bytes))
                    })),
            )
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GiB", b / GB)
    } else if b >= MB {
        format!("{:.1} MiB", b / MB)
    } else if b >= KB {
        format!("{:.1} KiB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
