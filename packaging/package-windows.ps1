param(
    [Parameter(Mandatory)]
    [ValidateSet('bundle','test-install','install','uninstall','run','verify-ci','store','store-check')]
    [string]$Action
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath "$PSScriptRoot\.."
$manifest = Select-String -Path Cargo.toml -Pattern '^version = "([0-9]+\.[0-9]+\.[0-9]+)"$' | Select-Object -First 1
if (-not $manifest) { throw 'Missing workspace version in Cargo.toml' }
$version = $manifest.Matches[0].Groups[1].Value
$dist = Join-Path $PWD 'target\dist'
$bin = Join-Path $PWD 'target\release'
$archive = Join-Path $dist "peglane-$version-x86_64-pc-windows-msvc.zip"
$installer = Join-Path $dist "peglane-$version-windows-x64-setup.exe"
$root = Join-Path $env:LOCALAPPDATA 'Programs\Peglane'
$binaries = @('peglane.exe','peglane-desktop.exe')

function Invoke-PeglaneInstaller([string]$File, [string]$Arguments) {
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $File
    $start.Arguments = $Arguments
    $start.UseShellExecute = $false
    $process = [System.Diagnostics.Process]::Start($start)
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "Installer failed with exit code $($process.ExitCode)" }
}

function Uninstall-Peglane {
    # NSIS relaunches the uninstaller in a temporary directory so it can
    # remove its own executable. Wait for that second process to finish.
    $uninstaller = Join-Path $root 'Uninstall.exe'
    Invoke-PeglaneInstaller $uninstaller '/S'
    for ($i = 0; $i -lt 600; $i++) {
        if (-not (Test-Path -LiteralPath $uninstaller)) { return }
        Start-Sleep -Milliseconds 100
    }
    throw 'Uninstall did not complete. Close Peglane and its MCP clients, then retry.'
}

function Get-PeglaneChecksum([string]$Path) {
    # PowerShell 5.1 launched from a newer shell can inherit incompatible modules.
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        $stream = [IO.File]::OpenRead($Path)
        try { [Convert]::ToBase64String($hash.ComputeHash($stream)) }
        finally { $stream.Dispose() }
    } finally { $hash.Dispose() }
}

function Test-Payload([string]$Directory) {
    foreach ($name in ($binaries + 'LICENSE')) {
        $source = if ($name -eq 'LICENSE') { "$PWD\LICENSE" } else { "$bin\$name" }
        if ((Get-PeglaneChecksum $source) -cne (Get-PeglaneChecksum "$Directory\$name")) {
            throw "Wrong file: $name"
        }
    }
}

function Test-LogonActions([string]$Directory, [string]$OtherDirectory) {
    $native = @{ Execute = "$Directory\peglane-launcher.exe" }
    $legacy = @{
        Execute = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
        Arguments = '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy RemoteSigned -File "' + $Directory + '\daemon.ps1"'
    }
    foreach ($command in $native, $legacy) {
        $fixture = @{ Actions = @($command) }
        if (!(Test-PeglaneTask $fixture $Directory) -or (Test-PeglaneTask $fixture $OtherDirectory)) {
            throw 'Expected a task for this installation only'
        }
        if (Test-PeglaneTask @{ Actions = @($command, $command) } $Directory) { throw 'Accepted an extra action' }
        $command.Arguments += ' extra'
        if (Test-PeglaneTask $fixture $Directory) { throw 'Accepted extra task arguments' }
    }
}

function Test-PeglaneProcessPaths([string]$Directory, [string]$OtherDirectory) {
    # Scope the process stubs to this test. Simulate a PID changing paths
    # between the CIM snapshot and the check on the open process handle.
    $installed = Join-Path $Directory 'peglane.exe'
    $portable = Join-Path $OtherDirectory 'peglane.exe'
    $created = [DateTime]::Now
    $stopped = [Collections.Generic.List[int]]::new()
    $snapshot = @(
        [pscustomobject]@{ ProcessId = 1; ExecutablePath = $installed; CommandLine = '"' + $installed + '" daemon'; CreationDate = $created }
        [pscustomobject]@{ ProcessId = 2; ExecutablePath = (Join-Path $Directory 'PEGLANE.EXE'); CreationDate = $created }
        [pscustomobject]@{ ProcessId = 3; ExecutablePath = (Join-Path $Directory 'peglane-desktop.exe'); CreationDate = $created }
        [pscustomobject]@{ ProcessId = 4; ExecutablePath = $portable; CreationDate = $created }
        [pscustomobject]@{ ProcessId = 5; ExecutablePath = $installed; CreationDate = $created }
        [pscustomobject]@{ ProcessId = 6; ExecutablePath = (Join-Path $Directory 'peglane-launcher.exe'); CreationDate = $created }
        [pscustomobject]@{ ProcessId = 7; ExecutablePath = (Join-Path $OtherDirectory 'peglane-launcher.exe'); CreationDate = $created }
    )
    function Get-CimInstance { if (!$stopped.Count) { $snapshot } }
    function Get-Process([int]$Id) {
        $path = if ($Id -eq 5) { $portable } else { $snapshot[$Id - 1].ExecutablePath }
        $stub = [pscustomobject]@{ Id = $Id; Path = $path; StartTime = $created; Handle = 1; HasExited = $false; Stopped = $stopped }
        $stub | Add-Member ScriptMethod Kill { $this.Stopped.Add($this.Id) }
        $stub | Add-Member ScriptMethod Dispose {}
        $stub
    }
    function Invoke-CimMethod {
        @{ ReturnValue = 0; Sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value }
    }

    $all = $snapshot
    $snapshot = $all[0,3,5,6]
    if ((@(Get-PeglaneProcesses $Directory -DaemonOnly).ProcessId -join ',') -ne '1,6') {
        throw 'Expected only the installed daemon and its launcher'
    }
    $snapshot = $all
    if ((@(Get-PeglaneProcesses $Directory).ProcessId -join ',') -ne '1,2,3,5,6') {
        throw 'Unexpected upgrade candidates'
    }
    Stop-PeglaneProcesses $Directory
    if (($stopped -join ',') -ne '1,2,3,6') { throw "Unexpected processes stopped: $stopped" }
}

function Test-RunningUpgrade([string]$Directory, [scriptblock]$Upgrade) {
    # Only used in the temporary test tree or on a clean hosted worker.
    # The console binary holds the desktop file open without requiring a GPU.
    $cli = "$Directory\peglane.exe"
    $desktop = "$Directory\peglane-desktop.exe"
    Copy-Item -LiteralPath $cli -Destination $desktop -Force
    $clients = @()
    try {
        foreach ($path in @($cli, $desktop, "$bin\peglane.exe")) {
            $start = New-Object System.Diagnostics.ProcessStartInfo
            $start.FileName = $path
            $start.Arguments = 'mcp'
            $start.UseShellExecute = $false
            $start.CreateNoWindow = $true
            $start.RedirectStandardInput = $true
            $start.EnvironmentVariables['PEGLANE_HOME'] = "$Directory\test-home"
            $clients += [Diagnostics.Process]::Start($start)
        }
        Start-Sleep -Milliseconds 300
        if ($clients | Where-Object HasExited) { throw 'Test client exited before upgrade' }
        & $Upgrade
        if (!$clients[0].WaitForExit(2000) -or !$clients[1].WaitForExit(2000)) {
            throw 'Upgrade did not close both installed executables'
        }
        if ($clients[2].HasExited) { throw 'Upgrade stopped a different copy' }
        Write-Output 'Verified upgrade with both files in use and a separate copy running.'
    } finally {
        foreach ($client in $clients) {
            $client.StandardInput.Close()
            if (!$client.WaitForExit(2000)) { $client.Kill() }
            $client.Dispose()
        }
    }
}

function Assert-WindowsBinaries([switch]$WithLauncher) {
    $files = $binaries
    if ($WithLauncher) { $files += 'peglane-launcher.exe' }
    foreach ($binary in $files) {
        $stream = [IO.BinaryReader]::new([IO.File]::OpenRead("$bin\$binary"))
        try {
            $stream.BaseStream.Position = 0x3c
            $pe = $stream.ReadInt32()
            $stream.BaseStream.Position = $pe
            if ($stream.ReadInt32() -ne 0x4550 -or $stream.ReadUInt16() -ne 0x8664) {
                throw "Expected an x64 executable: $binary"
            }
            # PE signature + COFF header + offset of Subsystem in the optional header.
            $stream.BaseStream.Position = $pe + 4 + 20 + 68
            $expected = if ($binary -eq 'peglane.exe') { 3 } else { 2 } # Console or Windows GUI
            if ($stream.ReadUInt16() -ne $expected) { throw "Wrong Windows subsystem: $binary" }
        } finally { $stream.Dispose() }
    }
}

switch ($Action) {
    { $_ -in 'store', 'store-check' } {
        Assert-WindowsBinaries
        & "$PSScriptRoot\store\package.ps1" -Version $version -Bin $bin -Dist $dist -TestOnly:($Action -eq 'store-check')
    }
    'bundle' {
        $compiler = (Get-Command makensis.exe -CommandType Application | Select-Object -First 1).Source
        $pin = Select-String -Path mise.toml -Pattern 'nsis-([0-9.]+)'
        if (-not $pin -or (& $compiler /VERSION) -ne ('v' + $pin.Matches[0].Groups[1].Value)) {
            throw 'Run mise install and use mise exec to select the pinned NSIS version'
        }
        New-Item -ItemType Directory -Force -Path $dist | Out-Null
        Assert-WindowsBinaries -WithLauncher
        Compress-Archive -LiteralPath "$bin\peglane.exe","$bin\peglane-desktop.exe",'LICENSE' -DestinationPath $archive -Force
        & $compiler /V2 /INPUTCHARSET UTF8 "/DVERSION=$version" "/DBIN=$bin" "/DOUTPUT=$installer" "$PSScriptRoot\windows.nsi"
        if ($LASTEXITCODE -ne 0) { throw 'NSIS build failed' }
    }
    'test-install' {
        $temp = Join-Path $dist ([guid]::NewGuid().ToString('N'))
        try {
            # The two-argument overload also works on Windows PowerShell 5.1.
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory($archive, $temp)
            Test-Payload $temp
            if ((Get-Item -LiteralPath $installer).VersionInfo.ProductVersion -ne $version) { throw 'Wrong installer version' }
            . "$PSScriptRoot\processes.ps1"
            # Soft hyphen and composed vs. decomposed Japanese voiced kana.
            Test-LogonActions "$temp\Peglane" "$temp\Peg$([char]0x00AD)lane"
            Test-PeglaneProcessPaths "$temp\Peglane" "$temp\Peg$([char]0x00AD)lane"
            Test-PeglaneProcessPaths "$temp\$([char]0x304C)" "$temp\$([char]0x304B)$([char]0x3099)"
            Test-RunningUpgrade $temp {
                $blocked = $false
                try { Get-PeglaneProcesses $temp -DaemonOnly | Out-Null }
                catch { if ($_.Exception.Message -notlike 'Close Peglane*') { throw }; $blocked = $true }
                if (!$blocked) { throw 'Uninstall should refuse active clients' }
                Stop-PeglaneProcesses $temp
            }
        } finally {
            if ((Split-Path -Parent $temp) -eq $dist -and (Test-Path -LiteralPath $temp)) {
                Remove-Item -LiteralPath $temp -Recurse -Force
            }
        }
    }
    'install' { Invoke-PeglaneInstaller $installer '/S' }
    'uninstall' { Uninstall-Peglane }
    'run' { Start-Process -FilePath "$root\peglane-desktop.exe" }
    'verify-ci' {
        # This action changes the login task and PATH. Limit it to fresh, hosted CI workers.
        $task = 'Peglane Daemon ' + [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Peglane.lnk'
        if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
            (Test-Path -LiteralPath $root) -or (Test-Path -LiteralPath $shortcut) -or
            (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue)) { throw 'Expected a clean hosted runner' }
        $oldPath = [Environment]::GetEnvironmentVariable('Path','User')
        . "$PSScriptRoot\processes.ps1"
        foreach ($pass in 1..3) {
            if ($pass -gt 1) {
                Test-RunningUpgrade $root { Invoke-PeglaneInstaller $installer '/S' }
            } else {
                Invoke-PeglaneInstaller $installer '/S'
            }
            Test-Payload $root
            $path = [Environment]::GetEnvironmentVariable('Path','User')
            if (@($path.Split(';') | Where-Object { $_ -eq $root }).Count -ne 1) { throw 'Wrong user PATH' }
            if (-not (Test-Path -LiteralPath $shortcut)) { throw 'Missing Start menu shortcut' }
            $registered = Get-ScheduledTask -TaskName $task -TaskPath '\' -ErrorAction Stop
            if (!(Test-PeglaneTask $registered $root) -or $registered.Actions[0].Execute -ne "$root\peglane-launcher.exe" -or
                (Test-Path -LiteralPath "$root\daemon.ps1")) { throw 'Expected the native logon task' }
            if ($registered.Triggers.Count -ne 1 -or $registered.Triggers[0].Enabled -ne ($pass -lt 3)) {
                throw "Unexpected logon trigger on pass $pass"
            }
            # status can restart a stopped task. Check the pipe owner first,
            # without waiting for or launching another daemon.
            & "$root\peglane.exe" check-daemon
            if ($LASTEXITCODE -ne 0) { throw "Setup returned before the installed daemon was ready on pass $pass" }
            $running = @(Get-PeglaneProcesses $root -DaemonOnly)
            $launcher = @($running | Where-Object Name -eq 'peglane-launcher.exe')
            $daemon = @($running | Where-Object Name -eq 'peglane.exe')
            if ($launcher.Count -ne 1 -or $daemon.Count -ne 1 -or $daemon[0].ParentProcessId -ne $launcher[0].ProcessId) {
                throw "Expected one launcher with one daemon on pass $pass"
            }
            & "$root\peglane.exe" status --json
            if ($LASTEXITCODE -ne 0) { throw "Installed daemon unreachable on pass $pass" }
            if ($pass -lt 3) {
                # Test the same shutdown path as an in-place upgrade, including
                # the case where the launcher exits before its daemon.
                & "$PSScriptRoot\session.ps1" prepare $root
                for ($i = 0; $i -lt 100; $i++) {
                    $busy = Get-PeglaneProcesses $root
                    if (-not $busy -and (Get-ScheduledTask -TaskName $task).State -eq 'Ready') { break }
                    Start-Sleep -Milliseconds 100
                }
                if ($i -eq 100) { throw 'Could not stop the installed daemon' }
                if ($pass -eq 2) {
                    # Verify on-demand startup and preservation of the opt-out on upgrade.
                    $trigger = $registered.Triggers[0]
                    $trigger.Enabled = $false
                    Set-ScheduledTask -TaskName $task -TaskPath '\' -Trigger $trigger | Out-Null
                    & "$root\peglane.exe" status --json
                    if ($LASTEXITCODE -ne 0) { throw 'CLI did not restart the login task' }
                    continue
                }
                # Recreate the v26.12.107 action and a running daemon before upgrading.
                Set-Content -LiteralPath "$root\daemon.ps1" -Encoding ASCII -Value '& "$PSScriptRoot\peglane.exe" daemon'
                $legacy = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Argument (
                    '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy RemoteSigned -File "' + $root + '\daemon.ps1"')
                Set-ScheduledTask -TaskName $task -TaskPath '\' -Action $legacy | Out-Null
                Start-ScheduledTask -TaskName $task -TaskPath '\'
                & "$root\peglane.exe" check-daemon --wait
                if ($LASTEXITCODE -ne 0) { throw 'Could not start the legacy task' }
            }
        }
        Uninstall-Peglane
        if ((Get-PeglaneProcesses $root) -or (Test-Path -LiteralPath "$root\peglane-launcher.exe") -or
            (Test-Path -LiteralPath "$root\peglane.exe") -or (Test-Path -LiteralPath $shortcut) -or
            (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue) -or
            [Environment]::GetEnvironmentVariable('Path','User') -ne $oldPath) { throw 'Uninstall failed' }
    }
}
