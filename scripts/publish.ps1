#requires -Version 7.4
# Run from the release worktree. Only a complete, verified set can become latest.
param(
    [switch]$PrepareOnly,
    [switch]$Resume,
    [string]$Notes
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { $env:Path = "$HOME/.cargo/bin;$env:Path" }
$repo = 'OhOkThisIsFine/streameast-on-stremio'
$lap = "$HOME/.agent-config/lap-worktree.mjs"
$ledger = "$HOME/.agent-config/verify-green.mjs"
$head = git rev-parse HEAD
$version = (cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json).packages[0].version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'A stable Cargo version is required.' }
$tag = "v$version"
$names = 'StreamEast-Setup.exe','StreamEast-Windows-x64.zip','StreamEast-Android.apk'
$links = "https://github.com/$repo/releases/latest/download"
$stage = "$PWD/target/publish/$head"
$receipt = "$stage/verified.json"

function Assert-ReleaseTree {
    if ((git rev-parse HEAD) -ne $head -or (git status --porcelain)) { throw 'Release requires a clean, unchanged commit.' }
    foreach ($remote in 'fetch','push') {
        $url = if ($remote -eq 'push') { git remote get-url --push origin } else { git remote get-url origin }
        if (($url -replace '\.git$','') -notin "https://github.com/$repo","git@github.com:$repo") {
            throw 'Unexpected origin repository.'
        }
    }
    $check = node $lap land --check --json | ConvertFrom-Json
    if (!$check.fetch.ok -or !$check.canFastForward -or $check.head -ne $head -or $check.defaultBranch -ne 'main') {
        throw 'Cannot confirm a fast-forward to main. Check lap-worktree status.'
    }
    $readme = Get-Content README.md -Raw
    foreach ($file in $names[0],$names[2]) {
        if (!$readme.Contains("]($links/$file)")) { throw "Missing README link for $file" }
    }
}

function Get-AssetHashes {
    $hashes = @{}
    foreach ($file in $names) {
        $hashes[$file] = (Get-FileHash -LiteralPath "$stage/$file").Hash.ToLowerInvariant()
    }
    return $hashes
}

function Assert-ReleaseAssets {
    node $ledger check | Out-Host
    $record = Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json -AsHashtable
    if ($record.head -ne $head -or $record.tag -ne $tag) { throw 'Wrong build receipt.' }
    $actual = Get-AssetHashes
    foreach ($file in $names) {
        if ($actual[$file] -ne $record.hashes[$file]) { throw "Changed release file $file. Prepare again." }
    }
    return $actual
}

Assert-ReleaseTree
$latest = gh release view --repo $repo --json tagName --jq .tagName
if ($latest -ne $tag -and [version]$latest.TrimStart('v') -ge [version]$version) {
    throw "Version $tag must be newer than $latest."
}
if (!$Resume) {
    if ($latest -eq $tag -or (git ls-remote origin "refs/tags/$tag")) { throw "Bump Cargo.toml and Cargo.lock past $tag." }
    node $ledger record -- pwsh -File scripts/verify.ps1 -Release
    Assert-ReleaseTree
    node $ledger check
    New-Item -ItemType Directory -Force $stage | Out-Null
    $zip = "$stage/$([guid]::NewGuid()).zip"
    & "$PSScriptRoot/check-paths.ps1" -Archive $zip -Build
    & "$PSScriptRoot/check-paths.ps1" -Archive $zip
    Copy-Item -LiteralPath "target/installer/$($names[0])" -Destination $stage -Force
    Move-Item -LiteralPath $zip -Destination "$stage/$($names[1])" -Force
    Copy-Item -LiteralPath "target/android/$($names[2])" -Destination $stage -Force
    @{head=$head; tag=$tag; hashes=Get-AssetHashes} | ConvertTo-Json | Set-Content $receipt
}
$hashes = Assert-ReleaseAssets
Write-Host "Verified $tag at $head in $stage"
if ($PrepareOnly) { return }

$existing = gh api --paginate "repos/$repo/releases" --jq '.[].tag_name'
if ($existing -contains $tag) {
    $previous = gh release view $tag --repo $repo --json isDraft,targetCommitish | ConvertFrom-Json
    if (!$Resume -or $previous.targetCommitish -ne $head) { throw "Inspect the existing $tag release before continuing." }
} elseif (git ls-remote origin "refs/tags/$tag") {
    throw "Refusing to reuse existing tag $tag."
}

if ((git rev-parse main) -ne $head) { node $lap land }
if ((git rev-parse main) -ne $head) { throw 'Local main was not fast-forwarded.' }
git push origin main
if ((git ls-remote origin refs/heads/main) -ne "$head`trefs/heads/main") { throw 'Remote main differs from the verified commit.' }
if ((gh run list --repo $repo --commit $head --json conclusion | ConvertFrom-Json) | Where-Object { $_.conclusion -ne 'success' }) {
    throw 'Review GitHub Actions on this commit before resuming.'
}

if ($existing -notcontains $tag) {
    $files = foreach ($file in $names) { "$stage/$file" }
    $description = 'Install StreamEast-Setup.exe on Windows x64 or StreamEast-Android.apk on Android phones and Android TV. The ZIP contains the same Windows installer.'
    if ($Notes) { $description = "$Notes`n`n$description" }
    gh release create $tag @files --repo $repo --target $head --draft --title "StreamEast $version" --notes $description
}
$release = gh release view $tag --repo $repo --json isDraft,targetCommitish,assets | ConvertFrom-Json
if ($release.targetCommitish -ne $head -or $release.assets.Count -ne $names.Count) { throw 'Wrong release target or incomplete asset set.' }
foreach ($file in $names) {
    $asset = $release.assets | Where-Object name -eq $file
    if ($asset.digest -ne "sha256:$($hashes[$file])") { throw "GitHub digest mismatch for $file" }
}
if ($release.isDraft) { gh release edit $tag --repo $repo --draft=false --latest }
if ((git ls-remote origin "refs/tags/$tag") -ne "$head`trefs/tags/$tag") { throw 'Published tag mismatch.' }
if ((gh release view --repo $repo --json tagName --jq .tagName) -ne $tag) { throw "$tag is not latest." }
foreach ($file in $names) {
    $check = "$stage/download-$file"
    curl.exe --disable --fail --silent --show-error --location "$links/$file" --output $check
    if ((Get-FileHash $check).Hash -ne $hashes[$file]) { throw "Public download mismatch for $file" }
    Write-Host "$links/$file verified SHA-256 $($hashes[$file])"
}
