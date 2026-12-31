# Installs the driver behind the mouse and keyboard, checks that programs hear them as they hear real ones,
# and removes it. For a throwaway Windows, as administrator, as it also uses mouse and keyboard.
#   tests/windows-driver.ps1 DESKSTREAM_EXE MEDIA_TESTS_EXE
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Tests)
$ErrorActionPreference = 'Stop'
$state = "$env:ProgramFiles\Deskstream\service"

function Check($what, [bool]$ok) { if (-not $ok) { throw "FAIL  $what" }; Write-Host "ok    $what" }
function Certificates { @(Get-ChildItem Cert:\LocalMachine -Recurse | Where-Object Subject -Match 'Deskstream') }
function Package { (pnputil.exe /enum-drivers | Out-String) -match 'deskstream-input\.inf' }
function Devices { @(Get-PnpDevice | Where-Object InstanceId -Match 'VID_4453&PID_000[12]') }

Check 'nothing is there before' (-not (Package) -and (Certificates).Count -eq 0)
& $Exe service driver on
Check 'installs' ($LASTEXITCODE -eq 0 -and (Package))
Check 'the certificate is trusted, and its key is gone' ((Certificates).Count -eq 2 -and -not ((Certificates).HasPrivateKey -contains $true))
$before = Get-Content "$state\driver.txt" -Raw
& $Exe service driver on
Check 'a second time changes nothing' ($LASTEXITCODE -eq 0 -and $before -ceq (Get-Content "$state\driver.txt" -Raw))

# The tests write to the error output, which is none for PowerShell.
$p = Start-Process $Tests '--ignored --nocapture --test-threads 1 devices_' -PassThru -NoNewWindow
$null = $p.Handle
if (-not $p.WaitForExit(120000)) { $p.Kill() }
Check 'games hear the keyboard and the mouse, and nothing stays pressed' ($p.ExitCode -eq 0)
Check 'the devices were there' ((Devices).Count -ge 5)

& $Exe service driver off
Check 'removes' ($LASTEXITCODE -eq 0 -and -not (Package) -and (Certificates).Count -eq 0 -and -not (Test-Path "$state\driver.txt"))
Check 'forgets the devices' ((Devices).Count -eq 0)
