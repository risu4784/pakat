#ifndef AppVersion
  #error AppVersion must match Cargo.toml
#endif
[Setup]
AppId=Pakat
AppName=Pakat
AppVersion={#AppVersion}
AppPublisher=Pakat
AppPublisherURL=https://github.com/risu4784/pakat
DefaultDirName={localappdata}\Programs\Pakat
DefaultGroupName=Pakat
PrivilegesRequired=lowest
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\target\installer
OutputBaseFilename=pakat-v{#AppVersion}-windows-x64
SetupIconFile=..\assets\pakat.ico
UninstallDisplayIcon={app}\pakat.exe
VersionInfoVersion={#AppVersion}
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
SetupMutex=PakatSetup
[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked
[Files]
Source: "..\target\release\pakat.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; DestName: "Pakat-README.md"; Flags: ignoreversion
[Icons]
Name: "{userprograms}\Pakat"; Filename: "{app}\pakat.exe"; IconFilename: "{app}\pakat.exe"; IconIndex: 0
Name: "{userdesktop}\Pakat"; Filename: "{app}\pakat.exe"; IconFilename: "{app}\pakat.exe"; IconIndex: 0; Tasks: desktopicon
[Run]
Filename: "{app}\pakat.exe"; Description: "Launch Pakat"; Flags: nowait postinstall skipifsilent
[UninstallDelete]
; Only application-owned cache/settings paths. Never recursively remove {app}.
Type: filesandordirs; Name: "{localappdata}\Pakat\ffmpeg"
Type: files; Name: "{localappdata}\Pakat\theme"
Type: files; Name: "{localappdata}\Pakat\updates.json"
Type: dirifempty; Name: "{localappdata}\Pakat"
[Code]
function InitializeUninstall(): Boolean;
begin
  Result := MsgBox('Close Pakat before uninstalling. User videos, outputs, and saved logs will be kept. Continue?', mbConfirmation, MB_YESNO) = IDYES;
end;
