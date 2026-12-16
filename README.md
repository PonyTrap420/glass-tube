<div align="center">

<img src="assets/logo.png" width="112" alt="Glass Tube logo">

# Glass Tube

**A fast YouTube video, audio and playlist downloader for Windows, with a Liquid Glass interface.**

Built in Rust on [rust-glass](https://crates.io/crates/rust-glass) and [yt-dlp](https://github.com/yt-dlp/yt-dlp), with ffmpeg built in.

[![CI](https://github.com/PonyTrap420/glass-tube/actions/workflows/ci.yml/badge.svg)](https://github.com/PonyTrap420/glass-tube/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/PonyTrap420/glass-tube?color=e0245e)](https://github.com/PonyTrap420/glass-tube/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-8b5cf6)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d4)

[**Download**](https://github.com/PonyTrap420/glass-tube/releases/latest) · [Features](#features) · [Build from source](#build-from-source) · [FAQ](#faq)

<img src="docs/screenshot.png" width="820" alt="Glass Tube's download page">

</div>

## Features

**Download anything**
- Single videos, whole playlists and channels, or a list of many links at once
- Video as **mp4, mkv or webm**, from 360p up to 4K
- Audio as **mp3, m4a, opus, flac or wav**, with a bitrate choice (128 to 320 kbps)
- Pick the audio language on videos that have several

**Built for music**
- Real tags on every song: title, artist, album, album artist, track number, year and genre
- Square cover art cut from the thumbnail
- Cleans titles: "(Official Video)", "[HD]", "(Lyrics)" and " - Topic" are removed, and "Artist - Title" is split
- **Full-album videos**: a 2-hour album or radio-station video is cut into one tagged file per song, from its chapters or the track list in its description. Pick the songs you want, and edit the album, artist and year.

**Big playlists made easy**
- Select songs one by one, by range (items 20 to 80), or by length (under 4 minutes, over 30 minutes)
- **Skip downloaded**: run a playlist again and only new songs are fetched
- Each playlist can go into a folder of its own

**A queue that keeps you informed**
- Up to 8 downloads at once, with progress, speed and time left
- Cancel, retry, remove, and show the file in Explorer
- A summary of failed downloads you can copy in one click
- Optionally open the folder when everything is done

**Polished**
- A custom glass title bar that keeps Aero Snap, resizing and Windows 11's rounded corners
- File-name presets: "Title", "Artist - Title", "Track - Title" and more, or your own template
- SponsorBlock: cut sponsor segments out
- Embedded subtitles for videos
- Checks for yt-dlp updates and updates it in one click
- Dark and light mode

## Install

1. Download **GlassTube.exe** from the [latest release](https://github.com/PonyTrap420/glass-tube/releases/latest).
2. Install yt-dlp, if you don't have it yet:
   ```powershell
   winget install yt-dlp.yt-dlp
   ```
3. Run GlassTube.exe. ffmpeg is built in, so nothing else is needed.

> [!TIP]
> YouTube now hides most formats from tools that can't solve its JavaScript challenge. For the best quality, install a JavaScript runtime ([Node.js](https://nodejs.org) or [Deno](https://deno.com)) and yt-dlp's solver with `pip install -U yt-dlp-ejs`, or turn on **YouTube challenge solver** in Settings.

## Build from source

You need [Rust](https://rustup.rs) (stable) and a GPU with DirectX 12 or Vulkan.

```powershell
git clone https://github.com/PonyTrap420/glass-tube
cd glass-tube
./scripts/fetch-ffmpeg.ps1   # optional: bundles ffmpeg into the exe
cargo run --release
```

Without `fetch-ffmpeg.ps1`, the app uses the ffmpeg on your PATH, or the one set in Settings.

## How it works

| Part | What it does |
| --- | --- |
| [`src/main.rs`](src/main.rs) | The interface: Download, Queue and Settings pages |
| [`src/ytdlp.rs`](src/ytdlp.rs) | Runs yt-dlp, reads its progress, and builds its arguments |
| [`src/chapters.rs`](src/chapters.rs) | Finds the songs in a full-album video and cuts them with ffmpeg |
| [`src/chrome.rs`](src/chrome.rs) | The custom title bar (Win32) |
| [`src/bundled.rs`](src/bundled.rs) | Unpacks the built-in ffmpeg on first run |
| [`src/logo.rs`](src/logo.rs) | Draws the logo in code, for the window, taskbar and exe icon |
| [`build.rs`](build.rs) | Makes the icon and packs `vendor/ffmpeg` into the exe with zstd |

Settings are saved in `%APPDATA%\ytdl-glass\settings.json`. The built-in ffmpeg unpacks to `%LOCALAPPDATA%\ytdl-glass`.

## FAQ

**A download fails with "Requested format is not available".**
YouTube is hiding formats. Update yt-dlp (Settings, Update yt-dlp), then set up the challenge solver as described in the [tip above](#install).

**Why rust-glass and not egui?**
rust-glass has an egui-like API, but its glass needs to see what's drawn beneath it, and egui draws everything in one pass. The two can't be combined yet, so Glass Tube uses rust-glass directly.

**Does it work on macOS or Linux?**
The code builds there, but it's developed and tested on Windows. The custom title bar is Windows-only.

## Contributing

Bug reports and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Glass Tube is released under the [MIT License](LICENSE).

Release builds include ffmpeg from [yt-dlp/FFmpeg-Builds](https://github.com/yt-dlp/FFmpeg-Builds), which is licensed under the GPL. Its license ships next to the exe in the release zip.

> [!NOTE]
> Only download content you own or have permission to download, and follow YouTube's Terms of Service and the copyright laws of your country. Glass Tube is not affiliated with YouTube or Google.
