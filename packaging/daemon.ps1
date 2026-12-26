# A console executable launched directly at interactive logon would leave a
# console window open. Keep the scheduled task alive for its whole lifetime.
$ErrorActionPreference = 'Stop'
$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = Join-Path $PSScriptRoot 'peglane.exe'
$start.Arguments = 'daemon'
$start.WorkingDirectory = $PSScriptRoot
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$process = [System.Diagnostics.Process]::Start($start)
$process.WaitForExit()
exit $process.ExitCode
