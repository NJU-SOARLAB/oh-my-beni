<#
.SYNOPSIS
    One-command build and portable Windows bundle script for OhMyBeni.
.DESCRIPTION
    Builds TypeScript packages + React/Three.js Dashboard, compiles Rust release binaries
    (OhMyBeni.exe WebView2 desktop app, beni-daemon.exe, beni-ros2-bridge.exe), and stages
    a self-contained portable folder under dist-windows\OhMyBeni\.
#>
param(
    [switch]$DebugBuild,
    [switch]$SkipFrontend,
    [string]$OpenSslDir = $env:OPENSSL_DIR
)

$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Set-Location $RepoRoot

# Auto-locate Rust from CARGO_HOME or standard user profile
$cargoBin = if ($env:CARGO_HOME) { Join-Path $env:CARGO_HOME "bin" } else { Join-Path $env:USERPROFILE ".cargo\bin" }
if (Test-Path $cargoBin) {
    $env:Path = "$cargoBin;$env:Path"
}

# Auto-locate OpenSSL 3 (active Conda env, standard install, or explicit OPENSSL_DIR)
if (-not $OpenSslDir) {
    $sslCandidates = @()
    if ($env:CONDA_PREFIX) {
        $sslCandidates += (Join-Path $env:CONDA_PREFIX "Library")
    }
    $sslCandidates += @("C:\Program Files\OpenSSL-Win64", "C:\vcpkg\installed\x64-windows")
    foreach ($cand in $sslCandidates) {
        if ($cand -and (Test-Path (Join-Path $cand "include\openssl\ssl.h"))) {
            $OpenSslDir = $cand
            break
        }
    }
}
if (-not $OpenSslDir) {
    throw "OpenSSL 3 not found. Pass -OpenSslDir <path> or set OPENSSL_DIR."
}

$env:OPENSSL_DIR = $OpenSslDir
$env:OPENSSL_LIB_DIR = Join-Path $OpenSslDir "lib"
$env:OPENSSL_INCLUDE_DIR = Join-Path $OpenSslDir "include"
$env:OPENSSL_NO_VENDOR = "1"
$sslBinDir = Join-Path $OpenSslDir "bin"
if (Test-Path $sslBinDir) {
    $env:Path = "$sslBinDir;$env:Path"
}

Write-Host "[OhMyBeni Windows] Repo:    $RepoRoot" -ForegroundColor Cyan
Write-Host "[OhMyBeni Windows] OpenSSL: $OpenSslDir" -ForegroundColor Cyan

if (-not $SkipFrontend) {
    Write-Host "[OhMyBeni Windows] Building TypeScript packages & Dashboard..." -ForegroundColor Cyan
    npm run build
    if ($LASTEXITCODE -ne 0) { throw "npm run build failed" }
}

$profileDir = if ($DebugBuild) { "debug" } else { "release" }
$cargoArgs = @("build", "-p", "beni-daemon", "-p", "beni-ros2-bridge", "-p", "ohmybeni-windows")
if (-not $DebugBuild) {
    $cargoArgs += "--release"
}

Write-Host "[OhMyBeni Windows] Compiling Rust binaries ($profileDir)..." -ForegroundColor Cyan
& cargo @cargoArgs
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# Stage portable Windows distribution
$DistDir = Join-Path $RepoRoot "dist-windows\OhMyBeni"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $DistDir "dashboard") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $DistDir "scripts") | Out-Null

$targetBinDir = Join-Path $RepoRoot "target\$profileDir"
foreach ($exe in @("OhMyBeni.exe", "beni-daemon.exe", "beni-ros2-bridge.exe")) {
    $src = Join-Path $targetBinDir $exe
    if (Test-Path $src) {
        Copy-Item -Force $src (Join-Path $DistDir $exe)
    }
}

# Bundle OpenSSL 3 runtime DLLs alongside executables so double-clicking works without Conda in PATH
foreach ($dll in @("libssl-3-x64.dll", "libcrypto-3-x64.dll")) {
    $srcDll = Join-Path $sslBinDir $dll
    if (Test-Path $srcDll) {
        Copy-Item -Force $srcDll (Join-Path $DistDir $dll)
    }
}

# Bundle standalone modern ffmpeg.exe (>10 MB static build with HEVC decoder) if present
$dstFfmpeg = Join-Path $DistDir "ffmpeg.exe"
if (Test-Path $dstFfmpeg) { Remove-Item -Force $dstFfmpeg }
$ffmpegCandidates = @()
if ($env:FFMPEG_BIN) {
    $ffmpegCandidates += $env:FFMPEG_BIN
}
$ffmpegCmd = Get-Command ffmpeg.exe -ErrorAction SilentlyContinue
if ($ffmpegCmd -and (Test-Path $ffmpegCmd.Source)) {
    $ffmpegCandidates += $ffmpegCmd.Source
}
$ffmpegCandidates += "C:\Program Files\ffmpeg\bin\ffmpeg.exe"
foreach ($cand in $ffmpegCandidates) {
    if (Test-Path $cand) {
        $fi = Get-Item $cand
        if ($fi.Length -gt 10MB) {
            $dec = & $cand -hide_banner -decoders 2>$null | Select-String -Pattern "\bhevc\b"
            if ($dec) {
                Copy-Item -Force $cand $dstFfmpeg
                Write-Host "  Bundled HEVC ffmpeg.exe from $cand" -ForegroundColor DarkGray
                break
            }
        }
    }
}

# Copy built Dashboard SPA, SOUL.md, DSH bootstrap helper, and compiled ClawSpine plugins
robocopy (Join-Path $RepoRoot "apps\dashboard\dist") (Join-Path $DistDir "dashboard") /MIR /NFL /NDL /NJH /NJS | Out-Null
robocopy (Join-Path $RepoRoot "packages\protocol-ts") (Join-Path $DistDir "packages\protocol-ts") /MIR /XD node_modules /NFL /NDL /NJH /NJS | Out-Null
robocopy (Join-Path $RepoRoot "packages\clawspine-beni") (Join-Path $DistDir "packages\clawspine-beni") /MIR /XD node_modules /NFL /NDL /NJH /NJS | Out-Null
Copy-Item -Force (Join-Path $RepoRoot "SOUL.md") (Join-Path $DistDir "SOUL.md")
Copy-Item -Force (Join-Path $RepoRoot "scripts\bootstrap_ohmybeni_dsh.mjs") (Join-Path $DistDir "scripts\bootstrap_ohmybeni_dsh.mjs")
$calibSrc = Join-Path $RepoRoot "data\calibration_reference\stereo_calib.yaml"
if (-not (Test-Path $calibSrc)) {
    $calibSrc = Join-Path $RepoRoot "datasets\calib_euroc\stereo_calib.yaml"
}
if (Test-Path $calibSrc) {
    Copy-Item -Force $calibSrc (Join-Path $DistDir "stereo_calib.yaml")
}
$rgbCalibSrc = Join-Path $RepoRoot "data\calibration_reference\rgb_calib.yaml"
if (-not (Test-Path $rgbCalibSrc)) {
    $rgbCalibSrc = Join-Path $RepoRoot "datasets\slam-20261208-065250_euroc\rgb_calib.yaml"
}
if (Test-Path $rgbCalibSrc) {
    Copy-Item -Force $rgbCalibSrc (Join-Path $DistDir "rgb_calib.yaml")
}

# Create convenient one-click launchers
@"
@echo off
cd /d "%~dp0"
start "" "%~dp0OhMyBeni.exe" %*
"@ | Set-Content -Encoding ASCII (Join-Path $DistDir "Launch-OhMyBeni.bat")

@"
@echo off
cd /d "%~dp0"
start "" "%~dp0OhMyBeni.exe" --mock %*
"@ | Set-Content -Encoding ASCII (Join-Path $DistDir "Launch-OhMyBeni-Mock.bat")

Write-Host ""
Write-Host "[OhMyBeni Windows] Portable desktop bundle ready:" -ForegroundColor Green
Write-Host "  $DistDir\OhMyBeni.exe" -ForegroundColor Green
Write-Host "  $DistDir\Launch-OhMyBeni-Mock.bat  (Demo with built-in M2 Mock Robot)" -ForegroundColor Green
Write-Host "  $DistDir\Launch-OhMyBeni.bat       (Real MONDO Beni Robot)" -ForegroundColor Green
