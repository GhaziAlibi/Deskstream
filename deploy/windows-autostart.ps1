# Starts sharing at logon, in your session. Run once in PowerShell, from the folder that holds deskstream.exe.
$exe = Join-Path $PSScriptRoot 'deskstream.exe'
if (-not (Test-Path $exe)) { throw "Put this script next to deskstream.exe" }
$action   = New-ScheduledTaskAction -Execute $exe -Argument 'share'
$trigger  = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0 -RestartCount 10 -RestartInterval (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName 'Deskstream' -Action $action -Trigger $trigger -Settings $settings -Force
Start-ScheduledTask -TaskName 'Deskstream'
