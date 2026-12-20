param(
  [switch]$BuildOnly
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

$nsh = Get-Command nsh -ErrorAction SilentlyContinue
if ($nsh) {
  $nshPath = $nsh.Source
} else {
  $nshPath = Join-Path $env:LOCALAPPDATA 'nsh\bin\nsh.exe'
}
if (-not (Test-Path $nshPath)) {
  throw '未找到 NSH。请先执行 irm https://nsh.dev/install.ps1 | iex，或把 nsh 加入 PATH。'
}

Push-Location $root
try {
  $env:CARGO_TARGET_DIR = Join-Path $root 'target\nsh-debug'
  rustup run stable cargo build --locked -p nyoru-worker -p nyorud -p nyoru | Out-Host
  $env:NYORU_HOME = Join-Path $root '.nyoru-dev\desktop-nsh'
  $env:NYORU_SERVICE_DIR = Join-Path $env:CARGO_TARGET_DIR 'debug'
  Remove-Item Env:NYORU_TOKEN -ErrorAction SilentlyContinue
  if ($BuildOnly) {
    & $nshPath build apps/client
    $code = $LASTEXITCODE
  } else {
    & $nshPath run apps/client --target windows --port 8791
    $code = $LASTEXITCODE
  }
} finally {
  Pop-Location
}
exit $code
