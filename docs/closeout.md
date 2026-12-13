# Closeout

1. Review the task diff. For releases, sync Cargo.toml and Cargo.lock versions.
2. On the clean commit, run `pwsh -File scripts/verify.ps1` through the host verification ledger. [Prerequisites](../README.md#android-and-verification).
3. Fast-forward local `main`, push `origin main` to [GitHub](https://github.com/OhOkThisIsFine/streameast-on-stremio), verify the remote SHA and any CI.
4. Windows release only. Hash-check both binaries, installer, manual starter and README in the ZIP. After an [authorized install](../README.md#updating-without-interrupting-a-game), verify shortcuts, manifest and active engine continuity.
5. Independently review delivery, retain evidence outside Git and close the owned worktree.
