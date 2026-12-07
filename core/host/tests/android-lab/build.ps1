#!/usr/bin/env pwsh
# Builds the loopback Rustyshine used by scripts/android-tv-smoke.ps1.
#   pwsh -File core/host/tests/android-lab/build.ps1 -Rustyshine ../rustyshine
# The manifest is generated in target/android-lab, like the interop fixture in ../interop/run.ps1,
# so the source stays in the repository and the host checkout path is a parameter.
# The smoke test then finds target/android-lab/target/debug/android-lab(.exe) and writes the
# client's PIN to target/android-lab/pin.txt.
param([Parameter(Mandatory)][string]$Rustyshine)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../../..')).Path
$server = (Resolve-Path (Join-Path $Rustyshine 'protocol')).Path.Replace('\', '/')
$source = (Join-Path $PSScriptRoot 'lab.rs').Replace('\', '/')
$fixture = Join-Path $repo 'target/android-lab'
New-Item -ItemType Directory -Force $fixture | Out-Null
$manifest = Join-Path $fixture 'Cargo.toml'
@"
[workspace]
[package]
name = "android-lab"
version = "0.0.0"
edition = "2024"
publish = false
[[bin]]
name = "android-lab"
path = $(ConvertTo-Json -Compress $source)
[dependencies]
anyhow = "1"
tempfile = "3"
rustyshine-protocol = { path = $(ConvertTo-Json -Compress $server) }
"@ | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
& cargo build --manifest-path $manifest
exit $LASTEXITCODE
