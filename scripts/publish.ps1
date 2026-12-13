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
$names = 'StreamEast-Setup.exe','StreamEast-Windows-x64.zip','StreamEast-Android.apk'
$links = "https://github.com/$repo/releases"
$readme = Get-Content README.md -Raw
foreach ($file in $names[0],$names[2]) {
    if (!$readme.Contains("]($links/latest/download/$file)")) { throw "Missing README link for $file" }
}
$stage = "$PWD/target/installer"
$hashes = @{}
$files = foreach ($file in $names) {
    $hashes[$file] = (Get-FileHash -LiteralPath "$stage/$file").Hash.ToLowerInvariant()
    "$stage/$file"
}
if ((Get-Item "$stage/StreamEast-Setup.exe").VersionInfo.ProductVersion.Trim() -ne $version) {
    throw 'Windows installer version mismatch.'
}

function Get-Release {
    $release = gh release view $tag --repo $repo --json isDraft,targetCommitish,assets | ConvertFrom-Json
    if ($release.targetCommitish -ne $head) { throw "$tag belongs to a different commit." }
    return $release
}

$latest = gh release view --repo $repo --json tagName --jq .tagName
$promote = [version]$version -gt [version]$latest.TrimStart('v')
$existing = gh api --paginate "repos/$repo/releases" --jq '.[].tag_name'
if ($existing -notcontains $tag) {
    if (git tag --list $tag) { throw "Refusing to reuse tag $tag." }
    $notes = 'Install StreamEast-Setup.exe on Windows x64 or StreamEast-Android.apk on Android phones and Android TV. The ZIP contains the same Windows installer.'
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
    $makeLatest = $promote.ToString().ToLowerInvariant()
    gh release edit $tag --repo $repo --draft=false "--latest=$makeLatest"
}
if ((gh api "repos/$repo/git/ref/tags/$tag" --jq .object.sha) -ne $head) { throw 'Published tag mismatch.' }
$now = gh release view --repo $repo --json tagName --jq .tagName
$expected = if ($promote) { $tag } else { $latest }
if ($now -ne $expected) { throw 'Unexpected latest release.' }

# A rerun may produce different binary timestamps. Never overwrite a public release.
$release = Get-Release
if ($release.isDraft -or $release.assets.Count -ne $names.Count) { throw 'Incomplete release.' }
$base = if ($now -eq $tag) { "$links/latest/download" } else { "$links/download/$tag" }
foreach ($file in $names) {
    $asset = $release.assets | Where-Object name -eq $file
    $check = "$stage/download-$file"
    curl.exe --disable --fail --silent --show-error --location "$base/$file" --output $check
    $digest = (Get-FileHash $check).Hash.ToLowerInvariant()
    if ($asset.digest -ne "sha256:$digest") { throw "Public download mismatch for $file" }
    Write-Host "$base/$file verified SHA-256 $digest"
}
