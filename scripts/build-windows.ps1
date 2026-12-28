# Builds a single self-contained Windows release executable with embedded static GPL FFmpeg/ffprobe.
# Downloads a pinned, versioned FFmpeg release archive, verifies its SHA-256, extracts ffmpeg.exe,
# ffprobe.exe, and LICENSE into ffmpeg-bin\ (gitignored), then runs:
#   cargo build --release --features bundled-ffmpeg

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Pinned FFmpeg release (permanent GitHub release tag, not a rotating nightly URL).
$FfmpegVersion   = '9.1'
$FfmpegZipName   = "ffmpeg-$FfmpegVersion-essentials_build.zip"
$FfmpegZipUrl    = "https://github.com/GyanD/codexffmpeg/releases/download/$FfmpegVersion/$FfmpegZipName"
$FfmpegZipSha256 = 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd'
$FfmpegSourceUrl = 'https://github.com/FFmpeg/FFmpeg/commit/74e4393595'

$RepoRoot  = Split-Path -Parent $PSScriptRoot
$BundleDir = Join-Path $RepoRoot 'ffmpeg-bin'
$CacheDir  = Join-Path $BundleDir '.cache'
$ZipPath   = Join-Path $CacheDir $FfmpegZipName

function Test-Sha256 {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$ExpectedHex
    )
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $false
    }
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    return ($actual -eq $ExpectedHex.ToLowerInvariant())
}

New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null
New-Item -ItemType Directory -Path $CacheDir -Force | Out-Null

# Download archive if missing or hash does not match.
if (Test-Sha256 -Path $ZipPath -ExpectedHex $FfmpegZipSha256) {
    Write-Host "Using verified cached archive: $ZipPath"
} else {
    if (Test-Path -LiteralPath $ZipPath) {
        Write-Warning "Cached archive failed SHA-256 verification; re-downloading."
        Remove-Item -LiteralPath $ZipPath -Force
    }

    $TmpZip = "$ZipPath.tmp.$PID"
    if (Test-Path -LiteralPath $TmpZip) {
        Remove-Item -LiteralPath $TmpZip -Force
    }

    Write-Host "Downloading FFmpeg $FfmpegVersion from $FfmpegZipUrl ..."
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.ServicePointManager]::SecurityProtocol
    $prevProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        Invoke-WebRequest -Uri $FfmpegZipUrl -OutFile $TmpZip -UseBasicParsing
    } finally {
        $ProgressPreference = $prevProgress
    }

    $actualHash = (Get-FileHash -LiteralPath $TmpZip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $FfmpegZipSha256.ToLowerInvariant()) {
        Remove-Item -LiteralPath $TmpZip -Force -ErrorAction SilentlyContinue
        throw "SHA-256 mismatch for $FfmpegZipName. Expected $FfmpegZipSha256, got $actualHash."
    }

    Move-Item -LiteralPath $TmpZip -Destination $ZipPath -Force
    Write-Host "Verified SHA-256: $actualHash"
}

# Extract ffmpeg.exe, ffprobe.exe, and LICENSE from the zip directly into ffmpeg-bin\.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
try {
    $Targets = @{
        'bin/ffmpeg.exe'  = 'ffmpeg.exe'
        'bin/ffprobe.exe' = 'ffprobe.exe'
        'LICENSE'         = 'LICENSE'
    }

    $Found = @{}
    foreach ($Entry in $Archive.Entries) {
        $Normalized = $Entry.FullName -replace '\\', '/'
        foreach ($Suffix in $Targets.Keys) {
            if ($Normalized.EndsWith("/$Suffix", [System.StringComparison]::OrdinalIgnoreCase) -or
                $Normalized.Equals($Suffix, [System.StringComparison]::OrdinalIgnoreCase)) {
                $OutName = $Targets[$Suffix]
                $OutPath = Join-Path $BundleDir $OutName
                $TmpOut  = "$OutPath.tmp.$PID"
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($Entry, $TmpOut, $true)
                Move-Item -LiteralPath $TmpOut -Destination $OutPath -Force
                $Found[$Suffix] = $OutPath
                Write-Host "Extracted $OutName ($($Entry.Length) bytes)"
            }
        }
    }

    foreach ($Suffix in $Targets.Keys) {
        if (-not $Found.ContainsKey($Suffix)) {
            throw "Required entry '$Suffix' not found inside $FfmpegZipName."
        }
    }
} finally {
    $Archive.Dispose()
}

# Confirm required encoders are present in the downloaded static GPL build.
$FfmpegExe = Join-Path $BundleDir 'ffmpeg.exe'
$EncodersText = (& $FfmpegExe -hide_banner -encoders 2>&1) -join "`n"
if ($LASTEXITCODE -ne 0) {
    throw "Failed to run $FfmpegExe -encoders (exit code $LASTEXITCODE)."
}
foreach ($Required in @('libx264', 'libx265', 'h264_nvenc', 'hevc_nvenc')) {
    if ($EncodersText -notmatch "\b$Required\b") {
        throw "Downloaded FFmpeg build is missing required encoder '$Required'."
    }
}
Write-Host "Verified required encoders: libx264, libx265, h264_nvenc, hevc_nvenc"

# Build the self-contained release binary.
Push-Location $RepoRoot
try {
    $env:FFMPEG_BUNDLE_DIR = $BundleDir
    $env:FFMPEG_SOURCE_URL = $FfmpegSourceUrl
    $env:FFMPEG_BUILD_URL  = $FfmpegZipUrl

    Write-Host "Running: cargo build --release --features bundled-ffmpeg"
    & cargo build --release --features bundled-ffmpeg
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE."
    }
} finally {
    Pop-Location
}

$ExePath = Join-Path $RepoRoot 'target\release\rust-encoder.exe'
if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "Expected release executable not found at $ExePath."
}

$ExeItem = Get-Item -LiteralPath $ExePath
$SizeMiB = [math]::Round($ExeItem.Length / 1MB, 2)
Write-Host ""
Write-Host "Build succeeded!"
Write-Host "Executable: $ExePath"
Write-Host "Size:       $($ExeItem.Length) bytes ($SizeMiB MiB)"
