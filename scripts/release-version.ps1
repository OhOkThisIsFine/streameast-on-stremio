#requires -Version 7.4
# Each newly reachable commit after a version change advances the release patch.
# Derive from history so retrying a run never consumes another version.
param([switch]$Stamp)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((git rev-parse --is-shallow-repository) -ne 'false') { throw 'Full history is required.' }
$manifest = (git show HEAD:Cargo.toml) -join [Environment]::NewLine
$lock = (git show HEAD:Cargo.lock) -join [Environment]::NewLine
$pattern = [regex]'(?m)^name = "streameast"\r?\nversion\s*=\s*"(\d+\.\d+\.\d+)"'
$entry = $pattern.Match($manifest)
if (!$entry.Success -or $pattern.Matches($lock).Count -ne 1 -or
    $pattern.Match($lock).Groups[1].Value -ne $entry.Groups[1].Value) {
    throw 'Expected one matching stable version in Cargo.toml and Cargo.lock.'
}
$series = [version]$entry.Groups[1].Value
# Follow changes to the manifest through a parent with the same package
# version. Dependency versions and comments do not start a new series.
$base = $null
foreach ($row in (git rev-list --parents --topo-order HEAD -- Cargo.toml)) {
    $commit, $parents = $row.Split(' ')
    if (!$base) { $base = $commit }
    if ($commit -ne $base) { continue }
    foreach ($parent in $parents) {
        $prior = (git show "$($parent):Cargo.toml") -join [Environment]::NewLine
        if ($pattern.Match($prior).Groups[1].Value -eq "$series") {
            $base = $parent
            break
        }
    }
    if ($base -eq $commit) { break }
}
if (!$base) { throw 'Missing Cargo version history.' }
# Count both parents so a reverse merge still advances the patch.
$distance = [int](git rev-list --count "$base..HEAD")
$version = "$($series.Major).$($series.Minor).$($series.Build + $distance)"
if ($Stamp -and $distance) {
    if (git status --porcelain -- Cargo.toml Cargo.lock) { throw 'Refusing to stamp modified Cargo files.' }
    foreach ($path in 'Cargo.toml','Cargo.lock') {
        $text = Get-Content $path -Raw
        $span = $pattern.Match($text).Groups[1]
        $text.Remove($span.Index, $span.Length).Insert($span.Index, $version) |
            Set-Content -LiteralPath $path -NoNewline -Encoding utf8NoBOM
    }
}
$version
