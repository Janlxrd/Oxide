#ifndef Files
  #define Files "dist"
#endif
#define Version GetVersionNumbersString(Files + "\Oxide.exe")
#define Version Copy(Version, 1, RPos(".", Version) - 1)

[Setup]
AppId={{6B0C1D52-7A3E-4E0B-9C5D-2F6E8A41B7D3}
AppName=Oxide
AppVersion={#Version}
AppVerName=Oxide {#Version}
AppPublisher=janiqwa
AppPublisherURL=https://github.com/janiqwa/Oxide
VersionInfoVersion={#Version}
DefaultDirName={autopf}\Oxide
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=ui\img\icon.ico
UninstallDisplayIcon={app}\Oxide.exe
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=force
OutputDir=target\installer
OutputBaseFilename=Oxide-Setup

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Files}\Oxide.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\nuvio-usenet.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs
Source: "{#Files}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Oxide"; Filename: "{app}\Oxide.exe"
Name: "{autodesktop}\Oxide"; Filename: "{app}\Oxide.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Oxide"; Flags: uninsdeletevalue dontcreatekey

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM Oxide.exe"; Flags: runhidden; RunOnceId: "CloseOxide"

[Run]
Filename: "{app}\Oxide.exe"; Description: "{cm:LaunchProgram,Oxide}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\Oxide.exe"; Flags: nowait skipifnotsilent; Check: Relaunch

[Code]
function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;
