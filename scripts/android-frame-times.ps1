#!/usr/bin/env pwsh
<#
.SYNOPSIS
What the screen of an Android device did with the frames of a running stream: how many it
showed, how many refreshes repeated a frame, and how long a frame waited to be shown.

.DESCRIPTION
The player counts the frames it hands over. Whether the screen shows them is the system's
business: at each refresh it shows the newest frame it has, and a frame handed over just
after that moment waits for the next refresh, where a newer one may take its place. The
system keeps the times of the last 127 frames of every layer (dumpsys SurfaceFlinger
--latency). This script reads them every few seconds while a stream runs and prints, for
each reading, the frames shown a second, the refreshes that repeated a frame, and the time
from a frame being handed over to its being shown.

The clocks of a computer and of a screen drift past each other. The wait falls or rises by
tens of microseconds a second, and while it is close to its least value the screen repeats
frames: a round took 376 s on a television at 60 Hz, 110 s of it bad. Watch a whole round.

Start a stream first (scripts/android-device-stream.ps1, or by hand), then:

  pwsh -File scripts/android-frame-times.ps1 -Serial 192.168.1.50:5555 -Seconds 380

A pacing that asks for no time of its own (smooth playback) leaves the system no time to
measure the wait from: it is printed as "-".

The exit code is 1 when no stream is on the screen.
#>
[CmdletBinding(DefaultParameterSetName = 'Device')]
param(
    # The device as adb names it.
    [Parameter(Mandatory, ParameterSetName = 'Device')] [string]$Serial,
    # How long to watch.
    [Parameter(ParameterSetName = 'Device')] [ValidateRange(5, 3600)] [int]$Seconds = 60,
    # A folder of saved outputs of "dumpsys SurfaceFlinger --latency" instead of a device, one
    # reading a file, in the order of their names: what the tests of this script read.
    [Parameter(Mandatory, ParameterSetName = 'Saved')] [string]$Readings
)
$ErrorActionPreference = 'Stop'
$invariant = [cultureinfo]::InvariantCulture
function Format-Number($value, [string]$format = '0.0') {
    if ($null -eq $value) { return '-' }
    ([double]$value).ToString($format, $invariant)
}

# One reading: the refresh period, then a line a frame with the time it asked to be shown at,
# the time it was shown and the time it was ready, in nanoseconds. A frame not shown yet has
# the largest number there is for a time.
function Read-Frames([string[]]$text) {
    $period = 0L
    $frames = [Collections.Generic.List[object]]::new()
    foreach ($line in $text) {
        $parts = $line.Trim() -split '\s+'
        if ($parts.Count -eq 1 -and $parts[0] -match '^\d+$' -and -not $period) { $period = [long]$parts[0]; continue }
        if ($parts.Count -ne 3 -or ($parts -notmatch '^\d+$').Count) { continue }
        $null, $shown, $ready = [long[]]$parts
        if ($shown -le 0 -or $shown -eq [long]::MaxValue -or $ready -eq [long]::MaxValue) { continue }
        $frames.Add([pscustomobject]@{ Shown = $shown; Ready = $ready })
    }
    if (-not $period -or $frames.Count -lt 10) { return $null }
    $ordered = @($frames | Sort-Object Shown)
    $repeats = 0
    for ($index = 1; $index -lt $ordered.Count; $index++) {
        # A frame stayed for the refreshes between two frames: one refresh is no repeat.
        $repeats += [math]::Max(0, [int][math]::Round(($ordered[$index].Shown - $ordered[$index - 1].Shown) / $period) - 1)
    }
    $waits = [double[]]@($ordered | Where-Object { $_.Ready -gt 0 } | ForEach-Object { ($_.Shown - $_.Ready) / 1e6 } | Sort-Object)
    [pscustomobject]@{
        Frames = $ordered.Count
        Span = ($ordered[-1].Shown - $ordered[0].Shown) / 1e9
        Repeats = $repeats
        Least = if ($waits.Count) { $waits[0] }
        Median = if ($waits.Count) { $waits[[int][math]::Floor($waits.Count / 2)] }
        Most = if ($waits.Count) { $waits[-1] }
    }
}

$taken = [Collections.Generic.List[object]]::new()
function Add-Reading([double]$at, [string[]]$text) {
    $frames = Read-Frames $text
    if (-not $frames -or $frames.Span -le 0) { return }
    $taken.Add($frames)
    Write-Host ('{0,5}  {1,6}  {2,7}  {3,7}  {4}' -f (Format-Number $at '0'), $frames.Frames,
        (Format-Number (($frames.Frames - 1) / $frames.Span)), $frames.Repeats,
        ('{0} / {1} / {2}' -f (Format-Number $frames.Least), (Format-Number $frames.Median), (Format-Number $frames.Most)))
}
$heading = ' t, s  frames  shown/s  repeats  wait ms, least / median / most'

if ($Readings) {
    Write-Host $heading
    $at = 0
    foreach ($file in Get-ChildItem -LiteralPath $Readings -File | Sort-Object Name) {
        Add-Reading $at @(Get-Content -LiteralPath $file.FullName)
        $at += 5
    }
} else {
    $adb = Get-Command adb -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
    if (-not $adb) {
        $adb = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA 'Android/Sdk')) | Where-Object { $_ } |
            ForEach-Object { Join-Path $_ 'platform-tools/adb.exe' } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
    if (-not $adb) { throw 'adb was not found: install the Android platform tools or add adb to PATH.' }
    # The picture of the stream is a SurfaceView of the player; the system names its layer so.
    $layers = @(& $adb -s $Serial shell 'dumpsys SurfaceFlinger --list' | Where-Object { $_ -match '^SurfaceView\[dev\.rustylight\.client/' })
    if ($LASTEXITCODE -ne 0) { throw "adb failed: is $Serial listed by 'adb devices' as a device?" }
    $layer = @($layers | Where-Object { $_ -match '\(BLAST\)' }) + $layers | Select-Object -First 1
    if (-not $layer) {
        Write-Host "No stream is on the screen of ${Serial}: start one first."
        exit 1
    }
    Write-Host $heading
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        $at = $watch.Elapsed.TotalSeconds
        Add-Reading $at @(& $adb -s $Serial shell "dumpsys SurfaceFlinger --latency '$($layer.Trim())'")
        # 127 frames are two seconds of a stream at 60 frames a second: readings do not overlap.
        Start-Sleep -Seconds 4
    }
}

if (-not $taken.Count) {
    Write-Host 'The system had no times of frames: the stream ended, or the layer is not the stream.'
    exit 1
}
$span = ($taken | Measure-Object Span -Sum).Sum
$repeats = ($taken | Measure-Object Repeats -Sum).Sum
$frames = ($taken | Measure-Object Frames -Sum).Sum
Write-Host ('{0} s of the stream watched: {1} frames shown, {2} refreshes repeated a frame ({3} a second)' -f
    (Format-Number $span '0'), $frames, $repeats, (Format-Number ($repeats / $span) '0.00'))
exit 0
