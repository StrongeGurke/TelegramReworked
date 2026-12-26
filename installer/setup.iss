; Per-user installer: no admin rights, no services, no autostart, no updater.
#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Exe
  #define Exe "..\target\release\TelegramReworked.exe"
#endif

[Setup]
AppId={{6E0C6B0B-7C0B-4C39-9C6E-0F2B8F2C3A51}
AppName=Unofficial Telegram Reworked
AppVersion={#Version}
AppPublisher=TelegramReworked contributors
DefaultDirName={localappdata}\Programs\TelegramReworked
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
DisableWelcomePage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
WizardStyle=modern dark
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\TelegramReworked.exe
OutputDir=..\dist
OutputBaseFilename=TelegramReworked-Setup
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Unofficial Telegram Reworked"; Filename: "{app}\TelegramReworked.exe"

[Run]
Filename: "{app}\TelegramReworked.exe"; Description: "Start now"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; The encrypted session. Uninstalling leaves nothing behind.
Type: filesandordirs; Name: "{userappdata}\TelegramReworked"
