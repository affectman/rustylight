<#
.SYNOPSIS
Hands the Android release key to GitHub Actions, so that release.yml (and android.yml for
android-v* tags) sign the APKs.

.DESCRIPTION
Run once by the maintainer, as the Windows user that holds the key (scripts/android-release.ps1
-CreateKey made it in %APPDATA%\Rustylight-release, with its password sealed by DPAPI), and with
`gh` signed in to an account that administers the repository. It:

  1. creates the environment `android-signing`, which only `v*` and `android-v*` tags may use;
  2. stores the keystore and its password there as RUSTYLIGHT_ANDROID_KEYSTORE_BASE64,
     RUSTYLIGHT_ANDROID_STORE_PASSWORD, RUSTYLIGHT_ANDROID_KEY_PASSWORD and
     RUSTYLIGHT_ANDROID_KEY_ALIAS;
  3. sets RUSTYLIGHT_ANDROID_CERT_SHA256, the certificate both workflows check every APK
     against, and the repository variable RUSTYLIGHT_CI_SIGN_RELEASES to 1.

Nothing secret is printed; only the certificate's fingerprint, which is public.

  pwsh -File scripts/android-ci-signing.ps1
#>
[CmdletBinding()]
param([string]$Repository = 'affectman/rustylight')
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:APPDATA 'Rustylight-release'
$store = Join-Path $dir 'android-release.p12'
$sealed = Join-Path $dir 'android-release.password.dpapi'
$alias = 'rustylight'
foreach ($path in $store, $sealed) { if (!(Test-Path -LiteralPath $path)) { throw "Missing $path" } }

function Invoke-Gh {
    & gh @args
    if ($LASTEXITCODE) { throw "gh $($args -join ' ') failed" }
}

Add-Type -AssemblyName System.Security
$password = [Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect(
        [IO.File]::ReadAllBytes($sealed), $null, 'CurrentUser'))
$cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($store, $password)
$fingerprint = [Convert]::ToHexString($cert.GetCertHash([Security.Cryptography.HashAlgorithmName]::SHA256)).ToLower()
$cert.Dispose()

Invoke-Gh api --silent -X PUT "repos/$Repository/environments/android-signing" `
    -F 'deployment_branch_policy[protected_branches]=false' -F 'deployment_branch_policy[custom_branch_policies]=true'
$existing = @(gh api "repos/$Repository/environments/android-signing/deployment-branch-policies" --jq '.branch_policies[] | .type + ":" + .name')
foreach ($pattern in 'v*', 'android-v*') {
    if ("tag:$pattern" -notin $existing) {
        Invoke-Gh api --silent -X POST "repos/$Repository/environments/android-signing/deployment-branch-policies" -f "name=$pattern" -f type=tag
    }
}

[Convert]::ToBase64String([IO.File]::ReadAllBytes($store)) |
    gh secret set RUSTYLIGHT_ANDROID_KEYSTORE_BASE64 --env android-signing --repo $Repository
if ($LASTEXITCODE) { throw 'Could not store the keystore' }
foreach ($name in 'RUSTYLIGHT_ANDROID_STORE_PASSWORD', 'RUSTYLIGHT_ANDROID_KEY_PASSWORD') {
    $password | gh secret set $name --env android-signing --repo $Repository
    if ($LASTEXITCODE) { throw "Could not store $name" }
}
$password = $null
$alias | gh secret set RUSTYLIGHT_ANDROID_KEY_ALIAS --env android-signing --repo $Repository
if ($LASTEXITCODE) { throw 'Could not store the alias' }
Invoke-Gh variable set RUSTYLIGHT_ANDROID_CERT_SHA256 --env android-signing --body $fingerprint --repo $Repository
Invoke-Gh variable set RUSTYLIGHT_CI_SIGN_RELEASES --body 1 --repo $Repository
"Android signing is set up for $Repository. Certificate SHA-256: $fingerprint"
