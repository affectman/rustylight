param(
    [Parameter(Mandatory)][string]$Sunshine,
    [ValidateRange(1029, 65490)][int]$Port = 45989,
    [switch]$ControlOnly,
    [switch]$Encrypted,
    [switch]$Hdr
)
$ErrorActionPreference = 'Stop'
if ($ControlOnly -and $Hdr) { throw '-Hdr requires a media session on an active HDR monitor.' }
if (!$ControlOnly) {
    foreach ($offset in 9, 10, 11) {
        $streamPort = $Port + $offset
        $probe = [System.Net.Sockets.UdpClient]::new()
        try {
            $probe.ExclusiveAddressUse = $true
            $probe.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Loopback, $streamPort))
        } catch [System.Net.Sockets.SocketException] {
            throw "Sunshine's UDP port $streamPort is unavailable. Choose another -Port. $($_.Exception.Message)"
        } finally {
            $probe.Dispose()
        }
    }
}
$exe = (Resolve-Path -LiteralPath $Sunshine).Path
$assets = Join-Path (Split-Path -Parent $exe) 'assets'
$asset = Join-Path $assets 'desktop.png'
if (!(Test-Path -LiteralPath $asset -PathType Leaf)) {
    throw 'Use the sunshine.exe from the official portable archive with its bundled assets.'
}
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path.Replace('\', '/')
$repo = (Split-Path -Parent $repo).Replace('\', '/')
$fixture = New-Item -ItemType Directory -Path "$repo/target/sunshine-interop/run-$([guid]::NewGuid().ToString('N'))" -Force
$dir = $fixture.FullName.Replace('\', '/')
# The portable Windows binary looks up its capture shaders relative to the working directory.
Copy-Item -LiteralPath $assets -Destination "$dir/assets" -Recurse
$buildDir = "$repo/target/sunshine-interop/client-build"
$source = (Join-Path $PSScriptRoot 'sunshine.rs').Replace('\', '/')
$app = "$repo/core/app"
$manifest = "$dir/Cargo.toml"
$lanEncryption = if ($Encrypted) { 2 } else { 0 }
$capture = if ($Hdr) { 'capture = wgc' } else { '' }
@"
[workspace]
[package]
name = "rustylight-sunshine-interop"
version = "0.0.0"
edition = "2024"
publish = false
[[bin]]
name = "sunshine-interop"
path = $(ConvertTo-Json -Compress $source)
[dependencies]
anyhow = "1"
rustylight-app = { path = $(ConvertTo-Json -Compress $app) }
"@ | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM

[ordered]@{
    env = @{}
    apps = @(@{name = 'Desktop'; 'image-path' = $asset.Replace('\', '/')})
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$dir/apps.json" -Encoding utf8NoBOM
@"
sunshine_name = Rustylight fixture $($fixture.Name)
bind_address = 127.0.0.1
port = $Port
address_family = ipv4
lan_encryption_mode = $lanEncryption
upnp = disabled
origin_web_ui_allowed = pc
system_tray = disabled
dd_configuration_option = disabled
install_steam_audio_drivers = disabled
nvenc_opengl_vulkan_on_dxgi = disabled
keyboard = disabled
mouse = disabled
controller = disabled
file_apps = $dir/apps.json
pkey = $dir/server.key
cert = $dir/server.pem
file_state = $dir/state.json
credentials_file = $dir/credentials.json
log_path = $dir/sunshine.log
$capture
"@ | Set-Content -LiteralPath "$dir/sunshine.conf" -Encoding utf8NoBOM
# Write a Unix line ending for the C++ getline prompt.
[System.IO.File]::WriteAllText("$dir/pin.txt", "4286`n")

function Start-TestAudio([string]$Path) {
    Add-Type -Namespace Rustylight -Name TestWave -MemberDefinition @'
        [System.Runtime.InteropServices.DllImport("winmm.dll", EntryPoint = "PlaySoundW", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
        public static extern bool PlaySound(string name, System.IntPtr module, uint flags);
'@
    $samples = [byte[]]::new(48000 * 2 * 2)
    $wave = [IO.BinaryWriter]::new([IO.File]::Create($Path))
    try {
        $wave.Write([Text.Encoding]::ASCII.GetBytes('RIFF'))
        $wave.Write([uint32](36 + $samples.Length))
        $wave.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt '))
        $wave.Write([uint32]16)
        $wave.Write([uint16]1)
        $wave.Write([uint16]2)
        $wave.Write([uint32]48000)
        $wave.Write([uint32]192000)
        $wave.Write([uint16]4)
        $wave.Write([uint16]16)
        $wave.Write([Text.Encoding]::ASCII.GetBytes('data'))
        $wave.Write([uint32]$samples.Length)
        $wave.Write($samples)
    } finally {
        $wave.Dispose()
    }
    # The zero PCM stream drives WASAPI loopback on an otherwise idle desktop.
    if (![Rustylight.TestWave]::PlaySound($Path, [IntPtr]::Zero, 0x2000b)) {
        throw 'Could not start the silent test audio stream on the default Windows audio endpoint.'
    }
}

& cargo build --manifest-path $manifest --target-dir $buildDir
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$hostProcess = Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList @("`"$dir/sunshine.conf`"", '-0') `
    -WindowStyle Hidden -RedirectStandardInput "$dir/pin.txt" `
    -RedirectStandardOutput "$dir/stdout.log" -RedirectStandardError "$dir/stderr.log" -PassThru
$testAudio = $false
try {
    $ready = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(45)
    while (!$ready -and !$hostProcess.HasExited -and [DateTime]::UtcNow -lt $deadline) {
        $socket = [System.Net.Sockets.TcpClient]::new()
        try {
            $socket.Connect('127.0.0.1', $Port)
            $ready = $true
        } catch [System.Net.Sockets.SocketException] {
            Start-Sleep -Milliseconds 250
        } finally {
            $socket.Dispose()
        }
    }
    if (!$ready) { throw "Sunshine fixture did not listen. See $dir/sunshine.log" }
    $arguments = @("$Port", $fixture.Name)
    if ($ControlOnly) { $arguments += '--control-only' }
    if ($Encrypted) { $arguments += '--encrypted' }
    if ($Hdr) { $arguments += '--hdr' }
    if (!$ControlOnly) {
        Start-TestAudio "$dir/silent.wav"
        $testAudio = $true
    }
    & cargo run --manifest-path $manifest --target-dir $buildDir -- @arguments
    if ($LASTEXITCODE) {
        if ($hostProcess.WaitForExit(500)) {
            throw "Sunshine exited on its own (code $($hostProcess.ExitCode)). See $dir/sunshine.log"
        }
        throw "Sunshine fixture failed with the host still running. See $dir/sunshine.log"
    }
} finally {
    if ($testAudio) { [void][Rustylight.TestWave]::PlaySound($null, [IntPtr]::Zero, 0) }
    if (!$hostProcess.HasExited) { $hostProcess.Kill(); $hostProcess.WaitForExit() }
}
