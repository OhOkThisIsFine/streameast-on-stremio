# Make an offline feed for the Rust verifier using the production signing code
# and a throwaway key. No access to the real signing key is needed.
$ErrorActionPreference = 'Stop'
$stage = [IO.Directory]::CreateTempSubdirectory('update test ').FullName
$key = [Security.Cryptography.ECDsa]::Create([Security.Cryptography.ECCurve+NamedCurves]::nistP256)
try {
    foreach ($file in 'StreamEast-Windows-x64.exe', 'StreamEast-Windows-arm64.exe',
        'StreamEast-Linux-x64.deb', 'StreamEast-Linux-arm64.deb',
        'StreamEast-macOS-x64.dmg', 'StreamEast-macOS-arm64.dmg', 'StreamEast-Android.apk') {
        [IO.File]::WriteAllText("$stage/$file", 'fixture')
    }
    $point = $key.ExportParameters($false).Q
    $public = [Convert]::ToBase64String([byte[]](@(4) + $point.X + $point.Y))
    Set-Content -LiteralPath "$stage/test.pub" -Value $public
    $env:STREAMEAST_UPDATE_KEY = [Convert]::ToBase64String($key.ExportPkcs8PrivateKey())
    & "$PSScriptRoot/../scripts/sign-updates.ps1" -Version 2.5.10 -VersionCode 42 -Stage $stage -PublicKey "$stage/test.pub"
    $public
    Get-Content -LiteralPath "$stage/StreamEast-updates.json"
} finally {
    $key.Dispose()
    Remove-Item -LiteralPath $stage -Recurse -Force
}
