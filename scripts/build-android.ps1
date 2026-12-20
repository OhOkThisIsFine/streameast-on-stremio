#requires -Version 7.4
# Use the Android SDK tools directly. The application has no Java dependencies.
param(
    [ValidateSet('arm64-v8a','armeabi-v7a','x86_64')]
    [string[]]$Abi = @('arm64-v8a','armeabi-v7a','x86_64'),
    [string]$Serial,
    [switch]$Release,
    [switch]$Unsigned,
    [switch]$DeviceTests,
    [switch]$Setup
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($Unsigned -and (!$Release -or $Serial)) { throw '-Unsigned requires -Release without -Serial.' }
if ($DeviceTests -and !$Serial) { throw '-DeviceTests requires -Serial.' }
if ($Release -and $PSBoundParameters.ContainsKey('Abi')) { throw 'Releases must include all architectures.' }
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { $env:Path = "$HOME/.cargo/bin;$env:Path" }
$sdk = $env:ANDROID_HOME ?? $env:ANDROID_SDK_ROOT ?? "$env:LOCALAPPDATA/Android/Sdk"
$ndk = '28.2.13676358'
$build = '36.0.0'
$api = 36
$min = 25 # Fire OS 6 on the first-generation Fire TV Stick 4K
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
& "$jdk/javac.exe" --release 17 -version
if ($Serial) {
    $deviceAbi = (& $adb -s $Serial shell getprop ro.product.cpu.abi).Trim()
    if (!$targets.ContainsKey($deviceAbi)) { throw "Unsupported Android ABI: $deviceAbi" }
    if (!$Release -and !$PSBoundParameters.ContainsKey('Abi')) { $Abi = @($deviceAbi) }
    if ($DeviceTests -and $deviceAbi -notin $Abi) { throw "Include $deviceAbi to run device tests." }
}

$Abi = @($Abi.ToLowerInvariant() | Select-Object -Unique)
$out = "$root/target/android"
$label = if ($Abi.Count -eq $targets.Count) { 'universal' } else { $Abi -join '-' }
$apk = "$out/StreamEast-$label-debug.apk"
$versionCode = 1
if ($Release) {
    # Main advances by fast-forward. A full history gives each release a larger integer.
    if ((git rev-parse --is-shallow-repository) -ne 'false') { throw 'Release builds require full Git history.' }
    $versionCode = [int](git rev-list --count HEAD)
    $apk = "$out/StreamEast-Android.apk"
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
    foreach ($suite in 'PlayerCallsTest','ReleaseTest') {
        & "$jdk/javac.exe" --release 17 -encoding UTF-8 -Xlint:all -Werror -cp $classes -d "$stage/tests" "tests/$suite.java"
        & "$jdk/java.exe" -ea -cp "$classes;$stage/tests" "local.streameast.$suite"
    }
    & "$jdk/jar.exe" cf "$stage/classes.jar" -C $classes .
    & "$jdk/java.exe" -cp "$tools/lib/d8.jar" com.android.tools.r8.D8 --min-api $min `
        --lib $platform --output $payload "$stage/classes.jar"
    $dex = (& "$tools/dexdump.exe" "$payload/classes.dex" | Select-String 'Class descriptor') -join "`n"
    foreach ($class in 'MainActivity','HelperService','Player','Updates','Release') {
        if (!$dex.Contains("Llocal/streameast/$class;")) { throw "Missing Android class $class" }
    }
    & "$jdk/jar.exe" uf "$stage/base.apk" -C $payload .
    & "$tools/zipalign.exe" -f -P 16 4 "$stage/base.apk" "$stage/aligned.apk"

    if ($Unsigned) {
        Move-Item -LiteralPath "$stage/aligned.apk" -Destination "$out/unsigned.apk" -Force
        return
    }
    $options = if ($Release) { @{ Release = $true } } else { @{ Abi = $Abi } }
    & "$PSScriptRoot/sign-android.ps1" -UnsignedApk "$stage/aligned.apk" -Apk $apk `
        -Version $version -VersionCode $versionCode @options
    if ($Serial) {
        & $adb -s $Serial install -r $apk
        & $adb -s $Serial shell am start -W --activity-clear-top -n local.streameast/.MainActivity
        $port = (& $adb -s $Serial forward tcp:0 tcp:7000).Trim()
        try {
            # Activity startup can finish before the service binds its listener.
            # Retry transport failures only while Android still has the service.
            while ($true) {
                try {
                    $manifest = Invoke-RestMethod "http://127.0.0.1:$port/manifest.json" -NoProxy
                    break
                } catch [System.Net.Http.HttpRequestException], [System.IO.IOException] {
                    if ($_.Exception -is [System.Net.Http.HttpRequestException] -and $_.Exception.StatusCode) { throw }
                    $services = & $adb -s $Serial shell dumpsys activity services local.streameast
                    if (!($services -match 'ServiceRecord\{.*local\.streameast/(local\.streameast)?\.HelperService')) { throw }
                }
            }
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
            $worker = $artifacts | Where-Object { $_.target.name -eq 'streameast' -and $_.target.kind -contains 'bin' -and $_.executable }
            if (!$worker.executable) { throw 'Missing server worker binary' }
            $remote = "/data/local/tmp/streameast-$([guid]::NewGuid())"
            try {
                & $adb -s $Serial push $suite.executable $remote
                & $adb -s $Serial push $worker.executable "$remote.worker"
                & $adb -s $Serial shell chmod 700 $remote "$remote.worker"
                & $adb -s $Serial shell $remote
            } finally {
                & $adb -s $Serial shell rm -f $remote "$remote.worker"
            }
        }
    }
} finally {
    if ((Split-Path (Resolve-Path -LiteralPath $stage).Path) -eq (Resolve-Path -LiteralPath $out).Path) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
