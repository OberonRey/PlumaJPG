; PlumaJPG installer (Inno Setup 6).
; Build: ISCC.exe /DAppVersion=0.6.0 /DSourceDir=<folder with the exe files> installer\plumajpg.iss
; Installs for the current user only (no administrator rights needed).

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\target\installer"
#endif

[Setup]
AppId={{6B7E4D2A-3F1C-4C8E-9A57-1D0B2E6F8C41}
AppName=PlumaJPG
AppVersion={#AppVersion}
AppVerName=PlumaJPG {#AppVersion}
AppPublisher=OberonRey
AppPublisherURL=https://github.com/OberonRey/PlumaJPG
AppSupportURL=https://github.com/OberonRey/PlumaJPG/issues
DefaultDirName={autopf}\PlumaJPG
DefaultGroupName=PlumaJPG
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=plumajpg-{#AppVersion}-setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\plumajpg.exe
LicenseFile=..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=no

[Languages]
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceDir}\plumajpg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\plumajpg-compatible.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\PlumaJPG"; Filename: "{app}\plumajpg.exe"; Parameters: "--gui"
Name: "{autodesktop}\PlumaJPG"; Filename: "{app}\plumajpg.exe"; Parameters: "--gui"; Tasks: desktopicon

[Run]
Filename: "{app}\plumajpg.exe"; Parameters: "--gui"; Description: "{cm:LaunchProgram,PlumaJPG}"; Flags: nowait postinstall skipifsilent
