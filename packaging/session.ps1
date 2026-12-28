param(
    [Parameter(Mandatory)] [ValidateSet('prepare','register','unregister')] [string]$Action,
    [Parameter(Mandatory)] [string]$Root
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\processes.ps1"
$expected = Join-Path $env:LOCALAPPDATA 'Programs\Peglane'
if (!$peglanePathComparer.Equals($Root, $expected) -or $Root.Contains(';')) { throw "Unexpected install location: $Root" }
$registry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\com.owayo.peglane'
$previous = Get-ItemProperty -LiteralPath $registry -ErrorAction SilentlyContinue
if ($previous -and !$peglanePathComparer.Equals($previous.InstallLocation, $Root)) { throw 'Unrecognized installation' }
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
$task = Get-ScheduledTask -TaskName $name -TaskPath '\' -ErrorAction SilentlyContinue
if ($task -and (!$previous -or !(Test-PeglaneTask $task $Root))) {
    throw "Unrecognized task named $name"
}
if ($Action -eq 'register') {
    $command = New-ScheduledTaskAction -Execute "$Root\peglane-launcher.exe"
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $sid
    # A disabled trigger still allows the CLI and setup to run the task on demand.
    if ($task -and $task.Triggers.Count -eq 1 -and $task.Triggers[0].Enabled -eq $false) {
        $trigger.Enabled = $false
    }
    $principal = New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $name -TaskPath '\' -Principal $principal -Action $command -Trigger $trigger -Settings $settings -Force | Out-Null
    Update-UserPath
    Start-ScheduledTask -TaskName $name -TaskPath '\'
    return
}

$removing = $Action -eq 'unregister'
if ($removing) { Get-PeglaneProcesses $Root -DaemonOnly | Out-Null }
if ($task) { Stop-ScheduledTask -InputObject $task }
# The launcher can exit before its daemon. Wait for both binaries to be free.
Stop-PeglaneProcesses $Root -DaemonOnly:$removing
if ($Action -eq 'unregister') {
    if ($task) { Unregister-ScheduledTask -InputObject $task -Confirm:$false }
    Update-UserPath
}
