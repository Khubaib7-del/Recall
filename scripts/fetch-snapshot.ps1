# Fetches the pinned date-fns snapshot into an ignored directory and verifies
# every file against the committed manifest. Requires network access.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$manifestPath = Join-Path $root 'snapshots/date-fns-v4.1.0.manifest.json'
$manifest = Get-Content -Raw $manifestPath | ConvertFrom-Json
$cache = Join-Path $root 'snapshots/cache/date-fns-v4.1.0'
New-Item -ItemType Directory -Force -Path $cache | Out-Null
$base = "$($manifest.repository.Replace('https://github.com', 'https://raw.githubusercontent.com'))/$($manifest.revision)/"

$failures = 0
foreach ($file in $manifest.files) {
    $target = Join-Path $cache ($file.path -replace '/', '_')
    if (-not (Test-Path -LiteralPath $target)) {
        Invoke-WebRequest -Uri ($base + $file.path) -OutFile $target -UseBasicParsing
    }
    $hash = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash.ToLower()
    if ($hash -ne $file.sha256) {
        Write-Error "hash mismatch for $($file.path): $hash"
        $failures++
    } else {
        Write-Output "ok $($file.path)"
    }
}
if ($failures -gt 0) { exit 1 }
Write-Output "snapshot verified: $($manifest.name) at $cache"
