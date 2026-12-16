//! "Full album" videos: one long video that holds a whole album (or a mix /
//! radio station). Finds the track list (yt-dlp chapters first, then timestamp
//! lines in the description), works out artist / album / year from the title,
//! and splits one downloaded file into tagged songs with the bundled ffmpeg.
//!
//! Flow (tested on a 5.7 h, 80-track video):
//! 1. `fetch` (yt-dlp -J) -> `album_from_info(&json)` -> `Some(AlbumInfo)`
//!    when there are 2+ tracks. Offer "Split into N songs" with the list.
//! 2. Download ONE audio file with the usual audio args plus
//!    `download_args(album_dir)` (thumbnail embedded, so every track gets it).
//! 3. `split_file(ffmpeg, source, album_dir, ext, &album, ..)` cuts it with
//!    `-c copy` (no re-encode, seconds per track) and writes per-track tags,
//!    then deletes the source.
//!
//! yt-dlp's own `--split-chapters` is NOT used: every chapter file inherits the
//! whole video's tags (title = video title, no track number, no album), it
//! cannot use description-only track lists, and it keeps the full file.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// From 1.
    pub number: u32,
    pub title: String,
    /// Set when the track names its own artist ("Song - Artist" / "Artist - Song").
    pub artist: Option<String>,
    /// Seconds from the start of the video.
    pub start: f64,
    /// Seconds; `f64::INFINITY` when the video length is unknown (last track).
    pub end: f64,
}

impl Track {
    pub fn duration(&self) -> f64 {
        self.end - self.start
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumInfo {
    /// Album artist ("Various Artists" for compilations).
    pub artist: Option<String>,
    pub album: String,
    pub year: Option<String>,
    pub tracks: Vec<Track>,
    /// Songs in the whole video. `tracks` may hold only the picked ones.
    pub total: u32,
    /// True when the list came from yt-dlp chapters, false from the description.
    pub from_chapters: bool,
}

impl AlbumInfo {
    /// Artist written to one track: its own, else the album artist.
    pub fn track_artist(&self, t: &Track) -> Option<String> {
        t.artist.clone().or_else(|| self.artist.clone())
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Track list and album details for a single video's `yt-dlp -J` output.
/// `None` when it is not a multi-track video (fewer than 2 tracks).
pub fn album_from_info(json: &Value) -> Option<AlbumInfo> {
    let text = |k: &str| json.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if json.get("_type").and_then(Value::as_str) == Some("playlist") {
        return None;
    }
    let duration = json.get("duration").and_then(Value::as_f64);

    let (mut tracks, from_chapters) = match tracks_from_chapters(json) {
        Some(t) => (t, true),
        None => (parse_description(text("description").unwrap_or(""), duration)?, false),
    };
    if tracks.len() < 2 {
        return None;
    }

    let title = text("title").unwrap_or("");
    let parsed = parse_video_title(title);
    let uploader = text("artist")
        .or_else(|| text("creator"))
        .or_else(|| text("uploader"))
        .or_else(|| text("channel"))
        .map(clean_uploader);
    let mut artist = text("album_artist").map(str::to_string).or(parsed.artist.clone());
    let mut album = text("album").map(str::to_string).unwrap_or_else(|| parsed.album.clone());
    let year = json
        .get("release_year")
        .and_then(Value::as_i64)
        .map(|y| y.to_string())
        .or(parsed.year.clone())
        .or_else(|| year_from_description(text("description").unwrap_or("")));

    let distinct = split_track_artists(&mut tracks, artist.as_deref());
    if distinct >= 3 {
        // A compilation / radio station / mix: keep the whole title as the
        // album name, the per-track artists carry the real artists.
        album = parsed.cleaned.clone();
        artist = Some("Various Artists".into());
    }
    if album.is_empty() {
        album = if title.is_empty() { "Album".into() } else { title.to_string() };
    }
    if artist.is_none() {
        artist = uploader;
    }
    let total = tracks.len() as u32;
    Some(AlbumInfo { artist, album, year, tracks, total, from_chapters })
}

/// True when the title says this is a full album / mix, so the UI can turn
/// "split into songs" on by default (otherwise just offer it).
pub fn title_says_album(title: &str) -> bool {
    let t = title.to_lowercase();
    [
        "full album",
        "full ep",
        "complete album",
        "album completo",
        "álbum completo",
        "full radio",
        "full mixtape",
        "tracklist",
    ]
    .iter()
    .any(|k| t.contains(k))
}

fn tracks_from_chapters(json: &Value) -> Option<Vec<Track>> {
    let chapters = json.get("chapters")?.as_array()?;
    let total = json.get("duration").and_then(Value::as_f64);
    let mut out = Vec::new();
    for (i, c) in chapters.iter().enumerate() {
        let start = c.get("start_time").and_then(Value::as_f64)?;
        let end = c
            .get("end_time")
            .and_then(Value::as_f64)
            .or_else(|| chapters.get(i + 1).and_then(|n| n.get("start_time")).and_then(Value::as_f64))
            .or(total)
            .unwrap_or(f64::INFINITY);
        let raw = c.get("title").and_then(Value::as_str).unwrap_or("");
        let n = out.len() as u32 + 1;
        let mut title = clean_track_title(&remove_timestamps(raw), n);
        if title.is_empty() || title.starts_with("<Untitled Chapter") {
            title = format!("Track {n}");
        }
        out.push(Track { number: n, title, artist: None, start, end });
    }
    (out.len() >= 2).then_some(out)
}

// ---------------------------------------------------------------------------
// Description track lists
// ---------------------------------------------------------------------------

/// Finds `h:mm:ss` / `m:ss` tokens (not part of a longer number). Returns
/// (byte start, byte end, seconds).
fn find_timestamps(line: &str) -> Vec<(usize, usize, f64)> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() || (i > 0 && (b[i - 1].is_ascii_digit() || b[i - 1] == b':' || b[i - 1] == b'.')) {
            i += 1;
            continue;
        }
        // Up to 3 leading digits, then 1 or 2 ":dd" groups.
        let mut j = i;
        while j < b.len() && b[j].is_ascii_digit() && j - i < 3 {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            i = j;
            continue;
        }
        let mut parts = vec![line[i..j].parse::<u64>().unwrap_or(0)];
        let mut k = j;
        while parts.len() < 3
            && k + 2 < b.len()
            && b[k] == b':'
            && b[k + 1].is_ascii_digit()
            && b[k + 2].is_ascii_digit()
        {
            parts.push(line[k + 1..k + 3].parse::<u64>().unwrap_or(0));
            k += 3;
        }
        let valid = parts.len() >= 2
            && (k >= b.len() || !b[k].is_ascii_digit())
            && parts[1..].iter().all(|&p| p < 60)
            && !(k < b.len() && b[k] == b':');
        if valid {
            let secs = parts.iter().fold(0u64, |acc, &p| acc * 60 + p) as f64;
            out.push((i, k, secs));
            i = k;
        } else {
            i = j.max(i + 1);
        }
    }
    out
}

fn remove_timestamps(line: &str) -> String {
    let mut s = String::with_capacity(line.len());
    let mut last = 0;
    for (a, b, _) in find_timestamps(line) {
        s.push_str(&line[last..a]);
        s.push(' ');
        last = b;
    }
    s.push_str(&line[last..]);
    s
}

/// Parses a description track list. Handles "0:00 Song", "00:00:00 - Song",
/// "[0:00] Song", "Song 0:00", "1. Song 3:45" and "Song (3:45)". Whether the
/// times are start times or lengths is decided over the whole list: start
/// times begin at 0 and only go up; lengths add up to the video length.
pub fn parse_description(desc: &str, duration: Option<f64>) -> Option<Vec<Track>> {
    let mut rows: Vec<(f64, String)> = Vec::new();
    for line in desc.lines() {
        let l = line.trim();
        if l.is_empty() || l.contains("://") || l.contains("www.") {
            continue;
        }
        let ts = find_timestamps(l);
        let Some(&(_, _, secs)) = ts.first() else {
            continue;
        };
        let n = rows.len() as u32 + 1;
        let title = clean_track_title(&remove_timestamps(l), n);
        if title.is_empty() || title.chars().all(|c| !c.is_alphanumeric()) {
            continue;
        }
        rows.push((secs, title));
    }
    if rows.len() < 2 {
        return None;
    }

    let times: Vec<f64> = rows.iter().map(|r| r.0).collect();
    let increasing = times.windows(2).all(|w| w[1] > w[0]);
    let sum: f64 = times.iter().sum();
    let sums_to_length = duration.is_some_and(|d| (sum - d).abs() <= (d * 0.05).max(30.0));
    let fits = duration.is_none_or(|d| *times.last().unwrap() < d + 5.0);
    let as_starts = increasing && fits && (times[0] < 1.0 || !sums_to_length);
    if !as_starts && !(sums_to_length || (duration.is_none() && !increasing)) {
        return None;
    }

    let mut tracks = Vec::with_capacity(rows.len());
    let mut at = 0.0;
    for (i, (t, title)) in rows.iter().enumerate() {
        let (start, end) = if as_starts {
            let end = times.get(i + 1).copied().or(duration).unwrap_or(f64::INFINITY);
            (*t, end)
        } else {
            let s = at;
            at += t;
            let end = if i + 1 == rows.len() { duration.unwrap_or(at).max(at) } else { at };
            (s, end)
        };
        tracks.push(Track { number: i as u32 + 1, title: title.clone(), artist: None, start, end });
    }
    // The first track starts at the beginning even if the list says 0:01.
    if as_starts && tracks[0].start < 15.0 {
        tracks[0].start = 0.0;
    }
    Some(tracks)
}

const SEPARATORS: &[char] = &['-', '–', '—', '|', ':', '•', '·', '>', '~', '*', '=', '/', ',', ';'];

/// Removes leftovers around a track title: empty brackets from a removed
/// timestamp, separators at either end, and a leading track number when it
/// matches the track's position (so "1901 - Phoenix" as track 79 stays).
pub fn clean_track_title(raw: &str, number: u32) -> String {
    let mut s = raw.replace("()", " ").replace("[]", " ").replace("{}", " ").replace("( )", " ").replace("[ ]", " ");
    s = collapse_spaces(&s);
    let trim = |s: &str| s.trim_matches(|c: char| c.is_whitespace() || SEPARATORS.contains(&c)).to_string();
    s = trim(&s);

    // "01. Song", "1) Song", "#1 Song", "Track 01 - Song", "01 - Song"
    let lower = s.to_lowercase();
    let mut rest = s.as_str();
    let mut marked = true; // "Track 2 Song" / "#2 Song": a space is enough.
    if lower.starts_with("track ") {
        rest = &s[6..];
    } else if let Some(r) = s.strip_prefix('#') {
        rest = r;
    } else {
        marked = false;
    }
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && digits.parse::<u32>().ok() == Some(number) {
        let after = &rest[digits.len()..];
        let sep = after.chars().next();
        let separated = matches!(sep, Some('.' | ')' | ']' | ':' | '-' | '–' | '—' | '|' | '_'))
            || after.starts_with(" -")
            || after.starts_with(" –")
            || after.starts_with(" —")
            || (marked && sep == Some(' '));
        if separated {
            let stripped = trim(after.trim_start_matches(['.', ')', ']']));
            if !stripped.is_empty() {
                s = stripped;
            }
        }
    }
    s
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Video title -> artist / album / year
// ---------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct TitleParts {
    pub artist: Option<String>,
    pub album: String,
    pub year: Option<String>,
    /// The title with "(Full Album)", years etc. removed, before splitting.
    pub cleaned: String,
}

const NOISE: &[&str] = &[
    "full album",
    "full ep",
    "complete album",
    "album completo",
    "álbum completo",
    "full",
    "official",
    "audio",
    "hq",
    "hd",
    "4k",
    "songs",
    "tracks",
    "playlist",
    "lyrics",
    "visualizer",
    "stream",
    "full radio station",
    "radio station",
    "mixtape",
];

fn is_noise(inner: &str) -> bool {
    let l = inner.to_lowercase();
    let l = l.trim();
    l.is_empty() || is_year(l) || (l.split_whitespace().count() <= 4 && NOISE.iter().any(|k| l.contains(k)))
}

fn is_year(s: &str) -> bool {
    s.len() == 4 && s.chars().all(|c| c.is_ascii_digit()) && matches!(&s[..2], "19" | "20")
}

/// "Artist - Album (Full Album)", "Artist – Album [Full Album] 1998",
/// "Artist - Album | Full Album (1998)", "Album (Full Album)".
pub fn parse_video_title(title: &str) -> TitleParts {
    let mut year = None;
    // 1. Drop bracket groups that are noise; keep e.g. "(Deluxe Edition)".
    let mut s = String::new();
    let mut chars = title.char_indices().peekable();
    let mut last = 0;
    while let Some((i, c)) = chars.next() {
        let close = match c {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            '【' => '】',
            _ => continue,
        };
        if let Some(rel) = title[i + c.len_utf8()..].find(close) {
            let inner_start = i + c.len_utf8();
            let inner = &title[inner_start..inner_start + rel];
            let end = inner_start + rel + close.len_utf8();
            if let Some(y) = inner.split(|c: char| !c.is_ascii_digit()).find(|w| is_year(w)) {
                year.get_or_insert_with(|| y.to_string());
            }
            if is_noise(inner) {
                s.push_str(&title[last..i]);
                s.push(' ');
                last = end;
            }
            while chars.peek().is_some_and(|(j, _)| *j < end) {
                chars.next();
            }
        }
    }
    s.push_str(&title[last..]);

    // 2. "|"-separated parts: keep the one that names "Artist - Album".
    let parts: Vec<&str> = s.split(['|', '｜']).map(str::trim).filter(|p| !p.is_empty() && !is_noise(p)).collect();
    let mut s =
        parts.iter().find(|p| dash_split(p).is_some()).or(parts.first()).map(|p| p.to_string()).unwrap_or_default();

    // 3. Loose "Full Album" text and a trailing year.
    for k in ["full album", "full ep", "complete album", "album completo", "álbum completo"] {
        while let Some(p) = s.to_lowercase().find(k) {
            s.replace_range(p..p + k.len(), " ");
        }
    }
    s = collapse_spaces(&s);
    let words: Vec<&str> = s.split(' ').collect();
    if words.len() > 1 {
        let w = words.last().unwrap().trim_matches(|c: char| !c.is_ascii_digit());
        // Only when something is left before it ("Taylor Swift - 1989" keeps 1989).
        let before = words[..words.len() - 1].join(" ");
        let before_trim = before.trim_end_matches(|c: char| c.is_whitespace() || SEPARATORS.contains(&c));
        if is_year(w) && dash_split(before_trim).is_some_and(|(_, b)| !b.is_empty()) {
            year.get_or_insert_with(|| w.to_string());
            s = before_trim.to_string();
        }
    }
    let cleaned = s.trim_matches(|c: char| c.is_whitespace() || SEPARATORS.contains(&c)).to_string();

    match dash_split(&cleaned) {
        Some((a, b)) if !a.is_empty() && !b.is_empty() => {
            TitleParts { artist: Some(a.to_string()), album: b.to_string(), year, cleaned }
        }
        _ => TitleParts { artist: None, album: cleaned.clone(), year, cleaned },
    }
}

/// Splits at the first " - " / " – " / " — " (spaces required, so "Jay-Z" stays).
fn dash_split(s: &str) -> Option<(&str, &str)> {
    [" - ", " – ", " — ", " -- "]
        .iter()
        .filter_map(|d| s.find(d).map(|p| (p, d.len())))
        .min_by_key(|(p, _)| *p)
        .map(|(p, l)| (s[..p].trim(), s[p + l..].trim()))
}

fn clean_uploader(u: &str) -> String {
    let u = u.trim();
    let u = u.strip_suffix(" - Topic").unwrap_or(u);
    let u = u.strip_suffix("VEVO").unwrap_or(u);
    u.trim().to_string()
}

fn year_from_description(desc: &str) -> Option<String> {
    for line in desc.lines() {
        let l = line.to_lowercase();
        if (l.contains("released") || l.contains("release date") || l.starts_with('℗') || l.contains("year:"))
            && let Some(y) = l.split(|c: char| !c.is_ascii_digit()).find(|w| is_year(w))
        {
            return Some(y.to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Per-track artists ("Song - Artist" or "Artist - Song")
// ---------------------------------------------------------------------------

/// When most track titles are "X - Y", works out which side is the artist
/// (the side matching the album artist; else the side that repeats more and
/// has more "feat." / "&" / "/" / ","), and moves it to `Track::artist`.
/// Returns how many distinct track artists were found.
pub fn split_track_artists(tracks: &mut [Track], album_artist: Option<&str>) -> usize {
    let pairs: Vec<Option<(String, String)>> =
        tracks.iter().map(|t| dash_split(&t.title).map(|(a, b)| (a.to_string(), b.to_string()))).collect();
    let with = pairs.iter().filter(|p| p.as_ref().is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())).count();
    if with * 10 < tracks.len() * 6 {
        return 0;
    }
    let lefts: Vec<&str> = pairs.iter().flatten().map(|p| p.0.as_str()).collect();
    let rights: Vec<&str> = pairs.iter().flatten().map(|p| p.1.as_str()).collect();

    let eq = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    let artist_left = if let Some(aa) = album_artist.filter(|a| !a.is_empty()) {
        let l = lefts.iter().filter(|x| eq(x, aa)).count();
        let r = rights.iter().filter(|x| eq(x, aa)).count();
        if l == r { side_score(&lefts) >= side_score(&rights) } else { l > r }
    } else {
        side_score(&lefts) >= side_score(&rights)
    };

    let mut names: Vec<String> = Vec::new();
    for (t, p) in tracks.iter_mut().zip(pairs) {
        let Some((a, b)) = p else { continue };
        if a.is_empty() || b.is_empty() {
            continue;
        }
        let (artist, title) = if artist_left { (a, b) } else { (b, a) };
        if !names.iter().any(|n| eq(n, &artist)) {
            names.push(artist.clone());
        }
        t.title = title;
        t.artist = Some(artist);
    }
    // One artist that is the album artist: no need to repeat it per track.
    if names.len() == 1 && album_artist.is_some_and(|aa| eq(aa, &names[0])) {
        for t in tracks.iter_mut() {
            t.artist = None;
        }
    }
    names.len()
}

fn side_score(side: &[&str]) -> usize {
    let markers = [" / ", " & ", ", ", " feat", " ft.", " ft ", " x ", " vs", " and ", " with "];
    let mut score = 0;
    for (i, s) in side.iter().enumerate() {
        let l = s.to_lowercase();
        score += markers.iter().filter(|m| l.contains(*m)).count();
        let first = l.split(" / ").next().unwrap_or(&l).split(" & ").next().unwrap_or(&l).trim().to_string();
        if side[..i].iter().any(|o| {
            let o = o.to_lowercase();
            o.split(" / ").next().unwrap_or(&o).split(" & ").next().unwrap_or(&o).trim() == first
        }) {
            score += 2;
        }
    }
    score
}

// ---------------------------------------------------------------------------
// Download + split
// ---------------------------------------------------------------------------

/// Name of the one full-length file yt-dlp writes into the album folder.
pub const SOURCE_STEM: &str = "album-source";

/// Extra yt-dlp args for the single full-length download. Add them to the
/// normal audio args (`-f bestaudio -x --audio-format <fmt> --audio-quality 0`)
/// or video args, replacing the usual `-o`, `--embed-thumbnail`,
/// `--embed-metadata` and `--split-chapters`. yt-dlp writes
/// `album_dir/album-source.<ext>` and `album_dir/album-source.jpg`;
/// `__SRC__<path>` is printed when the file is final.
/// The cover is written next to the file, not embedded: embedding into opus
/// needs mutagen (missing in pip installs of yt-dlp), and ffmpeg cannot copy an
/// embedded opus cover anyway. `split_file` puts it into every track.
/// `album_dir` must not contain '%' (use `album_folder_name`).
pub fn download_args(album_dir: &Path) -> Vec<String> {
    let out = album_dir.join(format!("{SOURCE_STEM}.%(ext)s"));
    vec![
        "--no-playlist".into(),
        "-o".into(),
        out.to_string_lossy().into_owned(),
        "--write-thumbnail".into(),
        "--convert-thumbnails".into(),
        "jpg".into(),
        "--print".into(),
        "after_move:__SRC__%(filepath)s".into(),
    ]
}

/// Folder name for the album: "Artist - Album" made safe for every system.
pub fn album_folder_name(a: &AlbumInfo) -> String {
    let name = match &a.artist {
        Some(ar) if ar != "Various Artists" && !a.album.to_lowercase().contains(&ar.to_lowercase()) => {
            format!("{ar} - {}", a.album)
        }
        _ => a.album.clone(),
    };
    safe_name(&name.replace('%', "％"), "Album")
}

/// File name for a track, without folder: "01 - Title.mp3", or for
/// compilations "01 - Artist - Title.mp3".
pub fn track_file_name(a: &AlbumInfo, t: &Track, ext: &str) -> String {
    let width = if a.total >= 100 { 3 } else { 2 };
    let name = match &t.artist {
        Some(ar) if a.artist.as_deref() != Some(ar.as_str()) => format!("{ar} - {}", t.title),
        _ => t.title.clone(),
    };
    format!("{:0width$} - {}.{ext}", t.number, safe_name(&name, "Track"))
}

fn safe_name(name: &str, fallback: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').trim();
    if cleaned.is_empty() { fallback.into() } else { cleaned.chars().take(120).collect() }
}

fn secs(v: f64) -> String {
    format!("{v:.3}")
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(ext, "mp3" | "m4a" | "opus" | "ogg" | "flac" | "wav" | "aac" | "webm" | "mka")
}

/// The tags of one track as an ffmpeg metadata file (`;FFMETADATA1`).
/// `opus_cover` is a base64 FLAC picture block (see `opus_picture_tag`).
pub fn ffmetadata(a: &AlbumInfo, t: &Track, opus_cover: Option<&str>) -> String {
    fn esc(v: &str) -> String {
        let mut o = String::with_capacity(v.len());
        for c in v.chars() {
            if matches!(c, '=' | ';' | '#' | '\\' | '\n') {
                o.push('\\');
            }
            o.push(c);
        }
        o
    }
    let mut s = String::from(";FFMETADATA1\n");
    let mut put = |k: &str, v: Option<&str>| {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            s.push_str(&format!("{k}={}\n", esc(v)));
        }
    };
    put("title", Some(&t.title));
    put("artist", a.track_artist(t).as_deref());
    put("album_artist", a.artist.as_deref());
    put("album", Some(&a.album));
    put("track", Some(&format!("{}/{}", t.number, a.total.max(t.number))));
    put("date", a.year.as_deref());
    put("METADATA_BLOCK_PICTURE", opus_cover);
    s
}

/// ffmpeg arguments that cut one track out of `input` without re-encoding
/// (FLAC is re-encoded, which is lossless).
/// Inputs: 0 = source, 1 = `meta` (from `ffmetadata`), 2 = `cover` jpg.
/// Only the track's own tags are written (video description, comment, genre
/// and chapters are dropped). The cover becomes an attached picture for
/// mp3/m4a/flac; opus carries it in the metadata file instead.
pub fn ffmpeg_track_args(input: &Path, meta: &Path, cover: Option<&Path>, output: &Path, t: &Track) -> Vec<String> {
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut v: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into()];
    v.extend(["-ss".into(), secs(t.start)]);
    if t.end.is_finite() {
        v.extend(["-to".into(), secs(t.end)]);
    }
    v.extend(["-i".into(), s(input), "-i".into(), s(meta)]);
    let pic = cover.filter(|_| matches!(ext.as_str(), "mp3" | "m4a" | "flac"));
    if let Some(c) = pic {
        v.extend(["-i".into(), s(c)]);
    }
    if is_audio_ext(&ext) {
        v.extend(["-map".into(), "0:a:0".into()]);
    } else {
        v.extend(["-map".into(), "0:v:0?".into(), "-map".into(), "0:a?".into()]);
    }
    if pic.is_some() {
        v.extend(["-map".into(), "2:v:0".into(), "-disposition:v:0".into(), "attached_pic".into()]);
        // Picture type "Cover (front)" in ID3 / FLAC (else it is "Other").
        v.extend(["-metadata:s:v:0".into(), "comment=Cover (front)".into()]);
    }
    // Tags come only from the metadata file, globally and on the audio stream
    // (Ogg keeps per-stream comments, which would otherwise carry the video's).
    v.extend(["-c".into(), "copy".into(), "-map_metadata".into(), "1".into()]);
    v.extend(["-map_metadata:s:a".into(), "1:g".into(), "-map_chapters".into(), "-1".into()]);
    match ext.as_str() {
        // A copied FLAC stream keeps the full file's length in its header and
        // starts at the cut time; re-encoding is lossless and fast.
        "flac" => v.extend(["-c:a".into(), "flac".into()]),
        // ID3v2.3 is what Windows Explorer and most players read best.
        "mp3" => v.extend(["-id3v2_version".into(), "3".into()]),
        "m4a" | "mp4" => v.extend(["-movflags".into(), "+faststart".into()]),
        _ => {}
    }
    v.push(s(output));
    v
}

/// Base64 FLAC picture block (front cover) for an Ogg/Opus
/// METADATA_BLOCK_PICTURE tag.
pub fn opus_picture_tag(jpg: &[u8]) -> String {
    let (w, h) = jpeg_size(jpg).unwrap_or((0, 0));
    let mime = b"image/jpeg";
    let mut b = Vec::with_capacity(jpg.len() + 64);
    for n in [3u32, mime.len() as u32] {
        b.extend(n.to_be_bytes());
    }
    b.extend(mime);
    for n in [0u32, w, h, 24, 0, jpg.len() as u32] {
        b.extend(n.to_be_bytes());
    }
    b.extend(jpg);
    base64(&b)
}

fn jpeg_size(d: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            return None;
        }
        let m = d[i + 1];
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let h = u16::from_be_bytes([d[i + 5], d[i + 6]]) as u32;
            let w = u16::from_be_bytes([d[i + 7], d[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

fn base64(d: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                o.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

/// Cuts `source` into one tagged file per track inside `out_dir`, calling
/// `progress(done, total)` after each. Uses `<source stem>.jpg` next to the
/// source as the cover when it exists. When every track worked, deletes the
/// source, the cover and the temporary metadata file. Returns the tracks.
pub fn split_file(
    ffmpeg: &Path,
    source: &Path,
    out_dir: &Path,
    a: &AlbumInfo,
    mut progress: impl FnMut(usize, usize),
    cancelled: impl Fn() -> bool,
) -> Result<Vec<PathBuf>, String> {
    let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("mka").to_ascii_lowercase();
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Could not create {}: {e}", out_dir.display()))?;
    let cover = Some(source.with_extension("jpg")).filter(|p| p.is_file());
    let opus_cover = match (&cover, ext.as_str()) {
        (Some(c), "opus" | "ogg") => std::fs::read(c).ok().map(|b| opus_picture_tag(&b)),
        _ => None,
    };
    let meta = source.with_extension("ffmeta.txt");
    let mut written = Vec::new();
    let result = (|| {
        for (i, t) in a.tracks.iter().enumerate() {
            if cancelled() {
                return Err("Cancelled".to_string());
            }
            std::fs::write(&meta, ffmetadata(a, t, opus_cover.as_deref())).map_err(|e| e.to_string())?;
            let out = out_dir.join(track_file_name(a, t, &ext));
            let mut cmd = Command::new(ffmpeg);
            cmd.args(ffmpeg_track_args(source, &meta, cover.as_deref(), &out, t))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let o = cmd.output().map_err(|e| format!("Could not start ffmpeg: {e}"))?;
            if !o.status.success() {
                let err = String::from_utf8_lossy(&o.stderr);
                return Err(format!(
                    "ffmpeg failed on track {}: {}",
                    t.number,
                    err.lines().last().unwrap_or("").trim()
                ));
            }
            written.push(out);
            progress(i + 1, a.tracks.len());
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&meta);
    result?;
    let _ = std::fs::remove_file(source);
    if let Some(c) = cover {
        let _ = std::fs::remove_file(c);
    }
    Ok(written)
}

/// Where the bundled ffmpeg.exe is, given yt-dlp's `--ffmpeg-location` value
/// (a folder or the exe itself).
pub fn ffmpeg_exe(location: &Path) -> PathBuf {
    if location.is_dir() {
        location.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
    } else {
        location.to_path_buf()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn titles(t: &[Track]) -> Vec<&str> {
        t.iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn timestamps() {
        let t = find_timestamps("1:02:03 Song 4:05 and 12:30:00");
        assert_eq!(t.iter().map(|x| x.2).collect::<Vec<_>>(), vec![3723.0, 245.0, 45000.0]);
        assert!(find_timestamps("1901 - Phoenix").is_empty());
        assert!(find_timestamps("ratio 16:9").is_empty());
        assert!(find_timestamps("version 1.2:3").is_empty());
    }

    #[test]
    fn description_start_times() {
        let d = "Tracklist:\n0:00 Intro\n3:22 Someday - Mariah Carey\n7:28 Good 4 U\n1:01:03 Forever More\n\nhttps://x.com 0:00";
        let t = parse_description(d, Some(4000.0)).unwrap();
        assert_eq!(titles(&t), ["Intro", "Someday - Mariah Carey", "Good 4 U", "Forever More"]);
        assert_eq!((t[1].start, t[1].end), (202.0, 448.0));
        assert_eq!(t[3].end, 4000.0);
    }

    #[test]
    fn description_numbered_and_bracketed() {
        let d = "01. [00:00:00] Breathe\n02. [00:02:43] - On the Run\n03. [00:06:15] Time\n04. (00:13:12) The Great Gig in the Sky";
        let t = parse_description(d, Some(1500.0)).unwrap();
        assert_eq!(titles(&t), ["Breathe", "On the Run", "Time", "The Great Gig in the Sky"]);
        assert_eq!(t[3].start, 792.0);
    }

    #[test]
    fn description_time_at_end() {
        let d = "1. Speak to Me 0:00\n2. Breathe 1:13\n3. On the Run - 3:58\n4. Time 7:30";
        let t = parse_description(d, Some(900.0)).unwrap();
        assert_eq!(titles(&t), ["Speak to Me", "Breathe", "On the Run", "Time"]);
        assert_eq!(t[2].start, 238.0);
    }

    #[test]
    fn description_durations() {
        // Lengths, not start times: they add up to the video length.
        let d = "1. Song One (3:45)\n2. Song Two (4:12)\n3. Song Three (2:03)";
        let t = parse_description(d, Some(600.0)).unwrap();
        assert_eq!(titles(&t), ["Song One", "Song Two", "Song Three"]);
        assert_eq!((t[0].start, t[0].end), (0.0, 225.0));
        assert_eq!((t[1].start, t[1].end), (225.0, 477.0));
        assert_eq!((t[2].start, t[2].end), (477.0, 600.0));
    }

    #[test]
    fn description_ranges_and_dash() {
        let d = "00:00 - 04:10 First Song\n04:10 - 08:00 Second Song\n08:00 – 12:00 Third Song";
        let t = parse_description(d, Some(720.0)).unwrap();
        assert_eq!(titles(&t), ["First Song", "Second Song", "Third Song"]);
        assert_eq!(t[1].start, 250.0);
    }

    #[test]
    fn description_not_a_tracklist() {
        assert!(parse_description("Great video\nsee 2:30 for the best part", Some(600.0)).is_none());
        // Times that neither start at 0 nor add up to the length.
        assert!(parse_description("a 5:00\nb 1:00\nc 2:00", Some(3600.0)).is_none());
    }

    #[test]
    fn keeps_numeric_song_names() {
        assert_eq!(clean_track_title("1901 - Phoenix", 79), "1901 - Phoenix");
        assert_eq!(clean_track_title("79. 1901", 79), "1901");
        assert_eq!(clean_track_title(" - 3. Time", 3), "Time");
        assert_eq!(clean_track_title("Track 02 - Money", 2), "Money");
        assert_eq!(clean_track_title("22 Acacia Avenue", 3), "22 Acacia Avenue");
        assert_eq!(clean_track_title("3 Libras", 3), "3 Libras");
        assert_eq!(clean_track_title("#4 Song", 4), "Song");
        assert_eq!(clean_track_title("Track 5 Song", 5), "Song");
    }

    #[test]
    fn video_titles() {
        let p = parse_video_title("Pink Floyd - The Dark Side of the Moon (Full Album)");
        assert_eq!(
            (p.artist.as_deref(), p.album.as_str(), p.year.as_deref()),
            (Some("Pink Floyd"), "The Dark Side of the Moon", None)
        );

        let p = parse_video_title("Massive Attack – Mezzanine [Full Album] 1998");
        assert_eq!(
            (p.artist.as_deref(), p.album.as_str(), p.year.as_deref()),
            (Some("Massive Attack"), "Mezzanine", Some("1998"))
        );

        let p = parse_video_title("Daft Punk - Discovery | Full Album (2001)");
        assert_eq!(
            (p.artist.as_deref(), p.album.as_str(), p.year.as_deref()),
            (Some("Daft Punk"), "Discovery", Some("2001"))
        );

        let p = parse_video_title("Taylor Swift - 1989 (Deluxe Edition) FULL ALBUM");
        assert_eq!(
            (p.artist.as_deref(), p.album.as_str(), p.year.as_deref()),
            (Some("Taylor Swift"), "1989 (Deluxe Edition)", None)
        );

        let p = parse_video_title("Nirvana - Nevermind (1991) [Full Album HQ]");
        assert_eq!(
            (p.artist.as_deref(), p.album.as_str(), p.year.as_deref()),
            (Some("Nirvana"), "Nevermind", Some("1991"))
        );

        let p = parse_video_title("Jay-Z - The Blueprint");
        assert_eq!((p.artist.as_deref(), p.album.as_str()), (Some("Jay-Z"), "The Blueprint"));

        let p = parse_video_title("Random Access Memories (Full Album)");
        assert_eq!((p.artist, p.album.as_str()), (None, "Random Access Memories"));

        let p = parse_video_title("GTA 6 - Flash FM | Full Radio Station (80 Songs)");
        assert_eq!(p.cleaned, "GTA 6 - Flash FM");
    }

    #[test]
    fn track_artist_sides() {
        let mk = |v: &[&str]| -> Vec<Track> {
            v.iter()
                .enumerate()
                .map(|(i, s)| Track { number: i as u32 + 1, title: s.to_string(), artist: None, start: 0.0, end: 1.0 })
                .collect()
        };
        // "Song - Artist" (radio station style).
        let mut t = mk(&[
            "Dvno - Justice",
            "Lean On - Major Lazer / DJ Snake",
            "Houdini - Dua Lipa",
            "Go Easy - Dua Lipa",
            "Heat - Tove Lo / SG Lewis",
        ]);
        assert_eq!(split_track_artists(&mut t, None), 4);
        assert_eq!((t[1].title.as_str(), t[1].artist.as_deref()), ("Lean On", Some("Major Lazer / DJ Snake")));
        // "Artist - Song" with the album artist: artist dropped per track.
        let mut t = mk(&["Nirvana - Breed", "Nirvana - Lithium", "Nirvana - Polly"]);
        assert_eq!(split_track_artists(&mut t, Some("Nirvana")), 1);
        assert_eq!((t[0].title.as_str(), t[0].artist.as_deref()), ("Breed", None));
        // Plain titles stay as they are.
        let mut t = mk(&["Breathe", "Time", "Money - Remastered"]);
        assert_eq!(split_track_artists(&mut t, None), 0);
        assert_eq!(t[2].title, "Money - Remastered");
    }

    #[test]
    fn from_chapters_compilation() {
        let j = json!({
            "title": "GTA 6 - Flash FM | Full Radio Station (80 Songs)",
            "uploader": "GTA 6 Radio", "duration": 700.0,
            "chapters": [
                {"start_time": 0.0, "end_time": 202.0, "title": "Hold On Were Going Home - Drake"},
                {"start_time": 202.0, "end_time": 448.0, "title": "Someday - Mariah Carey"},
                {"start_time": 448.0, "end_time": 635.0, "title": "Lean On - Major Lazer / DJ Snake"},
                {"start_time": 635.0, "end_time": 700.0, "title": "1901 - Phoenix"}
            ]
        });
        let a = album_from_info(&j).unwrap();
        assert!(a.from_chapters);
        assert_eq!(a.album, "GTA 6 - Flash FM");
        assert_eq!(a.artist.as_deref(), Some("Various Artists"));
        assert_eq!((a.tracks[3].title.as_str(), a.tracks[3].artist.as_deref()), ("1901", Some("Phoenix")));
        assert_eq!(track_file_name(&a, &a.tracks[0], "mp3"), "01 - Drake - Hold On Were Going Home.mp3");
        assert_eq!(album_folder_name(&a), "GTA 6 - Flash FM");
    }

    #[test]
    fn from_description_album() {
        let j = json!({
            "title": "Massive Attack – Mezzanine [Full Album] 1998", "uploader": "Some Channel", "duration": 600.0,
            "description": "Tracklist\n00:00 Angel\n06:19 Risingson\n\nFollow us!",
            "chapters": null
        });
        let a = album_from_info(&j).unwrap();
        assert!(!a.from_chapters);
        assert_eq!(
            (a.artist.as_deref(), a.album.as_str(), a.year.as_deref()),
            (Some("Massive Attack"), "Mezzanine", Some("1998"))
        );
        assert_eq!(a.tracks[1].start, 379.0);
        assert_eq!(album_folder_name(&a), "Massive Attack - Mezzanine");
        let args = ffmpeg_track_args(
            Path::new("s.mp3"),
            Path::new("m.txt"),
            Some(Path::new("s.jpg")),
            Path::new("02.mp3"),
            &a.tracks[1],
        );
        assert!(args.windows(2).any(|w| w[0] == "-ss" && w[1] == "379.000"));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "2:v:0"));
        let m = ffmetadata(&a, &a.tracks[1], None);
        assert!(
            m.contains("track=2/2\n")
                || m.contains(
                    "track=2/2
"
                )
        );
        assert!(
            m.contains(
                "date=1998
"
            ) && m.contains(
                "album=Mezzanine
"
            )
        );
        assert_eq!(
            ffmetadata(&a, &Track { title: "a=b;c".into(), ..a.tracks[0].clone() }, None).lines().nth(1),
            Some("title=a\\=b\\;c")
        );
    }

    #[test]
    fn base64_and_picture() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        // Minimal JPEG header: SOI, SOF0 with 16x9.
        let jpg = [0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8, 0, 9, 0, 16, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(jpeg_size(&jpg), Some((16, 9)));
    }

    #[test]
    fn plain_video_is_not_album() {
        assert!(album_from_info(&json!({"title": "Song", "duration": 200.0, "description": "hi"})).is_none());
    }
}
