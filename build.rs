//! Build steps:
//! 1. Render the logo (src/logo.rs) into assets/logo.png and an .ico that
//!    becomes the icon of the exe.
//! 2. Pack everything in vendor/ffmpeg into one zstd-compressed blob that the
//!    app embeds and unpacks on first run. Without that folder the app is
//!    built without ffmpeg and looks for one on PATH instead.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
mod logo {
    include!("src/logo.rs");
}

fn png(size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, size, size);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header().unwrap();
        w.write_image_data(&logo::render(size)).unwrap();
    }
    out
}

/// An .ico whose images are stored as PNG, which Windows reads at every size.
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| png(s)).collect();
    let mut out = Vec::new();
    out.extend(0u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, img) in sizes.iter().zip(&images) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        out.extend([b, b, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend((img.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        out.extend(img);
    }
    out
}

/// Returns the packed file when there is an ffmpeg to bundle.
fn pack_ffmpeg(dir: &Path, out_dir: &Path) -> Option<PathBuf> {
    println!("cargo::rustc-check-cfg=cfg(bundled_ffmpeg)");
    println!("cargo::rerun-if-changed={}", dir.display());
    let Ok(read) = fs::read_dir(dir) else {
        return None;
    };
    let mut files: Vec<PathBuf> = read.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect();
    if !files.iter().any(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe") || n == "ffmpeg")) {
        return None;
    }
    files.sort();

    // A fingerprint of the contents names the folder the app unpacks into,
    // so a new build of ffmpeg never mixes with an old one.
    let mut fingerprint: u64 = 0xcbf29ce484222325;
    let mut raw = Vec::new();
    for f in &files {
        println!("cargo::rerun-if-changed={}", f.display());
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let data = fs::read(f).unwrap();
        for b in name.bytes().chain(data.len().to_le_bytes()) {
            fingerprint = (fingerprint ^ b as u64).wrapping_mul(0x100000001b3);
        }
        for chunk in data.chunks(4096).step_by(64) {
            for &b in chunk.iter().take(64) {
                fingerprint = (fingerprint ^ b as u64).wrapping_mul(0x100000001b3);
            }
        }
        raw.extend((name.len() as u32).to_le_bytes());
        raw.extend(name.as_bytes());
        raw.extend((data.len() as u64).to_le_bytes());
        raw.extend(data);
    }

    let target = out_dir.join("ffmpeg.pack.zst");
    let stamp = out_dir.join("ffmpeg.pack.id");
    let id = format!("{fingerprint:016x}");
    // Compressing takes a while: reuse the last result when nothing changed.
    if fs::read_to_string(&stamp).ok().as_deref() != Some(id.as_str()) || !target.exists() {
        let mut enc = zstd::stream::Encoder::new(fs::File::create(&target).unwrap(), 15).unwrap();
        let threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
        let _ = enc.multithread(threads);
        let _ = enc.long_distance_matching(true);
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
        fs::write(&stamp, &id).unwrap();
    }
    println!("cargo::rustc-cfg=bundled_ffmpeg");
    println!("cargo::rustc-env=FFMPEG_PACK_ID={id}");
    Some(target)
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo::rerun-if-changed=src/logo.rs");
    println!("cargo::rerun-if-changed=build.rs");

    let assets = manifest.join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("logo.png"), png(512)).unwrap();
    let ico_path = out_dir.join("logo.ico");
    fs::write(&ico_path, ico(&[16, 20, 24, 32, 40, 48, 64, 128, 256])).unwrap();

    let pack = pack_ffmpeg(&manifest.join("vendor").join("ffmpeg"), &out_dir);

    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if windows {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico_path.to_str().unwrap());
        res.set("ProductName", "Glass Tube");
        res.set("FileDescription", "Glass Tube - YouTube downloader");
        // The ffmpeg pack goes in as a resource: the linker copies it as is,
        // so the compiler never has to hold 60+ MB of constant data.
        if let Some(pack) = &pack {
            let path = pack.to_string_lossy().replace('\\', "\\\\");
            res.append_rc_content(&format!("FFMPEG_PACK RCDATA \"{path}\"\n"));
        }
        res.compile().unwrap();
    }
    if pack.is_some() && !windows {
        println!("cargo::rustc-cfg=ffmpeg_include_bytes");
    }
    println!("cargo::rustc-check-cfg=cfg(ffmpeg_include_bytes)");
}
