//! Generates RustyArke's icons:
//!
//!   cargo run -p genicon
//!
//! Reads the 256px high-resolution artwork in `crates/app/assets/brand/arke-source.png` and writes
//! the taskbar, tray, installer, and in-app icons from that shared source, enlarged slightly to
//! fill the square Windows gives them.
//! - `crates/app/assets/brand/arke.ico`: the exe icon (taskbar, title bar, Explorer), multi-size
//! - `crates/app/assets/brand/arke-32.png`: the sidebar mark (16 px at 2x, small design)
//! - `crates/app/assets/brand/arke-96.png`: the About page mark (48 px at 2x)
//! - `installer/wizard-*.bmp`: the installer's images (`installer/arke.iss`) at 100%-200% scaling,
//!   32-bit with transparency so the wizard's light and dark backgrounds show through
//! - `packaging/linux/icons/arke-<size>.png`: the Linux tarball's and packages' icons
//!
//! The outputs are committed; rerun after changing `arke-source.png`.

#![expect(
    clippy::print_stdout,
    clippy::expect_used,
    reason = "command-line tool: prints progress and stops on errors"
)]

use std::io::BufReader;
use std::path::Path;

use resvg::{tiny_skia, usvg};

/// Sizes Windows uses (16/24/32/48 at 100%-300% scaling, plus large icons).
const ICO_SIZES: [u32; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

fn render(tree: &usvg::Tree, size: u32) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
}

/// tiny-skia uses premultiplied alpha; ico and PNG want straight RGBA.
fn straight_rgba(pixmap: &tiny_skia::Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

/// Renders the application's high-resolution icon artwork, enlarged slightly to use more of the
/// square Windows gives taskbar and notification-area icons.
fn render_brand(source: &tiny_skia::Pixmap, size: u32) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let scale = size as f32 / 256.0 * (284.0 / 256.0);
    let offset = -(14.0 / 256.0) * size as f32;
    let transform = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, offset, offset);
    pixmap.draw_pixmap(
        0,
        0,
        source.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        transform,
        None,
    );
    pixmap
}

/// Reads the 256px source and converts straight alpha to tiny-skia's premultiplied pixels.
fn brand_source(path: &Path) -> tiny_skia::Pixmap {
    let image = ico::IconImage::read_png(BufReader::new(
        std::fs::File::open(path).expect("read icon source"),
    ))
    .expect("decode icon source");
    let width = image.width();
    let height = image.height();
    let rgba = image.into_rgba_data();
    let premultiplied = rgba
        .chunks_exact(4)
        .flat_map(|pixel| {
            let alpha = u16::from(pixel[3]);
            [
                (u16::from(pixel[0]) * alpha / 255) as u8,
                (u16::from(pixel[1]) * alpha / 255) as u8,
                (u16::from(pixel[2]) * alpha / 255) as u8,
                pixel[3],
            ]
        })
        .collect();
    tiny_skia::Pixmap::from_vec(
        premultiplied,
        tiny_skia::IntSize::from_wh(width, height).expect("icon source dimensions"),
    )
    .expect("icon source pixmap")
}

fn main() {
    // Preview: `cargo run -p genicon -- preview <svg> <out dir>` writes PNGs at a few taskbar
    // sizes for comparing designs.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("preview") && args.len() == 3 {
        let svg = std::fs::read(&args[1]).expect("read SVG");
        let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).expect("parse SVG");
        let out = Path::new(&args[2]);
        for size in [16, 24, 32, 48, 256] {
            let pixmap = render(&tree, size);
            let image = ico::IconImage::from_rgba_data(size, size, straight_rgba(&pixmap));
            let file = std::fs::File::create(out.join(format!("{size}.png"))).expect("write PNG");
            image.write_png(file).expect("write PNG");
        }
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/assets/brand");
    // The SVG drafts predate the lightning logo shipped in the app. Keep the exact artwork from
    // the embedded 256px icon as the source until its original vector is available.
    let source = brand_source(&root.join("arke-source.png"));

    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in ICO_SIZES {
        let pixmap = render_brand(&source, size);
        let image = ico::IconImage::from_rgba_data(size, size, straight_rgba(&pixmap));
        dir.add_entry(ico::IconDirEntry::encode(&image).expect("encode icon"));
    }
    let file = std::fs::File::create(root.join("arke.ico")).expect("write arke.ico");
    dir.write(file).expect("write arke.ico");

    // In-app marks at 2x for the sidebar and About page.
    for (name, size) in [("arke-32.png", 32), ("arke-96.png", 96)] {
        let png = render_brand(&source, size);
        let image = ico::IconImage::from_rgba_data(size, size, straight_rgba(&png));
        let file = std::fs::File::create(root.join(name)).expect("write PNG");
        image.write_png(file).expect("write PNG");
    }
    installer_images(&source);
    linux_icons(&source);
    println!("generated {}", root.display());
}

/// The icon theme sizes of the Linux tarball and packages (`packaging/linux/bundle.sh`), next to
/// the scalable `arke.svg`; the same sizes RustyArke's own menu entry writes
/// (`arke_platform::linux::desktop_entry::ICON_SIZES`).
const LINUX_ICON_SIZES: [u32; 3] = [48, 128, 256];

/// `packaging/linux/icons/arke-<size>.png`.
fn linux_icons(source: &tiny_skia::Pixmap) {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux/icons");
    std::fs::create_dir_all(&out).expect("create packaging/linux/icons/");
    for size in LINUX_ICON_SIZES {
        let png = render_brand(source, size);
        let image = ico::IconImage::from_rgba_data(size, size, straight_rgba(&png));
        let file = std::fs::File::create(out.join(format!("arke-{size}.png"))).expect("write PNG");
        image.write_png(file).expect("write PNG");
    }
}

/// Inno Setup's scaling steps; its images come in one file per step.
const SCALES: [(u32, &str); 5] = [
    (100, "100"),
    (125, "125"),
    (150, "150"),
    (175, "175"),
    (200, "200"),
];

/// The wizard's images: the mark in the corner of inner pages (55 px at 100%) and the side panel of
/// the first and last page (164x314 at 100%) with the mark near the top.
fn installer_images(source: &tiny_skia::Pixmap) {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer");
    std::fs::create_dir_all(&out).expect("create installer/");
    for (scale, tag) in SCALES {
        let px = |n: u32| n * scale / 100;
        let small = render_brand(source, px(55));
        write_bmp(&out.join(format!("wizard-small-{tag}.bmp")), &small);
        let mut panel = tiny_skia::Pixmap::new(px(164), px(314)).expect("pixmap");
        let mark = render_brand(source, px(112));
        panel.draw_pixmap(
            i32::try_from(px(26)).expect("fits"),
            i32::try_from(px(56)).expect("fits"),
            mark.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        write_bmp(&out.join(format!("wizard-{tag}.bmp")), &panel);
    }
}

/// A 32-bit bottom-up BMP with straight alpha (`WizardImageAlphaFormat=defined`).
fn write_bmp(path: &Path, pixmap: &tiny_skia::Pixmap) {
    let (w, h) = (pixmap.width(), pixmap.height());
    let rgba = straight_rgba(pixmap);
    let row = (w * 4) as usize;
    let data_len = row * h as usize;
    let mut bytes = Vec::with_capacity(54 + data_len);
    let file_len = u32::try_from(54 + data_len).expect("fits");
    let w32 = i32::try_from(w).expect("fits");
    let h32 = i32::try_from(h).expect("fits");
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&file_len.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&54u32.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&w32.to_le_bytes());
    bytes.extend_from_slice(&h32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]); // BI_RGB
    bytes.extend_from_slice(&u32::try_from(data_len).expect("fits").to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    for y in (0..h as usize).rev() {
        for px in rgba[y * row..(y + 1) * row].as_chunks::<4>().0 {
            bytes.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    std::fs::write(path, bytes).expect("write BMP");
}
