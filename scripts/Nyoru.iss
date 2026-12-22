[Setup]
AppId={#AppId}
AppName=Nyoru
AppVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Nyoru
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DisableDirPage=yes
DisableProgramGroupPage=yes
WizardStyle=modern
SetupIconFile={#PackageDir}\nsh\icon.ico
UninstallDisplayIcon={app}\Nyoru Desktop.exe
UninstallDisplayName=Nyoru
Compression=lzma2
SolidCompression=yes
CloseApplications=no
RestartApplications=no
SetupMutex={#AppId}.setup

[Files]
Source: "NyoruClose.ps1"; Flags: dontcopy
Source: "NyoruNativeWindows.cs"; Flags: dontcopy
Source: "{#PackageDir}\nyoru.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\*"; Excludes: "\nyoru.exe"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\Nyoru"; Filename: "{app}\Nyoru Desktop.exe"; WorkingDir: "{app}"; AppUserModelID: "{#AppId}"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\Nyoru.exe"; ValueType: string; ValueData: "{app}\Nyoru Desktop.exe"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Run]
Filename: "{app}\Nyoru Desktop.exe"; WorkingDir: "{app}"; Description: "打开 Nyoru"; Flags: postinstall nowait skipifsilent

[Messages]
SetupWindowTitle=安装 %1
WizardReady=准备安装
ReadyLabel1=即将为当前 Windows 用户安装 [name]。
ReadyLabel2b=点击“安装”继续。安装后，按 Win 键搜索 Nyoru 即可打开。
ButtonInstall=安装(&I)
ButtonCancel=取消(&C)
ButtonFinish=完成(&F)
WizardPreparing=正在准备安装
WizardInstalling=正在安装
InstallingLabel=正在安装 [name]，请稍候。
StatusCreateDirs=正在创建目录…
StatusExtractFiles=正在解压文件…
StatusCreateIcons=正在添加开始菜单快捷方式…
StatusCreateRegistryEntries=正在注册应用…
StatusSavingUninstall=正在保存卸载信息…
FinishedHeadingLabel=[name] 已安装
FinishedLabel=按 Win 键搜索 Nyoru，或按 Win + R 输入 nyoru 即可打开。
ClickFinish=点击“完成”退出安装程序。
UninstallAppFullTitle=卸载 %1
ConfirmUninstall=确定卸载 %1 吗？个人主机库和设备身份会保留。
WizardUninstalling=正在卸载
StatusUninstalling=正在卸载 %1…
UninstalledAll=已卸载 %1。

[Code]
function InUse(const Name: String): Boolean;
var
  Path: String;
  Probe: TFileStream;
begin
  Result := False;
  Path := ExpandConstant('{app}\') + Name;
  if not FileExists(Path) then Exit;
  try
    Probe := TFileStream.Create(Path, fmOpenReadWrite or fmShareDenyNone);
    Probe.Free;
  except
    Result := True;
  end;
end;

function InstallationBusy: Boolean;
begin
  Result := InUse('Nyoru Desktop.exe') or InUse('nyoru-worker.exe') or
            InUse('nyorud.exe') or InUse('nyoru.exe');
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  ExitCode: Integer;
  Params: String;
begin
  Result := True;
  if WizardSilent or (CurPageID <> wpReady) then Exit;
  if not InstallationBusy then Exit;

  Result := False;
  { The first command link receives keyboard focus. Enter must preserve sessions. }
  if TaskDialogMsgBox('Nyoru 正在运行',
      '更新需要退出此安装目录中的 Nyoru 窗口、命令行和后台服务。' + #13#10#13#10 +
      '本机后台的 SSH 会话会断开，文件传输和端口转发也会中断。请先保存工作。',
      mbConfirmation, MB_YESNO, ['保留会话，稍后安装', '关闭会话并继续安装'], 0) <> IDNO then Exit;

  if not FileExists(ExpandConstant('{tmp}\NyoruClose.ps1')) then
    ExtractTemporaryFile('NyoruClose.ps1');
  if not FileExists(ExpandConstant('{tmp}\NyoruNativeWindows.cs')) then
    ExtractTemporaryFile('NyoruNativeWindows.cs');
  if not FileExists(ExpandConstant('{tmp}\nyoru.exe')) then
    ExtractTemporaryFile('nyoru.exe');
  Params := '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "' +
            ExpandConstant('{tmp}\NyoruClose.ps1') + '" -AppDir "' + ExpandConstant('{app}') + '"';
  WizardForm.NextButton.Enabled := False;
  WizardForm.NextButton.Caption := '正在关闭…';
  try
    if Exec(ExpandConstant('{sysnative}\WindowsPowerShell\v1.0\powershell.exe'),
        Params, ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) then
      Result := (ExitCode = 0) and not InstallationBusy;
  finally
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
    WizardForm.NextButton.Enabled := True;
  end;
  if not Result then
  begin
    Log(Format('Nyoru shutdown failed (%d)', [ExitCode]));
    MsgBox('安装文件仍被占用或无法写入。请检查剩余会话和后台进程，退出后再点「安装」。',
           mbError, MB_OK);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if InstallationBusy then
    Result := '安装目录中的程序仍在使用或无法写入。请退出 Nyoru 后重试。';
end;
