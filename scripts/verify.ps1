#requires -Version 7.4
# Windows prerequisites are in docs/development.md.
param([switch]$Android, [switch]$Release, [switch]$Hosted)

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)

cargo fmt --all --check &&
    cargo clippy --locked --all-targets -- -D warnings &&
    cargo test --locked --all-targets &&
    cargo test --locked --no-default-features --lib &&
    cargo check --locked --no-default-features --lib --target aarch64-linux-android &&
    & "$PSScriptRoot/build-windows.ps1" -Test -Hosted:$Hosted &&
    & "$PSScriptRoot/check-paths.ps1" &&
    & "$PWD/tests/release.ps1" &&
    & "$PWD/tests/publish.ps1" &&
    & "$PSScriptRoot/build-setup.ps1" -Fixture &&
    & "$PWD/target/setup-deps/node.exe" --check src/native.cjs &&
    & "$PWD/target/setup-deps/node.exe" --test tests/player.cjs &&
    & "$PWD/tests/installer.ps1" &&
    & "$PSScriptRoot/build-setup.ps1"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ($Release) {
    pwsh -File "$PSScriptRoot/build-android.ps1" -Release
} elseif ($Android) {
    pwsh -File "$PSScriptRoot/build-android.ps1"
}
exit $LASTEXITCODE
