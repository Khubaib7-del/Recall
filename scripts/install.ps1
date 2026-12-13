# Recall installer for Windows PowerShell 5.1 and PowerShell 7+.
#
# Installs the native Recall executable from an official GitHub release
# artifact (or a local artifact for testing), verifies its SHA-256 checksum
# before touching anything, and keeps user credentials, preferences and
# conversation history untouched.
#
#   # From a published release (explicit version; HTTPS only):
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Version 0.3.0-beta.1
#
#   # Offline/local rehearsal of an already downloaded artifact:
#   powershell -ExecutionPolicy Bypass -File install.ps1 `
#       -ArtifactPath .\recall-0.3.0-beta.1-x86_64-pc-windows-msvc.zip `
#       -Checksum <sha256> -InstallDir .\scratch\Recall -PathScope None
#
#   # Uninstall (user data is preserved):
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
#
# Nothing here needs administrator rights: the default location is per-user.
[CmdletBinding()]
param(
    [string]$Version,
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Programs\Recall"),
    [string]$ArtifactPath,
    [string]$Checksum,
    [string]$ChecksumFile,
    [ValidateSet("User", "Process", "None")]
    [string]$PathScope = "User",
    [switch]$Uninstall,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

$Repository = "Khubaib7-del/Recall"
$Target = "x86_64-pc-windows-msvc"
$AssetPrefix = "recall"

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Ok([string]$Message) {
    Write-Host "ok  $Message" -ForegroundColor Green
}

function Write-Warn([string]$Message) {
    Write-Host "warning: $Message" -ForegroundColor Yellow
}

function Fail([string]$Message) {
    throw "recall installer: $Message"
}

# --- PATH handling -----------------------------------------------------------
# The user PATH is read and written through the registry without expanding
# %VARIABLES%, and written back with its original value kind. Naively setting
# it through [Environment] would silently turn REG_EXPAND_SZ into REG_SZ and
# break other entries.

function Get-NormalizedPathEntry([string]$Entry) {
    return $Entry.Trim().Trim('"').TrimEnd('\')
}

function Test-PathContains([string]$RawPath, [string]$Directory) {
    $wanted = Get-NormalizedPathEntry $Directory
    foreach ($entry in ($RawPath -split ";")) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        if ([string]::Equals((Get-NormalizedPathEntry $entry), $wanted, [StringComparison]::OrdinalIgnoreCase)) {
            return $true
        }
    }
    return $false
}

function Read-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $false)
    if ($null -eq $key) { return @{ Raw = ""; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString } }
    try {
        $raw = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains "Path") { $kind = $key.GetValueKind("Path") }
        return @{ Raw = $raw; Kind = $kind }
    } finally {
        $key.Close()
    }
}

function Write-UserPath([string]$Raw, $Kind) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    try {
        $key.SetValue("Path", $Raw, $Kind)
    } finally {
        $key.Close()
    }
}

function Add-ToPath([string]$Directory) {
    if ($PathScope -eq "None") { return $false }
    if ($PathScope -eq "Process") {
        if (Test-PathContains $env:Path $Directory) { return $false }
        $separator = if ([string]::IsNullOrEmpty($env:Path)) { "" } else { ";" }
        $env:Path = $env:Path + $separator + $Directory
        return $true
    }
    $current = Read-UserPath
    if (Test-PathContains $current.Raw $Directory) { return $false }
    $separator = if ([string]::IsNullOrEmpty($current.Raw)) { "" } else { ";" }
    Write-UserPath ($current.Raw.TrimEnd(";") + $separator + $Directory) $current.Kind
    return $true
}

function Remove-FromPath([string]$Directory) {
    if ($PathScope -eq "None") { return $false }
    if ($PathScope -eq "Process") {
        $wanted = Get-NormalizedPathEntry $Directory
        $kept = @($env:Path -split ";" | Where-Object {
            -not [string]::Equals((Get-NormalizedPathEntry $_), $wanted, [StringComparison]::OrdinalIgnoreCase)
        })
        $env:Path = ($kept -join ";")
        return $true
    }
    $current = Read-UserPath
    if (-not (Test-PathContains $current.Raw $Directory)) { return $false }
    $wanted = Get-NormalizedPathEntry $Directory
    $kept = @($current.Raw -split ";" | Where-Object {
        [string]::IsNullOrWhiteSpace($_) -or
        -not [string]::Equals((Get-NormalizedPathEntry $_), $wanted, [StringComparison]::OrdinalIgnoreCase)
    })
    Write-UserPath ($kept -join ";") $current.Kind
    return $true
}

# --- Helpers -----------------------------------------------------------------

function Assert-WindowsX64 {
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
    if ($arch -ne "AMD64") {
        Fail "this build supports Windows x64 only; detected '$arch'. No native build is published for this architecture."
    }
    if (-not [Environment]::Is64BitOperatingSystem) {
        Fail "a 64-bit Windows installation is required."
    }
}

function Assert-Version([string]$Value) {
    if ($Value -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$') {
        Fail "invalid version '$Value' (expected something like 0.3.0-beta.1)"
    }
}

function Get-RemoteFile([string]$Uri, [string]$Destination) {
    if (-not $Uri.StartsWith("https://", [StringComparison]::OrdinalIgnoreCase)) {
        Fail "refusing a non-HTTPS download: $Uri"
    }
    Write-Step "downloading $Uri"
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $Uri -OutFile $Destination -UseBasicParsing
    } else {
        Invoke-WebRequest -Uri $Uri -OutFile $Destination
    }
}

function Assert-Sha256([string]$File, [string]$Expected) {
    $actual = (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
    $wanted = $Expected.Trim().ToLowerInvariant()
    if ($actual -ne $wanted) {
        Fail "checksum mismatch for $(Split-Path $File -Leaf): expected $wanted, got $actual. The download was rejected."
    }
    Write-Ok "SHA-256 verified ($actual)"
}

function Find-ChecksumFor([string]$FileName, [string]$SumsFile) {
    foreach ($line in (Get-Content -LiteralPath $SumsFile)) {
        $trimmed = $line.Trim()
        if ($trimmed -eq "" -or $trimmed.StartsWith("#")) { continue }
        $parts = $trimmed -split "\s+"
        if ($parts.Count -ge 2 -and $parts[1].TrimStart("*") -eq $FileName) {
            return $parts[0]
        }
    }
    return $null
}

function Get-InstalledVersion([string]$Exe) {
    try {
        $output = & $Exe --version 2>$null
        if ($LASTEXITCODE -eq 0 -and $output -match "^recall\s+(\S+)") { return $Matches[1] }
    } catch {
        return $null
    }
    return $null
}

# --- Uninstall ---------------------------------------------------------------

if ($Uninstall) {
    Write-Step "uninstalling Recall from $InstallDir"
    $removed = $false
    if (Test-Path -LiteralPath $InstallDir) {
        foreach ($name in @("recall.exe", "LICENSE", "README.md")) {
            $file = Join-Path $InstallDir $name
            if (Test-Path -LiteralPath $file) {
                Remove-Item -LiteralPath $file -Force
                $removed = $true
            }
        }
        $leftover = @(Get-ChildItem -LiteralPath $InstallDir -Force)
        if ($leftover.Count -eq 0) { Remove-Item -LiteralPath $InstallDir -Force }
        else { Write-Warn "$InstallDir still contains $($leftover.Count) item(s); they were left in place." }
    }
    if (Remove-FromPath $InstallDir) {
        Write-Ok "removed $InstallDir from the $PathScope PATH"
        if ($PathScope -eq "User") { Write-Warn "open a new terminal for the PATH change to take effect" }
    }
    if ($removed) { Write-Ok "Recall was uninstalled from $InstallDir" }
    else { Write-Host "nothing to remove at $InstallDir" }
    Write-Host ""
    Write-Host "User data was preserved:"
    Write-Host "  settings and credentials: $env:APPDATA\Recall"
    Write-Host "  history and local data:   $env:LOCALAPPDATA\Recall"
    Write-Host "Delete those directories yourself to remove them."
    return
}

# --- Install -----------------------------------------------------------------

Assert-WindowsX64

$localMode = -not [string]::IsNullOrEmpty($ArtifactPath)
if ($localMode) {
    if (-not (Test-Path -LiteralPath $ArtifactPath)) {
        Fail "artifact not found: $ArtifactPath"
    }
    $ArtifactPath = (Resolve-Path -LiteralPath $ArtifactPath).Path
    $assetName = Split-Path -Leaf $ArtifactPath
    if ([string]::IsNullOrEmpty($Version)) {
        if ($assetName -match "^$AssetPrefix-(.+)-$([regex]::Escape($Target))\.zip$") { $Version = $Matches[1] }
        else { Fail "cannot infer the version from $assetName; pass -Version" }
    }
    Assert-Version $Version
} else {
    if ([string]::IsNullOrEmpty($Version)) {
        Fail "choose a version explicitly: -Version 0.3.0-beta.1 (no implicit 'latest' install)"
    }
    Assert-Version $Version
    $assetName = "$AssetPrefix-$Version-$Target.zip"
}

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("recall-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $temp | Out-Null

try {
    $archive = Join-Path $temp $assetName

    if ($localMode) {
        Copy-Item -LiteralPath $ArtifactPath -Destination $archive
        if (-not [string]::IsNullOrEmpty($Checksum)) {
            $expected = $Checksum
        } elseif (-not [string]::IsNullOrEmpty($ChecksumFile)) {
            if (-not (Test-Path -LiteralPath $ChecksumFile)) { Fail "checksum file not found: $ChecksumFile" }
            $expected = Find-ChecksumFor $assetName $ChecksumFile
            if ($null -eq $expected) { Fail "no checksum for $assetName in $ChecksumFile" }
        } else {
            Fail "local installs require -Checksum or -ChecksumFile: integrity is verified before anything runs"
        }
    } else {
        $base = "https://github.com/$Repository/releases/download/v$Version"
        Get-RemoteFile "$base/$assetName" $archive
        $sums = Join-Path $temp "SHA256SUMS"
        Get-RemoteFile "$base/SHA256SUMS" $sums
        $expected = Find-ChecksumFor $assetName $sums
        if ($null -eq $expected) { Fail "the release has no SHA256SUMS entry for $assetName; refusing to install" }
        if (-not [string]::IsNullOrEmpty($Checksum) -and $Checksum.Trim().ToLowerInvariant() -ne $expected.Trim().ToLowerInvariant()) {
            Fail "-Checksum disagrees with the release's SHA256SUMS entry; refusing to install"
        }
    }

    Assert-Sha256 $archive $expected

    Write-Step "extracting"
    $staging = Join-Path $temp "staging"
    Expand-Archive -LiteralPath $archive -DestinationPath $staging -Force
    $exe = Join-Path $staging "recall.exe"
    if (-not (Test-Path -LiteralPath $exe)) {
        $found = @(Get-ChildItem -LiteralPath $staging -Recurse -Filter "recall.exe")
        if ($found.Count -ne 1) { Fail "the archive does not contain exactly one recall.exe" }
        $exe = $found[0].FullName
        $staging = Split-Path $exe -Parent
    }

    $reported = Get-InstalledVersion $exe
    if ($null -eq $reported) { Fail "the downloaded recall.exe did not run; the artifact was rejected" }
    if ($reported -ne $Version) {
        Write-Warn "the executable reports $reported but $Version was requested"
    }

    # Detect other installation channels without touching them.
    $otherChannels = @()
    $onPath = Get-Command recall -ErrorAction SilentlyContinue
    if ($null -ne $onPath) {
        $source = $onPath.Source
        if ([string]::IsNullOrEmpty($source)) { $source = $onPath.Path }
        if ($source -and -not $source.StartsWith($InstallDir, [StringComparison]::OrdinalIgnoreCase)) {
            $otherChannels += $source
        }
    }
    $cargoExe = Join-Path $env:USERPROFILE ".cargo\bin\recall.exe"
    if ((Test-Path -LiteralPath $cargoExe) -and -not $otherChannels.Contains($cargoExe)) {
        $otherChannels += $cargoExe
    }
    foreach ($other in $otherChannels) {
        Write-Warn "another Recall is installed at $other (cargo or npm channel)."
        Write-Warn "this installer leaves it untouched; remove it or fix PATH order to avoid running the wrong one."
    }

    Write-Step "installing into $InstallDir"
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $targetExe = Join-Path $InstallDir "recall.exe"
    if (Test-Path -LiteralPath $targetExe) {
        $existing = Get-InstalledVersion $targetExe
        if ($existing -eq $Version -and -not $Force) {
            Write-Ok "Recall $Version is already installed at $InstallDir (use -Force to reinstall)"
            if ($PathScope -ne "None" -and (Add-ToPath $InstallDir)) {
                Write-Ok "added $InstallDir to the $PathScope PATH"
            }
            return
        }
        if ($null -ne $existing) { Write-Host "upgrading $existing -> $Version" }
    }

    $backup = $null
    if (Test-Path -LiteralPath $targetExe) {
        $backup = Join-Path $InstallDir (".recall-backup-" + [guid]::NewGuid().ToString("N") + ".exe")
        Move-Item -LiteralPath $targetExe -Destination $backup -Force
    }
    try {
        Copy-Item -LiteralPath $exe -Destination $targetExe -Force
        Copy-Item -LiteralPath (Join-Path $staging "LICENSE") -Destination (Join-Path $InstallDir "LICENSE") -Force -ErrorAction SilentlyContinue
        Copy-Item -LiteralPath (Join-Path $staging "README.md") -Destination (Join-Path $InstallDir "README.md") -Force -ErrorAction SilentlyContinue
        if ($null -eq (Get-InstalledVersion $targetExe)) {
            throw "the installed executable does not run"
        }
    } catch {
        if (Test-Path -LiteralPath $targetExe) { Remove-Item -LiteralPath $targetExe -Force }
        if ($null -ne $backup -and (Test-Path -LiteralPath $backup)) {
            Move-Item -LiteralPath $backup -Destination $targetExe -Force
            Write-Warn "restored the previous installation after a failure"
        }
        throw
    }
    if ($null -ne $backup -and (Test-Path -LiteralPath $backup)) {
        Remove-Item -LiteralPath $backup -Force
    }

    if (Add-ToPath $InstallDir) {
        Write-Ok "added $InstallDir to the $PathScope PATH"
        if ($PathScope -eq "User") { Write-Warn "open a new terminal for the PATH change to take effect" }
    } else {
        Write-Ok "$InstallDir is already on the $PathScope PATH (or PATH was left alone)"
    }

    Write-Host ""
    Write-Ok "Recall $reported installed at $targetExe"
    Write-Host "Run: recall --version"
    Write-Host "Uninstall: powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall"
    Write-Host "User data stays in $env:APPDATA\Recall and $env:LOCALAPPDATA\Recall."
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}
