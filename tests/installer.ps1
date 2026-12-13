#requires -Version 7.0
# Only the fixture build accepts /TESTONLY and redirects every path to its sandbox.
$ErrorActionPreference = 'Stop'
$target = (Resolve-Path -LiteralPath "$PSScriptRoot/../target").ProviderPath
$fixture = Join-Path $target ('installer test ' + [guid]::NewGuid().ToString('N'))
$sandbox = Join-Path $fixture 'sandbox'
$app = Join-Path $sandbox 'app'
$player = Join-Path $sandbox 'Stremio\stremio-shell-ng.exe'
$setup = Join-Path $fixture 'Fixture-Setup.exe'

function Get-FixtureHash([string]$Path) {
    return (Get-FileHash -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Invoke-FixtureSetup([string]$File) {
    $process = Start-Process -FilePath $File -WorkingDirectory $fixture -WindowStyle Hidden -Wait -PassThru `
        -ArgumentList '/TESTONLY', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
    if ($process.ExitCode) { throw "$(Split-Path $File -Leaf) exited with $($process.ExitCode)" }
}

$worker = Get-FixtureHash "$target/release/streameast.exe"
$launcher = Get-FixtureHash "$target/release/streameast-launcher.exe"
$release = Join-Path $app "releases\$worker"
$launcherPath = Join-Path $app "streameast-launcher-$launcher.exe"
$shell = New-Object -ComObject WScript.Shell
$originals = @{}
$created = New-Item -ItemType Directory -Path $fixture
try {
    Copy-Item -LiteralPath "$target/installer/Fixture-Setup.exe" -Destination $setup
    New-Item -ItemType File -Path $player -Force | Out-Null
    foreach ($place in 'StartMenu', 'Desktop', 'Taskbar') {
        New-Item -ItemType Directory -Path "$sandbox/$place" | Out-Null
        $path = Join-Path $sandbox "$place\Stremio.lnk"
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = $player
        $link.Description = "Original $place"
        $link.Save()
        $originals[$place] = Get-FixtureHash $path
    }

    foreach ($pass in 'Install', 'Update', 'Reinstall') {
        if ($pass -eq 'Update') {
            $old = '0' * 64
            [IO.File]::WriteAllText("$app/current.txt", $old)
        }
        if ($pass -eq 'Reinstall') { New-Item -ItemType File -Path "$sandbox/decline.txt" | Out-Null }
        Invoke-FixtureSetup $setup
        $offer = Join-Path $sandbox 'offered.txt'
        $opened = Join-Path $sandbox 'opened.txt'
        if ((Test-Path -LiteralPath $offer) -ne ($pass -ne 'Install')) {
            throw "$pass should offer to open the add-on only on repeat installs."
        }
        if ((Test-Path -LiteralPath $opened) -ne ($pass -ne 'Reinstall')) {
            throw "$pass should open the add-on on first install or an accepted offer."
        }
        if ($pass -ne 'Install') { Remove-Item -LiteralPath $offer }
        if ($pass -ne 'Reinstall') { Remove-Item -LiteralPath $opened }
        if ([IO.File]::ReadAllText("$app/current.txt").Trim() -cne $worker -or
            (Get-FixtureHash "$release/streameast.exe") -ne $worker -or
            (Get-FixtureHash $launcherPath) -ne $launcher -or
            (Get-FixtureHash "$release/node.exe") -ne (Get-FixtureHash "$target/setup-deps/node.exe") -or
            (Get-FixtureHash "$release/Node-LICENSE.txt") -ne (Get-FixtureHash "$target/setup-deps/Node-LICENSE.txt")) {
            throw "$pass did not stage the expected release."
        }
        if ($pass -ne 'Install' -and [IO.File]::ReadAllText("$app/previous.txt") -cne $old) {
            throw "$pass lost the previous release."
        }
        $fallback = $shell.CreateShortcut("$sandbox\StartMenu\StreamEast for Stremio.lnk")
        if ($fallback.TargetPath -ne $launcherPath -or $fallback.Arguments -ne ('"' + $player + '"')) {
            throw "$pass did not create the Start menu entry."
        }
        if ($pass -eq 'Install') {
            & "$release/node.exe" --permission --allow-net --disallow-code-generation-from-strings --eval 'void 0'
            if ($LASTEXITCODE) { throw 'The installed Node runtime failed to start.' }
        }
        foreach ($place in $originals.Keys) {
            $link = $shell.CreateShortcut((Join-Path $sandbox "$place\Stremio.lnk"))
            if ($link.TargetPath -ne $launcherPath -or $link.Arguments -ne ('"' + $player + '"') -or
                (Get-FixtureHash "$app/$place.original.lnk") -ne $originals[$place]) {
                throw "$pass failed to configure or back up the $place shortcut."
            }
        }
        Write-Output "$pass passed with all bundled files and three shortcuts."
    }

    # Uninstall must respect a shortcut that the user has since replaced.
    $desktop = Join-Path $sandbox 'Desktop\Stremio.lnk'
    $link = $shell.CreateShortcut($desktop)
    $link.TargetPath = Join-Path $sandbox 'another-app.exe'
    $link.Arguments = ''
    $link.Save()
    $originals.Desktop = Get-FixtureHash $desktop
    Invoke-FixtureSetup (Join-Path $app 'unins000.exe')
    foreach ($place in $originals.Keys) {
        if ((Get-FixtureHash "$sandbox/$place/Stremio.lnk") -ne $originals[$place]) {
            throw "Unexpected $place shortcut after uninstall."
        }
    }
    Write-Output 'Uninstall restored both managed shortcuts and preserved the replacement.'
} finally {
    $resolved = (Resolve-Path -LiteralPath $fixture).ProviderPath
    if ($resolved -ne $created.FullName -or (Split-Path -Parent $resolved) -ne $target -or
        ((Get-Item -LiteralPath $resolved).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing to remove an unexpected fixture directory.'
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
