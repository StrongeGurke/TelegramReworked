; Per-user installer: no admin rights, no services. Autostart only if turned on in the app.
; The app starts it again for an update, silently and with /relaunch=1.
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
Source: "..\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\PRIVACY.md"; DestDir: "{app}"; DestName: "PRIVACY.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Unofficial Telegram Reworked"; Filename: "{app}\TelegramReworked.exe"

[Run]
Filename: "{app}\TelegramReworked.exe"; Description: "Start now"; Flags: nowait postinstall skipifsilent
Filename: "{app}\TelegramReworked.exe"; Flags: nowait skipifnotsilent; Check: Relaunch

[Registry]
; Written by the app when "Start with Windows" is on. Only removed here, never created.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "TelegramReworked"; ValueType: none; Flags: uninsdeletevalue dontcreatekey

[UninstallRun]
; It may be running without a window.
Filename: "{app}\TelegramReworked.exe"; Parameters: "--quit"; RunOnceId: "Quit"; Flags: skipifdoesntexist

[UninstallDelete]
; The encrypted session. Uninstalling leaves nothing behind.
Type: filesandordirs; Name: "{userappdata}\TelegramReworked"

[Code]
function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

// Closing the window only hides it, so ask the running app to quit before replacing it.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if CheckForMutexes('TelegramReworked') and FileExists(ExpandConstant('{app}\TelegramReworked.exe')) then
    Exec(ExpandConstant('{app}\TelegramReworked.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
