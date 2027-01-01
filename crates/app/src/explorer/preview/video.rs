//! Quick Look's video player (#37). A video Quick Look shows is played in a video host
//! (`video_host.rs`, through [`crate::shell::Shell::open_video`]); its frames come back as a ring
//! of shared textures GPUI draws as a surface, letterboxed in black.
//!
//! - It starts playing, with sound, when Quick Look shows the video; moving to another item or
//!   closing Quick Look closes it in the host. Nothing of this runs while no video is shown.
//! - Until the first frame arrives, and for good when the video can't be played here (no codec,
//!   another graphics adapter, the host crashed or stopped making progress), the stage shows what
//!   it showed before: the poster frame and the details. A failure adds a short note and Open.
//! - The UI thread never waits for the host: commands are queued, and reports arrive on a task
//!   that takes everything that came meanwhile at once. A new frame only stores which texture to
//!   draw and asks the window to present again (`Window::request_present`): the pane doesn't
//!   render for it. The pane renders when something it shows changes: the video opens, plays or
//!   pauses, or the time in the visible controls moves by [`POSITION_STEP`].
//! - The controls lie over the bottom of the picture on a soft scrim and hide [`HIDE_AFTER`]
//!   without activity while it plays (fading out, unless animations are off); the pointer moving
//!   over the picture, a key, pausing, or holding the seek bar brings them back. In fullscreen
//!   the pointer hides with them.
//! - Keys: K plays and pauses (Space keeps closing Quick Look), Left and Right seek by
//!   [`SEEK_STEP`] seconds, F (or a double click on the picture) switches fullscreen, Esc leaves
//!   fullscreen before it closes Quick Look.
//! - Fullscreen is the window's own (`Window::toggle_fullscreen`, which puts the window's
//!   placement back when it ends), with the picture over all of it. It ends with Quick Look, with
//!   the item, or with the video.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use arke_core::Entry;
use arke_core::filetype::{FileKind, known_kind};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, Div, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Stateful, WeakEntity, Window, canvas, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, size, svg,
};
use rust_i18n::t;

use super::Preview;
use super::pane::PreviewPane;
use super::quick_look::{floating, open_button};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::settings::SettingsStore;
use crate::theme;
use crate::video_host::{Command, PlayState, Report, VideoSession};

/// Left and Right seek by this many seconds.
pub(crate) const SEEK_STEP: f64 = 5.;
/// Preset playback speeds the slider snaps to cleanly (0.50× through 2.00× in 0.25× steps).
const SPEED_MIN: f64 = 0.5;
const SPEED_MAX: f64 = 2.0;
const SPEED_STEP: f64 = 0.25;
const SPEED_PRESETS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// Subtitle overlay font size range in scaled pixels (snaps to 2px steps).
const SUB_SIZE_MIN: f32 = 12.;
const SUB_SIZE_MAX: f32 = 36.;
const SUB_SIZE_STEP: f32 = 2.;
const SUB_SIZE_DEFAULT: f32 = 18.;
/// The controls hide after this long without activity while the video plays.
const HIDE_AFTER: Duration = Duration::from_secs(2);
/// A changed volume goes to the settings once it has stayed put for this long.
const SOUND_SAVE_AFTER: Duration = Duration::from_millis(300);
/// A playing video that makes no progress for this long (no frame, no position) is given up: its
/// host is ended and the poster frame comes back. Longer than any seek or buffering on local files.
const STALL: Duration = Duration::from_secs(5);
/// How often a playing video's progress is checked.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// While the controls show, the pane renders again when the position moved this far (the time and
/// the seek bar); frames alone never render it.
const POSITION_STEP: f64 = 0.25;

/// The id of the next ring of textures (a video that changes size gets a new ring).
static NEXT_RING: AtomicU64 = AtomicU64::new(1);

/// The video Quick Look plays (or tried to), with its session in the host.
pub(super) struct VideoView {
    pub(super) path: PathBuf,
    /// `None` once it failed (the host was told to close it).
    session: Option<VideoSession>,
    status: Status,
    /// Takes the session's reports to the UI thread; dropped with the view.
    _reports: Option<gpui::Task<()>>,
    /// Gives up on a video that stops making progress; dropped with the view.
    _watchdog: Option<gpui::Task<()>>,
    controls: Controls,
    seek: Rc<Track>,
    volume: Rc<Track>,
    speed: Rc<Track>,
    /// Separate track state for the speed slider inside the settings popover so its bounds
    /// never collide with the bottom-bar hover slider.
    speed_menu: Rc<Track>,
    /// Separate track state for the subtitle size slider inside the settings popover.
    subtitle_size_track: Rc<Track>,
    /// Subtitle overlay font size in pixels.
    subtitle_size: f32,
    /// The pointer is over the sound button: its volume slider shows.
    sound_hover: bool,
    /// The pointer is over the speed control: its speed slider shows.
    speed_hover: bool,
    settings_open: bool,
    /// Discovered subtitle tracks (sidecar `.srt`/`.vtt` + embedded streams via `ffprobe`).
    ext_subtitles: Vec<DiscoveredSubtitle>,
    /// Currently active index in `ext_subtitles`, if any.
    active_ext_subtitle: Option<usize>,
    /// Parsed cues for `active_ext_subtitle`.
    subtitle_cues: Vec<SubtitleCue>,
    /// Last cue text drawn on screen, so the pane re-renders only when text changes.
    drawn_subtitle: Option<String>,
    /// Background task that loads cues when switching subtitle tracks; dropped with the view.
    _subtitle_load: Option<gpui::Task<()>>,
    /// Background task that discovers subtitle tracks for this file; dropped with the view.
    _subtitle_discover: Option<gpui::Task<()>>,
}

/// A single timed subtitle cue in seconds.
#[derive(Clone, Debug, PartialEq)]
struct SubtitleCue {
    start: f64,
    end: f64,
    text: String,
}

/// Where a discovered subtitle track comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SubtitleSource {
    /// A sidecar `.srt` or `.vtt` file next to the video.
    Sidecar(PathBuf),
    /// An embedded subtitle stream index (`0:s:<stream_index>`) extracted via `ffmpeg`.
    Embedded { stream_index: usize },
}

/// A subtitle track discovered outside Media Foundation's native frame-server path.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DiscoveredSubtitle {
    label: String,
    source: SubtitleSource,
}

/// Whether the controls show, and what keeps them up.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of one overlay: shown, fading, hovered, a hide pending"
)]
struct Controls {
    shown: bool,
    /// Hidden but still fading out (drawn inert).
    fading: bool,
    /// The last activity (executor time): pointer moves, keys, clicks.
    active_at: Instant,
    /// The pointer is over the controls themselves.
    hovered: bool,
    /// The task that hides them once they've been left alone long enough, and whether it still
    /// runs.
    hide: Option<gpui::Task<()>>,
    hide_pending: bool,
}

/// A thin bar the pointer drags: where it was drawn, whether it is held, and where the pointer
/// is over it (0 to 1).
#[derive(Default)]
struct Track {
    bounds: Cell<Bounds<Pixels>>,
    dragging: Cell<bool>,
    hover: Cell<Option<f32>>,
}

enum Status {
    /// Videos can't be played here at all: Quick Look shows what it showed before, with no note.
    Unavailable,
    /// The host is opening it; the poster frame shows meanwhile.
    Opening,
    Ready(Playback),
    /// It can't be played here: the poster frame and a note.
    Failed,
}

struct Playback {
    texture: crate::platform::SharedTexture,
    /// The ring the picture moved to after a size change, drawn from its first frame on.
    next_ring: Option<crate::platform::SharedTexture>,
    /// A frame has arrived; until then the poster frame stays.
    shown: bool,
    position: f64,
    /// The position the pane last rendered with.
    drawn_position: f64,
    duration: Option<f64>,
    has_audio: bool,
    playback_rate: f64,
    audio_tracks: Vec<arke_video::protocol::AudioTrack>,
    subtitle_tracks: Vec<arke_video::protocol::SubtitleTrack>,
    /// An audio file: no picture, no textures, no frames; the stage shows its icon and the bar
    /// always shows.
    audio_only: bool,
    state: PlayState,
    /// The last frame or move of the position (executor time).
    progress_at: Instant,
}

/// Fullscreen for the video Quick Look plays: asked for, carried out, and whether the window was
/// made fullscreen for it (a window already fullscreen stays so after).
#[derive(Default)]
pub(super) struct FullScreen {
    wanted: bool,
    active: bool,
    toggled_window: bool,
}

/// What the player shows, for tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoShown {
    Unavailable,
    Opening,
    /// Ready, before its first frame.
    Waiting,
    Playing,
    Paused,
    Ended,
    Failed,
}

/// The volume and mute of the video shown: what the last one was left at, kept in the settings
/// (#1482), so the next one starts with them in any window, also after a restart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sound {
    pub(super) volume: f64,
    pub(super) muted: bool,
}

impl Sound {
    /// What the settings hold.
    fn saved(cx: &mut App) -> Self {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        Self {
            volume: f64::from(settings.video_volume.min(100)) / 100.,
            muted: settings.video_muted,
        }
    }
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            volume: 1.,
            muted: false,
        }
    }
}

/// Whether Quick Look plays this item: a local video or audio file with content (an online-only
/// file isn't downloaded by looking at it, and servers' files aren't Windows').
fn plays(path: &Path, entry: &Entry) -> bool {
    // A `.ts` recording once its preview has read it (D703).
    matches!(known_kind(path, entry), FileKind::Video | FileKind::Audio)
        && !entry.is_dir_like()
        && !entry.is_cloud_placeholder()
        && entry.size > 0
        && !arke_core::remote::is_remote(path)
}

/// `seconds` as the time Quick Look's details show lengths in.
fn clock(seconds: f64) -> String {
    arke_core::media_info::format_duration((seconds.max(0.) * 1000.) as u64)
}

/// Converts a normalized slider position (`0.0..=1.0`) to a snapped playback rate
/// on clean rounded `0.25×` stops (`0.50×`, `0.75×`, `1.00×`, ..., `2.00×`).
fn snap_speed(fraction: f32) -> f64 {
    let raw = SPEED_MIN + f64::from(fraction.clamp(0., 1.)) * (SPEED_MAX - SPEED_MIN);
    let snapped = (raw / SPEED_STEP).round() * SPEED_STEP;
    snapped.clamp(SPEED_MIN, SPEED_MAX)
}

/// Converts a playback rate back to a normalized slider position (`0.0..=1.0`).
fn speed_fraction(rate: f64) -> f32 {
    ((rate.clamp(SPEED_MIN, SPEED_MAX) - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)) as f32
}

/// Formats a playback rate consistently with two decimals (e.g. `1.00×`, `1.50×`, `2.00×`).
fn format_speed(rate: f64) -> String {
    format!("{rate:.2}×")
}

/// Converts a normalized slider position (`0.0..=1.0`) to a subtitle font size snapped to `2px`.
fn snap_subtitle_size(fraction: f32) -> f32 {
    let raw = SUB_SIZE_MIN + fraction.clamp(0., 1.) * (SUB_SIZE_MAX - SUB_SIZE_MIN);
    ((raw / SUB_SIZE_STEP).round() * SUB_SIZE_STEP).clamp(SUB_SIZE_MIN, SUB_SIZE_MAX)
}

/// Converts a subtitle font size back to a normalized slider position (`0.0..=1.0`).
fn subtitle_size_fraction(size: f32) -> f32 {
    ((size.clamp(SUB_SIZE_MIN, SUB_SIZE_MAX) - SUB_SIZE_MIN) / (SUB_SIZE_MAX - SUB_SIZE_MIN))
        .clamp(0., 1.)
}

/// Parses an `HH:MM:SS,mmm` or `HH:MM:SS.mmm` (or `MM:SS.mmm`) timestamp to seconds.
fn parse_timestamp(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    match parts.as_slice() {
        [h, m, sec] => {
            let h: f64 = h.parse().ok()?;
            let m: f64 = m.parse().ok()?;
            let sec: f64 = sec.parse().ok()?;
            Some(h * 3600. + m * 60. + sec)
        }
        [m, sec] => {
            let m: f64 = m.parse().ok()?;
            let sec: f64 = sec.parse().ok()?;
            Some(m * 60. + sec)
        }
        _ => None,
    }
}

/// Strips simple HTML/ASS inline formatting tags (`<i>`, `<b>`, `<font ...>`, `{\an8}`) from a
/// subtitle line so GPUI renders clean text.
fn strip_subtitle_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for ch in input.chars() {
        match ch {
            '<' => in_angle = true,
            '>' if in_angle => in_angle = false,
            '{' => in_brace = true,
            '}' if in_brace => in_brace = false,
            _ if !in_angle && !in_brace => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// Parses SRT or WebVTT text into sorted timed cues.
fn parse_srt(input: &str) -> Vec<SubtitleCue> {
    let input = input.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in input.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() || lines[0].starts_with("WEBVTT") || lines[0].starts_with("NOTE") {
            continue;
        }
        let Some(time_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let mut arrow = lines[time_idx].split("-->");
        let Some(start_str) = arrow.next() else {
            continue;
        };
        let Some(end_str) = arrow.next().and_then(|s| s.split_whitespace().next()) else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_timestamp(start_str), parse_timestamp(end_str))
        else {
            continue;
        };
        if end <= start {
            continue;
        }
        let text = lines[time_idx + 1..]
            .iter()
            .map(|l| strip_subtitle_tags(l))
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cues.push(SubtitleCue { start, end, text });
        }
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    cues
}

/// Returns the subtitle text active at `position` seconds, if any.
fn active_cue(cues: &[SubtitleCue], position: f64) -> Option<&str> {
    cues.iter()
        .find(|c| position >= c.start && position <= c.end)
        .map(|c| c.text.as_str())
}

/// Configures a background helper command so it never flashes a console window on Windows.
fn quiet_command(program: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Discovers sidecar (`.srt` / `.vtt`) and embedded text subtitle tracks (via `ffprobe`) for
/// `video_path`. Runs on a background thread; gracefully returns sidecars only if `ffprobe` is
/// unavailable.
fn discover_subtitles(video_path: &Path) -> Vec<DiscoveredSubtitle> {
    let mut found = Vec::new();
    // 1. Sidecar files alongside the video (e.g. `movie.srt`, `movie.en.srt`, `movie.vtt`).
    if let (Some(parent), Some(stem)) = (video_path.parent(), video_path.file_stem()) {
        let stem_lower = stem.to_string_lossy().to_lowercase();
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut sidecars = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path();
                let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !ext.eq_ignore_ascii_case("srt") && !ext.eq_ignore_ascii_case("vtt") {
                    continue;
                }
                let Some(sub_stem) = p.file_stem().map(|s| s.to_string_lossy().to_string()) else {
                    continue;
                };
                let sub_lower = sub_stem.to_lowercase();
                if sub_lower == stem_lower
                    || sub_lower.starts_with(&format!("{stem_lower}."))
                    || sub_lower.starts_with(&format!("{stem_lower}_"))
                {
                    let label = if sub_lower == stem_lower {
                        format!("External ({})", ext.to_uppercase())
                    } else {
                        let suffix = sub_stem[stem.to_string_lossy().len()..]
                            .trim_start_matches(['.', '_', '-', ' ']);
                        if suffix.is_empty() {
                            format!("External ({})", ext.to_uppercase())
                        } else {
                            suffix.to_owned()
                        }
                    };
                    sidecars.push(DiscoveredSubtitle {
                        label,
                        source: SubtitleSource::Sidecar(p),
                    });
                }
            }
            sidecars.sort_by(|a, b| a.label.cmp(&b.label));
            found.extend(sidecars);
        }
    }
    // 2. Embedded text subtitle streams via `ffprobe` (for MKV / MP4 / WebM etc.).
    let output = quiet_command("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_streams",
            "-select_streams",
            "s",
        ])
        .arg(video_path)
        .output();
    if let Ok(out) = output
        && out.status.success()
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        && let Some(streams) = json.get("streams").and_then(serde_json::Value::as_array)
    {
        for (idx, stream) in streams.iter().enumerate() {
            let codec = stream
                .get("codec_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            // Skip bitmap subtitle codecs (PGS/DVD VobSub) that cannot be converted to SRT text.
            if matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle") {
                continue;
            }
            let tags = stream.get("tags");
            let title = tags
                .and_then(|t| t.get("title"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            let lang = tags
                .and_then(|t| t.get("language"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            let label = match (title.is_empty(), lang.is_empty()) {
                (false, false) => format!("{title} ({lang})"),
                (false, true) => title.to_owned(),
                (true, false) => format!("{} ({})", lang.to_uppercase(), idx + 1),
                (true, true) => format!("Track {}", idx + 1),
            };
            found.push(DiscoveredSubtitle {
                label,
                source: SubtitleSource::Embedded { stream_index: idx },
            });
        }
    }
    found
}

/// Loads and parses subtitle cues from either a sidecar file or an embedded stream via `ffmpeg`.
fn load_subtitle_cues(video_path: &Path, source: &SubtitleSource) -> Vec<SubtitleCue> {
    match source {
        SubtitleSource::Sidecar(path) => std::fs::read_to_string(path)
            .map(|text| parse_srt(&text))
            .unwrap_or_default(),
        SubtitleSource::Embedded { stream_index } => {
            let map = format!("0:s:{stream_index}");
            let output = quiet_command("ffmpeg")
                .args(["-v", "quiet", "-i"])
                .arg(video_path)
                .args(["-map", &map, "-f", "srt", "pipe:1"])
                .output();
            match output {
                Ok(out) if out.status.success() => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    parse_srt(&text)
                }
                _ => Vec::new(),
            }
        }
    }
}

/// A new ring of textures from a host's handles; its first frame is texture 0. On Linux the one
/// handle is the ring's shared memory, mapped here.
fn ring(handles: Vec<u64>, width: u32, height: u32) -> crate::platform::SharedTexture {
    let id = NEXT_RING.fetch_add(1, Ordering::Relaxed);
    let handles: Arc<[u64]> = Arc::from(handles);
    let current = Arc::new(AtomicUsize::new(0));
    #[cfg(target_os = "linux")]
    return crate::platform::SharedTexture::new(id, handles, current, width, height);
    #[cfg(not(target_os = "linux"))]
    crate::platform::SharedTexture {
        id,
        handles,
        current,
        width,
        height,
    }
}

/// The frame `texture` holds, as GPUI draws it, over the whole stage.
fn picture(texture: &crate::platform::SharedTexture) -> AnyElement {
    #[cfg(windows)]
    return gpui::surface(texture.clone())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element();
    #[cfg(target_os = "linux")]
    if let Some(frames) = texture.frames() {
        return gpui::surface(frames)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element();
    }
    // Nothing to draw: the ring couldn't be mapped (Linux), or no system draws one (elsewhere).
    #[cfg(not(windows))]
    {
        let _ = texture;
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element()
    }
}

impl PreviewPane {
    /// Called on every render: starts the video Quick Look shows, or closes the one it no longer
    /// shows, and makes the window's fullscreen follow the player's. Compares two paths when
    /// nothing changed.
    pub(in crate::explorer) fn sync_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self
            .preview
            .as_ref()
            .filter(|_| self.props.look_open)
            .filter(|p| plays(&p.path, &p.entry))
            .map(|p| p.path.as_path());
        let current = self.previewer.video.as_ref().map(|v| v.path.as_path());
        if wanted != current {
            let wanted = wanted.map(Path::to_path_buf);
            // Closes the one before, in the host too; fullscreen ends with it.
            self.previewer.video = None;
            self.previewer.full.wanted = false;
            if let Some(path) = wanted {
                self.start_video(path, window, cx);
            }
        }
        self.sync_fullscreen(window);
    }

    /// The window goes fullscreen while the player is asked to be, and comes back (as it was)
    /// once it isn't, or once there's no video to show.
    fn sync_fullscreen(&mut self, window: &mut Window) {
        let ready = self.props.look_open && self.video_ready();
        let full = &mut self.previewer.full;
        if full.wanted && ready {
            if !full.active {
                full.active = true;
                full.toggled_window = !window.is_fullscreen();
                if full.toggled_window {
                    window.toggle_fullscreen();
                }
            }
        } else if full.active {
            // Toggled back even when the switch in isn't done yet: both run in order.
            if full.toggled_window {
                window.toggle_fullscreen();
            }
            *full = FullScreen::default();
        } else {
            full.wanted = false;
        }
    }

    fn start_video(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let scale = self.props.screen.1;
        let device = |v: Pixels| (f32::from(v) * scale).ceil().max(1.) as u32;
        // Fullscreen is the screen's size: frames are made for the larger of the two.
        let screen = window
            .display(cx)
            .map_or_else(Default::default, |d| d.bounds().size);
        let max = (
            device(theme::ql_max_w().max(screen.width)),
            device(theme::ql_max_h().max(screen.height)),
        );
        let now = cx.background_executor().now();
        let view = |status, session, reports, watchdog| VideoView {
            path: path.clone(),
            session,
            status,
            _reports: reports,
            _watchdog: watchdog,
            controls: Controls {
                shown: true,
                fading: false,
                active_at: now,
                hovered: false,
                hide: None,
                hide_pending: false,
            },
            seek: Rc::default(),
            volume: Rc::default(),
            speed: Rc::default(),
            speed_menu: Rc::default(),
            subtitle_size_track: Rc::default(),
            subtitle_size: SUB_SIZE_DEFAULT,
            sound_hover: false,
            speed_hover: false,
            settings_open: false,
            ext_subtitles: Vec::new(),
            active_ext_subtitle: None,
            subtitle_cues: Vec::new(),
            drawn_subtitle: None,
            _subtitle_load: None,
            _subtitle_discover: None,
        };
        let Some(session) = self.services.shell.open_video(&path, max) else {
            self.previewer.video = Some(view(Status::Unavailable, None, None, None));
            return;
        };
        // File Explorer's and Photos' way: it plays at once, with sound.
        if self.previewer.sound_save.is_none() {
            self.previewer.sound = Sound::saved(cx);
        }
        let sound = self.previewer.sound;
        if sound.volume < 1. {
            session.send(Command::Volume {
                level: sound.volume,
            });
        }
        if sound.muted {
            session.send(Command::Mute { muted: true });
        }
        session.send(Command::Play);
        let (id, reports) = (session.id, session.reports.clone());
        let reports = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = reports.recv_async().await {
                let mut batch = vec![first];
                batch.extend(reports.try_iter());
                let taken = this.update_in(cx, |this, window, cx| {
                    if this.video_reports(id, batch, cx) {
                        window.request_present();
                    }
                });
                if taken.is_err() {
                    break;
                }
            }
        });
        let watchdog = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH_EVERY).await;
                let watching = this.update(cx, |this, cx| this.video_watch(id, cx));
                if !matches!(watching, Ok(true)) {
                    break;
                }
            }
        });
        let discover_path = path.clone();
        let expected_path = path.clone();
        let subtitle_discover = cx.spawn_in(window, async move |this, cx| {
            let discovered = cx
                .background_executor()
                .spawn(async move { discover_subtitles(&discover_path) })
                .await;
            if discovered.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(view) = this.previewer.video.as_mut() else {
                    return;
                };
                if view.path != expected_path {
                    return;
                }
                view.ext_subtitles = discovered;
                if let Status::Ready(play) = &mut view.status {
                    play.subtitle_tracks = view
                        .ext_subtitles
                        .iter()
                        .enumerate()
                        .map(|(index, sub)| arke_video::protocol::SubtitleTrack {
                            index,
                            label: sub.label.clone(),
                            selected: view.active_ext_subtitle == Some(index),
                        })
                        .collect();
                }
                cx.notify();
            });
        });
        let mut created = view(
            Status::Opening,
            Some(session),
            Some(reports),
            Some(watchdog),
        );
        created._subtitle_discover = Some(subtitle_discover);
        self.previewer.video = Some(created);
        self.video_activity(cx);
    }

    /// Reports from session `id`, in order. Renders the pane only for what it shows; returns
    /// whether a new frame needs only a present.
    #[expect(
        clippy::too_many_lines,
        reason = "each report in one match, so the order they act in reads top to bottom"
    )]
    fn video_reports(&mut self, id: u64, reports: Vec<Report>, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let Some(view) = self
            .previewer
            .video
            .as_mut()
            .filter(|v| v.session.as_ref().is_some_and(|s| s.id == id))
        else {
            return false;
        };
        let visible = view.controls.shown;
        let (mut notify, mut present, mut failed, mut unavailable) = (false, false, false, false);
        for report in reports {
            match (report, &mut view.status) {
                (
                    Report::Opened {
                        width,
                        height,
                        duration,
                        has_audio,
                        audio_tracks,
                        subtitle_tracks,
                        handles,
                        ..
                    },
                    status @ Status::Opening,
                ) => {
                    if let Some(session) = &view.session {
                        session.keep_handles(&handles);
                    }
                    // The host's answer for a file with sound and no picture: no size.
                    let audio_only = width == 0 && height == 0 && has_audio;
                    *status = Status::Ready(Playback {
                        texture: ring(handles, width, height),
                        next_ring: None,
                        // No first frame to wait for.
                        shown: audio_only,
                        position: 0.,
                        drawn_position: 0.,
                        duration,
                        has_audio,
                        playback_rate: 1.0,
                        audio_tracks,
                        subtitle_tracks: if view.ext_subtitles.is_empty() {
                            subtitle_tracks
                        } else {
                            view.ext_subtitles
                                .iter()
                                .enumerate()
                                .map(|(index, sub)| arke_video::protocol::SubtitleTrack {
                                    index,
                                    label: sub.label.clone(),
                                    selected: view.active_ext_subtitle == Some(index),
                                })
                                .collect()
                        },
                        audio_only,
                        // Asked to play as it opened.
                        state: PlayState::Playing,
                        progress_at: now,
                    });
                    notify = true;
                }
                (Report::Opened { handles, .. }, _)
                | (
                    Report::Resized { handles, .. },
                    Status::Opening | Status::Unavailable | Status::Failed,
                ) => {
                    // Not expected; its handles are closed with the session all the same.
                    if let Some(session) = &view.session {
                        session.keep_handles(&handles);
                    }
                }
                (
                    Report::Resized {
                        width,
                        height,
                        handles,
                        ..
                    },
                    Status::Ready(play),
                ) => {
                    if let Some(session) = &view.session {
                        session.keep_handles(&handles);
                    }
                    // A size change before the last one was drawn: that ring is done with.
                    if let (Some(skipped), Some(session)) = (play.next_ring.take(), &view.session) {
                        session.release_handles(&skipped.handles);
                    }
                    play.next_ring = Some(ring(handles, width, height));
                }
                (
                    Report::Frame {
                        index, position, ..
                    },
                    Status::Ready(play),
                ) => {
                    if let Some(next) = play.next_ring.take() {
                        let old = std::mem::replace(&mut play.texture, next);
                        if let Some(session) = &view.session {
                            session.release_handles(&old.handles);
                        }
                        notify = true;
                    }
                    play.texture.current.store(index, Ordering::Release);
                    play.progress_at = now;
                    play.position = position;
                    if play.shown {
                        present = true;
                    } else {
                        play.shown = true;
                        notify = true;
                    }
                }
                (Report::Position { position, .. }, Status::Ready(play)) => {
                    if (position - play.position).abs() > 1e-3 {
                        play.progress_at = now;
                    }
                    play.position = position;
                }
                (Report::State { state, .. }, Status::Ready(play)) => {
                    if state == PlayState::Ended {
                        play.position = play.duration.unwrap_or(play.position);
                    }
                    if state == PlayState::Playing && play.state != PlayState::Playing {
                        play.progress_at = now;
                    }
                    notify |= play.state != state;
                    play.state = state;
                }
                // Already logged by the session's thread (`video_host.rs`).
                (Report::Error { .. }, _) => {
                    failed = true;
                    break;
                }
                // Nothing plays here (no GStreamer): shown as without a player, with no note.
                (Report::Unavailable { .. }, _) => {
                    unavailable = true;
                    break;
                }
                _ => {}
            }
        }
        if unavailable {
            view.status = Status::Unavailable;
            view.session = None;
            notify = true;
        }
        if let Status::Ready(play) = &mut view.status
            && visible
            && (play.position - play.drawn_position).abs() >= POSITION_STEP
        {
            notify = true;
        }
        if let Status::Ready(play) = &view.status
            && !view.subtitle_cues.is_empty()
        {
            let current_cue = active_cue(&view.subtitle_cues, play.position).map(str::to_owned);
            if current_cue != view.drawn_subtitle {
                view.drawn_subtitle = current_cue;
                notify = true;
            }
        }
        if failed {
            view.status = Status::Failed;
            // Closes it in the host (if it still runs) and its textures here. The reports end
            // with it.
            view.session = None;
            notify = true;
        }
        let paused =
            matches!(&view.status, Status::Ready(play) if play.state != PlayState::Playing);
        if paused && !view.controls.shown {
            view.controls.shown = true;
            view.controls.fading = false;
            notify = true;
        }
        if notify {
            if let Status::Ready(play) = &mut view.status {
                play.drawn_position = play.position;
            }
            cx.notify();
        }
        present && !notify
    }

    /// The watchdog's check of session `id`: a playing video that made no progress for
    /// [`STALL`] is given up like a crash. Returns whether to keep watching.
    fn video_watch(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let Some(view) = self
            .previewer
            .video
            .as_mut()
            .filter(|v| v.session.as_ref().is_some_and(|s| s.id == id))
        else {
            return false;
        };
        let Status::Ready(play) = &view.status else {
            return true;
        };
        if play.state != PlayState::Playing
            || now.saturating_duration_since(play.progress_at) < STALL
        {
            return true;
        }
        log::info!(
            "video {}: no progress for {} s while playing, ending its host",
            view.path.display(),
            STALL.as_secs()
        );
        if let Some(session) = view.session.take() {
            session.abandon();
        }
        view.status = Status::Failed;
        cx.notify();
        false
    }

    /// The ready video Quick Look plays, if any.
    fn video_ready(&self) -> bool {
        self.previewer
            .video
            .as_ref()
            .is_some_and(|v| matches!(v.status, Status::Ready(_)))
    }

    /// The video Quick Look plays, when it is ready.
    fn playing_video(&mut self) -> Option<(&VideoSession, &mut Playback)> {
        if !self.props.look_open {
            return None;
        }
        let view = self.previewer.video.as_mut()?;
        let Status::Ready(play) = &mut view.status else {
            return None;
        };
        Some((view.session.as_ref()?, play))
    }

    /// The pointer moved over the picture, a key or a click went to the player: the controls
    /// show, and hide again after [`HIDE_AFTER`] of quiet while it plays.
    fn video_activity(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(view) = self.previewer.video.as_mut() else {
            return;
        };
        view.controls.active_at = now;
        if !view.controls.shown || view.controls.fading {
            view.controls.shown = true;
            view.controls.fading = false;
            cx.notify();
        }
        if !view.controls.hide_pending {
            view.controls.hide_pending = true;
            view.controls.hide = Some(cx.spawn(async move |this, cx| {
                let mut wait = HIDE_AFTER;
                loop {
                    cx.background_executor().timer(wait).await;
                    match this.update(cx, Self::video_maybe_hide) {
                        Ok(Some(left)) => wait = left,
                        _ => break,
                    }
                }
            }));
        }
    }

    /// The hide timer went off: hides the controls if they've been left alone long enough, else
    /// says how much longer to wait (`None`: done).
    fn video_maybe_hide(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let now = cx.background_executor().now();
        let full = self.previewer.full.active;
        let view = self.previewer.video.as_mut()?;
        let playing = matches!(&view.status, Status::Ready(p) if p.state == PlayState::Playing);
        let held = view.controls.hovered
            || view.seek.dragging.get()
            || view.volume.dragging.get()
            || view.speed.dragging.get()
            || view.speed_menu.dragging.get()
            || view.subtitle_size_track.dragging.get()
            || view.sound_hover
            || view.speed_hover
            || view.settings_open;
        let quiet = now.saturating_duration_since(view.controls.active_at);
        // The bar of an audio file is all there is to see: it stays.
        if matches!(&view.status, Status::Ready(p) if p.audio_only) {
            view.controls.hide_pending = false;
            return None;
        }
        if !view.controls.shown {
            view.controls.hide_pending = false;
            return None;
        }
        if !playing || held || quiet < HIDE_AFTER {
            // Paused or held: look again later (activity restarts the count).
            return Some(
                HIDE_AFTER
                    .saturating_sub(quiet)
                    .max(Duration::from_millis(250)),
            );
        }
        view.controls.shown = false;
        view.controls.hide_pending = false;
        if full {
            cx.hide_cursor_until_mouse_moves();
        }
        if crate::motion::enabled() {
            view.controls.fading = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::motion::EXIT).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(view) = this.previewer.video.as_mut()
                        && !view.controls.shown
                        && view.controls.fading
                    {
                        view.controls.fading = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
        None
    }

    /// K, the play button and a click on the picture: plays or pauses (from the start again
    /// after the end). Returns whether there was a video to do it to.
    pub(in crate::explorer) fn video_toggle_play(&mut self, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let Some((session, play)) = self.playing_video() else {
            return false;
        };
        if play.state == PlayState::Playing {
            session.send(Command::Pause);
            play.state = PlayState::Paused;
        } else {
            session.send(Command::Play);
            play.state = PlayState::Playing;
            play.progress_at = now;
        }
        self.video_activity(cx);
        cx.notify();
        true
    }

    fn video_set_rate(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let rate = snap_speed(fraction);
        self.video_set_rate_value(rate, cx);
    }

    fn video_set_subtitle_size(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let size = snap_subtitle_size(fraction);
        let Some(view) = self.previewer.video.as_mut() else {
            return;
        };
        if (view.subtitle_size - size).abs() < f32::EPSILON {
            return;
        }
        view.subtitle_size = size;
        self.video_activity(cx);
        cx.notify();
    }

    fn video_set_rate_value(&mut self, rate: f64, cx: &mut Context<Self>) {
        let rate = rate.clamp(SPEED_MIN, SPEED_MAX);
        let Some((session, play)) = self.playing_video() else {
            return;
        };
        if (play.playback_rate - rate).abs() < f64::EPSILON {
            return;
        }
        session.send(Command::PlaybackRate { rate });
        play.playback_rate = rate;
        self.video_activity(cx);
        cx.notify();
    }

    fn video_next_audio_track(&mut self, cx: &mut Context<Self>) {
        let Some((session, play)) = self.playing_video() else {
            return;
        };
        if play.audio_tracks.len() < 2 {
            return;
        }
        let current = play
            .audio_tracks
            .iter()
            .position(|track| track.selected)
            .unwrap_or(0);
        let next = (current + 1) % play.audio_tracks.len();
        session.send(Command::SelectAudioTrack {
            index: play.audio_tracks[next].index,
        });
        for (index, track) in play.audio_tracks.iter_mut().enumerate() {
            track.selected = index == next;
        }
        self.video_activity(cx);
        cx.notify();
    }

    fn video_cycle_subtitle_track(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.previewer.video.as_mut() else {
            return;
        };
        if !view.ext_subtitles.is_empty() {
            let next = view.active_ext_subtitle.map_or(Some(0), |index| {
                (index + 1 < view.ext_subtitles.len()).then_some(index + 1)
            });
            view.active_ext_subtitle = next;
            view.subtitle_cues.clear();
            view.drawn_subtitle = None;
            if let Status::Ready(play) = &mut view.status {
                play.subtitle_tracks = view
                    .ext_subtitles
                    .iter()
                    .enumerate()
                    .map(|(index, sub)| arke_video::protocol::SubtitleTrack {
                        index,
                        label: sub.label.clone(),
                        selected: Some(index) == next,
                    })
                    .collect();
            }
            if let Some(idx) = next {
                let path = view.path.clone();
                let source = view.ext_subtitles[idx].source.clone();
                view._subtitle_load = Some(cx.spawn(async move |this, cx| {
                    let cues = cx
                        .background_executor()
                        .spawn(async move { load_subtitle_cues(&path, &source) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(view) = this.previewer.video.as_mut() else {
                            return;
                        };
                        if view.active_ext_subtitle == Some(idx) {
                            view.subtitle_cues = cues;
                            view.drawn_subtitle = None;
                            cx.notify();
                        }
                    });
                }));
            } else {
                view._subtitle_load = None;
            }
            self.video_activity(cx);
            cx.notify();
            return;
        }
        let Some((session, play)) = self.playing_video() else {
            return;
        };
        if play.subtitle_tracks.is_empty() {
            return;
        }
        let current = play.subtitle_tracks.iter().position(|track| track.selected);
        let next = current.map_or(Some(0), |index| {
            (index + 1 < play.subtitle_tracks.len()).then_some(index + 1)
        });
        session.send(Command::SelectSubtitleTrack {
            index: next.map(|index| play.subtitle_tracks[index].index),
        });
        for (index, track) in play.subtitle_tracks.iter_mut().enumerate() {
            track.selected = Some(index) == next;
        }
        self.video_activity(cx);
        cx.notify();
    }

    fn video_toggle_settings(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.previewer.video.as_mut() else {
            return;
        };
        view.settings_open = !view.settings_open;
        self.video_activity(cx);
        cx.notify();
    }

    /// Left and Right: back or forward by `seconds`. Returns whether there was a video to seek.
    pub(in crate::explorer) fn video_seek_by(
        &mut self,
        seconds: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, play)) = self.playing_video() else {
            return false;
        };
        let to = play.position + seconds;
        self.video_seek_to(to, cx);
        self.video_activity(cx);
        true
    }

    /// Goes to `seconds` from the start, within the video.
    fn video_seek_to(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some((session, play)) = self.playing_video() else {
            return;
        };
        let to = match play.duration {
            Some(duration) => seconds.clamp(0., duration),
            None => seconds.max(0.),
        };
        session.send(Command::Seek { seconds: to });
        play.position = to;
        play.drawn_position = to;
        play.progress_at = now;
        if play.state == PlayState::Ended {
            play.state = PlayState::Paused;
        }
        cx.notify();
    }

    /// F, the fullscreen button and a double click on the picture: in or out of fullscreen.
    /// Returns whether there was a video to do it to.
    pub(in crate::explorer) fn video_toggle_fullscreen(&mut self, cx: &mut Context<Self>) -> bool {
        // No picture to enlarge in an audio file.
        if !self.props.look_open
            || !self.video_ready()
            || self
                .playing_video()
                .is_some_and(|(_, play)| play.audio_only)
        {
            return false;
        }
        let full = &mut self.previewer.full;
        full.wanted = !(full.wanted || full.active);
        self.video_activity(cx);
        cx.notify();
        true
    }

    /// Esc: out of fullscreen, if the player is in it. Returns whether it was.
    pub(in crate::explorer) fn video_leave_fullscreen(&mut self, cx: &mut Context<Self>) -> bool {
        let full = &mut self.previewer.full;
        if !(full.wanted || full.active) {
            return false;
        }
        full.wanted = false;
        cx.notify();
        true
    }

    /// Whether the player fills the window.
    pub(super) fn video_fullscreen(&self) -> bool {
        self.previewer.full.wanted && self.props.look_open && self.video_ready()
    }

    /// The volume slider: `level` 0 to 1; moving it up unmutes.
    fn video_set_volume(&mut self, level: f64, cx: &mut Context<Self>) {
        let level = level.clamp(0., 1.);
        let unmute = self.previewer.sound.muted && level > 0.;
        let Some((session, _)) = self.playing_video() else {
            return;
        };
        session.send(Command::Volume { level });
        if unmute {
            session.send(Command::Mute { muted: false });
        }
        self.previewer.sound.volume = level;
        if unmute {
            self.previewer.sound.muted = false;
        }
        self.save_sound(cx);
        cx.notify();
    }

    /// Keeps the sound in the settings, once it has stayed put for [`SOUND_SAVE_AFTER`]: every
    /// window takes in a settings change, too much for each step of the slider.
    fn save_sound(&mut self, cx: &mut Context<Self>) {
        self.previewer.sound_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOUND_SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                this.previewer.sound_save = None;
                let sound = this.previewer.sound;
                SettingsStore::global(cx).update(cx, |store, cx| {
                    store.update(
                        |st| {
                            st.video_volume = (sound.volume * 100.).round() as u8;
                            st.video_muted = sound.muted;
                        },
                        cx,
                    );
                });
            });
        }));
    }

    fn video_toggle_mute(&mut self, cx: &mut Context<Self>) {
        let muted = !self.previewer.sound.muted;
        let Some((session, _)) = self.playing_video() else {
            return;
        };
        session.send(Command::Mute { muted });
        self.previewer.sound.muted = muted;
        self.save_sound(cx);
        cx.notify();
    }

    /// The ready video of `preview`, if Quick Look plays it.
    fn ready_video(&self, preview: &Preview) -> Option<(&VideoView, &Playback)> {
        let view = self
            .previewer
            .video
            .as_ref()
            .filter(|v| v.path == preview.path)?;
        match &view.status {
            Status::Ready(play) => Some((view, play)),
            _ => None,
        }
    }

    /// Whether Quick Look shows the player for `preview` (its keys in the bottom bar, its black
    /// stage, its time instead of the details' length).
    pub(super) fn video_keys_shown(&self, preview: &Preview) -> bool {
        self.ready_video(preview).is_some()
    }

    /// Whether the item Quick Look plays is an audio file (no picture, no fullscreen).
    pub(super) fn audio_shown(&self, preview: &Preview) -> bool {
        self.ready_video(preview)
            .is_some_and(|(_, play)| play.audio_only)
    }

    /// The stage while the video plays: its frame, letterboxed in black, and the controls over
    /// its bottom. `None` before the first frame and when it isn't played, so the poster frame
    /// shows.
    pub(super) fn video_player(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (view, play) = self.ready_video(preview)?;
        if !play.shown {
            return None;
        }
        // An audio file has no picture: its kind's icon, large, in the middle of the stage.
        let picture = if play.audio_only {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::pane::preview_icon(preview, theme::icon_hero()))
                .into_any_element()
        } else {
            picture(&play.texture)
        };
        let subtitle_overlay = active_cue(&view.subtitle_cues, play.position).map(|text| {
            let bottom = if view.controls.shown {
                theme::scaled_px(76.)
            } else {
                theme::scaled_px(28.)
            };
            div()
                .absolute()
                .left(theme::s_32())
                .right(theme::s_32())
                .bottom(bottom)
                .flex()
                .justify_center()
                .child(
                    div()
                        .debug_selector(|| "ql-video-subtitle".into())
                        .px(theme::s_12())
                        .py(theme::s_4())
                        .rounded(theme::r_4())
                        .bg(theme::video_tip())
                        .text_size(theme::scaled_px(view.subtitle_size))
                        .text_color(theme::video_ink())
                        .text_center()
                        .child(text.to_owned()),
                )
                .into_any_element()
        });
        let controls = (view.controls.shown || view.controls.fading)
            .then(|| self.video_controls(view, play, cx))
            .map(|bar| {
                if view.controls.shown {
                    bar.into_any_element()
                } else {
                    crate::motion::leave(bar, "ql-video-controls-leave", 0., 0.)
                }
            });
        Some(
            div()
                .id("ql-video")
                .debug_selector(|| "ql-video".into())
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(theme::video_stage())
                .child(picture)
                .children(subtitle_overlay)
                .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| {
                    this.video_activity(cx);
                }))
                // A click dismisses the settings popover if open; otherwise it plays or pauses.
                // A double click switches fullscreen.
                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                    if let Some(view) = this.previewer.video.as_mut()
                        && view.settings_open
                    {
                        view.settings_open = false;
                        this.video_activity(cx);
                        cx.notify();
                        return;
                    }
                    this.video_toggle_play(cx);
                    if e.click_count() == 2 {
                        this.video_toggle_fullscreen(cx);
                    }
                }))
                .children(controls)
                .into_any_element(),
        )
    }

    /// The controls over the bottom of the picture: the seek bar, then play or pause, the time,
    /// the sound and fullscreen, light on a scrim that fades up into the picture.
    fn video_controls(
        &self,
        view: &VideoView,
        play: &Playback,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let playing = play.state == PlayState::Playing;
        let (icon, tip) = if playing {
            (Icon::Pause, t!("preview.video_pause"))
        } else {
            (Icon::PlayBadge, t!("preview.video_play"))
        };
        let duration = play.duration.filter(|d| *d > 0.);
        let this = cx.entity().downgrade();
        let seek_row = video_seek_row(view, play, this.clone());
        let time = match duration {
            Some(duration) => format!("{} / {}", clock(play.position), clock(duration)),
            None => clock(play.position),
        };
        let full = self.previewer.full.wanted;
        let (full_icon, full_tip) = if full {
            (Icon::FullscreenExit, t!("preview.video_exit_fullscreen"))
        } else {
            (Icon::Fullscreen, t!("preview.video_fullscreen"))
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap(theme::s_4())
            .child(player_button(
                "ql-video-play",
                icon,
                format!("{tip} (K)"),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.video_toggle_play(cx);
                }),
            ))
            .child(
                div()
                    .id("ql-video-speed")
                    .debug_selector(|| "ql-video-speed".into())
                    .px(theme::s_8())
                    .h(theme::h_ctl())
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::video_wash()))
                    .tooltip(crate::workspace::tooltip(
                        "Playback speed (click to reset to 1.00×)",
                    ))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if let Some(view) = this.previewer.video.as_mut()
                            && view.speed_hover != *hovered
                        {
                            view.speed_hover = *hovered;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.video_set_rate_value(1.0, cx);
                    }))
                    .child(
                        div()
                            .min_w(theme::scaled_px(38.))
                            .text_color(theme::video_ink())
                            .child(format_speed(play.playback_rate)),
                    )
                    .children((view.speed_hover || view.speed.dragging.get()).then(|| {
                        div()
                            .debug_selector(|| "ql-video-speed-slider".into())
                            .w(theme::scaled_px(84.))
                            .h(theme::scaled_px(16.))
                            .relative()
                            .child(track_with_ticks(
                                &view.speed,
                                speed_fraction(play.playback_rate),
                                SPEED_PRESETS.len(),
                                this.clone(),
                                |this, fraction, cx| this.video_set_rate(fraction, cx),
                            ))
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "ql-video-time".into())
                    .ml(theme::s_4())
                    .text_color(theme::video_ink_muted())
                    .child(time),
            )
            .child(div().flex_1())
            .children(
                play.has_audio
                    .then(|| self.video_sound(view, this.clone(), cx)),
            )
            .children((play.audio_tracks.len() > 1).then(|| {
                div()
                    .id("ql-video-audio-track")
                    .h(theme::h_ctl())
                    .px(theme::s_8())
                    .flex()
                    .items_center()
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::video_wash()))
                    .tooltip(crate::workspace::tooltip("Switch audio track"))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.video_next_audio_track(cx)),
                    )
                    .child(
                        play.audio_tracks
                            .iter()
                            .find(|t| t.selected)
                            .map_or_else(|| "Audio".to_owned(), |t| t.label.clone()),
                    )
            }))
            .children((!play.subtitle_tracks.is_empty()).then(|| {
                div()
                    .id("ql-video-captions")
                    .h(theme::h_ctl())
                    .px(theme::s_8())
                    .flex()
                    .items_center()
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::video_wash()))
                    .tooltip(crate::workspace::tooltip("Switch captions"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.video_cycle_subtitle_track(cx);
                    }))
                    .child(
                        play.subtitle_tracks
                            .iter()
                            .find(|track| track.selected)
                            .map_or_else(|| "CC Off".to_owned(), |track| track.label.clone()),
                    )
            }))
            .child(player_button(
                "ql-video-settings-toggle",
                Icon::Settings,
                "Player settings".to_owned(),
                cx.listener(|this, _: &ClickEvent, _, cx| this.video_toggle_settings(cx)),
            ))
            .children((!play.audio_only).then(|| {
                player_button(
                    "ql-video-fullscreen",
                    full_icon,
                    format!("{full_tip} (F)"),
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.video_toggle_fullscreen(cx);
                    }),
                )
            }));
        div()
            .id("ql-video-controls")
            .debug_selector(|| "ql-video-controls".into())
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .pt(theme::s_32())
            .px(theme::s_16())
            .pb(theme::s_8())
            .flex()
            .flex_col()
            .gap(theme::s_2())
            .bg(linear_gradient(
                180.,
                linear_color_stop(theme::video_scrim_clear(), 0.),
                linear_color_stop(theme::video_scrim(), 1.),
            ))
            .text_size(theme::fs_12())
            .text_color(theme::video_ink())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if let Some(view) = this.previewer.video.as_mut() {
                    view.controls.hovered = *hovered;
                }
                this.video_activity(cx);
            }))
            // Clicks on the bar are its own: they don't play or pause the picture under it.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(seek_row)
            .child(buttons)
            .children(view.settings_open.then(|| {
                self.video_settings_panel(view, play, this.clone(), cx)
            }))
    }

    fn video_settings_panel(
        &self,
        view: &VideoView,
        play: &Playback,
        this: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let audio_label = play
            .audio_tracks
            .iter()
            .find(|track| track.selected)
            .map_or_else(|| "Default".to_owned(), |track| track.label.clone());
        let captions_selected = play.subtitle_tracks.iter().find(|track| track.selected);
        let captions_label = captions_selected
            .map_or_else(|| "Off".to_owned(), |track| track.label.clone());
        let divider = || {
            div()
                .h(px(1.))
                .w_full()
                .bg(theme::video_wash())
        };
        let speed_pills = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme::s_2())
            .children(SPEED_PRESETS.iter().copied().map(|preset| {
                let active = (play.playback_rate - preset).abs() < 0.01;
                let label = if (preset - preset.round()).abs() < 0.01 {
                    format!("{:.0}×", preset)
                } else {
                    format!("{preset}×")
                };
                div()
                    .id(SharedString::from(format!("ql-speed-preset-{preset}")))
                    .flex_1()
                    .py(theme::s_4())
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::r_4())
                    .text_size(theme::fs_11())
                    .font_weight(if active {
                        theme::FW_STRONG
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .bg(if active {
                        theme::video_ink()
                    } else {
                        theme::video_wash()
                    })
                    .text_color(if active {
                        theme::video_stage()
                    } else {
                        theme::video_ink()
                    })
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme::video_track())
                        }
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.video_set_rate_value(preset, cx);
                    }))
                    .child(label)
            }));
        let audio_row = div()
            .id("ql-video-settings-audio")
            .px(theme::s_12())
            .py(theme::s_8())
            .flex()
            .items_center()
            .justify_between()
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .when(play.audio_tracks.len() > 1, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::video_wash()))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.video_next_audio_track(cx)),
                    )
            })
            .child(
                div()
                    .text_color(theme::video_ink_muted())
                    .child("Audio track"),
            )
            .child(
                div()
                    .px(theme::s_8())
                    .py(theme::s_2())
                    .rounded(theme::r_4())
                    .bg(theme::video_wash())
                    .text_color(if play.audio_tracks.is_empty() {
                        theme::video_ink_muted()
                    } else {
                        theme::video_ink()
                    })
                    .child(if play.audio_tracks.is_empty() {
                        "None".to_owned()
                    } else {
                        audio_label
                    }),
            );
        let captions_row = div()
            .id("ql-video-settings-captions")
            .px(theme::s_12())
            .py(theme::s_8())
            .flex()
            .items_center()
            .justify_between()
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .when(!play.subtitle_tracks.is_empty(), |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::video_wash()))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.video_cycle_subtitle_track(cx);
                    }))
            })
            .child(
                div()
                    .text_color(theme::video_ink_muted())
                    .child("Captions"),
            )
            .child(
                div()
                    .px(theme::s_8())
                    .py(theme::s_2())
                    .rounded(theme::r_4())
                    .bg(if captions_selected.is_some() {
                        theme::video_ink()
                    } else {
                        theme::video_wash()
                    })
                    .text_color(if captions_selected.is_some() {
                        theme::video_stage()
                    } else if play.subtitle_tracks.is_empty() {
                        theme::video_ink_muted()
                    } else {
                        theme::video_ink()
                    })
                    .child(if play.subtitle_tracks.is_empty() {
                        "None".to_owned()
                    } else {
                        captions_label
                    }),
            );
        div()
            .id("ql-video-settings")
            .debug_selector(|| "ql-video-settings".into())
            .absolute()
            .right(theme::s_16())
            .bottom(theme::scaled_px(60.))
            .w(theme::scaled_px(292.))
            .p(theme::s_12())
            .flex()
            .flex_col()
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .bg(theme::video_tip())
            .border_1()
            .border_color(theme::video_wash())
            .shadow_lg()
            .text_size(theme::fs_12())
            .text_color(theme::video_ink())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(theme::s_4())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .font_weight(theme::FW_STRONG)
                            .text_color(theme::video_ink())
                            .child(
                                svg()
                                    .path(Icon::Settings.path())
                                    .size(theme::icon_sm())
                                    .text_color(theme::video_ink()),
                            )
                            .child("Playback settings"),
                    )
                    .child(
                        div()
                            .id("ql-video-settings-close")
                            .size(theme::scaled_px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::r_4())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::video_wash()))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.video_toggle_settings(cx);
                            }))
                            .child(
                                svg()
                                    .path(Icon::Close.path())
                                    .size(theme::scaled_px(12.))
                                    .text_color(theme::video_ink_muted()),
                            ),
                    ),
            )
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_2())
                    .child(audio_row)
                    .child(captions_row),
            )
            .child(divider())
            .child(
                div()
                    .px(theme::s_4())
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(theme::video_ink_muted())
                                    .child("Playback speed"),
                            )
                            .child(
                                div()
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::video_ink())
                                    .child(format_speed(play.playback_rate)),
                            ),
                    )
                    .child(
                        div()
                            .id("ql-video-settings-speed")
                            .h(theme::scaled_px(18.))
                            .relative()
                            .child(track_with_ticks(
                                &view.speed_menu,
                                speed_fraction(play.playback_rate),
                                SPEED_PRESETS.len(),
                                this.clone(),
                                |this, fraction, cx| this.video_set_rate(fraction, cx),
                            )),
                    )
                    .child(speed_pills),
            )
            .child(divider())
            .child(
                div()
                    .px(theme::s_4())
                    .flex()
                    .flex_col()
                    .gap(theme::s_6())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(theme::video_ink_muted())
                                    .child("Subtitle size"),
                            )
                            .child(
                                div()
                                    .font_weight(theme::FW_STRONG)
                                    .text_color(theme::video_ink())
                                    .child(format!("{:.0} px", view.subtitle_size)),
                            ),
                    )
                    .child(
                        div()
                            .id("ql-video-settings-sub-size")
                            .h(theme::scaled_px(18.))
                            .relative()
                            .child(track_with_ticks(
                                &view.subtitle_size_track,
                                subtitle_size_fraction(view.subtitle_size),
                                7,
                                this,
                                |this, fraction, cx| this.video_set_subtitle_size(fraction, cx),
                            )),
                    ),
            )
            .into_any_element()
    }

    /// The sound button (mute on click) and, while the pointer is on it, its volume slider.
    fn video_sound(
        &self,
        view: &VideoView,
        this: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sound = self.previewer.sound;
        let (icon, tip) = if sound.muted {
            (Icon::VolumeMuted, t!("preview.video_unmute"))
        } else {
            (Icon::Volume, t!("preview.video_mute"))
        };
        let level = if sound.muted { 0. } else { sound.volume as f32 };
        let slider = (view.sound_hover || view.volume.dragging.get()).then(|| {
            div()
                .debug_selector(|| "ql-video-volume".into())
                .w(theme::scaled_px(72.))
                .h(theme::scaled_px(16.))
                .mr(theme::s_4())
                .relative()
                .child(track(&view.volume, level, this, |this, fraction, cx| {
                    this.video_set_volume(f64::from(fraction), cx);
                }))
        });
        div()
            .id("ql-video-sound")
            .flex()
            .items_center()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if let Some(view) = this.previewer.video.as_mut()
                    && view.sound_hover != *hovered
                {
                    view.sound_hover = *hovered;
                    cx.notify();
                }
            }))
            .child(player_button(
                "ql-video-mute",
                icon,
                tip.into_owned(),
                cx.listener(|this, _: &ClickEvent, _, cx| this.video_toggle_mute(cx)),
            ))
            .children(slider)
            .into_any_element()
    }

    /// The note over the poster frame of a video that can't be played here, with Open.
    pub(super) fn video_note(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self
            .previewer
            .video
            .as_ref()
            .filter(|v| v.path == preview.path)?;
        if !matches!(view.status, Status::Failed) {
            return None;
        }
        Some(floating(
            div()
                .id("ql-video-note")
                .debug_selector(|| "ql-video-note".into())
                .child(
                    div()
                        .pl(theme::s_12())
                        .pr(theme::s_8())
                        .child(t!("preview.video_cant_play").into_owned()),
                )
                .child(open_button(
                    "ql-video-open",
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| this.look_open(cx)),
                )),
            false,
        ))
    }

    /// Tests: what the player shows (`None`: no video).
    #[cfg(test)]
    pub(crate) fn video_shown_for_test(&self) -> Option<VideoShown> {
        let view = self.previewer.video.as_ref()?;
        Some(match &view.status {
            Status::Unavailable => VideoShown::Unavailable,
            Status::Opening => VideoShown::Opening,
            Status::Ready(play) if !play.shown => VideoShown::Waiting,
            Status::Ready(play) => match play.state {
                PlayState::Playing => VideoShown::Playing,
                PlayState::Paused => VideoShown::Paused,
                PlayState::Ended => VideoShown::Ended,
            },
            Status::Failed => VideoShown::Failed,
        })
    }

    /// Tests: the position the player shows, in seconds.
    #[cfg(test)]
    pub(crate) fn video_position_for_test(&self) -> Option<f64> {
        match &self.previewer.video.as_ref()?.status {
            Status::Ready(play) => Some(play.position),
            _ => None,
        }
    }

    /// Tests: which texture of the ring the next present draws.
    #[cfg(test)]
    pub(crate) fn video_frame_for_test(&self) -> Option<usize> {
        match &self.previewer.video.as_ref()?.status {
            Status::Ready(play) => Some(play.texture.current_index()),
            _ => None,
        }
    }

    /// Tests: whether the controls show (not fading out).
    #[cfg(test)]
    pub(crate) fn video_controls_shown_for_test(&self) -> bool {
        self.previewer
            .video
            .as_ref()
            .is_some_and(|v| v.controls.shown)
    }
}

/// The seek bar over the player's buttons, with the time under the pointer above it while the
/// pointer is on it or drags it.
fn video_seek_row(view: &VideoView, play: &Playback, this: WeakEntity<PreviewPane>) -> Div {
    let duration = play.duration.filter(|d| *d > 0.);
    let fraction = duration.map_or(0., |d| (play.position / d) as f32);
    let seek = track(&view.seek, fraction, this, |this, fraction, cx| {
        let duration = this
            .playing_video()
            .and_then(|(_, play)| play.duration)
            .unwrap_or(0.);
        this.video_seek_to(f64::from(fraction) * duration, cx);
    });
    let tip_at = (view.seek.dragging.get() || view.seek.hover.get().is_some())
        .then(|| view.seek.hover.get().unwrap_or(fraction))
        .zip(duration);
    div()
        .relative()
        .h(theme::scaled_px(16.))
        .w_full()
        .child(seek)
        .children(tip_at.map(|(at, duration)| {
            let width = view.seek.bounds.get().size.width;
            let label_w = theme::scaled_px(56.);
            let x = (width * at - label_w / 2.)
                .max(px(0.))
                .min((width - label_w).max(px(0.)));
            div()
                .absolute()
                .bottom(theme::scaled_px(20.))
                .left(x)
                .w(label_w)
                .py(theme::s_2())
                .flex()
                .justify_center()
                .rounded(theme::r_4())
                .bg(theme::video_tip())
                .text_color(theme::video_ink())
                .child(clock(f64::from(at) * duration))
        }))
}

/// A button of the player: a light icon in a square that gets a light wash under the pointer.
fn player_button(
    id: &'static str,
    icon: Icon,
    tip: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let tip = SharedString::from(tip);
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .a11y_button(tip.clone())
        .size(theme::h_ctl())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(theme::r_8())
        .cursor_pointer()
        .hover(|s| s.bg(theme::video_wash()))
        .tooltip(crate::workspace::tooltip(tip))
        .on_click(move |e, window, cx| {
            on_click(e, window, cx);
            cx.stop_propagation();
        })
        .child(
            svg()
                .path(icon.path())
                .size(theme::icon())
                .text_color(theme::video_ink()),
        )
}

/// What dragging a [`track`] does with the position under the pointer (0 to 1).
type Slide = fn(&mut PreviewPane, f32, &mut Context<PreviewPane>);

/// A thin light bar at `fraction` (0 to 1): a translucent track, the part up to the position in
/// full ink. Under the pointer it thickens and shows a knob; pressing anywhere jumps there, and
/// dragging follows. Fills its parent; `state` keeps where it was drawn and the pointer's place.
fn track(
    state: &Rc<Track>,
    fraction: f32,
    this: WeakEntity<PreviewPane>,
    slide: Slide,
) -> impl IntoElement {
    track_with_ticks(state, fraction, 0, this, slide)
}

fn track_with_ticks(
    state: &Rc<Track>,
    fraction: f32,
    ticks: usize,
    this: WeakEntity<PreviewPane>,
    slide: Slide,
) -> impl IntoElement {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    };
    let state = Rc::clone(state);
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds: Bounds<Pixels>, window, _| {
            state.bounds.set(bounds);
            let active = state.dragging.get() || state.hover.get().is_some();
            let thick = theme::scaled_px(if active { 5. } else { 3. });
            let mid = bounds.origin.y + bounds.size.height / 2.;
            let line = Bounds::new(
                point(bounds.origin.x, mid - thick / 2.),
                size(bounds.size.width, thick),
            );
            window.paint_quad(gpui::fill(line, theme::video_track()).corner_radii(thick / 2.));
            if ticks >= 2 {
                let tick = theme::scaled_px(3.);
                for i in 0..ticks {
                    let t = i as f32 / (ticks - 1) as f32;
                    let tx = bounds.origin.x + bounds.size.width * t;
                    let dot = Bounds::new(point(tx - tick / 2., mid - tick / 2.), size(tick, tick));
                    window.paint_quad(gpui::fill(dot, theme::video_ink_muted()).corner_radii(tick / 2.));
                }
            }
            let done = Bounds::new(line.origin, size(bounds.size.width * fraction, thick));
            window.paint_quad(gpui::fill(done, theme::video_ink()).corner_radii(thick / 2.));
            if active || ticks >= 2 {
                let knob = theme::scaled_px(if active { 12. } else { 9. });
                let x = bounds.origin.x + bounds.size.width * fraction;
                let dot = Bounds::new(point(x - knob / 2., mid - knob / 2.), size(knob, knob));
                window.paint_quad(gpui::fill(dot, theme::video_ink()).corner_radii(knob / 2.));
            }
            let at = move |x: Pixels| {
                ((x - bounds.origin.x) / bounds.size.width.max(px(1.))).clamp(0., 1.)
            };
            // Hovering counts a little above and below the thin line.
            let reach = bounds.dilate(theme::scaled_px(4.));
            let (s, this_down) = (Rc::clone(&state), this.clone());
            window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble
                    || e.button != MouseButton::Left
                    || !reach.contains(&e.position)
                {
                    return;
                }
                cx.stop_propagation();
                s.dragging.set(true);
                let f = at(e.position.x);
                let _ = this_down.update(cx, |this, cx| {
                    slide(this, f, cx);
                    this.video_activity(cx);
                });
            });
            let (s, this_move) = (Rc::clone(&state), this.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let hover = reach.contains(&e.position).then(|| at(e.position.x));
                let dragging = s.dragging.get() && e.pressed_button == Some(MouseButton::Left);
                if s.dragging.get() && !dragging {
                    s.dragging.set(false);
                }
                let changed = s.hover.replace(hover) != hover || dragging;
                if dragging {
                    cx.stop_propagation();
                }
                if changed {
                    let _ = this_move.update(cx, |this, cx| {
                        if dragging {
                            slide(this, at(e.position.x), cx);
                        }
                        cx.notify();
                    });
                }
            });
            let (s, this_up) = (Rc::clone(&state), this.clone());
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && s.dragging.replace(false) {
                    cx.stop_propagation();
                    let _ = this_up.update(cx, |_, cx| cx.notify());
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .cursor_pointer()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Times read like the details' lengths.
    #[test]
    fn clock_reads_like_lengths() {
        assert_eq!(clock(0.), arke_core::media_info::format_duration(0));
        assert_eq!(clock(65.4), arke_core::media_info::format_duration(65_400));
        assert_eq!(clock(-1.), arke_core::media_info::format_duration(0));
    }

    /// Each ring gets an id of its own, and starts on its first texture.
    #[test]
    fn rings_are_told_apart() {
        let a = ring(vec![1, 2, 3], 64, 36);
        let b = ring(vec![1, 2, 3], 64, 36);
        assert_ne!(a.id, b.id);
        assert_eq!(a.current_index(), 0);
        assert_ne!(a, b);
    }

    #[test]
    fn speed_slider_snaps_to_rounded_stops() {
        assert_eq!(snap_speed(0.0), 0.5);
        assert_eq!(snap_speed(0.32), 1.0);
        assert_eq!(snap_speed(0.35), 1.0);
        assert_eq!(snap_speed(0.65), 1.5);
        assert_eq!(snap_speed(1.0), 2.0);
        for preset in SPEED_PRESETS {
            assert!((snap_speed(speed_fraction(preset)) - preset).abs() < f64::EPSILON);
        }
        assert_eq!(format_speed(1.0), "1.00×");
        assert_eq!(format_speed(1.5), "1.50×");
        assert_eq!(format_speed(2.0), "2.00×");
    }

    #[test]
    fn parses_srt_and_webvtt_subtitles() {
        let sample = "\u{feff}1\r\n00:00:01,000 --> 00:00:03,500\r\n<i>Hello</i> world!\r\nSecond line\r\n\r\n2\r\n00:00:05.000 --> 00:00:07.250\r\n{\\an8}Next cue\r\n";
        let cues = parse_srt(sample);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello world!\nSecond line");
        assert_eq!(cues[1].text, "Next cue");
        assert_eq!(active_cue(&cues, 0.5), None);
        assert_eq!(active_cue(&cues, 2.0), Some("Hello world!\nSecond line"));
        assert_eq!(active_cue(&cues, 4.0), None);
        assert_eq!(active_cue(&cues, 6.0), Some("Next cue"));
    }
}
