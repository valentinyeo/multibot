#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\bundle"
#endif
#if Pos("-", AppVersion) > 0
  #define NumericVersion Copy(AppVersion, 1, Pos("-", AppVersion) - 1)
#else
  #define NumericVersion AppVersion
#endif

[Setup]
AppId={{ACDCC43A-52E9-4B41-A8B0-2347B9C5CA6F}
AppName=Multibot
AppVersion={#AppVersion}
VersionInfoVersion={#NumericVersion}
AppPublisher=Multibot
DefaultDirName={localappdata}\Multibot
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\multibot.exe
SetupIconFile=..\crates\multibot-desktop\assets\multibot.ico
OutputDir=..\release
OutputBaseFilename=Multibot-Setup-x64
; Binaries are already built; avoid recompressing them on the release critical path.
Compression=none
SolidCompression=no
; The background bridge (multibotd.exe --host-bridge) has no window to close politely.
CloseApplications=force
RestartApplications=no
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceDir}\multibot.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\multibotd-linux-x86_64"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\multibotd.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Multibot"; Filename: "{app}\multibot.exe"; WorkingDir: "{app}"; IconFilename: "{app}\multibot.exe"; IconIndex: 0; AppUserModelID: "Multibot.Desktop"
Name: "{autodesktop}\Multibot"; Filename: "{app}\multibot.exe"; WorkingDir: "{app}"; IconFilename: "{app}\multibot.exe"; IconIndex: 0; AppUserModelID: "Multibot.Desktop"; Tasks: desktopicon

[UninstallRun]
; The background bridge outlives the app, and it would keep answering servers after an uninstall.
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM multibotd.exe"; Flags: runhidden; RunOnceId: "StopMultibotd"

[Run]
Filename: "{app}\multibot.exe"; Description: "Launch Multibot"; Flags: nowait postinstall skipifsilent
