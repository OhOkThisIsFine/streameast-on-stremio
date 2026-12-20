#requires -Version 7.4
# Run separately from builds and publication, with only the update signing secret.
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][int]$VersionCode,
    [string]$Stage = "$PSScriptRoot/../target/installer",
    [string]$PublicKey = "$PSScriptRoot/../installer/updates.pub"
)
$ErrorActionPreference = 'Stop'
$key = [Security.Cryptography.ECDsa]::Create()
try {
    $private = [Convert]::FromBase64String($env:STREAMEAST_UPDATE_KEY)
    $env:STREAMEAST_UPDATE_KEY = $null
    $used = 0
    $key.ImportPkcs8PrivateKey($private, [ref]$used)
    $point = $key.ExportParameters($false).Q
    $public = [Convert]::ToBase64String([byte[]](@(4) + $point.X + $point.Y))
    if ($used -ne $private.Length -or $public -cne (Get-Content -LiteralPath $PublicKey -Raw).Trim()) {
        throw 'The update signing key does not match the installed public key.'
    }
    $files = [ordered]@{}
    foreach ($name in 'StreamEast-Windows-x64.exe', 'StreamEast-Windows-arm64.exe',
        'StreamEast-Linux-x64.deb', 'StreamEast-Linux-arm64.deb',
        'StreamEast-macOS-x64.dmg', 'StreamEast-macOS-arm64.dmg', 'StreamEast-Android.apk') {
        $path = Join-Path $Stage $name
        $size = (Get-Item -LiteralPath $path).Length
        $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        # Fixed format shared with src/updates.rs. Bind the platform and version to the bytes.
        $message = [Text.Encoding]::UTF8.GetBytes("StreamEast $Version $name $size $digest")
        $signature = $key.SignData($message, [Security.Cryptography.HashAlgorithmName]::SHA256,
            [Security.Cryptography.DSASignatureFormat]::IeeeP1363FixedFieldConcatenation)
        $files[$name] = @{ size = $size; sha256 = $digest; signature = [Convert]::ToBase64String($signature) }
    }
    @{ version = $Version; versionCode = $VersionCode; files = $files } |
        ConvertTo-Json -Depth 3 -Compress | Set-Content -LiteralPath "$Stage/StreamEast-updates.json" -Encoding utf8NoBOM
} finally {
    $key.Dispose()
    if ($private) { [Array]::Clear($private) }
}
