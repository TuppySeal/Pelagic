; Inno Setup 6 script for the Rust rebuild of Pelagic (preview). Build with packaging\build.ps1, which compiles
; pelagic.exe in release mode first. It installs beside the Python Pelagic (its own AppId, folder and shortcuts)
; and never touches browser data (%LOCALAPPDATA%\Pelagic or %LOCALAPPDATA%\AtlasBrowser).
#define AppName "Pelagic Rust Preview"
#define AppExe "pelagic.exe"
#define Bin "..\target-me\x86_64-pc-windows-gnullvm\release"
#define AppVersion GetStringFileInfo(AddBackslash(SourcePath) + Bin + "\pelagic.exe", "ProductVersion")

[Setup]
AppId={{3C8E1B2A-6F4D-4E59-9B21-7A5D0C9E4F11}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=Pelagic
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\Pelagic Rust Preview
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\res\pelagic.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputDir=..\dist
OutputBaseFilename=PelagicRustPreviewSetup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#Bin}\pelagic.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bin}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[Code]
// Pelagic needs the Microsoft Edge WebView2 Runtime (built into Windows 11 and current Windows 10).
function WebView2Installed(): Boolean;
var v: String;
begin
  Result := RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', v)
    or RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', v)
    or RegQueryStringValue(HKLM, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', v);
  Result := Result and (v <> '') and (v <> '0.0.0.0');
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  if not WebView2Installed() then
    MsgBox('Pelagic needs the Microsoft Edge WebView2 Runtime, which this computer doesn''t seem to have. ' +
           'Get it free from https://go.microsoft.com/fwlink/p/?LinkId=2124703 after setup finishes.',
           mbInformation, MB_OK);
end;
