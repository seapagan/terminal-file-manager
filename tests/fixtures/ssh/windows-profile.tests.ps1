# Exercise the cleanup state machine without creating accounts or mounting
# real registry hives, including when run from a developer's Windows host.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-profile.ps1')

$script:fixtureSid = 'S-1-5-21-11-22-33-1001'
$script:scope = @{ Sid = $script:fixtureSid; Name = 'tfmssh123456abcdef'; Path = 'C:\Users\tfmssh123456abcdef' }
function Initialize-FixtureProfileTest {
    $script:present = $true
    $script:blocked = $false
    $script:loadedPolls = 0
    $script:registered = $script:scope.Path
    $script:pendingDeletion = $false
    $script:calls = 0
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
    [pscustomobject] @{ Name = $script:scope.Name }
}

function Get-FixtureWindowsProfileProcessId {
    param($Scope, [string] $ServerDirectory)
    if ($Scope.Sid -ne $script:fixtureSid -or $ServerDirectory -ne 'fixture-preview') { throw 'Unexpected process scope.' }
    if ($script:blocked) { 714 }
}

function Get-TestFixtureCimProfile {
    param($ClassName, $Filter, $OperationTimeoutSec)
    if ($ClassName -ne 'Win32_UserProfile' -or $Filter -ne "SID = '$script:fixtureSid'" -or $OperationTimeoutSec -ne 5) {
        throw 'Unexpected CIM query.'
    }
    if ($script:present) {
        $loaded = $script:loadedPolls -gt 0
        if ($loaded) { $script:loadedPolls-- }
        [pscustomobject] @{ LocalPath = $script:scope.Path; Loaded = $loaded; Special = $false }
    }
}

function Get-TestFixtureRegistryValue {
    param($LiteralPath, $Name)
    if ($LiteralPath -ne "$script:fixtureProfileList\$script:fixtureSid" -or $Name -ne 'ProfileImagePath') {
        throw 'Unexpected profile registration query.'
    }
    $script:registered
}

function Test-FixtureResourcePath {
    param($LiteralPath)
    if ($LiteralPath -notin @($script:scope.Path, "$script:fixtureProfileList\$script:fixtureSid")) {
        throw 'Unexpected cleanup path.'
    }
    $script:present
}

function Remove-TestFixtureCimProfile {
    [CmdletBinding(SupportsShouldProcess)]
    param($InputObject, $OperationTimeoutSec)
    if ($InputObject.Loaded -or $OperationTimeoutSec -ne 5) { throw 'Profile still in use.' }
    if ($PSCmdlet.ShouldProcess($InputObject.LocalPath)) {
        $script:calls++
        if ($script:pendingDeletion) {
            $script:pendingDeletion = $false
            throw 'Transient profile deletion failure.'
        }
        $script:present = $false
    }
}

# Shadow Windows cmdlets only in this standalone test script's scope.
Set-Alias -Scope Script -Name Get-LocalUser -Value Get-TestFixtureAccount
Set-Alias -Scope Script -Name Get-CimInstance -Value Get-TestFixtureCimProfile
Set-Alias -Scope Script -Name Get-ItemPropertyValue -Value Get-TestFixtureRegistryValue
Set-Alias -Scope Script -Name Test-Path -Value Test-FixtureResourcePath
Set-Alias -Scope Script -Name Remove-CimInstance -Value Remove-TestFixtureCimProfile

Initialize-FixtureProfileTest
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -ServerDirectory fixture-preview -DaemonRetired $false -Seconds 0
} '*retirement was not verified*'
if ($script:calls) { throw 'Touched the profile before daemon retirement.' }

Initialize-FixtureProfileTest
$script:blocked = $true
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -ServerDirectory fixture-preview -DaemonRetired $true -Seconds 0
} '*still running: 714*'
if ($script:calls) { throw 'Touched the profile with an active fixture process.' }

Initialize-FixtureProfileTest
$script:registered = 'D:\Users\another-account'
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -ServerDirectory fixture-preview -DaemonRetired $true -Seconds 0
} '*does not match the disposable home*'
if ($script:calls) { throw 'Tried deleting a profile with a different registration.' }

Initialize-FixtureProfileTest
$script:loadedPolls = 2
Assert-FixtureProfileFailure {
    Wait-FixtureWindowsProfileRelease -Scope $script:scope -Seconds 0
} '*before daemon shutdown*'
Wait-FixtureWindowsProfileRelease -Scope $script:scope -Seconds 5
if ($script:calls) { throw 'Waiting for OpenSSH must not delete the profile.' }

Initialize-FixtureProfileTest
$script:loadedPolls = 1
Assert-FixtureProfileFailure {
    Remove-FixtureWindowsProfile -Scope $script:scope -ServerDirectory fixture-preview -DaemonRetired $true -Seconds 0
} '*profile loaded: True*'
if ($script:calls) { throw 'Attempted removal while the profile provider reported loaded.' }

Initialize-FixtureProfileTest
$script:pendingDeletion = $true
Remove-FixtureWindowsProfile -Scope $script:scope -ServerDirectory fixture-preview -DaemonRetired $true -Seconds 5
if ($script:present -or $script:calls -ne 2) { throw 'Expected ordinary profile deletion and one retry.' }
Write-Output 'Windows SSH profile lifecycle checks passed.'
