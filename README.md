StreamEast for Stremio
======================

Watch live sports in Stremio. A local helper finds streams and switches servers automatically.

[**Download for Windows x64**][windows-zip]

You’ll need Windows x64, Stremio Desktop and Node.js 26 on PATH.

Setup
-----

1. Extract the Windows ZIP. In the extracted folder, type `powershell` in File Explorer’s address bar and press Enter.
2. Run `.\Install-Stremio.ps1`. Open Stremio from one of the shortcuts the installer lists as **Configured**. This starts the helper automatically.
3. In **Add-ons → Add add-on**, paste the address below and choose **Install**.

    `http://127.0.0.1:7000/manifest.json`

If PowerShell blocks the script or no shortcut matches, double-click `Start StreamEast.cmd` before opening Stremio. Leave that window open while watching and continue with step 3.

Watching
--------

Open **Discover → TV → StreamEast**, pick a game and choose **Watch Live**. Only watch streams you have permission to access.

To update, extract the new ZIP and rerun the installer. To remove the add-on, uninstall it in Stremio and restore any changed shortcuts with `.\Install-Stremio.ps1 -Restore`.

---

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)

[windows-zip]: https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-x64.zip
