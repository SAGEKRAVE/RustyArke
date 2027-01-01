//! Settings › General: the language, how Arke starts and stays in the background (`startup.rs`
//! draws those), and the settings' own data: the backup and "Reset all" (`reset.rs`). The
//! portable copy's note heads this page and Integration.

use std::borrow::Cow;

use gpui::{AnyElement, Context, div, prelude::*};
use rust_i18n::t;

use super::rows::{card, choice, expander};
use super::{Page, SettingsPanel, backup};
use crate::assets::Icon;
use crate::settings::Language;
use crate::theme;

/// The languages, the system's first. Language names are written in their own language, so every
/// locale uses the same strings.
pub(super) fn language_options() -> [(Language, Cow<'static, str>); 12] {
    [
        (Language::System, t!("settings.language_system")),
        (Language::ZhTw, t!("settings.language_zh")),
        (Language::ZhCn, t!("settings.language_zh_cn")),
        (Language::En, t!("settings.language_en")),
        (Language::Ja, t!("settings.language_ja")),
        (Language::De, t!("settings.language_de")),
        (Language::Es, t!("settings.language_es")),
        (Language::PtBr, t!("settings.language_pt_br")),
        (Language::Ru, t!("settings.language_ru")),
        (Language::Fr, t!("settings.language_fr")),
        (Language::Ko, t!("settings.language_ko")),
        (Language::Th, t!("settings.language_th")),
    ]
}

pub(super) fn language(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Globe,
        t!("settings.language"),
        None,
        choice(
            "language",
            &language_options(),
            p.s.language,
            |st, v| st.language = v,
            p.ui,
        ),
    )
}

/// A portable copy writes nothing outside its folder: this says why what would is off (#345).
/// Only drawn in a portable copy (`registry.rs`).
pub(super) fn portable_note(_: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    div()
        .px(theme::s_4())
        .text_size(theme::fs_12())
        .text_color(theme::text_subtle())
        .child(t!("settings.portable").to_string())
        .into_any_element()
}

/// The settings' backup: export to Downloads, import from a file, and how it went.
pub(super) fn backup(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let body = backup::backup_body(p.panel.backup.as_ref(), &p.panel.import_input, p.window, cx);
    expander(
        "backup",
        Icon::Restore,
        t!("backup.title"),
        t!("backup.desc"),
        backup::backup_summary(),
        p.panel.expanded.contains("backup"),
        body,
        cx,
    )
}

/// Top-level privacy switch ("Never connect to the internet") with an expandable breakdown
/// of every feature that is disabled or hidden while it is turned on.
pub(super) fn never_connect(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let enabled = p.s.never_connect_internet;
    let switch = crate::components::Switch::new("never-connect-internet", enabled)
        .key_stop()
        .on_toggle(|_, _, cx| {
            crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                store.settings.never_connect_internet = !store.settings.never_connect_internet;
                crate::settings::set_never_connect_internet_flag(
                    store.settings.never_connect_internet,
                );
                cx.notify();
            });
        })
        .into_any_element();
    let details = div()
        .flex()
        .flex_col()
        .gap(theme::s_6())
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .child(
            div()
                .text_color(theme::text())
                .child("Turned off or hidden while enabled:"),
        )
        .child("• Automatic and manual update checks")
        .child("• Download routes and GitHub release fetching")
        .child("• Auto-detected cloud drives in the sidebar (OneDrive, Google Drive, Dropbox, etc.)")
        .child("• Any future online or AI integrations")
        .into_any_element();
    let status = div()
        .text_size(theme::fs_12())
        .text_color(if enabled {
            theme::signal()
        } else {
            theme::text_subtle()
        })
        .child(if enabled { "Active" } else { "Off" })
        .into_any_element();
    let info = expander(
        "never-connect-details",
        Icon::Info,
        std::borrow::Cow::Borrowed("What gets turned off"),
        std::borrow::Cow::Borrowed("See which features are disabled or hidden in offline mode"),
        status,
        p.panel.expanded.contains("never-connect-details"),
        details,
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap(theme::s_8())
        .child(card(
            Icon::Globe,
            t!("update.never_connect"),
            Some(t!("update.never_connect_desc")),
            switch,
        ))
        .child(info)
        .into_any_element()
}
