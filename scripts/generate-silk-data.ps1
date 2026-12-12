# Generates crates/recall/src/tui/silk_data.rs from the approved SVG artwork.
# Parses the actual path geometry (M/L/C/Z) and samples the authored gradients.
# Deterministic: same SVG bytes in, same constants out. Development-time only;
# the runtime has no image or SVG dependency.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$svgPath = Join-Path $root 'docs/brand/recall-black.svg'
$svg = [System.IO.File]::ReadAllText($svgPath)

function Parse-HexColor([string]$hex) {
    $hex = $hex.TrimStart('#')
    return @([Convert]::ToInt32($hex.Substring(0,2),16), [Convert]::ToInt32($hex.Substring(2,2),16), [Convert]::ToInt32($hex.Substring(4,2),16))
}

function Parse-Path([string]$d) {
    $tokens = [regex]::Matches($d, '[A-Za-z]|-?\d*\.?\d+') | ForEach-Object { $_.Value }
    $polygons = @(); $current = $null; $x = 0.0; $y = 0.0; $i = 0
    while ($i -lt $tokens.Count) {
        $cmd = $tokens[$i]; $i++
        switch ($cmd) {
            'M' {
                if ($null -ne $current -and $current.Count -gt 1) { $polygons += ,@($current) }
                $current = New-Object System.Collections.ArrayList
                $x = [double]$tokens[$i]; $y = [double]$tokens[$i+1]; $i += 2
                [void]$current.Add(@($x,$y))
            }
            'L' {
                $x = [double]$tokens[$i]; $y = [double]$tokens[$i+1]; $i += 2
                [void]$current.Add(@($x,$y))
            }
            'C' {
                $x1=[double]$tokens[$i]; $y1=[double]$tokens[$i+1]
                $x2=[double]$tokens[$i+2]; $y2=[double]$tokens[$i+3]
                $x3=[double]$tokens[$i+4]; $y3=[double]$tokens[$i+5]; $i += 6
                for ($s = 1; $s -le 24; $s++) {
                    $u = $s / 24.0; $m = 1 - $u
                    $px = $m*$m*$m*$x + 3*$m*$m*$u*$x1 + 3*$m*$u*$u*$x2 + $u*$u*$u*$x3
                    $py = $m*$m*$m*$y + 3*$m*$m*$u*$y1 + 3*$m*$u*$u*$y2 + $u*$u*$u*$y3
                    [void]$current.Add(@($px,$py))
                }
                $x = $x3; $y = $y3
            }
            'Z' {
                if ($null -ne $current -and $current.Count -gt 1) { $polygons += ,@($current); $current = $null }
            }
            default { throw "unsupported path command $cmd" }
        }
    }
    if ($null -ne $current -and $current.Count -gt 1) { $polygons += ,@($current) }
    return ,$polygons
}

function Transform-Polygons($polygons, [scriptblock]$transform) {
    $out = @()
    foreach ($poly in $polygons) {
        $mapped = New-Object System.Collections.ArrayList
        foreach ($point in $poly) { [void]$mapped.Add((& $transform $point)) }
        $out += ,@($mapped)
    }
    return ,$out
}

# Even-odd scanline coverage at sample resolution.
function Rasterize-Polygons($polygons, [int]$rows, [int]$cols, [double]$vx, [double]$vy, [double]$vw, [double]$vh) {
    $coverage = New-Object 'bool[,]' $rows, $cols
    foreach ($poly in $polygons) {
        $edges = @()
        for ($a = 0; $a -lt $poly.Count; $a++) { $edges += ,@($poly[$a], $poly[($a+1) % $poly.Count]) }
        for ($row = 0; $row -lt $rows; $row++) {
            $py = $vy + ($row + 0.5) * $vh / $rows
            $xs = New-Object System.Collections.ArrayList
            foreach ($edge in $edges) {
                $p1 = $edge[0]; $p2 = $edge[1]
                if ((($p1[1] -gt $py) -ne ($p2[1] -gt $py))) {
                    [void]$xs.Add($p1[0] + ($py - $p1[1]) * ($p2[0] - $p1[0]) / ($p2[1] - $p1[1]))
                }
            }
            if ($xs.Count -lt 2) { continue }
            $sorted = @($xs | Sort-Object)
            for ($k = 0; $k + 1 -lt $sorted.Count; $k += 2) {
                $c0 = [Math]::Max(0, [int][Math]::Ceiling(($sorted[$k] - $vx) * $cols / $vw - 0.5))
                $c1 = [Math]::Min($cols - 1, [int][Math]::Floor(($sorted[$k+1] - $vx) * $cols / $vw - 0.5))
                for ($col = $c0; $col -le $c1; $col++) { $coverage[$row, $col] = $true }
            }
        }
    }
    return ,$coverage
}

# A stop is an object: PowerShell would flatten nested array literals.
function New-Stop([double]$offset, [string]$hex, [double]$alpha) {
    [pscustomobject]@{ offset = $offset; color = @((Parse-HexColor $hex) + $alpha) }
}

function Gradient-Sample($stops, $p0, $p1, [double]$px, [double]$py) {
    $dx = $p1[0] - $p0[0]; $dy = $p1[1] - $p0[1]
    $denom = $dx*$dx + $dy*$dy
    $t = if ($denom -eq 0) { 0 } else { (($px - $p0[0]) * $dx + ($py - $p0[1]) * $dy) / $denom }
    $t = [Math]::Min(1.0, [Math]::Max(0.0, $t))
    for ($s = 0; $s + 1 -lt $stops.Count; $s++) {
        $a = $stops[$s]; $b = $stops[$s+1]
        if ($t -ge $a.offset -and $t -le $b.offset) {
            $u = if ($b.offset -eq $a.offset) { 0 } else { ($t - $a.offset) / ($b.offset - $a.offset) }
            $ac = $a.color; $bc = $b.color
            return @(
                [int]($ac[0] + ($bc[0] - $ac[0]) * $u),
                [int]($ac[1] + ($bc[1] - $ac[1]) * $u),
                [int]($ac[2] + ($bc[2] - $ac[2]) * $u),
                ($ac[3] + ($bc[3] - $ac[3]) * $u)
            )
        }
    }
    return $stops[$stops.Count-1].color
}

# --- Extract the ribbon geometry and gradients --------------------------------
$ribbon = [regex]::Match($svg, '(?s)<g id="ribbon"[^>]*>(.*?)</g>').Groups[1].Value
$pathMatches = [regex]::Matches($ribbon, '<path[^>]*/>')

$returnStops = @(
    (New-Stop 0.0 '#e37c75' 1.0), (New-Stop 0.18 '#ffb092' 1.0),
    (New-Stop 0.39 '#cf7875' 1.0), (New-Stop 0.54 '#a54755' 1.0),
    (New-Stop 0.74 '#ffaca8' 1.0), (New-Stop 1.0 '#d07594' 1.0)
)
$silkStops = @(
    (New-Stop 0.0 '#ff887a' 1.0), (New-Stop 0.23 '#ffad8d' 1.0),
    (New-Stop 0.47 '#ffceae' 1.0), (New-Stop 0.68 '#ffb0a3' 1.0),
    (New-Stop 1.0 '#f890ae' 1.0)
)
$edgeStops = @(
    (New-Stop 0.0 '#ffe4c8' 1.0), (New-Stop 1.0 '#fff1df' 0.0)
)

$shapes = @()
foreach ($pathTag in $pathMatches) {
    $tag = $pathTag.Value
    $d = [regex]::Match($tag, 'd="([^"]+)"').Groups[1].Value
    $fill = [regex]::Match($tag, 'fill="url\(#([^)]+)\)"').Groups[1].Value
    $rotate = [regex]::Match($tag, 'rotate\(180 ([0-9.]+) ([0-9.]+)\)')
    $polygons = Parse-Path $d
    if ($rotate.Success) {
        $cx = [double]$rotate.Groups[1].Value; $cy = [double]$rotate.Groups[2].Value
        $polygons = Transform-Polygons $polygons { param($p) @((2*$cx - $p[0]), (2*$cy - $p[1])) }
    }
    $shapes += @{ polygons = $polygons; fill = $fill }
}

# Local view: bounding box of all geometry plus a small margin.
$xs = @(); $ys = @()
foreach ($shape in $shapes) { foreach ($poly in $shape.polygons) { foreach ($p in $poly) { $xs += $p[0]; $ys += $p[1] } } }
$vx = ($xs | Measure-Object -Minimum).Minimum - 2
$vy = ($ys | Measure-Object -Minimum).Minimum - 2
$vw = (($xs | Measure-Object -Maximum).Maximum + 2) - $vx
$vh = (($ys | Measure-Object -Maximum).Maximum + 2) - $vy

# Supersampling factor: coverage and color are averaged over SxS subpixels
# per terminal pixel, which removes point-sampling aliasing on ribbon edges.
$S = 4

function Render-Grid([int]$cols) {
    $rows = [int]([Math]::Round($cols * $vh / $vw / 2) * 2)   # even: half-block rows
    $canvas = New-Object 'object[,]' $rows, $cols
    for ($r = 0; $r -lt $rows; $r++) { for ($c = 0; $c -lt $cols; $c++) { $canvas[$r, $c] = @(0, 0, 0) } }



    # Paint in SVG document order: later shapes win. Each terminal pixel is
    # the average of SxS subpixels (area-based downsampling).
    foreach ($shape in $shapes) {
        $coverage = Rasterize-Polygons $shape.polygons ($rows * $S) ($cols * $S) $vx $vy $vw $vh
        $stops = switch ($shape.fill) { 'return' { $returnStops } 'silk' { $silkStops } 'edge' { $edgeStops } }
        for ($r = 0; $r -lt $rows; $r++) {
            for ($c = 0; $c -lt $cols; $c++) {
                $hits = 0
                $sumR = 0.0; $sumG = 0.0; $sumB = 0.0; $sumA = 0.0
                for ($sy = 0; $sy -lt $S; $sy++) {
                    for ($sx = 0; $sx -lt $S; $sx++) {
                        if (-not $coverage[($r * $S + $sy), ($c * $S + $sx)]) { continue }
                        $hits++
                        $px = $vx + ($c + ($sx + 0.5) / $S) * $vw / $cols
                        $py = $vy + ($r + ($sy + 0.5) / $S) * $vh / $rows
                        if ($shape.fill -eq 'edge') {
                            $ex = @(); $ey = @()
                            foreach ($poly in $shape.polygons) { foreach ($point in $poly) { $ex += $point[0]; $ey += $point[1] } }
                            $x0 = ($ex | Measure-Object -Minimum).Minimum
                            $x1 = ($ex | Measure-Object -Maximum).Maximum
                            $midY = (($ey | Measure-Object -Minimum).Minimum + ($ey | Measure-Object -Maximum).Maximum) / 2
                            $color = Gradient-Sample $stops @($x0, $midY) @($x1, $midY) $px $py
                        } else {
                            $color = switch ($shape.fill) {
                                'return' { Gradient-Sample $stops @(37, 126) @(130, 77) $px $py }
                                'silk' { Gradient-Sample $stops @(59, 145) @(108, 60) $px $py }
                            }
                        }
                        $sumR += $color[0]; $sumG += $color[1]; $sumB += $color[2]; $sumA += $color[3]
                    }
                }
                if ($hits -eq 0) { continue }
                # Area coverage drives alpha; averaged color avoids edge fringes.
                $alpha = $sumA / ($S * $S)
                $average = @(($sumR / $hits), ($sumG / $hits), ($sumB / $hits))
                $background = $canvas[$r, $c]
                $canvas[$r, $c] = @(
                    [int]($average[0] * $alpha + $background[0] * (1 - $alpha)),
                    [int]($average[1] * $alpha + $background[1] * (1 - $alpha)),
                    [int]($average[2] * $alpha + $background[2] * (1 - $alpha))
                )
            }
        }
    }
    return @{ pixels = $canvas; rows = $rows; cols = $cols }}

function Quantize($grid) {
    $rows = $grid.rows; $cols = $grid.cols; $pixels = $grid.pixels
    $isMark = { param($p) ($p[0] + $p[1] + $p[2]) -ge 90 }
    $buckets = @{}
    for ($y = 0; $y -lt $rows; $y++) { for ($x = 0; $x -lt $cols; $x++) {
        $p = $pixels[$y, $x]
        if (-not (& $isMark $p)) { continue }
        $clamp = { param($channel) [Math]::Min(255, [Math]::Max(0, [int]$channel)) }
        $key = '{0},{1},{2}' -f ([Math]::Floor((& $clamp $p[0]) / 32) * 32 + 16), ([Math]::Floor((& $clamp $p[1]) / 32) * 32 + 16), ([Math]::Floor((& $clamp $p[2]) / 32) * 32 + 16)
        if ($buckets.ContainsKey($key)) { $buckets[$key]++ } else { $buckets[$key] = 1 }
    } }
    $palette = @($buckets.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 14 | ForEach-Object {
        $parts = $_.Key -split ','
        ,@([int]$parts[0], [int]$parts[1], [int]$parts[2])
    })
    $indices = New-Object 'int[,]' $rows, $cols
    for ($y = 0; $y -lt $rows; $y++) { for ($x = 0; $x -lt $cols; $x++) {
        $p = $pixels[$y, $x]
        if (-not (& $isMark $p)) { $indices[$y, $x] = 255; continue }
        $best = 0; $bestDistance = [double]::MaxValue
        for ($i = 0; $i -lt $palette.Count; $i++) {
            $q = $palette[$i]
            $d = [Math]::Pow($p[0] - $q[0], 2) + [Math]::Pow($p[1] - $q[1], 2) + [Math]::Pow($p[2] - $q[2], 2)
            if ($d -lt $bestDistance) { $bestDistance = $d; $best = $i }
        }
        $indices[$y, $x] = $best
    } }
    return @{ palette = $palette; indices = $indices; rows = $rows; cols = $cols }
}

$large = Quantize (Render-Grid 56)
$small = Quantize (Render-Grid 10)

$out = New-Object System.Text.StringBuilder
[void]$out.AppendLine('//! Generated silk mark templates derived from the approved artwork.')
[void]$out.AppendLine('//! Source: docs/brand/recall-black.svg (vector ribbon, gradients sampled).')
[void]$out.AppendLine('//! Generated by scripts/generate-silk-data.ps1 - do not edit by hand.')
[void]$out.AppendLine('')
[void]$out.AppendLine('/// Large workspace mark.')
[void]$out.AppendLine("pub const LARGE_WIDTH: usize = $($large.cols);")
[void]$out.AppendLine("pub const LARGE_ROWS: usize = $($large.rows / 2);")
[void]$out.AppendLine('/// Small activity mark.')
[void]$out.AppendLine("pub const SMALL_WIDTH: usize = $($small.cols);")
[void]$out.AppendLine("pub const SMALL_ROWS: usize = $($small.rows / 2);")
[void]$out.AppendLine('/// Transparent index.')
[void]$out.AppendLine('pub const TRANSPARENT: u8 = 255;')
[void]$out.AppendLine('')
[void]$out.AppendLine('/// Shared RGB palette for both sizes.')
[void]$out.AppendLine("pub const PALETTE: [[u8; 3]; $($large.palette.Count)] = [")
foreach ($color in $large.palette) { [void]$out.AppendLine(('    [{0}, {1}, {2}],' -f $color[0], $color[1], $color[2])) }
[void]$out.AppendLine('];')

function Emit-Arrays($name, $data) {
    $rows = $data.rows; $cols = $data.cols
    $upper = New-Object System.Text.StringBuilder
    $lower = New-Object System.Text.StringBuilder
    [void]$upper.AppendLine("/// Upper half of each cell, row-major ($name).")
    [void]$upper.AppendLine("pub const $($name.ToUpper())_UPPER: [u8; $($rows / 2 * $cols)] = [")
    [void]$lower.AppendLine("/// Lower half of each cell, row-major ($name).")
    [void]$lower.AppendLine("pub const $($name.ToUpper())_LOWER: [u8; $($rows / 2 * $cols)] = [")
    for ($cellRow = 0; $cellRow -lt [int]($rows / 2); $cellRow++) {
        $upRow = @(); $lowRow = @()
        for ($x = 0; $x -lt $cols; $x++) {
            $upRow += [string]$data.indices[($cellRow * 2), $x]
            $lowRow += [string]$data.indices[($cellRow * 2 + 1), $x]
        }
        [void]$upper.AppendLine('    ' + ($upRow -join ', ') + ',')
        [void]$lower.AppendLine('    ' + ($lowRow -join ', ') + ',')
    }
    [void]$upper.AppendLine('];')
    [void]$lower.AppendLine('];')
    return $upper.ToString() + $lower.ToString()
}

[void]$out.Append((Emit-Arrays 'large' $large))
[void]$out.Append((Emit-Arrays 'small' $small))

$target = Join-Path $root 'crates/recall/src/tui/silk_data.rs'
[System.IO.File]::WriteAllText($target, $out.ToString(), (New-Object System.Text.UTF8Encoding($false)))
Write-Output "view $vx,$vy ${vw}x${vh}; large $($large.rows/2)x$($large.cols); small $($small.rows/2)x$($small.cols); palette $($large.palette.Count); $((Get-Item $target).Length) bytes"
