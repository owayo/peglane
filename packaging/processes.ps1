# Only the executables in the validated per-user installation can block
# replacement. Never terminate their parents, children or other copies by name.
# PowerShell's linguistic comparisons can equate distinct Windows paths.
$peglanePathComparer = [StringComparer]::OrdinalIgnoreCase

function Test-PeglaneTask($Task, [string]$Directory) {
    if ($Task.Actions.Count -ne 1) { return $false }
    $command = $Task.Actions[0]
    if ($command.WorkingDirectory) { return $false }
    if ($peglanePathComparer.Equals($command.Execute, "$Directory\peglane-launcher.exe")) {
        return [string]::IsNullOrEmpty($command.Arguments)
    }
    # Only migrate the exact command installed by the old EXE package.
    $legacy = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $arguments = '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy RemoteSigned -File "' + $Directory + '\daemon.ps1"'
    return $peglanePathComparer.Equals($command.Execute, $legacy) -and
        $peglanePathComparer.Equals($command.Arguments, $arguments)
}

function Get-PeglaneProcesses([string]$Directory, [switch]$DaemonOnly) {
    $cli = Join-Path $Directory 'peglane.exe'
    $desktop = Join-Path $Directory 'peglane-desktop.exe'
    $launcher = Join-Path $Directory 'peglane-launcher.exe'
    $filter = "Name='peglane.exe' OR Name='peglane-desktop.exe' OR Name='peglane-launcher.exe'"
    foreach ($item in (Get-CimInstance Win32_Process -Filter $filter)) {
        if ($peglanePathComparer.Equals($item.ExecutablePath, $launcher)) {
            $item
            continue
        }
        $isCli = $peglanePathComparer.Equals($item.ExecutablePath, $cli)
        if (!$isCli -and !$peglanePathComparer.Equals($item.ExecutablePath, $desktop)) { continue }
        if ($DaemonOnly -and (!$isCli -or !$peglanePathComparer.Equals($item.CommandLine, '"' + $cli + '" daemon'))) {
            throw 'Close Peglane and its MCP sessions before uninstalling'
        }
        $item
    }
}

function Stop-PeglaneProcesses([string]$Directory, [switch]$DaemonOnly) {
    $owner = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $running = @(Get-PeglaneProcesses $Directory -DaemonOnly:$DaemonOnly)
        if (!$running.Count) { return }
        foreach ($item in $running) {
            $process = Get-Process -Id $item.ProcessId -ErrorAction SilentlyContinue
            if (!$process) { continue }
            try {
                # Hold a handle across the identity checks and termination. A
                # PID captured before the scheduled task stopped may be stale.
                $null = $process.Handle
                if (!$peglanePathComparer.Equals($process.Path, $item.ExecutablePath) -or
                    [Math]::Abs(($process.StartTime - $item.CreationDate).TotalMilliseconds) -ge 1) { continue }
                $identity = Invoke-CimMethod -InputObject $item -MethodName GetOwnerSid
                if ($identity.ReturnValue -ne 0 -or $identity.Sid -ne $owner) {
                    throw "Cannot verify the owner of Peglane process $($process.Id)"
                }
                $process.Kill()
            } catch {
                if (!$process.HasExited) { throw }
            } finally {
                $process.Dispose()
            }
        }
        # Include MCP clients restarted by their host during shutdown.
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 8)
    if (Get-PeglaneProcesses $Directory -DaemonOnly:$DaemonOnly) {
        throw 'The installed Peglane executables are still in use'
    }
}
