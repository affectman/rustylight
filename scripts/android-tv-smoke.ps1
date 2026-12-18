# Build the loopback host first: pwsh -File core/host/tests/android-lab/build.ps1 -Rustyshine <checkout>
[CmdletBinding()]
param(
    [ValidatePattern('^[\w.-]+$')][string]$Avd = 'rustylightTV',
    [ValidateRange(5554, 5682)][int]$Port = 5564,
    [string]$Apk = "$PSScriptRoot/../clients/android/app/build/outputs/apk/preview/app-x86_64-preview.apk",
    [string]$LabExecutable = "$PSScriptRoot/../target/android-lab/target/debug/android-lab.exe",
    [string]$OutputDirectory = "$PSScriptRoot/../target/android-tv-smoke",
    [ValidateRange(1029, 65514)][int]$LabPort = 48989,
    # '120/1100': the lab stream stops for 120 ms every 1100 ms and sends the frames due meanwhile
    # together, like a client whose Wi-Fi radio leaves its channel. The client has to take the
    # pauses without asking for keyframes.
    [ValidatePattern('^\d+/\d+$')][string]$Stall,
    # How many steps the frame pacing moves from the default: 0 lowest latency, 1 balanced, 3 smooth.
    [ValidateRange(0, 3)][int]$PacingSteps = 1,
    # Turns off "Stop Wi-Fi Direct during a session" and expects the player to leave Wi-Fi Direct
    # alone. Without it the setting is on, as installed, and the player has to ask the system.
    [switch]$KeepWifiDirect,
    # Turns on "Save session metrics to a file". The report of the stream has to name the
    # decoder, how it was set up, and the mode of the screen: the player writes those lines to
    # the log too, which is where this test can read them.
    [switch]$SessionReport,
    [switch]$SkipStream,
    [switch]$ExpectNativeMedia,
    [switch]$KeepEmulator
)

$ErrorActionPreference = 'Stop'
$package = 'dev.rustylight.client'
$serial = "emulator-$Port"
$sdk = $env:ANDROID_HOME ?? $env:ANDROID_SDK_ROOT ?? "$env:LOCALAPPDATA/Android/Sdk"
$adb = (Resolve-Path -LiteralPath "$sdk/platform-tools/adb.exe").Path
$emulator = (Resolve-Path -LiteralPath "$sdk/emulator/emulator.exe").Path
$apkPath = (Resolve-Path -LiteralPath $Apk).Path
$labPath = (Resolve-Path -LiteralPath $LabExecutable).Path
$labRoot = (Get-Item -LiteralPath $labPath).Directory.Parent.Parent.FullName
$pinPath = Join-Path $labRoot 'pin.txt'

if ($Port % 2) { throw 'The AVD console port has to be even.' }
if (!(Get-Command python -ErrorAction SilentlyContinue)) { throw 'The Android TV smoke test requires Python.' }
python -c 'import PIL' 2>$null
if ($LASTEXITCODE -ne 0) { throw 'The Android TV smoke test requires Python with Pillow.' }
if (Get-NetTCPConnection -LocalPort $LabPort -State Listen -ErrorAction SilentlyContinue) {
    throw "The lab HTTP port is already in use: $LabPort"
}
$runDirectory = (New-Item -ItemType Directory -Force -Path (
    Join-Path $OutputDirectory (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
)).FullName
$labLog = Join-Path $runDirectory 'lab.log'
$lab = $null
$logStart = $null
$avdHome = $null
$avdProcess = $null
$avdConsole = $null
$createdPin = $false
$fixtureId = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData(
    [Text.Encoding]::UTF8.GetBytes($pinPath.ToUpperInvariant())
))
$fixtureLock = [Threading.Mutex]::new($false, "Local\RustylightTvSmoke_$fixtureId")
$locked = $false

function Invoke-Device {
    if ($null -eq $avdConsole -or $avdConsole.HasExited) { throw 'The isolated AVD has stopped.' }
    $reply = & $adb -s $serial @args
    if ($LASTEXITCODE -ne 0) { throw "adb failed for $($args[0]) (exit $LASTEXITCODE)" }
    $reply
}

function Get-AvdConsole {
    $owners = @(Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty OwningProcess -Unique)
    if ($owners.Count -eq 0) { return }
    if ($owners.Count -ne 1) { throw "More than one process is listening on AVD port $Port." }
    $owner = $owners[0]
    if ($owner -ne $avdProcess.Id) {
        $process = Get-CimInstance Win32_Process -Filter "ProcessId=$owner"
        if ($process.ParentProcessId -ne $avdProcess.Id) {
            throw "AVD port $Port is owned by another process."
        }
    }
    Get-Process -Id $owner
}

function Press-Keys {
    $null = Invoke-Device shell input keyevent --delay 120 @args
    Start-Sleep -Milliseconds 220
}

function Save-Screenshot([string]$Name) {
    $path = Join-Path $runDirectory "$Name.png"
    $null = Invoke-Device emu screenrecord screenshot $path
    if (!(Test-Path -LiteralPath $path)) { throw "The AVD did not save $Name." }
    $path
}

function New-AvdHome {
    $locations = @($env:ANDROID_AVD_HOME, "$env:USERPROFILE/.android/avd")
    if ($env:ANDROID_USER_HOME) { $locations += "$env:ANDROID_USER_HOME/avd" }
    $descriptor = $locations | Where-Object { $_ } | ForEach-Object {
        Join-Path $_ "$Avd.ini"
    } | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$descriptor) { throw "The AVD descriptor for $Avd was not found." }
    $source = Get-Content -LiteralPath $descriptor
    $original = ($source | Where-Object { $_ -like 'path=*' } | Select-Object -First 1) -replace '^path=', ''
    if (!$original) { throw "The AVD descriptor for $Avd has no path." }

    # Use the device definition and SDK image with a fresh user-data partition.
    $isolatedHome = (New-Item -ItemType Directory -Path (Join-Path $runDirectory 'avd-home')).FullName
    $device = (New-Item -ItemType Directory -Path (Join-Path $isolatedHome "$Avd.avd")).FullName
    Get-Content -LiteralPath (Join-Path $original 'config.ini') |
        Where-Object { $_ -notmatch '^(disk\.(data|cache)Partition\.path|hw\.sdCard\.path|sdcard\.path)=' } |
        Set-Content -LiteralPath (Join-Path $device 'config.ini') -Encoding utf8
    @($source | Where-Object { $_ -notmatch '^path(?:\.rel)?=' }) + "path=$device" |
        Set-Content -LiteralPath (Join-Path $isolatedHome "$Avd.ini") -Encoding utf8
    $isolatedHome
}

function Get-LogLines {
    Invoke-Device logcat -d -T $logStart -s 'RustylightNative:I' 'Rustylight:I' 'RustylightStats:I'
}

function Get-LogCount([string]$Marker) {
    @(Get-LogLines | Select-String -SimpleMatch $Marker).Count
}

function Wait-Log([string]$Marker, [int]$After = 0, [int]$TimeoutSeconds = 15) {
    $timeout = [Diagnostics.Stopwatch]::StartNew()
    while ($timeout.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        if ((Get-LogCount $Marker) -gt $After) { return }
        Start-Sleep -Milliseconds 250
    }
    throw "No new log entry for '$Marker' within $TimeoutSeconds seconds."
}

function Wait-LogMatch([string]$Pattern, [int]$TimeoutSeconds = 15) {
    $timeout = [Diagnostics.Stopwatch]::StartNew()
    while ($timeout.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        if (Get-LogLines | Where-Object { $_ -match $Pattern } | Select-Object -First 1) { return }
        Start-Sleep -Milliseconds 250
    }
    throw "No log entry matched '$Pattern' within $TimeoutSeconds seconds."
}

# Input the lab host received since line $After, as `input @<ms> <event>` lines without the prefix.
function Get-LabInput([int]$After = 0) {
    @(Get-Content -LiteralPath $labLog -ErrorAction SilentlyContinue | Where-Object { $_ -like 'input @*' } |
        Select-Object -Skip $After | ForEach-Object {
            if ($_ -match '^input @(\d+) (.+)$') { [pscustomobject]@{ At = [long]$Matches[1]; Event = $Matches[2] } }
        })
}

# Sends D-pad keys with a D-pad source, as a TV remote does, and returns what reached the host.
function Send-RemoteKeys([string[]]$Keys) {
    $before = (Get-LabInput).Count
    $null = Invoke-Device shell input dpad keyevent @Keys
    Start-Sleep -Milliseconds 1200
    Get-LabInput $before
}

function Test-RemoteCursor {
    $glide = Send-RemoteKeys @('--duration', '700', 'KEYCODE_DPAD_RIGHT')
    $dx = 0; $dy = 0
    foreach ($entry in $glide) {
        if ($entry.Event -match '^move (-?\d+) (-?\d+)$') { $dx += [int]$Matches[1]; $dy += [int]$Matches[2] }
    }
    $other = @($glide | Where-Object { $_.Event -notlike 'move *' })
    if ($dx -lt 150 -or $dy -ne 0 -or $other.Count) {
        throw "A held right arrow should glide the cursor right: dx=$dx dy=$dy, also $($other.Event -join ', ')."
    }
    Wait-LogMatch 'D-pad of .+ drives the cursor$'

    $double = Send-RemoteKeys @('--delay', '120', 'KEYCODE_DPAD_CENTER', 'KEYCODE_DPAD_CENTER')
    $events = ($double.Event -join ', ')
    if ($events -ne 'button-down left, button-up left, button-down left, button-up left') {
        throw "Two OK presses should reach the host as two left clicks: $events."
    }
    $gap = $double[2].At - $double[0].At
    if ($gap -ge 500) { throw "The two clicks are $gap ms apart; the host would not see a double click." }

    $long = Send-RemoteKeys @('--duration', '900', 'KEYCODE_DPAD_CENTER')
    $events = ($long.Event -join ', ')
    if ($events -ne 'button-down right, button-up right') { throw "A held OK should right-click: $events." }
    "Remote cursor: glide dx=$dx, double click $gap ms apart, long press right-clicked." |
        Set-Content -LiteralPath (Join-Path $runDirectory 'remote-cursor.txt')
}

function Get-PairPin([string]$Image) {
    # Compare the PIN cards to the same font bundled in the launcher. General text OCR
    # can skip isolated digits in the condensed font.
    $font = Join-Path $PSScriptRoot '../clients/launcher/ui/fonts/FiraSansExtraCondensed-Bold.ttf'
    $pin = @'
from itertools import groupby
import sys

from PIL import Image, ImageDraw, ImageFont


def find_cards(image):
    width, height = image.size
    pixels = image.load()
    for y in range(height // 4, 3 * height // 4, 4):
        start = 0
        cards = []
        for color, run in groupby(pixels[x, y] for x in range(3 * width // 5)):
            length = sum(1 for _ in run)
            # Theme.raised fills each PIN card in PairPage.
            if color == (31, 36, 48) and 0.055 * width <= length <= 0.10 * width:
                cards.append((start, length))
            start += length
        if len(cards) == 4:
            spans = [length for _, length in cards]
            steps = [right[0] - left[0] for left, right in zip(cards, cards[1:])]
            if max(spans) - min(spans) <= 2 and max(steps) - min(steps) <= 2:
                return y, cards
    sys.exit("The pairing screenshot has no visible PIN cards.")


def glyph(image):
    mask = image.convert("L").point(lambda value: 255 if value >= 155 else 0)
    bounds = mask.getbbox()
    if bounds is None:
        sys.exit("A pairing card contained no visible digit.")
    mask = mask.crop(bounds)
    return mask.resize((32, 48), Image.Resampling.NEAREST).tobytes(), mask.width / mask.height


def distance(first, second):
    first_mask, first_aspect = first
    second_mask, second_aspect = second
    mismatch = sum(a != b for a, b in zip(first_mask, second_mask)) / len(first_mask)
    return mismatch + 0.25 * abs(first_aspect - second_aspect)


font = ImageFont.truetype(sys.argv[2], 140)
references = []
for digit in "0123456789":
    template = Image.new("L", (180, 180))
    ImageDraw.Draw(template).text((10, 0), digit, font=font, fill=255)
    references.append(glyph(template))

with Image.open(sys.argv[1]) as capture:
    screen = capture.convert("RGB")
y, cards = find_cards(screen)
pin = []
for x, width in cards:
    observed = glyph(screen.crop((x, y, x + width, y + round(width * 1.55))))
    matches = sorted((distance(observed, ref), i) for i, ref in enumerate(references))
    score, digit = matches[0]
    if score > 0.12 or matches[1][0] - score < 0.06:
        sys.exit("A pairing digit could not be read confidently.")
    pin.append(str(digit))
print("".join(pin))
'@ | python - $Image $font
    if ($LASTEXITCODE -ne 0 -or $pin -notmatch '^\d{4}$') { throw 'Reading the lab pairing code failed.' }
    $pin
}

try {
    try {
        $locked = $fixtureLock.WaitOne(0)
    } catch [Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) { throw 'Another smoke test is using the lab fixture.' }
    if (Test-Path -LiteralPath $pinPath) { throw "The lab PIN path is already in use: $pinPath" }
    if ((& $adb devices) -match "^$serial\s" -or (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue)) {
        throw "$serial is already in use. Choose a free port for the isolated AVD."
    }
    $avdHome = New-AvdHome
    $launch = @{
        FilePath = $emulator
        ArgumentList = @(
            '-avd', ('"{0}"' -f $Avd), '-port', $Port, '-no-window', '-no-audio', '-no-boot-anim', '-no-snapshot'
        )
        WindowStyle = 'Hidden'
        RedirectStandardOutput = Join-Path $runDirectory 'emulator.log'
        RedirectStandardError = Join-Path $runDirectory 'emulator-error.log'
        Environment = @{ ANDROID_AVD_HOME = $avdHome }
        PassThru = $true
    }
    $avdProcess = Start-Process @launch
    $boot = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($avdProcess.HasExited -or $boot.Elapsed.TotalSeconds -gt 120) { throw "AVD $Avd did not start." }
        Start-Sleep -Milliseconds 500
        $avdConsole = Get-AvdConsole
    } until ($null -ne $avdConsole)
    do {
        if ($avdConsole.HasExited -or $boot.Elapsed.TotalSeconds -gt 120) { throw "AVD $Avd did not boot." }
        Start-Sleep -Milliseconds 800
        $booted = & $adb -s $serial shell getprop sys.boot_completed 2>$null
    } until ($LASTEXITCODE -eq 0 -and $booted -eq '1')
    $runningAvd = (Invoke-Device emu avd name | Select-Object -First 1).Trim()
    if ($runningAvd -ne $Avd) { throw "$serial is running $runningAvd, expected $Avd." }
    if (Invoke-Device shell pm list packages $package) { throw "The AVD already contains $package." }

    # 10.0.2.2 maps the emulator to the Windows loopback listener for TCP and UDP.
    $launchLab = @{
        FilePath = $labPath
        ArgumentList = @($LabPort, '127.0.0.1')
        WindowStyle = 'Hidden'
        RedirectStandardOutput = $labLog
        RedirectStandardError = Join-Path $runDirectory 'lab-error.log'
        PassThru = $true
    }
    if ($Stall) { $launchLab.Environment = @{ ANDROID_LAB_STALL = $Stall } }
    $lab = Start-Process @launchLab
    $wait = [Diagnostics.Stopwatch]::StartNew()
    while (!(Get-NetTCPConnection -LocalPort $LabPort -State Listen -ErrorAction SilentlyContinue |
        Where-Object { $_.OwningProcess -eq $lab.Id })) {
        if ($lab.HasExited -or $wait.Elapsed.TotalSeconds -gt 12) { throw 'The loopback lab host did not start.' }
        Start-Sleep -Milliseconds 250
    }

    $logStart = (Invoke-Device shell date "+%m-%d_%H:%M:%S").Trim().Replace('_', ' ') + '.000'
    $null = Invoke-Device install -r $apkPath
    $null = Invoke-Device shell am force-stop $package
    $null = Invoke-Device shell am start -W -n "$package/.LauncherActivity"
    # A remote key while the launcher is still coming up must not open the soft keyboard: the
    # window looks like a text editor to Android, and NativeActivity drops the manifest's
    # stateAlwaysHidden unless LauncherActivity sets it again.
    Press-Keys KEYCODE_DPAD_DOWN
    # The launcher logs its first rendered frame; the remaining keys wait for it.
    Wait-Log 'Launcher ready' -TimeoutSeconds 30
    Start-Sleep -Milliseconds 500
    if ((Invoke-Device shell dumpsys input_method) -match 'mInputShown=true') {
        throw 'The soft keyboard opened while the launcher started.'
    }
    $null = Save-Screenshot '01-home'

    Press-Keys KEYCODE_CHANNEL_DOWN KEYCODE_CHANNEL_DOWN
    Wait-Log 'Launcher page: Settings'
    # The page is logged before Slint has applied and focused the new form. Focus starts on
    # the first section (Display); since settings save as they change there is no Save
    # button above it, so Right leads straight to its first control.
    Start-Sleep -Milliseconds 500
    Press-Keys KEYCODE_DPAD_RIGHT
    Wait-Log 'Launcher setting focus: pacing'
    for ($step = 1; $step -le $PacingSteps; $step++) {
        Press-Keys KEYCODE_DPAD_RIGHT
        Wait-Log 'Launcher setting edited: pacing' ($step - 1)
    }
    Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher setting edited: switch-tv-display-mode'
    Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher setting edited: stretch'
    $null = Save-Screenshot '02-settings'
    if ($KeepWifiDirect -or $SessionReport) {
        # Back to the list of sections, down to "During a session" (after Display, Sound and
        # Input), into its controls and down to the switches.
        Press-Keys KEYCODE_DPAD_LEFT
        Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN
        Press-Keys KEYCODE_DPAD_RIGHT
        Wait-Log 'Launcher setting focus: stats-overlay'
        # The report switch is the second control, Wi-Fi Direct the fifth.
        $below = 4
        if ($SessionReport) {
            Press-Keys KEYCODE_DPAD_DOWN
            Wait-Log 'Launcher setting focus: session-reports'
            Press-Keys KEYCODE_DPAD_CENTER
            Wait-Log 'Launcher setting edited: session-reports'
            $below = 3
        }
        if ($KeepWifiDirect) {
            $down = @('KEYCODE_DPAD_DOWN') * $below
            Press-Keys @down
            Wait-Log 'Launcher setting focus: quiet-wifi-direct'
            Press-Keys KEYCODE_DPAD_CENTER
            Wait-Log 'Launcher setting edited: quiet-wifi-direct'
        }
        $null = Save-Screenshot '02b-session-settings'
    }

    Press-Keys KEYCODE_CHANNEL_UP
    Wait-Log 'Launcher page: Profiles' 1
    # A TV's first profile asks for the display's own size, the last choice of the list, so the
    # step goes left and then back.
    Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_LEFT
    Wait-Log 'Launcher setting edited: resolution'
    $null = Save-Screenshot '03-profiles'
    # The lab sends a fixed 1080p H.264 stream. Restore the default resolution.
    Press-Keys KEYCODE_DPAD_RIGHT
    Wait-Log 'Launcher setting edited: resolution' 1
    Press-Keys KEYCODE_CHANNEL_UP KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher dialog: address'
    # The address field takes focus with the dialog, and a TV has no other way to type.
    $keyboard = [Diagnostics.Stopwatch]::StartNew()
    while (!((Invoke-Device shell dumpsys input_method) -match 'mInputShown=true')) {
        if ($keyboard.Elapsed.TotalSeconds -gt 5) { throw 'The soft keyboard did not open for the address field.' }
        Start-Sleep -Milliseconds 250
    }
    $null = Save-Screenshot '04-address'
    $null = Invoke-Device shell input text "10.0.2.2:$LabPort"
    Press-Keys KEYCODE_ENTER
    Wait-Log 'Launcher page: Pair'
    Start-Sleep -Milliseconds 800
    $homeBeforePairing = Get-LogCount 'Launcher page: Home'
    $capture = Join-Path $runDirectory 'pairing-temporary.png'
    try {
        $null = Save-Screenshot 'pairing-temporary'
        $pin = Get-PairPin $capture
        $pinFile = [IO.File]::Open($pinPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $createdPin = $true
        try {
            $pinBytes = [Text.Encoding]::ASCII.GetBytes($pin)
            $pinFile.Write($pinBytes, 0, $pinBytes.Length)
        } finally { $pinFile.Dispose() }
    } finally {
        if (Test-Path -LiteralPath $capture -PathType Leaf) { Remove-Item -LiteralPath $capture -Force }
    }
    Wait-Log 'Launcher page: Home' $homeBeforePairing 20
    Start-Sleep -Milliseconds 350
    $null = Save-Screenshot '05-paired'

    if (!$SkipStream) {
        Press-Keys KEYCODE_DPAD_RIGHT KEYCODE_DPAD_CENTER
        Wait-Log 'Stream connected' 0 25
        if ($ExpectNativeMedia) {
            Wait-LogMatch 'Native Android media video started \(AMediaCodec\)$'
            Wait-LogMatch 'Native Android media audio started \(AAudio\)$'
        } else {
            Wait-LogMatch '(?:MediaCodec .+ started|Native Android media video started \(AMediaCodec\))$'
        }
        Wait-LogMatch 'video_rendered_callback_fps=([1-9]\d*(?:\.\d+)?|0\.\d*[1-9]\d*)'
        $null = Save-Screenshot '06-stream'
        # Wi-Fi Direct listening is stopped for a stream unless the setting is off. The emulator
        # has no Wi-Fi Direct in use and answers nothing; a device says whether the listening
        # stopped. The player asks on Android 13 and later, where the device has Wi-Fi Direct.
        $wifiDirect = [int]((Invoke-Device shell getprop ro.build.version.sdk) -join '').Trim() -ge 33 -and
            [bool]((Invoke-Device shell pm list features) -match 'android\.hardware\.wifi\.direct')
        if ($KeepWifiDirect) {
            Start-Sleep -Seconds 2
            if (Get-LogLines | Where-Object { $_ -match 'Wi-Fi Direct listening' }) {
                throw 'The player asked the system to stop Wi-Fi Direct with the setting off.'
            }
        } elseif ($wifiDirect) {
            Wait-LogMatch 'Wi-Fi Direct listening: the system is asked to stop it'
            Start-Sleep -Seconds 2
            @(Get-LogLines | Where-Object { $_ -match 'Wi-Fi Direct' }) -replace '^.*Rustylight\s*:\s*', '' |
                Tee-Object -FilePath (Join-Path $runDirectory 'wifi-direct.txt')
        }
        # The remote drives the host cursor: arrows glide it, OK clicks, a held OK right-clicks.
        Test-RemoteCursor
        if ($Stall) {
            # A few more pauses, then what they cost. The first seconds are the stream starting.
            Start-Sleep -Seconds 6
            $after = 3000
            $labLines = @(Get-Content -LiteralPath $labLog)
            $pauses = @($labLines | Where-Object { $_ -match '^pause @(\d+)$' -and [long]$Matches[1] -ge $after }).Count
            $keyframes = @($labLines | Where-Object { $_ -match '^keyframe @(\d+)$' -and [long]$Matches[1] -ge $after }).Count
            "Stream pauses of $Stall ms: $pauses after the first three seconds, the client asked for $keyframes keyframes." |
                Tee-Object -FilePath (Join-Path $runDirectory 'stalls.txt')
            if ($pauses -lt 5) { throw "Only $pauses pauses of the stream were made; the check needs at least five." }
            if ($keyframes) { throw "The client asked for $keyframes keyframes over $pauses pauses of the stream." }
        }
        # Home, then the app tile (the launcher activity) again: the stream has to survive and
        # come back to the front instead of being closed with the launcher's task.
        $endedBefore = Get-LogCount 'Rustylight: Session ended'
        Press-Keys KEYCODE_HOME
        Start-Sleep -Milliseconds 1500
        $null = Invoke-Device shell am start -W -n "$package/.LauncherActivity"
        Start-Sleep -Milliseconds 1500
        $top = (Invoke-Device shell dumpsys activity activities) -join "`n"
        if ($top -notmatch 'topResumedActivity=.*PlayerActivity' -and $top -notmatch 'mResumedActivity: .*PlayerActivity') {
            throw 'Returning to the app from Home did not bring the running stream back.'
        }
        if ((Get-LogCount 'Rustylight: Session ended') -gt $endedBefore) {
            throw 'Returning to the app from Home ended the stream.'
        }
        $null = Save-Screenshot '06b-stream-after-home'
        Press-Keys KEYCODE_MENU
        $null = Save-Screenshot '06c-session-menu'
        Press-Keys KEYCODE_DPAD_RIGHT KEYCODE_DPAD_RIGHT KEYCODE_DPAD_CENTER
        Wait-LogMatch 'Rustylight: Session ended$'
        Start-Sleep -Milliseconds 700
        if ($SessionReport) {
            # The report is the app's private file, and the AVD is a user build: no root, no
            # run-as for a release build. The player writes these two lines to the log as well.
            $lines = @(Get-LogLines | ForEach-Object {
                if ($_ -match 'RustylightStats\s*:\s*(\{"type":"(?:decoder|display)".*\})\s*$') { $Matches[1] | ConvertFrom-Json }
            })
            $decoder = @($lines | Where-Object type -eq 'decoder')
            $display = @($lines | Where-Object type -eq 'display')
            if (!$decoder.Count) { throw 'The session report does not name the decoder.' }
            $started = $decoder[0]
            if (!$started.name -or $started.path -notin 'native', 'java' -or
                $started.configure_attempt -notin 0, 1, 2 -or $null -eq $started.options) {
                throw "The decoder line of the session report is incomplete: $($started | ConvertTo-Json -Compress)"
            }
            if ($ExpectNativeMedia -and $started.path -ne 'native') {
                throw "The session report says the $($started.path) media path decoded the stream."
            }
            if (!$display.Count -or $display[0].mode.width -le 0 -or $display[0].mode.refresh_hz -le 0) {
                throw 'The session report does not name the mode of the screen.'
            }
            @($decoder + $display | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 4 }) |
                Tee-Object -FilePath (Join-Path $runDirectory 'session-report-lines.txt')
        }
    }

    # The computer's Manage tile follows the lab's three app tiles.
    Press-Keys KEYCODE_DPAD_RIGHT KEYCODE_DPAD_RIGHT KEYCODE_DPAD_RIGHT KEYCODE_DPAD_RIGHT
    $menuBefore = Get-LogCount 'Launcher dialog: computer menu'
    $null = Invoke-Device shell input keyevent --duration 650 KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher dialog: computer menu' $menuBefore
    $null = Save-Screenshot '07-hold-center-menu'

    Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher dialog: rename'
    $null = Save-Screenshot '08-rename'
    $null = Invoke-Device shell input keyevent KEYCODE_MOVE_END
    $null = Invoke-Device shell input text '%sQA'
    Press-Keys KEYCODE_ENTER
    Wait-Log 'Launcher computer renamed'

    $menuBefore = Get-LogCount 'Launcher dialog: computer menu'
    Press-Keys KEYCODE_INFO
    Wait-Log 'Launcher dialog: computer menu' $menuBefore
    # Refresh, wake, rename, sort (the host's catalog is known by now), hidden apps, then forget.
    Press-Keys KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_DOWN KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher dialog: forget'
    $null = Save-Screenshot '09-forget'
    Press-Keys KEYCODE_DPAD_CENTER
    Wait-Log 'Launcher computer removed'
    $null = Save-Screenshot '10-computer-removed'
} catch {
    # What the screen showed when a step timed out: a sheet, the keyboard or another app.
    if ($null -ne $logStart) {
        try {
            $null = Save-Screenshot 'failure'
            Invoke-Device shell dumpsys window windows | Select-String 'mCurrentFocus|mFocusedApp' |
                Set-Content -LiteralPath (Join-Path $runDirectory 'failure-focus.txt')
            Invoke-Device shell dumpsys input_method | Select-String 'mInputShown|mShowRequested|mCurClient|ImeVisible' |
                Set-Content -LiteralPath (Join-Path $runDirectory 'failure-ime.txt')
        } catch {
            Write-Warning "Failure evidence incomplete: $_"
        }
    }
    throw
} finally {
    try {
        if ($null -ne $logStart) {
            Get-LogLines | Set-Content -LiteralPath (Join-Path $runDirectory 'logcat.txt')
        }
    } finally {
        try {
            if ($null -ne $lab -and !$lab.HasExited) { Stop-Process -Id $lab.Id }
            if ($createdPin -and (Test-Path -LiteralPath $pinPath)) { Remove-Item -LiteralPath $pinPath -Force }
            if (!$KeepEmulator) {
                $stopped = $null -eq $avdProcess -or $avdProcess.HasExited
                if ($null -ne $avdConsole -and !$avdConsole.HasExited) {
                    $null = & $adb -s $serial emu kill 2>$null
                    $stopped = $avdConsole.WaitForExit(10000)
                } elseif (!$stopped) {
                    Stop-Process -InputObject $avdProcess
                    $stopped = $avdProcess.WaitForExit(10000)
                }
                if ($avdHome -and $stopped) {
                    $scratch = Get-Item -LiteralPath $avdHome
                    if ($scratch.FullName -ne (Join-Path $runDirectory 'avd-home') -or
                        ($scratch.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                        throw 'The isolated AVD directory does not match the run directory.'
                    }
                    Remove-Item -LiteralPath $scratch.FullName -Recurse -Force
                }
            }
        } finally {
            if ($locked) { $fixtureLock.ReleaseMutex() }
            $fixtureLock.Dispose()
        }
    }
}

if ($SkipStream) { "Android TV UI smoke passed. The video test was skipped. Evidence in $runDirectory" }
else { "Android TV smoke passed. Evidence in $runDirectory" }
