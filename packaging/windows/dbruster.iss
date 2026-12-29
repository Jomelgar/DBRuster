#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef AppBinary
  #define AppBinary "..\..\target\release\dbruster.exe"
#endif

[Setup]
AppId={{7D4B5E2A-4C8F-4E9B-9A31-6F2D8C1B7E54}
AppName=DbRuster
AppVersion={#AppVersion}
AppVerName=DbRuster {#AppVersion}
AppPublisher=Ferro contributors
AppPublisherURL=https://github.com/
AppSupportURL=https://github.com/
DefaultDirName={autopf}\DbRuster
DefaultGroupName=DbRuster
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=dbruster-{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\crates\app\assets\icon.ico
UninstallDisplayIcon={app}\dbruster.ico
Compression=lzma2/ultra64
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
PrivilegesRequired=admin

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Crear un acceso directo en el escritorio"; GroupDescription: "Acciones adicionales:"; Flags: unchecked

[Files]
Source: "{#AppBinary}"; DestDir: "{app}"; DestName: "dbruster.exe"; Flags: ignoreversion
Source: "..\..\crates\app\assets\icon.ico"; DestDir: "{app}"; DestName: "dbruster.ico"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\DbRuster"; Filename: "{app}\dbruster.exe"; IconFilename: "{app}\dbruster.ico"
Name: "{autodesktop}\DbRuster"; Filename: "{app}\dbruster.exe"; IconFilename: "{app}\dbruster.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\dbruster.exe"; Description: "Iniciar DbRuster"; Flags: nowait postinstall skipifsilent
