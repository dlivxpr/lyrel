; lyrel Windows installer (Inno Setup 6 — preinstalled on GitHub's
; windows-latest runners). Compiled by bundle-windows.ps1, which stages the
; payload and passes every path in via /D defines:
;
;   /DAppVersion=<semver>   display version parsed from Cargo.toml
;   /DVersionInfoVersion=<numeric version> PE-compatible file version
;   /DStageDir=<abs path>   staged payload (app, CLI, updater, marker, resources)
;   /DOutputDir=<abs path>  where the setup exe is written
;   /DOutputName=<basename> setup exe filename, without ".exe"
;   /DArchitectures=<id>    Inno architecture: x64compatible
;   /DConptyVersion and the three ConPTY SHA-256 defines describe the private runtime.
;
; Defaults to a per-user install ({localappdata}\Programs\lyrel — no UAC
; prompt), with an "install for all users" escape hatch in the dialog. The
; build is unsigned, so SmartScreen warns on first launch either way — same as
; the portable zip.

#ifndef AppVersion
  #error Missing /DAppVersion — this script is meant to be compiled via bundle-windows.ps1
#endif
#ifndef VersionInfoVersion
  #error Missing /DVersionInfoVersion — this script is meant to be compiled via bundle-windows.ps1
#endif
#ifndef Architectures
  #error Missing /DArchitectures — this script is meant to be compiled via bundle-windows.ps1
#endif
#ifndef ConptyVersion
  #error Missing /DConptyVersion
#endif
#ifndef ConptyLicenseSha256
  #error Missing /DConptyLicenseSha256
#endif
#ifndef ConptyDllSha256
  #error Missing /DConptyDllSha256
#endif
#ifndef OpenConsoleSha256
  #error Missing /DOpenConsoleSha256
#endif

[Setup]
; lyrel 使用独立 AppId；后续升级保持此值，不接管其他产品的安装。
AppId={code:InstallIdentity}
UsePreviousLanguage=no
UsePreviousPrivileges=no
AppName=lyrel
AppVerName=lyrel
; 安装列表只显示产品名；版本和架构分别保留在版本字段与资产名中。
UninstallDisplayName={code:InstallName}
AppVersion={#AppVersion}
VersionInfoVersion={#VersionInfoVersion}
; An updated helper leaves the DLL lock check to this Setup preflight.
VersionInfoDescription=lyrel Setup (ConPTY preflight v1)
AppPublisher=dlivxpr
AppPublisherURL=https://github.com/dlivxpr/lyrel
AppSupportURL=https://github.com/dlivxpr/lyrel/issues
AppUpdatesURL=https://github.com/dlivxpr/lyrel/releases
DefaultDirName={autopf}\{code:InstallDirectoryName}
DisableWelcomePage=no
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#Architectures}
ArchitecturesInstallIn64BitMode={#Architectures}
MinVersion=10.0
LicenseFile={#StageDir}\LICENSE.txt
SetupIconFile=..\..\assets\favicon.ico
UninstallDisplayIcon={app}\lyrel-app.exe
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; The persistent daemon (lyrel-app.exe --daemon) is a detached background process
; that outlives the GUI and holds the running image of lyrel-app.exe, so Windows
; locks the file and an upgrade can't replace it. We stop it explicitly in
; PrepareToInstall below; keep the Restart Manager as a backstop but don't let
; it relaunch anything (the GUI respawns the daemon itself on next start).
CloseApplications=yes
; PrepareToInstall checks the target version directory. Locks on a different
; version or a legacy root DLL do not prevent writing the new payload, and
; versioned Next helpers (lyrel-runtime.exe, lyrel-holder.exe) stay alive
; across planned handovers rather than being terminated by Restart Manager.
CloseApplicationsFilterExcludes=conpty.dll,OpenConsole.exe,lyrel-runtime.exe,lyrel-holder.exe
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
; Writing shell verbs is an install-time decision, the way VS Code and Git for
; Windows treat theirs — not a runtime preference, so lyrel has no setting for
; it. Off by default: the registry is user-visible system state. The keys land
; under HKCU even for an all-users install, so this only ever affects whoever
; ran the installer. Inno restores the previous choice when upgrading.
Name: "explorermenu"; Description: "Add ""Open in lyrel"" to the folder context menu"; GroupDescription: "Shell integration:"; Flags: unchecked; Check: UsesExistingIdentity

[Files]
Source: "{#StageDir}\lyrel-app.exe"; DestDir: "{app}"; Flags: ignoreversion
; The CLI. `core::cli_install` adds {app} to the user's PATH at first launch,
; so this is not registered as an [Env] change here — the portable zip has no
; installer to do it, and one code path serving both is one behaviour to debug.
; The uninstaller takes that entry back out; see RemoveAppDirFromUserPath below.
Source: "{#StageDir}\lyrel.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\lyrel-updater.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
; This installer-only marker is the authority for enabling automatic Windows
; updates. The portable archive is created before the marker enters the stage.
Source: "{#StageDir}\.lyrel-inno-install"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#StageDir}\completions\*"; DestDir: "{app}\completions"; Flags: ignoreversion recursesubdirs
; Matching runtime directories are immutable and shared across Lyrel releases.
Source: "{#StageDir}\conpty\{#ConptyVersion}\*"; DestDir: "{app}\conpty\{#ConptyVersion}"; Flags: ignoreversion; Check: ShouldInstallConpty
Source: "{#StageDir}\ConPTY-manifest.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
; WSL 使用随包提供的同架构 Linux musl server，缺失时必须阻止打包。
Source: "{#StageDir}\server\*"; DestDir: "{app}\server"; Flags: ignoreversion recursesubdirs

; AppUserModelID is what lets toast notifications carry the lyrel name and icon
; instead of the notify-rust PowerShell fallback: Windows only honors an
; unpackaged app's toast identity when a shortcut stamps it. Must match
; `core::aumid::AUMID` (src/core/aumid.rs), which at startup stamps the
; per-user shortcut below if some older installer left it unstamped, and
; writes one from scratch for the portable zip. It deliberately leaves an
; all-users install alone — it cannot write {commonprograms} unelevated, and a
; per-user twin would both duplicate the Start Menu entry and outlive this
; uninstaller — so an elevated install depends on the stamp right here.
; Keep the activator CLSID in sync with desktop_notification/windows.rs.
#define ToastActivator "E86B3F01-530C-4B00-90B8-41F99B69E6E7"
[Icons]
Name: "{autoprograms}\Lyrel Next"; Filename: "{app}\lyrel-app.exe"; AppUserModelID: "io.github.dlivxpr.lyrel.next"; AppUserModelToastActivatorCLSID: "{#ToastActivator}"
Name: "{autodesktop}\Lyrel Next"; Filename: "{app}\lyrel-app.exe"; Tasks: desktopicon; AppUserModelID: "io.github.dlivxpr.lyrel.next"; AppUserModelToastActivatorCLSID: "{#ToastActivator}"

[Registry]
Root: HKA; Subkey: "Software\Classes\CLSID\{{{#ToastActivator}}"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\CLSID\{{{#ToastActivator}}\LocalServer32"; ValueType: string; ValueData: """{app}\lyrel-app.exe"""; Flags: uninsdeletekey

[Run]
; Retire old files only after Setup has installed the new runtime and binaries.
Filename: "{app}\lyrel-app.exe"; Parameters: "--retire-conpty"; Flags: runhidden waituntilterminated
; The registry shape lives in core::explorer_context_menu, not here: the app
; reads those same keys to decide whether an existing registration still points
; at this install, and two hand-kept copies of the layout would drift. Runs
; before the launch entry below so a first start already sees the final state.
; skipifsilent because a silent run *is* the elevated in-place update (#504):
; launching the app there would run it elevated, and under over-the-shoulder
; elevation the menu would land in the administrator's hive, not the user's.
; Skipping loses nothing: an upgrade keeps the install path, so the HKCU keys
; a ticked first install wrote still point at the right executable.
Filename: "{app}\lyrel-app.exe"; Parameters: "--register-explorer-menu"; Tasks: explorermenu; Flags: runhidden waituntilterminated skipifsilent; Check: UsesExistingIdentity
Filename: "{app}\lyrel-app.exe"; Description: "{cm:LaunchProgram,lyrel}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Stop the daemon before the uninstaller deletes lyrel-app.exe — the running daemon
; is the locked image of that file, so removing it fails otherwise. Naming {app}
; widens the stop the same way PrepareToInstall's does: ConPTY hosts orphaned by
; a daemon that never got to shut down keep the installed images open, and their
; DeleteFile fails an uninstall exactly as it fails an upgrade. (The stop excludes
; the calling process itself, so the binary running this step is safe.) This runs
; at the start of uninstallation, before any files are removed. The installed
; binary is this version, which understands the flags; runhidden suppresses any
; flash and the call returns without opening a window. RunOnceId keys the entry
; so a repeated uninstall doesn't run it twice.
Filename: "{app}\lyrel-app.exe"; Parameters: "--stop-daemon --update-install-dir ""{app}"""; Flags: runhidden waituntilterminated; RunOnceId: "StopDaemon"
; Unconditional, and deliberately not gated on the task: an install that had the
; menu registered and was later upgraded without the box ticked still holds the
; keys, and verbs pointing at a deleted exe are worse than a no-op. Removing keys
; that were never written succeeds silently.
Filename: "{app}\lyrel-app.exe"; Parameters: "--unregister-explorer-menu"; Flags: runhidden waituntilterminated; RunOnceId: "UnregisterExplorerMenu"; Check: InstalledWithExistingIdentity

[UninstallDelete]
Type: files; Name: "{app}\.lyrel-side-by-side"

[Code]
var
  ReuseConpty: Boolean;

function SideBySide(): Boolean;
begin
  Result := ExpandConstant('{param:SIDE-BY-SIDE|0}') = '1';
end;

function UsesExistingIdentity(): Boolean;
begin
  Result := not SideBySide();
end;

function InstalledWithExistingIdentity(): Boolean;
begin
  Result := not FileExists(ExpandConstant('{app}\.lyrel-side-by-side'));
end;

function InstallIdentity(Param: String): String;
begin
  if SideBySide() then
    Result := '{9AD2869D-01BD-46A3-B607-4038FDEAF912}'
  else
    Result := '{E57DD2B4-E65D-4F13-9E2E-8D929125780A}';
end;

function InstallName(Param: String): String;
begin
  if SideBySide() then Result := 'Lyrel Next' else Result := 'lyrel';
end;

function InstallDirectoryName(Param: String): String;
begin
  if SideBySide() then Result := 'lyrel-next' else Result := 'lyrel';
end;

procedure InitializeWizard();
begin
  if SideBySide() then
    WizardForm.WelcomeLabel2.Caption := 'Side-by-side install. Choose a separate folder. Your existing Lyrel installation and its running terminals stay available. In Lyrel Next, open Legacy sessions to find a surviving terminal.'
  else
    WizardForm.WelcomeLabel2.Caption := 'Installing over Lyrel stops its background service and ends running terminal processes. To keep them running, cancel and rerun setup with /SIDE-BY-SIDE=1 or extract the portable ZIP to a separate folder.';
  Log(WizardForm.WelcomeLabel2.Caption);
end;

function NextButtonClick(PageID: Integer): Boolean;
begin
  Result := True;
  if (PageID = wpReady) and UsesExistingIdentity() and
     FileExists(ExpandConstant('{app}\lyrel-app.exe')) and not WizardSilent() then
    Result := SuppressibleMsgBox('Replace this Lyrel installation and end its running terminals?', mbConfirmation, MB_YESNO, IDNO) = IDYES;
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if (Step = ssPostInstall) and SideBySide() then
    SaveStringToFile(ExpandConstant('{app}\.lyrel-side-by-side'), '', False);
end;

function ShouldInstallConpty(): Boolean;
begin
  Result := not ReuseConpty;
end;

function InstalledConptyMatches(const Dir: String): Boolean;
begin
  try
    Result :=
      (CompareText(GetSHA256OfFile(Dir + '\conpty.dll'), '{#ConptyDllSha256}') = 0) and
      (CompareText(GetSHA256OfFile(Dir + '\OpenConsole.exe'), '{#OpenConsoleSha256}') = 0) and
      (CompareText(GetSHA256OfFile(Dir + '\LICENSE-ConPTY.txt'), '{#ConptyLicenseSha256}') = 0);
  except
    Result := False;
  end;
end;

(* Setup owns target-runtime preflight. The legacy root DLL is never replaced.
  Run the new helper from {tmp} so older installations can migrate. *)
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Dir, RuntimeDir, Args: String;
  ResultCode: Integer;
begin
  Result := '';
  Dir := ExpandConstant('{app}');
  if SideBySide() and FileExists(Dir + '\lyrel-app.exe') and not FileExists(Dir + '\.lyrel-side-by-side') then
  begin
    Result := 'This folder contains a different Lyrel installation. Choose a separate folder for Lyrel Next.';
    exit;
  end;
  if UsesExistingIdentity() and FileExists(Dir + '\.lyrel-side-by-side') then
  begin
    Result := 'This folder belongs to the side-by-side installation. Run setup with /SIDE-BY-SIDE=1 to update it.';
    exit;
  end;
  if not FileExists(Dir + '\lyrel-app.exe') then
    exit;
  RuntimeDir := Dir + '\conpty\{#ConptyVersion}';
  ReuseConpty := InstalledConptyMatches(RuntimeDir);
  if ReuseConpty then
    Log('Reusing the verified ConPTY runtime at ' + RuntimeDir)
  else if DirExists(RuntimeDir) or FileExists(RuntimeDir) then
  begin
    Result := 'The ConPTY runtime at "' + RuntimeDir + '" is incomplete or damaged. Close Lyrel and remove this version directory before retrying.';
    exit;
  end;
  Args := '--stop-daemon --leave-legacy-conpty --update-install-dir "' + Dir + '"';
  Log('Starting installation replacement preflight: ' + Args);
  ExtractTemporaryFile('lyrel-app.exe');
  if not Exec(ExpandConstant('{tmp}\lyrel-app.exe'), Args, '',
              SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    Result := 'Could not prepare the lyrel installation for replacement. Close applications using files in "' + Dir + '" and try again.';
end;

(* Take {app} back out of the user's PATH.

  `core::cli_install` puts it there at first launch rather than the installer
  doing it, because the portable zip has no installer — but that leaves nobody
  to undo it, and an uninstall that permanently grows the user's PATH by one
  dead entry is not an uninstall. So the removal lives here, on the one install
  shape that has an uninstaller at all. (Unix has no equivalent hook: deleting
  the .app or the tarball leaves the symlink behind for the user to remove.)

  HKCU even for an all-users install: cli_install only ever writes the user
  hive, so that is the only place an entry can be. On a machine where several
  users ran lyrel, this clears the one uninstalling — the others keep a dead
  entry, which is the price of not needing elevation to install in the first
  place.

  Entries are compared case-insensitively and ignoring a trailing backslash,
  and every other entry is written back verbatim: this is somebody's PATH, and
  we are here to remove one thing from it, not to tidy it. No
  WM_SETTINGCHANGE broadcast — the entry now names a deleted directory, so
  nothing is waiting on the news, and it is gone from new shells at next
  sign-in regardless. *)
procedure RemoveAppDirFromUserPath();
var
  Existing, Rebuilt, Raw, Entry, Target: String;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Existing) then
    exit;

  Target := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  Rebuilt := '';
  (* The trailing ';' makes the last entry look like every other one. *)
  Existing := Existing + ';';
  repeat
    P := Pos(';', Existing);
    Raw := Copy(Existing, 1, P - 1);
    Existing := Copy(Existing, P + 1, Length(Existing));
    Entry := Trim(Raw);
    if (Entry <> '') and
       (CompareText(RemoveBackslashUnlessRoot(Entry), Target) <> 0) then
    begin
      if Rebuilt <> '' then
        Rebuilt := Rebuilt + ';';
      Rebuilt := Rebuilt + Raw;
    end;
  until Existing = '';

  if Rebuilt = '' then
    RegDeleteValue(HKEY_CURRENT_USER, 'Environment', 'Path')
  (* Inno cannot read a value's type back, so infer it: a PATH holding a '%' is
     one that has to stay expandable, and rewriting it as REG_SZ would freeze
     every other entry's variable at today's value. *)
  else if Pos('%', Rebuilt) > 0 then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Rebuilt)
  else
    RegWriteStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Rebuilt);
end;

(* Remove the optional Explorer verbs if this user enabled them in Settings.

  The application owns only the final `lyrel` subkeys. Deleting those trees
  removes their command children without touching another application's verb
  or a shared `shell` parent. Missing keys are the normal default and make both
  calls harmless no-ops. This cleanup is uninstall-only: upgrades keep the
  user's explicit registration, and the next app launch reports "Needs update"
  if an install path ever changes. *)
procedure RemoveExplorerContextMenu();
begin
  RegDeleteKeyIncludingSubkeys(
    HKEY_CURRENT_USER, 'Software\Classes\Directory\shell\lyrel');
  RegDeleteKeyIncludingSubkeys(
    HKEY_CURRENT_USER, 'Software\Classes\Directory\Background\shell\lyrel');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveAppDirFromUserPath();
    if InstalledWithExistingIdentity() then RemoveExplorerContextMenu();
  end;
end;
