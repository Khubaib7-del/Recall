# Local rehearsal for scripts/install.ps1.
#
# Builds fake release archives from the real release executable, then checks
# fresh install, reinstall, upgrade, failed-upgrade rollback, bad checksums,
# missing artifacts, unsupported architecture, paths with spaces/Unicode,
# PATH handling (process scope only) and uninstall. The owner's real PATH,
# installations and application data are never touched.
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

function New-FakeArtifact([string]$Version) {
    $name = "recall-$Version-x86_64-pc-windows-msvc.zip"
    $zip = Join-Path $root $name
    $content = Join-Path $root ("content-" + $Version)
    New-Item -ItemType Directory -Force -Path $content | Out-Null
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $content "recall.exe")
    Copy-Item -LiteralPath (Join-Path $repo "LICENSE") -Destination (Join-Path $content "LICENSE")
    Copy-Item -LiteralPath (Join-Path $repo "README.md") -Destination (Join-Path $content "README.md")
    # A distinct marker so two fake versions are different bytes with
    # different checksums.
    Set-Content -LiteralPath (Join-Path $content "version.txt") -Value $Version
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($content, $zip)
    return $zip
}

function Get-Sha([string]$File) {
    return (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Invoke-Installer {
    param([hashtable]$Arguments)
    try {
        & $installer @Arguments *> $null
        return @{ Code = 0; Message = "" }
    } catch {
        return @{ Code = 1; Message = $_.Exception.Message }
    }
}

try {
    $installDir = Join-Path $root "Prögram Files\Recall"
    $v1 = New-FakeArtifact "0.0.1-test"
    $v2 = New-FakeArtifact "0.0.2-test"
    $sha1 = Get-Sha $v1
    $sha2 = Get-Sha $v2

    Write-Host "fresh install"
    $result = Invoke-Installer @{ ArtifactPath = $v1; Checksum = $sha1; Version = "0.0.1-test"; InstallDir = $installDir; PathScope = "Process" }
    Check "install succeeds" ($result.Code -eq 0) $result.Message
    $exe = Join-Path $installDir "recall.exe"
    Check "executable exists in a path with spaces and Unicode" (Test-Path -LiteralPath $exe)
    Check "the executable runs" ((& $exe --version) -match "^recall ")
    Check "the install directory joined the process PATH" ($env:Path -split ";" -contains $installDir)

    Write-Host "reinstall"
    $result = Invoke-Installer @{ ArtifactPath = $v1; Checksum = $sha1; Version = "0.0.1-test"; InstallDir = $installDir; PathScope = "Process" }
    Check "reinstalling the same version is a no-op" ($result.Code -eq 0) $result.Message

    Write-Host "upgrade"
    Set-Content -LiteralPath (Join-Path $installDir "user-marker.txt") -Value "kept"
    $result = Invoke-Installer @{ ArtifactPath = $v2; Checksum = $sha2; Version = "0.0.2-test"; InstallDir = $installDir; PathScope = "Process" }
    Check "upgrade succeeds" ($result.Code -eq 0) $result.Message
    Check "unrelated files in the install directory are preserved" (Test-Path -LiteralPath (Join-Path $installDir "user-marker.txt"))

    Write-Host "rejected inputs"
    $result = Invoke-Installer @{ ArtifactPath = $v2; Checksum = $sha1; Version = "0.0.2-test"; InstallDir = $installDir; PathScope = "Process" }
    Check "a wrong checksum fails" ($result.Code -ne 0)
    Check "the previous installation survives a failed upgrade" (Test-Path -LiteralPath $exe)
    $result = Invoke-Installer @{ ArtifactPath = (Join-Path $root "missing.zip"); Checksum = $sha2; InstallDir = $installDir; PathScope = "None" }
    Check "a missing artifact fails" ($result.Code -ne 0)
    $result = Invoke-Installer @{ ArtifactPath = $v2; InstallDir = $installDir; PathScope = "None" }
    Check "a missing checksum fails closed" ($result.Code -ne 0)

    Write-Host "unsupported architecture"
    $command = "`$env:PROCESSOR_ARCHITECTURE='ARM64'; & '$installer' -ArtifactPath '$v2' -Checksum '$sha2' -Version '0.0.2-test' -InstallDir '$installDir' -PathScope None"
    $ErrorActionPreference = "Continue"
    $output = & powershell -NoProfile -NonInteractive -Command $command 2>&1
    $armCode = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    Check "ARM64 is refused with an explanation" ($armCode -ne 0 -and (($output -join "`n") -match "x64 only"))

    Write-Host "uninstall"
    $result = Invoke-Installer @{ Uninstall = $true; InstallDir = $installDir; PathScope = "Process" }
    Check "uninstall succeeds" ($result.Code -eq 0) $result.Message
    Check "the executable is removed" (-not (Test-Path -LiteralPath $exe))
    Check "unknown files are left in place" (Test-Path -LiteralPath (Join-Path $installDir "user-marker.txt"))
    Check "the install directory leaves the process PATH" (-not ($env:Path -split ";" -contains $installDir))

    Write-Host "remote mode requires an explicit version"
    $result = Invoke-Installer @{ InstallDir = $installDir; PathScope = "None" }
    Check "no implicit latest install" ($result.Code -ne 0 -and $result.Message -match "explicitly")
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
