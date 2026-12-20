param(
  [switch]$BuildOnly,
  [switch]$Demo,
  [switch]$TestOnly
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
  Remove-Item Env:NYORU_TOKEN -ErrorAction SilentlyContinue
  $entry = if ($Demo) { 'apps/client/Demo.tsx' } else { 'apps/client/App.tsx' }
  if ($TestOnly) {
    & $nshPath test apps/client
  } elseif ($BuildOnly) {
    & $nshPath build $entry --release -o target/nsh-bytecode
  } else {
    if (!$Demo) {
      $target = Join-Path $root 'target\nsh-debug'
      rustup run stable cargo build --locked --target-dir $target -p nyoru-worker -p nyorud -p nyoru
      if ($LASTEXITCODE) { throw '构建本机服务失败。' }
      $env:NYORU_HOME = Join-Path $root '.nyoru-dev\desktop-nsh'
      $env:NYORU_SERVICE_DIR = Join-Path $target 'debug'
    }
    $port = if ($Demo) { 8792 } else { 8791 }
    & $nshPath run $entry --target windows --port $port
  }
  $code = $LASTEXITCODE
} finally {
  Pop-Location
}
exit $code
