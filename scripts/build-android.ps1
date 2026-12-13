#requires -Version 7.4
# Use the Android SDK tools directly. The application has no Java dependencies.
param(
    [ValidateSet('arm64-v8a','armeabi-v7a','x86_64')]
    [string[]]$Abi = @('arm64-v8a','armeabi-v7a','x86_64'),
    [string]$Serial,
    [switch]$Release,
    [switch]$DeviceTests,
    [switch]$Setup
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($DeviceTests -and !$Serial) { throw '-DeviceTests requires -Serial.' }
if ($Release -and $PSBoundParameters.ContainsKey('Abi')) { throw 'Releases must include all architectures.' }
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { $env:Path = "$HOME/.cargo/bin;$env:Path" }
$sdk = $env:ANDROID_HOME ?? $env:ANDROID_SDK_ROOT ?? "$env:LOCALAPPDATA/Android/Sdk"
$ndk = '28.2.13676358'
$build = '36.0.0'
$api = 36
$min = 26
$targets = @{
    'arm64-v8a' = 'aarch64-linux-android'
    'armeabi-v7a' = 'armv7-linux-androideabi'
    'x86_64' = 'x86_64-linux-android'
}
$tools = "$sdk/build-tools/$build"
$platform = "$sdk/platforms/android-$api/android.jar"
$bin = "$sdk/ndk/$ndk/toolchains/llvm/prebuilt/windows-x86_64/bin"
$adb = "$sdk/platform-tools/adb.exe"
$requiredFiles = @($platform,"$tools/aapt2.exe","$bin/clang.exe",$adb)
if ($Setup -and ($requiredFiles | Where-Object { !(Test-Path $_) })) {
    $manager = "$sdk/cmdline-tools/latest/bin/sdkmanager.bat"
    if (!(Test-Path $manager)) { $manager = (Get-Command sdkmanager.bat -ErrorAction Stop).Source }
    & $manager "--sdk_root=$sdk" "platforms;android-$api" "build-tools;$build" "ndk;$ndk" platform-tools
}
if ($Setup) { rustup target add @($targets.Values) }
foreach ($path in $requiredFiles) {
    if (!(Test-Path $path)) { throw "Missing $path. See docs/android.md and run with -Setup." }
}
if (!$env:JAVA_HOME) {
    $env:JAVA_HOME = ((java -XshowSettings:properties -version 2>&1 |
        Select-String 'java.home = ').Line -split ' = ')[1]
}
$jdk = "$env:JAVA_HOME/bin"
if (!(Test-Path "$jdk/javac.exe")) { throw 'Set JAVA_HOME to a JDK. See docs/android.md.' }
if ($Serial) {
    $deviceAbi = (& $adb -s $Serial shell getprop ro.product.cpu.abi).Trim()
    if (!$targets.ContainsKey($deviceAbi)) { throw "Unsupported Android ABI: $deviceAbi" }
    if (!$Release -and !$PSBoundParameters.ContainsKey('Abi')) { $Abi = @($deviceAbi) }
    if ($DeviceTests -and $deviceAbi -notin $Abi) { throw "Include $deviceAbi to run device tests." }
}

$Abi = @($Abi | Select-Object -Unique)
$out = "$root/target/android"
$label = if ($Abi.Count -eq $targets.Count) { 'universal' } else { $Abi -join '-' }
$apk = "$out/StreamEast-$label-debug.apk"
$versionCode = 1
if ($Release) {
    # Main advances by fast-forward. A full history gives each release a larger integer.
    if ((git rev-parse --is-shallow-repository) -ne 'false') { throw 'Release builds require full Git history.' }
    $versionCode = [int](git rev-list --count HEAD)
    $apk = "$out/StreamEast-Android.apk"
    $identity = "$HOME/.android/streameast-release"
    $keyStore = "$identity/app.p12"
    $passwordFile = "$identity/password.dpapi"
    if (!(Test-Path $keyStore) -or !(Test-Path $passwordFile)) {
        throw 'Restore the existing Android signing identity. See docs/android.md.'
    }
}
$stage = Join-Path $out ([guid]::NewGuid().ToString())
$classes = "$stage/classes"
$payload = "$stage/payload"
New-Item -Type Directory -Path $classes,$payload -Force | Out-Null
try {
    # Keep checkout and registry paths out of native panic messages.
    $flags = @('-C', 'link-arg=-Wl,-z,max-page-size=16384')
    foreach ($prefix in $HOME,$env:CARGO_HOME,$env:RUSTUP_HOME,$root) {
        if ($prefix) {
            $flags += "--remap-path-prefix=$prefix=/build"
            $flags += "--remap-path-prefix=$($prefix.Replace('\','/'))=/build"
        }
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    foreach ($arch in $Abi) {
        $triple = $targets[$arch]
        $clang = $triple.Replace('armv7-', 'armv7a-')
        $key = $triple.Replace('-', '_')
        $cc = "$bin/$clang$min-clang.cmd"
        Set-Item "Env:CC_$key" $cc
        Set-Item "Env:AR_$key" "$bin/llvm-ar.exe"
        Set-Item "Env:CARGO_TARGET_$($key.ToUpperInvariant())_LINKER" $cc
        cargo rustc --lib --locked --release --target $triple --crate-type cdylib --target-dir "$root/target"
        $lib = "$root/target/$triple/release/libstreameast.so"
        $symbols = (& "$bin/llvm-nm.exe" -D --defined-only $lib) -join "`n"
        foreach ($method in 'runServer','stopServer') {
            if (!$symbols.Contains("Java_local_streameast_HelperService_$method")) {
                throw "Missing JNI method $method in $arch"
            }
        }
        New-Item -Type Directory -Path "$payload/lib/$arch" | Out-Null
        Copy-Item -LiteralPath $lib -Destination "$payload/lib/$arch/"
    }

    $version = (cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json).packages[0].version
    & "$tools/aapt2.exe" compile --dir android/res -o "$stage/res.zip"
    & "$tools/aapt2.exe" link -I $platform --manifest android/AndroidManifest.xml --java $stage `
        --min-sdk-version $min --target-sdk-version $api --version-name $version --version-code $versionCode `
        -o "$stage/base.apk" "$stage/res.zip"
    $sources = (Get-ChildItem android/src -Recurse -Filter '*.java').FullName
    & "$jdk/javac.exe" --release 17 -encoding UTF-8 -Xlint:all -Werror -cp $platform -d $classes `
        "$stage/local/streameast/R.java" @sources
    & "$jdk/jar.exe" cf "$stage/classes.jar" -C $classes .
    & "$jdk/java.exe" -cp "$tools/lib/d8.jar" com.android.tools.r8.D8 --min-api $min `
        --lib $platform --output $payload "$stage/classes.jar"
    $dex = (& "$tools/dexdump.exe" "$payload/classes.dex" | Select-String 'Class descriptor') -join "`n"
    foreach ($class in 'MainActivity','HelperService','Player') {
        if (!$dex.Contains("Llocal/streameast/$class;")) { throw "Missing Android class $class" }
    }
    & "$jdk/jar.exe" uf "$stage/base.apk" -C $payload .
    & "$tools/zipalign.exe" -f -P 16 4 "$stage/base.apk" "$stage/aligned.apk"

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
            $protected = Get-Content -LiteralPath $passwordFile | ConvertTo-SecureString
            $env:STREAMEAST_APKSIGNER_PASS = [Net.NetworkCredential]::new('', $protected).Password
            $pass = 'env:STREAMEAST_APKSIGNER_PASS'
        }
        & "$jdk/java.exe" -jar $signer sign --ks $keyStore --ks-pass $pass --v4-signing-enabled false `
            --out "$stage/signed.apk" "$stage/aligned.apk"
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
    foreach ($launcher in 'launchable-activity','leanback-launchable-activity') {
        if (!($info -like "${launcher}: name='local.streameast.MainActivity'*")) {
            throw "APK missing $launcher"
        }
    }
    foreach ($arch in $Abi) {
        if (!($info -like "native-code: *'$arch'*")) { throw "APK missing $arch" }
    }
    Move-Item -LiteralPath "$stage/signed.apk" -Destination $apk -Force
    Get-FileHash -LiteralPath $apk | Format-List
    if ($Serial) {
        & $adb -s $Serial install -r $apk
        & $adb -s $Serial shell am start -W -n local.streameast/.MainActivity
        $port = (& $adb -s $Serial forward tcp:0 tcp:7000).Trim()
        try {
            $manifest = Invoke-RestMethod "http://127.0.0.1:$port/manifest.json" -NoProxy
            if ($manifest.id -ne 'local.streameast.sports' -or $manifest.version -ne $version) {
                throw "Unexpected Stremio manifest on $Serial"
            }
            Write-Output "Verified StreamEast $version on $Serial"
        } finally {
            & $adb -s $Serial forward --remove "tcp:$port"
        }
        if ($DeviceTests) {
            # Run the real loopback server with deterministic, in-memory HLS feeds.
            $artifacts = cargo test --locked --release --target $targets[$deviceAbi] --test server `
                --no-run --message-format=json-render-diagnostics --target-dir "$root/target" | ConvertFrom-Json
            $suite = $artifacts | Where-Object { $_.target.name -eq 'server' -and $_.executable }
            if (!$suite.executable) { throw 'Missing server test binary' }
            $remote = "/data/local/tmp/streameast-$([guid]::NewGuid())"
            try {
                & $adb -s $Serial push $suite.executable $remote
                & $adb -s $Serial shell chmod 700 $remote
                # The subprocess test expects a desktop worker at a host build path.
                & $adb -s $Serial shell $remote --skip supervised_worker_reports_port_and_stops_on_pipe_close
            } finally {
                & $adb -s $Serial shell rm -f $remote
            }
        }
    }
} finally {
    if ((Split-Path (Resolve-Path -LiteralPath $stage).Path) -eq (Resolve-Path -LiteralPath $out).Path) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
