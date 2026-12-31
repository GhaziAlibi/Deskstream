# Run by driver.rs with the rights of an administrator.  DO is install or remove, DIR the folder with the
# INF and the DLL, INF and CERTIFICATE what was installed before.
$ErrorActionPreference = 'Stop'
# Nothing from folders of a user.
$system = [Environment]::SystemDirectory
$env:PSModulePath = $system + '\WindowsPowerShell\v1.0\Modules'

function Forget($thumbprint) {
    foreach ($s in 'Root', 'TrustedPublisher', 'CA') { Remove-Item ('Cert:\LocalMachine\' + $s + '\' + $thumbprint) -ErrorAction SilentlyContinue }
}

if ($env:DO -eq 'remove') {
    $said = (& ($system + '\pnputil.exe') /delete-driver $env:INF /uninstall) -join ' '
    # It may have been gone already, which is as good.
    if (Test-Path ([Environment]::GetFolderPath('Windows') + '\INF\' + $env:INF)) { [Console]::Error.WriteLine($said); exit 1 }
    Get-PnpDevice | Where-Object InstanceId -Match '^(SWD|HID)\\VID_4453&PID_000[12]' | ForEach-Object { & ($system + '\pnputil.exe') /remove-device $_.InstanceId | Out-Null }
    Forget $env:CERTIFICATE
    exit 0
}

$inf = $env:DIR + '\deskstream-input.inf'
$cat = $env:DIR + '\deskstream-input.cat'
# Windows takes drivers for user mode from whom this computer trusts. This key signs one driver and is
# then deleted, so nothing else can ever be signed with it.
$c = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Deskstream input driver, made on this computer' -CertStoreLocation Cert:\LocalMachine\My -NotAfter (Get-Date).AddYears(30) -KeyExportPolicy NonExportable
try {
    try {
        foreach ($s in 'Root', 'TrustedPublisher') {
            $store = New-Object Security.Cryptography.X509Certificates.X509Store $s, 'LocalMachine'
            $store.Open('ReadWrite')
            $store.Add((New-Object Security.Cryptography.X509Certificates.X509Certificate2 (, $c.RawData)))
            $store.Close()
        }
        New-FileCatalog -Path $inf, ($env:DIR + '\deskstream-input.dll') -CatalogFilePath $cat -CatalogVersion 2.0 | Out-Null
        $signed = Set-AuthenticodeSignature $cat $c -HashAlgorithm SHA256
        if ($signed.Status -ne 'Valid') { throw $signed.StatusMessage }
    } finally {
        Remove-Item ('Cert:\LocalMachine\My\' + $c.Thumbprint) -DeleteKey
        # Windows puts a copy there by itself.
        Remove-Item ('Cert:\LocalMachine\CA\' + $c.Thumbprint) -ErrorAction SilentlyContinue
    }
    $said = (& ($system + '\pnputil.exe') /add-driver $inf) -join ' '
    # The name is the same in every language.
    if ($LASTEXITCODE -ne 0 -or $said -notmatch 'oem\d+\.inf') { throw $said }
    $Matches[0]
    $c.Thumbprint
} catch {
    Forget $c.Thumbprint
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
