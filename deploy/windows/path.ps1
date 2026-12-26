# Used by the installer: puts a folder on the PATH of the current user, or takes it off, and leaves
# everything else in it exactly as it was, such as %USERPROFILE% in other entries.
param(
    [Parameter(Mandatory)][ValidateSet('add', 'remove')][string]$Do,
    [Parameter(Mandatory)][string]$Folder
)
$ErrorActionPreference = 'Stop'
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$old = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
$parts = $old -split ';'
$has = $parts -contains $Folder
if ($Do -eq 'add' -and -not $has) {
    $new = if ($old -and -not $old.EndsWith(';')) { "$old;$Folder" } else { "$old$Folder" }
    $key.SetValue('Path', $new, $kind)
} elseif ($Do -eq 'remove' -and $has) {
    $key.SetValue('Path', (@($parts | Where-Object { $_ -ne $Folder }) -join ';'), $kind)
}
$key.Close()
