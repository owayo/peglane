param(
    [Parameter(Mandatory)] [ValidateSet('prepare','register','unregister')] [string]$Action,
    [Parameter(Mandatory)] [string]$Root
)
$ErrorActionPreference = 'Stop'
$expected = Join-Path $env:LOCALAPPDATA 'Programs\Peglane'
if ($Root -ne $expected -or $Root.Contains(';')) { throw "Unexpected install location: $Root" }
$registry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\com.owayo.peglane'
$previous = Get-ItemProperty -LiteralPath $registry -ErrorAction SilentlyContinue
if ($previous -and $previous.InstallLocation -ne $Root) { throw 'Unrecognized installation' }
if (Test-Path -LiteralPath $Root) {
    $folder = Get-Item -LiteralPath $Root -Force
    if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Cannot use a linked install directory' }
    if (-not $previous -and (Get-ChildItem -LiteralPath $Root -Force)) { throw 'Install directory already in use' }
}

# Keep unexpanded %VAR% tokens and the original registry value type. Only
# remove the exact entry this installer added, never a pre-existing one.
function Update-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $raw = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = if ($null -eq $raw) { [Microsoft.Win32.RegistryValueKind]::ExpandString } else { $key.GetValueKind('Path') }
        if ($Action -eq 'register') {
            foreach ($entry in ([string]$raw).Split(';')) {
                if ([Environment]::ExpandEnvironmentVariables($entry.Trim('"').TrimEnd('\')) -eq $Root) { return }
            }
            $path = if ($raw) { "$raw;$Root" } else { $Root }
            $key.SetValue('Path', $path, $kind)
            New-ItemProperty -LiteralPath $registry -Name AddedPath -Value $Root -Force | Out-Null
        } elseif ($previous.AddedPath -eq $Root -and $raw) {
            $entries = [Collections.Generic.List[string]]::new($raw.Split(';'))
            if ($entries.Remove($Root)) {
                if ($entries.Count -eq 0) { $key.DeleteValue('Path') }
                else { $key.SetValue('Path', ($entries -join ';'), $kind) }
            }
        }
    } finally {
        $key.Dispose()
    }
}

$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$name = "Peglane Daemon $sid"
$exe = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
$arguments = '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy RemoteSigned -File "' + $Root + '\daemon.ps1"'
$task = Get-ScheduledTask -TaskName $name -TaskPath '\' -ErrorAction SilentlyContinue
if ($task -and ($task.Actions.Count -ne 1 -or $task.Actions[0].Execute -ne $exe -or $task.Actions[0].Arguments -ne $arguments)) {
    throw "Unrecognized task named $name"
}
if ($Action -eq 'register') {
    $command = New-ScheduledTaskAction -Execute $exe -Argument $arguments
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $sid
    $principal = New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $name -TaskPath '\' -Principal $principal -Action $command -Trigger $trigger -Settings $settings -Force | Out-Null
    Update-UserPath
    Start-ScheduledTask -TaskName $name -TaskPath '\'
    return
}

# Do not kill the GUI or interrupt active MCP clients during an upgrade.
$daemons = @()
Get-CimInstance Win32_Process -Filter "Name='peglane.exe' OR Name='peglane-desktop.exe'" | ForEach-Object {
    if ($_.ExecutablePath -eq "$Root\peglane-desktop.exe" -or
        ($_.ExecutablePath -eq "$Root\peglane.exe" -and $_.CommandLine -notmatch ' daemon$')) {
        throw 'Close the Peglane desktop and MCP clients first'
    }
    if ($_.ExecutablePath -eq "$Root\peglane.exe" -and $_.CommandLine -eq ('"' + $Root + '\peglane.exe" daemon')) {
        $daemons += $_
    }
}
if ($task) {
    Stop-ScheduledTask -InputObject $task
    # Task Scheduler can stop the hidden PowerShell launcher while leaving
    # its child alive. Only stop the same installed daemon seen above.
    foreach ($daemon in $daemons) {
        $process = Get-Process -Id $daemon.ProcessId -ErrorAction SilentlyContinue
        if ($process -and $process.Path -eq $daemon.ExecutablePath -and
            [Math]::Abs(($process.StartTime - $daemon.CreationDate).TotalMilliseconds) -lt 1) {
            Stop-Process -InputObject $process -ErrorAction SilentlyContinue
        }
    }
}
for ($i = 0; $i -lt 50; $i++) {
    $busy = Get-Process -Name peglane -ErrorAction SilentlyContinue | Where-Object Path -eq "$Root\peglane.exe"
    if (-not $busy) { break }
    Start-Sleep -Milliseconds 100
}
if ($busy) { throw 'A Peglane process is still running' }
if ($Action -eq 'unregister') {
    if ($task) { Unregister-ScheduledTask -InputObject $task -Confirm:$false }
    Update-UserPath
}
