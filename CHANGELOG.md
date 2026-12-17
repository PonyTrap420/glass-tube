# Changelog

All notable changes to Glass Tube are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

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

[0.2.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.2.0
[0.1.0]: https://github.com/PonyTrap420/glass-tube/releases/tag/v0.1.0
