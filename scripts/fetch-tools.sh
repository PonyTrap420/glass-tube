#!/usr/bin/env bash
# Downloads the ffmpeg, yt-dlp and QuickJS builds that Glass Tube bundles on
# macOS and Linux, into vendor/ffmpeg and vendor/yt-dlp. build.rs compresses
# whatever it finds there into the app. Windows uses fetch-ffmpeg.ps1 and
# fetch-ytdlp.ps1 instead.
#
#   ./scripts/fetch-tools.sh linux-x64
#   ./scripts/fetch-tools.sh macos-arm64
#   ./scripts/fetch-tools.sh macos-x64
#
# Each download is checked against a published checksum, or against a hash
# pinned below where the project publishes none. Without these folders the app
# still builds, and uses the yt-dlp and ffmpeg on PATH or set in Settings.
set -euo pipefail

platform="${1:-}"
root="$(cd "$(dirname "$0")/.." && pwd)"

YTDLP_URL="https://github.com/yt-dlp/yt-dlp/releases/latest/download"
QUICKJS_VERSION="v0.18.0"
# yt-dlp/FFmpeg-Builds, the builds yt-dlp recommends; it publishes checksums.
FFMPEG_LINUX_URL="https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest"
# Static macOS builds as packaged by the ffmpeg-static project. It publishes
# no checksums, so the files are pinned.
FFMPEG_MACOS_URL="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1"

case "$platform" in
  linux-x64)
    ytdlp_asset=yt-dlp_linux
    qjs_asset=qjs-linux-x86_64
    qjs_sha=85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d
    ;;
  macos-arm64)
    ytdlp_asset=yt-dlp_macos
    qjs_asset=qjs-darwin-arm64
    qjs_sha=91fe89916d3b0a6c01c4dc8382a99c3c1fd91ecfc214aa81ca051902bcce590d
    ff_arch=darwin-arm64
    ffmpeg_sha=8923876afa8db5585022d7860ec7e589af192f441c56793971276d450ed3bbfa
    ffprobe_sha=d986a8ec7b030899fe66a8a288ed809a3543338705a3ce178cfb85869c5d80be
    license_sha=cb48bf09a11f5fb576cddb0431c8f5ed0a60157a9ec942adffc13907cbe083f2
    ;;
  macos-x64)
    ytdlp_asset=yt-dlp_macos
    qjs_asset=qjs-darwin-x86_64
    qjs_sha=fa2c5dc78095daff566b32fab995ced12927875253b84216b91b834af2ef2b74
    ff_arch=darwin-x64
    ffmpeg_sha=929b375c1182d956c51f7ac25e0b2b0411fb01f6f407aa15c9758efeb4242106
    ffprobe_sha=d4da574d6e2e197bd259b47d69cf262df9e312af24ad960444f6d806d3d4c186
    license_sha=2e1d16c72fd74e12063776371da757322f8b77589386532f4fd8634bde7de1af
    ;;
  *)
    echo "usage: $0 linux-x64|macos-arm64|macos-x64" >&2
    exit 2
    ;;
esac

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

check() {
  local actual
  actual="$(sha256 "$1")"
  if [ "$actual" != "$2" ]; then
    echo "Checksum mismatch for $(basename "$1"): expected $2, got $actual" >&2
    exit 1
  fi
}

get() {
  echo "Downloading $1"
  curl -fsSL --retry 3 -o "$2" "$1"
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# yt-dlp, checked against the release's SHA2-256SUMS.
get "$YTDLP_URL/$ytdlp_asset" "$tmp/yt-dlp"
get "$YTDLP_URL/SHA2-256SUMS" "$tmp/SHA2-256SUMS"
sum="$(awk -v a="$ytdlp_asset" '$2 == a || $2 == "*"a { print $1; exit }' "$tmp/SHA2-256SUMS")"
[ -n "$sum" ] || { echo "$ytdlp_asset is not listed in SHA2-256SUMS" >&2; exit 1; }
check "$tmp/yt-dlp" "$sum"

# QuickJS, pinned.
get "https://github.com/quickjs-ng/quickjs/releases/download/$QUICKJS_VERSION/$qjs_asset" "$tmp/qjs"
check "$tmp/qjs" "$qjs_sha"

mkdir -p "$tmp/ff"
if [ "$platform" = linux-x64 ]; then
  name=ffmpeg-master-latest-linux64-gpl
  get "$FFMPEG_LINUX_URL/$name.tar.xz" "$tmp/$name.tar.xz"
  get "$FFMPEG_LINUX_URL/checksums.sha256" "$tmp/checksums.sha256"
  sum="$(awk -v a="$name.tar.xz" '$2 == a { print $1; exit }' "$tmp/checksums.sha256")"
  [ -n "$sum" ] || { echo "$name.tar.xz is not listed in checksums.sha256" >&2; exit 1; }
  check "$tmp/$name.tar.xz" "$sum"
  # ffplay is not needed by yt-dlp.
  tar -xJf "$tmp/$name.tar.xz" -C "$tmp" "$name/bin/ffmpeg" "$name/bin/ffprobe" "$name/LICENSE.txt"
  mv "$tmp/$name/bin/ffmpeg" "$tmp/$name/bin/ffprobe" "$tmp/$name/LICENSE.txt" "$tmp/ff/"
else
  for tool in ffmpeg ffprobe; do
    get "$FFMPEG_MACOS_URL/$tool-$ff_arch.gz" "$tmp/$tool.gz"
    sha_var="${tool}_sha"
    check "$tmp/$tool.gz" "${!sha_var}"
    gunzip -c "$tmp/$tool.gz" > "$tmp/ff/$tool"
  done
  get "$FFMPEG_MACOS_URL/$ff_arch.LICENSE" "$tmp/ff/LICENSE.txt"
  check "$tmp/ff/LICENSE.txt" "$license_sha"
fi

rm -rf "$root/vendor/ffmpeg" "$root/vendor/yt-dlp"
mkdir -p "$root/vendor/ffmpeg" "$root/vendor/yt-dlp"
cp "$tmp/ff/"* "$root/vendor/ffmpeg/"
cp "$tmp/yt-dlp" "$tmp/qjs" "$root/vendor/yt-dlp/"
get "https://raw.githubusercontent.com/yt-dlp/yt-dlp/master/LICENSE" "$root/vendor/yt-dlp/YT-DLP-LICENSE.txt"
get "https://raw.githubusercontent.com/quickjs-ng/quickjs/$QUICKJS_VERSION/LICENSE" "$root/vendor/yt-dlp/QUICKJS-LICENSE.txt"
chmod 755 "$root/vendor/ffmpeg/ffmpeg" "$root/vendor/ffmpeg/ffprobe" "$root/vendor/yt-dlp/yt-dlp" "$root/vendor/yt-dlp/qjs"
echo "ffmpeg, yt-dlp and QuickJS for $platform are in vendor/ ($(du -sm "$root/vendor" | cut -f1) MB)."
