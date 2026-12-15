; 索栈 ScholarFS Windows 安装程序（Inno Setup 6）
; 由 scripts/package-windows.ps1 通过 /D 传入版本、产物目录与输出文件名。

#ifndef AppVersion
  #define AppVersion "0.3.0"
#endif

#ifndef SourceDir
  #define SourceDir "..\..\dist\ScholarFS-0.3.0-windows-x64"
#endif

#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

#ifndef OutputBaseFilename
  #define OutputBaseFilename "ScholarFS-" + AppVersion + "-windows-x64-setup"
#endif

#ifndef AllowedArch
  #define AllowedArch "x64compatible"
#endif

[Setup]
AppId={{8F4D8D6E-3B7A-4F5E-9C1D-2A6B7C8D9E0F}
AppName=索栈 ScholarFS
AppVersion={#AppVersion}
AppVerName=索栈 ScholarFS {#AppVersion}
AppPublisher=索栈 ScholarFS
DefaultDirName={localappdata}\Programs\ScholarFS
DefaultGroupName=索栈 ScholarFS
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile=..\..\icons\scholarfs.ico
UninstallDisplayIcon={app}\ScholarFS.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed={#AllowedArch}
MinVersion=10.0

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Registry]
Root: HKCU; Subkey: "Software\Google\Chrome\NativeMessagingHosts\org.scholarfs.connector"; ValueType: string; ValueName: ""; ValueData: "{app}\native-host.json"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKCU; Subkey: "Software\Microsoft\Edge\NativeMessagingHosts\org.scholarfs.connector"; ValueType: string; ValueName: ""; ValueData: "{app}\native-host.json"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Icons]
Name: "{group}\索栈 ScholarFS"; Filename: "{app}\ScholarFS.exe"
Name: "{group}\索栈 ScholarFS Connector"; Filename: "{app}\extension"
Name: "{group}\卸载索栈 ScholarFS"; Filename: "{uninstallexe}"
Name: "{autodesktop}\索栈 ScholarFS"; Filename: "{app}\ScholarFS.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ScholarFS.exe"; Description: "{cm:LaunchProgram,索栈 ScholarFS}"; Flags: nowait postinstall skipifsilent
