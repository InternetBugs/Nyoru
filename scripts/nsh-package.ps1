#requires -Version 7.2
[CmdletBinding()]
param([string]$OutDir, [switch]$VerifyOnly)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw '此便携包面向 Windows x64。'
}
$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
$version = (Get-Content -Raw -LiteralPath (Join-Path $root 'apps/client/nsh.json') | ConvertFrom-Json).version
$base = "Nyoru-$version-windows-x64-nsh"
$release = if ($OutDir) { [IO.Path]::GetFullPath($OutDir) } else { Join-Path $root 'release' }
$target = Join-Path $root 'target/nsh-build'
$bin = Join-Path $target 'release'
$nsh = Get-Command nsh -ErrorAction SilentlyContinue
$tool = if ($nsh) { $nsh.Source } else { Join-Path $env:LOCALAPPDATA 'nsh/bin/nsh.exe' }
if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw '未找到 NSH，请安装 nsh 0.10.1 或兼容版。' }
Push-Location $root
try {
    $name = $base
    $suffix = 1
    while ((Test-Path -LiteralPath (Join-Path $release $name)) -or (Test-Path -LiteralPath (Join-Path $release ($name + '.zip')))) {
        $suffix++
        $name = "$base-$suffix"
    }
    $directory = Join-Path $release $name
    $staging = Join-Path $target ('stage-' + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $staging
    rustup run stable cargo build --locked --release --target-dir $target -p nyoru -p nyoru-worker -p nyorud
    if ($LASTEXITCODE) { throw '本机服务构建失败。' }
    & $tool package apps/client --target windows --name 'Nyoru Desktop' --icon docs/brand/nyoru-icon.png --out $staging
    if ($LASTEXITCODE) { throw '生成 NSH Windows 程序失败。' }
    $app = Join-Path $staging 'Nyoru Desktop'
    foreach ($exe in 'nyoru.exe', 'nyoru-worker.exe', 'nyorud.exe') {
        Copy-Item -LiteralPath (Join-Path $bin $exe) -Destination $app
    }
    $launch = @'
@echo off
setlocal
set "NYORU_HOME=%LOCALAPPDATA%\Nyoru\personal"
set "NYORU_SERVICE_DIR="
set "NYORU_TOKEN="
start "" "%~dp0Nyoru Desktop.exe"
'@
    [IO.File]::WriteAllText((Join-Path $app 'Personal.cmd'), $launch.ReplaceLineEndings("`r`n"), [Text.Encoding]::ASCII)
    Copy-Item -LiteralPath 'apps/client/PORTABLE.md' -Destination (Join-Path $app '使用说明.md')
    $null = [IO.Directory]::CreateDirectory($release)
    # Copy only the fresh app tree, never the temporary NSH zip or installer script.
    Copy-Item -LiteralPath $app -Destination $directory -Recurse
    [IO.Compression.ZipFile]::CreateFromDirectory($directory, "$directory.zip", [IO.Compression.CompressionLevel]::Optimal, $true)
    & ./tests/desktop/native-package.ps1 -PackageDir $directory -VerifyOnly:$VerifyOnly
    $hash = (Get-FileHash -LiteralPath "$directory.zip" -Algorithm SHA256).Hash
    [IO.File]::WriteAllText("$directory.zip.sha256", "$hash  $name.zip" + [Environment]::NewLine)
    Write-Output "$directory.zip"
    Write-Output "SHA-256 $hash"
} finally { Pop-Location }
