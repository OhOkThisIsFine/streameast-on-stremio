#requires -Version 7.0
param([switch]$Fixture)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$deps = [IO.Directory]::CreateDirectory("$root/target/setup-deps").FullName

function Get-SetupArchive([string]$Name, [string]$Uri, [string]$Digest) {
    $path = Join-Path $deps $Name
    $source = $path
    if (!(Test-Path -LiteralPath $path)) {
        $source = "$path.download"
        Invoke-WebRequest -Uri $Uri -OutFile $source
    }
    if ((Get-FileHash -LiteralPath $source).Hash -ne $Digest) { throw "Unexpected SHA-256 for $Name" }
    if ($source -ne $path) { Move-Item -LiteralPath $source -Destination $path }
    return $path
}

$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
$tool = if ($cargo) { $cargo.Source } else { Join-Path $HOME '.cargo/bin/cargo.exe' }
$metadata = & $tool metadata --locked --no-deps --format-version 1 --manifest-path "$root/Cargo.toml"
if ($LASTEXITCODE) { throw 'Could not read Cargo package version' }
$version = ($metadata | ConvertFrom-Json).packages[0].version
$payload = "$root/target/windows-payload"
$worker = (Get-FileHash -LiteralPath "$payload/streameast.exe").Hash.ToLowerInvariant()
$launcher = (Get-FileHash -LiteralPath "$payload/streameast-launcher.exe").Hash.ToLowerInvariant()

# Use native runners. Windows on Arm can also execute x64 binaries, so a
# successful launch alone cannot verify the architecture of the payload.
$arch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
switch ($arch) {
    'x64' {
        $machine = [System.Reflection.PortableExecutable.Machine]::Amd64
        $digest = '879421a4c4fc4c77a55c8e12ac1e1dadb3c4d4a52292d89d86a853468ba97f53'
    }
    'arm64' {
        $machine = [System.Reflection.PortableExecutable.Machine]::Arm64
        $digest = 'bc314197252db356d936f0e3d9c5e6f7fe3440769d1e34360994dae99cbdf32b'
    }
    default { throw "Unsupported Windows architecture $arch" }
}
$node = "node-v26.15.0-win-$arch"
$runtime = Get-SetupArchive "$node.zip" "https://nodejs.org/dist/v26.15.0/$node.zip" $digest
$zip = [IO.Compression.ZipFile]::OpenRead($runtime)
try {
    [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.GetEntry("$node/node.exe"), "$deps/node.exe", $true)
    [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.GetEntry("$node/LICENSE"), "$deps/Node-LICENSE.txt", $true)
} finally {
    $zip.Dispose()
}
foreach ($file in "$payload/streameast.exe", "$payload/streameast-launcher.exe", "$deps/node.exe") {
    $reader = [System.Reflection.PortableExecutable.PEReader]::new([IO.File]::OpenRead($file))
    try {
        if ($reader.PEHeaders.CoffHeader.Machine -ne $machine) { throw "Expected $arch in $file" }
    } finally { $reader.Dispose() }
}
# The standalone download and the signed copy inside the pinned ZIP differ.
$nodeHash = (Get-FileHash -LiteralPath "$deps/node.exe").Hash.ToLowerInvariant()
& "$deps/node.exe" --permission --allow-net --disallow-code-generation-from-strings --eval 'void 0'
if ($LASTEXITCODE) { throw 'Bundled Node runtime check failed' }

$archive = Get-SetupArchive 'compiler.zip' `
    'https://api.nuget.org/v3-flatcontainer/tools.innosetup/6.7.3/tools.innosetup.6.7.3.nupkg' `
    'f780898e402ff80612cc8d9fcb8c6e02932bd1cb4c900ffdaa31f9341cfb49f4'
$defines = @("/DAppVersion=$version", "/DAppArch=$arch", "/DAppMachine=$([int]$machine)",
    "/DWorkerHash=$worker", "/DLauncherHash=$launcher", "/DNodeHash=$nodeHash")
if ($arch -eq 'arm64') { $defines += '/DNativeArm64' }
if ($Fixture) { $defines += '/DFixture' }
if ($Fixture -or ($env:GITHUB_ACTIONS -eq 'true' -and $env:GITHUB_EVENT_NAME -eq 'push' -and
    $env:GITHUB_REPOSITORY -eq 'OhOkThisIsFine/streameast-on-stremio' -and $env:GITHUB_REF -eq 'refs/heads/main')) {
    Set-Content -LiteralPath "$deps/version.txt" -Value $version -Encoding ascii -NoNewline
    $defines += '/DAutomaticUpdates'
}

# A fresh extraction prevents an old compiler or include file from affecting setup.
$compiler = Join-Path $deps ([IO.Path]::GetRandomFileName())
try {
    Expand-Archive -LiteralPath $archive -DestinationPath $compiler
    & "$compiler/tools/ISCC.exe" /Q @defines "$root/installer/windows.iss"
    if ($LASTEXITCODE) { throw 'Inno Setup compilation failed' }
} finally {
    $resolved = (Resolve-Path -LiteralPath $compiler -ErrorAction SilentlyContinue).ProviderPath
    if ($resolved -and (Split-Path -Parent $resolved) -eq $deps -and $resolved -eq $compiler) {
        # Windows on ARM can briefly retain the emulated compiler image after exit.
        # Each build uses a fresh directory, so a cleanup lock cannot affect the next one.
        try {
            Remove-Item -LiteralPath $resolved -Recurse -Force -ErrorAction Stop
        } catch [UnauthorizedAccessException], [IO.IOException] {
            Write-Warning "Temporary compiler files are still in use at $resolved."
        }
    }
}
