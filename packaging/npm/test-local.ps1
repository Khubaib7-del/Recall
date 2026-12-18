# Local rehearsal of the npm distribution: build the packages from a real
# native executable, inspect the tarballs, install them into a disposable
# prefix and run the installed launcher. Nothing is published and the global
# npm installation is never touched.
#
#   powershell -ExecutionPolicy Bypass -File packaging\npm\test-local.ps1
#
# Requires Node.js 18+ and a release build (cargo build --release).
[CmdletBinding()]
param(
    [string]$Binary,
    [string]$PackageName = "recall-agent"
)

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")
if ([string]::IsNullOrEmpty($Binary)) {
    $Binary = Join-Path (Get-Location) "target\release\recall.exe"
}

if (-not (Test-Path -LiteralPath $Binary)) {
    throw "native binary not found: $Binary (run: cargo build --release --locked)"
}

$root = Join-Path ([System.IO.Path]::GetTempPath()) ("recall-npm-test-" + [guid]::NewGuid().ToString("N"))
# The install prefix deliberately contains a space and Unicode: the launcher
# must resolve its native package from such a path.
$prefix = Join-Path $root "Prögram Files\npm prefix"
$cache = Join-Path $root "npm-cache"
$binaries = Join-Path $root "binaries\x86_64-pc-windows-msvc"
$out = Join-Path $root "packages"
New-Item -ItemType Directory -Force -Path $binaries, $prefix, $cache | Out-Null

$failures = 0
function Check([string]$Name, [bool]$Condition, [string]$Detail = "") {
    if ($Condition) {
        Write-Host "ok   $Name" -ForegroundColor Green
    } else {
        Write-Host "FAIL $Name $Detail" -ForegroundColor Red
        $script:failures++
    }
}

try {
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $binaries "recall.exe")

    Write-Host "building npm packages"
    $lines = & node packaging/npm/build.mjs --binaries (Join-Path $root "binaries") --out $out --name $PackageName --fixture --pack
    if ($LASTEXITCODE -ne 0) { throw "npm packaging failed" }
    $packed = @($lines | Where-Object { $_ -like "packed *" } | ForEach-Object { $_.Substring(7) })
    Check "main and platform tarballs exist" ($packed.Count -eq 2) "$($packed -join ', ')"

    $buildManifest = Get-Content -LiteralPath (Join-Path $out "BUILD-MANIFEST.json") -Raw | ConvertFrom-Json
    Check "the build manifest names win32-x64-msvc" (@($buildManifest.packages).Count -eq 1 -and $buildManifest.packages[0].target -eq "x86_64-pc-windows-msvc")

    foreach ($tarball in $packed) {
        $entries = @(& tar -tf $tarball)
        $name = Split-Path $tarball -Leaf
        Check "$name has package metadata" ([bool]($entries -contains "package/package.json"))
        Check "$name ships the MIT license" ([bool]($entries -contains "package/LICENSE"))
        Check "$name has no private files" (-not ($entries | Where-Object { $_ -match "opencode|RECALL-STATUS|\.env|savant|subq" }))
        if ($name -like "*win32-x64-msvc*") {
            Check "$name carries the executable" ([bool]($entries -contains "package/bin/recall.exe"))
        } else {
            Check "$name carries the launcher" ([bool]($entries -contains "package/bin/recall.js"))
            Check "$name carries no native executable" (-not ($entries -contains "package/bin/recall.exe"))
        }
    }

    $mainTgz = $packed | Where-Object { (Split-Path $_ -Leaf) -like "$PackageName-*" -and (Split-Path $_ -Leaf) -notmatch "win32" }
    $platformTgz = $packed | Where-Object { (Split-Path $_ -Leaf) -like "*win32-x64-msvc*" }

    Write-Host "installing into a disposable prefix (offline, no registry fallback)"
    # --offline with a fresh cache proves the install needs no registry: every
    # package comes from the local tarballs.
    & npm install --prefix $prefix --cache $cache --offline --no-audit --no-fund --loglevel=error $mainTgz $platformTgz
    if ($LASTEXITCODE -ne 0) { throw "npm install failed" }

    $shim = Join-Path $prefix "node_modules\.bin\recall.cmd"
    Check "the recall shim was installed" (Test-Path -LiteralPath $shim)

    $launcherManifest = Get-Content -LiteralPath (Join-Path $prefix "node_modules\$PackageName\package.json") -Raw | ConvertFrom-Json
    $platformManifest = Get-Content -LiteralPath (Join-Path $prefix "node_modules\$PackageName-win32-x64-msvc\package.json") -Raw | ConvertFrom-Json
    $optional = @($launcherManifest.optionalDependencies.PSObject.Properties)
    Check "the launcher has exactly one optional dependency" ($optional.Count -eq 1) "$($optional.Name -join ', ')"
    Check "the optional dependency is the windows platform package" ($optional[0].Name -eq "$PackageName-win32-x64-msvc")
    Check "the optional dependency is version-exact" ($optional[0].Value -eq $launcherManifest.version)
    Check "the installed platform package has the same version" ($platformManifest.version -eq $launcherManifest.version)
    Check "the launcher has no install scripts" ($null -eq $launcherManifest.scripts)
    Check "the platform package has no install scripts" ($null -eq $platformManifest.scripts)

    $version = & $shim --version
    Check "--version works" ($LASTEXITCODE -eq 0 -and $version -match "^recall \d+\.\d+\.\d+")
    Write-Host "     $version"

    # A failing native command writes to stderr; keep it from aborting the
    # script under $ErrorActionPreference = Stop.
    $ErrorActionPreference = "Continue"
    & $shim frobnicate 2> $null | Out-Null
    $code = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    Check "exit code is forwarded" ($code -eq 2) "got $code"

    $project = Join-Path $root "Project ünïcode"
    New-Item -ItemType Directory -Force -Path (Join-Path $project "src") | Out-Null
    Set-Content -LiteralPath (Join-Path $project "src\naïve file.txt") -Value "unicode content" -Encoding UTF8
    $read = & $shim project read "src/naïve file.txt" --root $project
    Check "unicode paths and arguments survive the shim" ($LASTEXITCODE -eq 0 -and ($read -join "`n") -match "unicode content")

    $demo = & $shim demo
    Check "demo runs through the launcher" ($LASTEXITCODE -eq 0 -and ($demo -join "`n") -match "Recall demo: offline fixtures")

    # Without the optional platform package the launcher must fail clearly.
    $bare = Join-Path $root "bare-prefix"
    & npm install --prefix $bare --cache $cache --offline --no-audit --no-fund --loglevel=error --omit=optional $mainTgz
    $bareShim = Join-Path $bare "node_modules\.bin\recall.cmd"
    $ErrorActionPreference = "Continue"
    $message = & $bareShim --version 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    Check "missing platform package fails gracefully" ($code -eq 1 -and ($message -join "`n") -match "optional package")
} finally {
    if ($failures -eq 0) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    } else {
        Write-Host "kept test directory for inspection: $root" -ForegroundColor Yellow
    }
}

if ($failures -ne 0) {
    throw "$failures npm distribution check(s) failed"
}
Write-Host "npm distribution rehearsal passed" -ForegroundColor Green
