//! Fast paths for fetching a link's details, tried before a plain yt-dlp run.
//!
//! A plain `yt-dlp -J` takes 2 to 4 seconds: about one to start Python and
//! import yt-dlp, and the rest to solve YouTube's JavaScript challenge for the
//! list of formats, which a preview does not need. So:
//!
//! 1. A single YouTube video is read straight from its watch page (~0.3 s):
//!    title, channel, length, description and chapters.
//! 2. Anything else goes to a yt-dlp kept running in the background (`Worker`),
//!    already imported and set up, which skips the formats (~0.8 s).
//! 3. If neither works, the caller runs yt-dlp as before.
//!
//! Every path gives JSON in the shape of `yt-dlp -J --flat-playlist`, so the
//! rest of the app does not care which one answered.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Arguments that make yt-dlp skip the format list when only details are
/// wanted: no player JavaScript to download and solve, no DASH or HLS manifests.
pub const SKIP_FORMATS_ARGS: [&str; 3] =
    ["--extractor-args", "youtube:player_skip=js,configs;skip=dash,hls,translated_subs", "--ignore-no-formats-error"];

// ---------------------------------------------------------------------------
// 1. YouTube watch page
// ---------------------------------------------------------------------------

/// The video id of a link to one YouTube video. `None` for anything else,
/// and for a video opened inside a playlist (`&list=`), which means the playlist.
pub fn youtube_video_id(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let query = query.split('#').next().unwrap_or("");
    let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=').map(str::to_string));
    if param("list").is_some() {
        return None;
    }
    let id = match host {
        "youtu.be" => Some(path.split('/').next().unwrap_or("").to_string()),
        "youtube.com" => match path.split('/').collect::<Vec<_>>().as_slice() {
            ["watch"] => param("v"),
            ["shorts" | "live" | "embed", id, ..] => Some(id.to_string()),
            _ => None,
        },
        _ => None,
    }?;
    let ok = id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then_some(id)
}

/// One HTTP client for every page, so its connection to YouTube is reused.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).build().new_agent())
}

/// Reads one video's details from its watch page. `None` when the page is not
/// what was expected (consent page, unavailable video, a changed layout): the
/// caller then asks yt-dlp, which also gives the proper error.
pub fn youtube_video(id: &str) -> Option<Value> {
    let url = format!("https://www.youtube.com/watch?v={id}&hl=en&has_verified=1");
    let html = agent()
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36")
        .header("Accept-Language", "en-US,en;q=0.9")
        // Skips the EU cookie consent page.
        .header("Cookie", "SOCS=CAI; CONSENT=YES+1")
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .ok()?;
    video_from_page(&html, id)
}

/// The details in a watch page, as `yt-dlp -J` would give them.
pub fn video_from_page(html: &str, id: &str) -> Option<Value> {
    let player = embedded_json(html, "ytInitialPlayerResponse")?;
    if player.pointer("/playabilityStatus/status").and_then(Value::as_str) != Some("OK") {
        return None;
    }
    let d = player.get("videoDetails")?;
    if d.get("videoId").and_then(Value::as_str) != Some(id) {
        return None;
    }
    let text = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let title = text("title");
    if title.is_empty() {
        return None;
    }
    let duration: Option<f64> = d.get("lengthSeconds").and_then(Value::as_str).and_then(|s| s.parse().ok());
    let chapters = embedded_json(html, "ytInitialData").map(|data| chapters(&data, duration)).unwrap_or_default();
    let mut v = json!({
        "id": id,
        "title": title,
        "uploader": text("author"),
        "channel": text("author"),
        "description": text("shortDescription"),
        "webpage_url": format!("https://www.youtube.com/watch?v={id}"),
        "chapters": chapters,
    });
    if let Some(d) = duration {
        v["duration"] = json!(d);
    }
    Some(v)
}

/// Chapters from the player bar, as yt-dlp's `[{start_time, end_time, title}]`.
fn chapters(data: &Value, duration: Option<f64>) -> Vec<Value> {
    let markers = data
        .pointer("/playerOverlays/playerOverlayRenderer/decoratedPlayerBarRenderer/decoratedPlayerBarRenderer/playerBar/multiMarkersPlayerBarRenderer/markersMap")
        .and_then(Value::as_array);
    let Some(list) = markers.and_then(|m| {
        m.iter()
            .find(|m| m.get("key").and_then(Value::as_str).is_some_and(|k| k.contains("CHAPTERS")))
            .and_then(|m| m.pointer("/value/chapters"))
            .and_then(Value::as_array)
    }) else {
        return Vec::new();
    };
    let items: Vec<(f64, String)> = list
        .iter()
        .filter_map(|c| {
            let c = c.get("chapterRenderer")?;
            let start = c.get("timeRangeStartMillis")?.as_f64()? / 1000.0;
            let title = c.pointer("/title/simpleText").and_then(Value::as_str)?.to_string();
            Some((start, title))
        })
        .collect();
    let end = duration.unwrap_or(f64::INFINITY);
    items
        .iter()
        .enumerate()
        .map(|(i, (start, title))| {
            let stop = items.get(i + 1).map_or(end, |n| n.0);
            let mut c = json!({ "start_time": start, "title": title });
            if stop.is_finite() {
                c["end_time"] = json!(stop);
            }
            c
        })
        .collect()
}

/// The JSON object assigned to `name` in a page's scripts.
fn embedded_json(html: &str, name: &str) -> Option<Value> {
    let at = html.find(&format!("{name} = ")).or_else(|| html.find(&format!("{name}=")))?;
    let start = at + html[at..].find('{')?;
    // Reads exactly one value and ignores the script that follows it.
    serde_json::Deserializer::from_str(&html[start..]).into_iter::<Value>().next()?.ok()
}

// ---------------------------------------------------------------------------
// 2. A yt-dlp that stays running
// ---------------------------------------------------------------------------

/// Python that imports yt-dlp once, then answers one link per line on stdin
/// with one `__R__<json>` line on stdout.
const WORKER_PY: &str = r#"
import sys, json, itertools
try:
    import yt_dlp
except Exception as e:
    print("__R__" + json.dumps({"error": "no yt_dlp: %s" % e}), flush=True)
    sys.exit(1)
opts = {
    "quiet": True, "no_warnings": True, "skip_download": True,
    "extract_flat": "in_playlist", "ignore_no_formats_error": True, "noprogress": True,
    "extractor_args": {"youtube": {"player_skip": ["js", "configs"], "skip": ["dash", "hls", "translated_subs"]}},
}
ydl = yt_dlp.YoutubeDL(opts)
def emit(o):
    print("__R__" + json.dumps(o, ensure_ascii=True), flush=True)
emit({"ready": yt_dlp.version.__version__})
for line in sys.stdin:
    url = line.strip()
    if not url:
        continue
    try:
        info = ydl.extract_info(url, download=False, process=False)
        kind = info.get("_type")
        if kind in ("url", "url_transparent"):
            emit({"ok": ydl.sanitize_info(ydl.extract_info(url, download=False))})
        elif kind == "playlist" and info.get("entries") is not None:
            # The first page right away, the rest as it arrives.
            entries = iter(info.pop("entries"))
            info["entries"] = [ydl.sanitize_info(e) for e in itertools.islice(entries, 100)]
            emit({"ok": ydl.sanitize_info(info), "streaming": True})
            chunk = []
            for e in entries:
                chunk.append(ydl.sanitize_info(e))
                if len(chunk) == 100:
                    emit({"more": chunk})
                    chunk = []
            if chunk:
                emit({"more": chunk})
            emit({"done": True})
        else:
            emit({"ok": ydl.sanitize_info(info)})
    except BaseException as e:
        emit({"error": str(e)})
"#;

struct Worker {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn worker_slot() -> &'static Mutex<Option<Worker>> {
    static SLOT: OnceLock<Mutex<Option<Worker>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Starts the background yt-dlp, if Python with yt-dlp is installed. Call it
/// early (it takes about a second to get ready); later calls do nothing.
pub fn warm_up() {
    // Opens the connection to YouTube ahead of the first fetch.
    std::thread::spawn(|| {
        let _ = agent().get("https://www.youtube.com/generate_204").call();
    });
    std::thread::spawn(|| {
        let mut slot = worker_slot().lock().unwrap();
        if slot.is_none() {
            *slot = start_worker();
        }
    });
}

fn start_worker() -> Option<Worker> {
    let pythons: &[&str] = if cfg!(windows) { &["python", "py"] } else { &["python3", "python"] };
    for python in pythons {
        let mut cmd = Command::new(*python);
        cmd.args(["-u", "-c", WORKER_PY])
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let Ok(mut child) = cmd.spawn() else { continue };
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(r) = line.strip_prefix("__R__")
                    && tx.send(r.to_string()).is_err()
                {
                    break;
                }
            }
        });
        let ready = lines.recv_timeout(Duration::from_secs(20)).ok();
        if ready.as_deref().is_some_and(|r| r.contains("\"ready\"")) {
            return Some(Worker { child, stdin, lines });
        }
        let _ = child.kill();
    }
    None
}

/// What the background yt-dlp said about a link.
pub enum WorkerAnswer {
    /// The details, and for a long list, the rest of its entries to come.
    Info(Value, Option<MoreEntries>),
    /// yt-dlp's own error message.
    Error(String),
}

/// Asks the background yt-dlp. `None` when it is not running or stopped
/// answering; it is then started again for next time.
pub fn ask_worker(url: &str) -> Option<WorkerAnswer> {
    // Busy with another list: let the caller use a plain yt-dlp instead of waiting.
    let mut slot = worker_slot().try_lock().ok()?;
    if slot.is_none() {
        *slot = start_worker();
    }
    let w = slot.as_mut()?;
    let sent = writeln!(w.stdin, "{}", url.replace(['\n', '\r'], "")).and_then(|_| w.stdin.flush());
    let answer = match sent {
        Ok(()) => match w.lines.recv_timeout(Duration::from_secs(60)) {
            Ok(line) => serde_json::from_str::<Value>(&line).ok(),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        },
        Err(_) => None,
    };
    match answer {
        Some(mut v) => {
            if let Some(info) = v.get_mut("ok").map(Value::take) {
                let more = v.get("streaming").and_then(Value::as_bool) == Some(true);
                Some(WorkerAnswer::Info(info, more.then_some(MoreEntries { slot, done: false })))
            } else {
                Some(WorkerAnswer::Error(v.get("error").and_then(Value::as_str).unwrap_or("Unknown error").to_string()))
            }
        }
        None => {
            // Broken or stuck: drop it, so the next fetch starts a fresh one.
            *slot = None;
            None
        }
    }
}

/// The rest of a long list's entries, read page by page from the background
/// yt-dlp, which stays busy until they are all read or this is dropped.
pub struct MoreEntries {
    slot: std::sync::MutexGuard<'static, Option<Worker>>,
    done: bool,
}

impl MoreEntries {
    /// The next page of entries, or `None` once the list is complete.
    pub fn next_page(&mut self) -> Option<Vec<Value>> {
        if self.done {
            return None;
        }
        let line = self.slot.as_mut().and_then(|w| w.lines.recv_timeout(Duration::from_secs(60)).ok());
        let Some(mut v) = line.and_then(|l| serde_json::from_str::<Value>(&l).ok()) else {
            self.abandon();
            return None;
        };
        match v.get_mut("more").map(Value::take) {
            Some(Value::Array(page)) => Some(page),
            _ => {
                // "done", or an error part way through: the list ends here.
                self.done = true;
                None
            }
        }
    }

    /// Stops reading: the background yt-dlp is restarted, since it would
    /// otherwise keep sending the rest of this list.
    pub fn abandon(&mut self) {
        if !self.done {
            self.done = true;
            *self.slot = None;
            warm_up();
        }
    }
}

impl Drop for MoreEntries {
    fn drop(&mut self) {
        self.abandon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_ids() {
        let id = Some("Y_ELedvsw7U".to_string());
        assert_eq!(youtube_video_id("https://www.youtube.com/watch?v=Y_ELedvsw7U"), id);
        assert_eq!(youtube_video_id("https://youtube.com/watch?feature=share&v=Y_ELedvsw7U#t=3"), id);
        assert_eq!(youtube_video_id("https://youtu.be/Y_ELedvsw7U?si=abc"), id);
        assert_eq!(youtube_video_id("https://m.youtube.com/shorts/Y_ELedvsw7U"), id);
        assert_eq!(youtube_video_id("https://music.youtube.com/watch?v=Y_ELedvsw7U"), id);
        assert_eq!(youtube_video_id("youtube.com/watch?v=Y_ELedvsw7U"), id);
        assert_eq!(youtube_video_id("https://www.youtube.com/watch?v=Y_ELedvsw7U&list=PL123"), None);
        assert_eq!(youtube_video_id("https://www.youtube.com/playlist?list=PL123"), None);
        assert_eq!(youtube_video_id("https://www.youtube.com/@channel"), None);
        assert_eq!(youtube_video_id("https://vimeo.com/123"), None);
    }

    #[test]
    fn page_parsing() {
        let html = r#"<script>var ytInitialPlayerResponse = {"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"abcdefghijk","title":"An Album","author":"Band","lengthSeconds":"300","shortDescription":"0:00 One\n2:00 Two"}};var x = 1;</script>
<script>var ytInitialData = {"playerOverlays":{"playerOverlayRenderer":{"decoratedPlayerBarRenderer":{"decoratedPlayerBarRenderer":{"playerBar":{"multiMarkersPlayerBarRenderer":{"markersMap":[{"key":"DESCRIPTION_CHAPTERS","value":{"chapters":[{"chapterRenderer":{"title":{"simpleText":"One"},"timeRangeStartMillis":0}},{"chapterRenderer":{"title":{"simpleText":"Two"},"timeRangeStartMillis":120000}}]}}]}}}}}}};</script>"#;
        let v = video_from_page(html, "abcdefghijk").unwrap();
        assert_eq!(v["title"], "An Album");
        assert_eq!(v["uploader"], "Band");
        assert_eq!(v["duration"], 300.0);
        let ch = v["chapters"].as_array().unwrap();
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0]["end_time"], 120.0);
        assert_eq!(ch[1]["title"], "Two");
        assert_eq!(ch[1]["end_time"], 300.0);
        assert!(video_from_page(html, "zzzzzzzzzzz").is_none());
        assert!(video_from_page(&html.replace("\"OK\"", "\"ERROR\""), "abcdefghijk").is_none());
    }
}

/// Live timings against YouTube: `cargo test --release -- --ignored --nocapture`.
#[cfg(test)]
mod live {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn timings() {
        let t = Instant::now();
        let v = youtube_video("Y_ELedvsw7U").expect("watch page");
        println!("watch page: {:.2}s, {} chapters", t.elapsed().as_secs_f64(), v["chapters"].as_array().unwrap().len());
        let t = Instant::now();
        youtube_video("jNQXAC9IVRw").expect("watch page");
        println!("watch page, connection open: {:.2}s", t.elapsed().as_secs_f64());

        let t = Instant::now();
        assert!(worker_slot().lock().unwrap().is_none());
        *worker_slot().lock().unwrap() = start_worker();
        println!("worker start (hidden behind app launch): {:.2}s", t.elapsed().as_secs_f64());
        for url in [
            "https://www.youtube.com/playlist?list=PL8dPuuaLjXtNlUrzyH5r6jN9ulIgZBpdo",
            "https://www.youtube.com/@crashcourse/videos",
        ] {
            let t = Instant::now();
            let (first, more) = match ask_worker(url) {
                Some(WorkerAnswer::Info(v, more)) => (v["entries"].as_array().map_or(0, Vec::len), more),
                _ => panic!("worker failed on {url}"),
            };
            println!("worker {url}: first {first} entries in {:.2}s", t.elapsed().as_secs_f64());
            if let Some(mut more) = more {
                let mut n = first;
                while let Some(page) = more.next_page() {
                    n += page.len();
                }
                println!("  all {n} entries in {:.2}s", t.elapsed().as_secs_f64());
            }
        }
    }
}
