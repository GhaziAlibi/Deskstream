# Installs, updates and removes the viewer with its own installer. For a throwaway Windows, as it
# changes the PATH of the current user.  tests/windows-viewer-installer.ps1 SETUP_EXE
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$dir = "$env:LOCALAPPDATA\Programs\Deskstream Viewer"
$uninstall = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Deskstream Viewer'
$link = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Deskstream Viewer.lnk"
$environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')

function Check($what, [bool]$ok) { if (-not $ok) { throw "FAIL  $what" }; Write-Host "ok    $what" }
function UserPath { [string]$environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
function Install { (Start-Process $Setup '/S' -Wait -PassThru).ExitCode }

$before = '%USERPROFILE%\my tools;C:\some\folder'
$environment.SetValue('Path', $before, 'ExpandString')
New-Item -ItemType Directory -Force "$env:APPDATA\deskstream" | Out-Null
Set-Content "$env:APPDATA\deskstream\viewer.json" '{}'

Check 'installs without questions' ((Install) -eq 0)
Check 'the viewer runs' ((& "$dir\deskstream-view.exe" --help | Out-String) -match 'pairing link')
Check 'PATH has the folder at the end, and the rest unchanged' ((UserPath) -ceq "$before;$dir")
Check 'the Start menu opens it' ((New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath -eq "$dir\deskstream-view.exe")
Check 'is in the list of apps' ((Get-ItemProperty $uninstall).DisplayName -eq 'Deskstream Viewer')
Check 'installs over itself' ((Install) -eq 0)
Check 'PATH has the folder once' ((UserPath) -ceq "$before;$dir")

$inUse = [IO.File]::Open("$dir\deskstream-view.exe", 'Open', 'Read', 'Read')
Check 'stops when the viewer is open' ((Install) -eq 2)
$inUse.Close()

Start-Process "$dir\uninstall.exe" '/S' -Wait
# The uninstaller goes on from a copy of itself.
for ($i = 0; $i -lt 60 -and (Test-Path $uninstall); $i++) { Start-Sleep -Milliseconds 500 }
Start-Sleep 1
Check 'uninstalls' (-not (Test-Path $uninstall) -and -not (Test-Path $dir) -and -not (Test-Path $link))
Check 'PATH is as before' ((UserPath) -ceq $before)
Check 'keeps what it remembers' (Test-Path "$env:APPDATA\deskstream\viewer.json")
