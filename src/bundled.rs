//! The ffmpeg build embedded in the exe (see build.rs). It is unpacked once
//! into the local app data folder, under a name that changes with its
//! contents, and used from there.

use std::path::PathBuf;

/// The compressed pack. On Windows it is a resource of the exe.
#[cfg(all(bundled_ffmpeg, windows))]
fn pack() -> Result<&'static [u8], String> {
    use windows_sys::Win32::System::LibraryLoader::{FindResourceW, LoadResource, LockResource, SizeofResource};
    let name: Vec<u16> = "FFMPEG_PACK".encode_utf16().chain([0]).collect();
    const RT_RCDATA: *const u16 = 10 as *const u16;
    unsafe {
        let module = std::ptr::null_mut();
        let res = FindResourceW(module, name.as_ptr(), RT_RCDATA);
        if res.is_null() {
            return Err("The bundled ffmpeg is missing from the exe".into());
        }
        let data = LoadResource(module, res);
        let ptr = LockResource(data) as *const u8;
        let len = SizeofResource(module, res) as usize;
        if ptr.is_null() || len == 0 {
            return Err("The bundled ffmpeg could not be read".into());
        }
        // Resources stay mapped for as long as the exe runs.
        Ok(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(all(bundled_ffmpeg, ffmpeg_include_bytes))]
fn pack() -> Result<&'static [u8], String> {
    Ok(include_bytes!(concat!(env!("OUT_DIR"), "/ffmpeg.pack.zst")))
}

/// Whether this build carries its own ffmpeg.
pub const AVAILABLE: bool = cfg!(bundled_ffmpeg);

/// The folder that holds the bundled ffmpeg, unpacking it first if needed.
/// Slow the first time, so call it from a background thread.
#[cfg(bundled_ffmpeg)]
pub fn ffmpeg_dir() -> Result<PathBuf, String> {
    use std::fs;

    let base = dirs::data_local_dir().ok_or("No local app data folder")?.join("ytdl-glass");
    let dir = base.join(format!("ffmpeg-{}", env!("FFMPEG_PACK_ID")));
    let done = dir.join(".complete");
    if done.exists() {
        return Ok(dir);
    }

    let raw = zstd::stream::decode_all(pack()?).map_err(|e| format!("Could not unpack ffmpeg: {e}"))?;
    // Unpack next to the target and rename, so a crash never leaves half a folder.
    let tmp = base.join(format!("ffmpeg-tmp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut i = 0;
    let take = |i: &mut usize, n: usize| -> Result<&[u8], String> {
        let s = raw.get(*i..*i + n).ok_or("The bundled ffmpeg is damaged")?;
        *i += n;
        Ok(s)
    };
    while i < raw.len() {
        let len = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap()) as usize;
        let name = String::from_utf8_lossy(take(&mut i, len)?).into_owned();
        let size = u64::from_le_bytes(take(&mut i, 8)?.try_into().unwrap()) as usize;
        let data = take(&mut i, size)?;
        if name.contains(['/', '\\']) || name.starts_with('.') {
            return Err("The bundled ffmpeg is damaged".into());
        }
        fs::write(tmp.join(&name), data).map_err(|e| e.to_string())?;
    }
    fs::write(tmp.join(".complete"), b"").map_err(|e| e.to_string())?;
    if fs::rename(&tmp, &dir).is_err() {
        // Another instance got there first.
        let _ = fs::remove_dir_all(&tmp);
    }
    if !done.exists() {
        return Err("Could not unpack ffmpeg".into());
    }

    // Older unpacked versions are no longer needed.
    if let Ok(entries) = fs::read_dir(&base) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("ffmpeg-") && e.path() != dir && !n.starts_with("ffmpeg-tmp-") {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(dir)
}

#[cfg(not(bundled_ffmpeg))]
pub fn ffmpeg_dir() -> Result<PathBuf, String> {
    Err("This build has no bundled ffmpeg".into())
}
