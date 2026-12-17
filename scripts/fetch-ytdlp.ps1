<#
.SYNOPSIS
    Downloads the yt-dlp and QuickJS builds that Glass Tube bundles into vendor/yt-dlp.

.DESCRIPTION
    Fetches the newest yt-dlp.exe from yt-dlp's GitHub releases and checks it
    against the release's SHA2-256SUMS, then fetches QuickJS-ng's qjs.exe, a
    small JavaScript engine that yt-dlp uses to solve YouTube's challenges
    when deno or node isn't installed. Both licenses are kept next to them.
    build.rs compresses whatever it finds in vendor/yt-dlp into the exe.
    Without it the app still builds and uses the yt-dlp on PATH or the one set
    in Settings.

.EXAMPLE
    ./scripts/fetch-ytdlp.ps1
#>
[CmdletBinding()]
param(
    [string]$YtDlpUrl = "https://github.com/yt-dlp/yt-dlp/releases/latest/download",
    [string]$QuickJsVersion = "v0.18.0",
    # The SHA-256 of qjs-windows-x86_64.exe for $QuickJsVersion. QuickJS-ng
    # publishes no checksum file, so it is pinned here.
    [string]$QuickJsSha256 = "ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7",
    [switch]$Force
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root "vendor/yt-dlp"

if ((Test-Path (Join-Path $dest "yt-dlp.exe")) -and (Test-Path (Join-Path $dest "qjs.exe")) -and -not $Force) {
    Write-Host "yt-dlp is already in vendor/yt-dlp (use -Force to download it again)."
    return
}

function Assert-Hash([string]$Path, [string]$Expected) {
    $actual = (Get-FileHash $Path -Algorithm SHA256).Hash.ToLower()
    if ($actual -ne $Expected.ToLower()) {
        throw "Checksum mismatch for $(Split-Path -Leaf $Path): expected $Expected, got $actual"
    }
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("glass-tube-ytdlp-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $exe = Join-Path $tmp "yt-dlp.exe"
    $sums = Join-Path $tmp "SHA2-256SUMS"
    Write-Host "Downloading $YtDlpUrl/yt-dlp.exe"
    Invoke-WebRequest -Uri "$YtDlpUrl/yt-dlp.exe" -OutFile $exe -UseBasicParsing
    Invoke-WebRequest -Uri "$YtDlpUrl/SHA2-256SUMS" -OutFile $sums -UseBasicParsing
    $line = Get-Content $sums | Where-Object { $_ -match '^([0-9a-fA-F]{64})\s+\*?yt-dlp\.exe$' } | Select-Object -First 1
    if (-not $line) { throw "yt-dlp.exe is not listed in SHA2-256SUMS" }
    Assert-Hash $exe ($line -split '\s+')[0]

    $qjs = Join-Path $tmp "qjs.exe"
    $qjsUrl = "https://github.com/quickjs-ng/quickjs/releases/download/$QuickJsVersion/qjs-windows-x86_64.exe"
    Write-Host "Downloading $qjsUrl"
    Invoke-WebRequest -Uri $qjsUrl -OutFile $qjs -UseBasicParsing
    Assert-Hash $qjs $QuickJsSha256

    if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
    New-Item -ItemType Directory -Path $dest | Out-Null
    Copy-Item $exe, $qjs -Destination $dest
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/yt-dlp/yt-dlp/master/LICENSE" `
        -OutFile (Join-Path $dest "YT-DLP-LICENSE.txt") -UseBasicParsing
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/quickjs-ng/quickjs/$QuickJsVersion/LICENSE" `
        -OutFile (Join-Path $dest "QUICKJS-LICENSE.txt") -UseBasicParsing
    $mb = [math]::Round(((Get-ChildItem $dest | Measure-Object Length -Sum).Sum) / 1MB)
    Write-Host "yt-dlp and QuickJS are in vendor/yt-dlp ($mb MB)."
}
finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
