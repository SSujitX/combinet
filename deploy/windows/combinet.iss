; Combinet installer (Inno Setup 6). Built by scripts/package-windows.ps1:
;   ISCC /DAppVersion=1.2.3 /DStageDir=<folder with Combinet.exe + wintun.dll> /DOutDir=<out> combinet.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef NumericVersion
  #define NumericVersion "0.0.0"
#endif

[Setup]
AppId={{8C7E3B2A-5D41-4F7B-9A3E-C0B1D2E3F4A5}
AppName=Combinet
AppVersion={#AppVersion}
AppVerName=Combinet {#AppVersion}
AppPublisher=SSujitX
AppPublisherURL=https://github.com/SSujitX/combinet
AppSupportURL=https://github.com/SSujitX/combinet/issues
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=Combinet
VersionInfoDescription=Combinet installer
DefaultDirName={autopf}\Combinet
DefaultGroupName=Combinet
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutDir}
OutputBaseFilename=Combinet-v{#AppVersion}-setup-x64
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\Combinet.exe
UninstallDisplayName=Combinet
LicenseFile=..\..\LICENSE
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#StageDir}\Combinet.exe"; DestDir: "{app}"; Flags: ignoreversion
; Wintun ships as its own signed file instead of being unpacked at run time.
Source: "{#StageDir}\wintun.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\wintun-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Combinet"; Filename: "{app}\Combinet.exe"
Name: "{autodesktop}\Combinet"; Filename: "{app}\Combinet.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Combinet.exe"; Description: "Start Combinet"; Flags: nowait postinstall skipifsilent
Filename: "{app}\Combinet.exe"; Flags: nowait; Check: WizardSilent

[UninstallRun]
; Removes the startup entries and scheduled tasks and restores proxy settings.
Filename: "{app}\Combinet.exe"; Parameters: "--uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "CombinetCleanup"

[Code]
procedure StopCombinet();
var
  Code: Integer;
begin
  // Combinet hides to the tray instead of closing, so end it directly.
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM Combinet.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopCombinet();
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  StopCombinet();
  Result := True;
end;
