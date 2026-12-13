#requires -Version 7.0
# Run from a Windows checkout with the dependencies in README.md installed.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)

cargo fmt --all --check &&
    cargo clippy --locked --all-targets -- -D warnings &&
    cargo test --locked --all-targets &&
    cargo test --locked --no-default-features --lib &&
    cargo check --locked --no-default-features --lib --target aarch64-linux-android &&
    & "$PSScriptRoot/build-windows.ps1" -Test &&
    python scripts/check_paths.py &&
    node --check native.cjs &&
    python -m compileall -q . &&
    uvx ruff check . &&
    uvx ty check --python (Get-Command python).Source &&
    python -m unittest discover -v
exit $LASTEXITCODE
