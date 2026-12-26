; Run by package-windows.ps1, which defines Version and Exe.
[Setup]
AppId={{6B0E0D3C-5B0B-4C39-9B57-3F1A7D2C8E41}
AppName=Moorage
AppVersion={#Version}
AppPublisher=Moorage
; For the current user only, so no administrator is needed.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Moorage
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputDir=..\dist
OutputBaseFilename=Moorage-{#Version}-windows-setup
UninstallDisplayIcon={app}\moorage.exe
WizardStyle=modern

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Moorage"; Filename: "{app}\moorage.exe"

[Run]
Filename: "{app}\moorage.exe"; Description: "{cm:LaunchProgram,Moorage}"; Flags: nowait postinstall skipifsilent
