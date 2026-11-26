[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('add','remove')][string]$Mode,
    [Parameter(Mandatory)][string]$Directory
)

$ErrorActionPreference = 'Stop'
$registry = [Microsoft.Win32.Registry]::CurrentUser
$environment = $registry.CreateSubKey('Environment')
$installer = $registry.CreateSubKey('Software\UIAInspector\OptionalCli')
try {
    $path = $environment.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $kind = if ($null -eq $path) { [Microsoft.Win32.RegistryValueKind]::ExpandString } else { $environment.GetValueKind('Path') }
    $owned = $installer.GetValue('OwnedPath')
    $wasAbsent = $installer.GetValue('PathWasAbsent', 0) -eq 1
    $entries = [Collections.Generic.List[string]]::new()
    if ($null -ne $path) { $entries.AddRange([string[]]$path.Split(';')) }
    $directoryPath = $Directory.TrimEnd('\')
    $changed = $false

    if ($owned -and ($Mode -eq 'remove' -or $owned -ine $directoryPath)) {
        $index = $entries.FindLastIndex([Predicate[string]]{ param($entry) $entry -ceq $owned })
        if ($index -ge 0) {
            $entries.RemoveAt($index)
            $changed = $true
        }
        $installer.DeleteValue('OwnedPath', $false)
        $installer.DeleteValue('PathWasAbsent', $false)
        $owned = $null
    }
    if ($Mode -eq 'add' -and -not $owned) {
        $alreadyOnPath = $entries.Exists([Predicate[string]]{
            param($entry)
            [Environment]::ExpandEnvironmentVariables($entry.Trim().Trim('"')).TrimEnd('\') -ieq $directoryPath
        })
        if (-not $alreadyOnPath) {
            $entries.Add($directoryPath)
            $installer.SetValue('OwnedPath', $directoryPath)
            $installer.SetValue('PathWasAbsent', [int]($null -eq $path -or $wasAbsent))
            $changed = $true
        }
    }
    if ($changed) {
        if ($entries.Count -eq 0 -and $wasAbsent) { $environment.DeleteValue('Path', $false) }
        else { $environment.SetValue('Path', ($entries -join ';'), $kind) }
    }
} finally {
    $environment.Dispose()
    $installer.Dispose()
}
