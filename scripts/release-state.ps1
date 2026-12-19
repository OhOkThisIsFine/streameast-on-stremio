#requires -Version 7.4
# Read-only preflight. Drafts reserve tags but cannot be the latest release.
param([string]$Repo, [version]$Version)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$releases = @(gh api --paginate "repos/$Repo/releases" --jq '.[] | {tag_name, draft, prerelease} | @json' |
    ForEach-Object { $_ | ConvertFrom-Json })
$latest = $null
if ($releases | Where-Object { !$_.draft -and !$_.prerelease }) {
    $latest = gh release view --repo $Repo --json tagName --jq .tagName
    if (!$latest) { throw 'Missing latest tag for existing public releases.' }
}
@{
    Tags = $releases.tag_name
    Latest = $latest
    Promote = !$latest -or $Version -gt [version]$latest.TrimStart('v')
}
