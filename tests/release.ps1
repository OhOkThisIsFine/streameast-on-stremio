#requires -Version 7.0
# Exercise the release script against a disposable checkout and inert binaries.
$ErrorActionPreference = 'Stop'

function Assert-Rejected([scriptblock]$Action, [string]$Reason) {
    $messages = @()
    try {
        & $Action *>&1 | ForEach-Object { $messages += "$_" }
    } catch {
        if (($messages + $_.Exception.Message) -match 'example-person') { throw 'Leaked test identity.' }
        if ($_.Exception.Message -notmatch $Reason) { throw }
        return
    }
    throw "Expected rejection for $Reason."
}

$root = Join-Path ([IO.Path]::GetTempPath()) ("release test [a] " + [guid]::NewGuid())
$fixture = New-Item -ItemType Directory -Path $root
try {
    foreach ($dir in 'scripts', 'target/windows-payload', 'target/installer') {
        New-Item -ItemType Directory -Path (Join-Path $root $dir) | Out-Null
    }
    $check = Join-Path $root 'scripts/check-paths.ps1'
    Copy-Item -LiteralPath "$PSScriptRoot/../scripts/check-paths.ps1" -Destination $check
    $worker = Join-Path $root 'target/windows-payload/streameast.exe'
    $launcher = Join-Path $root 'target/windows-payload/streameast-launcher.exe'
    $name = 'StreamEast-Windows-x64.exe'
    $setup = Join-Path $root "target/installer/$name"
    $archive = Join-Path $root 'release.zip'
    $tracked = Join-Path $root 'tracked file'
    foreach ($file in $worker, $launcher, $setup, $tracked) { [IO.File]::WriteAllText($file, 'fixture') }
    git -C $root init -q
    if ($LASTEXITCODE) { throw 'Cannot initialize fixture.' }
    git -C $root add -- 'tracked file'
    if ($LASTEXITCODE) { throw 'Cannot stage fixture.' }
    & $check
    $before = $env:CARGO_HOME
    try {
        $env:CARGO_HOME = 'C:\' + 'user'
        [IO.File]::WriteAllText($tracked, 'C:\Users https://example.org/users/alice')
        & $check
        foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode, [Text.Encoding]::BigEndianUnicode) {
            [IO.File]::WriteAllBytes($worker, $encoding.GetBytes("$env:CARGO_HOME`0next"))
            Assert-Rejected { & $check } 'Local path detected'
        }
        [IO.File]::WriteAllText($worker, 'fixture')
        [IO.File]::WriteAllText($tracked, "$env:CARGO_HOME\project")
        Assert-Rejected { & $check } 'Local path detected'
        $env:CARGO_HOME = 'D:\Private Builds\cargo\'
        [IO.File]::WriteAllText($tracked, [uri]::EscapeDataString("${env:CARGO_HOME}registry"))
        Assert-Rejected { & $check } 'Local path detected'
        [IO.File]::WriteAllText($tracked, 'fixture')
    } finally { $env:CARGO_HOME = $before }
    foreach ($file in $worker, $launcher, $tracked) {
        [IO.File]::WriteAllText($file, $root)
        Assert-Rejected { & $check } 'Local path detected'
        [IO.File]::WriteAllText($file, 'fixture')
    }

    $win = 'C:\Users' + '\example-person\cache'
    $unix = '/home' + '/example-person'
    # A UTF-16 character can start with a zero byte next to a separator.
    $wide = 'C:\Users' + '\一example\cache'
    foreach ($path in $win, $unix, $wide, [uri]::EscapeDataString($win), [uri]::EscapeDataString($unix)) {
        foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode, [Text.Encoding]::BigEndianUnicode) {
            # Offset the wide example by one byte to exercise unaligned strings.
            $bytes = $encoding.GetBytes($path)
            if ($path -eq $wide) { $bytes = [byte[]]@(1) + $bytes }
            [IO.File]::WriteAllBytes($setup, $bytes)
            Assert-Rejected { & $check -Archive $archive -Build } 'Local path detected'
            if (Test-Path -LiteralPath $archive) { throw 'Packaged a local path.' }
        }
    }
    [IO.File]::WriteAllText($setup, 'fixture')
    & $check -Archive $archive -Build
    Assert-Rejected { & $check -Archive $archive -Build } 'Refusing to overwrite'
    & $check -Archive $archive
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $entry = $zip.Entries[0]
        if ($zip.Entries.Count -ne 1 -or $entry.FullName -cne $name -or $entry.LastWriteTime.Year -ne 1980) {
            throw 'Unexpected ZIP layout.'
        }
        $stream = $entry.Open()
        try {
            if ((Get-FileHash -InputStream $stream).Hash -ne (Get-FileHash -LiteralPath $setup).Hash) { throw 'Wrong payload.' }
        } finally { $stream.Dispose() }
    } finally { $zip.Dispose() }

    foreach ($change in 'missing', 'duplicate', 'extra', 'modified', 'metadata') {
        $copy = Join-Path $root "$change.zip"
        Copy-Item -LiteralPath $archive -Destination $copy
        $zip = [IO.Compression.ZipFile]::Open($copy, 'Update')
        try {
            $entry = $zip.Entries[0]
            switch ($change) {
                missing   { $entry.Delete() }
                duplicate { $null = $zip.CreateEntry($name) }
                extra     { $null = $zip.CreateEntry('example-person.log') }
                modified  { $stream = $entry.Open(); $stream.WriteByte(0); $stream.Dispose() }
                metadata  { $entry.LastWriteTime = $entry.LastWriteTime.AddYears(1) }
            }
        } finally { $zip.Dispose() }
        Assert-Rejected { & $check -Archive $copy } 'ZIP differs'
    }
    Write-Output 'Release privacy and packaging tests passed.'
} finally {
    $resolved = (Resolve-Path -LiteralPath $root).ProviderPath
    if ($resolved -ne $fixture.FullName -or (Split-Path $resolved) -ne [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())) {
        throw 'Unexpected fixture path.'
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
