# Installs the driver behind the mouse and keyboard, checks that programs hear them as they hear real ones,
# and removes it. For a throwaway Windows, as administrator, as it also uses mouse and keyboard.
#   tests/windows-driver.ps1 DESKSTREAM_EXE MEDIA_TESTS_EXE
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Tests)
$ErrorActionPreference = 'Stop'
$folder = "$env:ProgramFiles\Deskstream"
$state = "$folder\service"

function Check($what, [bool]$ok) { if (-not $ok) { throw "FAIL  $what" }; Write-Host "ok    $what" }
function Certificates { @(Get-ChildItem Cert:\LocalMachine -Recurse | Where-Object Subject -Match 'Deskstream') }
function Package { (pnputil.exe /enum-drivers | Out-String) -match 'deskstream-input\.inf' }
function Devices { @(Get-PnpDevice | Where-Object InstanceId -Match 'VID_4453&PID_000[12]') }

Check 'nothing is there before' (-not (Package) -and (Certificates).Count -eq 0)
& $Exe service driver on
Check 'installs' ($LASTEXITCODE -eq 0 -and (Package))
Check 'the certificate is trusted, and its key is gone' ((Certificates).Count -eq 2 -and -not ((Certificates).HasPrivateKey -contains $true))
$before = Get-Content "$folder\driver.txt" -Raw
& $Exe service driver on
Check 'a second time changes nothing' ($LASTEXITCODE -eq 0 -and $before -ceq (Get-Content "$folder\driver.txt" -Raw))

# As v0.1.25 left it, where only administrators can read it.
Move-Item "$folder\driver.txt" "$state\driver.txt"
& $Exe service driver on
Check 'finds what an older version installed' ($LASTEXITCODE -eq 0 -and $before -ceq (Get-Content "$folder\driver.txt" -Raw) -and -not (Test-Path "$state\driver.txt") -and (Certificates).Count -eq 2)

# The tests write to the error output, which is none for PowerShell.
$p = Start-Process $Tests '--ignored --nocapture --test-threads 1 devices_' -PassThru -NoNewWindow
$null = $p.Handle
if (-not $p.WaitForExit(120000)) { $p.Kill() }
Check 'games hear the keyboard and the mouse, and nothing stays pressed' ($p.ExitCode -eq 0)
Check 'the devices were there' ((Devices).Count -ge 5)

& $Exe service driver off
Check 'removes' ($LASTEXITCODE -eq 0 -and -not (Package) -and (Certificates).Count -eq 0 -and -not (Test-Path "$folder\driver.txt"))
Check 'forgets the devices' ((Devices).Count -eq 0)

# The switch in the window. Windows runs the service, which finds no server here and needs none for this.
function Status { (@(& $Exe --json status)[0] | ConvertFrom-Json).status }
function Setting { (Get-Content "$state\client.toml") -match '^input_devices = ' }
& $Exe service games on
Check 'the switch needs the service' ($LASTEXITCODE -ne 0 -and -not (Package) -and -not (Status).service)
@('server = "https://127.0.0.1:9"', '', '[share]', 'enabled = true', 'allow_input = false', 'input_devices = false   # mine') | Set-Content "$state\client.toml"
New-Service Deskstream -BinaryPathName "`"$folder\deskstream.exe`" service main" -StartupType Manual | Out-Null
Check 'the service is seen, without the driver' ((Status).service -and -not (Status).games)
& $Exe service games on
Check 'nothing is installed where viewers only watch' ($LASTEXITCODE -ne 0 -and -not (Package) -and (Setting) -ceq 'input_devices = false   # mine')
(Get-Content "$state\client.toml") -replace 'allow_input = false', 'allow_input = true' | Set-Content "$state\client.toml"
& $Exe service games on
Check 'the switch turns it on' ($LASTEXITCODE -eq 0 -and (Package) -and (Status).games -and (Setting) -cmatch '^input_devices = true +# mine$')
Check 'the service stays stopped' ((Get-Service Deskstream).Status -eq 'Stopped' -and -not (Status).service_runs)
# The window has no administrator rights.
Check 'everyone can see both' ([bool]((Get-Acl "$folder\driver.txt").Access | Where-Object { $_.IdentityReference -eq 'BUILTIN\Users' -and $_.FileSystemRights -match 'Read' }) -and (sc.exe sdshow Deskstream | Out-String) -match '\(A;;\w*LC\w*;;;IU\)')
# Stop and start in the window, without a config of this user.
function Service { $s = Get-Service Deskstream; "$($s.Status) $($s.StartType)" }
Check 'everyone can start and stop it, and no more' ((sc.exe sdshow Deskstream | Out-String) -match '\(A;;CCLCSWRPWPLOCRRC;;;IU\)')
& $Exe share start
Start-Sleep 2
Check 'sharing starts the service, also with the computer' ($LASTEXITCODE -eq 0 -and (Status).service_runs -and (Service) -eq 'Running Automatic')
& $Exe share stop
Check 'stopping stops the service for good' ($LASTEXITCODE -eq 0 -and -not (Status).service_runs -and (Service) -eq 'Stopped Manual')
& $Exe share stop
Check 'stopping it again is fine' ($LASTEXITCODE -eq 0)
& $Exe share start
Start-Sleep 2
& $Exe service games off
Check 'the service runs again' ((Service) -eq 'Running Automatic')
Check 'the switch turns it off' ($LASTEXITCODE -eq 0 -and -not (Package) -and (Certificates).Count -eq 0 -and -not (Status).games -and (Setting) -cmatch '^input_devices = false +# mine$')
& $Exe service off
Check 'the service is gone' ($LASTEXITCODE -eq 0 -and -not (Status).service)
