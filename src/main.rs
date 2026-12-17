#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bundled;
mod chapters;
mod chrome;
mod fastfetch;
mod logo;
mod settings;
mod ytdlp;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use rust_glass::context::HostCommand;
use rust_glass::prelude::*;
use rust_glass::{Waker, WindowIcon};

use settings::Settings;
use ytdlp::{
    AUDIO_FORMATS, BITRATES, JobHandle, JobUpdate, LANGUAGES, MediaInfo, Msg, QUALITIES, Request, ToolStatus,
    VIDEO_FORMATS,
};

enum Status {
    Queued,
    Running { fraction: Option<f32>, speed: Option<f64>, eta: Option<f64>, part: u32, stage: Option<String> },
    Done(Option<PathBuf>),
    Failed(String),
    Cancelled,
}

impl Status {
    fn finished(&self) -> bool {
        matches!(self, Status::Done(_) | Status::Failed(_) | Status::Cancelled)
    }
}

struct Job {
    id: u64,
    title: String,
    request: Request,
    status: Status,
    handle: Option<Arc<JobHandle>>,
}

enum Action {
    Cancel,
    Retry,
    Remove,
    Reveal,
}

struct YtApp {
    settings: Settings,
    saved: Settings,
    page: usize,
    url: String,
    fetching: bool,
    info: Option<MediaInfo>,
    fetch_error: Option<String>,
    jobs: Vec<Job>,
    next_id: u64,
    tools: Option<ToolStatus>,
    updating: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Option<Waker>,
    logo: Option<ImageId>,
    /// Paste many links, one per line.
    many_links: bool,
    links_text: String,
    range_from: f32,
    range_to: f32,
    length_filter: usize,
    /// Cut a full-album video into songs.
    split_album: bool,
    album_artist: String,
    album_year: String,
    /// Which songs of the album to keep.
    album_picked: Vec<bool>,
    /// Details already fetched, by link, so fetching one again is instant.
    fetch_cache: std::collections::HashMap<String, MediaInfo>,
    /// The link(s) of the fetch in flight, or of the last one started.
    fetch_key: String,
    /// When the link field last changed, to fetch on its own once typing stops.
    url_seen: String,
    url_changed_at: f64,
    /// Id of the fetch whose later pages are welcome.
    fetch_id: u64,
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn bytes(n: f64) -> String {
    let units = ["B", "KB", "MB", "GB"];
    let mut v = n;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

/// File name presets: label, yt-dlp output template, example.
const NAME_PRESETS: &[(&str, &str, &str)] = &[
    ("Title", "%(title)s.%(ext)s", "Never Gonna Give You Up.mp3"),
    ("Title [ID]", "%(title)s [%(id)s].%(ext)s", "Never Gonna Give You Up [dQw4w9WgXcQ].mp3"),
    (
        "Artist - Title",
        "%(meta_artist,artist,uploader)s - %(meta_title,track,title)s.%(ext)s",
        "Rick Astley - Never Gonna Give You Up.mp3",
    ),
    (
        "Track - Title",
        "%(playlist_index&{:02d} - |)s%(meta_title,track,title)s.%(ext)s",
        "03 - Never Gonna Give You Up.mp3",
    ),
    (
        "Track - Artist - Title",
        "%(playlist_index&{:02d} - |)s%(meta_artist,artist,uploader)s - %(meta_title,track,title)s.%(ext)s",
        "03 - Rick Astley - Never Gonna Give You Up.mp3",
    ),
    (
        "Channel - Title",
        "%(channel,uploader)s - %(title)s.%(ext)s",
        "Rick Astley - Never Gonna Give You Up (Official Video).mp3",
    ),
];

/// Whether the text looks like a whole link, worth fetching without a click.
fn looks_like_link(s: &str) -> bool {
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(s);
    !s.contains(char::is_whitespace)
        && (rest.starts_with("www.youtube.com/")
            || rest.starts_with("youtube.com/")
            || rest.starts_with("m.youtube.com/")
            || rest.starts_with("music.youtube.com/")
            || rest.starts_with("youtu.be/"))
        && rest.len() > 16
}

const LENGTHS: &[&str] = &["Any length", "Under 4 min", "Under 10 min", "Over 10 min", "Over 30 min"];

/// The sidebar's footer: one row per tool with a status dot and its version.
fn tool_status(ui: &mut Ui, tools: Option<&ytdlp::ToolStatus>, dark: bool) {
    let rows: Vec<(&str, String, Color)> = match tools {
        None => {
            vec![("yt-dlp", "checking…".into(), Color::gray(0.6)), ("ffmpeg", "checking…".into(), Color::gray(0.6))]
        }
        Some(t) => {
            let yt = match (&t.ytdlp, ytdlp::update_state(t)) {
                (None, _) => ("missing".to_string(), Color::RED),
                (Some(v), ytdlp::UpdateState::Available(_)) => (v.clone(), Color::ORANGE),
                (Some(v), _) if t.ytdlp_bundled => (format!("{v}, built in"), Color::GREEN),
                (Some(v), _) => (v.clone(), Color::GREEN),
            };
            let ff = match (&t.ffmpeg, t.ffmpeg_bundled) {
                (Some(_), true) => ("built in".to_string(), Color::GREEN),
                (Some(v), false) => (shorten(v, 14), Color::GREEN),
                (None, _) => ("missing".into(), Color::RED),
            };
            vec![("yt-dlp", yt.0, yt.1), ("ffmpeg", ff.0, ff.1)]
        }
    };
    let w = ui.available_width();
    let row_h = 30.0;
    let tile = ui.allocate(vec2(w, row_h * rows.len() as f32 + 12.0));
    let text = if dark { Color::WHITE } else { Color::gray(0.1) };
    let name_style = TextStyle::new(13.0).weight(Weight::Semibold);
    let value_style = TextStyle::new(12.0);
    let layouts: Vec<_> =
        rows.iter().map(|(n, v, _)| (ui.layout_text(n, &name_style), ui.layout_text(v, &value_style))).collect();
    let mut p = ui.painter();
    p.fill(tile, Corner::Radius(12.0), text.alpha(if dark { 0.06 } else { 0.05 }));
    p.stroke(tile, Corner::Radius(12.0), 1.0, text.alpha(0.08));
    for (i, ((_, _, dot), (name, value))) in rows.iter().zip(&layouts).enumerate() {
        let cy = tile.min.y + 6.0 + row_h * (i as f32 + 0.5);
        if i > 0 {
            let y = tile.min.y + 6.0 + row_h * i as f32;
            p.fill(
                Rect { min: vec2(tile.min.x + 12.0, y), max: vec2(tile.max.x - 12.0, y + 1.0) },
                Corner::Radius(0.0),
                text.alpha(0.07),
            );
        }
        let d = 8.0;
        let dot_r = Rect { min: vec2(tile.min.x + 14.0, cy - d / 2.0), max: vec2(tile.min.x + 14.0 + d, cy + d / 2.0) };
        p.shadow(dot_r, Corner::Capsule, 5.0, dot.alpha(0.6));
        p.fill(dot_r, Corner::Capsule, *dot);
        p.text(vec2(tile.min.x + 30.0, cy - name.size.y / 2.0), name, text.alpha(0.9));
        // The version sits in a small pill on the right.
        let pw = value.size.x + 14.0;
        let pill = Rect { min: vec2(tile.max.x - 10.0 - pw, cy - 10.0), max: vec2(tile.max.x - 10.0, cy + 10.0) };
        p.fill(pill, Corner::Capsule, text.alpha(0.07));
        p.text(vec2(pill.min.x + 7.0, cy - value.size.y / 2.0), value, text.alpha(0.62));
    }
}

fn length_ok(filter: usize, duration: Option<f64>) -> bool {
    let Some(d) = duration else {
        return filter == 0;
    };
    match filter {
        1 => d < 240.0,
        2 => d < 600.0,
        3 => d >= 600.0,
        4 => d >= 1800.0,
        _ => true,
    }
}

/// A progress bar for work of unknown length: a segment glides across the
/// track, easing in and out, instead of filling up and starting over.
fn busy_bar(ui: &mut Ui, tint: Color) {
    // Same size and colors as the regular ProgressBar, so the row keeps its look.
    let w = ui.available_width().clamp(60.0, 460.0);
    let h = 6.0;
    let track = ui.allocate(vec2(w, h));
    let back = ui.surface.strong_fill_color();
    let phase = (ui.ctx.time as f32 / 1.4).fract();
    let eased = phase * phase * (3.0 - 2.0 * phase);
    let seg = w * 0.3;
    let x0 = track.min.x - seg + (w + seg) * eased;
    let (a, b) = (x0.max(track.min.x), (x0 + seg).min(track.max.x));
    let mut p = ui.painter();
    p.fill(track, Corner::Capsule, back);
    if b - a > h * 0.5 {
        p.fill(Rect { min: vec2(a, track.min.y), max: vec2(b, track.max.y) }, Corner::Capsule, tint);
    }
    ui.ctx.request_repaint();
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 1).collect::<String>() + "…" }
}

impl YtApp {
    fn new() -> Self {
        let settings = Settings::load();
        let (tx, rx) = channel();
        Self {
            saved: settings.clone(),
            settings,
            page: 0,
            url: String::new(),
            fetching: false,
            info: None,
            fetch_error: None,
            jobs: Vec::new(),
            next_id: 1,
            tools: None,
            updating: false,
            tx,
            rx,
            waker: None,
            logo: None,
            many_links: false,
            links_text: String::new(),
            range_from: 1.0,
            range_to: 1.0,
            length_filter: 0,
            split_album: false,
            album_artist: String::new(),
            album_year: String::new(),
            album_picked: Vec::new(),
            fetch_cache: Default::default(),
            fetch_key: String::new(),
            url_seen: String::new(),
            url_changed_at: 0.0,
            fetch_id: 0,
        }
    }

    fn wake_fn(&self) -> impl Fn() + Send + Sync + 'static {
        let w = self.waker.clone();
        move || {
            if let Some(w) = &w {
                w.wake();
            }
        }
    }

    fn check_tools(&mut self) {
        self.tools = None;
        ytdlp::check_tools(self.settings.clone(), self.tx.clone(), self.wake_fn());
    }

    fn links(&self) -> Vec<String> {
        if self.many_links {
            self.links_text
                .split(['\n', ' ', '\t'])
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        } else {
            let u = self.url.trim();
            if u.is_empty() { vec![] } else { vec![u.to_string()] }
        }
    }

    fn show_info(&mut self, info: MediaInfo) {
        self.range_from = 1.0;
        self.range_to = info.entries.len().max(1) as f32;
        self.length_filter = 0;
        self.split_album = info.album.is_some() && chapters::title_says_album(&info.title);
        self.album_artist = info.album.as_ref().and_then(|a| a.artist.clone()).unwrap_or_default();
        self.album_year = info.album.as_ref().and_then(|a| a.year.clone()).unwrap_or_default();
        self.album_picked = vec![true; info.album.as_ref().map_or(0, |a| a.tracks.len())];
        self.info = Some(info);
    }

    fn start_fetch(&mut self) {
        let links = self.links();
        if links.is_empty() || self.fetching {
            return;
        }
        self.fetch_key = links.join("\n");
        if let Some(info) = self.fetch_cache.get(&self.fetch_key).cloned() {
            self.fetch_error = None;
            self.show_info(info);
            return;
        }
        self.fetching = true;
        self.fetch_error = None;
        self.info = None;
        let (s, t, tx, wake) =
            (self.settings.clone(), self.tools.clone().unwrap_or_default(), self.tx.clone(), self.wake_fn());
        if links.len() == 1 {
            self.fetch_id = ytdlp::fetch(s, t, links.into_iter().next().unwrap(), tx, wake);
        } else {
            ytdlp::fetch_many(s, t, links, tx, wake);
        }
    }

    fn handle_messages(&mut self, ctx: &mut Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Fetched(r) => {
                    self.fetching = false;
                    match r {
                        Ok(info) => {
                            if self.fetch_cache.len() > 50 {
                                self.fetch_cache.clear();
                            }
                            if !info.loading_more {
                                self.fetch_cache.insert(self.fetch_key.clone(), info.clone());
                            }
                            self.show_info(info);
                        }
                        Err(e) => self.fetch_error = Some(e),
                    }
                }
                Msg::FetchedMore { fetch, entries, done } => {
                    let Some(info) = self.info.as_mut().filter(|_| fetch == self.fetch_id) else {
                        continue;
                    };
                    // Keep "to" at the end when it was at the end.
                    let at_end = self.range_to.round() as usize >= info.entries.len();
                    info.entries.extend(entries);
                    if at_end {
                        self.range_to = info.entries.len().max(1) as f32;
                    }
                    if done {
                        info.loading_more = false;
                        self.fetch_cache.insert(self.fetch_key.clone(), info.clone());
                    }
                }
                Msg::Tools(t) => self.tools = Some(t),
                Msg::Updated(r) => {
                    self.updating = false;
                    match r {
                        Ok(text) => ctx.toast(Some(Icon::Check), shorten(&text, 80)),
                        Err(text) => ctx.toast(Some(Icon::Warning), shorten(&text, 80)),
                    }
                    self.check_tools();
                }
                Msg::FolderPicked(p) => self.settings.output_dir = p.to_string_lossy().into_owned(),
                Msg::Job(id, update) => {
                    let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
                        continue;
                    };
                    match update {
                        JobUpdate::Progress { fraction, speed, eta, part } => {
                            job.status = Status::Running { fraction, speed, eta, part, stage: None };
                        }
                        JobUpdate::Stage(s) => {
                            if let Status::Running { stage, .. } = &mut job.status {
                                *stage = Some(s);
                            }
                        }
                        JobUpdate::Done(path) => {
                            job.status = Status::Done(path);
                            job.handle = None;
                        }
                        JobUpdate::Failed(e) => {
                            job.status = Status::Failed(e);
                            job.handle = None;
                        }
                        JobUpdate::Cancelled => {
                            job.status = Status::Cancelled;
                            job.handle = None;
                        }
                    }
                    if self.jobs.iter().all(|j| j.status.finished()) && !self.jobs.is_empty() {
                        let failed = self.jobs.iter().filter(|j| matches!(j.status, Status::Failed(_))).count();
                        if self.settings.open_when_done {
                            let last = self.jobs.iter().rev().find_map(|j| match &j.status {
                                Status::Done(Some(p)) => Some(p.clone()),
                                _ => None,
                            });
                            ytdlp::reveal(&last.unwrap_or_else(|| PathBuf::from(&self.settings.output_dir)));
                        }
                        if failed == 0 {
                            ctx.toast(Some(Icon::Check), "All downloads finished");
                        } else {
                            ctx.toast(Some(Icon::Warning), format!("Finished, {failed} failed"));
                        }
                    }
                }
            }
        }
    }

    /// Starts queued jobs while there is room.
    fn schedule(&mut self) {
        // Wait for the tool check, so the first jobs know whether ffmpeg is there.
        let Some(tools) = self.tools.clone() else {
            return;
        };
        let limit = self.settings.concurrent.clamp(1, 8) as usize;
        let mut running = self.jobs.iter().filter(|j| j.handle.is_some()).count();
        for i in 0..self.jobs.len() {
            if running >= limit {
                break;
            }
            if !matches!(self.jobs[i].status, Status::Queued) {
                continue;
            }
            let handle = Arc::new(JobHandle::default());
            let wake = self.wake_fn();
            let job = &mut self.jobs[i];
            job.handle = Some(handle.clone());
            job.status =
                Status::Running { fraction: None, speed: None, eta: None, part: 1, stage: Some("Starting".into()) };
            ytdlp::download(
                job.id,
                self.settings.clone(),
                job.request.clone(),
                tools.clone(),
                handle,
                self.tx.clone(),
                wake,
            );
            running += 1;
        }
    }

    fn enqueue_selection(&mut self, ctx: &mut Context) {
        let Some(info) = &self.info else { return };
        let split = info.album.clone().filter(|_| self.split_album && !info.is_playlist).map(|mut a| {
            let artist = self.album_artist.trim();
            a.artist = (!artist.is_empty()).then(|| artist.to_string());
            let year = self.album_year.trim();
            a.year = (!year.is_empty()).then(|| year.to_string());
            if a.album.trim().is_empty() {
                a.album = info.title.clone();
            }
            let picked = &self.album_picked;
            let mut i = 0;
            a.tracks.retain(|_| {
                i += 1;
                picked.get(i - 1).copied().unwrap_or(true)
            });
            a
        });
        if split.as_ref().is_some_and(|a| a.tracks.is_empty()) {
            ctx.toast(Some(Icon::Warning), "No songs selected");
            return;
        }
        if let Some(album) = split {
            let n = album.tracks.len();
            let request = Request {
                url: info.entries.first().map(|e| e.url.clone()).unwrap_or_else(|| info.url.clone()),
                playlist_item: None,
                audio: self.settings.audio,
                video_format: self.settings.video_format,
                audio_format: self.settings.audio_format,
                quality: self.settings.quality,
                subfolder: None,
                split_album: Some(album.clone()),
            };
            let title = if n as u32 == album.total {
                format!("{} ({n} songs)", album.album)
            } else {
                format!("{} ({n} of {} songs)", album.album, album.total)
            };
            self.jobs.push(Job { id: self.next_id, title, request, status: Status::Queued, handle: None });
            self.next_id += 1;
            ctx.toast(
                Some(Icon::Download),
                format!("Added the album, {n} song{} will be saved", if n == 1 { "" } else { "s" }),
            );
            return;
        }
        let mut added = 0;
        for e in info.entries.iter().filter(|e| e.selected) {
            let subfolder = e
                .playlist
                .as_ref()
                .filter(|_| self.settings.playlist_subfolder)
                .map(|p| ytdlp::safe_folder_name(&p.title));
            let request = Request {
                url: e.playlist.as_ref().map(|p| p.url.clone()).unwrap_or_else(|| e.url.clone()),
                playlist_item: e.playlist.as_ref().map(|p| p.index),
                audio: self.settings.audio,
                video_format: self.settings.video_format,
                audio_format: self.settings.audio_format,
                quality: self.settings.quality,
                subfolder: subfolder.clone(),
                split_album: None,
            };
            self.jobs.push(Job {
                id: self.next_id,
                title: e.title.clone(),
                request,
                status: Status::Queued,
                handle: None,
            });
            self.next_id += 1;
            added += 1;
        }
        let what = if self.settings.audio { "audio" } else { "video" };
        ctx.toast(Some(Icon::Download), format!("Added {added} {what} download{}", if added == 1 { "" } else { "s" }));
    }

    fn title_bar(&mut self, ctx: &mut Context) {
        let screen = ctx.screen;
        let bar = Rect { min: screen.min, max: vec2(screen.max.x, screen.min.y + chrome::HEIGHT) };
        let button = vec2(46.0, 34.0);
        let buttons_w = button.x * 3.0 + 8.0;
        let ppp = ctx.pixels_per_point;
        chrome::set_layout((chrome::HEIGHT * ppp).round() as i32, (buttons_w * ppp).round() as i32);
        let maximized = chrome::is_maximized();
        let logo = self.logo;
        let dark = self.settings.dark;

        let mut clicked = None;
        region(ctx, "title-bar", bar, |ui| {
            let text = if dark { Color::WHITE } else { Color::gray(0.1) };
            if let Some(img) = logo {
                let r = Rect::from_min_size(vec2(bar.min.x + 16.0, bar.min.y + 11.0), vec2(22.0, 22.0));
                ui.painter().image(r, 0.0, img, rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            }
            let title = ui.layout_text("Glass Tube", &TextStyle::new(14.0).weight(Weight::Semibold));
            let y = bar.center().y - title.size.y / 2.0;
            ui.painter().text(vec2(bar.min.x + 46.0, y), &title, text);
            let sub = ui.layout_text("YouTube downloader", &TextStyle::new(12.0));
            let x = bar.min.x + 46.0 + title.size.x + 10.0;
            ui.painter().text(vec2(x, bar.center().y - sub.size.y / 2.0), &sub, text.alpha(0.55));

            for (i, kind) in ["min", "max", "close"].into_iter().enumerate() {
                let min = vec2(bar.max.x - 4.0 - button.x * (3 - i) as f32, bar.min.y + 5.0);
                let r = Rect::from_min_size(min, button);
                let id = ui.make_id(("title-button", kind));
                let resp = ui.interact(id, r, Sense::Click);
                let hover_fill = match kind {
                    "close" => Color::hex(0xE81123),
                    _ if dark => Color::white(0.12),
                    _ => Color::black(0.08),
                };
                let fg = if kind == "close" && resp.hovered { Color::WHITE } else { text };
                let mut p = ui.painter();
                if resp.hovered {
                    p.fill(r, 8.0, if resp.held { hover_fill.alpha(0.75) } else { hover_fill });
                }
                let c = r.center();
                match kind {
                    "min" => p.line(vec2(c.x - 5.0, c.y), vec2(c.x + 5.0, c.y), 1.2, fg),
                    "max" if maximized => {
                        p.stroke(Rect::from_center_size(c + vec2(-1.5, 1.5), vec2(8.0, 8.0)), 1.5, 1.1, fg);
                        p.line(vec2(c.x - 3.0, c.y - 5.5), vec2(c.x + 5.5, c.y - 5.5), 1.1, fg);
                        p.line(vec2(c.x + 5.5, c.y - 5.5), vec2(c.x + 5.5, c.y + 3.0), 1.1, fg);
                    }
                    "max" => p.stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.5, 1.1, fg),
                    _ => p.icon(c, 15.0, Icon::Close, fg),
                }
                if resp.clicked() {
                    clicked = Some(kind);
                }
            }
        });

        match clicked {
            Some("min") => chrome::minimize(),
            Some("max") => chrome::toggle_maximize(),
            Some("close") => {
                self.cancel_all_running();
                ctx.host_commands.push(HostCommand::Close);
            }
            _ => {}
        }
    }

    fn cancel_all_running(&self) {
        for j in &self.jobs {
            if let Some(h) = &j.handle {
                h.cancel();
            }
        }
    }

    fn background(&self, ctx: &mut Context) {
        let s = ctx.screen.expand(64.0);
        let t = ctx.screen;
        let dark = self.settings.dark;
        let mut bg = ctx.background();
        if dark {
            bg.gradient(s, 0.0, Color::hex(0x12091f), Color::hex(0x2a0710), vec2(1.0, 1.0));
        } else {
            bg.gradient(s, 0.0, Color::hex(0xfde4ea), Color::hex(0xdfe8ff), vec2(1.0, 1.0));
        }
        // Soft colored light for the glass to bend.
        let a = if dark { 0.55 } else { 0.35 };
        let blobs = [
            (vec2(t.min.x + t.width() * 0.18, t.min.y + t.height() * 0.2), 260.0, Color::hex(0xff0033).alpha(a)),
            (vec2(t.min.x + t.width() * 0.85, t.min.y + t.height() * 0.3), 220.0, Color::hex(0x7c3aed).alpha(a)),
            (vec2(t.min.x + t.width() * 0.6, t.min.y + t.height() * 0.9), 300.0, Color::hex(0xff7a00).alpha(a * 0.8)),
            (vec2(t.min.x + t.width() * 0.05, t.min.y + t.height() * 0.85), 200.0, Color::hex(0x0a84ff).alpha(a * 0.8)),
        ];
        for (c, r, col) in blobs {
            let rr = Rect::from_center_size(c, vec2(r, r));
            bg.shadow(rr, Corner::Capsule, r * 0.9, col);
        }
    }

    fn download_page(&mut self, ui: &mut Ui) {
        ui.heading("Download");
        ui.space(2.0);

        // Link, and what to make of it, in one card at the top.
        let mut fetch = false;
        let mut pick = false;
        let mut open = false;
        ui.card(|ui| {
            if self.many_links {
                let w = ui.available_width();
                ui.add(
                    TextEdit::new(&mut self.links_text)
                        .hint("Paste links here, one per line: videos, playlists or channels")
                        .rows(4)
                        .width(w),
                );
            }
            ui.horizontal(|ui| {
                if !self.many_links {
                    let w = (ui.available_width() - 270.0).max(220.0);
                    ui.add(
                        TextEdit::new(&mut self.url)
                            .hint("Paste a YouTube video, playlist or channel link")
                            .icon(Icon::Link)
                            .width(w),
                    );
                } else {
                    let n = self.links_text.split(['\n', ' ', '\t']).filter(|l| !l.trim().is_empty()).count();
                    let w = (ui.available_width() - 270.0).max(120.0);
                    ui.vertical(w, |ui| {
                        ui.caption(&format!("{n} link{}", if n == 1 { "" } else { "s" }));
                    });
                }
                let many = ui
                    .add(Button::new(if self.many_links { "One link" } else { "Many" }).icon(Icon::Layers).small())
                    .on_hover_text(ui, "Switch between one link and a list of links");
                if many.clicked() {
                    self.many_links = !self.many_links;
                    if self.many_links && !self.url.trim().is_empty() && self.links_text.trim().is_empty() {
                        self.links_text = self.url.trim().to_string() + "\n";
                    }
                }
                if ui.add(Button::new("Paste").icon(Icon::Copy)).clicked()
                    && let Some(text) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok())
                {
                    if self.many_links {
                        if !self.links_text.is_empty() && !self.links_text.ends_with('\n') {
                            self.links_text.push('\n');
                        }
                        self.links_text.push_str(text.trim());
                        self.links_text.push('\n');
                    } else {
                        self.url = text.trim().to_string();
                        fetch = true;
                    }
                }
                let can = !self.fetching && !self.links().is_empty();
                ui.add_enabled(can, |ui| {
                    if ui.add(Button::new("Fetch").icon(Icon::Search).prominent()).clicked() {
                        fetch = true;
                    }
                });
            });
            ui.horizontal(|ui| {
                let mut mode = self.settings.audio as usize;
                ui.add(Segmented::new(&mut mode, &["Video", "Audio"]).width(180.0));
                self.settings.audio = mode == 1;
                ui.space(8.0);
                if self.settings.audio {
                    ComboBox::new(&mut self.settings.audio_format, AUDIO_FORMATS).width(100.0).show(ui);
                    let fmt = AUDIO_FORMATS[self.settings.audio_format.min(AUDIO_FORMATS.len() - 1)];
                    if matches!(fmt, "mp3" | "m4a" | "opus") {
                        ComboBox::new(&mut self.settings.audio_bitrate, BITRATES).width(130.0).show(ui);
                    }
                } else {
                    ComboBox::new(&mut self.settings.video_format, VIDEO_FORMATS).width(96.0).show(ui);
                    ComboBox::new(&mut self.settings.quality, QUALITIES).width(110.0).show(ui);
                }
                let names: Vec<&str> = LANGUAGES.iter().map(|l| l.0).collect();
                ComboBox::new(&mut self.settings.audio_language, &names).width(140.0).show(ui);
            });

            // Options as toggle chips: all visible, one row.
            ui.horizontal(|ui| {
                let s = &mut self.settings;
                let audio = s.audio;
                let chip = |ui: &mut Ui, on: &mut bool, icon: Icon, label: &str, tip: &str| {
                    let r = ui.add(Button::new(label).icon(icon).small().selected(*on));
                    if r.clicked() {
                        *on = !*on;
                    }
                    r.on_hover_text(ui, tip);
                };
                chip(
                    ui,
                    &mut s.embed_thumbnail,
                    Icon::Photo,
                    if audio { "Cover art" } else { "Thumbnail" },
                    "Embed the thumbnail",
                );
                chip(
                    ui,
                    &mut s.embed_metadata,
                    Icon::Music,
                    "Tags",
                    "Title, artist, album, track number, year and genre",
                );
                if !audio {
                    chip(ui, &mut s.subtitles, Icon::Keyboard, "Subtitles", "Download and embed subtitles");
                }
                chip(ui, &mut s.sponsorblock, Icon::Flash, "Skip sponsors", "Cut sponsor segments (SponsorBlock)");
            });
            ui.horizontal(|ui| {
                let s = &mut self.settings;
                let chip = |ui: &mut Ui, on: &mut bool, icon: Icon, label: &str, tip: &str| {
                    let r = ui.add(Button::new(label).icon(icon).small().selected(*on));
                    if r.clicked() {
                        *on = !*on;
                    }
                    r.on_hover_text(ui, tip);
                };
                chip(
                    ui,
                    &mut s.playlist_subfolder,
                    Icon::Layers,
                    "Playlist folder",
                    "Put a playlist in a folder of its own",
                );
                chip(
                    ui,
                    &mut s.skip_existing,
                    Icon::Check,
                    "Skip downloaded",
                    "Remember what was downloaded and skip it next time",
                );
                chip(
                    ui,
                    &mut s.open_when_done,
                    Icon::Folder,
                    "Open when done",
                    "Open the folder when all downloads finish",
                );
            });

            ui.separator();
            // Where files go, always in view.
            ui.horizontal(|ui| {
                let c = ui.surface.text_color();
                let r = ui.allocate(vec2(22.0, 22.0));
                ui.painter().icon(r.center(), 18.0, Icon::Folder, c);
                let w = (ui.available_width() - 190.0).max(120.0);
                ui.vertical(w, |ui| {
                    ui.caption("Saving to");
                    ui.strong(&shorten(&self.settings.output_dir, 64));
                });
                pick = ui.add(Button::new("Change").small()).clicked();
                open = ui.add(Button::new("Open").small()).clicked();
            });
        });
        // Fetch on its own a moment after a link is typed or pasted.
        if !self.many_links {
            let now = ui.ctx.time;
            if self.url != self.url_seen {
                self.url_seen = self.url.clone();
                self.url_changed_at = now;
            }
            let link = self.url.trim();
            let pending = looks_like_link(link) && link != self.fetch_key;
            if pending && !self.fetching {
                if now - self.url_changed_at >= 0.35 {
                    fetch = true;
                } else {
                    ui.ctx.request_repaint();
                }
            }
        }
        if fetch {
            self.start_fetch();
        }
        if let Some(t) = &self.tools {
            if t.ytdlp.is_none() {
                ui.card(|ui| {
                    ui.strong("yt-dlp was not found");
                    ui.secondary(if bundled::YTDLP_AVAILABLE {
                        "The built-in yt-dlp could not be started. Check that your antivirus didn't remove it, or set another yt-dlp in Settings."
                    } else {
                        "Install it (winget install yt-dlp, or pip install yt-dlp) or set its path in Settings."
                    });
                });
            } else if t.ffmpeg.is_none() {
                ui.card(|ui| {
                    ui.strong("ffmpeg was not found");
                    ui.secondary("Videos are limited to single-file formats and audio is saved without conversion.");
                });
            }
        }

        // Results come right after the link.
        if self.fetching {
            ui.card(|ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Fetching details…");
                });
            });
        }
        if let Some(e) = &self.fetch_error {
            ui.card(|ui| {
                ui.strong("Could not fetch that link");
                ui.secondary(e);
            });
        }

        let mut enqueue = false;
        // Room left for the playlist rows: the card's header and padding take the rest.
        let list_room = (ui.available_height() - 200.0).max(120.0);
        if let Some(info) = &mut self.info {
            ui.card(|ui| {
                let total: f64 = info.entries.iter().filter_map(|e| e.duration).sum();
                let mut meta = Vec::new();
                if let Some(u) = &info.uploader {
                    meta.push(u.clone());
                }
                if info.is_playlist {
                    let more = if info.loading_more { "+" } else { "" };
                    meta.push(format!("{}{more} videos", info.entries.len()));
                }
                if !info.errors.is_empty() {
                    meta.push(format!("{} links failed", info.errors.len()));
                }
                if total > 0.0 {
                    meta.push(clock(total));
                }
                let count = info.entries.iter().filter(|e| e.selected).count();
                let what = if self.settings.audio { "audio" } else { "video" };
                let n_songs = info.album.as_ref().map(|a| a.tracks.len()).unwrap_or(0);
                let splitting = self.split_album && n_songs > 0 && !info.is_playlist;
                if n_songs > 0 && !info.is_playlist {
                    meta.push(format!("{n_songs} songs"));
                }
                let picked = self.album_picked.iter().filter(|p| **p).count();
                let label = if splitting {
                    format!("Download {picked} song{}", if picked == 1 { "" } else { "s" })
                } else if !info.is_playlist {
                    format!("Download {what}")
                } else {
                    format!("Download {count} as {what}")
                };

                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 230.0).max(160.0);
                    ui.vertical(w, |ui| {
                        ui.subheading(&shorten(&info.title, 70));
                        ui.secondary(&meta.join("  ·  "));
                    });
                    ui.add_enabled(if splitting { picked > 0 } else { count > 0 }, |ui| {
                        if ui.add(Button::new(&label).icon(Icon::Download).prominent()).clicked() {
                            enqueue = true;
                        }
                    });
                });

                if let (Some(album), false) = (&mut info.album, info.is_playlist) {
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            Button::new(&format!("Split into {} songs", album.tracks.len()))
                                .icon(Icon::Layers)
                                .small()
                                .selected(self.split_album),
                        );
                        if r.clicked() {
                            self.split_album = !self.split_album;
                        }
                        r.on_hover_text(ui, "Save each song of this video as its own tagged file");
                        let source =
                            if album.from_chapters { "from the video's chapters" } else { "from the description" };
                        ui.caption(&format!("Track list {source}"));
                    });
                    if self.split_album {
                        ui.horizontal(|ui| {
                            let w = ui.available_width();
                            ui.caption("Album");
                            ui.add(TextEdit::new(&mut album.album).hint("Album").width((w * 0.38).max(120.0)));
                            ui.caption("Artist");
                            ui.add(TextEdit::new(&mut self.album_artist).hint("Artist").width((w * 0.28).max(100.0)));
                            ui.caption("Year");
                            ui.add(TextEdit::new(&mut self.album_year).hint("Year").width(70.0));
                        });
                        let n = album.tracks.len();
                        if self.album_picked.len() != n {
                            self.album_picked = vec![true; n];
                        }
                        ui.horizontal(|ui| {
                            if ui.add(Button::new("Select all").small()).clicked() {
                                self.album_picked.iter_mut().for_each(|p| *p = true);
                            }
                            if ui.add(Button::new("Select none").small()).clicked() {
                                self.album_picked.iter_mut().for_each(|p| *p = false);
                            }
                            let k = self.album_picked.iter().filter(|p| **p).count();
                            ui.caption(&format!("{k} of {n} songs selected"));
                        });
                        let row = 30.0;
                        let height = ((row + ui.spacing) * n as f32 - ui.spacing).min((list_room - 80.0).max(100.0));
                        let album_ref = &*album;
                        let picked = &mut self.album_picked;
                        ScrollArea::new().id("tracks").height(height).fade(8.0, 8.0).show_rows(
                            ui,
                            row,
                            n,
                            |ui, range| {
                                let w = ui.available_width();
                                for i in range {
                                    let t = &album_ref.tracks[i];
                                    let r = ui.allocate(vec2(w, row));
                                    let who = album_ref.track_artist(t).map(|a| format!("{a} – ")).unwrap_or_default();
                                    let len = if t.end.is_finite() { clock(t.duration()) } else { String::new() };
                                    ui.row_in_rect(("track", i), r, |ui| {
                                        ui.horizontal(|ui| {
                                            let tw = (ui.available_width() - 60.0).max(80.0);
                                            ui.vertical(tw, |ui| {
                                                let label =
                                                    format!("{:>2}. {}{}", t.number, who, shorten(&t.title, 64));
                                                ui.checkbox(&mut picked[i], &label);
                                            });
                                            ui.caption(&len);
                                        });
                                    });
                                }
                            },
                        );
                    }
                }
                if info.is_playlist {
                    ui.horizontal(|ui| {
                        if ui.add(Button::new("Select all").small()).clicked() {
                            info.entries.iter_mut().for_each(|e| e.selected = true);
                        }
                        if ui.add(Button::new("Select none").small()).clicked() {
                            info.entries.iter_mut().for_each(|e| e.selected = false);
                        }
                        ui.caption(&format!("{count} of {} selected", info.entries.len()));
                        if info.loading_more {
                            ui.spinner();
                            ui.caption("Loading more…");
                        }
                    });
                    // Pick by position and length, for long playlists.
                    let n = info.entries.len().max(1) as f32;
                    let mut apply = false;
                    ui.horizontal(|ui| {
                        ui.caption("Items");
                        ui.add(DragValue::new(&mut self.range_from).range(1.0..=n).speed(0.25).decimals(0));
                        ui.caption("to");
                        ui.add(DragValue::new(&mut self.range_to).range(1.0..=n).speed(0.25).decimals(0));
                        ui.space(6.0);
                        ComboBox::new(&mut self.length_filter, LENGTHS).width(130.0).show(ui);
                        apply = ui.add(Button::new("Select these").small()).clicked();
                    });
                    if apply {
                        let (f, t) = (self.range_from.round() as i32, self.range_to.round() as i32);
                        let (a, b) = (f.min(t), f.max(t));
                        for (i, e) in info.entries.iter_mut().enumerate() {
                            let pos = i as i32 + 1;
                            e.selected = pos >= a && pos <= b && length_ok(self.length_filter, e.duration);
                        }
                    }
                    for err in &info.errors {
                        ui.caption(&shorten(err, 110));
                    }
                    let n = info.entries.len();
                    let row = 32.0;
                    let height = ((row + ui.spacing) * n as f32 - ui.spacing).min(list_room);
                    ScrollArea::new().id("entries").height(height).fade(8.0, 8.0).show_rows(ui, row, n, |ui, range| {
                        let w = ui.available_width();
                        for i in range {
                            let r = ui.allocate(vec2(w, row));
                            let e = &mut info.entries[i];
                            let label = match e.duration {
                                Some(d) => format!("{:>3}. {}  ({})", i + 1, shorten(&e.title, 70), clock(d)),
                                None => format!("{:>3}. {}", i + 1, shorten(&e.title, 70)),
                            };
                            ui.row_in_rect(("entry", i), r, |ui| {
                                ui.checkbox(&mut e.selected, &label);
                            });
                        }
                    });
                }
            });
        }
        if enqueue {
            self.enqueue_selection(ui.ctx);
        }

        if pick {
            let tx = self.tx.clone();
            let wake = self.wake_fn();
            let start = self.settings.output_dir.clone();
            std::thread::spawn(move || {
                if let Some(p) = rfd::FileDialog::new().set_directory(&start).pick_folder() {
                    let _ = tx.send(Msg::FolderPicked(p));
                    wake();
                }
            });
        }
        if open {
            let dir = PathBuf::from(&self.settings.output_dir);
            let _ = std::fs::create_dir_all(&dir);
            ytdlp::reveal(&dir);
        }
    }

    fn queue_page(&mut self, ui: &mut Ui) {
        ui.heading("Queue");
        let active = self.jobs.iter().filter(|j| !j.status.finished()).count();
        let done = self.jobs.iter().filter(|j| matches!(j.status, Status::Done(_))).count();
        let failed = self.jobs.iter().filter(|j| matches!(j.status, Status::Failed(_))).count();
        ui.secondary(&format!("{active} active  ·  {done} done  ·  {failed} failed"));

        let mut clear = false;
        let mut cancel_all = false;
        let mut retry_failed = false;
        ui.horizontal(|ui| {
            clear = ui.add(Button::new("Clear finished").icon(Icon::Trash)).clicked();
            retry_failed = ui.add_enabled(failed > 0, |ui| ui.button("Retry failed")).clicked();
            cancel_all =
                ui.add_enabled(active > 0, |ui| ui.add(Button::new("Cancel all").tinted(Color::RED))).clicked();
        });
        if clear {
            self.jobs.retain(|j| !j.status.finished());
        }
        if cancel_all {
            for j in &mut self.jobs {
                match &j.handle {
                    Some(h) => h.cancel(),
                    None if matches!(j.status, Status::Queued) => j.status = Status::Cancelled,
                    None => {}
                }
            }
        }
        if retry_failed {
            for j in &mut self.jobs {
                if matches!(j.status, Status::Failed(_)) {
                    j.status = Status::Queued;
                }
            }
        }

        if failed > 0 {
            let mut copy = false;
            ui.card(|ui| {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 130.0).max(120.0);
                    ui.vertical(w, |ui| {
                        ui.strong(&format!("{failed} download{} failed", if failed == 1 { "" } else { "s" }));
                    });
                    copy = ui.add(Button::new("Copy list").icon(Icon::Copy).small()).clicked();
                });
                for j in &self.jobs {
                    if let Status::Failed(e) = &j.status {
                        ui.caption(&format!("{}  —  {}", shorten(&j.title, 50), shorten(e, 80)));
                    }
                }
            });
            if copy {
                let text: Vec<String> = self
                    .jobs
                    .iter()
                    .filter_map(|j| match &j.status {
                        Status::Failed(e) => Some(format!("{}\n{}\n{}\n", j.title, j.request.url, e)),
                        _ => None,
                    })
                    .collect();
                ui.ctx.copy_text(text.join("\n"));
                ui.ctx.toast(Some(Icon::Copy), "Copied the failed downloads");
            }
        }

        if self.jobs.is_empty() {
            ui.card(|ui| {
                ui.strong("Nothing here yet");
                ui.secondary("Downloads you start on the Download page show up here.");
            });
            return;
        }

        let mut actions = Vec::new();
        for job in &self.jobs {
            ui.scope_id(Id::new(("job", job.id)), |ui| {
                ui.card(|ui| {
                    let (line, fraction, tint) = match &job.status {
                        Status::Queued => ("Waiting".to_string(), Some(0.0), Color::gray(0.6)),
                        Status::Running { fraction, speed, eta, part, stage } => {
                            let mut parts = Vec::new();
                            match stage {
                                Some(s) => parts.push(s.clone()),
                                None => {
                                    let pct =
                                        fraction.map(|f| format!("{:.0}%", f * 100.0)).unwrap_or("Downloading".into());
                                    parts.push(if *part > 1 { format!("{pct} (part {part})") } else { pct });
                                    if let Some(s) = speed {
                                        parts.push(format!("{}/s", bytes(*s)));
                                    }
                                    if let Some(e) = eta {
                                        parts.push(format!("{} left", clock(*e)));
                                    }
                                }
                            }
                            let f = if stage.is_some() { None } else { *fraction };
                            (parts.join("  ·  "), f, Color::hex(0xff2d55))
                        }
                        Status::Done(p) => (
                            p.as_ref()
                                .and_then(|p| p.file_name())
                                .map(|n| format!("Saved as {}", n.to_string_lossy()))
                                .unwrap_or("Already downloaded, skipped".into()),
                            Some(1.0),
                            Color::GREEN,
                        ),
                        Status::Failed(e) => (shorten(e, 140), Some(1.0), Color::RED),
                        Status::Cancelled => ("Cancelled".into(), Some(0.0), Color::gray(0.6)),
                    };
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 120.0).max(100.0);
                        ui.vertical(w, |ui| {
                            ui.strong(&shorten(&job.title, 80));
                            ui.caption(&line);
                        });
                        match &job.status {
                            Status::Queued | Status::Running { .. } => {
                                if ui.icon_button(Icon::Close).on_hover_text(ui, "Cancel").clicked() {
                                    actions.push((job.id, Action::Cancel));
                                }
                            }
                            Status::Done(_) => {
                                if ui.icon_button(Icon::Folder).on_hover_text(ui, "Show in folder").clicked() {
                                    actions.push((job.id, Action::Reveal));
                                }
                                if ui.icon_button(Icon::Trash).on_hover_text(ui, "Remove from list").clicked() {
                                    actions.push((job.id, Action::Remove));
                                }
                            }
                            Status::Failed(_) | Status::Cancelled => {
                                if ui.add(Button::new("Retry").small()).clicked() {
                                    actions.push((job.id, Action::Retry));
                                }
                                if ui.icon_button(Icon::Trash).on_hover_text(ui, "Remove from list").clicked() {
                                    actions.push((job.id, Action::Remove));
                                }
                            }
                        }
                    });
                    match fraction {
                        Some(f) => {
                            ui.add(ProgressBar::new(f).height(6.0).tint(tint));
                        }
                        None => {
                            // Size not known yet, or post-processing.
                            busy_bar(ui, tint);
                        }
                    }
                });
            });
        }

        for (id, action) in actions {
            let Some(i) = self.jobs.iter().position(|j| j.id == id) else {
                continue;
            };
            match action {
                Action::Cancel => match &self.jobs[i].handle {
                    Some(h) => h.cancel(),
                    None => self.jobs[i].status = Status::Cancelled,
                },
                Action::Retry => self.jobs[i].status = Status::Queued,
                Action::Remove => {
                    self.jobs.remove(i);
                }
                Action::Reveal => {
                    let path = match &self.jobs[i].status {
                        Status::Done(Some(p)) => p.clone(),
                        _ => PathBuf::from(&self.settings.output_dir),
                    };
                    ytdlp::reveal(&path);
                }
            }
        }
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        ui.heading("Settings");
        let mut check = false;
        let mut update = false;
        let tools = self.tools.clone();
        section(ui, "Tools", |ui| {
            let s = &mut self.settings;
            let yt = match &tools {
                None => "Checking…".to_string(),
                Some(t) => match (&t.ytdlp, t.ytdlp_bundled) {
                    (Some(v), true) => format!("Built in, version {v}"),
                    (Some(v), false) => format!("Found, version {v}"),
                    (None, _) => "Not found".into(),
                },
            };
            let ff = match &tools {
                None => "Checking…".to_string(),
                Some(t) => match (&t.ffmpeg, t.ffmpeg_bundled) {
                    (Some(v), true) => format!("Built in, {}", shorten(v, 24)),
                    (Some(v), false) => format!("Found, {}", shorten(v, 24)),
                    (None, _) => "Not found".into(),
                },
            };
            SettingsRow::new("yt-dlp").icon(Icon::Download, Color::RED).show(ui, |ui| {
                ui.caption(&yt);
            });
            ui.add(TextEdit::new(&mut s.ytdlp_path).hint(if bundled::YTDLP_AVAILABLE {
                "Path to another yt-dlp (leave empty to use the built-in one)"
            } else {
                "Path to yt-dlp (leave empty to use PATH)"
            }));
            SettingsRow::new("ffmpeg").icon(Icon::Music, Color::GREEN).show(ui, |ui| {
                ui.caption(&ff);
            });
            ui.add(TextEdit::new(&mut s.ffmpeg_path).hint(if bundled::AVAILABLE {
                "Path to another ffmpeg or its folder (leave empty to use the built-in one)"
            } else {
                "Path to ffmpeg or its folder (leave empty to use PATH)"
            }));
            ui.horizontal(|ui| {
                check = ui.add(Button::new("Check again").icon(Icon::Search)).clicked();
                match tools.as_ref().map(ytdlp::update_state) {
                    _ if self.updating => {
                        ui.spinner();
                        ui.caption("Updating yt-dlp…");
                    }
                    Some(ytdlp::UpdateState::Available(latest)) => {
                        update = ui
                            .add(Button::new(&format!("Update yt-dlp to {latest}")).icon(Icon::Download).prominent())
                            .clicked();
                    }
                    Some(ytdlp::UpdateState::Unknown) => {
                        update = ui.add(Button::new("Update yt-dlp").icon(Icon::Download)).clicked();
                    }
                    Some(ytdlp::UpdateState::UpToDate) => {
                        ui.caption("yt-dlp is up to date");
                    }
                    Some(ytdlp::UpdateState::Missing) | None => {}
                }
            });
            let js = match &tools {
                None => "Checking…".to_string(),
                Some(t) => match (&t.js, &t.js_arg) {
                    (Some(v), Some(a)) if a.starts_with("quickjs:") => format!("Using {v}, built in"),
                    (Some(v), _) => format!("Using {v}"),
                    (None, _) => "None found".into(),
                },
            };
            SettingsRow::new("JavaScript runtime").icon(Icon::Flash, Color::YELLOW).show(ui, |ui| {
                ui.caption(&js);
            });
            SettingsRow::new("YouTube challenge solver").icon(Icon::Link, Color::PURPLE).show(ui, |ui| {
                ui.add(Toggle::new(&mut s.remote_solver));
            });
            ui.caption(if bundled::YTDLP_AVAILABLE {
                "YouTube hides most formats, and asks more often to check for bots, unless yt-dlp can solve a JavaScript challenge. The built-in yt-dlp has the solver script and comes with QuickJS to run it; deno or node are used instead when installed, as they are faster. Turn this on only if yt-dlp reports that the solver script is missing: it lets yt-dlp download it from GitHub (--remote-components ejs:github)."
            } else {
                "YouTube now hides most formats unless yt-dlp can solve a JavaScript challenge. That needs a runtime (deno or node) and yt-dlp's solver script. Turn this on to let yt-dlp download the script from GitHub (--remote-components ejs:github), or install it locally with: pip install -U yt-dlp-ejs"
            });
            ui.horizontal(|ui| {
                ui.hyperlink("Get yt-dlp", "https://github.com/yt-dlp/yt-dlp#installation");
                ui.hyperlink("Get ffmpeg", "https://ffmpeg.org/download.html");
                ui.hyperlink("About the solver", "https://github.com/yt-dlp/yt-dlp/wiki/EJS");
            });
        });
        if check {
            self.check_tools();
        }
        if update {
            self.updating = true;
            ytdlp::update_ytdlp(self.settings.clone(), self.tx.clone(), self.wake_fn());
        }

        section(ui, "Downloads", |ui| {
            let s = &mut self.settings;
            SettingsRow::new("Downloads at once").icon(Icon::Layers, Color::BLUE).show(ui, |ui| {
                ui.add(Stepper::new(&mut s.concurrent, 1..=8));
            });
            ui.caption("File names");
            ui.grid(3, 8.0, |ui, column| {
                for (name, template, _) in NAME_PRESETS.iter().skip(column).step_by(3) {
                    let on = s.filename_template == *template;
                    if ui.add(Button::new(name).small().selected(on).width(ui.available_width())).clicked() {
                        s.filename_template = template.to_string();
                    }
                }
            });
            let example = NAME_PRESETS
                .iter()
                .find(|p| p.1 == s.filename_template)
                .map(|p| p.2.to_string())
                .unwrap_or_else(|| "Custom template".to_string());
            ui.caption(&format!("Example: {example}"));
            ui.collapsing("Custom template", |ui| {
                ui.add(TextEdit::new(&mut s.filename_template).hint("%(title)s [%(id)s].%(ext)s"));
                ui.hyperlink("Template fields", "https://github.com/yt-dlp/yt-dlp#output-template");
            });
            ui.caption("Subtitle languages (e.g. en.*,he)");
            ui.add(TextEdit::new(&mut s.sub_langs).hint("en.*"));
        });

        section(ui, "Appearance", |ui| {
            SettingsRow::new("Dark mode").icon(Icon::Moon, Color::INDIGO).show(ui, |ui| {
                ui.add(Toggle::new(&mut self.settings.dark));
            });
        });
    }
}

impl App for YtApp {
    fn setup(&mut self, ctx: &mut Context) {
        self.waker = ctx.waker();
        let size = 96;
        self.logo = Some(ctx.add_image(size, size, logo::render(size)));
        ctx.theme.accent = Color::hex(0xff2d55);
        self.check_tools();
        // Gets the background yt-dlp ready before the first link is pasted.
        fastfetch::warm_up();
    }

    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        self.handle_messages(ctx);
        self.schedule();
        if self.settings != self.saved {
            self.settings.save();
            self.saved = self.settings.clone();
        }
        ctx.theme.dark = self.settings.dark;

        self.background(ctx);
        if chrome::HEIGHT > 0.0 {
            self.title_bar(ctx);
        }

        let screen = ctx.screen;
        // Without the custom title bar the page still needs a top margin.
        let top = chrome::HEIGHT.max(14.0);
        let side = rect(14.0, top, 220.0, screen.height() - top - 14.0);
        let main = Rect { min: vec2(side.max.x + 14.0, top - 8.0), max: screen.max };

        region(ctx, "page", main.shrink2(vec2(16.0, 0.0)), |ui| {
            if self.page == 0 {
                // No page scroll here: the playlist scrolls inside its card.
                ui.space(24.0);
                ui.with_max_width(760.0, |ui| self.download_page(ui));
                return;
            }
            let id = ["p-download", "p-queue", "p-settings"][self.page.min(2)];
            ScrollArea::new().id(id).insets(24.0, 24.0).content_width(760.0).show(ui, |ui| match self.page {
                1 => self.queue_page(ui),
                _ => self.settings_page(ui),
            });
        });

        let active = self.jobs.iter().filter(|j| !j.status.finished()).count();
        let queue = if active > 0 { format!("Queue ({active})") } else { "Queue".to_string() };
        let tools = self.tools.clone();
        let dark = self.settings.dark;
        let page = &mut self.page;
        Panel::new("side", side).padding(14.0).show(ctx, |ui| {
            nav_list(ui, page, &[(Icon::Download, "Download"), (Icon::Layers, &queue), (Icon::Gear, "Settings")]);
            let left = ui.available_height() - 92.0;
            if left > 0.0 {
                ui.space(left);
            }
            tool_status(ui, tools.as_ref(), dark);
        });
    }

    fn window_created(&mut self, window: &rust_glass::winit::window::Window) {
        chrome::install(window);
    }

    fn close_requested(&mut self, _ctx: &mut Context) -> bool {
        self.cancel_all_running();
        true
    }
}

fn main() -> Result<(), String> {
    let icon = WindowIcon { width: 256, height: 256, rgba: logo::render(256) };
    let options = Options {
        icon: Some(icon),
        title: "Glass Tube — YouTube Downloader".into(),
        size: (1100.0, 760.0),
        min_size: (820.0, 560.0),
        ..Default::default()
    };
    run(options, YtApp::new())
}
