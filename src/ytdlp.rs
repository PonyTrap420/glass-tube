//! Everything that talks to yt-dlp and ffmpeg. The UI never blocks: each call
//! runs on its own thread and reports back through a channel.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::fastfetch::MoreEntries;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::settings::Settings;

/// Messages from worker threads to the UI.
pub enum Msg {
    Fetched(Result<MediaInfo, String>),
    /// More entries of a long list. `fetch` is the id `fetch` returned; `done`
    /// marks the last page.
    FetchedMore {
        fetch: u64,
        entries: Vec<Entry>,
        done: bool,
    },
    Job(u64, JobUpdate),
    Tools(ToolStatus),
    Updated(Result<String, String>),
    FolderPicked(PathBuf),
}

pub enum JobUpdate {
    Progress { fraction: Option<f32>, speed: Option<f64>, eta: Option<f64>, part: u32 },
    Stage(String),
    Done(Option<PathBuf>),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Default)]
pub struct ToolStatus {
    pub ytdlp: Option<String>,
    pub ffmpeg: Option<String>,
    /// What to pass to --ffmpeg-location, when ffmpeg is not taken from PATH.
    pub ffmpeg_location: Option<String>,
    /// The newest yt-dlp release, when it could be looked up.
    pub latest_ytdlp: Option<String>,
    /// Whether ffmpeg is the copy built into the app.
    pub ffmpeg_bundled: bool,
    /// Whether yt-dlp is the copy built into the app.
    pub ytdlp_bundled: bool,
    /// The JavaScript runtime yt-dlp can use for YouTube, such as deno or node.
    pub js: Option<String>,
    /// What to pass to --js-runtimes for it. None for deno, which yt-dlp
    /// looks for by itself.
    pub js_arg: Option<String>,
}

pub enum UpdateState {
    Missing,
    Unknown,
    UpToDate,
    Available(String),
}

/// Compares release names such as 2026.12.12 or 2026.12.12.232145.
fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
}

pub fn update_state(t: &ToolStatus) -> UpdateState {
    match (&t.ytdlp, &t.latest_ytdlp) {
        (None, _) => UpdateState::Missing,
        (Some(_), None) => UpdateState::Unknown,
        (Some(now), Some(latest)) if version_key(latest) > version_key(now) => UpdateState::Available(latest.clone()),
        _ => UpdateState::UpToDate,
    }
}

/// Asks GitHub for the newest yt-dlp release.
fn latest_ytdlp() -> Option<String> {
    let mut r = ureq::get("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
        .header("User-Agent", "glass-tube")
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = r.body_mut().read_to_string().ok()?;
    let v: Value = serde_json::from_str(&body).ok()?;
    v.get("tag_name")?.as_str().map(str::to_string)
}

impl ToolStatus {
    pub fn has_ffmpeg(&self) -> bool {
        self.ffmpeg.is_some()
    }
}

/// Options every yt-dlp call that talks to YouTube needs.
fn site_args(s: &Settings, t: &ToolStatus) -> Vec<String> {
    let mut a = Vec::new();
    // yt-dlp looks for deno by itself; any other runtime has to be named.
    if let Some(js) = &t.js_arg {
        a.extend(["--js-runtimes".into(), js.clone()]);
    }
    if s.remote_solver {
        a.extend(["--remote-components".into(), "ejs:github".into()]);
    }
    a
}

#[derive(Clone)]
pub struct Entry {
    pub title: String,
    pub url: String,
    pub duration: Option<f64>,
    pub selected: bool,
    /// The playlist this item came from, if any.
    pub playlist: Option<PlaylistRef>,
}

/// Where an item sits in a playlist, so it can be downloaded through it.
#[derive(Clone)]
pub struct PlaylistRef {
    pub url: String,
    pub title: String,
    /// From 1.
    pub index: usize,
}

#[derive(Clone)]
pub struct MediaInfo {
    /// The link the details were fetched from.
    pub url: String,
    /// Links of a batch that could not be fetched.
    pub errors: Vec<String>,
    /// A single video holding a whole album: its track list.
    pub album: Option<crate::chapters::AlbumInfo>,
    pub title: String,
    pub uploader: Option<String>,
    pub is_playlist: bool,
    pub entries: Vec<Entry>,
    /// More entries are still arriving (`Msg::FetchedMore`).
    pub loading_more: bool,
}

/// What the user picked on the download page.
#[derive(Clone)]
pub struct Request {
    pub url: String,
    pub audio: bool,
    pub video_format: usize,
    pub audio_format: usize,
    pub quality: usize,
    pub subfolder: Option<String>,
    /// Position in the playlist (from 1). The item is then downloaded through
    /// the playlist, so yt-dlp knows its album and track number.
    pub playlist_item: Option<usize>,
    /// Download once and cut into these songs.
    pub split_album: Option<crate::chapters::AlbumInfo>,
}

pub const VIDEO_FORMATS: &[&str] = &["mp4", "mkv", "webm"];
pub const AUDIO_FORMATS: &[&str] = &["mp3", "m4a", "opus", "flac", "wav", "Original"];
pub const BITRATES: &[&str] = &["Best quality", "320 kbps", "256 kbps", "192 kbps", "128 kbps"];
const BITRATE_ARGS: &[&str] = &["0", "320K", "256K", "192K", "128K"];
pub const LANGUAGES: &[(&str, &str)] = &[
    ("Any language", ""),
    ("English", "en"),
    ("Spanish", "es"),
    ("French", "fr"),
    ("German", "de"),
    ("Italian", "it"),
    ("Portuguese", "pt"),
    ("Russian", "ru"),
    ("Japanese", "ja"),
    ("Korean", "ko"),
    ("Hindi", "hi"),
    ("Arabic", "ar"),
    ("Hebrew", "he"),
];

/// Where the record of finished downloads is kept, for skipping them later.
pub fn archive_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("ytdl-glass").join("downloaded.txt"))
}

pub const QUALITIES: &[&str] = &["Best", "2160p", "1440p", "1080p", "720p", "480p", "360p"];
const HEIGHTS: &[Option<u32>] = &[None, Some(2160), Some(1440), Some(1080), Some(720), Some(480), Some(360)];

/// Lets the UI stop a running download.
#[derive(Default)]
pub struct JobHandle {
    cancel: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl JobHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            kill_tree(child);
        }
    }
}

fn kill_tree(child: &mut Child) {
    // yt-dlp starts ffmpeg as a child of its own; take the whole tree down.
    #[cfg(windows)]
    {
        let _ = command("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).output();
    }
    let _ = child.kill();
}

/// A command that opens no console window on Windows and talks UTF-8.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn ytdlp(s: &Settings) -> Command {
    command(locate_ytdlp(s).0)
}

/// The yt-dlp to use: the one set in Settings, else the bundled one, else
/// whatever is on PATH. Also says whether it is the bundled one.
fn locate_ytdlp(s: &Settings) -> (PathBuf, bool) {
    let p = s.ytdlp_path.trim();
    if !p.is_empty() {
        return (p.into(), false);
    }
    if crate::bundled::YTDLP_AVAILABLE {
        match crate::bundled::ytdlp_dir() {
            Ok(dir) => return (dir.join(exe("yt-dlp")), true),
            Err(e) => log_error(e.as_str()),
        }
    }
    ("yt-dlp".into(), false)
}

/// A program's file name on this system.
fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// The JavaScript runtime for YouTube's challenges: deno, node or bun when
/// one is installed, else the QuickJS that comes with the bundled yt-dlp.
/// Returns its name and the value for --js-runtimes.
fn locate_js(bundled_ytdlp: Option<&Path>) -> Option<(String, Option<String>)> {
    if let Some(p) = ["deno", "node", "bun"]
        .into_iter()
        .find(|p| command(p).arg("--version").output().is_ok_and(|o| o.status.success()))
    {
        return Some((p.to_string(), (p != "deno").then(|| p.to_string())));
    }
    let qjs = bundled_ytdlp?.parent()?.join(exe("qjs"));
    qjs.is_file().then(|| ("QuickJS".to_string(), Some(format!("quickjs:{}", qjs.to_string_lossy()))))
}

/// The ffmpeg to use: the one set in Settings, else the bundled one, else
/// whatever is on PATH. Returns the program and the --ffmpeg-location value.
fn locate_ffmpeg(s: &Settings) -> (PathBuf, Option<String>, bool) {
    let p = s.ffmpeg_path.trim();
    if !p.is_empty() {
        let path = Path::new(p);
        // The setting may name the folder that holds ffmpeg or the program itself.
        let program = if path.is_dir() { path.join("ffmpeg") } else { path.to_path_buf() };
        return (program, Some(p.to_string()), false);
    }
    if crate::bundled::AVAILABLE {
        match crate::bundled::ffmpeg_dir() {
            Ok(dir) => {
                return (dir.join("ffmpeg"), Some(dir.to_string_lossy().into_owned()), true);
            }
            Err(e) => log_error(e.as_str()),
        }
    }
    ("ffmpeg".into(), None, false)
}

fn log_error(e: &str) {
    eprintln!("{e}");
}

fn first_line(out: &[u8]) -> String {
    String::from_utf8_lossy(out).lines().next().unwrap_or("").trim().to_string()
}

pub fn check_tools(s: Settings, tx: Sender<Msg>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let (ytdlp_program, ytdlp_bundled) = locate_ytdlp(&s);
        let ytdlp = command(&ytdlp_program)
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| first_line(&o.stdout));
        let (program, ffmpeg_location, ffmpeg_bundled) = locate_ffmpeg(&s);
        let ffmpeg = command(program).arg("-version").output().ok().filter(|o| o.status.success()).map(|o| {
            let l = first_line(&o.stdout);
            l.split_whitespace().nth(2).unwrap_or(&l).to_string()
        });
        let (js, js_arg) = locate_js(ytdlp_bundled.then_some(ytdlp_program.as_path())).unzip();
        let latest_ytdlp = if ytdlp.is_some() { latest_ytdlp() } else { None };
        let _ = tx.send(Msg::Tools(ToolStatus {
            ytdlp,
            ffmpeg,
            ffmpeg_location,
            latest_ytdlp,
            ffmpeg_bundled,
            ytdlp_bundled,
            js,
            js_arg: js_arg.flatten(),
        }));
        wake();
    });
}

pub fn update_ytdlp(s: Settings, tx: Sender<Msg>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = match ytdlp(&s).arg("-U").output() {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
                let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                if o.status.success() { Ok(last) } else { Err(last) }
            }
            Err(e) => Err(format!("Could not start yt-dlp: {e}")),
        };
        let _ = tx.send(Msg::Updated(r));
        wake();
    });
}

/// Fetches several links one after the other and lists all their items together.
pub fn fetch_many(s: Settings, t: ToolStatus, urls: Vec<String>, tx: Sender<Msg>, wake: impl Fn() + Send + 'static) {
    next_fetch_id();
    std::thread::spawn(move || {
        let mut entries = Vec::new();
        let mut errors = Vec::new();
        for url in &urls {
            match fetch_inner(&s, &t, url) {
                Ok((info, more)) => {
                    let mut index = info.entries.len();
                    entries.extend(info.entries);
                    if let Some(mut more) = more {
                        while let Some(page) = more.next_page() {
                            let page = entries_from(&page, &info.url, &info.title, index);
                            index += page.len();
                            entries.extend(page);
                        }
                    }
                }
                Err(e) => errors.push(format!("{url}: {e}")),
            }
        }
        let r = if entries.is_empty() && !errors.is_empty() {
            Err(errors.join("\n"))
        } else {
            Ok(MediaInfo {
                url: String::new(),
                errors,
                album: None,
                title: format!("{} links", urls.len()),
                uploader: None,
                is_playlist: true,
                entries,
                loading_more: false,
            })
        };
        let _ = tx.send(Msg::Fetched(r));
        wake();
    });
}

/// The id of the latest fetch: a list still loading stops once it changes.
static FETCH_ID: AtomicU64 = AtomicU64::new(0);

fn next_fetch_id() -> u64 {
    FETCH_ID.fetch_add(1, Ordering::SeqCst) + 1
}

/// Fetches a link's details on a thread. Returns the fetch's id, which its
/// `Msg::FetchedMore` messages carry.
pub fn fetch(s: Settings, t: ToolStatus, url: String, tx: Sender<Msg>, wake: impl Fn() + Send + 'static) -> u64 {
    let id = next_fetch_id();
    std::thread::spawn(move || {
        let (r, more) = match fetch_inner(&s, &t, &url) {
            Ok((mut info, more)) => {
                info.loading_more = more.is_some();
                let (url, title, start) = (info.url.clone(), info.title.clone(), info.entries.len());
                (Ok(info), more.map(|m| (m, url, title, start)))
            }
            Err(e) => (Err(e), None),
        };
        let _ = tx.send(Msg::Fetched(r));
        wake();
        // The rest of a long list, page by page, while it is still wanted.
        if let Some((mut more, url, title, mut index)) = more {
            loop {
                if FETCH_ID.load(Ordering::SeqCst) != id {
                    more.abandon();
                    break;
                }
                let page = more.next_page();
                let done = page.is_none();
                let entries = page.map(|p| entries_from(&p, &url, &title, index)).unwrap_or_default();
                index += entries.len();
                let _ = tx.send(Msg::FetchedMore { fetch: id, entries, done });
                wake();
                if done {
                    break;
                }
            }
        }
    });
    id
}

/// Playlist entries from yt-dlp's JSON, numbered from `start + 1`.
fn entries_from(list: &[Value], playlist_url: &str, playlist_title: &str, start: usize) -> Vec<Entry> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    list.iter()
        .filter_map(|e| {
            let item = text(e, "url")
                .or_else(|| text(e, "webpage_url"))
                .or_else(|| text(e, "id").map(|id| format!("https://www.youtube.com/watch?v={id}")))?;
            Some(Entry {
                title: text(e, "title").unwrap_or_else(|| item.clone()),
                url: item,
                duration: e.get("duration").and_then(Value::as_f64),
                selected: true,
                playlist: None,
            })
        })
        .enumerate()
        .map(|(i, mut e)| {
            e.playlist = Some(PlaylistRef {
                url: playlist_url.to_string(),
                title: playlist_title.to_string(),
                index: start + i + 1,
            });
            e
        })
        .collect()
}

/// A link's details as `yt-dlp -J --flat-playlist` JSON, from the fastest
/// source that answers (see `fastfetch`).
fn details_json(s: &Settings, t: &ToolStatus, url: &str) -> Result<(Value, Option<MoreEntries>), String> {
    use crate::fastfetch::{self, WorkerAnswer};
    if let Some(v) = fastfetch::youtube_video_id(url).and_then(|id| fastfetch::youtube_video(&id)) {
        return Ok((v, None));
    }
    // The background yt-dlp only knows the default yt-dlp, not one set in Settings.
    if s.ytdlp_path.trim().is_empty() {
        match fastfetch::ask_worker(url) {
            Some(WorkerAnswer::Info(v, more)) => return Ok((v, more)),
            Some(WorkerAnswer::Error(e)) => return Err(error_text(&e)),
            None => {}
        }
    }
    let out = ytdlp(s)
        .args(site_args(s, t))
        .args(fastfetch::SKIP_FORMATS_ARGS)
        .args(["-J", "--flat-playlist", "--no-warnings", "--", url])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not start yt-dlp ({e}). Install it or set its path in Settings."))?;
    if !out.status.success() {
        return Err(error_text(&String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map(|v| (v, None)).map_err(|e| format!("Unexpected output from yt-dlp: {e}"))
}

/// A YouTube channel's home page, which lists tabs (Videos, Shorts, Live)
/// rather than videos.
fn channel_home(url: &str) -> bool {
    let Some(rest) = url.split("youtube.com/").nth(1) else { return false };
    let path: Vec<&str> = rest.split(['?', '#']).next().unwrap_or("").split('/').filter(|p| !p.is_empty()).collect();
    match path.as_slice() {
        [handle] => handle.starts_with('@'),
        ["channel" | "c" | "user", _] => true,
        _ => false,
    }
}

fn fetch_inner(s: &Settings, t: &ToolStatus, url: &str) -> Result<(MediaInfo, Option<MoreEntries>), String> {
    // A channel link means its videos.
    let videos;
    let url = if channel_home(url) {
        videos = format!("{}/videos", url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/'));
        videos.as_str()
    } else {
        url
    };
    let (v, more) = details_json(s, t, url)?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let uploader = text(&v, "uploader").or_else(|| text(&v, "channel"));
    let title = text(&v, "title").unwrap_or_else(|| url.to_string());

    if v.get("_type").and_then(Value::as_str) == Some("playlist") {
        let list = v.get("entries").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let entries = entries_from(list, url, &title, 0);
        let info = MediaInfo {
            url: url.to_string(),
            errors: vec![],
            album: None,
            title,
            uploader,
            is_playlist: true,
            entries,
            loading_more: false,
        };
        Ok((info, more))
    } else {
        let entry = Entry {
            title: title.clone(),
            url: text(&v, "webpage_url").unwrap_or_else(|| url.to_string()),
            duration: v.get("duration").and_then(Value::as_f64),
            selected: true,
            playlist: None,
        };
        let info = MediaInfo {
            url: url.to_string(),
            errors: vec![],
            album: crate::chapters::album_from_info(&v),
            title,
            uploader,
            is_playlist: false,
            entries: vec![entry],
            loading_more: false,
        };
        Ok((info, None))
    }
}

fn error_text(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("yt-dlp failed")
        .trim_start_matches("ERROR: ")
        .trim();
    explain(line)
}

/// Puts YouTube's sign-in errors in plain words. yt-dlp ends them with advice
/// to pass browser cookies, which reads as if downloading needs an account.
/// It doesn't: these are YouTube's bot check and its age gate.
fn explain(error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("not a bot") {
        return "YouTube wants to check that this isn't a bot. You don't need to sign in: wait a few minutes \
                and try again, and turn off any VPN or proxy."
            .into();
    }
    if lower.contains("confirm your age")
        || lower.contains("age-restricted")
        || lower.contains("inappropriate for some users")
    {
        return "This video is age-restricted. YouTube only plays it for signed-in accounts, so Glass Tube can't \
                download it."
            .into();
    }
    // Any other error: keep YouTube's reason, drop the advice about cookies.
    match error.find(". Use --cookies") {
        Some(i) => format!("{}.", &error[..i]),
        None => error.to_string(),
    }
}

/// Turns a playlist title into a folder name that works on every system.
pub fn safe_folder_name(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').trim();
    if cleaned.is_empty() { "Playlist".into() } else { cleaned.chars().take(120).collect() }
}

fn build_args(s: &Settings, r: &Request, t: &ToolStatus) -> Vec<String> {
    let has_ffmpeg = t.has_ffmpeg();
    let mut a: Vec<String> = site_args(s, t);
    a.extend::<[String; 10]>([
        "--newline".into(),
        "--no-color".into(),
        "--quiet".into(),
        "--progress".into(),
        "--progress-template".into(),
        "download:__P__%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s".into(),
        "--progress-template".into(),
        "postprocess:__PP__%(progress.postprocessor)s".into(),
        "--print".into(),
        "after_move:__DONE__%(filepath)s".into(),
    ]);
    match r.playlist_item {
        Some(i) => a.extend(["--yes-playlist".into(), "--playlist-items".into(), i.to_string()]),
        None => a.push("--no-playlist".into()),
    }
    let mut dir = PathBuf::from(&s.output_dir);
    if let Some(sub) = &r.subfolder {
        dir.push(sub);
    }
    let split = r.split_album.as_ref().filter(|_| has_ffmpeg);
    if let Some(album) = split {
        // One full-length file in the album folder; it is cut into songs afterwards.
        a.extend(crate::chapters::download_args(&dir.join(crate::chapters::album_folder_name(album))));
    } else {
        a.push("-P".into());
        a.push(dir.to_string_lossy().into_owned());
        a.push("-o".into());
        a.push(if s.filename_template.trim().is_empty() {
            "%(title)s [%(id)s].%(ext)s".into()
        } else {
            s.filename_template.clone()
        });
    }

    if let Some(loc) = t.ffmpeg_location.as_ref().filter(|_| has_ffmpeg) {
        a.push("--ffmpeg-location".into());
        a.push(loc.clone());
    }

    let height = HEIGHTS.get(r.quality).copied().flatten();
    let lang = LANGUAGES.get(s.audio_language).map(|l| l.1).unwrap_or("");
    // Audio in the chosen language first, else any audio.
    let ba = |extra: &str| {
        if lang.is_empty() { format!("ba{extra}") } else { format!("ba{extra}[language^={lang}]/ba{extra}") }
    };
    if s.skip_existing
        && let Some(f) = archive_file()
    {
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        a.extend(["--download-archive".into(), f.to_string_lossy().into_owned(), "--no-overwrites".into()]);
    }
    if r.audio {
        let fmt = AUDIO_FORMATS[r.audio_format.min(AUDIO_FORMATS.len() - 1)];
        if has_ffmpeg && fmt != "Original" {
            a.extend(["-f".into(), format!("{}/b", ba("")), "-x".into(), "--audio-format".into(), fmt.into()]);
            // Bitrate matters only for lossy formats.
            let q = if matches!(fmt, "flac" | "wav") {
                "0"
            } else {
                BITRATE_ARGS[s.audio_bitrate.min(BITRATE_ARGS.len() - 1)]
            };
            a.extend(["--audio-quality".into(), q.into()]);
        } else if has_ffmpeg {
            a.extend(["-f".into(), format!("{}/b", ba("")), "-x".into()]);
        } else {
            // Without ffmpeg nothing can be converted: take the audio stream as is.
            a.extend(["-f".into(), format!("{}/{}", ba("[ext=m4a]"), ba(""))]);
        }
    } else {
        let fmt = VIDEO_FORMATS[r.video_format.min(VIDEO_FORMATS.len() - 1)];
        let res = height.map(|h| format!("res:{h}"));
        if has_ffmpeg {
            let mut sort: Vec<String> = res.into_iter().collect();
            match fmt {
                // Codecs that play everywhere an mp4 is expected.
                "mp4" => sort.push("vcodec:h264".into()),
                "webm" => sort.push("ext:webm".into()),
                _ => {}
            }
            if fmt == "mp4" {
                sort.push("acodec:aac".into());
            }
            if !sort.is_empty() {
                a.extend(["-S".into(), sort.join(",")]);
            }
            let f = if lang.is_empty() { "bv*+ba/b".to_string() } else { format!("bv*+ba[language^={lang}]/bv*+ba/b") };
            a.extend(["-f".into(), f, "--merge-output-format".into(), fmt.into()]);
            if s.subtitles {
                a.extend(["--write-subs".into(), "--sub-langs".into(), s.sub_langs.clone(), "--embed-subs".into()]);
            }
        } else {
            // Without ffmpeg streams cannot be merged, so take a file that has both.
            let f = match height {
                Some(h) => format!("b[height<={h}][ext=mp4]/b[height<={h}]/b"),
                None => "b[ext=mp4]/b".into(),
            };
            a.extend(["-f".into(), f]);
        }
    }

    if has_ffmpeg && split.is_none() {
        if s.embed_thumbnail && !(r.audio && matches!(AUDIO_FORMATS[r.audio_format], "wav" | "Original")) {
            a.push("--embed-thumbnail".into());
        }
        if s.embed_thumbnail && r.audio {
            // Square cover art, cut from the middle of the thumbnail.
            a.extend([
                "--convert-thumbnails".into(),
                "jpg".into(),
                "--ppa".into(),
                r#"ThumbnailsConvertor+FFmpeg_o:-c:v mjpeg -vf crop="'if(gt(ih,iw),iw,ih)':'if(gt(iw,ih),ih,iw)'""#
                    .into(),
            ]);
        }
        if s.embed_metadata {
            a.push("--embed-metadata".into());
            a.extend(music_tag_args());
        }
    }
    // Cutting sponsor parts would shift the song times, so not when splitting.
    if has_ffmpeg && split.is_none() && s.sponsorblock {
        a.extend(["--sponsorblock-remove".into(), "sponsor,selfpromo,interaction".into()]);
    }
    a.push("--".into());
    a.push(r.url.clone());
    a
}

/// Tags for music players: artist, title, album, album artist, track number,
/// year and genre. Each later rule wins over an earlier one when it has a
/// value, so real music data from YouTube beats guesses from the title.
fn music_tag_args() -> Vec<String> {
    let rules = [
        // Guesses: the video title and channel, then "Artist - Title" in the title.
        "title:(?P<meta_title>.+)",
        "%(uploader,channel|)s:(?P<meta_artist>.+)",
        "title:(?P<meta_artist>.+?) - (?P<meta_title>.+)",
        // Real music data, from YouTube Music and auto-generated videos.
        "%(artist,artists.0,creator|)s:(?P<meta_artist>.+)",
        "%(track|)s:(?P<meta_title>.+)",
        // Album: the real one, else the playlist.
        "%(album,playlist_title|)s:(?P<meta_album>.+)",
        "%(album_artist,meta_artist|)s:(?P<meta_album_artist>.+)",
        "%(track_number,playlist_index|)s:(?P<meta_track>.+)",
        "%(upload_date>%Y|)s:(?P<meta_date>.+)",
        "%(release_year|)s:(?P<meta_date>.+)",
        "%(genre,genres.0|)s:(?P<meta_genre>.+)",
        "%(webpage_url)s:(?P<meta_comment>.+)",
    ];
    let mut a = Vec::new();
    for r in rules {
        a.extend(["--parse-metadata".into(), r.into()]);
    }
    // "Artist - Topic" channels, and the usual noise in video titles.
    a.extend(["--replace-in-metadata".into(), "meta_artist,meta_album_artist".into(), " - Topic$".into(), "".into()]);
    a.extend([
        "--replace-in-metadata".into(),
        "meta_title".into(),
        r"(?i)\s*[\(\[](official[^\)\]]*|lyrics?[^\)\]]*|audio|video|hd|hq|4k|visuali[sz]er|music video)[\)\]]".into(),
        "".into(),
    ]);
    a
}

fn parse_num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

pub fn download(
    id: u64,
    s: Settings,
    r: Request,
    tools: ToolStatus,
    handle: Arc<JobHandle>,
    tx: Sender<Msg>,
    wake: impl Fn() + Send + Sync + 'static,
) {
    std::thread::spawn(move || {
        let send = |u: JobUpdate| {
            let _ = tx.send(Msg::Job(id, u));
            wake();
        };
        let args = build_args(&s, &r, &tools);
        let mut child =
            match ytdlp(&s).args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
                Ok(c) => c,
                Err(e) => return send(JobUpdate::Failed(format!("Could not start yt-dlp: {e}"))),
            };
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        *handle.child.lock().unwrap() = Some(child);
        if handle.cancel.load(Ordering::SeqCst) {
            handle.cancel();
        }

        // Progress goes to stderr in quiet mode and the final path to stdout:
        // read both and handle the lines in one place.
        let (ltx, lrx) = channel::<(bool, String)>();
        for (is_err, pipe) in [(false, Box::new(stdout) as Box<dyn std::io::Read + Send>), (true, Box::new(stderr))] {
            let ltx = ltx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                    if ltx.send((is_err, line)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(ltx);

        let mut path = None;
        let mut source: Option<PathBuf> = None;
        let mut errors = Vec::new();
        let mut part = 1u32;
        let mut last_fraction = 0.0f32;
        let mut last_sent = std::time::Instant::now() - std::time::Duration::from_secs(1);
        for (is_err, line) in lrx {
            if let Some(p) = line.strip_prefix("__P__") {
                let f: Vec<&str> = p.split('|').collect();
                let done = f.first().and_then(|v| parse_num(v));
                let total = f.get(1).and_then(|v| parse_num(v)).or_else(|| f.get(2).and_then(|v| parse_num(v)));
                let fraction = match (done, total) {
                    (Some(d), Some(t)) if t > 0.0 => Some((d / t).clamp(0.0, 1.0) as f32),
                    _ => None,
                };
                // Video and audio arrive one after the other: a reset means the next part.
                if let Some(fr) = fraction {
                    if fr + 0.3 < last_fraction {
                        part += 1;
                    }
                    last_fraction = fr;
                }
                // Keep the UI calm: a few updates a second are plenty.
                if last_sent.elapsed().as_millis() >= 100 || fraction == Some(1.0) {
                    last_sent = std::time::Instant::now();
                    send(JobUpdate::Progress {
                        fraction,
                        speed: f.get(3).and_then(|v| parse_num(v)),
                        eta: f.get(4).and_then(|v| parse_num(v)),
                        part,
                    });
                }
            } else if let Some(pp) = line.strip_prefix("__PP__") {
                let stage = match pp.trim() {
                    "Merger" | "FFmpegMerger" => "Merging",
                    "ExtractAudio" | "FFmpegExtractAudio" => "Converting audio",
                    "EmbedThumbnail" => "Embedding thumbnail",
                    "FFmpegMetadata" | "Metadata" => "Writing metadata",
                    "SponsorBlock" | "ModifyChapters" => "Removing sponsors",
                    "FFmpegEmbedSubtitle" | "EmbedSubtitle" => "Embedding subtitles",
                    _ => "Processing",
                };
                send(JobUpdate::Stage(stage.into()));
            } else if let Some(p) = line.strip_prefix("__DONE__") {
                path = Some(PathBuf::from(p.trim()));
            } else if let Some(p) = line.strip_prefix("__SRC__") {
                source = Some(PathBuf::from(p.trim()));
            } else if is_err && !line.trim().is_empty() && !line.starts_with("WARNING") {
                errors.push(line);
            }
        }

        let status = handle.child.lock().unwrap().as_mut().map(|c| c.wait());
        *handle.child.lock().unwrap() = None;
        if handle.cancel.load(Ordering::SeqCst) {
            return send(JobUpdate::Cancelled);
        }
        match status {
            Some(Ok(st)) if st.success() => match (r.split_album.as_ref().filter(|_| tools.has_ffmpeg()), source) {
                (Some(album), Some(src)) => {
                    let n = album.tracks.len();
                    send(JobUpdate::Stage(format!("Splitting into {n} songs")));
                    let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
                    let ffmpeg = tools
                        .ffmpeg_location
                        .as_ref()
                        .map(|l| crate::chapters::ffmpeg_exe(Path::new(l)))
                        .unwrap_or_else(|| PathBuf::from("ffmpeg"));
                    let result = crate::chapters::split_file(
                        &ffmpeg,
                        &src,
                        &dir,
                        album,
                        |done, total| {
                            send(JobUpdate::Stage(format!("Splitting song {done} of {total}")));
                            send(JobUpdate::Progress {
                                fraction: Some(done as f32 / total.max(1) as f32),
                                speed: None,
                                eta: None,
                                part: 1,
                            });
                        },
                        || handle.cancel.load(Ordering::SeqCst),
                    );
                    match result {
                        Ok(_) => send(JobUpdate::Done(Some(dir))),
                        Err(_) if handle.cancel.load(Ordering::SeqCst) => send(JobUpdate::Cancelled),
                        Err(e) => send(JobUpdate::Failed(e)),
                    }
                }
                (Some(_), None) => send(JobUpdate::Failed("yt-dlp did not report the downloaded file".into())),
                _ => send(JobUpdate::Done(path)),
            },
            Some(Ok(_)) => {
                let mut e = error_text(&errors.join("\n"));
                if e.contains("Requested format is not available") {
                    e.push_str(if tools.has_ffmpeg() {
                        ". YouTube may be hiding formats: see Settings > YouTube challenge solver."
                    } else {
                        ". Install ffmpeg, or a JavaScript runtime for yt-dlp (see Settings)."
                    });
                }
                send(JobUpdate::Failed(e))
            }
            Some(Err(e)) => send(JobUpdate::Failed(e.to_string())),
            None => send(JobUpdate::Failed("yt-dlp stopped unexpectedly".into())),
        }
    });
}

/// Opens a folder in the file manager, selecting the file when one is given.
/// A file that is gone falls back to the nearest folder that exists.
pub fn reveal(path: &Path) {
    let mut target = path.to_path_buf();
    while !target.exists() {
        match target.parent() {
            Some(p) => target = p.to_path_buf(),
            None => return,
        }
    }
    #[cfg(windows)]
    {
        let target = target.clone();
        // The shell call reuses an open Explorer window and has no trouble
        // with spaces or unusual characters, unlike `explorer /select,`.
        std::thread::spawn(move || {
            if !win_reveal(&target) {
                let mut c = Command::new("explorer");
                use std::os::windows::process::CommandExt;
                if target.is_file() {
                    c.raw_arg(format!("/select,\"{}\"", target.display()));
                } else {
                    c.raw_arg(format!("\"{}\"", target.display()));
                }
                let _ = c.spawn();
            }
        });
    }
    #[cfg(target_os = "macos")]
    {
        let mut c = Command::new("open");
        if target.is_file() {
            c.arg("-R");
        }
        let _ = c.arg(&target).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if target.is_file() { target.parent().unwrap_or(&target).to_path_buf() } else { target };
        let _ = Command::new("xdg-open").arg(dir).spawn();
    }
}

#[cfg(windows)]
fn win_reveal(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, SHOpenFolderAndSelectItems};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let pidl = ILCreateFromPathW(wide.as_ptr());
        if pidl.is_null() {
            return false;
        }
        // With no children given, this opens the parent folder with the item selected.
        let ok = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) >= 0;
        CoTaskMemFree(pidl as *const _);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolStatus, channel_home, error_text, site_args};
    use crate::settings::Settings;

    #[test]
    fn bot_check_does_not_ask_to_sign_in() {
        let stderr = "WARNING: [youtube] something\nERROR: [youtube] jNQXAC9IVRw: Sign in to confirm you\u{2019}re not a bot. \
                      Use --cookies-from-browser or --cookies for the authentication. See  \
                      https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp  for how to manually \
                      pass cookies.";
        let e = error_text(stderr);
        assert!(e.contains("You don't need to sign in"), "{e}");
        assert!(!e.contains("cookies"), "{e}");
    }

    #[test]
    fn age_gate_is_explained() {
        let e = error_text(
            "ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users. \
             Use --cookies-from-browser or --cookies for the authentication.",
        );
        assert!(e.contains("age-restricted"), "{e}");
    }

    #[test]
    fn cookie_advice_is_dropped_from_other_errors() {
        assert_eq!(
            error_text(
                "ERROR: [youtube] abc: Please sign in. Use --cookies-from-browser or --cookies for the authentication."
            ),
            "[youtube] abc: Please sign in."
        );
        assert_eq!(error_text("ERROR: [youtube] abc: Video unavailable"), "[youtube] abc: Video unavailable");
    }

    #[test]
    fn js_runtime_is_passed_on() {
        let s = Settings::default();
        let none = ToolStatus { js: Some("deno".into()), ..Default::default() };
        assert!(!site_args(&s, &none).contains(&"--js-runtimes".to_string()));
        let qjs = ToolStatus {
            js: Some("QuickJS".into()),
            js_arg: Some(r"quickjs:C:\Users\me\AppData\Local\ytdl-glass\ytdlp-1\qjs.exe".into()),
            ..Default::default()
        };
        let a = site_args(&s, &qjs);
        assert_eq!(a[0], "--js-runtimes");
        assert!(a[1].starts_with("quickjs:C:"));
    }

    #[test]
    fn channel_links() {
        assert!(channel_home("https://www.youtube.com/@crashcourse"));
        assert!(channel_home("https://www.youtube.com/@crashcourse/"));
        assert!(channel_home("https://youtube.com/channel/UCX6b17PVsYBQ0ip5gyeme-Q"));
        assert!(!channel_home("https://www.youtube.com/@crashcourse/videos"));
        assert!(!channel_home("https://www.youtube.com/watch?v=jNQXAC9IVRw"));
        assert!(!channel_home("https://www.youtube.com/playlist?list=PL8dPuuaLjXtNlUrzyH5r6jN9ulIgZBpdo"));
    }
}
