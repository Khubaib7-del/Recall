# Recall installer for Windows PowerShell 5.1 and PowerShell 7+.
#
# Installs the native Recall executable from an official GitHub release
# artifact (or a local artifact for testing), verifies its SHA-256 checksum and
# its reported version before touching anything, and keeps user credentials,
# preferences and conversation history untouched.
#
# Ownership: every installed file is recorded in a versioned manifest
# (`recall-install.json`) next to the executable with its SHA-256. The
# installer never overwrites a file it does not own, and uninstall removes
# only files whose bytes still match the manifest - a file the user edited is
# preserved, never deleted.
#
#   # From a published release (explicit version; HTTPS only):
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Version 0.3.0-beta.1
#
#   # Offline/local rehearsal of an already downloaded artifact:
#   powershell -ExecutionPolicy Bypass -File install.ps1 `
#       -ArtifactPath .\recall-0.3.0-beta.1-x86_64-pc-windows-msvc.zip `
#       -Checksum <sha256> -InstallDir .\scratch\Recall -PathScope None
#
#   # Uninstall (owned files only; user data is preserved):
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
$ManifestName = "recall-install.json"
$ManifestSchema = 1

# The files this installer manages. Nothing outside this list is ever written
# or removed. The executable is required; the documents are optional in an
# archive.
$ManagedFiles = @(
    @{ Name = "recall.exe"; Role = "executable"; Required = $true },
    @{ Name = "LICENSE"; Role = "license"; Required = $false },
    @{ Name = "README.md"; Role = "readme"; Required = $false }
)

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

# --- Validation helpers ------------------------------------------------------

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

function Test-ReparsePoint([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $item = Get-Item -LiteralPath $Path -Force
    return [bool]($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)
}

# Resolve and authorize the destination before anything is modified:
# absolute, normalized, not a filesystem root, not a system directory, and not
# a symbolic link or junction that could redirect the writes elsewhere.
function Resolve-SafeInstallDir([string]$Directory) {
    if ([string]::IsNullOrWhiteSpace($Directory)) { Fail "the installation directory is empty" }
    if (-not [System.IO.Path]::IsPathRooted($Directory)) {
        Fail "the installation directory must be an absolute path: '$Directory'"
    }
    $full = [System.IO.Path]::GetFullPath($Directory)
    $root = [System.IO.Path]::GetPathRoot($full)
    if ([string]::Equals($full.TrimEnd('\', '/'), $root.TrimEnd('\', '/'), [StringComparison]::OrdinalIgnoreCase)) {
        Fail "refusing to install into a filesystem root: $full"
    }
    foreach ($forbidden in @($env:WINDIR, (Join-Path $env:WINDIR "System32"), $env:USERPROFILE, $env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        if ([string]::IsNullOrEmpty($forbidden)) { continue }
        $normalized = [System.IO.Path]::GetFullPath($forbidden).TrimEnd('\', '/')
        if ([string]::Equals($full.TrimEnd('\', '/'), $normalized, [StringComparison]::OrdinalIgnoreCase)) {
            Fail "refusing to install into the system or profile directory: $full"
        }
    }
    if (Test-ReparsePoint $full) {
        Fail "refusing to install into a symbolic link or junction: $full"
    }
    if (Test-Path -LiteralPath $full) {
        foreach ($entry in $ManagedFiles) {
            $candidate = Join-Path $full $entry.Name
            if (Test-ReparsePoint $candidate) {
                Fail "refusing to replace $($entry.Name): it is a symbolic link or junction"
            }
        }
    }
    return $full.TrimEnd('\', '/')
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

function Get-FileSha([string]$File) {
    return (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

# --- Ownership manifest ------------------------------------------------------
# A versioned JSON record next to the executable. It is the only evidence of
# ownership: a file is Recall's only if the manifest lists it AND its current
# bytes match the recorded hash.

function Read-Manifest([string]$Directory) {
    $path = Join-Path $Directory $ManifestName
    if (-not (Test-Path -LiteralPath $path)) { return $null }
    try {
        $value = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
    } catch {
        return @{ Invalid = $true }
    }
    if ($null -eq $value -or $value.schema -ne $ManifestSchema -or
        [string]::IsNullOrEmpty($value.install_id) -or $null -eq $value.files) {
        return @{ Invalid = $true }
    }
    $files = @{}
    foreach ($entry in @($value.files)) {
        if ($null -eq $entry -or [string]::IsNullOrEmpty($entry.name) -or
            [string]::IsNullOrEmpty($entry.sha256) -or
            [System.IO.Path]::GetFileName($entry.name) -ne $entry.name) {
            return @{ Invalid = $true }
        }
        $files[$entry.name] = @{ Sha256 = $entry.sha256.ToLowerInvariant(); Role = $entry.role }
    }
    return @{
        Invalid = $false
        InstallId = $value.install_id
        Version = $value.version
        Channel = $value.channel
        Files = $files
        PathEntryAdded = [bool]$value.path_entry_added
        PathScope = $value.path_scope
    }
}

function Write-Manifest([string]$Directory, [hashtable]$Entries, [string]$InstallId, [string]$InstalledVersion, [bool]$PathEntryAdded) {
    $files = @()
    foreach ($name in ($Entries.Keys | Sort-Object)) {
        $files += [ordered]@{ name = $name; role = $Entries[$name].Role; sha256 = $Entries[$name].Sha256 }
    }
    $document = [ordered]@{
        schema             = $ManifestSchema
        install_id         = $InstallId
        channel            = "powershell"
        version            = $InstalledVersion
        target             = $Target
        path_entry_added   = $PathEntryAdded
        path_scope         = if ($PathEntryAdded) { $PathScope } else { $null }
        updated            = [DateTime]::UtcNow.ToString("o")
        files              = $files
    }
    $path = Join-Path $Directory $ManifestName
    $temp = "$path.tmp-" + [guid]::NewGuid().ToString("N")
    $document | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $temp -Encoding UTF8
    Move-Item -LiteralPath $temp -Destination $path -Force
}

# --- Uninstall ---------------------------------------------------------------

if ($Uninstall) {
    $InstallDir = Resolve-SafeInstallDir $InstallDir
    Write-Step "uninstalling Recall from $InstallDir"
    $removed = 0
    $preserved = 0
    $manifest = Read-Manifest $InstallDir
    $pathOwned = $false
    if ($null -eq $manifest) {
        Write-Warn "no ownership record ($ManifestName) at $InstallDir; refusing to delete anything."
        Write-Warn "Files installed by an older installer have no record: remove them yourself after checking them."
    } elseif ($manifest.Invalid) {
        Write-Warn "the ownership record at $InstallDir is invalid; refusing to delete anything."
    } else {
        $pathOwned = $manifest.PathEntryAdded
        foreach ($name in @($manifest.Files.Keys)) {
            $file = Join-Path $InstallDir $name
            if (-not (Test-Path -LiteralPath $file)) { continue }
            if ((Get-FileSha $file) -ne $manifest.Files[$name].Sha256) {
                Write-Warn "$name was modified after installation; it is preserved, not deleted."
                $preserved++
                continue
            }
            Remove-Item -LiteralPath $file -Force
            $removed++
        }
        Remove-Item -LiteralPath (Join-Path $InstallDir $ManifestName) -Force
    }
    if ($pathOwned -and (Remove-FromPath $InstallDir)) {
        Write-Ok "removed $InstallDir from the $PathScope PATH"
        if ($PathScope -eq "User") { Write-Warn "open a new terminal for the PATH change to take effect" }
    }
    $leftover = @(Get-ChildItem -LiteralPath $InstallDir -Force -ErrorAction SilentlyContinue)
    if ($leftover.Count -eq 0 -and (Test-Path -LiteralPath $InstallDir)) { Remove-Item -LiteralPath $InstallDir -Force }
    elseif ($leftover.Count -gt 0) { Write-Warn "$InstallDir still contains $($leftover.Count) item(s) that Recall does not own; they were left in place." }
    if ($removed -gt 0) { Write-Ok "removed $removed Recall file(s) from $InstallDir" }
    if ($preserved -gt 0) { Write-Warn "$preserved modified file(s) were preserved" }
    Write-Host ""
    Write-Host "User data was preserved:"
    Write-Host "  settings and credentials: $env:APPDATA\Recall"
    Write-Host "  history and local data:   $env:LOCALAPPDATA\Recall"
    Write-Host "Delete those directories yourself to remove them."
    return
}

# --- Install -----------------------------------------------------------------

Assert-WindowsX64
$InstallDir = Resolve-SafeInstallDir $InstallDir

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
    if ($assetName -match "^$AssetPrefix-(.+)-$([regex]::Escape($Target))\.zip$" -and $Matches[1] -ne $Version) {
        Fail "the artifact is named for version $($Matches[1]) but $Version was requested"
    }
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

    # Version integrity: the executable must report exactly the requested
    # version before the destination, the previous installation or PATH are
    # touched. -Force never bypasses this.
    $reported = Get-InstalledVersion $exe
    if ($null -eq $reported) { Fail "the downloaded recall.exe did not run or did not report its version; the artifact was rejected" }
    if ($reported -ne $Version) {
        Fail "the executable reports $reported but $Version was requested; the artifact was rejected and nothing was changed"
    }
    Write-Ok "the executable reports the requested version $Version"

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

    # Plan: inspect the destination and decide what each managed file is.
    # Nothing is modified until the whole plan is safe.
    $manifest = Read-Manifest $InstallDir
    if ($null -ne $manifest -and $manifest.Invalid) {
        Fail "the ownership record at $InstallDir is invalid; refusing to modify this directory (remove it or install elsewhere)"
    }
    $staged = @{}
    foreach ($entry in $ManagedFiles) {
        $source = Join-Path $staging $entry.Name
        if (Test-Path -LiteralPath $source) {
            $staged[$entry.Name] = @{ Source = $source; Sha256 = (Get-FileSha $source); Role = $entry.Role }
        } elseif ($entry.Required) {
            Fail "the archive does not contain $($entry.Name)"
        }
    }

    $plan = @()      # files to write: name -> staged entry
    $collisions = @()
    foreach ($name in $staged.Keys) {
        $target = Join-Path $InstallDir $name
        if (-not (Test-Path -LiteralPath $target)) {
            $plan += $name
            continue
        }
        $owned = $null -ne $manifest -and -not $manifest.Invalid -and $manifest.Files.ContainsKey($name)
        if (-not $owned) {
            $collisions += $name
            continue
        }
        $currentSha = Get-FileSha $target
        if ($currentSha -eq $manifest.Files[$name].Sha256) {
            $plan += $name
        } elseif ($Force) {
            Write-Warn "$name was modified after installation; -Force replaces it"
            $plan += $name
        } elseif ($name -eq "recall.exe") {
            Fail "recall.exe at $InstallDir was modified after installation; refusing to replace it without -Force"
        } else {
            Write-Warn "$name was modified after installation; it is preserved and no longer managed by Recall"
        }
    }
    if ($collisions.Count -gt 0) {
        Fail ("refusing to overwrite existing file(s) at ${InstallDir}: " + ($collisions -join ", ") +
            ". Recall does not own them. Move them away or choose another -InstallDir.")
    }

    $existingExe = Join-Path $InstallDir "recall.exe"
    if ((Test-Path -LiteralPath $existingExe) -and -not $Force) {
        $existingVersion = Get-InstalledVersion $existingExe
        if ($existingVersion -eq $Version) {
            Write-Ok "Recall $Version is already installed at $InstallDir (use -Force to reinstall)"
            $added = Add-ToPath $InstallDir
            if ($added -and $manifest -and -not $manifest.PathEntryAdded) {
                $manifest.PathEntryAdded = $true
                Write-Manifest $InstallDir $manifest.Files $manifest.InstallId $Version $true
            } elseif ($added) {
                Write-Ok "added $InstallDir to the $PathScope PATH"
            }
            return
        }
        if ($null -ne $existingVersion) { Write-Host "upgrading $existingVersion -> $Version" }
    }

    # Apply: stage on the same volume, back up the owned files, then swap.
    # Any failure restores the previous state.
    Write-Step "installing into $InstallDir"
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $backup = Join-Path $InstallDir (".recall-backup-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $backup | Out-Null
    $backedUp = @()
    $written = @()
    $previousManifestPath = Join-Path $InstallDir $ManifestName
    $previousManifestBytes = $null
    if (Test-Path -LiteralPath $previousManifestPath) {
        $previousManifestBytes = [System.IO.File]::ReadAllBytes($previousManifestPath)
    }
    $installId = if ($manifest -and -not $manifest.Invalid) { $manifest.InstallId } else { [guid]::NewGuid().ToString("N") }
    $pathEntryAdded = if ($manifest -and -not $manifest.Invalid) { [bool]$manifest.PathEntryAdded } else { $false }
    try {
        foreach ($name in $plan) {
            $target = Join-Path $InstallDir $name
            if (Test-Path -LiteralPath $target) {
                Move-Item -LiteralPath $target -Destination (Join-Path $backup $name) -Force
                $backedUp += $name
            }
            Copy-Item -LiteralPath $staged[$name].Source -Destination $target
            $written += $name
        }
        $installedVersion = Get-InstalledVersion (Join-Path $InstallDir "recall.exe")
        if ($installedVersion -ne $Version) {
            throw "the installed executable reports '$installedVersion', expected $Version"
        }
        $entries = @{}
        if ($manifest -and -not $manifest.Invalid) {
            foreach ($name in $manifest.Files.Keys) { $entries[$name] = $manifest.Files[$name] }
        }
        foreach ($name in $plan) { $entries[$name] = @{ Sha256 = $staged[$name].Sha256; Role = $staged[$name].Role } }
        foreach ($name in @($entries.Keys)) {
            $target = Join-Path $InstallDir $name
            if (-not (Test-Path -LiteralPath $target) -or (Get-FileSha $target) -ne $entries[$name].Sha256) {
                $entries.Remove($name)
            }
        }
        Write-Manifest $InstallDir $entries $installId $Version $pathEntryAdded
    } catch {
        foreach ($name in $written) {
            $target = Join-Path $InstallDir $name
            if (Test-Path -LiteralPath $target) { Remove-Item -LiteralPath $target -Force }
        }
        foreach ($name in $backedUp) {
            Move-Item -LiteralPath (Join-Path $backup $name) -Destination (Join-Path $InstallDir $name) -Force
        }
        if ($null -ne $previousManifestBytes) {
            [System.IO.File]::WriteAllBytes($previousManifestPath, $previousManifestBytes)
        } elseif (Test-Path -LiteralPath $previousManifestPath) {
            Remove-Item -LiteralPath $previousManifestPath -Force
        }
        Write-Warn "the installation failed; the previous state was restored"
        throw
    } finally {
        Remove-Item -LiteralPath $backup -Recurse -Force -ErrorAction SilentlyContinue
    }

    if (Add-ToPath $InstallDir) {
        Write-Ok "added $InstallDir to the $PathScope PATH"
        if ($PathScope -eq "User") { Write-Warn "open a new terminal for the PATH change to take effect" }
        $finalManifest = Read-Manifest $InstallDir
        if ($finalManifest -and -not $finalManifest.PathEntryAdded) {
            Write-Manifest $InstallDir $finalManifest.Files $finalManifest.InstallId $Version $true
        }
    } else {
        Write-Ok "$InstallDir is already on the $PathScope PATH (or PATH was left alone)"
    }

    Write-Host ""
    Write-Ok "Recall $Version installed at $(Join-Path $InstallDir 'recall.exe')"
    Write-Host "Run: recall --version"
    Write-Host "Uninstall: powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall"
    Write-Host "User data stays in $env:APPDATA\Recall and $env:LOCALAPPDATA\Recall."
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}
