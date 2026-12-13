#requires -Version 7.4
# Use real commit and merge history without touching the release checkout.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$script = "$PSScriptRoot/../scripts/release-version.ps1"
$fixture = [IO.Directory]::CreateTempSubdirectory('release history ').FullName
function Save-Revision {
    git add -- Cargo.toml Cargo.lock
    git commit --quiet --allow-empty -m 'fixture'
}
function Assert-Version([string]$Expected) {
    $actual = & $script
    if ($actual -ne $Expected) { throw "Expected $Expected, got $actual" }
}
Push-Location -LiteralPath $fixture
try {
    git init -q -b main
    git config user.email 'test@example.invalid'
    git config user.name 'Release test'
    git config commit.gpgsign false
    $package = 'name = "streameast"', 'version = "2.3.0"'
    @('[package]') + $package | Set-Content Cargo.toml
    @('version = 4', '[[package]]', 'name = "another"', 'version = "2.3.0"', '[[package]]') + $package |
        Set-Content Cargo.lock
    Save-Revision
    Assert-Version '2.3.0'
    Save-Revision
    Assert-Version '2.3.1'
    git switch -q -c topic
    Save-Revision
    Save-Revision
    git switch -q main
    git merge -q --no-ff topic -m 'merge'
    Assert-Version '2.3.2'
    & $script -Stamp
    if ((Get-Content Cargo.toml)[-1] -ne 'version = "2.3.2"' -or
        (Get-Content Cargo.lock)[-1] -ne 'version = "2.3.2"' -or
        (Get-Content Cargo.lock)[3] -ne 'version = "2.3.0"') { throw 'Wrong package updated.' }
    git restore -- Cargo.toml Cargo.lock
    Assert-Version '2.3.2'
    git switch -q -c next-series
    foreach ($path in 'Cargo.toml','Cargo.lock') {
        (Get-Content $path -Raw).Replace('2.3.0','2.4.0') | Set-Content $path -NoNewline
    }
    Save-Revision
    git switch -q main
    git merge -q --no-ff next-series -m 'new version'
    Assert-Version '2.4.0'
    Write-Host 'Version, retry and merge checks passed.'
} finally {
    Pop-Location
    Remove-Item -LiteralPath $fixture -Recurse -Force
}
