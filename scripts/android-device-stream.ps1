#!/usr/bin/env pwsh
<#
.SYNOPSIS
One stream on an Android device, driven over adb, and what its player counted meanwhile.

.DESCRIPTION
Opens Rustylight on the device, presses OK on what its launcher has in focus (the first app of
the first computer, or "Continue" when a session waits), lets the stream run and ends it from
the player's menu. The player logs its counters every five seconds. This script prints what
they grew by between the stream settling and its end: frames received, decoded and shown a
second, frames dropped, and what pauses of the network cost (frames that waited for the
decoder, keyframes asked for, frames discarded while one was on its way). The frames shown
come with the worst and the best five seconds: a screen whose clock drifts past the
computer's shows every frame for minutes and then loses ten a second for minutes, so a
stream is better run for the six minutes such a round takes (-Seconds 380).

The device has to be on, paired with a computer and listed by "adb devices". Nothing is
installed or changed on it. A computer that streams an exclusive virtual display turns its own
monitor off for the stream.

  pwsh -File scripts/android-device-stream.ps1 -Serial 192.168.1.50:5555
  pwsh -File scripts/android-device-stream.ps1 -Serial 192.168.1.50:5555 -Seconds 180 -Settle 30

The exit code is 1 when the stream did not start or the player logged no counters.
#>
[CmdletBinding(DefaultParameterSetName = 'Device')]
param(
    # The device as adb names it.
    [Parameter(Mandatory, ParameterSetName = 'Device')] [string]$Serial,
    # How long the stream runs.
    [Parameter(ParameterSetName = 'Device')] [ValidateRange(20, 3600)] [int]$Seconds = 100,
    # The start of the stream that is left out: the first keyframe and the bitrate settling.
    [ValidateRange(0, 600)] [int]$Settle = 20,
    # Where to keep the player's lines of this stream: the device's own log loses them within
    # minutes. The file is read back with -Log.
    [Parameter(ParameterSetName = 'Device')] [string]$Save,
    # A saved logcat of a stream instead of running one: what the tests of this script read.
    [Parameter(Mandatory, ParameterSetName = 'Log')] [string]$Log
)
$ErrorActionPreference = 'Stop'
$invariant = [cultureinfo]::InvariantCulture
$package = 'dev.rustylight.client'

if ($Log) {
    $lines = @(Get-Content -LiteralPath $Log)
    $name = 'a saved log'
} else {
    $adb = Get-Command adb -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
    if (-not $adb) {
        $adb = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA 'Android/Sdk')) | Where-Object { $_ } |
            ForEach-Object { Join-Path $_ 'platform-tools/adb.exe' } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
    if (-not $adb) { throw 'adb was not found: install the Android platform tools or add adb to PATH.' }
    function Invoke-Device {
        $reply = & $adb -s $Serial @args
        if ($LASTEXITCODE -ne 0) { throw "adb failed for $($args[0]) (exit $LASTEXITCODE): is $Serial listed by 'adb devices' as a device?" }
        $reply
    }
    $name = "$((Invoke-Device shell getprop ro.product.manufacturer) -join '') $((Invoke-Device shell getprop ro.product.model) -join '') ($Serial)"
    # The device's own clock marks where this stream's log lines begin.
    $since = (Invoke-Device shell date "+%m-%d_%H:%M:%S").Trim().Replace('_', ' ') + '.000'
    # A television logs megabytes a minute and its log gives up the oldest lines of the
    # busiest app first: the start of a stream is gone from it before the stream ends. The
    # lines are kept here as they are read.
    $lines = [Collections.Generic.List[string]]::new()
    $known = [Collections.Generic.HashSet[string]]::new()
    function Read-LogLines {
        foreach ($line in (& $adb -s $Serial logcat -d -T $since -s 'RustylightNative:I' 'Rustylight:I' 'RustylightStats:I' 2>$null)) {
            if ($line -and $known.Add($line)) { $lines.Add($line) }
        }
    }
    function Test-LogLine([string]$Text) {
        Read-LogLines
        [bool]($lines | Select-String -SimpleMatch $Text | Select-Object -First 1)
    }
    function Wait-LogLine([string]$Text, [int]$Within) {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        while ($watch.Elapsed.TotalSeconds -lt $Within) {
            if (Test-LogLine $Text) { return $true }
            Start-Sleep -Seconds 1
        }
        $false
    }

    $null = Invoke-Device shell am start -W -n "$package/.LauncherActivity"
    Start-Sleep -Seconds 4
    $null = Invoke-Device shell input keyevent KEYCODE_DPAD_CENTER
    if (-not (Wait-LogLine 'Stream connected' 40)) {
        Write-Host "The stream did not start on $name within 40 s. The player's last lines:"
        $lines | Select-Object -Last 12 | ForEach-Object { Write-Host "  $_" }
        exit 1
    }
    Write-Host "The stream runs on $name for $Seconds s..."
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        Start-Sleep -Seconds 5
        if (Test-LogLine 'Session ended') { Write-Host 'The stream ended by itself.'; break }
    }
    if (-not (Test-LogLine 'Session ended')) {
        # What the player logs from here on is this script ending the stream, not the stream:
        # the player's menu over the picture cost a balanced pacing 13 frames in three seconds.
        $measured = @($lines)
        # The player's menu: Continue, Keyboard, Disconnect.
        $null = Invoke-Device shell input keyevent KEYCODE_MENU
        Start-Sleep -Milliseconds 1200
        foreach ($key in 'KEYCODE_DPAD_RIGHT', 'KEYCODE_DPAD_RIGHT', 'KEYCODE_DPAD_CENTER') {
            $null = Invoke-Device shell input keyevent $key
            Start-Sleep -Milliseconds 300
        }
        if (-not (Wait-LogLine 'Session ended' 20)) {
            Write-Warning "The stream on $name did not end from the player's menu: end it on the device."
        }
        $lines = $measured
    }
    if ($Save) { $lines | Set-Content -LiteralPath $Save }
}

# The counters are means since the stream began and counts since then: a span is the
# difference between its ends.
$samples = foreach ($line in $lines) {
    if ($line -notmatch 'RustylightStats: elapsed_s=') { continue }
    $sample = @{}
    foreach ($pair in [regex]::Matches($line, '(\w+)=(-?[\d.]+)')) {
        $sample[$pair.Groups[1].Value] = [double]::Parse($pair.Groups[2].Value, $invariant)
    }
    [pscustomobject]$sample
}
$samples = @($samples)
$from = $samples | Where-Object { $_.elapsed_s -ge $Settle } | Select-Object -First 1
$to = $samples | Select-Object -Last 1
if (-not $from -or -not $to -or $to.elapsed_s - $from.elapsed_s -lt 5) {
    Write-Host "The player on $name logged no counters past the first $Settle s of a stream."
    exit 1
}
$span = $to.elapsed_s - $from.elapsed_s
function Get-Rate([string]$mean, $first = $from, $last = $to) {
    ($last.$mean * $last.elapsed_s - $first.$mean * $first.elapsed_s) / ($last.elapsed_s - $first.elapsed_s)
}
function Format-Number($value, [string]$format = '0.0') { ([double]$value).ToString($format, $invariant) }

# The clocks of the computer and of the screen drift past each other in minutes, and the screen
# shows every frame for a part of that time and loses ten a second for the rest: the mean of a
# stream says little without the best and the worst of its parts.
$shown = Format-Number (Get-Rate 'video_rendered_callback_fps')
$counted = @($samples | Where-Object { $_.elapsed_s -ge $from.elapsed_s })
$parts = @(for ($index = 1; $index -lt $counted.Count; $index++) {
    if ($counted[$index].elapsed_s - $counted[$index - 1].elapsed_s -ge 1) {
        Get-Rate 'video_rendered_callback_fps' $counted[$index - 1] $counted[$index]
    }
})
if ($parts.Count -ge 2) {
    $range = $parts | Measure-Object -Minimum -Maximum
    $shown += ' ({0} to {1} over spans of {2} s)' -f (Format-Number $range.Minimum), (Format-Number $range.Maximum),
        (Format-Number ($span / $parts.Count) '0')
}

Write-Host ("Stream on {0}: {1} s counted, after its first {2} s" -f $name, (Format-Number $span '0'), (Format-Number $from.elapsed_s '0'))
$rows = [ordered]@{
    'received, frames/s' = Format-Number (Get-Rate 'video_received_fps')
    'decoded, frames/s' = Format-Number (Get-Rate 'video_submitted_fps')
    'shown, frames/s' = $shown
    'frames dropped' = '{0} ({1}/s)' -f ($to.decoder_drops - $from.decoder_drops), (Format-Number (($to.decoder_drops - $from.decoder_drops) / $span) '0.00')
}
# A player that counts what pauses of the network cost says so in the same line.
if ($null -ne $to.keyframe_requests) {
    $rows['frames that waited for the decoder'] = '{0} ({1}/s)' -f ($to.input_waits - $from.input_waits), (Format-Number (($to.input_waits - $from.input_waits) / $span) '0.00')
    $rows['keyframes asked for'] = '{0}' -f ($to.keyframe_requests - $from.keyframe_requests)
    $rows['frames discarded waiting for them'] = '{0}' -f ($to.skipped_frames - $from.skipped_frames)
}
$label = 2 + ($rows.Keys | Measure-Object Length -Maximum).Maximum
foreach ($row in $rows.GetEnumerator()) { Write-Host ($row.Key.PadRight($label) + $row.Value) }
foreach ($line in $lines | Select-String -SimpleMatch 'Wi-Fi Direct') {
    Write-Host ($line.Line -replace '^.*?Rustylight\s*:\s*', '')
}
exit 0
