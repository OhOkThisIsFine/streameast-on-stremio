#requires -Version 7.4
# Each first-parent commit after a version change advances the release patch.
# Derive from history so retrying a run never consumes another version.
param([switch]$Stamp)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((git rev-parse --is-shallow-repository) -ne 'false') { throw 'Full history is required.' }
$base = git log -1 --first-parent -G '^version = "' --format=%H -- Cargo.toml
if (!$base) { throw 'Missing Cargo version history.' }
$distance = [int](git rev-list --first-parent --count "$base..HEAD")
$manifest = Get-Content Cargo.toml -Raw
$lock = Get-Content Cargo.lock -Raw
$pattern = [regex]'(?m)^name = "streameast"\r?\nversion = "(\d+\.\d+\.\d+)"'
$entry = $pattern.Match($manifest)
if (!$entry.Success -or $pattern.Matches($lock).Count -ne 1 -or
    $pattern.Match($lock).Groups[1].Value -ne $entry.Groups[1].Value) {
    throw 'Expected one matching stable version in Cargo.toml and Cargo.lock.'
}
$series = [version]$entry.Groups[1].Value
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
