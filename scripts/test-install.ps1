# Local rehearsal for scripts/install.ps1.
#
# Uses disposable directories only: the owner's real PATH, installations and
# application data are never touched (the cargo/npm channel detection is
# exercised against a temporary fake profile).
#
# Covers: fresh install, reinstall, upgrade across genuinely distinct binaries,
# collision refusal, preservation of unrelated and user-modified files,
# rollback after a failed upgrade, strict version rejection, checksums, unsafe
# destinations, junctions, missing/invalid ownership records, uninstall
# integrity, repeated install/remove cycles, paths with spaces and Unicode,
# other-channel detection and architecture refusal.
#
#   powershell -ExecutionPolicy Bypass -File scripts\test-install.ps1
#
# Requires a release build (cargo build --release --locked).
[CmdletBinding()]
param(
    [string]$Binary
)

$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent
if ([string]::IsNullOrEmpty($Binary)) {
    $Binary = Join-Path $repo "target\release\recall.exe"
}
$installer = Join-Path $PSScriptRoot "install.ps1"
$manifestName = "recall-install.json"
if (-not (Test-Path -LiteralPath $Binary)) {
    throw "native binary not found: $Binary (run: cargo build --release --locked)"
}

$root = Join-Path ([System.IO.Path]::GetTempPath()) ("recall-installer-test-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $root | Out-Null

$failures = 0
function Check([string]$Name, [bool]$Condition, [string]$Detail = "") {
    if ($Condition) {
        Write-Host "ok   $Name" -ForegroundColor Green
    } else {
        Write-Host "FAIL $Name $Detail" -ForegroundColor Red
        $script:failures++
    }
}

$realVersion = ((& $Binary --version) -replace "^recall\s+", "").Trim()
if ([string]::IsNullOrEmpty($realVersion)) { throw "the binary did not report a version" }

# A second version with the same string length, so the version bytes in a
# copy of the executable can be replaced without shifting anything. Bumping
# the last number (or lowering it when the width would change) keeps it valid.
function New-AlternateVersion([string]$Version) {
    $match = [regex]::Match($Version, '(\d+)(?!.*\d)')
    if (-not $match.Success) { throw "cannot derive an alternate version from $Version" }
    $number = [int]$match.Value
    $candidate = $number + 1
    if (("$candidate").Length -ne $match.Value.Length) { $candidate = $number - 1 }
    if ($candidate -lt 0 -or "$candidate".Length -ne $match.Value.Length) {
        throw "cannot derive an alternate version from $Version"
    }
    return $Version.Substring(0, $match.Index) + "$candidate" + $Version.Substring($match.Index + $match.Value.Length)
}

# Produce a genuinely distinct executable that reports one exact version: the
# real binary with its embedded version bytes replaced. Latin-1 maps every
# byte to one char, so the round trip is lossless. The copy is verified by
# running it - a patch that did not take effect fails the rehearsal.
function New-VersionedBinary([string]$Version, [string]$Directory) {
    if ($Version -eq $realVersion) { return $Binary }
    $out = Join-Path $Directory ("recall-$Version.exe")
    $encoding = [System.Text.Encoding]::GetEncoding(28591)
    $text = $encoding.GetString([System.IO.File]::ReadAllBytes($Binary))
    if (-not $text.Contains($realVersion)) { throw "the version string is not in the binary" }
    [System.IO.File]::WriteAllBytes($out, $encoding.GetBytes($text.Replace($realVersion, $Version)))
    $reported = ((& $out --version) -replace "^recall\s+", "").Trim()
    if ($reported -ne $Version) { throw "the versioned copy reports '$reported', expected '$Version'" }
    return $out
}

function New-Artifact {
    param(
        [string]$Version,
        [string]$Exe,
        [switch]$OmitDocuments,
        [switch]$OmitExe
    )
    $name = "recall-$Version-x86_64-pc-windows-msvc.zip"
    $zip = Join-Path $root ("artifact-" + [guid]::NewGuid().ToString("N") + ".zip")
    $content = Join-Path $root ("content-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $content | Out-Null
    if (-not $OmitExe) { Copy-Item -LiteralPath $Exe -Destination (Join-Path $content "recall.exe") }
    if (-not $OmitDocuments) {
        Copy-Item -LiteralPath (Join-Path $repo "LICENSE") -Destination (Join-Path $content "LICENSE")
        Copy-Item -LiteralPath (Join-Path $repo "README.md") -Destination (Join-Path $content "README.md")
    }
    Set-Content -LiteralPath (Join-Path $content "version.txt") -Value $Version
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($content, $zip)
    # The installer infers the version from the archive name in local mode.
    $named = Join-Path $root $name
    if (Test-Path -LiteralPath $named) { Remove-Item -LiteralPath $named -Force }
    Move-Item -LiteralPath $zip -Destination $named
    return $named
}

function Get-Sha([string]$File) {
    return (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Invoke-Installer {
    param([hashtable]$Arguments)
    try {
        $output = & $installer @Arguments *>&1 | Out-String
        return @{ Code = 0; Output = $output }
    } catch {
        return @{ Code = 1; Output = $_.Exception.Message }
    }
}

function New-Dir([string]$Relative) {
    $path = Join-Path $root $Relative
    New-Item -ItemType Directory -Force -Path $path | Out-Null
    return [System.IO.Path]::GetFullPath($path).TrimEnd('\')
}

try {
    $installDir = New-Dir "Prögram Files\Recall"
    $exe = Join-Path $installDir "recall.exe"

    Write-Host "fresh install"
    $artifact = New-Artifact -Version $realVersion -Exe $Binary
    $sha = Get-Sha $artifact
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $installDir; PathScope = "Process" }
    Check "install succeeds" ($result.Code -eq 0) $result.Output
    Check "executable exists in a path with spaces and Unicode" (Test-Path -LiteralPath $exe)
    Check "the executable runs" ((& $exe --version) -match "^recall ")
    Check "the install directory joined the process PATH" ($env:Path -split ";" -contains $installDir)
    Check "an ownership manifest is written" (Test-Path -LiteralPath (Join-Path $installDir $manifestName))
    $manifest = Get-Content -LiteralPath (Join-Path $installDir $manifestName) -Raw | ConvertFrom-Json
    Check "the manifest records the installed version" ($manifest.version -eq $realVersion) "got $($manifest.version)"

    Write-Host "reinstall"
    $before = Get-Sha $exe
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $installDir; PathScope = "Process" }
    Check "reinstalling the same version is a no-op" ($result.Code -eq 0) $result.Output
    Check "the reinstall did not rewrite the executable" ((Get-Sha $exe) -eq $before)
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $installDir; PathScope = "Process"; Force = $true }
    Check "a forced reinstall of the same version succeeds" ($result.Code -eq 0) $result.Output

    Write-Host "collisions with unrelated files"
    $collisionDir = New-Dir "collision"
    Set-Content -LiteralPath (Join-Path $collisionDir "README.md") -Value "UNRELATED README"
    Set-Content -LiteralPath (Join-Path $collisionDir "LICENSE") -Value "UNRELATED LICENSE"
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $collisionDir; PathScope = "None" }
    Check "an unrelated README.md/LICENSE blocks installation" ($result.Code -ne 0) $result.Output
    Check "the unrelated README.md is untouched" ((Get-Content -LiteralPath (Join-Path $collisionDir "README.md")) -eq "UNRELATED README")
    Check "the unrelated LICENSE is untouched" ((Get-Content -LiteralPath (Join-Path $collisionDir "LICENSE")) -eq "UNRELATED LICENSE")
    Check "no manifest is written over a collision" (-not (Test-Path -LiteralPath (Join-Path $collisionDir $manifestName)))

    $unownedExeDir = New-Dir "unowned-exe"
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $unownedExeDir "recall.exe")
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $unownedExeDir; PathScope = "None" }
    Check "an unowned recall.exe blocks installation" ($result.Code -ne 0) $result.Output
    $result = Invoke-Installer @{ ArtifactPath = $artifact; Checksum = $sha; Version = $realVersion; InstallDir = $unownedExeDir; PathScope = "None"; Force = $true }
    Check "-Force never overwrites an unowned executable" ($result.Code -ne 0) $result.Output

    Write-Host "upgrade between genuinely distinct versions"
    $upgradeDir = New-Dir "upgrade"
    $fixtureRoot = New-Dir "fixtures"
    $upgradeVersion = New-AlternateVersion $realVersion
    $upgradedBinary = New-VersionedBinary $upgradeVersion $fixtureRoot
    $artifact1 = New-Artifact -Version $realVersion -Exe $Binary
    $artifact2 = New-Artifact -Version $upgradeVersion -Exe $upgradedBinary
    $sha1 = Get-Sha $artifact1
    $sha2 = Get-Sha $artifact2
    Check "the two versions are different binaries" ((Get-Sha $Binary) -ne (Get-Sha $upgradedBinary))
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "the first version installs" ($result.Code -eq 0) $result.Output
    Set-Content -LiteralPath (Join-Path $upgradeDir "user-marker.txt") -Value "kept"
    $result = Invoke-Installer @{ ArtifactPath = $artifact2; Checksum = $sha2; Version = $upgradeVersion; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "the upgrade succeeds" ($result.Code -eq 0) $result.Output
    Check "the executable really changed version" ((& (Join-Path $upgradeDir "recall.exe") --version) -eq "recall $upgradeVersion")
    Check "unrelated files in the install directory are preserved" (Test-Path -LiteralPath (Join-Path $upgradeDir "user-marker.txt"))

    Write-Host "version integrity"
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = "0.9.9-test"; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "a wrong version with a valid checksum is rejected" ($result.Code -ne 0) $result.Output
    Check "the previous installation survives a version mismatch" ((& (Join-Path $upgradeDir "recall.exe") --version) -eq "recall $upgradeVersion")
    $command = "& '$installer' -ArtifactPath '$artifact1' -Checksum '$sha1' -Version '0.9.9-test' -InstallDir '$upgradeDir' -PathScope None"
    $ErrorActionPreference = "Continue"
    $childOutput = & powershell -NoProfile -ExecutionPolicy Bypass -Command $command 2>&1
    $childCode = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    Check "the version mismatch exits nonzero from a real process" ($childCode -ne 0) "exit $childCode"
    Check "the mismatch names both versions" (($childOutput -join "`n") -match [regex]::Escape($realVersion) -and ($childOutput -join "`n") -match "0\.9\.9-test")
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = "not-a-version"; InstallDir = $upgradeDir; PathScope = "None" }
    Check "a malformed version is rejected" ($result.Code -ne 0) $result.Output
    $noExe = New-Artifact -Version $upgradeVersion -Exe $upgradedBinary -OmitExe
    $result = Invoke-Installer @{ ArtifactPath = $noExe; Checksum = (Get-Sha $noExe); Version = $upgradeVersion; InstallDir = $upgradeDir; PathScope = "None" }
    Check "an archive without recall.exe is rejected" ($result.Code -ne 0) $result.Output
    $broken = Join-Path $fixtureRoot "broken.exe"
    Set-Content -LiteralPath $broken -Value "this is not an executable"
    $brokenArtifact = New-Artifact -Version $upgradeVersion -Exe $broken
    $result = Invoke-Installer @{ ArtifactPath = $brokenArtifact; Checksum = (Get-Sha $brokenArtifact); Version = $upgradeVersion; InstallDir = $upgradeDir; PathScope = "None" }
    Check "an executable that cannot report its version is rejected" ($result.Code -ne 0) $result.Output
    Check "the previous installation survives every rejected artifact" ((& (Join-Path $upgradeDir "recall.exe") --version) -eq "recall $upgradeVersion")

    Write-Host "checksums"
    $result = Invoke-Installer @{ ArtifactPath = $artifact2; Checksum = $sha1; Version = $upgradeVersion; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "a wrong checksum fails" ($result.Code -ne 0)
    Check "the previous installation survives a bad checksum" (Test-Path -LiteralPath (Join-Path $upgradeDir "recall.exe"))
    $result = Invoke-Installer @{ ArtifactPath = (Join-Path $root "missing.zip"); Checksum = $sha2; InstallDir = $upgradeDir; PathScope = "None" }
    Check "a missing artifact fails" ($result.Code -ne 0)
    $result = Invoke-Installer @{ ArtifactPath = $artifact2; InstallDir = $upgradeDir; PathScope = "None" }
    Check "a missing checksum fails closed" ($result.Code -ne 0)

    Write-Host "modified managed files"
    Set-Content -LiteralPath (Join-Path $upgradeDir "README.md") -Value "EDITED BY THE USER"
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "a downgrade with a user-modified README still succeeds" ($result.Code -eq 0) $result.Output
    Check "the user-modified README is preserved" ((Get-Content -LiteralPath (Join-Path $upgradeDir "README.md")) -eq "EDITED BY THE USER")
    $pathBefore = @($env:Path -split ";" | Where-Object { $_ -ne $upgradeDir })
    $result = Invoke-Installer @{ Uninstall = $true; InstallDir = $upgradeDir; PathScope = "Process" }
    Check "uninstall succeeds" ($result.Code -eq 0) $result.Output
    Check "the owned executable is removed" (-not (Test-Path -LiteralPath (Join-Path $upgradeDir "recall.exe")))
    Check "the modified README survives uninstall" (Test-Path -LiteralPath (Join-Path $upgradeDir "README.md"))
    Check "unknown files are left in place" (Test-Path -LiteralPath (Join-Path $upgradeDir "user-marker.txt"))
    Check "the install directory leaves the process PATH" (-not ($env:Path -split ";" -contains $upgradeDir))
    $pathAfter = @($env:Path -split ";")
    $lostEntries = @($pathBefore | Where-Object { $_ -ne "" -and $pathAfter -notcontains $_ })
    Check "unrelated PATH entries survive uninstall" ($lostEntries.Count -eq 0) ($lostEntries -join ";")
    Check "the manifest is removed" (-not (Test-Path -LiteralPath (Join-Path $upgradeDir $manifestName)))

    Write-Host "missing or invalid ownership records"
    $orphanDir = New-Dir "orphan"
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $orphanDir "recall.exe")
    $result = Invoke-Installer @{ Uninstall = $true; InstallDir = $orphanDir; PathScope = "None" }
    Check "uninstall without a manifest deletes nothing" (Test-Path -LiteralPath (Join-Path $orphanDir "recall.exe"))
    $invalidDir = New-Dir "invalid-manifest"
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $invalidDir "recall.exe")
    Set-Content -LiteralPath (Join-Path $invalidDir $manifestName) -Value "{ not json"
    $result = Invoke-Installer @{ Uninstall = $true; InstallDir = $invalidDir; PathScope = "None" }
    Check "uninstall with an invalid manifest deletes nothing" (Test-Path -LiteralPath (Join-Path $invalidDir "recall.exe"))
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $invalidDir; PathScope = "None" }
    Check "install over an invalid manifest is refused" ($result.Code -ne 0) $result.Output

    Write-Host "unsafe destinations"
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = "relative\Recall"; PathScope = "None" }
    Check "a relative destination is refused" ($result.Code -ne 0) $result.Output
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = "C:\"; PathScope = "None" }
    Check "a drive root is refused" ($result.Code -ne 0) $result.Output
    $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $env:USERPROFILE; PathScope = "None" }
    Check "the user profile root is refused" ($result.Code -ne 0) $result.Output
    $junctionTarget = New-Dir "junction-target"
    $junction = Join-Path $root "junction-link"
    cmd /c mklink /J "$junction" "$junctionTarget" | Out-Null
    if (Test-Path -LiteralPath $junction) {
        $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $junction; PathScope = "None" }
        Check "a junction destination is refused" ($result.Code -ne 0) $result.Output
        Check "nothing was written through the junction" (-not (Test-Path -LiteralPath (Join-Path $junctionTarget "recall.exe")))
        [System.IO.Directory]::Delete($junction)
    } else {
        Check "a junction destination is refused" $false "could not create a junction"
    }

    Write-Host "other installation channels"
    $npmBin = New-Dir "npm-global-bin"
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $npmBin "recall.exe")
    $savedPath = $env:Path
    try {
        $env:Path = "$npmBin;$env:Path"
        $npmDir = New-Dir "npm-channel"
        $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $npmDir; PathScope = "None" }
        Check "an existing npm-style channel on PATH is reported" ($result.Code -eq 0 -and $result.Output -match "another Recall is installed")
        Check "the npm-style channel is untouched" (Test-Path -LiteralPath (Join-Path $npmBin "recall.exe"))
        $result = Invoke-Installer @{ Uninstall = $true; InstallDir = $npmDir; PathScope = "None" }
    } finally {
        $env:Path = $savedPath
    }
    $fakeProfile = New-Dir "fake-profile"
    $cargoBin = Join-Path $fakeProfile ".cargo\bin"
    New-Item -ItemType Directory -Force -Path $cargoBin | Out-Null
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $cargoBin "recall.exe")
    $savedProfile = $env:USERPROFILE
    try {
        $env:USERPROFILE = $fakeProfile
        $otherDir = New-Dir "other-channel"
        $result = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $otherDir; PathScope = "None" }
        Check "an existing cargo channel is reported" ($result.Code -eq 0 -and $result.Output -match "another Recall is installed")
        Check "the other channel is untouched" (Test-Path -LiteralPath (Join-Path $cargoBin "recall.exe"))
    } finally {
        $env:USERPROFILE = $savedProfile
    }

    Write-Host "repeated install and removal"
    $cycleDir = New-Dir "cycle"
    $cycleOk = $true
    for ($index = 0; $index -lt 2; $index++) {
        $install = Invoke-Installer @{ ArtifactPath = $artifact1; Checksum = $sha1; Version = $realVersion; InstallDir = $cycleDir; PathScope = "Process" }
        $remove = Invoke-Installer @{ Uninstall = $true; InstallDir = $cycleDir; PathScope = "Process" }
        if ($install.Code -ne 0 -or $remove.Code -ne 0) { $cycleOk = $false }
        if (Test-Path -LiteralPath (Join-Path $cycleDir "recall.exe")) { $cycleOk = $false }
    }
    Check "two install/remove cycles leave nothing behind" $cycleOk

    Write-Host "unsupported architecture"
    $command = "`$env:PROCESSOR_ARCHITECTURE='ARM64'; & '$installer' -ArtifactPath '$artifact1' -Checksum '$sha1' -Version '' -InstallDir '$cycleDir' -PathScope None"
    $ErrorActionPreference = "Continue"
    $output = & powershell -NoProfile -NonInteractive -Command $command 2>&1
    $armCode = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    Check "ARM64 is refused with an explanation" ($armCode -ne 0 -and (($output -join "`n") -match "x64 only"))

    Write-Host "remote mode requires an explicit version"
    $result = Invoke-Installer @{ InstallDir = $cycleDir; PathScope = "None" }
    Check "no implicit latest install" ($result.Code -ne 0 -and $result.Output -match "explicitly")
} finally {
    if ($failures -eq 0) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    } else {
        Write-Host "kept test directory for inspection: $root" -ForegroundColor Yellow
    }
}

if ($failures -ne 0) {
    throw "$failures installer check(s) failed"
}
Write-Host "installer rehearsal passed" -ForegroundColor Green
# The ARM64 probe deliberately runs a failing child; never let its exit code
# become this script's exit code.
exit 0
