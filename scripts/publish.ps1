#requires -Version 7.4
# The production job receives one complete build from this workflow run.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = 'OhOkThisIsFine/streameast-on-stremio'
$head = git rev-parse HEAD
if ($env:GITHUB_REPOSITORY -ne $repo -or $env:GITHUB_SHA -ne $head -or
    $env:GITHUB_EVENT_NAME -ne 'push' -or $env:GITHUB_REF -ne 'refs/heads/main') {
    throw 'Only the main push workflow can publish.'
}
$version = & "$PSScriptRoot/release-version.ps1"
$tag = "v$version"
$windows = 'StreamEast-Windows-x64.exe','StreamEast-Windows-arm64.exe'
$installers = $windows + @(
    'StreamEast-Android.apk',
    'StreamEast-Linux-x64.deb', 'StreamEast-Linux-arm64.deb',
    'StreamEast-macOS-arm64.dmg', 'StreamEast-macOS-x64.dmg'
)
$names = $installers + 'StreamEast-Windows-x64.zip' + 'StreamEast-updates.json'
$links = "https://github.com/$repo/releases"
$readme = Get-Content README.md -Raw
$downloads = [regex]::Match($readme, '(?ms)^## Download\r?\n(.+?)^## ').Groups[1].Value.Trim()
foreach ($file in $installers) {
    if (!$downloads.Contains("]($links/latest/download/$file)")) { throw "Missing README download for $file" }
}
$stage = "$PWD/target/installer"
$hashes = @{}
$files = foreach ($file in $names) {
    $hashes[$file] = (Get-FileHash -LiteralPath "$stage/$file").Hash.ToLowerInvariant()
    "$stage/$file"
}
foreach ($file in $windows) {
    if ((Get-Item "$stage/$file").VersionInfo.ProductVersion.Trim() -ne $version) {
        throw "Installer version mismatch for $file"
    }
}
$updates = Get-Content -LiteralPath "$stage/StreamEast-updates.json" -Raw | ConvertFrom-Json -AsHashtable
if ($updates.version -cne $version -or $updates.versionCode -ne [int](git rev-list --count HEAD)) {
    throw 'Update metadata does not match this release.'
}
foreach ($file in $installers) {
    $entry = $updates.files[$file]
    if ($entry.sha256 -cne $hashes[$file] -or $entry.size -ne (Get-Item -LiteralPath "$stage/$file").Length) {
        throw "Update metadata mismatch for $file"
    }
}

function Get-Release {
    $release = gh release view $tag --repo $repo --json isDraft,targetCommitish,assets | ConvertFrom-Json
    if ($release.targetCommitish -ne $head) { throw "$tag belongs to a different commit." }
    return $release
}

$state = & "$PSScriptRoot/release-state.ps1" -Repo $repo -Version $version
if ($state.Tags -notcontains $tag) {
    if (git tag --list $tag) { throw "Refusing to reuse tag $tag." }
    $notes = $downloads.Replace("$links/latest/download/", "$links/download/$tag/").
        Replace('](#', "](https://github.com/$repo/blob/$tag/README.md#")
    $notes += "`n`nThe Windows x64 ZIP contains the same installer as the x64 EXE."
    gh release create $tag --repo $repo --target $head --draft --title "StreamEast $version" --notes $notes
}

$release = Get-Release
if ($release.isDraft) {
    # Retry interrupted uploads only on an unpublished draft for this exact SHA.
    gh release upload $tag @files --repo $repo --clobber
    $release = Get-Release
    if (!$release.isDraft -or $release.assets.Count -ne $names.Count) { throw 'Expected a complete draft.' }
    foreach ($file in $names) {
        $asset = $release.assets | Where-Object name -eq $file
        if ($asset.digest -ne "sha256:$($hashes[$file])") { throw "GitHub digest mismatch for $file" }
    }
    # Retrying an older workflow must never roll latest back.
    $makeLatest = $state.Promote.ToString().ToLowerInvariant()
    gh release edit $tag --repo $repo --draft=false "--latest=$makeLatest"
}
if ((gh api "repos/$repo/git/ref/tags/$tag" --jq .object.sha) -ne $head) { throw 'Published tag mismatch.' }
$now = gh release view --repo $repo --json tagName --jq .tagName
$expected = if ($state.Promote) { $tag } else { $state.Latest }
if ($now -ne $expected) { throw 'Unexpected latest release.' }

# A rerun may produce different binary timestamps. Never overwrite a public release.
$release = Get-Release
if ($release.isDraft -or $release.assets.Count -ne $names.Count) { throw 'Incomplete release.' }
$base = if ($now -eq $tag) { "$links/latest/download" } else { "$links/download/$tag" }
foreach ($file in $names) {
    $asset = $release.assets | Where-Object name -eq $file
    $check = "$stage/download-$file"
    curl.exe --disable --fail --silent --show-error --location "$base/$file" --output $check
    $digest = (Get-FileHash -LiteralPath $check).Hash.ToLowerInvariant()
    if ($asset.digest -ne "sha256:$digest") { throw "Public download mismatch for $file" }
    Write-Host "$base/$file verified SHA-256 $digest"
}
