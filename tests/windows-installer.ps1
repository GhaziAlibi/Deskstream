# Installs, updates and removes Deskstream with the real installer. For a throwaway Windows, as it
# changes the PATH of the current user.  tests/windows-installer.ps1 SETUP_EXE
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$dir = "$env:LOCALAPPDATA\Programs\Deskstream"
$uninstall = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Deskstream'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$link = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Deskstream.lnk"
$viewer = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Deskstream Viewer.lnk"
$environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')

function Check($what, [bool]$ok) { if (-not $ok) { throw "FAIL  $what" }; Write-Host "ok    $what" }
function UserPath { [string]$environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
function Install { (Start-Process $Setup '/S' -Wait -PassThru).ExitCode }

# Longer than NSIS can hold, and with a variable that must stay one.
$before = '%USERPROFILE%\my tools;' + ((1..80 | ForEach-Object { "C:\some\quite\long\folder\number\$_" }) -join ';')
$environment.SetValue('Path', $before, 'ExpandString')
New-Item -ItemType Directory -Force "$env:APPDATA\deskstream" | Out-Null
Set-Content "$env:APPDATA\deskstream\client.toml" 'server = "https://a.example"'

Check 'installs without questions' ((Install) -eq 0)
Check 'the program runs' ((& "$dir\deskstream.exe" help | Out-String) -match 'join SERVER')
Check 'the viewer runs' ((& "$dir\deskstream-view.exe" --help | Out-String) -match 'pairing link')
Check 'the window is there and starts' ((Start-Process "$dir\deskstream-ui.exe" 'version' -Wait -PassThru).ExitCode -eq 0)
Check 'the driver for the service is there' (Test-Path "$dir\deskstream-input.dll")
Check 'PATH has the folder at the end, and the rest unchanged' ((UserPath) -ceq "$before;$dir")
Check 'PATH still expands variables' ($environment.GetValueKind('Path') -eq 'ExpandString')
$mine = $env:PATH
$env:PATH = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
Check 'a new terminal finds the command' ((where.exe deskstream) -contains "$dir\deskstream.exe")
$env:PATH = $mine
Check 'the Start menu opens the window' ((New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath -eq "$dir\deskstream-ui.exe")
Check 'and the viewer' ((New-Object -ComObject WScript.Shell).CreateShortcut($viewer).TargetPath -eq "$dir\deskstream-view.exe")
Check 'is in the list of apps' ((Get-ItemProperty $uninstall).DisplayName -eq 'Deskstream')
Check 'does not start at login unless asked to' (-not (Get-ItemProperty $run -ErrorAction Ignore).Deskstream)

# A fresh Windows may not have this key yet.
if (-not (Test-Path $run)) { New-Item $run | Out-Null }
Set-ItemProperty $run Deskstream "`"$dir\deskstream.exe`" share"
Check 'installs over itself' ((Install) -eq 0)
Check 'PATH has the folder once' ((UserPath) -ceq "$before;$dir")
Check 'sharing at login needs no terminal any more' ((Get-ItemProperty $run).Deskstream -ceq "`"$dir\deskstream-ui.exe`" tray share")
& "$dir\deskstream.exe" status | Out-Null
Check 'the config hears of it' ((Get-Content "$env:APPDATA\deskstream\client.toml" -Raw) -match '(?m)^on_start = true')
Check 'and decides from then on' ((Get-ItemProperty $run).Deskstream -ceq "`"$dir\deskstream-ui.exe`" tray")
& "$dir\deskstream.exe" set on_start=false | Out-Null
Check 'sharing at login can be turned off' (-not (Get-ItemProperty $run).Deskstream)

$inUse = [IO.File]::Open("$dir\deskstream.exe", 'Open', 'Read', 'Read')
Check 'stops when the program is in use' ((Install) -eq 2)
$inUse.Close()
New-Service Deskstream "$dir\deskstream.exe" | Out-Null
Check 'does not leave the service behind without a word' ((Start-Process "$dir\uninstall.exe" "/S _?=$dir" -Wait -PassThru).ExitCode -eq 2 -and (Test-Path "$dir\deskstream.exe"))
sc.exe delete Deskstream | Out-Null
Set-ItemProperty $run DeskstreamTray 'as the window sets it'

Set-Content "$dir\mine.txt" 'not from the installer'
Start-Process "$dir\uninstall.exe" '/S' -Wait
# The uninstaller goes on from a copy of itself.
for ($i = 0; $i -lt 60 -and (Test-Path $uninstall); $i++) { Start-Sleep -Milliseconds 500 }
Start-Sleep 1
Check 'uninstalls' (-not (Test-Path $uninstall) -and -not (Test-Path "$dir\deskstream.exe") -and -not (Test-Path "$dir\deskstream-view.exe") -and -not (Test-Path "$dir\deskstream-ui.exe") -and -not (Test-Path "$dir\deskstream-input.dll") -and -not (Test-Path "$dir\uninstall.exe") -and -not (Test-Path $link) -and -not (Test-Path $viewer))
Check 'nothing starts at login any more' (-not (Get-ItemProperty $run -ErrorAction Ignore).DeskstreamTray)
Check 'PATH is as before' ((UserPath) -ceq $before)
Check 'leaves files of others alone' (Test-Path "$dir\mine.txt")
Check 'keeps the settings' (Test-Path "$env:APPDATA\deskstream\client.toml")
