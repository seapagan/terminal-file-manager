# Win32 OpenSSH 8.1 and 9.5 discard LoadUserProfileW's hProfile. Reaping
# their workers closes process handles but does not balance the profile load.
$script:fixtureProfileList = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'

function Get-FixtureWindowsHiveMountTable {
    param([string] $Sid)
    $list = Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\hivelist'
    $mounts = [ordered]@{}
    foreach ($name in @("${Sid}_Classes", $Sid)) {
        $entry = $list.PSObject.Properties["\REGISTRY\USER\$name"]
        if ($entry) { $mounts[$name] = $entry.Value }
    }
    return $mounts
}

function Get-FixtureWindowsProfileScope {
    param($Account)
    $sid = $Account.SID.Value
    $name = $Account.Name
    if ($name -cnotmatch '^tfmssh[0-9a-f]{12}$' -or $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$') {
        throw 'Expected a newly created local SSH fixture account.'
    }
    $profiles = Get-ItemPropertyValue -LiteralPath $script:fixtureProfileList -Name ProfilesDirectory
    $path = Join-Path ([Environment]::ExpandEnvironmentVariables($profiles)) $name
    if ((Test-Path -LiteralPath $path) -or (Test-Path -LiteralPath "$script:fixtureProfileList\$sid") -or
        (Get-FixtureWindowsHiveMountTable -Sid $sid).Count) {
        throw "Profile resources already exist for fixture SID $sid."
    }
    return @{ Sid = $sid; Name = $name; Path = $path }
}

function Get-FixtureWindowsHiveFileTable {
    param($Scope)
    $drive = [IO.Path]::GetPathRoot($Scope.Path).TrimEnd('\')
    if ($drive -notmatch '^[A-Z]:$') { throw 'Expected a local drive for the fixture profile.' }
    $volumes = & "$env:SystemRoot\System32\fltmc.exe" volumes
    $drivePattern = [regex]::Escape($drive)
    $match = $volumes | Select-String -Pattern "^\s*$drivePattern\s+(\\Device\\\S+)\s"
    if ($LASTEXITCODE -ne 0 -or @($match).Count -ne 1) {
        throw "Could not map fixture profile drive $drive to a Windows volume."
    }
    $base = $match.Matches[0].Groups[1].Value + $Scope.Path.Substring($drive.Length)
    return @{
        $Scope.Sid = "$base\NTUSER.DAT"
        "$($Scope.Sid)_Classes" = "$base\AppData\Local\Microsoft\Windows\UsrClass.dat"
    }
}

function Get-FixtureWindowsProfileProcessId {
    param($Scope, [string] $Config)
    $account = "$env:COMPUTERNAME\$($Scope.Name)"
    Get-Process -IncludeUserName | Where-Object UserName -IEQ $account | ForEach-Object Id
    if (-not $Config) { return }
    # Win32 listener, re-exec and privilege-separated children retain -f.
    $filter = "Name = 'sshd.exe' OR Name = 'sshd-session.exe' OR Name = 'sshd-auth.exe'"
    $configPath = $Config.Replace('/', '\')
    Get-CimInstance -ClassName Win32_Process -Filter $filter -OperationTimeoutSec 5 |
        Where-Object { $_.CommandLine -and $_.CommandLine.Replace('/', '\').Contains($configPath, [StringComparison]::OrdinalIgnoreCase) } |
        ForEach-Object ProcessId
}

function Assert-FixtureWindowsProfileOwnership {
    param($Scope, $UserProfile, $Mounts)
    $profileKey = "$script:fixtureProfileList\$($Scope.Sid)"
    if (-not ($UserProfile -or $Mounts.Count -or (Test-Path -LiteralPath $profileKey))) { return }
    $registered = Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath
    if ([Environment]::ExpandEnvironmentVariables($registered) -ine $Scope.Path -or
        ($UserProfile -and ($UserProfile.Special -or $UserProfile.LocalPath -ine $Scope.Path))) {
        throw "Profile registration does not match the disposable home for $($Scope.Sid)."
    }
    if ($Mounts.Count) {
        $files = Get-FixtureWindowsHiveFileTable -Scope $Scope
        foreach ($name in $Mounts.Keys) {
            if ($Mounts[$name] -ine $files[$name]) {
                throw "Refusing to unload $name because its backing file does not match the disposable profile."
            }
        }
    }
}

function Remove-FixtureWindowsProfile {
    [CmdletBinding(SupportsShouldProcess)]
    param($Scope, [string] $Config, [bool] $DaemonRetired, [int] $Seconds = 25)
    if (-not $PSCmdlet.ShouldProcess($Scope.Sid, 'Remove disposable SSH user profile')) { return }
    if (-not $DaemonRetired) { throw 'Windows SSH task and listener retirement was not verified.' }
    $account = Get-LocalUser -SID $Scope.Sid
    if ($account.Name -cne $Scope.Name) { throw 'Windows fixture account identity changed.' }
    Disable-LocalUser -SID $Scope.Sid
    if ((Get-LocalUser -SID $Scope.Sid).Enabled) { throw 'Windows fixture account remains enabled.' }

    $filter = "SID = '$($Scope.Sid)'"
    $profileKey = "$script:fixtureProfileList\$($Scope.Sid)"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $processes = @(Get-FixtureWindowsProfileProcessId -Scope $Scope -Config $Config)
        $userProfile = Get-CimInstance -ClassName Win32_UserProfile -Filter $filter -OperationTimeoutSec 5
        $mounts = Get-FixtureWindowsHiveMountTable -Sid $Scope.Sid
        Assert-FixtureWindowsProfileOwnership -Scope $Scope -UserProfile $userProfile -Mounts $mounts
        if ($processes) {
            $last = "fixture processes still running: $($processes -join ', ')"
        }
        elseif ($mounts.Count) {
            $last = "profile hive mounts still present: $($mounts.Keys -join ', ')"
            try {
                # Ordinary reg unload refuses open handles. Release classes
                # first and stop at the first error so neither hive is forced.
                foreach ($name in $mounts.Keys) {
                    $info = Get-ProcessInfo -Program "$env:SystemRoot\System32\reg.exe" -Arguments @('unload', "HKU\$name")
                    Invoke-Bounded -Info $info -Seconds 5
                    Write-Output "Released disposable Windows hive $name."
                }
            }
            catch { $last = $_.ToString() }
        }
        elseif ($userProfile) {
            $last = 'the profile provider has not deleted the profile'
            if (-not $userProfile.Loaded) {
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
