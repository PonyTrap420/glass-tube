//! The tools embedded in the exe (see build.rs): ffmpeg, and yt-dlp with a
//! small JavaScript engine for YouTube's challenges. Each is unpacked once
//! into the local app data folder, under a name that changes with its
//! contents, and used from there.

use std::path::PathBuf;

/// The compressed pack named `name`. On Windows it is a resource of the exe.
#[cfg(all(windows, any(bundled_ffmpeg, bundled_ytdlp)))]
fn resource(name: &str, label: &str) -> Result<&'static [u8], String> {
    use windows_sys::Win32::System::LibraryLoader::{FindResourceW, LoadResource, LockResource, SizeofResource};
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    const RT_RCDATA: *const u16 = 10 as *const u16;
    unsafe {
        let module = std::ptr::null_mut();
        let res = FindResourceW(module, name.as_ptr(), RT_RCDATA);
        if res.is_null() {
            return Err(format!("The bundled {label} is missing from the exe"));
        }
        let data = LoadResource(module, res);
        let ptr = LockResource(data) as *const u8;
        let len = SizeofResource(module, res) as usize;
        if ptr.is_null() || len == 0 {
            return Err(format!("The bundled {label} could not be read"));
        }
        // Resources stay mapped for as long as the exe runs.
        Ok(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(all(bundled_ffmpeg, windows))]
fn ffmpeg_pack() -> Result<&'static [u8], String> {
    resource("FFMPEG_PACK", "ffmpeg")
}

#[cfg(all(bundled_ffmpeg, ffmpeg_include_bytes))]
fn ffmpeg_pack() -> Result<&'static [u8], String> {
    Ok(include_bytes!(concat!(env!("OUT_DIR"), "/ffmpeg.pack.zst")))
}

#[cfg(all(bundled_ytdlp, windows))]
fn ytdlp_pack() -> Result<&'static [u8], String> {
    resource("YTDLP_PACK", "yt-dlp")
}

#[cfg(all(bundled_ytdlp, ytdlp_include_bytes))]
fn ytdlp_pack() -> Result<&'static [u8], String> {
    Ok(include_bytes!(concat!(env!("OUT_DIR"), "/ytdlp.pack.zst")))
}

/// Whether this build carries its own ffmpeg.
pub const AVAILABLE: bool = cfg!(bundled_ffmpeg);

/// Whether this build carries its own yt-dlp.
pub const YTDLP_AVAILABLE: bool = cfg!(bundled_ytdlp);

/// The folder that holds the bundled ffmpeg, unpacking it first if needed.
/// Slow the first time, so call it from a background thread.
#[cfg(bundled_ffmpeg)]
pub fn ffmpeg_dir() -> Result<PathBuf, String> {
    unpack("ffmpeg", "ffmpeg", env!("FFMPEG_PACK_ID"), ffmpeg_pack)
}

#[cfg(not(bundled_ffmpeg))]
pub fn ffmpeg_dir() -> Result<PathBuf, String> {
    Err("This build has no bundled ffmpeg".into())
}

/// The folder that holds the bundled yt-dlp (and the JavaScript engine that
/// comes with it), unpacking it first if needed. Slow the first time, so call
/// it from a background thread. "Update yt-dlp" replaces the exe in this
/// folder, so an update lasts until a new build of the app brings a new pack.
#[cfg(bundled_ytdlp)]
pub fn ytdlp_dir() -> Result<PathBuf, String> {
    unpack("ytdlp", "yt-dlp", env!("YTDLP_PACK_ID"), ytdlp_pack)
}

#[cfg(not(bundled_ytdlp))]
pub fn ytdlp_dir() -> Result<PathBuf, String> {
    Err("This build has no bundled yt-dlp".into())
}

/// Unpacks a pack into `<local app data>/ytdl-glass/<name>-<id>` unless that
/// folder is already complete, and removes older versions of it.
#[cfg(any(bundled_ffmpeg, bundled_ytdlp))]
fn unpack(name: &str, label: &str, id: &str, pack: fn() -> Result<&'static [u8], String>) -> Result<PathBuf, String> {
    let base = dirs::data_local_dir().ok_or("No local app data folder")?.join("ytdl-glass");
    unpack_into(&base, name, label, id, pack)
}

/// Decompresses a pack. build.rs packs with a window of up to 256 MB, more
/// than zstd allows by default when decompressing.
#[cfg(any(test, bundled_ffmpeg, bundled_ytdlp))]
fn decompress(pack: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut d = zstd::stream::Decoder::new(pack)?;
    d.window_log_max(28)?;
    let mut out = Vec::new();
    d.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(any(test, bundled_ffmpeg, bundled_ytdlp))]
fn unpack_into(
    base: &std::path::Path,
    name: &str,
    label: &str,
    id: &str,
    pack: impl FnOnce() -> Result<&'static [u8], String>,
) -> Result<PathBuf, String> {
    use std::fs;

    let dir = base.join(format!("{name}-{id}"));
    let done = dir.join(".complete");
    if done.exists() {
        return Ok(dir);
    }

    let raw = decompress(pack()?).map_err(|e| format!("Could not unpack {label}: {e}"))?;
    let damaged = || format!("The bundled {label} is damaged");
    // Unpack next to the target and rename, so a crash never leaves half a folder.
    let tmp = base.join(format!("{name}-tmp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut i = 0;
    let take = |i: &mut usize, n: usize| -> Result<&[u8], String> {
        let s = raw.get(*i..*i + n).ok_or_else(damaged)?;
        *i += n;
        Ok(s)
    };
    while i < raw.len() {
        let len = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap()) as usize;
        let file = String::from_utf8_lossy(take(&mut i, len)?).into_owned();
        let size = u64::from_le_bytes(take(&mut i, 8)?.try_into().unwrap()) as usize;
        let data = take(&mut i, size)?;
        if file.contains(['/', '\\']) || file.starts_with('.') {
            let _ = fs::remove_dir_all(&tmp);
            return Err(damaged());
        }
        fs::write(tmp.join(&file), data).map_err(|e| e.to_string())?;
        // On macOS and Linux the programs need to be executable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.join(&file), fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
    }
    fs::write(tmp.join(".complete"), b"").map_err(|e| e.to_string())?;
    if fs::rename(&tmp, &dir).is_err() {
        // Another instance got there first.
        let _ = fs::remove_dir_all(&tmp);
    }
    if !done.exists() {
        return Err(format!("Could not unpack {label}"));
    }

    // Older unpacked versions are no longer needed.
    let prefix = format!("{name}-");
    let tmp_prefix = format!("{name}-tmp-");
    if let Ok(entries) = fs::read_dir(base) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&prefix) && e.path() != dir && !n.starts_with(&tmp_prefix) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_of(files: &[(&str, &[u8])]) -> &'static [u8] {
        let mut raw = Vec::new();
        for (name, data) in files {
            raw.extend((name.len() as u32).to_le_bytes());
            raw.extend(name.as_bytes());
            raw.extend((data.len() as u64).to_le_bytes());
            raw.extend(*data);
        }
        Box::leak(zstd::stream::encode_all(&raw[..], 3).unwrap().into_boxed_slice())
    }

    fn temp_base(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("glass-tube-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn unpacks_once_and_keeps_other_tools() {
        let base = temp_base("unpack");
        std::fs::create_dir_all(base.join("ffmpeg-old")).unwrap();
        std::fs::create_dir_all(base.join("ytdlp-old")).unwrap();

        let pack = pack_of(&[("yt-dlp.exe", b"exe"), ("qjs.exe", b"js")]);
        let dir = unpack_into(&base, "ytdlp", "yt-dlp", "abc", || Ok(pack)).unwrap();
        assert_eq!(std::fs::read(dir.join("yt-dlp.exe")).unwrap(), b"exe");
        assert_eq!(std::fs::read(dir.join("qjs.exe")).unwrap(), b"js");
        // The older yt-dlp goes; ffmpeg's folder belongs to another tool and stays.
        assert!(!base.join("ytdlp-old").exists());
        assert!(base.join("ffmpeg-old").exists());

        // A second call uses the folder as it is, so an in-place update lasts.
        std::fs::write(dir.join("yt-dlp.exe"), b"updated").unwrap();
        let again = unpack_into(&base, "ytdlp", "yt-dlp", "abc", || Err("not read".into())).unwrap();
        assert_eq!(std::fs::read(again.join("yt-dlp.exe")).unwrap(), b"updated");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn unpacked_programs_can_run() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("exec");
        let pack = pack_of(&[("yt-dlp", b"#!/bin/sh\n")]);
        let dir = unpack_into(&base, "ytdlp", "yt-dlp", "abc", || Ok(pack)).unwrap();
        let mode = std::fs::metadata(dir.join("yt-dlp")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn reads_packs_with_a_large_window() {
        use std::io::Write;
        // Packed the way build.rs packs, without a known size, so the frame
        // asks for the whole 256 MB window.
        let mut enc = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
        enc.long_distance_matching(true).unwrap();
        enc.window_log(28).unwrap();
        enc.write_all(b"ffmpeg").unwrap();
        let packed = enc.finish().unwrap();
        assert!(zstd::stream::decode_all(&packed[..]).is_err());
        assert_eq!(decompress(&packed).unwrap(), b"ffmpeg");
    }

    #[test]
    fn refuses_paths_in_names() {
        let base = temp_base("bad");
        let pack = pack_of(&[("../evil.exe", b"x")]);
        assert!(unpack_into(&base, "ytdlp", "yt-dlp", "abc", || Ok(pack)).is_err());
        assert!(!base.parent().unwrap().join("evil.exe").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
