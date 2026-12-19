param([string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot/..").Path
. "$PSScriptRoot/env.ps1"
$package = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $repo 'target/package' }
$stage = Join-Path $repo 'target/windows-installer'
$cache = Join-Path $repo 'target/package-tools'
New-Item -ItemType Directory -Force -Path $stage,$package,$cache | Out-Null

Push-Location $repo
try {
    & cargo build --release --locked -p rustylight --target-dir (Join-Path $repo 'target')
    if ($LASTEXITCODE) { throw 'Desktop release build failed' }
    $metadata = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not read package version' }
} finally { Pop-Location }
$version = ($metadata.packages | Where-Object name -eq rustylight).version
$exe = Join-Path $repo 'target/release/rustylight.exe'
$cli = Join-Path $repo 'target/release/rustylight-cli.exe'

# The license and the notices of every component the client links travel with it.
$license = Join-Path $stage 'LICENSE.txt'
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination $license -Force
$notices = Join-Path $stage 'THIRD-PARTY-NOTICES.txt'
& python -I (Join-Path $repo 'scripts/package-notices.py') x86_64-pc-windows-msvc $notices
if ($LASTEXITCODE) { throw 'Third-party notices failed' }

# Portable WiX compiler, pinned independently from the build machine's PATH.
$digest = '6AC824E1642D6F7277D0ED7EA09411A508F6116BA6FAE0AA5F2C7DAA2FF43D31'
$archive = Join-Path $cache 'wix314-binaries.zip'
if (!(Test-Path $archive)) {
    # GitHub drops a download now and then: one such drop hung a build of main for a quarter
    # of an hour and failed it. Give up on a silent connection, try again, and keep a
    # partial file from being taken for the archive the next time.
    $partial = "$archive.part"
    foreach ($attempt in 1..4) {
        try {
            Invoke-WebRequest 'https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip' `
                -OutFile $partial -ConnectionTimeoutSeconds 30 -OperationTimeoutSeconds 60
            break
        } catch {
            if ($attempt -eq 4) { throw }
            Write-Host "WiX download, attempt $attempt`: $($_.Exception.Message)"
            Start-Sleep -Seconds (5 * $attempt)
        }
    }
    Move-Item -LiteralPath $partial -Destination $archive -Force
}
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne $digest) { throw 'WiX archive checksum mismatch' }
$wix = Join-Path $cache 'wix314'
Expand-Archive -LiteralPath $archive -DestinationPath $wix -Force

# Ship exactly the Visual C++ runtime DLLs imported by this build and their dependencies.
$redist = Get-ChildItem -Path (Join-Path $env:VCToolsRedistDir 'x64/Microsoft.VC*.CRT') -Directory | Select-Object -First 1
$payload = [ordered]@{'ClientExecutable' = $exe; 'CliExecutable' = $cli}
$remaining = [Collections.Generic.Queue[string]]::new()
$remaining.Enqueue($exe)
$remaining.Enqueue($cli)
$imports = [Collections.Generic.List[string]]::new()
$imports.Add('<File Id="CliExecutable" Source="' + [System.Security.SecurityElement]::Escape($cli) + '" />')
foreach ($document in @{ 'License' = $license; 'ThirdPartyNotices' = $notices }.GetEnumerator()) {
    $payload[$document.Key] = $document.Value
    $imports.Add('<File Id="' + $document.Key + '" Source="' + [System.Security.SecurityElement]::Escape($document.Value) + '" />')
}
while ($remaining.Count) {
    $deps = & dumpbin /nologo /dependents $remaining.Dequeue()
    if ($LASTEXITCODE) { throw 'Cannot inspect executable dependencies' }
    foreach ($line in $deps) {
        $name = $line.Trim()
        if ($name -notmatch '^[a-zA-Z0-9_-]+\.dll$') { continue }
        if ($name -match '^(MSVCP|VCRUNTIME|CONCRT|VCOMP)[0-9]') {
            $id = 'Runtime_' + ($name.ToLowerInvariant() -replace '\.','_')
            if ($payload.Contains($id)) { continue }
            if (!$redist) { throw "Visual C++ redistributable folder missing for $name" }
            $file = (Get-Item -LiteralPath (Join-Path $redist.FullName $name)).FullName
            $payload[$id] = $file
            $remaining.Enqueue($file)
            $imports.Add('<File Id="' + $id + '" Source="' + [System.Security.SecurityElement]::Escape($file) + '" />')
        } elseif ($name -notmatch '^(api-|ext-)' -and !(Test-Path -LiteralPath (Join-Path $env:SystemRoot "System32/$name"))) {
            throw "Unpackaged native dependency: $name"
        }
    }
}
$include = '<Include xmlns="http://schemas.microsoft.com/wix/2006/wi">' + ($imports -join "`n") + '</Include>'
$include | Set-Content -LiteralPath (Join-Path $stage 'runtimes.wxi') -Encoding utf8NoBOM
$obj = Join-Path $stage 'Rustylight.wixobj'
$msi = Join-Path $package 'Rustylight-windows-x64.msi'
& "$wix/candle.exe" -nologo "-I$stage" "-dProductVersion=$version" "-dClientExe=$exe" -out $obj (Join-Path $repo 'clients/desktop/packaging/windows/Rustylight.wxs')
if ($LASTEXITCODE) { throw 'WiX compilation failed' }
& "$wix/light.exe" -nologo -spdb -out $msi $obj
if ($LASTEXITCODE) { throw 'WiX linking or validation failed' }

# Decompile and unpack, without registering or installing the MSI on this host.
$inspect = Join-Path $stage ([Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $inspect | Out-Null
& "$wix/dark.exe" -nologo -x $inspect -out (Join-Path $inspect 'product.wxs') $msi
if ($LASTEXITCODE) { throw 'MSI unpack failed' }
[xml]$product = Get-Content -Raw -LiteralPath (Join-Path $inspect 'product.wxs')
$names = [Xml.XmlNamespaceManager]::new($product.NameTable)
$names.AddNamespace('w', 'http://schemas.microsoft.com/wix/2006/wi')
if (!$product.SelectSingleNode("//w:Package[@Platform='x64' and @InstallPrivileges='limited']", $names) -or
    !$product.SelectSingleNode("//w:Directory[@Id='LocalAppDataFolder']//w:RegistryValue[@Root='HKCU' and @KeyPath='yes']", $names) -or
    !$product.SelectSingleNode("//w:Shortcut[@Target='[#ClientExecutable]' and @Directory='ProgramMenuFolder']", $names) -or
    $product.SelectSingleNode("//w:Property[@Id='ALLUSERS']", $names)) {
    throw 'MSI package architecture, per-user scope or Start menu shortcut failed verification'
}
foreach ($id in $payload.Keys) {
    $actual = Get-FileHash -LiteralPath (Join-Path $inspect "File/$id")
    if ($actual.Hash -ne (Get-FileHash -LiteralPath $payload[$id]).Hash) { throw "MSI payload mismatch: $id" }
}
$hash = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $([IO.Path]::GetFileName($msi))" | Set-Content -LiteralPath "$msi.sha256" -Encoding ascii
Write-Output "Verified $msi ($($payload.Count) payload files, SHA-256 $hash)"

$zip = Join-Path $package 'Rustylight-windows-x64-portable.zip'
Compress-Archive -LiteralPath ([string[]]$payload.Values) -DestinationPath $zip -Force
$portable = Join-Path $inspect 'portable'
Expand-Archive -LiteralPath $zip -DestinationPath $portable
foreach ($source in $payload.Values) {
    $extracted = Join-Path $portable ([IO.Path]::GetFileName($source))
    if ((Get-FileHash -LiteralPath $extracted).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
        throw "Portable ZIP payload mismatch: $extracted"
    }
}
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $([IO.Path]::GetFileName($zip))" | Set-Content -LiteralPath "$zip.sha256" -Encoding ascii
Write-Output "Verified $zip ($($payload.Count) payload files, SHA-256 $hash)"
