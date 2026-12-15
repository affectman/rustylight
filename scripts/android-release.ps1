<#
.SYNOPSIS
The stable Android signing key of Rustylight, and the signed release APKs.

.DESCRIPTION
Android installs an update only when it is signed with the same key as the
installed app, so this key signs every release from 1.0.0 on. Losing it means
users must uninstall Rustylight before the next version installs.

The key is an RSA-4096 PKCS#12 store in %APPDATA%\Rustylight-release. Its
random password is sealed with DPAPI for the current Windows user next to it
and never printed.

  -CreateKey        makes the store once and prints the certificate's SHA-256.
  -BackupKey <dir>  copies the store and writes its password into <dir>, for
                    an offline copy. Keep that directory off this computer.
  (default)         builds the release APKs with Gradle (the "preview" build
                    type, a release build), signs them with this key, checks
                    each signature and copies them to -OutputDirectory as
                    Rustylight-android-<abi>.apk.
#>
[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
    [Parameter(ParameterSetName = 'Create', Mandatory)][switch]$CreateKey,
    [Parameter(ParameterSetName = 'Backup', Mandatory)][string]$BackupKey,
    [Parameter(ParameterSetName = 'Build', Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
$root = Split-Path $PSScriptRoot -Parent
$dir = Join-Path $env:APPDATA 'Rustylight-release'
$store = Join-Path $dir 'android-release.p12'
$sealed = Join-Path $dir 'android-release.password.dpapi'
$alias = 'rustylight'

function Get-Password {
    if (!(Test-Path -LiteralPath $store) -or !(Test-Path -LiteralPath $sealed)) {
        throw "No Android release key in $dir. Run scripts/android-release.ps1 -CreateKey once."
    }
    $bytes = [Security.Cryptography.ProtectedData]::Unprotect(
        [IO.File]::ReadAllBytes($sealed), $null, 'CurrentUser')
    [Text.Encoding]::UTF8.GetString($bytes)
}

function Get-Fingerprint([string]$Password) {
    $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($store, $Password)
    try { $cert.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256) } finally { $cert.Dispose() }
}

function Find-Keytool {
    foreach ($candidate in @($env:JAVA_HOME | Where-Object { $_ } | ForEach-Object { Join-Path $_ 'bin/keytool.exe' })) {
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    (Get-Command keytool -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
}

function Find-Sdk {
    $sdk = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA 'Android/Sdk')) |
        Where-Object { $_ -and (Test-Path -LiteralPath (Join-Path $_ 'build-tools')) } | Select-Object -First 1
    if (!$sdk) { throw 'Android SDK not found: set ANDROID_HOME.' }
    $sdk
}

function Find-Apksigner {
    $tools = Get-ChildItem -LiteralPath (Join-Path (Find-Sdk) 'build-tools') -Directory |
        Sort-Object { [version]($_.Name -replace '[^0-9.].*$', '') } -Descending
    foreach ($tool in $tools) {
        $signer = Join-Path $tool.FullName 'apksigner.bat'
        if (Test-Path -LiteralPath $signer) { return $signer }
    }
    throw 'apksigner not found in the Android SDK build-tools.'
}

switch ($PSCmdlet.ParameterSetName) {
    'Create' {
        if (Test-Path -LiteralPath $store) { throw "$store already exists. It signs released APKs: keep it." }
        New-Item -ItemType Directory -Force $dir | Out-Null
        $random = [byte[]]::new(24)
        [Security.Cryptography.RandomNumberGenerator]::Fill($random)
        $password = [Convert]::ToBase64String($random).TrimEnd('=').Replace('+', 'A').Replace('/', 'B')
        [IO.File]::WriteAllBytes($sealed, [Security.Cryptography.ProtectedData]::Protect(
                [Text.Encoding]::UTF8.GetBytes($password), $null, 'CurrentUser'))
        $env:RUSTYLIGHT_KEYTOOL_PASSWORD = $password
        try {
            & (Find-Keytool) -genkeypair -noprompt -storetype PKCS12 -keystore $store `
                -storepass:env RUSTYLIGHT_KEYTOOL_PASSWORD -keypass:env RUSTYLIGHT_KEYTOOL_PASSWORD `
                -alias $alias -keyalg RSA -keysize 4096 -sigalg SHA256withRSA -validity 10000 `
                -dname 'CN=Rustylight, O=Rustylight' 2>&1 | Out-Null
            if ($LASTEXITCODE) { throw "keytool exited with code $LASTEXITCODE" }
        } finally {
            Remove-Item Env:RUSTYLIGHT_KEYTOOL_PASSWORD -ErrorAction SilentlyContinue
        }
        Write-Output "Created the Rustylight Android release key in $dir."
        Write-Output "Certificate SHA-256: $(Get-Fingerprint $password)"
        Write-Output 'Back it up now: scripts/android-release.ps1 -BackupKey <directory off this computer>.'
    }
    'Backup' {
        $password = Get-Password
        New-Item -ItemType Directory -Force $BackupKey | Out-Null
        Copy-Item -LiteralPath $store -Destination (Join-Path $BackupKey 'android-release.p12')
        [IO.File]::WriteAllText((Join-Path $BackupKey 'android-release.password.txt'),
            "Store and key password of android-release.p12 (alias $alias):`n$password`n")
        Write-Output "Copied the key and its password to $BackupKey. Keep them offline."
    }
    'Build' {
        $password = Get-Password
        $expected = Get-Fingerprint $password
        $output = (New-Item -ItemType Directory -Force $OutputDirectory).FullName
        # Gradle needs the SDK too; without local.properties it reads ANDROID_HOME.
        if (!$env:ANDROID_HOME) { $env:ANDROID_HOME = Find-Sdk }
        $env:RUSTYLIGHT_ANDROID_SIGNING_REQUIRED = '1'
        $env:RUSTYLIGHT_ANDROID_KEYSTORE = $store
        $env:RUSTYLIGHT_ANDROID_STORE_PASSWORD = $password
        $env:RUSTYLIGHT_ANDROID_KEY_ALIAS = $alias
        $env:RUSTYLIGHT_ANDROID_KEY_PASSWORD = $password
        $android = Join-Path $root 'clients/android'
        $apks = Join-Path $android 'app/build/outputs/apk/preview'
        try {
            if (Test-Path -LiteralPath $apks) { Remove-Item -LiteralPath $apks -Recurse -Force }
            Push-Location $android
            try {
                & ./gradlew.bat --no-daemon --max-workers=2 :app:assemblePreview
                if ($LASTEXITCODE) { throw "Gradle exited with code $LASTEXITCODE" }
            } finally { Pop-Location }
        } finally {
            foreach ($name in 'SIGNING_REQUIRED', 'KEYSTORE', 'STORE_PASSWORD', 'KEY_ALIAS', 'KEY_PASSWORD') {
                Remove-Item "Env:RUSTYLIGHT_ANDROID_$name" -ErrorAction SilentlyContinue
            }
        }
        $signer = Find-Apksigner
        $built = @(Get-ChildItem -LiteralPath $apks -Filter 'app-*-preview.apk')
        if ($built.Count -ne 3) { throw "Expected three APKs, found $($built.Count) in $apks" }
        # R8 drops what only the Rust library calls unless proguard-rules.pro keeps it.
        & python -B (Join-Path $root 'scripts/check-jni-names.py') @($built.FullName)
        if ($LASTEXITCODE) { throw 'A release APK lacks a class or method the native library calls by name' }
        foreach ($apk in $built) {
            $abi = $apk.Name -replace '^app-(.+)-preview\.apk$', '$1'
            $report = & $signer verify --print-certs $apk.FullName 2>&1
            if ($LASTEXITCODE) { throw "apksigner rejected $($apk.Name): $report" }
            # "Signer #1 certificate SHA-256 digest" before build-tools 37, "V2 Signer: certificate ..." since.
            $digests = @($report | Select-String 'certificate SHA-256 digest: ([0-9a-f]{64})' |
                    ForEach-Object { $_.Matches[0].Groups[1].Value.ToUpperInvariant() } | Sort-Object -Unique)
            if ($digests.Count -ne 1 -or $digests[0] -ne $expected) {
                throw "$($apk.Name) is not signed with the release key alone: $($digests -join ', ')"
            }
            $target = Join-Path $output "Rustylight-android-$abi.apk"
            Copy-Item -LiteralPath $apk.FullName -Destination $target -Force
            Write-Output "$target · signed $expected"
        }
    }
}
