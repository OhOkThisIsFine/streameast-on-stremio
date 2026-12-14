#define Launcher "streameast-launcher-" + LauncherHash + ".exe"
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
Source: "..\target\release\streameast-launcher.exe"; DestDir: "{app}"; DestName: "{#Launcher}"; Flags: ignoreversion; Check: NeedsFile('{#Launcher}', '{#LauncherHash}')
Source: "..\target\release\streameast.exe"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion; Check: NeedsFile('{#ReleaseDir}\streameast.exe', '{#WorkerHash}')
Source: "..\target\setup-deps\node.exe"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion; Check: NeedsFile('{#ReleaseDir}\node.exe', '{#NodeHash}')
Source: "..\target\setup-deps\Node-LICENSE.txt"; DestDir: "{app}\{#ReleaseDir}"; Flags: ignoreversion

[Icons]
#ifdef Fixture
Name: "{src}\sandbox\StartMenu\StreamEast for Stremio"; Filename: "{app}\{#Launcher}"; Parameters: """{code:PlayerPath}"""; IconFilename: "{code:PlayerPath}"
#else
Name: "{userprograms}\StreamEast for Stremio"; Filename: "{app}\{#Launcher}"; Parameters: """{code:PlayerPath}"""; IconFilename: "{code:PlayerPath}"
#endif

[UninstallDelete]
Type: files; Name: "{app}\current.txt"
Type: files; Name: "{app}\previous.txt"

[Code]
var
  Player: String;
  NewInstall: Boolean;

function PlayerPath(Param: String): String;
begin
  Result := Player;
end;

procedure OpenAddon;
var
  ErrorCode: Integer;
begin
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

function InitializeSetup: Boolean;
var
  TestOnly: Boolean;
  I: Integer;
  Cmd: String;
begin
  TestOnly := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/TESTONLY') = 0 then TestOnly := True;
  Result := False;
#ifdef Fixture
  if not TestOnly then Exit;
  Player := ExpandConstant('{src}\sandbox\Stremio\stremio-shell-ng.exe');
#else
  if TestOnly then Exit;
  Player := ExpandConstant('{localappdata}\Programs\Stremio\stremio-shell-ng.exe');
  if RegQueryStringValue(HKCR, 'stremio\shell\open\command', '', Cmd) and
     (Copy(Cmd, 1, 1) = '"') then begin
    Delete(Cmd, 1, 1);
    Cmd := Copy(Cmd, 1, Pos('"', Cmd) - 1);
    if (CompareText(ExtractFileName(Cmd), 'stremio-shell-ng.exe') = 0) and FileExists(Cmd) then
      Player := Cmd;
  end;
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

procedure SelectWorker;
var
  Current, Staged: String;
  Old: AnsiString;
begin
  if NeedsFile('{#Launcher}', '{#LauncherHash}') or
     NeedsFile('{#ReleaseDir}\streameast.exe', '{#WorkerHash}') or
     NeedsFile('{#ReleaseDir}\node.exe', '{#NodeHash}') then
    RaiseException('The installed files failed verification.');
  Current := ExpandConstant('{app}\current.txt');
  NewInstall := not FileExists(Current);
  if not NewInstall then begin
    if not LoadStringFromFile(Current, Old) then RaiseException('Could not read the selected release.');
    if Trim(String(Old)) = '{#WorkerHash}' then Exit;
    if not SaveStringToFile(ExpandConstant('{app}\previous.txt'), Old, False) then
      RaiseException('Could not save the previous release.');
  end;
  // Publish only after every file is ready. Existing sessions can keep reading.
  Staged := Current + '.new';
  if not SaveStringToFile(Staged, '{#WorkerHash}', False) or
     not MoveFileEx(Staged, Current, 1) then begin
    DeleteFile(Staged);
    RaiseException('Could not select the installed release.');
  end;
end;

procedure UpdateShortcut(Folder, Name: String; Restore: Boolean);
var
  Path, Backup, Root, Target: String;
  Shell, Link: Variant;
  Managed: Boolean;
begin
  Path := AddBackslash(Folder) + 'Stremio.lnk';
  if not FileExists(Path) then Exit;
  Root := ExpandConstant('{app}');
  Backup := Root + '\' + Name + '.original.lnk';
  Shell := CreateOleObject('WScript.Shell');
  Link := Shell.CreateShortcut(Path);
  Target := Link.TargetPath;
  Managed := ((CompareText(ExtractFileDir(Target), Root) = 0) and
              (Pos('streameast-launcher-', Lowercase(ExtractFileName(Target))) = 1)) or
             (Pos('"' + Root + '\launcher.py" ', String(Link.Arguments)) = 1);
  if Restore then begin
    if Managed and FileExists(Backup) and FileCopy(Backup, Path, False) then DeleteFile(Backup);
    Exit;
  end;
  if not Managed then begin
    if (CompareText(Target, Player) <> 0) or (String(Link.Arguments) <> '') then Exit;
    if not FileCopy(Path, Backup, False) then Exit;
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
    SelectWorker;
    Shortcuts(False);
    // Ordinary [Run] entries fire before this step selects the worker.
    OpenAddon;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then Shortcuts(True);
end;
