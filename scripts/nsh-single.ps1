#requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$PackageDir)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$package = Get-Item -LiteralPath $PackageDir
$zip = $package.FullName + '.zip'
$output = $package.FullName + '.exe'
if (Test-Path -LiteralPath $output) { throw "目标文件已存在 $output" }

$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (!(Test-Path -LiteralPath $compiler)) { throw '单文件打包需要 Windows x64 .NET Framework 编译器。' }
& (Join-Path $PSScriptRoot '../tests/desktop/native-package.ps1') -PackageDir $package.FullName -VerifyOnly

$manifest = [IO.Path]::GetTempFileName()
try {
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    $lines = try {
        $package.Name
        (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.Substring(0, 20)
        foreach ($entry in $archive.Entries) {
            if (!$entry.Name) { continue }
            $path = $entry.FullName.Substring($package.Name.Length + 1)
            $stream = $entry.Open()
            try { (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash + '  ' + $path }
            finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
    [IO.File]::WriteAllLines($manifest, [string[]]$lines, [Text.Encoding]::UTF8)
    $icon = Join-Path $package.FullName 'nsh/icon.ico'
    $arguments = @(
        '/nologo', '/target:winexe', '/platform:x64', '/optimize+', '/codepage:65001',
        '/r:System.IO.Compression.dll', '/r:System.IO.Compression.FileSystem.dll', '/r:System.Windows.Forms.dll',
        "/resource:$zip,application", "/resource:$manifest,manifest", "/win32icon:$icon", "/out:$output",
        (Join-Path $PSScriptRoot 'NyoruLauncher.cs')
    )
    & $compiler @arguments
    if ($LASTEXITCODE) { throw '生成单文件 Nyoru 失败。' }
    Write-Output $output
} finally {
    Remove-Item -LiteralPath $manifest -Force
}
