# Contributing to Glass Tube

Thanks for helping out!

## Reporting a bug

Open an [issue](https://github.com/PonyTrap420/glass-tube/issues/new/choose) with the link that failed,
the error from the Queue ("Copy list" copies it), and the versions shown in the sidebar.

If a site or format stopped working everywhere, update yt-dlp first (Settings, Update yt-dlp).
If it still fails, it's likely a [yt-dlp issue](https://github.com/yt-dlp/yt-dlp/issues).

## Working on the code

```powershell
./scripts/fetch-ffmpeg.ps1   # optional, bundles ffmpeg
./scripts/fetch-ytdlp.ps1    # optional, bundles yt-dlp and QuickJS
cargo run --release
```

On macOS or Linux, `./scripts/fetch-tools.sh macos-arm64` (or `macos-x64`, `linux-x64`) bundles all three.

Before opening a pull request, run:

```powershell
cargo fmt --all
cargo clippy --release -- -D warnings
cargo test --release
```

CI runs the same checks on every pull request.

## Releasing

1. Update the version in `Cargo.toml` and add an entry to `CHANGELOG.md`.
2. Tag the commit: `git tag v0.2.0` and `git push --tags`.
3. The Release workflow builds Windows, macOS and Linux downloads with ffmpeg and yt-dlp bundled and publishes them.
