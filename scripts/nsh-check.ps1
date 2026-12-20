$ErrorActionPreference = 'Stop'
$nsh = Get-Command nsh -ErrorAction SilentlyContinue
if ($nsh) {
  $nshPath = $nsh.Source
} elseif ($env:LOCALAPPDATA) {
  $nshPath = Join-Path $env:LOCALAPPDATA 'nsh\bin\nsh.exe'
} else {
  throw '未找到 NSH。请先安装 NSH。'
}
if (-not (Test-Path $nshPath)) {
  throw '未找到 NSH。请先安装 NSH。'
}
& $nshPath check apps/client
exit $LASTEXITCODE
