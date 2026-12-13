# Remap build paths before running release tests or packaging the executables.
param([switch]$Test, [switch]$Hosted)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
$tool = if ($cargo) { $cargo.Source } else { Join-Path $HOME '.cargo\bin\cargo.exe' }
$target = Join-Path $root 'target'

# Rust embeds dependency source paths in panic messages even after stripping
# symbols. Cargo's unit separator preserves paths with spaces as single flags.
$previous = $env:CARGO_ENCODED_RUSTFLAGS
$separator = [char]31
$flags = if ($null -ne $previous) { $previous -split $separator } else { $env:RUSTFLAGS -split ' ' }
$flags = @($flags | Where-Object { $_ })
$roots = @($HOME, $env:USERPROFILE, $env:CARGO_HOME, $env:RUSTUP_HOME, $root)
foreach ($path in ($roots | Where-Object { $_ } | Select-Object -Unique)) {
    $native = [IO.Path]::GetFullPath($path)
    foreach ($prefix in @($native, $native.Replace('\', '/'))) {
        $flags += "--remap-path-prefix=$prefix=/build"
    }
}

Push-Location -LiteralPath $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $separator
    & $tool build --locked --release --bins --target-dir $target
    if ($LASTEXITCODE) { throw 'Could not build the Windows binaries' }

    if ($Test) {
        # The hosted image lacks the user's Stremio DLL and FFmpeg installation.
        $suites = if ($Hosted) { 'upgrade' } else { 'upgrade', 'overlap', 'mpv' }
        foreach ($suite in $suites) {
            $extra = if ($suite -ne 'upgrade') { '--', '--ignored', '--nocapture' }
            & $tool test --locked --release --target-dir $target --test $suite @extra
            if ($LASTEXITCODE) { throw "Release test failed ($suite)" }
        }
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    Pop-Location
}
