$script:fixtureProfileList = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'

function Get-FixtureWindowsProfileScope {
    param($Account)
    $sid = $Account.SID.Value
    $name = $Account.Name
    if ($name -cnotmatch '^tfmssh[0-9a-f]{12}$' -or $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$') {
        throw 'Expected a newly created local SSH fixture account.'
    }
    $profiles = Get-ItemPropertyValue -LiteralPath $script:fixtureProfileList -Name ProfilesDirectory
    $path = Join-Path ([Environment]::ExpandEnvironmentVariables($profiles)) $name
    if ((Test-Path -LiteralPath $path) -or (Test-Path -LiteralPath "$script:fixtureProfileList\$sid")) {
        throw "Profile resources already exist for fixture SID $sid."
    }
    return @{ Sid = $sid; Name = $name; Path = $path }
}

function Get-FixtureWindowsProfileProcessId {
    param($Scope, [string] $ServerDirectory)
    $account = "$env:COMPUTERNAME\$($Scope.Name)"
    Get-Process -IncludeUserName | Where-Object UserName -IEQ $account | ForEach-Object Id
    $filter = "Name = 'sshd.exe' OR Name = 'sshd-session.exe' OR Name = 'sshd-auth.exe'"
    $privatePath = $ServerDirectory.Replace('/', '\') + '\'
    Get-CimInstance -ClassName Win32_Process -Filter $filter -OperationTimeoutSec 5 |
        Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($privatePath, [StringComparison]::OrdinalIgnoreCase) } |
        ForEach-Object ProcessId
}

function Wait-FixtureWindowsProfileRelease {
    param($Scope, [int] $Seconds = 10)
    # Let OpenSSH reap its session children before stopping the listener.
    $filter = "SID = '$($Scope.Sid)'"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $userProfile = Get-CimInstance -ClassName Win32_UserProfile -Filter $filter -OperationTimeoutSec 5
        if (-not $userProfile.Loaded -and -not ($userProfile.RefCount -gt 0)) { return }
        Start-Sleep -Milliseconds 250
    } while ($watch.Elapsed.TotalSeconds -lt $Seconds)
    throw "OpenSSH did not release the disposable profile $($Scope.Sid) before daemon shutdown."
}

function Remove-FixtureWindowsProfile {
    [CmdletBinding(SupportsShouldProcess)]
    param($Scope, [string] $ServerDirectory, [bool] $DaemonRetired, [int] $Seconds = 25)
    if (-not $PSCmdlet.ShouldProcess($Scope.Sid, 'Remove disposable SSH user profile')) { return }
    if (-not $DaemonRetired) { throw 'Windows SSH task and listener retirement was not verified.' }
    $account = Get-LocalUser -SID $Scope.Sid
    if ($account.Name -cne $Scope.Name) { throw 'Windows fixture account identity changed.' }
    $filter = "SID = '$($Scope.Sid)'"
    $profileKey = "$script:fixtureProfileList\$($Scope.Sid)"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $processes = @(Get-FixtureWindowsProfileProcessId -Scope $Scope -ServerDirectory $ServerDirectory)
        $userProfile = Get-CimInstance -ClassName Win32_UserProfile -Filter $filter -OperationTimeoutSec 5
        if ($processes) {
            $last = "fixture processes still running: $($processes -join ', ')"
        }
        elseif ($userProfile) {
            $registered = Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath
            if ([Environment]::ExpandEnvironmentVariables($registered) -ine $Scope.Path -or
                $userProfile.Special -or $userProfile.LocalPath -ine $Scope.Path) {
                throw "Profile registration does not match the disposable home for $($Scope.Sid)."
            }
            $last = "profile loaded: $($userProfile.Loaded), references: $($userProfile.RefCount)"
            if (-not $userProfile.Loaded -and -not ($userProfile.RefCount -gt 0)) {
                try { Remove-CimInstance -InputObject $userProfile -OperationTimeoutSec 5 }
                catch { $last = $_.ToString() }
            }
        }
        elseif ((Test-Path -LiteralPath $Scope.Path) -or (Test-Path -LiteralPath $profileKey)) {
            $last = 'profile directory or registration still exists'
        }
        else { return }
        Start-Sleep -Milliseconds 250
    } while ($watch.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timed out removing SSH fixture profile $($Scope.Sid) ($last)."
}
