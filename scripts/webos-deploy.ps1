#Requires -Version 7.0
<#
.SYNOPSIS
Install Rustylight on an LG TV in Developer Mode and start it, from Windows.

.DESCRIPTION
Runs ares-cli from the webOS toolbox image (build it with scripts/release/build-webos.ps1).
The TV's address and key are kept in the Docker volume rustylight-webos-ares, so -Passphrase
is needed only the first time, or after Developer Mode was turned off and on again.

On the TV: install "Developer Mode" from the LG Content Store, sign in with an LG developer
account, turn Dev Mode Status and Key Server on. The app shows the TV's IP and the passphrase.

  ./scripts/webos-deploy.ps1 -Tv 192.168.1.40 -Passphrase ABC123   # first time
  ./scripts/webos-deploy.ps1                                       # install target/webos IPK
  ./scripts/webos-deploy.ps1 -Log                                  # follow the TV's log
#>
[CmdletBinding()]
param(
    [string]$Tv,
    [string]$Passphrase,
    [string]$Ipk,
    [switch]$Log,
    [switch]$NoLaunch
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/..").Path
$image = docker image ls --format '{{.Repository}}:{{.Tag}}' 'rustylight-webos-kit' | Select-Object -First 1
if (-not $image) { throw 'No webOS toolbox image: run scripts/release/build-webos.ps1 first.' }
$ares = @('run', '--rm', '-i', '-v', 'rustylight-webos-ares:/root/.webos')
$appId = 'dev.rustylight.client'

function Invoke-Ares([string[]]$Arguments, [string]$Mount) {
    $run = $ares + ($Mount ? @('-v', $Mount) : @()) + @($image) + $Arguments
    & docker @run
    if ($LASTEXITCODE) { throw "$($Arguments[0]) failed ($LASTEXITCODE)" }
}

if ($Tv) {
    $device = "{'host':'$Tv','port':'9922','username':'prisoner'}"
    # Add, or point the existing entry at the new address.
    & docker @($ares + @($image, 'sh', '-c', "ares-setup-device -m tv -i `"$device`" 2>/dev/null || ares-setup-device -a tv -i `"$device`""))
    if ($LASTEXITCODE) { throw 'ares-setup-device failed' }
}
if ($Passphrase) {
    $run = $ares + @($image, 'ares-novacom', '-d', 'tv', '--getkey')
    $Passphrase | & docker @run
    if ($LASTEXITCODE) { throw 'Could not get the key from the TV: is Key Server on?' }
}
if ($Log) {
    Invoke-Ares @('ares-log', '-d', 'tv', '-f')
    return
}
if (-not $Ipk) {
    $latest = Get-ChildItem -LiteralPath (Join-Path $root 'target/webos') -Filter '*.ipk' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime | Select-Object -Last 1
    if (-not $latest) { throw 'No IPK in target/webos: run scripts/release/build-webos.ps1.' }
    $Ipk = $latest.FullName
}
$file = Get-Item -LiteralPath $Ipk
Invoke-Ares @('ares-install', '-d', 'tv', "/ipk/$($file.Name)") "$($file.DirectoryName):/ipk:ro"
Write-Host "Installed $($file.Name)"
if (-not $NoLaunch) {
    Invoke-Ares @('ares-launch', '-d', 'tv', $appId)
}
