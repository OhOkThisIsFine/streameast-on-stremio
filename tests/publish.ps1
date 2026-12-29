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
    Assert-Version '2.3.4'
    & $script -Stamp
    Assert-Version '2.3.4'
    if ((Get-Content Cargo.toml)[-1] -ne 'version = "2.3.4"' -or
        (Get-Content Cargo.lock)[-1] -ne 'version = "2.3.4"' -or
        (Get-Content Cargo.lock)[3] -ne 'version = "2.3.0"') { throw 'Wrong package updated.' }
    git restore -- Cargo.toml Cargo.lock
    Assert-Version '2.3.4'
    (Get-Content Cargo.toml -Raw).Replace('2.3.0"', '2.3.0" # series') | Set-Content Cargo.toml -NoNewline
    Save-Revision
    Assert-Version '2.3.5'
    git switch -q topic
    Save-Revision
    git merge -q --no-ff main -m 'reverse merge'
    git switch -q main
    git merge -q --ff-only topic
    Assert-Version '2.3.7'
    git branch parallel-series
    git switch -q -c next-series
    foreach ($path in 'Cargo.toml','Cargo.lock') {
        (Get-Content $path -Raw).Replace('2.3.0','2.4.0') | Set-Content $path -NoNewline
    }
    Save-Revision
    git switch -q main
    git merge -q --no-ff next-series -m 'new version'
    Assert-Version '2.4.1'
    Add-Content Cargo.toml @('[dev-dependencies.example]', 'version = "2.4.0"')
    Save-Revision
    Assert-Version '2.4.2'
    # A topic can try and revert a version bump before being fast-forwarded.
    foreach ($path in 'Cargo.toml','Cargo.lock') {
        (Get-Content $path -Raw).Replace('2.4.0','2.5.0') | Set-Content $path -NoNewline
    }
    Save-Revision
    git revert --no-edit HEAD
    Assert-Version '2.4.4'
    # Both branches selected the same version. Merging on the topic must
    # not hide the commits leading up to its own version change.
    git switch -q parallel-series
    Save-Revision
    git cherry-pick next-series
    git merge -q --no-ff -X theirs main -m 'same series'
    Assert-Version '2.4.7'
    Write-Host 'Version, retry and merge checks passed.'
} finally {
    Pop-Location
    Remove-Item -LiteralPath $fixture -Recurse -Force
}

# Exercise the read-only preflight with a local GitHub CLI stand-in.
function gh {
    if ($args[0] -eq 'api') { return $inventory }
    if ($args[0] -eq 'release' -and $args[1] -eq 'view' -and $published) { return $published }
    throw 'Unexpected GitHub lookup.'
}
$preflight = "$PSScriptRoot/../scripts/release-state.ps1"
$published = $null
$inventory = @()
$first = & $preflight -Repo fixture -Version 2.4.0
if (!$first.Promote -or $first.Latest -or $first.Tags) { throw 'Expected first publication.' }
$inventory = @{ tag_name = 'v2.4.0'; draft = $true; prerelease = $false } | ConvertTo-Json -Compress
$retry = & $preflight -Repo fixture -Version 2.4.0
if (!$retry.Promote -or $retry.Tags -notcontains 'v2.4.0') { throw 'Expected first draft retry.' }
$published = 'v2.4.1'
$inventory = @{ tag_name = $published; draft = $false; prerelease = $false } | ConvertTo-Json -Compress
$older = & $preflight -Repo fixture -Version 2.4.0
if ($older.Promote -or $older.Latest -ne $published) { throw 'An older retry would roll latest back.' }
$published = $null
try {
    & $preflight -Repo fixture -Version 2.4.2
    throw 'A failed latest lookup was mistaken for the first release.'
} catch {
    if ($_.Exception.Message -ne 'Unexpected GitHub lookup.') { throw }
}
Write-Host 'First release, draft and latest checks passed.'
