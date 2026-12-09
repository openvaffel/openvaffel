; OpenVaffel for Windows: a per-user install (no admin rights) of the Helper
; (openvaffel.exe) and the prebuilt Runner, then `openvaffel setup`, which
; installs the OpenVaffel window and its Start menu entry, as install.ps1 does.
;
; Built by .github/workflows/release-windows.yml after `cargo build --release`
; and runner\scripts\bundle_windows.ps1:
;   ISCC /DAppVersion=1.2.3 installer\windows\openvaffel.iss
;
; Installed:  %LOCALAPPDATA%\Programs\OpenVaffel\openvaffel.exe
;             %LOCALAPPDATA%\Programs\OpenVaffel\Runner\Runner.exe
; Made by setup, in the same folder: OpenVaffel\ (the window) and one folder
; per app. Apps, their data and settings live in %APPDATA%\OpenVaffel, keys
; in Credential Manager; uninstalling leaves all of those.

#ifndef AppVersion
  #define AppVersion "0.0.0-dev"
#endif

[Setup]
AppId={{A111FED1-888F-4E0C-B62A-86E320ACF8BB}
AppName=OpenVaffel
AppVersion={#AppVersion}
AppPublisher=OpenVaffel
AppPublisherURL=https://openvaffel.com
AppSupportURL=https://github.com/openvaffel/openvaffel/issues
PrivilegesRequired=lowest
; The folder OpenVaffel installs apps into (platform::default_install_dir).
; Fixed: only that folder is closed to the apps' file access.
DefaultDirName={userpf}\OpenVaffel
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; Stop the Helper and the OpenVaffel window before their files are replaced;
; `setup` opens the window again.
CloseApplications=force
RestartApplications=no
UninstallDisplayName=OpenVaffel
UninstallDisplayIcon={app}\OpenVaffel\app.ico
OutputDir=..\..\target\installer
OutputBaseFilename=OpenVaffel-Setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "..\..\target\release\openvaffel.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\Runner\*"; DestDir: "{app}\Runner"; Flags: ignoreversion recursesubdirs

[UninstallDelete]
; What `setup` made: the OpenVaffel window. Apps made with it stay.
Type: filesandordirs; Name: "{app}\OpenVaffel"
Type: files; Name: "{userprograms}\OpenVaffel.lnk"

[Code]
const
  WebView2 = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  SharedType = 'Software\Classes\OpenVaffel.Shared';
  { openvaffel:// links (platform::names::LINK_SCHEME), registered by `setup`. }
  LinkScheme = 'Software\Classes\openvaffel';

function InitializeSetup(): Boolean;
begin
  Result := RegKeyExists(HKLM32, WebView2) or RegKeyExists(HKCU, WebView2);
  if not Result then
    SuppressibleMsgBox('OpenVaffel needs the WebView2 runtime (part of Windows 11).' + #13#10 +
      'Get it from https://developer.microsoft.com/microsoft-edge/webview2/, then run Setup again.',
      mbError, MB_OK, IDOK);
end;

procedure RegisterExtraCloseApplicationsResources();
begin
  // The open OpenVaffel window is a copy of the Runner, not a file Setup
  // writes, so Restart Manager is told about it too.
  RegisterExtraCloseApplicationsResource(False, ExpandConstant('{app}\OpenVaffel\OpenVaffel.exe'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    Exit;
  WizardForm.StatusLabel.Caption := 'Setting up the OpenVaffel window...';
  if not Exec(ExpandConstant('{app}\openvaffel.exe'), 'setup', ExpandConstant('{app}'),
      SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    SuppressibleMsgBox('OpenVaffel is installed, but setting up its window failed (code ' +
      IntToStr(Code) + '). Close any OpenVaffel window and run Setup again.' + #13#10#13#10 +
      'To see why, run this in a terminal:' + #13#10 +
      '"' + ExpandConstant('{app}\openvaffel.exe') + '" setup',
      mbError, MB_OK, IDOK);
end;

{ Ends the Helper and the window, which hold files the uninstaller removes. }
procedure StopRunning();
var
  Code: Integer;
  Helper, Window: String;
begin
  Helper := ExpandConstant('{app}\openvaffel.exe');
  Window := ExpandConstant('{app}\OpenVaffel\OpenVaffel.exe');
  StringChangeEx(Helper, '''', '''''', True);
  StringChangeEx(Window, '''', '''''', True);
  Exec('powershell.exe', '-NoProfile -NonInteractive -Command "Get-Process | Where-Object { $_.Path -eq ''' +
    Helper + ''' -or $_.Path -eq ''' + Window + ''' } | Stop-Process -Force"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

{ Removes an extension's link to OpenVaffel's file type, and only that. }
procedure ForgetExtension(Ext: String);
var
  Value: String;
begin
  if RegQueryStringValue(HKCU, 'Software\Classes\' + Ext, '', Value) and (Value = 'OpenVaffel.Shared') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\' + Ext);
end;

{ Removes the openvaffel:// link handler, only while its command opens a
  program of this install (the OpenVaffel window `setup` made), never one
  another OpenVaffel registered since. }
procedure ForgetLinks();
var
  Command, Mine: String;
begin
  Mine := '"' + ExpandConstant('{app}') + '\';
  if RegQueryStringValue(HKCU, LinkScheme + '\shell\open\command', '', Command) and
      (CompareText(Copy(Command, 1, Length(Mine)), Mine) = 0) then
    RegDeleteKeyIncludingSubkeys(HKCU, LinkScheme);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopRunning();
  if CurUninstallStep = usPostUninstall then
  begin
    ForgetExtension('.vaffel');
    ForgetExtension('.openas');
    RegDeleteKeyIncludingSubkeys(HKCU, SharedType);
    ForgetLinks();
  end;
end;
