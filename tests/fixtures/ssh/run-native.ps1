# Run the shared interoperability contract against a private native OpenSSH daemon.
param(
    [switch] $IsolatedPassword,
    [switch] $HostedPassword,
    [switch] $Writable,
    [switch] $CompareWindowsProfile,
    [Parameter(DontShow)] [string] $IsolatedContract
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$passwordUser = 'tfm-native-password'
$passwordFile = '/run/tfm-native-password'

if ($Writable -and ($IsolatedPassword -or $IsolatedContract)) {
    throw 'Writable fixture testing requires the native loopback fixture.'
}

if ($HostedPassword -and ($IsolatedPassword -or $IsolatedContract -or
        -not ($IsMacOS -or $IsWindows) -or $env:GITHUB_ACTIONS -cne 'true' -or
        $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch')) {
    throw 'Hosted password testing requires an explicit dispatch on a disposable GitHub-hosted macOS or Windows runner.'
}
if ($CompareWindowsProfile -and (-not $IsWindows -or -not $HostedPassword -or -not $Writable)) {
    throw 'Windows profile comparison requires the writable disposable Windows fixture.'
}

function Get-CargoExecutable {
    param([string] $Target, [string[]] $CargoArguments)
    $artifacts = & cargo @CargoArguments --locked --message-format=json
    $status = $LASTEXITCODE
    $messages = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ }
    if ($status -ne 0) {
        $messages | Where-Object reason -eq 'compiler-message' | ForEach-Object { $_.message.rendered }
        throw "Cargo could not build $Target."
    }
    $executable = $messages |
        Where-Object { $_.executable -and $_.target.name -ceq $Target } |
        Select-Object -ExpandProperty executable
    if (@($executable).Count -ne 1) { throw "Expected one Cargo executable for $Target." }
    return $executable
}

function Get-ProcessInfo {
    param([string] $Program, [string[]] $Arguments, [hashtable] $Environment = @{})
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    foreach ($name in $Environment.Keys) { $info.Environment[$name] = $Environment[$name] }
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    return $info
}

function Invoke-Bounded {
    param([Diagnostics.ProcessStartInfo] $Info, [int] $Seconds = 15, [int] $ExpectedTests, [string] $InputLine)
    if ($ExpectedTests) { $Info.RedirectStandardOutput = $true }
    $process = [Diagnostics.Process]::Start($Info)
    try {
        if ($InputLine) { $process.StandardInput.WriteLine($InputLine) }
        $process.StandardInput.Close()
        if ($ExpectedTests) { $output = $process.StandardOutput.ReadToEndAsync() }
        $watch = [Diagnostics.Stopwatch]::StartNew()
        while (-not $process.WaitForExit(100)) {
            if ($watch.Elapsed.TotalSeconds -ge $Seconds) { throw "Timed out running $($Info.FileName)." }
        }
        if ($ExpectedTests) {
            $text = $output.GetAwaiter().GetResult()
            Write-Output $text
            if ([regex]::Matches($text, "(?m)^test result: ok\. $ExpectedTests passed; 0 failed; 0 ignored;").Count -ne 1) {
                throw "Expected $ExpectedTests successful native OpenSSH scenarios."
            }
        }
        if ($process.ExitCode -ne 0) { throw "$($Info.FileName) exited with status $($process.ExitCode)." }
    }
    finally {
        Close-FixtureProcess -Process $process
    }
}

function Close-FixtureProcess {
    param([Diagnostics.Process] $Process)
    if (-not $Process) { return }
    try {
        if (-not $Process.HasExited) {
            $Process.Kill($true)
            if (-not $Process.WaitForExit(5000)) { throw "Could not stop $($Process.StartInfo.FileName)." }
        }
    }
    finally { $Process.Dispose() }
}

function Wait-OpenSsh {
    param([int] $Port, [Diagnostics.Process] $Server)
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 15 -and (-not $Server -or -not $Server.HasExited)) {
        $client = [Net.Sockets.TcpClient]::new()
        try {
            $client.Connect([Net.IPAddress]::Loopback, $Port)
            $client.ReceiveTimeout = 500
            $reader = [IO.StreamReader]::new($client.GetStream())
            $banner = $reader.ReadLine()
            if ($banner -clike 'SSH-2.0-*') { return $banner }
        }
        catch [Net.Sockets.SocketException], [IO.IOException] { Write-Verbose -Message $_.Exception.Message }
        finally { $client.Dispose() }
        Start-Sleep -Milliseconds 100
    }
    throw 'The loopback OpenSSH fixture did not become ready.'
}

function Invoke-IsolatedPasswordFixture {
    param([string] $Contract)
    $bubblewrap = (Get-Command -Name bwrap -CommandType Application | Select-Object -First 1).Source
    $openssl = (Get-Command -Name openssl -CommandType Application | Select-Object -First 1).Source
    $fixtureUserId = & id -u
    $fixtureGroupId = & id -g
    $credentials = & mktemp -d /tmp/tfm-ssh-auth.XXXXXXXX
    if ($LASTEXITCODE -ne 0) { throw 'Could not create the private credential directory.' }
    try {
        $password = [Guid]::NewGuid().ToString('N')
        $hash = $password | & $openssl passwd -6 -stdin
        if ($LASTEXITCODE -ne 0 -or $hash -cnotmatch '^\$6\$') { throw 'Could not hash the fixture password.' }
        $etc = "$credentials/etc"
        [IO.Directory]::CreateDirectory($etc) | Out-Null
        [IO.File]::WriteAllText("$etc/passwd", "${passwordUser}:x:${fixtureUserId}:${fixtureGroupId}:Fixture:/tmp/home:/bin/sh`n")
        [IO.File]::WriteAllText("$etc/group", "fixture:x:${fixtureGroupId}:`n")
        [IO.File]::WriteAllText("$etc/shadow", "${passwordUser}:${hash}:20000:0:99999:7:::`n")
        [IO.File]::WriteAllText("$etc/nsswitch.conf", "passwd: files`ngroup: files`nshadow: files`nhosts: files`n")
        [IO.File]::WriteAllText("$credentials/password", $password)

        # Include the built tfm binary used by the contract's terminal scenarios.
        $build = Split-Path -Parent (Split-Path -Parent $Contract)
        $arguments = @(
            '--unshare-all', '--unshare-user', '--die-with-parent', '--new-session', '--clearenv',
            '--uid', $fixtureUserId, '--gid', $fixtureGroupId,
            '--ro-bind', '/usr', '/usr', '--ro-bind', '/bin', '/bin', '--ro-bind', '/sbin', '/sbin',
            '--ro-bind', '/lib', '/lib', '--ro-bind-try', '/lib64', '/lib64',
            '--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp', '--dir', '/tmp/home', '--dir', '/run/sshd',
            '--ro-bind', $etc, '/etc', '--ro-bind', "$credentials/password", $passwordFile,
            '--ro-bind', $PSHOME, $PSHOME, '--ro-bind', $PSScriptRoot, $PSScriptRoot, '--ro-bind', $build, $build,
            '--chdir', '/tmp/home', '--setenv', 'HOME', '/tmp/home', '--setenv', 'PATH', '/usr/sbin:/usr/bin',
            [Environment]::ProcessPath, '-NoProfile', '-File', $PSCommandPath, '-IsolatedPassword',
            '-IsolatedContract', $Contract
        )
        Invoke-Bounded -Info (Get-ProcessInfo -Program $bubblewrap -Arguments $arguments) -Seconds 120
    }
    finally { Remove-Item -LiteralPath $credentials -Recurse -Force }
}

function Invoke-FixtureSudo {
    param([string[]] $Command, [string] $InputLine)
    $info = Get-ProcessInfo -Program /usr/bin/sudo -Arguments (@('-n', '--') + $Command)
    Invoke-Bounded -Info $info -InputLine $InputLine
}

function New-MacFixtureAccount {
    [CmdletBinding(SupportsShouldProcess)]
    param([string] $Name, [string] $HomeDirectory, [string] $Secret)
    if (-not $PSCmdlet.ShouldProcess($Name, 'Create disposable macOS SSH account')) { return }
    $record = "/Users/$Name"
    $accounts = & /usr/bin/dscl . -list /Users UniqueID
    if ($LASTEXITCODE -ne 0 -or -not $accounts -or $accounts -match "^$Name\s") {
        throw 'Could not reserve a new fixture account name.'
    }
    $uid = [Security.Cryptography.RandomNumberGenerator]::GetInt32(20000, 60000)
    if ($accounts -match "\s$uid$") { throw 'Could not reserve an unused fixture account UID.' }
    try {
        Invoke-FixtureSudo @('/usr/bin/dscl', '.', '-create', $record)
        foreach ($attribute in @(
                @('UniqueID', "$uid"), @('GeneratedUID', [Guid]::NewGuid().ToString().ToUpperInvariant()),
                @('PrimaryGroupID', '20'), @('UserShell', '/bin/sh'),
                @('NFSHomeDirectory', $HomeDirectory), @('RealName', 'SSH Interoperability Fixture'))) {
            Invoke-FixtureSudo (@('/usr/bin/dscl', '.', '-create', $record) + $attribute)
        }
        # Keep the password out of sudo's logged arguments.
        Invoke-FixtureSudo @('/usr/bin/dscl', '.') -InputLine "passwd $record $Secret"
        $groups = & /usr/bin/id -G $Name
        if ($LASTEXITCODE -ne 0 -or ($groups -split ' ') -contains '80') {
            throw 'Expected an unprivileged macOS fixture account.'
        }
    }
    catch {
        Invoke-FixtureSudo @('/usr/bin/dscl', '.', '-delete', $record)
        throw
    }
}

function New-WindowsFixtureAccount {
    [CmdletBinding(SupportsShouldProcess)]
    param([string] $Name, [string] $Secret)
    if (-not $PSCmdlet.ShouldProcess($Name, 'Create disposable Windows SSH account')) { return }
    $secure = [Security.SecureString]::new()
    try {
        foreach ($character in $Secret.ToCharArray()) { $secure.AppendChar($character) }
        $secure.MakeReadOnly()
        return New-LocalUser -Name $Name -Password $secure -Description 'SSH Interoperability Fixture'
    }
    finally { $secure.Dispose() }
}

function Get-FixtureMacSshMembership {
    param([string] $Name, [string] $Group = 'com.apple.access_ssh')
    $groups = & /usr/bin/dscl . -list /Groups
    if ($LASTEXITCODE -ne 0) { throw 'Could not inspect local macOS SSH authorization.' }
    if ($groups -cnotcontains $group) { return 'absent' }

    $answer = & /usr/sbin/dseditgroup -o checkmember -n /Local/Default -m $Name $group
    if ($answer -cmatch '^yes\b') { return 'member' }
    if ($answer -cmatch '^no\b') { return 'nonmember' }
    throw "Could not determine SSH service ACL membership for $Name."
}

function Set-FixtureMacSshMembership {
    [CmdletBinding(SupportsShouldProcess)]
    param([string] $Name, [switch] $Remove)
    $group = 'com.apple.access_ssh'
    if (-not $PSCmdlet.ShouldProcess($Name, "Edit disposable membership in $group")) { return }
    $expected = if ($Remove) { 'nonmember' } else { 'member' }
    $flag = if ($Remove) { '-d' } else { '-a' }
    if ((Get-FixtureMacSshMembership -Name $Name) -eq $expected) { return }
    Invoke-FixtureSudo @('/usr/sbin/dseditgroup', '-o', 'edit', '-n', '/Local/Default', $flag, $Name, '-t', 'user', $group)
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ((Get-FixtureMacSshMembership -Name $Name) -eq $expected) { return }
        Start-Sleep -Milliseconds 250
    } while ($watch.Elapsed.TotalSeconds -lt 5)
    throw "Expected $Name to be $expected of $group."
}

function Get-FixtureSftpProbe {
    param([string] $Name, [int] $Port, [string] $Root, [string] $Program = '/usr/bin/sftp',
        [string] $Config = '/dev/null', [string] $Batch = '/dev/null', [string[]] $Options = @())
    $pin = "$Root/known-hosts-probe"
    $arguments = @(
        '-F', $Config, '-b', $Batch, '-P', "$Port", '-i', "$Root/client",
        '-o', "UserKnownHostsFile=$pin", '-o', "GlobalKnownHostsFile=$Config",
        '-o', 'StrictHostKeyChecking=yes', '-o', 'IdentityAgent=none', '-o', 'IdentitiesOnly=yes',
        '-o', 'PreferredAuthentications=publickey', '-o', 'ConnectTimeout=5'
    )
    Get-ProcessInfo -Program $Program -Arguments ($arguments + $Options + "$Name@127.0.0.1")
}

function Initialize-WindowsFixtureSftp {
    param($Scope, [int] $Port, [string] $Root, [string] $ClientDirectory, [string] $Marker, [switch] $Compare)
    $config = "$Root/probe-config"
    [IO.File]::WriteAllText($config, '')
    $options = @('-S', "$ClientDirectory/ssh.exe")
    $phases = @('cold')
    if ($Compare) {
        $options += '-v'
        $phases += 'initialized'
    }
    foreach ($phase in $phases) {
        $download = "$Root/probe-marker-$phase"
        $batch = "$Root/probe-batch"
        [IO.File]::WriteAllText($batch, "get suite/staging/writable-marker `"$download`"`n")
        $probe = Get-FixtureSftpProbe -Name $Scope.Name -Port $Port -Root $Root -Program "$ClientDirectory/sftp.exe" -Config $config -Batch $batch -Options $options
        Write-Output "Stock OpenSSH SFTP starting on the $phase Windows profile."
        $watch = [Diagnostics.Stopwatch]::StartNew()
        Invoke-Bounded -Info $probe -Seconds 45
        Write-Output ("Stock OpenSSH SFTP completed on the {0} profile in {1:F2} s." -f $phase, $watch.Elapsed.TotalSeconds)
        if ([IO.File]::ReadAllText($download) -cne $Marker) { throw 'Stock OpenSSH read an unexpected fixture marker.' }
        $userProfile = Get-CimInstance -ClassName Win32_UserProfile -Filter "SID = '$($Scope.Sid)'" -OperationTimeoutSec 5
        if (-not $userProfile -or $userProfile.Special -or $userProfile.LocalPath -ine $Scope.Path) {
            throw 'Stock OpenSSH did not initialize the registered disposable Windows profile.'
        }
        Wait-FixtureWindowsProfileRelease -Scope $Scope
    }
}

function Confirm-MacFixtureAuthorization {
    param([string] $Name, [Diagnostics.ProcessStartInfo] $Probe, [string] $Log, [ref] $MembershipOwned)
    $membership = Get-FixtureMacSshMembership -Name $Name
    $allServices = Get-FixtureMacSshMembership -Name $Name -Group 'com.apple.access_all_services'
    Write-Output "macOS service groups for ${Name}: SSH $membership, all services $allServices."
    Write-Output "macOS fixture PAM nologin marker present: $([IO.File]::Exists('/etc/nologin'))."
    Get-Content -LiteralPath /etc/pam.d/sshd | Where-Object { $_ -cmatch '^\s*account\s' }
    try {
        Invoke-Bounded -Info $Probe
        Write-Output 'Stock OpenSSH SFTP passed before any SSH service group change.'
        return
    }
    catch {
        $accountDenied = [regex]::Escape("Access denied for user $Name by PAM account configuration")
        if ($membership -ne 'nonmember' -or $allServices -eq 'member' -or -not (Select-String -LiteralPath $Log -Pattern $accountDenied -Quiet)) {
            throw "Stock OpenSSH SFTP failed before TFM testing (SSH service group: $membership, all services group: $allServices): $_"
        }
        Write-Output 'Stock OpenSSH SFTP reached PAM account authorization and was denied.'
    }
    $MembershipOwned.Value = $true
    Set-FixtureMacSshMembership -Name $Name
    Invoke-Bounded -Info $Probe
    Write-Output 'Stock OpenSSH SFTP passed after granting only the fixture account SSH service access.'
}

function Start-MacFixtureDaemon {
    [CmdletBinding(SupportsShouldProcess)]
    param([string] $Label, [string] $Server, [string] $Config, [string] $Log, [string] $Plist)
    if (-not $PSCmdlet.ShouldProcess($Label, 'Start private OpenSSH daemon')) { return }
    $programArguments = foreach ($argument in @($Server, '-D', '-f', $Config, '-E', $Log)) {
        '<string>' + [Security.SecurityElement]::Escape($argument) + '</string>'
    }
    @"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$Label</string>
    <key>ProgramArguments</key><array>$($programArguments -join '')</array>
    <key>RunAtLoad</key><true/>
    <key>ExitTimeOut</key><integer>5</integer>
</dict>
</plist>
"@ | Set-Content -LiteralPath $Plist -Encoding utf8NoBOM
    Invoke-FixtureSudo @('/usr/sbin/chown', 'root:wheel', $Plist)
    Invoke-FixtureSudo @('/bin/launchctl', 'bootstrap', 'system', $Plist)
}

function Get-FixtureSshLog {
    param([string] $Log, [datetime] $Started)
    if ($IsWindows -and $HostedPassword) {
        # Win32 session processes log through ETW. The listener's -E file
        # is not a complete record of authentication on these builds.
        $filter = @{ LogName = 'OpenSSH/Operational'; StartTime = $Started }
        try {
            Get-WinEvent -FilterHashtable $filter | ForEach-Object { $_.Properties.Value -join ' ' }
        }
        catch {
            if ($_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound,*') { throw }
        }
    }
    elseif ([IO.File]::Exists($Log)) {
        Get-Content -LiteralPath $Log
    }
}

function Confirm-FixturePasswordLog {
    param([string] $Log, [string] $Name, [datetime] $Started)
    $account = [regex]::Escape($Name)
    if ($IsWindows) {
        $computer = [regex]::Escape("$env:COMPUTERNAME\")
        $account = "(?i:(?:$computer)?$account)"
    }
    $login = "password for $account from 127\.0\.0\.1 port "
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $records = @(Get-FixtureSshLog -Log $Log -Started $Started)
        $accepted = $records | Where-Object { $_ -cmatch "Accepted $login" } | Select-Object -First 1
        $rejected = $records | Where-Object { $_ -cmatch "Failed $login" } | Select-Object -First 1
        if ($accepted -and $rejected) {
            Write-Output $accepted $rejected
            Write-Output 'Native OpenSSH accepted the fixture password and rejected a wrong password.'
            return
        }
        Start-Sleep -Milliseconds 250
    } while ($watch.Elapsed.TotalSeconds -lt 5)
    throw "Missing daemon password evidence for $Name (accepted: $([bool] $accepted), rejected: $([bool] $rejected))."
}

function Invoke-FixtureCleanup {
    param([string] $Resource, [scriptblock] $Action)
    try {
        & $Action
        Write-Output "Cleanup verified: $Resource."
    }
    catch {
        [Console]::Error.WriteLine("Cleanup failed ($Resource): $_")
        $script:result = 1
    }
}

function Stop-FixtureWindowsTask {
    [CmdletBinding(SupportsShouldProcess)]
    param($Task)
    if (-not $PSCmdlet.ShouldProcess($Task.TaskName, 'Stop and unregister disposable SSH task')) { return }
    try { Stop-ScheduledTask -InputObject $Task }
    finally { Unregister-ScheduledTask -InputObject $Task -Confirm:$false }
    if (Get-ScheduledTask -TaskPath $Task.TaskPath | Where-Object TaskName -CEQ $Task.TaskName) {
        throw "Scheduled task $($Task.TaskName) still exists."
    }
}

function Test-FixtureListenerClosed {
    param([int[]] $Ports)
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $connections = Get-NetTCPConnection -State Listen
        if (-not ($connections | Where-Object { $_.LocalPort -in $Ports })) { return }
        Start-Sleep -Milliseconds 250
    } while ($watch.Elapsed.TotalSeconds -lt 10)
    throw "A fixture listener is still open on port $($Ports -join ', ')."
}

function Expand-FixtureWin32OpenSsh {
    [CmdletBinding(SupportsShouldProcess)]
    param([string] $Root)
    if (-not $PSCmdlet.ShouldProcess($Root, 'Extract verified Win32 OpenSSH fixture')) { return }
    $release = '10.4.0.0p1-Preview'
    switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
        'X64' {
            $bundle = 'OpenSSH-Win64'
            $sha256 = 'b67ff8becd203502190ec42ac7787c24c2cd3325ed7700485fe7a1c83d2a7957'
        }
        'Arm64' {
            $bundle = 'OpenSSH-ARM64'
            $sha256 = 'd2b1928225479fec9e0c938f527fdb5ed676446cca1bbcc5af84aca1f272842e'
        }
        default { throw 'Windows password testing requires an x64 or ARM64 runner.' }
    }
    $archive = Join-Path $Root "$bundle.zip"
    $zipUrl = "https://github.com/PowerShell/Win32-OpenSSH/releases/download/$release/$bundle.zip"
    Invoke-WebRequest -Uri $zipUrl -OutFile $archive -TimeoutSec 60
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ine $sha256) {
        throw "Win32 OpenSSH $release $bundle archive failed SHA256 verification."
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $Root
    $directory = Join-Path $Root $bundle
    foreach ($file in @('sshd.exe', 'sshd-session.exe', 'sshd-auth.exe', 'libcrypto.dll')) {
        if (-not [IO.File]::Exists((Join-Path $directory $file))) {
            throw "The verified Win32 OpenSSH archive is missing $file."
        }
    }
    return $directory
}

$sshKeygen = (Get-Command -Name ssh-keygen -CommandType Application | Select-Object -First 1).Source
$user = [Environment]::UserName
if ($IsolatedPassword -and -not $IsLinux) { throw 'Isolated password authentication requires Linux Bubblewrap namespaces.' }
$passwordEnabled = [bool] $IsolatedContract -or $HostedPassword
if ($IsolatedContract -and (-not $IsolatedPassword -or $user -cne $passwordUser -or -not [IO.File]::Exists($passwordFile))) {
    throw 'Isolated password authentication requires the private fixture account and credentials.'
}
if ($IsWindows) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run the native Windows fixture from an elevated PowerShell 7 console.'
    }
    $user = $user.ToLowerInvariant()
    $sshd = Join-Path -Path $env:SystemRoot -ChildPath 'System32/OpenSSH/sshd.exe'
}
else {
    if ($user -ceq 'root') { throw 'Run the Unix fixture as an unprivileged user.' }
    $sshd = '/usr/sbin/sshd'
    $sshAgent = (Get-Command -Name ssh-agent -CommandType Application | Select-Object -First 1).Source
    $sshAdd = (Get-Command -Name ssh-add -CommandType Application | Select-Object -First 1).Source
}
if (-not ($IsWindows -and $HostedPassword) -and -not [IO.File]::Exists($sshd)) {
    throw "Install the native OpenSSH server at $sshd."
}
if ($user -cnotmatch '^[a-zA-Z0-9_.-]+$') { throw 'Use a simple local account name for the OpenSSH fixture.' }

$contract = $IsolatedContract
if (-not $IsolatedContract) {
    $checkout = [IO.Path]::GetFullPath("$PSScriptRoot/../../..")
    Push-Location -LiteralPath $checkout
    try {
        $contract = Get-CargoExecutable -Target ssh -CargoArguments @('test', '--no-run', '--test', 'ssh')
        if ($Writable) {
            $nativeContract = Get-CargoExecutable -Target terminal_file_manager -CargoArguments @('test', '--no-run', '--lib')
        }
    }
    finally { Pop-Location }
    if ($IsolatedPassword) {
        Invoke-IsolatedPasswordFixture -Contract $contract
        exit 0
    }
}

# A short Unix path also stays within the ssh-agent socket length limit.
if ($IsWindows) {
    $runnerTemp = [IO.Path]::GetTempPath()
    # The disposable SSH user must be able to LSTAT the fixture's ancestors.
    $parent = if ($HostedPassword -and $Writable) { [IO.Path]::GetPathRoot($env:SystemRoot) } else { $runnerTemp }
    $root = Join-Path -Path $parent -ChildPath ("tfm-ssh-" + [Guid]::NewGuid().ToString('N'))
}
else {
    $root = & mktemp -d /tmp/tfm-ssh.XXXXXXXX
    if ($LASTEXITCODE -ne 0) { throw 'Could not create a private fixture directory.' }
}

$log = "$root/sshd.log"
$task = $null
$daemon = $null
$agent = $null
$macDaemon = $null
$macAccount = $null
$macMembershipOwned = $false
$accountHome = $null
$windowsAccount = $null
$windowsProfileScope = $null
$windowsPreview = $null
$windowsTaskRetired = $false
$windowsListenersClosed = $false
if ($IsWindows -and $HostedPassword) { . (Join-Path $PSScriptRoot 'windows-profile.ps1') }
$started = Get-Date
$port = $null
$restrictedPort = $null
# PowerShell can stop the pipeline on Ctrl+C without entering catch.
$result = 130
try {
    $rootPath = $root.Replace('\', '/')
    if ($rootPath -match '["%\r\n]') { throw 'The temporary path cannot contain quotes, percent signs or line breaks.' }
    $remote = "$rootPath/remote"
    # Apple OpenSSH splits internal-sftp arguments on spaces without removing quotes.
    $sftpDirectory = if ($remote -cmatch '^[a-zA-Z0-9_.:/-]+$') { $remote } else { '"' + $remote + '"' }
    $fixture = "$rootPath/fixture"
    $local = "$rootPath/local"
    if ($IsWindows) {
        [IO.Directory]::CreateDirectory($root) | Out-Null
        $acl = Get-Acl -LiteralPath $root
        $acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$($identity.User.Value))",
            [Security.AccessControl.AccessControlSections]::Access)
        Set-Acl -LiteralPath $root -AclObject $acl
        if ($HostedPassword) {
            $windowsPreview = (Expand-FixtureWin32OpenSsh -Root $root).Replace('\', '/')
            $sshd = "$windowsPreview/sshd.exe"
        }
    }
    [IO.Directory]::CreateDirectory($fixture) | Out-Null
    [IO.Directory]::CreateDirectory($local) | Out-Null
    [IO.File]::WriteAllText("$local/local-marker", '')

    $passphrase = [Guid]::NewGuid().ToString('N')
    foreach ($key in @("$fixture/host", "$rootPath/client", "$rootPath/encrypted", "$rootPath/wrong")) {
        $keyOptions = if ($key.EndsWith('/client')) { @('-t', 'rsa', '-b', '3072') } else { @('-t', 'ed25519') }
        $secret = if ($key.EndsWith('/encrypted')) { $passphrase } else { '' }
        $info = Get-ProcessInfo -Program $sshKeygen -Arguments (@('-q', '-C', 'tfm-native-fixture', '-N', $secret, '-f', $key) + $keyOptions)
        Invoke-Bounded -Info $info
    }
    $keys = @([IO.File]::ReadAllText("$rootPath/client.pub"), [IO.File]::ReadAllText("$rootPath/encrypted.pub"))
    [IO.File]::WriteAllText("$fixture/authorized_keys", ($keys -join ''))

    if ($HostedPassword) {
        $user = 'tfmssh' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
        $password = 'Aa1!' + [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(24))
        [IO.File]::WriteAllText("$fixture/password", $password)
        if ($IsWindows) {
            $windowsAccount = New-WindowsFixtureAccount -Name $user -Secret $password
            $windowsProfileScope = Get-FixtureWindowsProfileScope -Account $windowsAccount
            Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $windowsAccount
            [IO.Directory]::CreateDirectory($remote) | Out-Null
            foreach ($path in @($rootPath, $fixture, "$fixture/authorized_keys", $remote, $windowsPreview)) {
                $acl = Get-Acl -LiteralPath $path
                $flags = if ($path -in @($remote, $windowsPreview)) { 'ContainerInherit, ObjectInherit' } else { 'None' }
                $rule = [Security.AccessControl.FileSystemAccessRule]::new($windowsAccount.SID, 'ReadAndExecute', $flags, 'None', 'Allow')
                $acl.AddAccessRule($rule)
                Set-Acl -LiteralPath $path -AclObject $acl
            }
        }
        else {
            & /bin/chmod 600 "$fixture/password"
            if ($LASTEXITCODE -ne 0) { throw 'Could not protect the fixture password file.' }
            $accountHome = "$rootPath/account-home"
            [IO.Directory]::CreateDirectory($accountHome) | Out-Null
            & /bin/chmod 700 $accountHome
            if ($LASTEXITCODE -ne 0) { throw 'Could not protect the macOS fixture home directory.' }
            New-MacFixtureAccount -Name $user -HomeDirectory $accountHome -Secret $password
            $macAccount = $user
            Invoke-FixtureSudo @('/usr/sbin/chown', $user, $accountHome)
            & /usr/bin/dscl . -read "/Users/$user" RecordName UniqueID PrimaryGroupID GeneratedUID UserShell NFSHomeDirectory
            if ($LASTEXITCODE -ne 0) { throw 'Could not verify the macOS fixture account attributes.' }
            & /bin/chmod +a "user:${user} allow search" $rootPath $fixture
            if ($LASTEXITCODE -ne 0) { throw 'Could not grant the fixture account directory traversal.' }
            & /bin/chmod +a "user:${user} allow read" "$fixture/authorized_keys"
            if ($LASTEXITCODE -ne 0) { throw 'Could not grant the fixture account access to its authorized keys.' }
        }
    }

    if ($IsWindows) {
        $suite = "$remote/suite"
        foreach ($name in @('child', 'empty')) { [IO.Directory]::CreateDirectory("$suite/$name") | Out-Null }
        [IO.File]::WriteAllText("$suite/child/child-marker", '')
        [IO.File]::WriteAllText("$suite/plain-file", "fixture`n")
        [IO.File]::SetLastWriteTimeUtc("$suite/plain-file", [DateTimeOffset]::FromUnixTimeSeconds(1700000000).UtcDateTime)
        [IO.File]::WriteAllText("$suite/byte-`u{754c}", '')
        [IO.Directory]::CreateSymbolicLink("$suite/linked-dir", 'child') | Out-Null
        [IO.File]::CreateSymbolicLink("$suite/linked-file", 'plain-file') | Out-Null
        [IO.File]::CreateSymbolicLink("$suite/broken-link", 'missing') | Out-Null
    }
    else {
        $name = if ($IsLinux) { 'raw' } else { 'unicode' }
        & sh "$PSScriptRoot/layout.sh" $remote $name native
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the remote directory fixture.' }
        if ($HostedPassword) {
            & /bin/chmod +a "user:${user} allow read" "$remote/suite/plain-file"
            if ($LASTEXITCODE -ne 0) { throw 'Could not grant the fixture account access to remote test data.' }
        }
    }

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $restrictedListener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    try {
        $listener.Start()
        $restrictedListener.Start()
        $port = $listener.LocalEndpoint.Port
        $restrictedPort = $restrictedListener.LocalEndpoint.Port
    }
    finally {
        $restrictedListener.Stop()
        $listener.Stop()
    }
    $config = "$rootPath/sshd_config"
    $sftpMode = if ($Writable) { '' } else { '-R ' }
    if ($Writable) {
        $writableMarker = [Guid]::NewGuid().ToString('N')
        [IO.Directory]::CreateDirectory("$remote/suite/staging") | Out-Null
        [IO.File]::WriteAllText("$remote/suite/staging/writable-marker", $writableMarker)
        if ($IsWindows) {
            $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($root))
            Write-Output "Native volume $($drive.Name), filesystem $($drive.DriveFormat)"
            if ($drive.DriveFormat -cne 'NTFS') { throw 'Writable Windows coverage requires NTFS.' }
            if ($HostedPassword) {
                $staging = "$remote/suite/staging"
                $acl = Get-Acl -LiteralPath $staging
                $rule = [Security.AccessControl.FileSystemAccessRule]::new(
                    $windowsAccount.SID, 'Modify', 'ContainerInherit, ObjectInherit', 'None', 'Allow')
                $acl.AddAccessRule($rule)
                Set-Acl -LiteralPath $staging -AclObject $acl
            }
        }
        elseif ($IsMacOS) {
            $volume = (& /bin/df -P $root | Select-Object -Last 1) -split '\s+' | Select-Object -First 1
            $disk = & /usr/sbin/diskutil info $volume
            Write-Output $disk
            if ($LASTEXITCODE -ne 0 -or -not ($disk -match 'File System Personality:\s+APFS')) {
                throw 'Writable macOS coverage requires APFS.'
            }
            if ($HostedPassword) { Invoke-FixtureSudo @('/usr/sbin/chown', $user, "$remote/suite/staging") }
        }
    }
    $authentication = if ($passwordEnabled) { 'publickey password' } else { 'publickey' }
    $allowPassword = if ($passwordEnabled) { 'yes' } else { 'no' }
    if ($IsolatedContract) { [IO.File]::Copy($passwordFile, "$fixture/password") }
    # The keys file is in a private temporary directory, outside the user's real home.
    @"
Port $port
Port $restrictedPort
ListenAddress 127.0.0.1
PidFile "$rootPath/sshd.pid"
HostKey "$fixture/host"
AuthorizedKeysFile "$fixture/authorized_keys"
StrictModes no
AuthenticationMethods $authentication
PasswordAuthentication $allowPassword
KbdInteractiveAuthentication no
AllowUsers $user
DisableForwarding yes
PermitTTY no
Subsystem sftp internal-sftp
ForceCommand internal-sftp ${sftpMode}-d $sftpDirectory
"@ | Set-Content -LiteralPath $config -Encoding utf8NoBOM
    if (-not $IsWindows) {
        $usePam = if ($HostedPassword) { 'yes' } else { 'no' }
        Add-Content -LiteralPath $config -Value "UsePAM $usePam`nPermitUserRC no"
    }
    elseif ($HostedPassword) {
        Add-Content -LiteralPath $config -Value "SyslogFacility AUTH`nLogLevel INFO"
        Add-Content -LiteralPath $config -Value @"
SshdSessionPath "$windowsPreview/sshd-session.exe"
SshdAuthPath "$windowsPreview/sshd-auth.exe"
"@
    }
    # Keep the normal endpoint available for listings and pane navigation.
    Add-Content -LiteralPath $config -Value @"
Match LocalPort $restrictedPort
    ForceCommand internal-sftp -R -P opendir -d $sftpDirectory
"@

    $environment = @{
        TFM_SSH_INTEROP_ROOT = $rootPath
        TFM_SSH_INTEROP_HOST = '127.0.0.1'
        TFM_SSH_INTEROP_PORT = "$port"
        TFM_SSH_INTEROP_RESTRICTED_PORT = "$restrictedPort"
        TFM_SSH_INTEROP_USER = $user
        TFM_SSH_INTEROP_PASSPHRASE = $passphrase
        TFM_SSH_INTEROP_MISSING_METADATA = '0'
        TFM_SSH_INTEROP_PASSWORD = ('0', '1')[$passwordEnabled]
        TFM_SSH_INTEROP_AGENT = ('1', '0')[$IsWindows]
        TFM_SSH_INTEROP_RAW_NAME = ('0', '1')[$IsLinux]
        TFM_SSH_INTEROP_POSIX_MODE = ('1', '0')[$IsWindows]
        SSH_AUTH_SOCK = "$rootPath/agent"
        SSH_AGENT_PID = ''
    }
    if ($Writable) { $environment.TFM_SSH_INTEROP_WRITABLE_MARKER = $writableMarker }
    if ($IsWindows -and $HostedPassword -and $Writable) {
        # Read-only comparison with the ancestor chain used in the previous fixture.
        $environment.TFM_SSH_INTEROP_LEGACY_TEMP = '/' + $runnerTemp.Replace('\', '/').TrimEnd('/')
    }
    if ($IsWindows) {
        # Win32 OpenSSH needs SYSTEM for public-key logon. Do not touch its service.
        $hostKey = "$fixture/host"
        $acl = Get-Acl -LiteralPath $hostKey
        $sections = [Security.AccessControl.AccessControlSections]'Owner, Access'
        $acl.SetSecurityDescriptorSddlForm('O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)', $sections)
        Set-Acl -LiteralPath $hostKey -AclObject $acl
        $taskName = [IO.Path]::GetFileName($root)
        $daemonArguments = '-D -f "{0}"' -f $config
        if (-not $HostedPassword) { $daemonArguments += ' -E "{0}"' -f $log }
        $action = New-ScheduledTaskAction -Execute $sshd -Argument $daemonArguments -WorkingDirectory $root
        $system = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount
        $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Minutes 3) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        $task = Register-ScheduledTask -TaskName $taskName -Action $action -Principal $system -Settings $settings
        Start-ScheduledTask -InputObject $task
    }
    else {
        $agent = [Diagnostics.Process]::Start((Get-ProcessInfo -Program $sshAgent -Arguments @('-D', '-a', $environment.SSH_AUTH_SOCK)))
        $agent.StandardInput.Close()
        $watch = [Diagnostics.Stopwatch]::StartNew()
        while (-not [IO.File]::Exists($environment.SSH_AUTH_SOCK) -and -not $agent.HasExited -and $watch.Elapsed.TotalSeconds -lt 5) {
            Start-Sleep -Milliseconds 20
        }
        $info = Get-ProcessInfo -Program $sshAdd -Arguments @("$rootPath/client") -Environment $environment
        Invoke-Bounded -Info $info
        if ($HostedPassword) {
            $macDaemonLabel = "com.tfm.ssh-fixture.$user"
            [IO.File]::WriteAllText($log, '')
            Start-MacFixtureDaemon -Label $macDaemonLabel -Server $sshd -Config $config -Log $log -Plist "$rootPath/sshd.plist"
            $macDaemon = $macDaemonLabel
        }
        else {
            $daemon = [Diagnostics.Process]::Start((Get-ProcessInfo -Program $sshd -Arguments @('-D', '-f', $config, '-E', $log)))
            $daemon.StandardInput.Close()
        }
    }
    $banner = Wait-OpenSsh -Port $port -Server $daemon
    Write-Output $banner
    if ($windowsPreview -and $banner -cnotmatch '^SSH-2\.0-OpenSSH_for_Windows_10\.4( |$)') {
        throw "Unexpected Win32 OpenSSH preview banner: $banner"
    }
    Wait-OpenSsh -Port $restrictedPort -Server $daemon | Out-Null
    if ($HostedPassword -and ($IsMacOS -or ($IsWindows -and $Writable))) {
        $hostKey = [IO.File]::ReadAllText("$fixture/host.pub").Trim()
        [IO.File]::WriteAllText("$rootPath/known-hosts-probe", "[127.0.0.1]:$port $hostKey`n")
    }
    if ($IsMacOS -and $HostedPassword) {
        $probe = Get-FixtureSftpProbe -Name $user -Port $port -Root $rootPath
        Confirm-MacFixtureAuthorization -Name $user -Probe $probe -Log $log -MembershipOwned ([ref] $macMembershipOwned)
    }
    if ($IsWindows -and $HostedPassword -and $Writable) {
        # Finish first-logon profile creation before the TFM connection tests.
        Initialize-WindowsFixtureSftp -Scope $windowsProfileScope -Port $port -Root $rootPath -ClientDirectory $windowsPreview -Marker $writableMarker -Compare:$CompareWindowsProfile
    }
    $scenarios = @(
        'interoperability::authentication', 'interoperability::browsing', 'interoperability::host_identity',
        'interoperability::listings', 'interoperability::recovery', 'interoperability::primitives::read_primitives'
    )
    if ($Writable -and -not $HostedPassword) {
        $scenarios += 'interoperability::primitives::staging_primitives'
        $scenarios += 'interoperability::primitives::native_stream_measurement'
    }
    $arguments = @('--ignored', '--test-threads=1', '--show-output', '--exact') + $scenarios
    $info = Get-ProcessInfo -Program $contract -Arguments $arguments -Environment $environment
    $scenariosPassed = $false
    $nativePassed = -not $Writable
    $evidencePassed = -not $passwordEnabled
    if ($Writable) {
        try {
            $nativeScenarios = @(
                'ssh::sftp::staging::native_characterization::native_filesystem_operations',
                'ssh::sftp::staging::native_characterization::native_namespace_and_read_handle'
            )
            if ($IsMacOS) {
                $nativeScenarios += 'operations::execute::sftp::payload::download::tests::download_inherits_direct_child_macos_acl'
            }
            $nativeArgs = @('--ignored', '--test-threads=1', '--show-output', '--exact') + $nativeScenarios
            $nativeInfo = Get-ProcessInfo -Program $nativeContract -Arguments $nativeArgs -Environment $environment
            Invoke-Bounded -Info $nativeInfo -Seconds 45 -ExpectedTests $nativeScenarios.Count
            $nativePassed = $true
        }
        catch {
            $result = 1
            [Console]::Error.WriteLine("SSH native characterisation failed: $_")
        }
    }
    try {
        Invoke-Bounded -Info $info -Seconds 90 -ExpectedTests $scenarios.Count
        $scenariosPassed = $true
    }
    catch {
        $result = 1
        [Console]::Error.WriteLine("SSH interoperability scenarios failed: $_")
    }
    if ($passwordEnabled) {
        try {
            Confirm-FixturePasswordLog -Log $log -Name $user -Started $started
            $evidencePassed = $true
        }
        catch {
            $result = 1
            [Console]::Error.WriteLine("SSH authentication evidence failed: $_")
        }
    }
    if ($scenariosPassed -and $nativePassed -and $evidencePassed) { $result = 0 }
}
catch {
    $result = 1
    [Console]::Error.WriteLine("SSH fixture setup failed: $_")
}
finally {
    if ($result -ne 0) {
        try {
            $records = Get-FixtureSshLog -Log $log -Started $started
            if ($IsWindows -and $HostedPassword) { $records | Where-Object { $_.Contains($user) } }
            else { $records }
        }
        catch { [Console]::Error.WriteLine("SSH diagnostic log could not be read: $_") }
    }
    if ($task) {
        if ($windowsProfileScope) {
            Invoke-FixtureCleanup 'Windows profile released by OpenSSH' {
                Wait-FixtureWindowsProfileRelease -Scope $windowsProfileScope
            }
        }
        Invoke-FixtureCleanup 'Windows scheduled task' {
            Stop-FixtureWindowsTask $task
            $script:windowsTaskRetired = $true
        }
        Invoke-FixtureCleanup 'Windows fixture listeners' {
            Test-FixtureListenerClosed @($port, $restrictedPort)
            $script:windowsListenersClosed = $true
        }
    }
    if ($macDaemon) {
        Invoke-FixtureCleanup 'macOS daemon' { Invoke-FixtureSudo @('/bin/launchctl', 'bootout', "system/$macDaemon") }
    }
    if ($daemon) { Invoke-FixtureCleanup 'OpenSSH daemon' { Close-FixtureProcess -Process $daemon } }
    if ($agent) { Invoke-FixtureCleanup 'SSH agent' { Close-FixtureProcess -Process $agent } }
    if ($windowsProfileScope) {
        Invoke-FixtureCleanup 'Windows user profile' {
            $retired = -not $task -or ($windowsTaskRetired -and $windowsListenersClosed)
            Remove-FixtureWindowsProfile -Scope $windowsProfileScope -ServerDirectory $windowsPreview -DaemonRetired $retired
        }
    }
    if ($windowsAccount) {
        Invoke-FixtureCleanup 'Windows account' {
            Remove-LocalUser -SID $windowsAccount.SID
            if (Get-LocalUser | Where-Object SID -EQ $windowsAccount.SID) {
                throw "Fixture account $($windowsAccount.Name) still exists."
            }
        }
    }
    if ($macMembershipOwned) {
        Invoke-FixtureCleanup 'macOS SSH service membership' { Set-FixtureMacSshMembership -Name $macAccount -Remove }
    }
    if ($macAccount) {
        Invoke-FixtureCleanup 'macOS account' {
            Invoke-FixtureSudo @('/usr/bin/dscl', '.', '-delete', "/Users/$macAccount")
            $remainingUsers = & /usr/bin/dscl . -list /Users
            if ($LASTEXITCODE -ne 0 -or $remainingUsers -ccontains $macAccount) {
                throw "Could not confirm removal of macOS fixture account $macAccount."
            }
        }
    }
    if ($accountHome) {
        Invoke-FixtureCleanup 'macOS fixture home' {
            Invoke-FixtureSudo @('/bin/rm', '-rf', '--', $accountHome)
            if ([IO.Directory]::Exists($accountHome)) { throw 'Fixture home still exists.' }
        }
    }
    Invoke-FixtureCleanup 'temporary directory' {
        if ($IsWindows) {
            if ([IO.Directory]::Exists($root)) { Remove-Item -LiteralPath $root -Recurse -Force }
        }
        elseif ($macAccount) {
            Invoke-FixtureSudo @('/bin/rm', '-rf', '--', $root)
        }
        else {
            # Native rm preserves filenames that PowerShell cannot decode.
            & /bin/rm -rf -- $root
            if ($LASTEXITCODE -ne 0) { throw 'Could not remove the native fixture directory.' }
        }
        if ([IO.Directory]::Exists($root)) { throw 'Fixture directory still exists.' }
    }
    exit $result
}
