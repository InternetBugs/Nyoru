#requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$PackageDir, [switch]$VerifyOnly)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$package = Get-Item -LiteralPath $PackageDir
$dir = $package.FullName
$zip = [IO.Compression.ZipFile]::OpenRead("$dir.zip")
try {
    foreach ($path in 'Nyoru Desktop.exe','nyoru.exe','nyoru-worker.exe','nyorud.exe','nsh/app.json','nsh/bundle.nshc','nsh/icon.ico','使用说明.md') {
        if (!$zip.GetEntry($package.Name + '/' + $path)) { throw "缺少包文件 $path" }
    }
    foreach ($entry in $zip.Entries) {
        if (!$entry.Name) { continue }
        if ($entry.Name -match '(?i)webview2|\.sqlite|\.token$|\.key$|index\.html|\.pdb$|\.(cmd|ps1|bat)$') { throw '发现不应分发的文件。' }
        $source = $entry.Open()
        try { $expected = (Get-FileHash -InputStream $source -Algorithm SHA256).Hash }
        finally { $source.Dispose() }
        $path = Join-Path $package.Parent.FullName $entry.FullName
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) { throw '文件与归档内容不符。' }
    }
} finally { $zip.Dispose() }
$main = Join-Path $dir 'Nyoru Desktop.exe'
$stream = [IO.File]::OpenRead($main)
try {
    $reader = [System.Reflection.PortableExecutable.PEReader]::new($stream)
    try {
        $headers = $reader.PEHeaders
        if ($headers.CoffHeader.Machine -ne 'Amd64' -or $headers.PEHeader.Subsystem -ne 'WindowsGui') { throw '需要 Windows x64 图形程序。' }
    } finally { $reader.Dispose() }
} finally { $stream.Dispose() }
Write-Output 'PASS  NSH Windows x64 package, native assets and ZIP hashes'
if ($VerifyOnly) { return }

# Process.MainWindowHandle only enumerates visible windows. The smoke hosts
# start hidden, so find their top-level HWND by PID and exact app title.
if (!('NyoruNativeWindows' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class NyoruNativeWindows {
    private delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc cb, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int length);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr wparam, IntPtr lparam);
    public static IntPtr Find(int pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((handle, param) => {
            uint owner;
            GetWindowThreadProcessId(handle, out owner);
            if (owner != pid) return true;
            var title = new StringBuilder(160);
            GetWindowText(handle, title, title.Capacity);
            if (title.ToString() != "Nyoru") return true;
            found = handle;
            return false;
        }, IntPtr.Zero);
        return found;
    }
    public static bool Close(int pid) {
        var handle = Find(pid);
        return handle != IntPtr.Zero && PostMessage(handle, 0x0010, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ('nyoru-nsh-check-' + [guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($sandbox)
$homeDir = Join-Path $sandbox 'Nyoru/personal'
function New-NativeProcessInfo([string]$Name) {
    $info = [Diagnostics.ProcessStartInfo]::new((Join-Path $dir $Name))
    $info.WorkingDirectory = $sandbox
    $info.CreateNoWindow = $true
    $info.WindowStyle = 'Hidden'
    $info.UseShellExecute = $false
    $info.Environment.Clear()
    foreach ($key in 'SYSTEMROOT','WINDIR','ComSpec','PATH','ProgramFiles','ProgramFiles(x86)','ProgramData','SystemDrive','SystemRoot') {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($value) { $info.Environment[$key] = $value }
    }
    foreach ($key in 'LOCALAPPDATA','APPDATA','USERPROFILE','HOME','TEMP','TMP') { $info.Environment[$key] = $sandbox }
    if ($Name -ne 'Nyoru Desktop.exe') { $info.Environment['NYORU_HOME'] = $homeDir }
    return $info
}
function Invoke-NativeCheck([hashtable]$Request) {
    $info = New-NativeProcessInfo 'nyoru.exe'
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.RedirectStandardInput = $true
    $info.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    if ($Request.op -in 'add_host','open','close','shutdown') { $Request.request_id = [guid]::NewGuid().ToString('N') }
    $info.ArgumentList.Add('rpc')
    $info.ArgumentList.Add('--stdin')
    $child = [Diagnostics.Process]::Start($info)
    try {
        $out = $child.StandardOutput.ReadToEndAsync()
        $null = $child.StandardError.ReadToEndAsync()
        $child.StandardInput.Write(($Request | ConvertTo-Json -Compress -Depth 6))
        $child.StandardInput.Close()
        if (!$child.WaitForExit(12000)) { $child.Kill(); throw 'CLI 连接超时。' }
        if ($child.ExitCode) { return $null }
        return ($out.GetAwaiter().GetResult() | ConvertFrom-Json).data
    } finally { $child.Dispose() }
}
$windows = @()
$fixture = $null
$pty = $null
$ready = $false
try {
    # Concurrent launches must coordinate the same pair of services.
    foreach ($index in 1..2) { $windows += [Diagnostics.Process]::Start((New-NativeProcessInfo 'Nyoru Desktop.exe')) }
    foreach ($attempt in 1..100) {
        Start-Sleep -Milliseconds 180
        $windows | ForEach-Object { $_.Refresh(); if ($_.HasExited) { throw 'NSH 窗口提前退出。' } }
        if (!(Test-Path -LiteralPath (Join-Path $homeDir 'daemon.lock'))) { continue }
        if ([NyoruNativeWindows]::Find($windows[0].Id) -ne [IntPtr]::Zero -and [NyoruNativeWindows]::Find($windows[1].Id) -ne [IntPtr]::Zero) {
            $me = Invoke-NativeCheck @{op='whoami'}
            if ($me -and $me.local -and $me.owner) { $ready=$true; break }
        }
    }
    if (!$ready) { throw '独立后台或 NSH 窗口未就绪。' }
    $python = if ($env:NYORU_TEST_PYTHON) { $env:NYORU_TEST_PYTHON } else { Join-Path $PSScriptRoot '../../target/ssh-fixture-venv/Scripts/python.exe' }
    if (!(Test-Path -LiteralPath $python -PathType Leaf)) { throw '缺少 SSH 验收夹具，请按 tests/fixtures/README.md 准备或设置 NYORU_TEST_PYTHON。' }
    $readyPath = Join-Path $sandbox 'fixture.json'
    $start = New-NativeProcessInfo 'fixture'
    $start.FileName = (Resolve-Path -LiteralPath $python).Path
    $start.RedirectStandardInput = $true
    foreach ($arg in '-I','-B',(Join-Path $PSScriptRoot '../fixtures/ssh_server.py'),'--ready-file',$readyPath,'--exit-on-stdin-close') { $start.ArgumentList.Add($arg) }
    $fixture = [Diagnostics.Process]::Start($start)
    foreach ($attempt in 1..100) {
        if ($fixture.HasExited) { throw 'SSH 验收服务启动失败。' }
        if (Test-Path -LiteralPath $readyPath) { break }
        Start-Sleep -Milliseconds 100
    }
    $server = Get-Content -Raw -LiteralPath $readyPath | ConvertFrom-Json
    if ($server.host -ne '127.0.0.1') { throw '验收仅允许本机回环 SSH。' }
    $endpoint = @{host=$server.host; port=$server.port}
    $pin = Invoke-NativeCheck (@{op='probe'} + $endpoint)
    if (!$pin -or $pin.fingerprint -cne $server.host_fingerprint) { throw 'SSH 测试指纹不匹配。' }
    $profile = Invoke-NativeCheck (@{op='add_host'; name='test'; username=$server.username; fingerprint=$pin.fingerprint;
        auth=@{kind='key'; pem=$server.client_private_key}} + $endpoint)
    $pty = Invoke-NativeCheck @{op='open';host_id=$profile.id}
    if (!$pty -or $pty.kind -ne 'ssh') { throw '隔离 SSH 连接失败。' }
    foreach ($window in $windows) {
        $window.Refresh()
        if (![NyoruNativeWindows]::Close($window.Id)) { throw "无法请求关闭窗口 $($window.Id)。" }
        if (!$window.WaitForExit(10000)) { throw "窗口 $($window.Id) 未响应关闭请求。" }
    }
    $list = @(Invoke-NativeCheck @{op='sessions'})
    if ($list.Count -ne 1 -or $list[0].session_id -ne $pty.session_id -or $list[0].status -ne 'live') { throw '关闭窗口后原会话已丢失。' }
    $frame = Invoke-NativeCheck @{op='observe';session_id=$pty.session_id}
    if (!$frame -or $frame.screen -notmatch 'PROMPT 1') { throw '关闭窗口后 SSH 画面缺失。' }
    Write-Output 'PASS  Concurrent native windows, default personal home and live SSH after both windows exit'
} finally {
    foreach ($window in $windows) {
        if (!$window.HasExited) { $window.Kill(); [void]$window.WaitForExit(3000) }
        $window.Dispose()
    }
    if ($pty) { $null = Invoke-NativeCheck @{op='close'; session_id=$pty.session_id; epoch=$pty.epoch} }
    if ($fixture) {
        $fixture.StandardInput.Close()
        if (!$fixture.WaitForExit(5000)) { $fixture.Kill(); [void]$fixture.WaitForExit(3000) }
        $fixture.Dispose()
    }
    if (Test-Path -LiteralPath (Join-Path $homeDir 'daemon.lock')) {
        $reply = Invoke-NativeCheck @{op='shutdown'}
        if (!$reply -or !$reply.stopping) { throw '测试后台未确认退出。' }
    }
    $resolved = (Resolve-Path -LiteralPath $sandbox).Path
    $prefix = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'nyoru-nsh-check-')
    if ($resolved -eq $sandbox -and $resolved.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        foreach ($attempt in 1..30) {
            try { Remove-Item -LiteralPath $resolved -Recurse -Force -ErrorAction Stop; break }
            catch { if ($attempt -eq 30) { throw }; Start-Sleep -Milliseconds 200 }
        }
    }
}
