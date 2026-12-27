#!/usr/bin/env pwsh
# Builds the KnockKnock desktop app (crates/knockknock) and packages it as a
# Windows x64 executable. No Tauri, no Node.
#
# Run from anywhere: pwsh -File scripts/package-windows.ps1
#
# Output: dist/KnockKnock-Shredder-windows-x64.exe
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

foreach ($arg in $args) {
    if ($arg -like '*driver*') {
        throw "refusing: the 'driver' feature must not be enabled for a packaged build"
    }
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $scriptDir '..')).Path
Set-Location $repoRoot

if (-not (Test-Path 'crates/knockknock/Cargo.toml')) {
    throw 'refusing: crates/knockknock/Cargo.toml not found (run from the KnockKnock repo)'
}

$distDir = Join-Path $repoRoot 'dist'
New-Item -ItemType Directory -Force -Path $distDir | Out-Null

$version = (cargo metadata --no-deps --format-version 1 --manifest-path crates/knockknock/Cargo.toml --locked |
    ConvertFrom-Json).packages | Where-Object { $_.name -eq 'knockknock' } | Select-Object -ExpandProperty version
if (-not $version) {
    throw 'refusing: could not read version from Cargo metadata'
}

Write-Host "==> building knockknock $version (release, locked, no driver feature, static CRT)"
# The packaged exe must run on Windows without the Visual C++ runtime, so this
# script links the MSVC CRT statically. Kept here (script-only), not in repo config.
$previousRustflags = $env:RUSTFLAGS
try {
    $crtFlag = '-C target-feature=+crt-static'
    if ($env:RUSTFLAGS) {
        $env:RUSTFLAGS = "$($env:RUSTFLAGS) $crtFlag"
    } else {
        $env:RUSTFLAGS = $crtFlag
    }
    cargo build --release --locked -p knockknock
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally {
    if ($null -eq $previousRustflags) {
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    } else {
        $env:RUSTFLAGS = $previousRustflags
    }
}

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot 'target' }
$binary = Join-Path $targetDir 'release/knockknock.exe'
if (-not (Test-Path $binary)) {
    throw "refusing: expected binary not found at $binary"
}

# Guard against an accidentally feature-enabled binary. The driver string
# exists in lib.rs only behind #[cfg(feature = "driver")].
$bytes = [System.IO.File]::ReadAllBytes($binary)
$text = [System.Text.Encoding]::ASCII.GetString($bytes)
if ($text.Contains('--self-check needs --demo')) {
    throw "refusing: built binary contains driver-only strings; rebuild without the 'driver' feature"
}

$output = Join-Path $distDir 'KnockKnock-Shredder-windows-x64.exe'
Copy-Item -Force $binary $output

$info = (Get-Item $output).VersionInfo
$productName = $info.ProductName
$productVersion = $info.ProductVersion
if ($productName -ne 'KnockKnock Shredder') {
    throw "refusing: ProductName is '$productName' (expected 'KnockKnock Shredder')"
}
# winresource writes the Cargo package version; accept the same value with or
# without a fourth .0 segment.
$versionOk = ($productVersion -eq $version) -or ($productVersion -eq "$version.0")
if (-not $versionOk) {
    throw "refusing: ProductVersion is '$productVersion' (expected '$version')"
}

Write-Host "==> done"
Write-Host ("ProductName:    {0}" -f $info.ProductName)
Write-Host ("ProductVersion: {0}" -f $info.ProductVersion)
Write-Host ("FileVersion:    {0}" -f $info.FileVersion)
Get-Item $output | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize
$hash = (Get-FileHash -Algorithm SHA256 $output).Hash.ToLower()
Write-Host "SHA256: $hash"