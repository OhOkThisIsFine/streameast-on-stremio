#define LauncherPrefix "streameast-launcher-"
#define Launcher LauncherPrefix + LauncherHash + ".exe"
#define ReleaseDir "releases\" + WorkerHash

[Setup]
AppName=StreamEast for Stremio
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}
AppPublisher=StreamEast for Stremio
PrivilegesRequired=lowest
#ifdef NativeArm64
ArchitecturesAllowed=arm64
#else
ArchitecturesAllowed=x64compatible
#endif
OutputDir=..\target\installer
#ifdef Fixture
AppId=StreamEastFixture
DefaultDirName={src}\sandbox\app
CreateUninstallRegKey=no
Compression=none
OutputBaseFilename=Fixture-Setup
#else
AppId=StreamEastOnStremio
SetupMutex=StreamEastOnStremioSetup
DefaultDirName={localappdata}\StreamEast-on-Stremio
Compression=lzma2
OutputBaseFilename=StreamEast-Windows-{#AppArch}
#endif
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
CloseApplications=no
RestartApplications=no
SolidCompression=yes

[Files]
Source: "..\target\windows-payload\streameast-launcher.exe"; DestDir: "{app}"; DestName: "{#Launcher}"; Flags: ignoreversion; Check: NeedsFile('{#Launcher}', '{#LauncherHash}')
Source: "..\target\windows-payload\streameast.exe"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion; Check: NeedsFile('{#ReleaseDir}\streameast.exe', '{#WorkerHash}')
Source: "..\target\setup-deps\node.exe"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion; Check: NeedsFile('{#ReleaseDir}\node.exe', '{#NodeHash}')
Source: "..\target\setup-deps\Node-LICENSE.txt"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion
#ifdef AutomaticUpdates
Source: "..\target\setup-deps\version.txt"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion
#endif

[Icons]
#ifdef Fixture
Name: "{src}\sandbox\StartMenu\StreamEast for Stremio"; Filename: "{app}\{#Launcher}"; Parameters: """{code:PlayerPath}"""; IconFilename: "{code:PlayerPath}"
#else
Name: "{userprograms}\StreamEast for Stremio"; Filename: "{app}\{#Launcher}"; Parameters: """{code:PlayerPath}"""; IconFilename: "{code:PlayerPath}"
#endif

[UninstallDelete]
Type: files; Name: "{app}\current.txt"
Type: files; Name: "{app}\previous.txt"
Type: files; Name: "{app}\last-started.txt"
Type: files; Name: "{app}\launcher.lock"
Type: files; Name: "{app}\update.exe"
Type: files; Name: "{app}\update.part"

[Code]
const
  ExpectedParam = '/EXPECTEDWORKER=';
var
  Player, ExpectedWorker: String;
  NewInstall, SelectionFailed: Boolean;

function PlayerPath(Param: String): String;
begin
  Result := Player;
end;

procedure OpenAddon;
var
  ErrorCode: Integer;
begin
  if ExpectedWorker <> '' then Exit;
#ifndef Fixture
  if WizardSilent then Exit;
#endif
  if not NewInstall then begin
#ifdef Fixture
    SaveStringToFile(ExpandConstant('{src}\sandbox\offered.txt'), 'yes', False);
    if FileExists(ExpandConstant('{src}\sandbox\decline.txt')) then Exit;
#else
    if SuppressibleMsgBox('Open Stremio to install the StreamEast add-on?',
      mbConfirmation, MB_YESNO, IDNO) <> IDYES then Exit;
#endif
  end;
#ifdef Fixture
  SaveStringToFile(ExpandConstant('{src}\sandbox\opened.txt'), 'yes', False);
#else
  if not Exec(ExpandConstant('{app}\{#Launcher}'), '"' + Player + '" --install',
      ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, ErrorCode) then
    SuppressibleMsgBox('Could not open Stremio. ' + SysErrorMessage(ErrorCode), mbError, MB_OK, IDOK);
#endif
end;

procedure CheckPlayerCommand(Cmd: String);
var
  Ending: Integer;
begin
  Cmd := Trim(Cmd);
  if Copy(Cmd, 1, 1) = '"' then begin
    Delete(Cmd, 1, 1);
    Ending := Pos('"', Cmd) - 1;
  end else begin
    Ending := Pos('stremio-shell-ng.exe', Lowercase(Cmd));
    if Ending = 0 then Exit;
    Ending := Ending + Length('stremio-shell-ng.exe') - 1;
    if (Ending < Length(Cmd)) and (Cmd[Ending + 1] > ' ') then Exit;
  end;
  if Ending <= 0 then Exit;
  Cmd := Copy(Cmd, 1, Ending);
  if (CompareText(ExtractFileName(Cmd), 'stremio-shell-ng.exe') = 0) and FileExists(Cmd) then
    Player := Cmd;
end;

function InitializeSetup: Boolean;
var
  TestOnly: Boolean;
  I: Integer;
  Cmd: String;
begin
  Result := False;
  TestOnly := False;
  for I := 1 to ParamCount do begin
    if CompareText(ParamStr(I), '/TESTONLY') = 0 then TestOnly := True;
    if Pos(ExpectedParam, Uppercase(ParamStr(I))) = 1 then begin
      ExpectedWorker := Lowercase(Copy(ParamStr(I), Length(ExpectedParam) + 1, Length(ParamStr(I))));
      if Length(ExpectedWorker) <> 64 then Exit;
    end;
  end;
#ifdef Fixture
  if not TestOnly then Exit;
  Player := ExpandConstant('{src}\sandbox\Stremio\stremio-shell-ng.exe');
  CheckPlayerCommand(ExpandConstant('{src}\sandbox\Moved\stremio-shell-ng.exe') + ' "%1"');
#else
  if TestOnly then Exit;
  Player := ExpandConstant('{localappdata}\Programs\Stremio\stremio-shell-ng.exe');
  if RegQueryStringValue(HKCR, 'stremio\shell\open\command', '', Cmd) then
    CheckPlayerCommand(Cmd);
#endif
  Result := FileExists(Player);
  if not Result then
    SuppressibleMsgBox('Install Stremio Desktop first, then run this installer again.', mbError, MB_OK, IDOK);
end;

function NeedsFile(Name, Digest: String): Boolean;
var
  Path: String;
begin
  Path := ExpandConstant('{app}\') + Name;
  Result := not FileExists(Path) or (CompareText(GetSHA256OfFile(Path), Digest) <> 0);
end;

function MoveFileEx(FromFile, ToFile: String; Flags: Cardinal): Boolean;
  external 'MoveFileExW@kernel32.dll stdcall';

function WriteSelection(Path: String; Key: AnsiString): Boolean;
var
  Staged: String;
begin
  Staged := Path + '.new';
  Result := SaveStringToFile(Staged, Key, False) and MoveFileEx(Staged, Path, 1);
  if not Result then DeleteFile(Staged);
end;

function IsDigest(Key: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  if Length(Key) <> 64 then Exit;
  for I := 1 to Length(Key) do
    if Pos(Key[I], '0123456789abcdef') = 0 then Exit;
  Result := True;
end;

function InstalledWorker(Key: String): Boolean;
begin
  Result := IsDigest(Key) and not NeedsFile('releases\' + Key + '\streameast.exe', Key);
end;

function IsLauncher(Name: String): Boolean;
var
  Key: String;
begin
  Key := Copy(Lowercase(Name), Length('{#LauncherPrefix}') + 1, 64);
  Result := IsDigest(Key) and (CompareText(Name, '{#LauncherPrefix}' + Key + '.exe') = 0);
end;

// The launcher can outlive a manual switch between x64 and ARM64.
// Read the selected worker's PE header, including for older installations.
function SameArchitecture(Path: String): Boolean;
var
  Image: TFileStream;
  Header: AnsiString;
begin
  Result := False;
  Image := TFileStream.Create(Path, fmOpenRead or fmShareDenyNone);
  try
    // The DWORD at 0x3C points to the PE signature followed by the COFF Machine word.
    SetLength(Header, 6);
    Image.Position := $3C;
    if Image.Read(Header, 4) <> 4 then Exit;
    Image.Position := Ord(Header[1]) or (Ord(Header[2]) shl 8) or
      (Ord(Header[3]) shl 16) or (Ord(Header[4]) shl 24);
    Result := (Image.Read(Header, 6) = 6) and (Copy(Header, 1, 4) = 'PE'#0#0) and
      ((Ord(Header[5]) or (Ord(Header[6]) shl 8)) = {#AppMachine});
  finally
    Image.Free;
  end;
end;

// The user may have updated, opted out or uninstalled while setup downloaded.
// Check under the setup mutex before extracting anything or changing shortcuts.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ReleaseDir: String;
  Current, Version: AnsiString;
  Installed, Incoming: Int64;
begin
  Result := '';
  if ExpectedWorker = '' then Exit;
  ReleaseDir := ExpandConstant('{app}\releases\') + ExpectedWorker;
  if FileExists(ExpandConstant('{app}\manual-updates.txt')) or
     not LoadStringFromFile(ExpandConstant('{app}\current.txt'), Current) or
     (Lowercase(Trim(String(Current))) <> ExpectedWorker) or not InstalledWorker(ExpectedWorker) or
     not SameArchitecture(ReleaseDir + '\streameast.exe') or
     not LoadStringFromFile(ReleaseDir + '\version.txt', Version) or
     not StrToVersion(Trim(String(Version)), Installed) or not StrToVersion('{#AppVersion}', Incoming) or
     (ComparePackedVersion(Incoming, Installed) <= 0) then
    Result := 'The installed version is no longer eligible for this update.';
end;

procedure PruneWorkers(Previous: String);
var
  Base, Dir: String;
  Entry: TFindRec;
begin
  Base := ExpandConstant('{app}\releases');
  if not FindFirst(Base, Entry) then Exit;
  FindClose(Entry);
  if (Entry.Attributes and FILE_ATTRIBUTE_REPARSE_POINT <> 0) or
     not FindFirst(Base + '\*', Entry) then Exit;
  try
    repeat
      Dir := Base + '\' + Entry.Name;
      // Windows will not delete a running worker. Leave its runtime intact too.
      if (Entry.Attributes and (FILE_ATTRIBUTE_DIRECTORY or FILE_ATTRIBUTE_REPARSE_POINT) = FILE_ATTRIBUTE_DIRECTORY) and
         (Entry.Name <> '{#WorkerHash}') and (Entry.Name <> Previous) and
         FileExists(Dir + '\version.txt') and InstalledWorker(Entry.Name) and
         DeleteFile(Dir + '\streameast.exe') then begin
        DeleteFile(Dir + '\node.exe');
        DeleteFile(Dir + '\Node-LICENSE.txt');
        DeleteFile(Dir + '\version.txt');
        RemoveDir(Dir);
      end;
    until not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
end;

procedure SelectWorker;
var
  Current, Previous: String;
  Old, Started: AnsiString;
begin
  if NeedsFile('{#Launcher}', '{#LauncherHash}') or
     NeedsFile('{#ReleaseDir}\streameast.exe', '{#WorkerHash}') or
     NeedsFile('{#ReleaseDir}\node.exe', '{#NodeHash}') then
    RaiseException('The installed files failed verification.');
  Current := ExpandConstant('{app}\current.txt');
  NewInstall := not FileExists(Current);
  if not NewInstall then begin
    if not LoadStringFromFile(Current, Old) then RaiseException('Could not read the selected release.');
    Previous := Lowercase(Trim(String(Old)));
    if Previous = '{#WorkerHash}' then Exit;
    // A selected worker can pass its file check but fail to start. Prefer
    // the last one the launcher verified, unless we are reinstalling it.
    if LoadStringFromFile(ExpandConstant('{app}\last-started.txt'), Started) and
       (String(Started) <> '{#WorkerHash}') and InstalledWorker(String(Started)) then
      Previous := String(Started)
    else if not InstalledWorker(Previous) then Previous := '';
  end;
  // Publish only after every file is ready. Existing sessions can keep reading.
  if not WriteSelection(Current, '{#WorkerHash}') then
    RaiseException('Could not select the installed release.');
  // A failed repair must leave a working fallback intact. Never roll back
  // installed files after committing current.txt if the backup is locked.
  if Previous <> '' then begin
    if not WriteSelection(ExpandConstant('{app}\previous.txt'), AnsiString(Previous)) then
      Log('Could not update the previous release. Keeping the existing fallback.')
#ifdef AutomaticUpdates
    // Official installers also clean up when the user upgrades manually.
    else begin
#else
    else if ExpectedWorker <> '' then begin
#endif
      try
        PruneWorkers(Previous);
      except
        Log('Could not clean up older workers: ' + GetExceptionMessage);
      end;
    end;
  end;
end;

procedure UpdateShortcut(Folder, Name: String; Restore: Boolean);
var
  Path, Backup, Root, Target, Args, LegacyPrefix, DirectPlayer: String;
  Shell, Link, Original: Variant;
  Managed: Boolean;
begin
  Path := AddBackslash(Folder) + 'Stremio.lnk';
  if not FileExists(Path) then Exit;
  Root := ExpandConstant('{app}');
  Backup := Root + '\' + Name + '.original.lnk';
  Shell := CreateOleObject('WScript.Shell');
  Link := Shell.CreateShortcut(Path);
  Target := Link.TargetPath;
  Args := Link.Arguments;
  Managed := (CompareText(ExtractFileDir(Target), Root) = 0) and
             IsLauncher(ExtractFileName(Target));
  if (not Managed) and (CompareText(ExtractFileName(Target), 'pythonw.exe') = 0) then begin
    // The Python installer passed the quoted launcher before the player.
    LegacyPrefix := '"' + Root + '\launcher.py" ';
    if CompareText(Copy(Args, 1, Length(LegacyPrefix)), LegacyPrefix) = 0 then begin
      Delete(Args, 1, Length(LegacyPrefix));
      Managed := True;
    end;
  end;
  if Managed then begin
    // A customized command belongs to the user even when a backup exists.
    DirectPlayer := RemoveQuotes(Args);
    if (Args <> '"' + DirectPlayer + '"') or (Pos('"', DirectPlayer) <> 0) or
       (CompareText(ExtractFileName(DirectPlayer), 'stremio-shell-ng.exe') <> 0) then Exit;
    // A copy or pin made after setup has no original at this location.
    if Restore and not FileExists(Backup) then begin
      if not FileExists(DirectPlayer) then Exit;
      Link.TargetPath := DirectPlayer;
      Link.Arguments := '';
      Link.WorkingDirectory := ExtractFileDir(DirectPlayer);
      Link.IconLocation := DirectPlayer + ',0';
      Link.Description := 'Stremio';
      Link.Save;
      Exit;
    end;
  end;
  if Restore then begin
    if Managed and FileExists(Backup) and FileCopy(Backup, Path, False) then DeleteFile(Backup);
    Exit;
  end;
  if not Managed then begin
    if (CompareText(Target, Player) <> 0) or (Args <> '') then Exit;
    if not FileCopy(Path, Backup, False) then Exit;
  end else if FileExists(Backup) then begin
    Original := Shell.CreateShortcut(Backup);
    Target := Original.TargetPath;
    if (CompareText(Target, Player) <> 0) and
       (CompareText(ExtractFileName(Target), 'stremio-shell-ng.exe') = 0) then begin
      if CompareText(String(Original.WorkingDirectory), ExtractFileDir(Target)) = 0 then
        Original.WorkingDirectory := ExtractFileDir(Player);
      Original.TargetPath := Player;
      Original.Save;
    end;
  end;
  Link.TargetPath := Root + '\{#Launcher}';
  Link.Arguments := '"' + Player + '"';
  Link.WorkingDirectory := Root;
  Link.IconLocation := Player + ',0';
  Link.Description := 'Stremio with local StreamEast playback';
  Link.Save;
end;

procedure Shortcuts(Restore: Boolean);
begin
#ifdef Fixture
  UpdateShortcut(ExtractFileDir(ExpandConstant('{app}')) + '\StartMenu', 'StartMenu', Restore);
  UpdateShortcut(ExtractFileDir(ExpandConstant('{app}')) + '\Desktop', 'Desktop', Restore);
  UpdateShortcut(ExtractFileDir(ExpandConstant('{app}')) + '\Taskbar', 'Taskbar', Restore);
#else
  UpdateShortcut(ExpandConstant('{userprograms}'), 'StartMenu', Restore);
  UpdateShortcut(ExpandConstant('{userdesktop}'), 'Desktop', Restore);
  UpdateShortcut(ExpandConstant('{userappdata}\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar'), 'Taskbar', Restore);
#endif
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    SelectionFailed := True;
    SelectWorker;
    SelectionFailed := False;
    Shortcuts(False);
    // Ordinary [Run] entries fire before this step selects the worker.
    OpenAddon;
  end;
end;

function GetCustomSetupExitCode: Integer;
begin
  // Inno can report success after a post-install exception.
  if SelectionFailed then Result := 1 else Result := 0;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then Shortcuts(True);
end;
