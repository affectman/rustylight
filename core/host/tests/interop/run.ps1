param([Parameter(Mandatory)][string]$Rustyshine, [string]$Viewer, [switch]$Surround, [switch]$NativePen, [switch]$BinaryClipboard, [double]$Loss = 0, [switch]$Rfi)
if ($Viewer) { $env:RUSTYLIGHT_QA_VIEWER=(Resolve-Path $Viewer).Path }
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../../..')).Path
$app = (Join-Path $repo 'core/app').Replace('\', '/')
$client = (Join-Path $repo 'core/host').Replace('\', '/')
$stream = (Join-Path $repo 'core/stream').Replace('\', '/')
$server = (Resolve-Path (Join-Path $Rustyshine 'protocol')).Path.Replace('\', '/')
$source = (Join-Path $PSScriptRoot 'scenario.rs').Replace('\', '/')
$fixture = Join-Path $repo 'target/host-interop'
New-Item -ItemType Directory -Force $fixture | Out-Null
$manifest = Join-Path $fixture 'Cargo.toml'
@"
[workspace]
[package]
name = "rustylight-host-interop"
version = "0.0.0"
edition = "2024"
publish = false
[features]
surround = []
native_pen = []
binary_clipboard = []
loss = ["rustylight-stream/fault-injection"]
rfi = ["loss", "rustyshine-protocol/nvenc-rfi"]
[[bin]]
name = "host-interop"
path = $(ConvertTo-Json -Compress $source)
[dependencies]
rustylight-app = { path = $(ConvertTo-Json -Compress $app) }
serde_json = "1"
rustylight-host = { path = $(ConvertTo-Json -Compress $client) }
rustylight-stream = { path = $(ConvertTo-Json -Compress $stream) }
rustyshine-protocol = { path = $(ConvertTo-Json -Compress $server) }
anyhow = "1"
tempfile = "3"
opus = "0.4"
"@ | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
$arguments = @('run', '--manifest-path', $manifest)
if ($Surround) { $arguments += @('--features', 'surround') }
if ($NativePen) { $arguments += @('--features', 'native_pen') }
if ($BinaryClipboard) { $arguments += @('--features', 'binary_clipboard') }
# The client drops this share of video packets; the loss scenario checks FEC and recovery.
# Callers may run several of these in one process: what a run does not ask for is cleared.
Remove-Item Env:RUSTYLIGHT_INTEROP_LOSS, Env:RUSTYSHINE_NVENC_RFI -ErrorAction SilentlyContinue
if ($Loss -gt 0) {
    $arguments += @('--features', 'loss')
    $env:RUSTYLIGHT_INTEROP_LOSS = "$Loss"
}
# Reference invalidation on its own run: with RUSTYSHINE_NVENC_RFI=1 the host asks its encoder for
# keyframes by a flag instead of the recovery channel the other scenarios wait on.
if ($Rfi) {
    $arguments += @('--features', 'rfi')
    $env:RUSTYSHINE_NVENC_RFI = '1'
}
& cargo @arguments
exit $LASTEXITCODE
