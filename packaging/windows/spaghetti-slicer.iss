; Inno Setup script for the Windows installer. Built by the release
; workflow with /DVersion=… /DSource=<folder with the programs and profiles>.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Source
  #define Source "spaghetti-slicer-windows-x86_64"
#endif

[Setup]
AppId={{B07022E7-76E4-47DC-A8EC-37D883C7AE7C}
AppName=Spaghetti Slicer
AppVersion={#Version}
AppPublisher=Spaghetti Slicer contributors
DefaultDirName={autopf}\Spaghetti Slicer
DefaultGroupName=Spaghetti Slicer
DisableProgramGroupPage=yes
OutputBaseFilename=spaghetti-slicer-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Installs for everyone, or only for the user without administrator rights.
PrivilegesRequiredOverridesAllowed=dialog
UninstallDisplayIcon={app}\spaghetti-slicer-ui.exe

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; The programs, profiles, README and licences; the app finds `profiles`
; next to itself.
Source: "{#Source}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\Spaghetti Slicer"; Filename: "{app}\spaghetti-slicer-ui.exe"
Name: "{autodesktop}\Spaghetti Slicer"; Filename: "{app}\spaghetti-slicer-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\spaghetti-slicer-ui.exe"; Description: "{cm:LaunchProgram,Spaghetti Slicer}"; Flags: nowait postinstall skipifsilent
