#requires -Version 7.4
# Sign in a fresh runner, with no build tools or tests running under the signing identity.
param(
    [Parameter(Mandatory)][string]$UnsignedApk,
    [Parameter(Mandatory)][string]$Apk,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][int]$VersionCode,
    [string[]]$Abi = @('arm64-v8a','armeabi-v7a','x86_64'),
    [switch]$Release
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($Release -and $PSBoundParameters.ContainsKey('Abi')) { throw 'Releases must include all architectures.' }
$sdk = $env:ANDROID_HOME ?? $env:ANDROID_SDK_ROOT ?? "$env:LOCALAPPDATA/Android/Sdk"
$tools = "$sdk/build-tools/36.0.0"
$jdk = "$env:JAVA_HOME/bin"
$stage = [IO.Directory]::CreateTempSubdirectory('streameast-sign-').FullName
try {
    $signer = "$tools/lib/apksigner.jar"
    if (!$Release) {
        $keyStore = "$HOME/.android/streameast-debug.jks"
        if (!(Test-Path $keyStore)) {
            New-Item -Type Directory -Force (Split-Path $keyStore) | Out-Null
            & "$jdk/keytool.exe" -genkeypair -keystore $keyStore -storepass android -keypass android `
                -alias androiddebugkey -keyalg RSA -dname 'CN=Android Debug,O=Android,C=US' -validity 10000
        }
    }
    $pass = 'pass:android'
    try {
        if ($Release) {
            if ($env:GITHUB_ACTIONS) {
                if (!$env:ANDROID_KEYSTORE_BASE64 -or !$env:ANDROID_KEYSTORE_PASSWORD) {
                    throw 'Missing production signing secrets.'
                }
                $keyStore = "$stage/app.p12"
                [IO.File]::WriteAllBytes($keyStore, [Convert]::FromBase64String($env:ANDROID_KEYSTORE_BASE64))
                $env:STREAMEAST_APKSIGNER_PASS = $env:ANDROID_KEYSTORE_PASSWORD
                $env:ANDROID_KEYSTORE_BASE64 = $env:ANDROID_KEYSTORE_PASSWORD = $null
            } else {
                $identity = "$HOME/.android/streameast-release"
                $keyStore = "$identity/app.p12"
                $protected = Get-Content -LiteralPath "$identity/password.dpapi" | ConvertTo-SecureString
                $env:STREAMEAST_APKSIGNER_PASS = [Net.NetworkCredential]::new('', $protected).Password
            }
            $pass = 'env:STREAMEAST_APKSIGNER_PASS'
        }
        & "$jdk/java.exe" -jar $signer sign --ks $keyStore --ks-pass $pass --v4-signing-enabled false `
            --out "$stage/signed.apk" $UnsignedApk
    } finally {
        if ($Release) { $env:STREAMEAST_APKSIGNER_PASS = $null }
    }
    $cert = & "$jdk/java.exe" -jar $signer verify --print-certs "$stage/signed.apk"
    $fingerprint = '037e48204900112e9b4686e8e9fe2e609214430c230b03f79be495c9636d6acf'
    if ($Release -and "Signer #1 certificate SHA-256 digest: $fingerprint" -notin $cert) {
        throw 'The APK signer does not match the StreamEast release certificate.'
    }
    $cert | Select-String 'certificate SHA-256 digest' | ForEach-Object Line
    & "$tools/zipalign.exe" -c -P 16 4 "$stage/signed.apk"
    $info = & "$tools/aapt2.exe" dump badging "$stage/signed.apk"
    if ("minSdkVersion:'25'" -notin $info) { throw 'Expected Android API 25 for Fire OS 6.' }
    if (!$info[0].Contains("name='local.streameast'") -or !$info[0].Contains("versionName='$Version'") -or
        !$info[0].Contains("versionCode='$VersionCode'")) { throw 'APK package or version mismatch.' }
    foreach ($launcher in 'launchable-activity','leanback-launchable-activity') {
        if (!($info -like "${launcher}: name='local.streameast.MainActivity'*")) {
            throw "APK missing $launcher"
        }
    }
    foreach ($arch in $Abi) {
        if (!($info -clike "native-code: *'$arch'*")) { throw "APK missing $arch" }
    }
    Move-Item -LiteralPath "$stage/signed.apk" -Destination $apk -Force
    Get-FileHash -LiteralPath $apk | Format-List
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
