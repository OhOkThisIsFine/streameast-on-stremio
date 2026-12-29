#requires -Version 7.0
# Validate the checkout, or build/check the one-file Windows compatibility ZIP.
param([string]$Archive, [switch]$Build)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function ConvertTo-SearchText([string]$Text) {
    $Text.Replace("`0", ' ').ToLowerInvariant().Replace('\', '/').Replace('%5c', '/').Replace('%2f', '/')
}

$prefixes = foreach ($path in $root, $HOME, $env:USERPROFILE, $env:CARGO_HOME, $env:RUSTUP_HOME) {
    if (!$path) { continue }
    $full = [IO.Path]::GetFullPath($path)
    if ($full -eq [IO.Path]::GetPathRoot($full)) { continue }
    $full = $full.TrimEnd([char[]]'\/')
    ConvertTo-SearchText $full
    # Escaped drive letters, separators and spaces occur in file URLs and build metadata.
    ConvertTo-SearchText ([uri]::EscapeDataString($full))
    ConvertTo-SearchText ([uri]::new($full).AbsolutePath.TrimStart('/'))
}
$prefixes = $prefixes | Sort-Object -Unique

function Assert-NoLocalPath([byte[]]$Bytes, [string]$Label) {
    Assert-CleanText ([Text.Encoding]::UTF8.GetString($Bytes)) $Label
    if ([Array]::IndexOf($Bytes, [byte]0) -lt 0) { return }
    # UTF-16 strings can start at either byte alignment inside an executable.
    # Decode code units before interpreting a NUL as a string boundary.
    foreach ($encoding in [Text.Encoding]::Unicode, [Text.Encoding]::BigEndianUnicode) {
        foreach ($offset in 0, 1) {
            Assert-CleanText ($encoding.GetString($Bytes, $offset, $Bytes.Length - $offset)) $Label
        }
    }
}

function Assert-CleanText([string]$Text, [string]$Label) {
    $text = ConvertTo-SearchText $Text
    # A public URL may include /users or /home as an ordinary path component.
    if ($text -cmatch '(?:[a-z]:/+(?:users|documents and settings)|/(?:users|home))/+[^/\s](?<!https?://[^\s"''<>]*)') {
        throw "Local path detected in $Label."
    }
    foreach ($prefix in $prefixes) {
        if ($text -cmatch ([regex]::Escape($prefix) + '(?=$|[/\s"''<>;:])')) { throw "Local path detected in $Label." }
    }
}

if (!$Archive) {
    if ($Build) { throw '-Build requires -Archive.' }
    $paths = (git -C $root ls-files -z) -join "`n"
    if ($LASTEXITCODE -or !$paths) { throw 'Could not enumerate tracked files.' }
    Assert-NoLocalPath ([Text.Encoding]::UTF8.GetBytes($paths)) 'tracked filenames'
    $files = $paths.Split([char]0, [StringSplitOptions]::RemoveEmptyEntries)
    $files += 'target/windows-payload/streameast.exe', 'target/windows-payload/streameast-launcher.exe'
    foreach ($name in $files) {
        Assert-NoLocalPath ([IO.File]::ReadAllBytes((Join-Path $root $name))) $name
    }
    Write-Output "Checked $($files.Count) files for local paths."
    return
}

$name = 'StreamEast-Windows-x64.exe'
$setup = [IO.File]::ReadAllBytes((Join-Path $root "target/installer/$name"))
if (!$setup.Length) { throw 'Empty installer.' }
Assert-NoLocalPath $setup $name

# Rebuild from the checked bytes so extra files, comments and timestamps all fail verification.
$expected = [IO.MemoryStream]::new()
try {
    $zip = [IO.Compression.ZipArchive]::new($expected, 'Create', $true)
    try {
        $entry = $zip.CreateEntry($name, [IO.Compression.CompressionLevel]::NoCompression)
        $entry.LastWriteTime = [DateTimeOffset]::new(1980, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
        $stream = $entry.Open()
        try { $stream.Write($setup, 0, $setup.Length) } finally { $stream.Dispose() }
    } finally { $zip.Dispose() }

    $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Archive)
    if ($Build) {
        if ([IO.File]::Exists($path)) { throw 'Refusing to overwrite an existing archive.' }
        $out = [IO.File]::Open($path, [IO.FileMode]::CreateNew)
        try { $expected.WriteTo($out) } finally { $out.Dispose() }
    }
    $expected.Position = 0
    if ((Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -InputStream $expected).Hash) {
        throw 'ZIP differs from the verified installer package.'
    }
    Write-Output 'ZIP matches the verified installer and metadata.'
} finally { $expected.Dispose() }
