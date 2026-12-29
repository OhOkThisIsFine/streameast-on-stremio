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

function Invoke-FixtureSetup([string]$File, [switch]$ExpectFailure, [string]$ExpectedWorker) {
    $options = '/TESTONLY', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-'
    if ($PSBoundParameters.ContainsKey('ExpectedWorker')) { $options += "/EXPECTEDWORKER=$ExpectedWorker" }
    $process = Start-Process -FilePath $File -WorkingDirectory $fixture -WindowStyle Hidden -Wait -PassThru `
        -ArgumentList $options
    if (($process.ExitCode -ne 0) -ne $ExpectFailure.IsPresent) {
        throw "$(Split-Path $File -Leaf) unexpectedly exited with $($process.ExitCode)"
    }
}

function New-ObsoleteRelease([string]$Content) {
    $candidate = "$app/obsolete.exe"
    [IO.File]::WriteAllText($candidate, $Content)
    $dir = [IO.Directory]::CreateDirectory("$app/releases/$(Get-FixtureHash $candidate)").FullName
    Move-Item -LiteralPath $candidate -Destination "$dir/streameast.exe"
    [IO.File]::WriteAllText("$dir/version.txt", '1.0.0')
    [IO.File]::WriteAllText("$dir/node.exe", 'runtime')
    return $dir
}

function Invoke-UpgradeFixture([string]$ExpectedWorker) {
    $mode = if ($ExpectedWorker) { 'Automatic' } else { 'Manual' }
    $busy = New-ObsoleteRelease "$mode busy"
    $idle = New-ObsoleteRelease "$mode idle"
    [IO.File]::WriteAllText("$idle/keep.txt", 'unrelated')
    $lock = [IO.File]::Open("$busy/streameast.exe", 'Open', 'Read', 'Read')
    try { Invoke-FixtureSetup $setup @PSBoundParameters } finally { $lock.Dispose() }
    if (!(Test-Path -LiteralPath "$busy/node.exe") -or
        ((Get-ChildItem -LiteralPath $idle -Name) -join ',') -cne 'keep.txt') {
        throw "$mode upgrade should remove only idle obsolete release files."
    }
}

$worker = Get-FixtureHash "$target/windows-payload/streameast.exe"
$launcher = Get-FixtureHash "$target/windows-payload/streameast-launcher.exe"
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
        if ($place -eq 'Taskbar') { continue }
        $path = Join-Path $sandbox "$place\Stremio.lnk"
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = $player
        $link.Description = "Original $place"
        $link.Save()
        $originals[$place] = Get-FixtureHash $path
    }

    foreach ($pass in 'Install', 'Switch', 'Update', 'Reinstall') {
        if ($pass -in 'Switch', 'Update') {
            $candidate = "$app/old.exe"
            if ($pass -eq 'Switch') {
                # Simulate the other Windows architecture without executing this fixture.
                $image = [IO.File]::ReadAllBytes("$release/streameast.exe")
                $offset = [BitConverter]::ToInt32($image, 0x3C) + 4
                $other = if ([BitConverter]::ToUInt16($image, $offset) -eq 0x8664) { 0xAA64 } else { 0x8664 }
                [BitConverter]::GetBytes([uint16]$other).CopyTo($image, $offset)
                [IO.File]::WriteAllBytes($candidate, $image)
            } else {
                Copy-Item -LiteralPath "$release/streameast.exe" -Destination $candidate
                [IO.File]::AppendAllText($candidate, 'old')
            }
            $old = Get-FixtureHash $candidate
            $previous = [IO.Directory]::CreateDirectory("$app/releases/$old").FullName
            Move-Item -LiteralPath $candidate -Destination "$previous/streameast.exe"
            [IO.File]::WriteAllText("$app/current.txt", $old)
            if ($pass -eq 'Switch') {
                [IO.File]::WriteAllText("$previous/version.txt", '1.0.0')
                Invoke-FixtureSetup $setup -ExpectedWorker $old -ExpectFailure
                if ([IO.File]::ReadAllText("$app/current.txt") -cne $old) { throw 'Automatic setup switched architectures.' }
                Invoke-FixtureSetup $setup
            } else {
                [IO.File]::WriteAllText("$app/manual-updates.txt", '')
                Invoke-UpgradeFixture
                Remove-Item -LiteralPath "$app/manual-updates.txt"
            }
        } else {
            if ($pass -eq 'Reinstall') { New-Item -ItemType File -Path "$sandbox/decline.txt" | Out-Null }
            Invoke-FixtureSetup $setup
        }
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
            [IO.File]::ReadAllText("$release/version.txt") -cne (Get-Item $setup).VersionInfo.ProductVersion.Trim() -or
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
            # A user can pin the managed shortcut after setup, without a local original.
            Copy-Item -LiteralPath "$sandbox/StartMenu/Stremio.lnk" -Destination "$sandbox/Taskbar/Stremio.lnk"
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
        $pin = $shell.CreateShortcut("$sandbox/Taskbar/Stremio.lnk")
        if ($pin.TargetPath -ne $launcherPath -or $pin.Arguments -ne ('"' + $player + '"')) {
            throw "$pass did not follow the new pin."
        }
        Write-Output "$pass passed with all bundled files and three shortcuts."
    }

    # Only an intact, still-selected, older release can accept a background update.
    Invoke-FixtureSetup $setup -ExpectedWorker $worker -ExpectFailure
    [IO.File]::WriteAllText("$app/current.txt", $old)
    Invoke-FixtureSetup $setup -ExpectedWorker $old -ExpectFailure
    [IO.File]::WriteAllText("$previous/version.txt", '1.0.0')
    Invoke-FixtureSetup $setup -ExpectedWorker $worker -ExpectFailure
    [IO.File]::WriteAllText("$app/manual-updates.txt", '')
    Invoke-FixtureSetup $setup -ExpectedWorker $old -ExpectFailure
    Remove-Item -LiteralPath "$app/manual-updates.txt"
    if ([IO.File]::ReadAllText("$app/current.txt") -cne $old) { throw 'Rejected update changed the selection.' }

    # Only the unmodified Python launcher command belongs to the old installer.
    $legacyArgs = '"' + $app + '\launcher.py" "' + $player + '"'
    $python = Join-Path $sandbox 'pythonw.exe'
    New-Item -ItemType File -Path $python | Out-Null
    $customLinks = @{}
    foreach ($place in 'StartMenu', 'Desktop', 'Taskbar') {
        $path = Join-Path $sandbox "$place\Stremio.lnk"
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = if ($place -eq 'Taskbar') { $player } else { $python }
        $link.Arguments = if ($place -eq 'Desktop') { "$legacyArgs --custom" } else { $legacyArgs }
        $link.Save()
        if ($place -ne 'StartMenu') { $customLinks[$path] = Get-FixtureHash $path }
    }
    Invoke-UpgradeFixture -ExpectedWorker $old
    $migrated = $shell.CreateShortcut("$sandbox/StartMenu/Stremio.lnk")
    if ($migrated.TargetPath -ne $launcherPath -or $migrated.Arguments -ne ('"' + $player + '"')) {
        throw 'Automatic setup missed a standard Python launcher.'
    }
    foreach ($path in $customLinks.Keys) {
        if ((Get-FixtureHash $path) -ne $customLinks[$path]) { throw "Automatic setup replaced $path." }
        Copy-Item -LiteralPath "$sandbox/StartMenu/Stremio.lnk" -Destination $path -Force
    }
    if ((Test-Path -LiteralPath $offer) -or (Test-Path -LiteralPath $opened) -or
        [IO.File]::ReadAllText("$app/current.txt") -cne $worker -or
        [IO.File]::ReadAllText("$app/previous.txt") -cne $old -or
        (Get-FixtureHash "$previous/streameast.exe") -ne $old -or
        (Get-FixtureHash "$release/streameast.exe") -ne $worker) {
        throw 'Automatic setup prompted or selected the wrong release.'
    }
    Write-Output 'Automatic setup checked eligibility and preserved busy, previous and unrelated files.'

    # A hash match does not prove the worker ever served a manifest. On the
    # next upgrade keep the worker that actually started, not the broken one.
    $broken = New-ObsoleteRelease 'cannot start'
    [IO.File]::WriteAllText("$app/current.txt", (Split-Path $broken -Leaf))
    [IO.File]::WriteAllText("$app/last-started.txt", $old)
    Invoke-FixtureSetup $setup
    if ([IO.File]::ReadAllText("$app/current.txt") -cne $worker -or
        [IO.File]::ReadAllText("$app/previous.txt") -cne $old -or
        (Get-FixtureHash "$previous/streameast.exe") -ne $old) {
        throw 'Setup lost the last worker that passed startup.'
    }

    # Fail first at staging, then at replacement. Only previous.txt is usable.
    foreach ($bad in '../not-a-release', ('0' * 64)) {
        [IO.File]::WriteAllText("$app/current.txt", $bad)
        if ($bad -eq '../not-a-release') {
            $blocker = [IO.Directory]::CreateDirectory("$app/current.txt.new")
            try { Invoke-FixtureSetup $setup -ExpectFailure } finally { $blocker.Delete() }
        } else {
            $lock = [IO.File]::Open("$app/current.txt", 'Open', 'Read', 'Read')
            try { Invoke-FixtureSetup $setup -ExpectFailure } finally { $lock.Dispose() }
        }
        if ([IO.File]::ReadAllText("$app/current.txt") -cne $bad -or
            [IO.File]::ReadAllText("$app/previous.txt") -cne $old -or
            (Get-FixtureHash "$previous/streameast.exe") -ne $old) { throw 'Failed repair lost the fallback.' }
    }
    Write-Output 'Failed staging and replacement preserved the working fallback.'

    $desktop = Join-Path $sandbox 'Desktop\Stremio.lnk'
    # A user can change a managed link while its original backup still exists.
    $link = $shell.CreateShortcut($desktop)
    $link.Arguments = '"' + $player + '" --custom'
    $link.Save()
    $customized = Get-FixtureHash $desktop
    Invoke-FixtureSetup $setup
    if ((Get-FixtureHash $desktop) -ne $customized) { throw 'Repair replaced custom arguments.' }

    # A replacement can share the launcher's directory, prefix and length without a digest.
    $custom = Join-Path $app ('streameast-launcher-' + ('z' * 64) + '.exe')
    New-Item -ItemType File -Path $custom | Out-Null
    $link = $shell.CreateShortcut($desktop)
    $link.TargetPath = $custom
    $link.Arguments = ''
    $link.Save()
    $originals.Desktop = Get-FixtureHash $desktop

    # A new unquoted registration supersedes the deleted default installation.
    $moved = Join-Path $sandbox 'Moved\stremio-shell-ng.exe'
    New-Item -ItemType Directory -Path "$sandbox/Moved" | Out-Null
    Move-Item -LiteralPath $player -Destination $moved
    Invoke-FixtureSetup $setup
    if ([IO.File]::ReadAllText("$app/previous.txt") -cne $old -or
        [IO.File]::ReadAllText("$app/current.txt") -cne $worker) { throw 'Incorrect repair selection.' }
    if ($shell.CreateShortcut("$sandbox/StartMenu/Stremio.lnk").Arguments -ne ('"' + $moved + '"')) {
        throw 'Setup did not follow the moved player.'
    }

    if ((Get-FixtureHash $desktop) -ne $originals.Desktop) { throw 'Repair replaced a user shortcut.' }
    [IO.File]::WriteAllText("$app/update.exe", 'interrupted')
    Invoke-FixtureSetup (Join-Path $app 'unins000.exe')
    if ((Test-Path -LiteralPath "$app/update.exe") -or (Test-Path -LiteralPath "$release/version.txt")) {
        throw 'Uninstall left update files behind.'
    }
    Invoke-FixtureSetup $setup -ExpectedWorker $worker -ExpectFailure
    if (Test-Path -LiteralPath "$app/current.txt") { throw 'Automatic setup undid an uninstall.' }
    if (Test-Path -LiteralPath "$app/last-started.txt") { throw 'Uninstall kept worker startup state.' }
    if ((Get-FixtureHash $desktop) -ne $originals.Desktop) { throw 'Uninstall replaced a user shortcut.' }
    foreach ($place in 'Taskbar', 'StartMenu') {
        $restored = $shell.CreateShortcut("$sandbox/$place/Stremio.lnk")
        $description = if ($place -eq 'Taskbar') { 'Stremio' } else { "Original $place" }
        if ($restored.TargetPath -ne $moved -or $restored.Arguments -or $restored.Description -ne $description) {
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
