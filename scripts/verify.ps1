#requires -Version 7.0
# Windows prerequisites are in docs/development.md.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)

cargo fmt --all --check &&
    cargo clippy --locked --all-targets -- -D warnings &&
    cargo test --locked --all-targets &&
    cargo test --locked --no-default-features --lib &&
    cargo check --locked --no-default-features --lib --target aarch64-linux-android &&
    & "$PSScriptRoot/build-windows.ps1" -Test &&
    & "$PSScriptRoot/check-paths.ps1" &&
    & "$PWD/tests/release.ps1" &&
    & "$PSScriptRoot/build-setup.ps1" -Fixture &&
    & "$PWD/target/setup-deps/node.exe" --check src/native.cjs &&
    & "$PWD/tests/installer.ps1" &&
    & "$PSScriptRoot/build-setup.ps1"
exit $LASTEXITCODE
