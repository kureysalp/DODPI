<#
.SYNOPSIS
Builds the files of a release into dist: dodpi.exe with the service built in,
the licences of everything in it, and checksums.
#>
#Requires -Version 7
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path $PSScriptRoot
$dist = Join-Path $root 'dist'
$target = Join-Path $root 'target\package' # a running dodpi.exe locks target\release
$cargoHome = $env:CARGO_HOME ?? (Join-Path $HOME '.cargo')

Push-Location $root
try {
    # RUSTFLAGS replaces the flags in .cargo\config.toml, so repeat them. Without
    # the rest, the programs would contain the name of whoever built them.
    $env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$root=dodpi"
    $env:CARGO_TARGET_DIR = $target
    cargo build --release --locked -p dodpi-service
    $env:DODPI_BUILT_IN_SERVICE = Join-Path $target 'release\dodpi-service.exe'
    cargo build --release --locked -p dodpi-gui

    New-Item -ItemType Directory -Force $dist | Out-Null
    $exe = Join-Path $dist 'dodpi.exe'
    Copy-Item (Join-Path $target 'release\dodpi.exe') $exe

    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe))
    $wide = [Text.Encoding]::Unicode.GetString([IO.File]::ReadAllBytes($exe))
    if ("$text$wide" -match [regex]::Escape((Split-Path $HOME -Leaf))) {
        throw 'dodpi.exe contains your user name'
    }

    # Every package that ends up in the programs, with its licence files.
    $used = cargo tree --locked -p dodpi-gui -p dodpi-service -e normal --prefix none -f '{p}' --target x86_64-pc-windows-msvc |
        ForEach-Object { ($_ -split ' ')[0, 1] -join ' ' } | Sort-Object -Unique
    $packages = (cargo metadata --locked --format-version 1 | ConvertFrom-Json).packages
    $notices = foreach ($package in $packages | Sort-Object name, version) {
        if ("$($package.name) v$($package.version)" -notin $used -or -not $package.source) { continue }
        "`n$('=' * 78)`n$($package.name) $($package.version) ($($package.license))`n$($package.repository)`n"
        $files = Get-ChildItem (Split-Path $package.manifest_path) -Recurse -File |
            Where-Object Name -Match '^(LICEN[SC]E|COPYING|NOTICE|OFL|UFL)'
        if ($files) {
            $files | ForEach-Object { "--- $($_.Name)`n$(Get-Content $_ -Raw)" }
        } else {
            "The package comes without a licence file. By: $($package.authors -join ', ')"
            'The text is at https://spdx.org/licenses; Apache-2.0 is also in this file, under other packages.'
        }
    }
    Set-Content (Join-Path $dist 'THIRD-PARTY-LICENSES.txt') "DODPI contains these packages.`n$($notices -join "`n")" -Encoding utf8

    $hash = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
    Set-Content (Join-Path $dist 'SHA256SUMS.txt') "$hash  dodpi.exe`n" -Encoding ascii -NoNewline # sha256sum rejects CRLF
    Get-ChildItem $dist | Select-Object Name, Length
} finally {
    Remove-Item Env:RUSTFLAGS, Env:CARGO_TARGET_DIR, Env:DODPI_BUILT_IN_SERVICE -ErrorAction SilentlyContinue
    Pop-Location
}
