#requires -Version 5.1
# Run only after the interactive installer has received explicit confirmation.
param([Parameter(Mandatory)][string]$AppDir)

$ErrorActionPreference = 'Stop'
$cli = Join-Path $PSScriptRoot 'nyoru.exe'
Remove-Item Env:NYORU_TOKEN -ErrorAction SilentlyContinue

function Invoke-NyoruRequest([string]$Directory, [hashtable]$Request) {
    $Request.request_id = [guid]::NewGuid().ToString('N')
    $reply = $Request | ConvertTo-Json -Compress | & $cli --data-dir $Directory rpc --stdin | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0 -or !$reply.ok) { throw 'Nyoru request failed' }
    return $reply.data
}

function Stop-NyoruWorkspace([string]$Directory) {
    $sessions = Invoke-NyoruRequest $Directory @{op='sessions'}
    foreach ($session in $sessions) {
        if ($session.status -ne 'live') { continue }
        $epoch = $session.epoch
        if (!$session.can_write) {
            $control = Invoke-NyoruRequest $Directory @{op='takeover'; session_id=$session.session_id; epoch=$epoch}
            $epoch = $control.epoch
        }
        $null = Invoke-NyoruRequest $Directory @{op='close'; session_id=$session.session_id; epoch=$epoch}
    }
    $reply = Invoke-NyoruRequest $Directory @{op='shutdown'}
    if (!$reply.stopping) { throw 'Background services are still busy' }
}

# The desktop launches both services with the same explicit --data-dir. Only
# address a workspace when both executables belong to this installation.
$AppDir = (Get-Item -LiteralPath $AppDir).FullName
$sessionId = [Diagnostics.Process]::GetCurrentProcess().SessionId
$filter = "Name='Nyoru Desktop.exe' OR Name='nyoru-worker.exe' OR Name='nyorud.exe' OR Name='nyoru.exe'"
$targets = foreach ($item in Get-CimInstance Win32_Process -Filter $filter) {
    if ($item.SessionId -ne $sessionId -or $item.ExecutablePath -ne (Join-Path $AppDir $item.Name)) { continue }
    $process = Get-Process -Id $item.ProcessId -ErrorAction SilentlyContinue
    if (!$process -or $process.Path -ne $item.ExecutablePath) { continue }
    $directory = $null
    if ($item.Name -in 'nyoru-worker.exe','nyorud.exe') {
        if ($item.CommandLine -notmatch '(?:^|\s)--data-dir(?:\s+|=)(?:"([^"]+)"|(\S+))') {
            throw 'Cannot identify the running workspace'
        }
        $argument = $Matches[1] + $Matches[2]
        if ($argument -notmatch '^(?:[A-Za-z]:[\\/]|\\\\)') { throw 'Expected an absolute workspace path' }
        $directory = (Get-Item -LiteralPath $argument).FullName
    }
    [pscustomobject]@{ Process=$process; Name=$item.Name; Directory=$directory }
}
$workspaces = $targets | Where-Object Directory | Group-Object Directory
foreach ($group in $workspaces) {
    if ($group.Count -ne 2 -or $group.Group.Name -notcontains 'nyoru-worker.exe' -or
        $group.Group.Name -notcontains 'nyorud.exe') { throw 'Unmatched background services' }
}

$windows = $targets | Where-Object Name -eq 'Nyoru Desktop.exe'
if ($windows) { Add-Type -Path (Join-Path $PSScriptRoot 'NyoruNativeWindows.cs') }
foreach ($window in $windows) {
    if (!$window.Process.HasExited) { $null = [NyoruNativeWindows]::Close($window.Process.Id) }
    if (!$window.Process.WaitForExit(5000)) { throw 'Desktop is still open' }
}
foreach ($group in $workspaces) {
    if ($group.Group.Process.HasExited -contains $true) { throw 'Background services changed' }
    Stop-NyoruWorkspace $group.Name
}
foreach ($target in $targets) {
    # A long-lived CLI (for example an MCP client) may still be waiting on stdin.
    if ($target.Name -eq 'nyoru.exe' -and !$target.Process.WaitForExit(500)) {
        $target.Process.Kill()
    }
    if (!$target.Process.WaitForExit(5000)) { throw 'Nyoru is still running' }
}
