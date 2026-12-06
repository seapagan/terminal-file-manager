# Exercise the cleanup state machine without creating accounts or mounting
# real registry hives, including when run from a developer's Windows host.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-profile.ps1')

$script:fixtureSid = 'S-1-5-21-11-22-33-1001'
$script:scope = @{ Sid = $script:fixtureSid; Name = 'tfmssh123456abcdef'; Path = 'C:\Users\tfmssh123456abcdef' }
$script:files = @{
    $script:fixtureSid = '\Device\HarddiskVolume2\Users\tfmssh123456abcdef\NTUSER.DAT'
    "${script:fixtureSid}_Classes" = '\Device\HarddiskVolume2\Users\tfmssh123456abcdef\AppData\Local\Microsoft\Windows\UsrClass.dat'
}

function Initialize-FixtureProfileTest {
    $script:enabled = $true
    $script:present = $true
    $script:blocked = $false
    $script:pendingHandle = $false
    $script:staleLoaded = $false
    $script:calls = [Collections.Generic.List[string]]::new()
    $script:mounts = [ordered]@{}
    foreach ($mount in @("${script:fixtureSid}_Classes", $script:fixtureSid)) {
        $script:mounts[$mount] = $script:files[$mount]
    }
}

function Assert-FixtureProfileFailure {
    param([scriptblock] $Body, [string] $Pattern)
    try { & $Body }
    catch {
        if ($_ -notlike $Pattern) { throw }
        return
    }
    throw "Expected fixture cleanup failure matching $Pattern."
}

function Get-TestFixtureAccount {
    param($Sid)
    if ($Sid -ne $script:fixtureSid) { throw 'Unexpected account SID lookup.' }
    [pscustomobject] @{ Name = $script:scope.Name; Enabled = $script:enabled }
}

function Disable-TestFixtureAccount {
    [CmdletBinding(SupportsShouldProcess)]
    param($Sid)
    if ($Sid -ne $script:fixtureSid) { throw 'Unexpected account SID disable.' }
    if ($PSCmdlet.ShouldProcess($Sid)) { $script:enabled = $false }
}

function Get-FixtureWindowsProfileProcessId {
    param($Scope, [string] $Config)
    if ($Scope.Sid -ne $script:fixtureSid -or $Config -ne 'fixture.conf') { throw 'Unexpected process scope.' }
    if ($script:blocked) { 714 }
}

function Get-TestFixtureCimProfile {
    param($ClassName, $Filter, $OperationTimeoutSec)
    if ($ClassName -ne 'Win32_UserProfile' -or $Filter -ne "SID = '$script:fixtureSid'" -or $OperationTimeoutSec -ne 5) {
        throw 'Unexpected CIM query.'
    }
    if ($script:present) {
        [pscustomobject] @{ LocalPath = $script:scope.Path; Loaded = ($script:staleLoaded -or $script:mounts.Count -gt 0); Special = $false }
    }
}

function Get-FixtureWindowsHiveMountTable {
    param($Sid)
    if ($Sid -ne $script:fixtureSid) { throw 'Unexpected hive SID.' }
    $snapshot = [ordered]@{}
    foreach ($mount in $script:mounts.Keys) { $snapshot[$mount] = $script:mounts[$mount] }
    $snapshot
}

function Get-FixtureWindowsHiveFileTable {
    param($Scope)
    if ($Scope.Path -ne $script:scope.Path) { throw 'Unexpected profile path.' }
    $script:files
}

function Get-TestFixtureRegistryValue {
    param($LiteralPath, $Name)
    if ($LiteralPath -ne "$script:fixtureProfileList\$script:fixtureSid" -or $Name -ne 'ProfileImagePath') {
        throw 'Unexpected profile registration query.'
    }
    $script:scope.Path
}

function Test-FixtureResourcePath {
    param($LiteralPath)
    if ($LiteralPath -notin @($script:scope.Path, "$script:fixtureProfileList\$script:fixtureSid")) {
        throw 'Unexpected cleanup path.'
    }
    $script:present
}

function Get-ProcessInfo {
    param([string] $Program, [string[]] $Arguments)
    if (-not $Program.EndsWith('\System32\reg.exe') -or $Arguments.Count -ne 2 -or $Arguments[0] -ne 'unload') {
        throw 'Expected ordinary reg unload with one exact target.'
    }
    $Arguments[1]
}

function Invoke-Bounded {
    param([string] $Info, [int] $Seconds)
    $mount = $Info.Substring(4)
    if ($script:enabled -or $script:blocked -or $Info -notlike 'HKU\*' -or $Seconds -ne 5 -or
        -not $script:mounts.Contains($mount)) { throw 'Unsafe registry release attempted.' }
    $script:calls.Add($mount)
    if ($script:pendingHandle) {
        $script:pendingHandle = $false
        throw 'The hive still has an open handle.'
    }
    $script:mounts.Remove($mount)
}

function Remove-TestFixtureCimProfile {
    [CmdletBinding(SupportsShouldProcess)]
    param($InputObject, $OperationTimeoutSec)
    if ($script:enabled -or $InputObject.Loaded -or $OperationTimeoutSec -ne 5) { throw 'Profile still in use.' }
    if ($PSCmdlet.ShouldProcess($InputObject.LocalPath)) {
        $script:calls.Add('delete profile')
        $script:present = $false
    }
}

# Shadow Windows cmdlets only in this standalone test script's scope.
Set-Alias -Scope Script -Name Get-LocalUser -Value Get-TestFixtureAccount
Set-Alias -Scope Script -Name Disable-LocalUser -Value Disable-TestFixtureAccount
Set-Alias -Scope Script -Name Get-CimInstance -Value Get-TestFixtureCimProfile
Set-Alias -Scope Script -Name Get-ItemPropertyValue -Value Get-TestFixtureRegistryValue
Set-Alias -Scope Script -Name Test-Path -Value Test-FixtureResourcePath
Set-Alias -Scope Script -Name Remove-CimInstance -Value Remove-TestFixtureCimProfile

Initialize-FixtureProfileTest
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -Config fixture.conf -DaemonRetired $false -Seconds 0
} '*retirement was not verified*'
if (-not $script:enabled -or $script:calls.Count) { throw 'Touched the profile before daemon retirement.' }

Initialize-FixtureProfileTest
$script:blocked = $true
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -Config fixture.conf -DaemonRetired $true -Seconds 0
} '*still running: 714*'
if ($script:calls.Count) { throw 'Touched the profile with an active fixture process.' }

Initialize-FixtureProfileTest
$script:mounts[$script:fixtureSid] = '\Device\HarddiskVolume3\Users\tfmssh123456abcdef\NTUSER.DAT'
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -Config fixture.conf -DaemonRetired $true -Seconds 0
} '*backing file does not match*'
if ($script:calls.Count) { throw 'Released a hive before validating all mount backing files.' }

Initialize-FixtureProfileTest
$script:mounts.Clear()
$script:staleLoaded = $true
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -Config fixture.conf -DaemonRetired $true -Seconds 0
} '*profile provider has not deleted*'
if ($script:calls.Count) { throw 'Attempted removal while the profile provider reported loaded.' }

Initialize-FixtureProfileTest
$script:pendingHandle = $true
Remove-FixtureWindowsProfile -Scope $script:scope -Config fixture.conf -DaemonRetired $true -Seconds 5
$classes = "${script:fixtureSid}_Classes"
if ($script:present -or ($script:calls -join ',') -ne "$classes,$classes,$script:fixtureSid,delete profile") {
    throw "Unexpected profile release order: $($script:calls -join ', ')."
}
Write-Output 'Windows SSH profile lifecycle checks passed.'
