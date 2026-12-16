<#
.SYNOPSIS
    Downloads the ffmpeg build that Glass Tube bundles into vendor/ffmpeg.

.DESCRIPTION
    Fetches the win64 GPL shared build from yt-dlp/FFmpeg-Builds and keeps
    ffmpeg.exe, ffprobe.exe, their DLLs and the license. build.rs compresses
    whatever it finds in vendor/ffmpeg into the exe. Without it the app still
    builds and uses the ffmpeg on PATH or the one set in Settings.

.EXAMPLE
    ./scripts/fetch-ffmpeg.ps1
#>
[CmdletBinding()]
param(
    [string]$Url = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl-shared.zip",
    [switch]$Force
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root "vendor/ffmpeg"

if ((Test-Path (Join-Path $dest "ffmpeg.exe")) -and -not $Force) {
    Write-Host "ffmpeg is already in vendor/ffmpeg (use -Force to download it again)."
    return
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("glass-tube-ffmpeg-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $zip = Join-Path $tmp "ffmpeg.zip"
    Write-Host "Downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $zip -UseBasicParsing
    Expand-Archive -Path $zip -DestinationPath $tmp
    $build = Get-ChildItem $tmp -Directory | Select-Object -First 1
    if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
    New-Item -ItemType Directory -Path $dest | Out-Null
    # ffplay is not needed by yt-dlp.
    Get-ChildItem (Join-Path $build.FullName "bin") -File |
        Where-Object { $_.Name -ne "ffplay.exe" } |
        Copy-Item -Destination $dest
    Copy-Item (Join-Path $build.FullName "LICENSE.txt") $dest
    $mb = [math]::Round(((Get-ChildItem $dest | Measure-Object Length -Sum).Sum) / 1MB)
    Write-Host "ffmpeg is in vendor/ffmpeg ($mb MB)."
}
finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
