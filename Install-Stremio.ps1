# Install or restore the current user's existing Stremio shortcuts.
[CmdletBinding()]
param([switch]$Restore)
$ErrorActionPreference = 'Stop'
$homeDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'StreamEast-on-Stremio'
$launcher = Join-Path $homeDir 'launcher.py'
$shortcuts = [ordered]@{
    StartMenu = [Environment]::GetFolderPath('Programs')
    Taskbar = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar'
    Desktop = [Environment]::GetFolderPath('DesktopDirectory')
}
$shell = New-Object -ComObject WScript.Shell

if (-not $Restore) {
    $pythonw = python -c "import sys, PIL, psutil; from pathlib import Path; print(Path(sys.executable).with_name('pythonw.exe'))"
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $pythonw)) {
        throw 'Install Python for Windows and the packages in requirements.txt first.'
    }
    Get-Command node.exe -ErrorAction Stop | Out-Null
    New-Item -ItemType Directory -Path $homeDir -Force | Out-Null
    foreach ($file in 'launcher.py','addon.py','provider.py','catalog.py','diagnostics.py','schedule.py','playback.py','native.cjs',
                      'alignment.py','buffering.py','continuity.py','fingerprint.py','handoff.py','timeline.py','timing.py') {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $homeDir
    }
}

$matched = $false
foreach ($entry in $shortcuts.GetEnumerator()) {
    $path = Join-Path $entry.Value 'Stremio.lnk'
    if (!(Test-Path -LiteralPath $path)) { continue }
    $backup = Join-Path $homeDir ($entry.Key + '.original.lnk')
    $link = $shell.CreateShortcut($path)
    $managed = $link.Arguments.StartsWith('"' + $launcher + '" ')
    if ($Restore) {
        if (!$managed) { continue }
        Copy-Item -LiteralPath $backup -Destination $path
        Write-Output "Restored $path"
    } else {
        if ($managed) {
            $original = $shell.CreateShortcut($backup)
        } else {
            $original = $link
        }
        $exe = $original.TargetPath
        if ((Split-Path $exe -Leaf) -ne 'stremio-shell-ng.exe' -or $original.Arguments -or !(Test-Path -LiteralPath $exe)) {
            continue
        }
        if (!$managed) { Copy-Item -LiteralPath $path -Destination $backup }
        $link.TargetPath = $pythonw
        $link.Arguments = '"' + $launcher + '" "' + $exe + '"'
        $link.WorkingDirectory = $homeDir
        $link.IconLocation = "$exe,0"
        $link.Description = 'Stremio with local StreamEast playback'
        $link.Save()
        Write-Output "Configured $path"
    }
    $matched = $true
}
if (!$matched) { throw 'No matching Stremio shortcuts found for this user.' }
