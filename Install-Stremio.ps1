# Stage a complete local Rust worker, then switch future Stremio lookups to it.
[CmdletBinding(DefaultParameterSetName='Install')]
param(
    [Parameter(ParameterSetName='Restore',Mandatory)][switch]$Restore,
    [Parameter(ParameterSetName='Rollback',Mandatory)][switch]$Rollback,
    [Parameter(ParameterSetName='Install')][string]$BinaryDirectory
)
$ErrorActionPreference = 'Stop'
$homeDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'StreamEast-on-Stremio'
$legacy = Join-Path $homeDir 'launcher.py'
$current = Join-Path $homeDir 'current.txt'
$previous = Join-Path $homeDir 'previous.txt'
$shortcuts = [ordered]@{
    StartMenu = [Environment]::GetFolderPath('Programs')
    Taskbar = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar'
    Desktop = [Environment]::GetFolderPath('DesktopDirectory')
}
$shell = New-Object -ComObject WScript.Shell

function Set-WorkerRelease([string]$Digest) {
    if ($Digest -notmatch '^[0-9a-f]{64}$') { throw 'Invalid worker identifier' }
    $worker = Join-Path $homeDir "releases\$Digest\streameast.exe"
    if ((Get-FileHash -LiteralPath $worker).Hash -ne $Digest) { throw 'Worker verification failed' }
    if ((Test-Path -LiteralPath $current) -and (Get-Content -LiteralPath $current -Raw).Trim() -eq $Digest) { return }
    $staged = Join-Path $homeDir ([IO.Path]::GetRandomFileName())
    [IO.File]::WriteAllText($staged, $Digest, [Text.Encoding]::ASCII)
    if (Test-Path -LiteralPath $current) {
        [IO.File]::Replace($staged, $current, $previous)
    } else {
        [IO.File]::Move($staged, $current)
    }
}

function Copy-VerifiedBinary([string]$Source, [string]$Destination, [string]$Digest) {
    if (!(Test-Path -LiteralPath $Destination)) {
        $path = Join-Path (Split-Path $Destination -Parent) ([IO.Path]::GetRandomFileName())
        Copy-Item -LiteralPath $Source -Destination $path
        if ((Get-FileHash -LiteralPath $path).Hash -ne $Digest) { throw 'Staging failed' }
        [IO.File]::Move($path, $Destination)
    }
    if ((Get-FileHash -LiteralPath $Destination).Hash -ne $Digest) { throw "File mismatch at $Destination" }
}

if ($Rollback) {
    if (!(Test-Path -LiteralPath $previous)) { throw 'No previous Rust release has been staged' }
    Set-WorkerRelease (Get-Content -LiteralPath $previous -Raw).Trim()
    Write-Output 'Restored the previous worker for new requests.'
    return
}

if (!$Restore) {
    $node = (Get-Command node.exe -ErrorAction Stop).Source
    & $node --permission --allow-net --disallow-code-generation-from-strings --eval "void 0"
    if ($LASTEXITCODE -ne 0) {throw 'Install Node.js 26 or a compatible runtime'}
    if (!$BinaryDirectory) {
        if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'streameast.exe')) {
            $BinaryDirectory = $PSScriptRoot
        } else {
            $cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
            $tool = if ($cargo) { $cargo.Source } else { Join-Path $HOME '.cargo\bin\cargo.exe' }
            $BinaryDirectory = Join-Path $PSScriptRoot 'target\release'
            & $tool build --locked --release --bins --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --target-dir (Join-Path $PSScriptRoot 'target')
            if ($LASTEXITCODE -ne 0) { throw 'Could not build the local Rust binaries' }
        }
    }
    $worker = Join-Path $BinaryDirectory 'streameast.exe'
    $supervisor = Join-Path $BinaryDirectory 'streameast-launcher.exe'
    $key = (Get-FileHash -LiteralPath $worker).Hash.ToLowerInvariant()
    $launcherKey = (Get-FileHash -LiteralPath $supervisor).Hash.ToLowerInvariant()
    $release = Join-Path $homeDir "releases\$key"
    $launcher = Join-Path $homeDir "streameast-launcher-$launcherKey.exe"
    New-Item -ItemType Directory -Path $release -Force | Out-Null
    Copy-VerifiedBinary $worker (Join-Path $release 'streameast.exe') $key
    Copy-VerifiedBinary $supervisor $launcher $launcherKey
    Set-WorkerRelease $key
    Write-Output "Staged worker $key"
}

$matched = $false
foreach ($entry in $shortcuts.GetEnumerator()) {
    $path = Join-Path $entry.Value 'Stremio.lnk'
    if (!(Test-Path -LiteralPath $path)) { continue }
    $backup = Join-Path $homeDir ($entry.Key + '.original.lnk')
    $link = $shell.CreateShortcut($path)
    $managed = $link.Arguments.StartsWith('"' + $legacy + '" ') -or
        ([IO.Path]::GetDirectoryName($link.TargetPath) -eq $homeDir -and
        [IO.Path]::GetFileName($link.TargetPath) -match '^streameast-launcher-[0-9a-f]{64}\.exe$')
    if ($Restore) {
        if (!$managed) { continue }
        Copy-Item -LiteralPath $backup -Destination $path
        Write-Output "Restored $path"
    } else {
        if ($managed) {
            if (!(Test-Path -LiteralPath $backup)) {throw "Original shortcut missing at $backup"}
            $original = $shell.CreateShortcut($backup)
        } else {
            $original = $link
        }
        $exe = $original.TargetPath
        if ([IO.Path]::GetFileName($exe) -ne 'stremio-shell-ng.exe' -or $original.Arguments -or !(Test-Path -LiteralPath $exe)) {
            continue
        }
        if (!$managed -and !(Test-Path -LiteralPath $backup)) { Copy-Item -LiteralPath $path -Destination $backup }
        $link.TargetPath = $launcher
        $link.Arguments = '"' + $exe + '"'
        $link.WorkingDirectory = $homeDir
        $link.IconLocation = "$exe,0"
        $link.Description = 'Stremio with local StreamEast playback'
        $link.Save()
        Write-Output "Configured $path"
    }
    $matched = $true
}
if (!$matched) { throw 'No matching Stremio shortcuts found for this user.' }
