#requires -Version 7.2
[CmdletBinding()]
param([string]$OutDir, [switch]$VerifyOnly, [switch]$Installer)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw '此桌面包面向 Windows x64。'
}
$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
$client = Get-Content -Raw -LiteralPath (Join-Path $root 'apps/client/nsh.json') | ConvertFrom-Json
$base = "Nyoru-$($client.version)-windows-x64-nsh"
$release = if ($OutDir) { [IO.Path]::GetFullPath($OutDir) } else { Join-Path $root 'release' }
$target = Join-Path $root 'target/nsh-build'
$bin = Join-Path $target 'release'
$nsh = Get-Command nsh -ErrorAction SilentlyContinue
$tool = if ($nsh) { $nsh.Source } else { Join-Path $env:LOCALAPPDATA 'nsh/bin/nsh.exe' }
if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw '未找到 NSH，请安装 nsh 0.10.1 或兼容版。' }
if ($Installer) {
    $compiler = @(
        Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
        Join-Path $root 'target/inno-setup/ISCC.exe'
        Join-Path $env:LOCALAPPDATA 'Programs/Inno Setup 6/ISCC.exe'
        Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'
    ) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$compiler) { throw '未找到 ISCC.exe，请安装 Inno Setup 6 或将编译器加入 PATH。' }
}
Push-Location $root
try {
    $name = $base
    $suffix = 1
    while ((Test-Path -LiteralPath (Join-Path $release $name)) -or
           (Test-Path -LiteralPath (Join-Path $release "$name.zip")) -or
           ($Installer -and (Test-Path -LiteralPath (Join-Path $release "$name-setup.exe")))) {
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
    Copy-Item -LiteralPath 'apps/client/PORTABLE.md' -Destination (Join-Path $app '使用说明.md')
    $null = [IO.Directory]::CreateDirectory($release)
    # Copy only the fresh app tree, never the temporary NSH zip or installer script.
    Copy-Item -LiteralPath $app -Destination $directory -Recurse
    [IO.Compression.ZipFile]::CreateFromDirectory($directory, "$directory.zip", [IO.Compression.CompressionLevel]::Optimal, $true)
    & ./tests/desktop/native-package.ps1 -PackageDir $directory -VerifyOnly:$VerifyOnly
    $artifacts = @("$directory.zip")
    if ($Installer) {
        & $compiler /Qp "/DPackageDir=$app" "/DAppVersion=$($client.version)" "/DAppId=$($client.id)" `
            "/O$release" "/F$name-setup" (Join-Path $PSScriptRoot 'Nyoru.iss')
        if ($LASTEXITCODE) { throw '生成 Windows 安装包失败。' }
        $artifacts += "$directory-setup.exe"
    }
    foreach ($artifact in $artifacts) {
        $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash
        $filename = [IO.Path]::GetFileName($artifact)
        [IO.File]::WriteAllText("$artifact.sha256", "$hash  $filename" + [Environment]::NewLine)
        Write-Output $artifact
        Write-Output "SHA-256 $hash"
    }
} finally { Pop-Location }
