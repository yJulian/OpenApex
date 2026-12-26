; Installs OpenApex for the current user. No administrator rights are needed.
; Build the program first, then run package.ps1 in this folder.

#define Exe "..\target\release\openapex.exe"
#define Version GetStringFileInfo(Exe, "ProductVersion")

[Setup]
; Identifies the program across versions. Never change it.
AppId={{6E1B7C0E-5A0B-4D0C-9C55-0B1D2A7F4E93}
AppName=OpenApex
AppVersion={#Version}
AppPublisher=OpenApex contributors
AppPublisherURL=https://github.com/yJulian/OpenApex
DefaultDirName={localappdata}\Programs\OpenApex
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
; A running OpenApex is asked to quit below, so that it saves its settings.
CloseApplications=no
SetupIconFile=..\assets\openapex.ico
UninstallDisplayIcon={app}\openapex.exe
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\target\installer
OutputBaseFilename=OpenApex-{#Version}-setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
en.Associate=Open .openapex profiles with OpenApex
de.Associate=.openapex-Profile mit OpenApex öffnen
en.Autostart=Start with Windows (in the tray)
de.Autostart=Mit Windows starten (im Infobereich)
en.Profile=OpenApex profile
de.Profile=OpenApex-Profil
en.StillRunning=OpenApex is still running. Please quit it from its tray icon and try again.
de.StillRunning=OpenApex läuft noch. Bitte über das Symbol im Infobereich beenden und erneut versuchen.

[Tasks]
Name: "associate"; Description: "{cm:Associate}"
Name: "autostart"; Description: "{cm:Autostart}"; Flags: unchecked
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\OpenApex"; Filename: "{app}\openapex.exe"
Name: "{autodesktop}\OpenApex"; Filename: "{app}\openapex.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\.openapex"; ValueType: string; ValueData: "OpenApex.Profile"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: associate
Root: HKCU; Subkey: "Software\Classes\OpenApex.Profile"; ValueType: string; ValueData: "{cm:Profile}"; Flags: uninsdeletekey; Tasks: associate
Root: HKCU; Subkey: "Software\Classes\OpenApex.Profile\DefaultIcon"; ValueType: string; ValueData: "{app}\openapex.exe,0"; Tasks: associate
Root: HKCU; Subkey: "Software\Classes\OpenApex.Profile\shell\open\command"; ValueType: string; ValueData: """{app}\openapex.exe"" ""%1"""; Tasks: associate
; The same value that the switch on the Settings page writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "OpenApex"; ValueType: string; ValueData: """{app}\openapex.exe"" --minimized"; Tasks: autostart

[Run]
Filename: "{app}\openapex.exe"; Description: "{cm:LaunchProgram,OpenApex}"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

function QuitRunning(): Boolean;
var
  Code: Integer;
begin
  Result := True;
  if FileExists(ExpandConstant('{app}\openapex.exe')) then
    Result := Exec(ExpandConstant('{app}\openapex.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not QuitRunning() then
    Result := CustomMessage('StillRunning');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    QuitRunning();
    { Autostart may have been switched on in the program itself. }
    if RegQueryStringValue(HKCU, RunKey, 'OpenApex', Command)
      and (Pos(Lowercase(ExpandConstant('{app}\')), Lowercase(Command)) > 0) then
      RegDeleteValue(HKCU, RunKey, 'OpenApex');
  end;
end;
