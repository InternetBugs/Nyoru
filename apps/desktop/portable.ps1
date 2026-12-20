<#
.SYNOPSIS
在仓库 release 下生成 Nyoru Windows x64 便携目录和同名 ZIP。
.DESCRIPTION
默认依次运行 pnpm build:web、根工作区的三个程序构建、独立桌面构建。
需要 Rust stable MSVC、Windows SDK 和项目依赖。版本来自 tauri.conf.json。
首次输出 Nyoru-<version>-windows-x64，目录或 ZIP 已存在时追加 -2、-3 等序号。
.PARAMETER BackendDir
使用已有的 nyoru-worker.exe、nyorud.exe、nyoru.exe 和 apps/web/dist，只重建桌面。
.EXAMPLE
$build = ./apps/desktop/portable.ps1
./tests/desktop/smoke.ps1 -PackageDir $build.Directory -VerifyOnly
.EXAMPLE
$build = ./apps/desktop/portable.ps1 -BackendDir ./target/release
$build.Archive
#>
#requires -Version 7.2

[CmdletBinding()]
param([ValidateNotNullOrEmpty()][string]$BackendDir)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw '请在 Windows x64 上构建便携包。' }
if ($env:TAURI_CONFIG) { throw '请先清除当前终端的 TAURI_CONFIG，避免嵌入测试页面。' }

$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '../..')).FullName
$config = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'tauri.conf.json') -Raw -Encoding utf8 | ConvertFrom-Json
$version = $config.version
if ($version -notmatch '^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]+)?$') { throw '请检查 tauri.conf.json 的版本号。' }
$baseName = "Nyoru-$version-windows-x64"
$target = Join-Path $root 'target'
$desktopTarget = Join-Path $PSScriptRoot 'target'
$release = Join-Path $root 'release'
$desktopName = 'Nyoru Desktop.exe'
$backends = 'nyoru-worker.exe', 'nyorud.exe', 'nyoru.exe'

function Assert-NyoruBinary([string]$Path, [string]$Subsystem) {
    if (-not [IO.File]::Exists($Path)) { throw "缺少文件 $Path" }
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [System.Reflection.PortableExecutable.PEReader]::new($stream)
        try {
            $headers = $reader.PEHeaders
            if (-not $headers.IsExe -or $headers.IsDll -or $headers.CoffHeader.Machine -ne 'Amd64' -or
                $headers.PEHeader.Subsystem -ne $Subsystem -or $headers.PEHeader.AddressOfEntryPoint -eq 0) {
                throw "需要 Windows x64 $Subsystem 程序，实际文件为 $Path"
            }
            foreach ($section in $headers.SectionHeaders) {
                if ($section.PointerToRawData + $section.SizeOfRawData -gt $stream.Length) {
                    throw "程序文件不完整 $Path"
                }
            }
        } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}

# Resolve caller-relative paths before changing to the workspace for pnpm and Cargo.
if ($BackendDir) { $BackendDir = (Get-Item -LiteralPath $BackendDir).FullName }
Push-Location -LiteralPath $root
try {
    if (-not $BackendDir) {
        pnpm build:web | Out-Host
        if ($LASTEXITCODE -ne 0) { throw '前端构建失败。' }
    }
    $index = Join-Path $root 'apps/web/dist/index.html'
    if (-not [IO.File]::Exists($index) -or (Get-Item -LiteralPath $index).Length -eq 0) {
        throw '缺少 apps/web/dist/index.html，请先运行 pnpm build:web。'
    }
    if (-not $BackendDir) {
        rustup run stable cargo build --locked --release --target-dir $target -p nyoru-worker -p nyorud -p nyoru | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'Worker、Daemon 或 CLI 构建失败。' }
        $BackendDir = Join-Path $target 'release'
    }
    foreach ($name in $backends) { Assert-NyoruBinary (Join-Path $BackendDir $name) WindowsCui }

    $manifest = Join-Path $PSScriptRoot 'Cargo.toml'
    rustup run stable cargo build --locked --release --manifest-path $manifest --target-dir $desktopTarget | Out-Host
    if ($LASTEXITCODE -ne 0) { throw '桌面程序构建失败。' }
    $desktop = Join-Path $desktopTarget 'release/nyoru-desktop.exe'
    Assert-NyoruBinary $desktop WindowsGui
} finally { Pop-Location }

# Choose a fresh name for the directory and its matching ZIP.
[void][IO.Directory]::CreateDirectory($release)
$name = $baseName
for ($i = 2; (Test-Path -LiteralPath (Join-Path $release $name)) -or (Test-Path -LiteralPath (Join-Path $release "$name.zip")); $i++) {
    $name = "$baseName-$i"
}
$folder = Join-Path $release $name
$stage = Join-Path $release ('.stage-' + [guid]::NewGuid().ToString('N'))
$payload = Join-Path $stage $name
$zip = Join-Path $stage "$name.zip"
[void][IO.Directory]::CreateDirectory($payload)
try {
    [IO.File]::Copy($desktop, (Join-Path $payload $desktopName))
    foreach ($item in $backends) {
        [IO.File]::Copy((Join-Path $BackendDir $item), (Join-Path $payload $item))
    }
    $demo = '@echo off', 'setlocal DisableDelayedExpansion', 'start "" "%~dp0Nyoru Desktop.exe" --demo'
    [IO.File]::WriteAllLines((Join-Path $payload 'Demo.cmd'), $demo, [Text.Encoding]::ASCII)
    $personal = '@echo off', 'setlocal DisableDelayedExpansion', 'if not defined LOCALAPPDATA exit /b 1',
        'set "NYORU_HOME=%LOCALAPPDATA%\Nyoru\personal"', 'start "" "%~dp0Nyoru Desktop.exe"'
    [IO.File]::WriteAllLines((Join-Path $payload 'Personal.cmd'), $personal, [Text.Encoding]::ASCII)
    $instructions = @"
Nyoru $version  Windows x64 技术原型

请完整解压，保留四个 EXE 在同一目录。系统需要 WebView2 Runtime。
双击 Personal.cmd 打开独立自用工作区，数据保存在 %LOCALAPPDATA%\Nyoru\personal。
首次进入时主机列表为空。以后使用同一个入口，开发预览的连接和配置不会自动迁入。
双击 Demo.cmd 体验隔离演示，使用虚构主机，不会登录真实 SSH。
双击 Nyoru Desktop.exe 打开普通工作区。nyoru.exe 是命令行工具。

桌面会启动 nyoru-worker.exe 和 nyorud.exe。关闭窗口后后台继续运行。
默认数据目录为 %LOCALAPPDATA%\Nyoru\preview，可用 NYORU_HOME 指定私有目录。
演示使用该目录下的 demo 子目录。请勿将数据目录、令牌或数据库发给他人。
"@
    [IO.File]::WriteAllText((Join-Path $payload '使用说明.txt'), $instructions, [Text.UTF8Encoding]::new($true))
    [IO.Compression.ZipFile]::CreateFromDirectory($payload, $zip, [IO.Compression.CompressionLevel]::Optimal, $true)
    # Both moves refuse to replace files if another build published this name meanwhile.
    [IO.Directory]::Move($payload, $folder)
    [IO.File]::Move($zip, "$folder.zip")
} finally {
    $stagingDir = Get-Item -LiteralPath $stage -Force
    if ($stagingDir.Parent.FullName -eq $release -and $stagingDir.Name -match '^\.stage-[0-9a-f]{32}$' -and -not $stagingDir.LinkType) {
        Remove-Item -LiteralPath $stagingDir.FullName -Recurse -Force
    }
}
[pscustomobject]@{ Directory = $folder; Archive = "$folder.zip" }
