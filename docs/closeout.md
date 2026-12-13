# Closeout

1. Review the diff. Set a new stable version in Cargo.toml and Cargo.lock before the final commit.
2. From the clean release worktree, run `pwsh -File scripts/publish.ps1` for every merge to main. It verifies both builds through the host ledger, lands, pushes, publishes the installers together and checks the public downloads. For Android changes use [prepare, device checks and resume](development.md#release).
3. Confirm the latest tag, main and the tested commit agree. Check CI when configured. Stop on a missing installer, broken download or wrong checksum. Keep the worktree and release receipt until publication is verified.
4. After an authorized [Windows install](../README.md#windows-setup), verify shortcuts, manifest and [active engine continuity](playback.md#updates).
5. Independently review delivery, retain evidence outside Git and close the owned worktree.
