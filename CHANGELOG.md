# Changelog

All notable changes to Glass Tube are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [0.5.0] - 2026-12-17

### Added
- The macOS and Linux downloads have yt-dlp, ffmpeg and QuickJS built in, like the Windows one, so nothing has to be installed first.

## [0.4.0] - 2026-12-17

### Added
- macOS builds: a universal app for Apple Silicon and Intel Macs.
- Linux builds: an x64 archive with an install script and app menu entry.
- CI builds and tests on Windows, macOS and Linux.

### Changed
- On macOS and Linux the app uses the system's title bar.

## [0.3.0] - 2026-12-17

### Changed
- Fetching is near-instant: a single YouTube video takes about 0.5 s instead of about 4 s. Its page is read
  directly instead of running yt-dlp.
- Playlists and channels use a yt-dlp kept running in the background, when yt-dlp is installed
  through Python. It skips the format list (about 1 s).
- Long lists show their first 100 videos at once while the rest load (a 1,700-video channel:
  1.2 s instead of 18 s).
- When a plain yt-dlp run is used, it also skips the format list.
- Links fetch on their own after pasting or typing, and fetching a link again is instant.

## [0.2.0] - 2026-12-17

### Added
- yt-dlp is built into the exe, like ffmpeg, so it no longer has to be installed. "Update yt-dlp" updates the built-in copy.
- QuickJS comes with it, so yt-dlp can solve YouTube's JavaScript challenges without deno or node.

### Changed
- YouTube's "Sign in to confirm you're not a bot" error now says plainly that no sign-in is needed, and errors no longer suggest passing browser cookies.

## [0.1.0] - 2026-12-16

First release.

### Added
- Download videos (mp4, mkv, webm, up to 4K) and audio (mp3, m4a, opus, flac, wav).
- Playlists and channels, with per-item selection, range and length filters.
- A box for pasting many links at once.
- Full-album videos split into one tagged file per song, from chapters or the description.
- Music tags (title, artist, album, album artist, track, year, genre) and square cover art.
- Audio bitrate and audio language choices.
- Skip already downloaded songs, using a download archive.
- A queue with up to 8 parallel downloads, progress, speed and time left.
- A copyable summary of failed downloads, and "open the folder when done".
- File-name presets, plus custom yt-dlp templates.
- SponsorBlock, embedded subtitles and thumbnails.
- yt-dlp update check and one-click update.
- ffmpeg built into the exe.
- Custom glass title bar, logo and dark/light mode.

[0.4.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.4.0
[0.5.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.5.0
[0.4.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.4.0
[0.3.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.3.0
[0.2.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.2.0
[0.1.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.1.0
