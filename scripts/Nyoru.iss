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
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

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

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if InUse('Nyoru Desktop.exe') or InUse('nyoru-worker.exe') or
     InUse('nyorud.exe') or InUse('nyoru.exe') then
    Result := '安装目录中的程序仍在使用或无法写入。请先保存工作，退出 Nyoru 并停止后台，或重启 Windows 后再安装。';
end;
