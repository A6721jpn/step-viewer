[Setup]
AppId=A6721jpn.StepViewer
AppName=StepViewer
AppVersion={#AppVersion}
AppVerName=StepViewer V{#AppVersion}
AppPublisher=A6721jpn
AppPublisherURL=https://github.com/A6721jpn/step-viewer
VersionInfoVersion={#AppVersion}
VersionInfoProductName=StepViewer
VersionInfoDescription=StepViewer V{#AppVersion} Setup
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={localappdata}\Programs\StepViewer
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\StepViewer.exe
OutputDir=..\release
OutputBaseFilename=StepViewer-V{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
english.EditSettings=Edit StepViewer settings
japanese.EditSettings=StepViewer の設定を編集

[Files]
Source: "..\dist\StepViewer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\SolidCoreLoader.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\vcruntime140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\Settings.md"; DestDir: "{app}"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "..\dist\Licenses\*"; DestDir: "{app}\Licenses"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\StepViewer\StepViewer"; Filename: "{app}\StepViewer.exe"
Name: "{userprograms}\StepViewer\{cm:EditSettings}"; Filename: "{sys}\notepad.exe"; Parameters: """{app}\Settings.md"""

[Run]
Filename: "{app}\StepViewer.exe"; Description: "{cm:LaunchProgram,StepViewer}"; Flags: nowait postinstall skipifsilent
