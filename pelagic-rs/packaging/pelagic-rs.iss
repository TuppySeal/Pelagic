; Inno Setup 6 script for the Rust Pelagic, "Pelagic: Project Manta" (preview). Build with packaging\build.ps1, which
; compiles pelagic.exe in release mode first and passes its folder as Bin. It installs beside the Python Pelagic (its
; own AppId, folder and shortcuts) and never touches browser data (%LOCALAPPDATA%\Pelagic or %LOCALAPPDATA%\AtlasBrowser).
; The AppId is the one used under the earlier name "Pelagic Rust Preview", so installing this upgrades that.
#define AppName "Pelagic: Project Manta"
; folder and shortcut names can't hold a colon
#define AppFolder "Pelagic Project Manta"
#define OldFolder "Pelagic Rust Preview"
#define AppExe "pelagic.exe"
#ifndef Bin
  #define Bin "..\target-me\x86_64-pc-windows-gnullvm\release"
#endif
; build.ps1 passes both as /DBin= (a full path) and /DAppVersion=; by hand, the version is read from the exe
#ifndef AppVersion
  #define AppVersion GetStringFileInfo(AddBackslash(SourcePath) + Bin + "\pelagic.exe", "ProductVersion")
#endif

[Setup]
AppId={{3C8E1B2A-6F4D-4E59-9B21-7A5D0C9E4F11}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=Pelagic
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\{#AppFolder}
DefaultGroupName={#AppFolder}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\res\pelagic.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputDir=..\dist
OutputBaseFilename=PelagicProjectMantaSetup-{#AppVersion}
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
Source: "{#Bin}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; shortcuts under the earlier name
Type: files; Name: "{autoprograms}\{#OldFolder}.lnk"
Type: files; Name: "{autodesktop}\{#OldFolder}.lnk"

[Icons]
Name: "{autoprograms}\{#AppFolder}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppFolder}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; Setup writes nothing here. Settings → "Add Pelagic to Open with" does (src\openas.rs); uninstalling takes it away.
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: none; ValueName: "{#OldFolder}"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\PelagicRustPreview.Link"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\PelagicRustPreview"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: none; ValueName: "{#AppName}"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.htm\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.html\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.shtml\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xht\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xhtml\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.mht\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.mhtml\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.svg\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.webp\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.png\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.jpg\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.jpeg\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.gif\OpenWithProgids"; ValueType: none; ValueName: "PelagicRustPreview.File"; Flags: dontcreatekey uninsdeletevalue

[Run]
; without the WebView2 Runtime there is nothing to launch
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent; Check: WebView2Installed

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
    Result := SuppressibleMsgBox('Pelagic needs the Microsoft Edge WebView2 Runtime, which this computer doesn''t seem ' +
           'to have. It is free from https://go.microsoft.com/fwlink/p/?LinkId=2124703' + #13#10 + #13#10 +
           'Pelagic will not start without it. Install Pelagic anyway?',
           mbConfirmation, MB_YESNO, IDNO) = IDYES;
end;
