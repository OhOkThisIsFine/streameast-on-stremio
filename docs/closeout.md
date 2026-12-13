# Closeout

1. Review the diff. Run the full local verification gate on the clean committed worktree with `node "$HOME/.agent-config/verify-green.mjs" record -- pwsh -File scripts/verify.ps1 -Release`, then `node "$HOME/.agent-config/verify-green.mjs" check`. For Android changes include the [device checks](android.md#device-checks).
2. Land the verified commit with `node "$HOME/.agent-config/lap-worktree.mjs" land` and push main. GitHub [builds and publishes all installers automatically](development.md#release). Routine merges need no version edit or publish command.
3. Follow the run for the pushed SHA through publication. Verify the release tag, downloads and commit agree. Check the latest links unless a newer push superseded this release. Keep the worktree until delivery is verified. See [recovery](development.md#recovery) on failure.
4. After an authorized [Windows install](../README.md#windows-setup), verify shortcuts, manifest and [active engine continuity](playback.md#updates).
5. Independently review delivery, retain evidence outside Git and close the owned worktree.
