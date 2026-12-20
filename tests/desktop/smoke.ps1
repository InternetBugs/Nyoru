<#
.SYNOPSIS
核对本机便携包，并在独立的 NYORU_HOME 中验证普通与演示模式。
.PARAMETER PackageDir
由 portable.ps1 生成的版本目录。同名 ZIP 需与该目录并排放置。
.PARAMETER VerifyOnly
只核对目录、ZIP 和图标资源，不启动程序。
.EXAMPLE
./tests/desktop/smoke.ps1 -PackageDir ./release/Nyoru-0.1.0-windows-x64 -VerifyOnly
.EXAMPLE
./tests/desktop/smoke.ps1 -PackageDir $build.Directory
依次启动并关闭两个桌面窗口，验证后台与演示会话，随后请求本次后台退出。
#>
#requires -Version 7.2

[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDir,
    [switch]$VerifyOnly,
    [ValidateRange(5, 120)][int]$TimeoutSeconds = 35
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw '请在 Windows 上检查便携包。' }
$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '../..')).FullName
$package = Get-Item -LiteralPath $PackageDir
if (-not $package.PSIsContainer) { throw '请指定便携目录。' }
$desktop = 'Nyoru Desktop.exe'
$files = $desktop, 'nyoru-worker.exe', 'nyorud.exe', 'nyoru.exe', 'Demo.cmd', 'Personal.cmd', '使用说明.txt'

function Assert-NyoruPackage {
    $archive = [IO.Path]::TrimEndingDirectorySeparator($package.FullName) + '.zip'
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        if ($zip.Entries.Count -ne $files.Count) { throw 'ZIP 文件数量不符。' }
        foreach ($name in $files) {
            $path = Join-Path $package.FullName $name
            $entry = $zip.GetEntry($package.Name + '/' + $name)
            if (-not $entry -or -not $entry.Length) { throw "ZIP 缺少 $name 或文件为空。" }
            $source = $entry.Open()
            try { $digest = (Get-FileHash -InputStream $source -Algorithm SHA256).Hash }
            finally { $source.Dispose() }
            if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $digest) { throw "ZIP 与目录中的 $name 不一致。" }
        }
        $launcher = [IO.File]::ReadAllText((Join-Path $package.FullName 'Demo.cmd'))
        if (-not $launcher.Contains('"%~dp0Nyoru Desktop.exe" --demo')) { throw 'Demo.cmd 演示启动参数不符。' }
        $personal = [IO.File]::ReadAllText((Join-Path $package.FullName 'Personal.cmd'))
        $personalHome = [IO.Path]::Combine('%LOCALAPPDATA%', 'Nyoru', 'personal')
        if (-not $personal.Contains('set "NYORU_HOME=' + $personalHome + '"') -or
            -not $personal.Contains('start "" "%~dp0Nyoru Desktop.exe"') -or $personal.Contains('--demo')) {
            throw 'Personal.cmd 未指定独立自用工作区。'
        }
    } finally { $zip.Dispose() }

    # Compare a full PNG frame in the PE resource table. A generic Explorer icon cannot pass.
    $ico = [IO.File]::ReadAllBytes((Join-Path $root 'apps/desktop/icons/nyoru.ico'))
    $frame = $null
    for ($i = 0; $i -lt [BitConverter]::ToUInt16($ico, 4); $i++) {
        $offset = 6 + 16 * $i
        if ($ico[$offset] -eq 0 -and $ico[$offset + 1] -eq 0) {
            $size = [BitConverter]::ToInt32($ico, $offset + 8)
            $start = [BitConverter]::ToInt32($ico, $offset + 12)
            $frame = [Text.Encoding]::Latin1.GetString($ico, $start, $size)
            break
        }
    }
    if (-not $frame) { throw 'ICO 中缺少 256 像素图标。' }
    $stream = [IO.File]::OpenRead((Join-Path $package.FullName $desktop))
    try {
        $reader = [System.Reflection.PortableExecutable.PEReader]::new($stream)
        try {
            $headers = $reader.PEHeaders
            if ($headers.CoffHeader.Machine -ne 'Amd64' -or $headers.PEHeader.Subsystem -ne 'WindowsGui') {
                throw '桌面文件应为 Windows x64 图形程序。'
            }
            $table = $headers.PEHeader.ResourceTableDirectory
            $resources = $reader.GetSectionData($table.RelativeVirtualAddress).GetContent(0, $table.Size)
            if (-not [Text.Encoding]::Latin1.GetString([byte[]]$resources).Contains($frame)) {
                throw '桌面图标与当前 nyoru.ico 不一致。请重新构建。'
            }
        } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
    Write-Host '通过  ZIP、四个程序、使用说明和桌面图标'
}

function New-NyoruStartInfo([string]$Exe, [string]$DataDir) {
    $info = [Diagnostics.ProcessStartInfo]::new((Join-Path $package.FullName $Exe))
    $info.WorkingDirectory = $sandbox
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    # Avoid inheriting user credentials, WebView overrides and global Nyoru settings.
    $info.Environment.Clear()
    foreach ($key in 'SystemRoot', 'WINDIR', 'SystemDrive', 'ComSpec', 'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432', 'ProgramData', 'PATH') {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($value) { $info.Environment[$key] = $value }
    }
    foreach ($key in 'TEMP', 'TMP', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'HOME') {
        $info.Environment[$key] = $sandbox
    }
    $info.Environment['NYORU_HOME'] = $DataDir
    return $info
}

function Invoke-NyoruProbe([string]$DataDir, [string]$Operation) {
    $info = New-NyoruStartInfo 'nyoru.exe' $DataDir
    $info.WindowStyle = 'Hidden'
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($DataDir)
    $info.ArgumentList.Add('rpc')
    $payload = @{ op = $Operation }
    if ($Operation -eq 'shutdown') { $payload.request_id = [guid]::NewGuid().ToString('N') }
    $info.ArgumentList.Add(($payload | ConvertTo-Json -Compress))
    $cli = [Diagnostics.Process]::Start($info)
    try {
        $output = $cli.StandardOutput.ReadToEndAsync()
        $null = $cli.StandardError.ReadToEndAsync()
        if (-not $cli.WaitForExit(4000)) {
            $cli.Kill()
            [void]$cli.WaitForExit(2000)
            throw "CLI $Operation 超时。"
        }
        if ($cli.ExitCode -ne 0) { return $null }
        try { $reply = $output.GetAwaiter().GetResult() | ConvertFrom-Json }
        catch { throw "CLI $Operation 未返回有效 JSON。" }
        if ($reply.ok -eq $true) { return $reply }
    } finally { $cli.Dispose() }
}

function Assert-NyoruIdentity($Reply, [bool]$Demo) {
    if (-not $Reply -or $Reply.data.demo -isnot [bool] -or $Reply.data.demo -ne $Demo -or
        $Reply.data.local -ne $true -or $Reply.data.owner -ne $true) {
        throw 'Worker 模式或本地身份不符。'
    }
}

function Test-NyoruServiceOpen([string]$DataDir, [string]$Name) {
    # The protocol Listener owns this file for the lifetime of each local service.
    $path = Join-Path $DataDir "$Name.lock"
    if (-not [IO.File]::Exists($path)) { return $false }
    try {
        $handle = [IO.File]::Open($path, 'Open', 'Read', 'None')
        $handle.Dispose()
        return $false
    } catch [IO.IOException] {
        if (($_.Exception.HResult -band 0xffff) -ne 32) { throw }
        return $true
    }
}

function Test-NyoruMode([bool]$Demo) {
    $mode = if ($Demo) { '演示' } else { '普通' }
    $dataDir = if ($Demo) { Join-Path $baseDir 'demo' } else { $baseDir }
    $info = New-NyoruStartInfo $desktop $baseDir
    if ($Demo) { $info.ArgumentList.Add('--demo') }
    $window = [Diagnostics.Process]::Start($info)
    $windows.Add($window)
    $homes.Add($dataDir)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    do {
        Start-Sleep -Milliseconds 250
        $window.Refresh()
        if ($window.HasExited) { throw "$mode 模式的窗口提前退出。" }
        if ($window.MainWindowHandle -eq [IntPtr]::Zero) { continue }
        $identity = Invoke-NyoruProbe $dataDir 'whoami'
        if (-not $identity) { continue }
        Assert-NyoruIdentity $identity $Demo
        $sessions = Invoke-NyoruProbe $dataDir 'sessions'
        if (-not $sessions) { throw '无法读取终端列表。' }
        if ($Demo) {
            if ($sessions.data.Count -ne 1 -or $sessions.data[0].demo -ne $true -or $sessions.data[0].controller -ne 'muse') {
                throw '演示目录中未找到 Muse 的演示会话。'
            }
        } elseif ($sessions.data.Count -ne 0) { throw '普通目录不为空。' }
        $web = Invoke-NyoruProbe $dataDir 'web_status'
        if (-not $web -or $null -ne $web.data.url) { throw '默认 HTTP 入口应关闭。' }
        if (-not [IO.Directory]::Exists((Join-Path $dataDir 'webview'))) { throw 'WebView2 缓存未隔离。' }
        if (-not $window.CloseMainWindow() -or -not $window.WaitForExit(8000)) { throw '窗口未正常关闭。' }
        Assert-NyoruIdentity (Invoke-NyoruProbe $dataDir 'whoami') $Demo
        foreach ($name in 'worker', 'daemon') {
            if (-not (Test-NyoruServiceOpen $dataDir $name)) { throw "关窗后 $name 已停止。" }
        }
        Write-Host "通过  $mode 模式、会话列表、HTTP 默认关闭和关窗后后台存活"
        return
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "$mode 模式未在 $TimeoutSeconds 秒内就绪。"
}

Assert-NyoruPackage
if ($VerifyOnly) { return }

$target = Join-Path $root 'target'
$sandbox = Join-Path $target ('desktop-smoke-' + [guid]::NewGuid().ToString('N'))
$baseDir = Join-Path $sandbox '隔离 工作区'
$windows = [Collections.Generic.List[Diagnostics.Process]]::new()
$homes = [Collections.Generic.List[string]]::new()
$failure = $null
New-Item -ItemType Directory -Path $sandbox | Out-Null
try {
    Test-NyoruMode $false
    Test-NyoruMode $true
    Assert-NyoruIdentity (Invoke-NyoruProbe $baseDir 'whoami') $false
    Write-Host '通过  两种模式同时在线且相互隔离'
} catch {
    $failure = $_
} finally {
    foreach ($window in $windows) {
        if (-not $window.HasExited) {
            [void]$window.CloseMainWindow()
            if (-not $window.WaitForExit(3000)) { $window.Kill(); [void]$window.WaitForExit(3000) }
        }
        $window.Dispose()
    }
    foreach ($dir in $homes) {
        try {
            if (Test-NyoruServiceOpen $dir 'daemon') {
                $reply = Invoke-NyoruProbe $dir 'shutdown'
                if (-not $reply -or $reply.data.stopping -ne $true) { throw '未收到后台退出确认。' }
            }
        } catch { if (-not $failure) { $failure = $_ } }
    }
    # WebView2 and the two independent services may still be releasing handles.
    $work = Get-Item -LiteralPath $sandbox -Force
    if ($work.Parent.FullName -eq $target -and $work.Name -match '^desktop-smoke-[0-9a-f]{32}$' -and -not $work.LinkType) {
        for ($i = 0; $i -lt 30; $i++) {
            Start-Sleep -Milliseconds 250
            $busy = $homes | Where-Object { (Test-NyoruServiceOpen $_ 'worker') -or (Test-NyoruServiceOpen $_ 'daemon') }
            if ($busy) { continue }
            try { Remove-Item -LiteralPath $work.FullName -Recurse -Force; break }
            catch [System.IO.IOException] { continue }
        }
    }
    if (Test-Path -LiteralPath $sandbox) {
        Write-Warning "保留隔离目录 $sandbox 。请检查本次测试的后台进程。"
        if (-not $failure) { throw '测试后台或临时文件仍在使用。' }
    }
}
if ($failure) { throw $failure }
Write-Host '通过  本次后台及临时目录已清理'
