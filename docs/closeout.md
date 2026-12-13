# Closeout

1. Review the task diff. For releases, sync Cargo.toml and Cargo.lock versions.
2. On the clean commit, run `pwsh -File scripts/verify.ps1` through the host verification ledger. [Prerequisites](development.md).
3. Fast-forward local `main`, push `origin main` to GitHub, verify the remote SHA and any CI.
4. For Windows releases, [build and check the ZIP](development.md). After an authorized [install](../README.md#setup), verify shortcuts, manifest and [active engine continuity](playback.md#updates).
5. Independently review delivery, retain evidence outside Git and close the owned worktree.
