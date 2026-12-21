; Installer for the Rust rebuild of Chatterino, ported from
; chatterino-installer.iss. It installs next to (not over) a C++ Chatterino:
; its own AppId, install folder and app-data folder (Rusterino; builds up to
; 0.1.0 used Chatterino2-Rust, which the app moves over on its first start).
; The executable links the C runtime statically, so no vc_redist is shipped.

#define MyAppName "Rusterino"
#ifndef MyAppVersion
#define MyAppVersion "0.1.1"
#endif
#define MyAppPublisher "svnday"
#define MyAppURL "https://github.com/svnday/rusterino"
#define MyAppExeName "rusterino.exe"

; used in build-rust-installer.ps1
; if set, must end in a backslash
#ifndef WORKING_DIR
#define WORKING_DIR ""
#endif

[Setup]
AppId={{87A7B9BF-1FA6-4D49-BC07-E13C51C4B1B7}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DisableProgramGroupPage=yes
ArchitecturesInstallIn64BitMode=x64compatible
ArchitecturesAllowed=x64compatible
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=out
#ifdef INSTALLER_BASE_NAME
OutputBaseFilename={#INSTALLER_BASE_NAME}
#else
OutputBaseFilename=Rusterino.Installer
#endif
Compression=lzma
SolidCompression=yes
WizardStyle=modern
UsePreviousTasks=no
UninstallDisplayIcon={app}\{#MyAppExeName}
SetupIconFile=..\resources\icon.ico
RestartIfNeededByRun=no
CloseApplications=force
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

#ifdef IS_NIGHTLY
[Messages]
SetupAppTitle=Setup (Nightly)
SetupWindowTitle=Setup - %1 (Nightly)
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked
Name: "freshinstall"; Description: "Fresh install (delete old settings/logs)"; Flags: unchecked

[Files]
Source: "{#WORKING_DIR}ChatterinoRust\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "ChatterinoTeam.ChatterinoRust"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "ChatterinoTeam.ChatterinoRust"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[InstallDelete]
; Left over from before the rename to Rusterino (the install folder is kept
; on upgrades)
Type: files; Name: "{app}\chatterino.exe"
Type: files; Name: "{autoprograms}\Chatterino Rust.lnk"
Type: files; Name: "{autodesktop}\Chatterino Rust.lnk"
; Delete cache on install
Type: filesandordirs; Name: "{userappdata}\Rusterino\Cache"
Type: filesandordirs; Name: "{userappdata}\Chatterino2-Rust\Cache"
; Delete %appdata%\Rusterino (and the pre-0.1.1 folder) on freshinstall
Type: filesandordirs; Name: "{userappdata}\Rusterino"; Tasks: freshinstall
Type: filesandordirs; Name: "{userappdata}\Chatterino2-Rust"; Tasks: freshinstall

[UninstallDelete]
; Delete cache on uninstall
Type: filesandordirs; Name: "{userappdata}\Rusterino\Cache"
Type: filesandordirs; Name: "{userappdata}\Chatterino2-Rust\Cache"
