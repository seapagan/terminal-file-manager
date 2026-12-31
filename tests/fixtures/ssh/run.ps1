[Diagnostics.CodeAnalysis.SuppressMessageAttribute('PSAvoidUsingPositionalParameters', 'Invoke-Docker',
    Justification = 'Invoke-Docker forwards ordered native CLI arguments unchanged.')]
param()

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

$selection = if ($args.Count -eq 0 -or $args[0] -eq '') { 'smoke' } else { $args[0] }
$native = $null
$nativeIndex = 1
$totpMode = 'keep'
$query = if ($selection -ceq 'manual' -and $args.Count -eq 2 -and $args[1] -cin @('info', 'totp-qr')) { $args[1] }
if ($selection -ceq 'manual' -and $args.Count -gt 1 -and $args[1] -ceq '--regenerate-totp') {
    $nativeIndex = 2
    $totpMode = 'regenerate'
}
if (-not $query -and $selection -ceq 'manual' -and $args.Count -eq ($nativeIndex + 1)) {
    if (-not (Test-Path -LiteralPath $args[$nativeIndex] -PathType Leaf)) {
        [Console]::Error.WriteLine("Native TFM executable not found: $($args[$nativeIndex])")
        exit 2
    }
    $native = (Resolve-Path -LiteralPath $args[$nativeIndex]).Path
} elseif (-not $query -and $args.Count -gt $nativeIndex) {
    [Console]::Error.WriteLine('Usage: run.ps1 [smoke|full|debian-trash|SERVER|manual [info|totp-qr|[--regenerate-totp] [TFM]]]')
    exit 2
}
if ($selection -cne 'manual') {
    $trashOnly = $selection -ceq 'debian-trash'
    $rows = @(Import-Csv -LiteralPath (Join-Path $PSScriptRoot 'images.csv') | Where-Object {
        $selection -ceq 'full' -or $_.server -ceq $selection -or
            ($trashOnly -and $_.server -ceq 'debian') -or
            ($selection -ceq 'smoke' -and $_.server -cin @('debian', 'asyncssh', 'sftpgo-2.8'))
    })
    if ($rows.Count -eq 0) {
        [Console]::Error.WriteLine("Unknown SSH fixture: $selection (see images.csv)")
        exit 2
    }
}

$docker = Get-Command docker -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $docker) {
    [Console]::Error.WriteLine('The SSH fixtures require Docker.')
    exit 2
}
$docker = $docker.Source
$engine = & $docker info --format '{{.OSType}}'
if ($LASTEXITCODE -ne 0 -or $engine -cne 'linux') {
    [Console]::Error.WriteLine('Start Docker with a Linux container engine before running the SSH fixtures.')
    exit 2
}

function Invoke-Docker {
    & $docker @args
    if ($LASTEXITCODE -ne 0) { throw "docker $($args[0]) exited with status $LASTEXITCODE" }
}

$manualLabel = 'org.tfm.fixture.ssh=manual'
if ($query) {
    $names = @(Invoke-Docker ps --filter "label=$manualLabel" --format '{{.Names}}')
    if (-not $names.Count) {
        [Console]::Error.WriteLine('No manual SSH fixture is running.')
        exit 1
    }
    foreach ($name in $names) {
        $port = (Invoke-Docker port $name 2022/tcp).Split(':')[-1]
        if ($query -ceq 'info') {
            Invoke-Docker exec $name bash /opt/tfm-ssh/client.sh manual-info $port
        } else {
            Write-Output "TFM fixture on host port $port"
            Invoke-Docker exec $name bash /opt/tfm-ssh/client.sh totp-qr
        }
    }
    exit 0
}
& $docker buildx version | Out-Null
if ($LASTEXITCODE -ne 0) {
    [Console]::Error.WriteLine('The SSH fixtures require Docker with BuildKit (buildx).')
    exit 2
}

function Remove-RunContainer {
    [Diagnostics.CodeAnalysis.SuppressMessageAttribute('PSUseShouldProcessForStateChangingFunctions', '',
        Justification = 'Run-owned containers must be removed unconditionally, including during interruption.')]
    param($Name)

    $id = Invoke-Docker container ls -aq --filter "name=^/$Name$"
    if ($id) { Invoke-Docker rm -fv $id | Out-Null }
}

function Get-ServerLog {
    # Windows PowerShell can convert redirected native stderr into error records.
    $ErrorActionPreference = 'Continue'
    & $docker logs @args $server 2>&1 | ForEach-Object { $_.ToString() }
}

function Start-RunServer {
    [Diagnostics.CodeAnalysis.SuppressMessageAttribute('PSUseShouldProcessForStateChangingFunctions', '',
        Justification = 'This internal helper starts only the disposable server requested by the launcher.')]
    param($Row)

    $image = $Row.image
    $platform = if ($Row.platform) { @('--platform', $Row.platform) }
    if ($Row.server -clike 'sftpgo*') {
        $command = @('/fixture/sftpgo.sh')
    } else {
        $iid = Join-Path $state 'server'
        Invoke-Docker build --load --pull --no-cache @platform --iidfile $iid --build-arg "BASE=$image" --build-arg "SERVER=$($Row.server)" $PSScriptRoot
        $image = (Get-Content -LiteralPath $iid -Raw).Trim()
        Remove-Item -LiteralPath $iid
        if ($Row.server -ceq 'asyncssh') {
            $command = @('-c', 'sh /fixture/layout.sh /home/tfm && exec python /usr/local/lib/tfm-ssh/asyncssh_server.py')
        } else {
            $command = @('/usr/local/lib/tfm-ssh/openssh.sh', $Row.server)
        }
    }
    $mount = "type=volume,src=$prefix,dst=/fixture,readonly"
    Invoke-Docker run -d --init --name $server @platform --network $prefix --network-alias server --mount $mount --entrypoint /bin/sh $image @command | Out-Null
    if ($Row.server -ceq 'debian' -and -not $trashOnly) {
        Invoke-Docker run -d --init --name $relay @platform --network $prefix --network-alias relay --mount $mount --entrypoint /bin/sh $image /usr/local/lib/tfm-ssh/openssh.sh relay | Out-Null
    }
    Invoke-Docker inspect --format 'Container image {{.Image}}' $server
}

$prefix = 'tfm-ssh-interop-' + [Guid]::NewGuid().ToString('N')
$client = "$prefix-client"
$server = "$prefix-server"
$relay = "$prefix-relay"
$state = Join-Path ([IO.Path]::GetTempPath()) $prefix
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
# Ctrl+C can stop the pipeline before the catch block. Keep 130 until a result is known.
$result = 130
try {
    [IO.Directory]::CreateDirectory($state) | Out-Null
    $iid = Join-Path $state 'client'
    $target = if ($selection -ceq 'manual') { 'manual' } else { 'matrix' }
    Invoke-Docker build --load --pull --target $target --iidfile $iid -f (Join-Path $PSScriptRoot 'Dockerfile.client') $root
    $image = (Get-Content -LiteralPath $iid -Raw).Trim()
    if ($selection -ceq 'manual') {
        Invoke-Docker network create $prefix | Out-Null
        $mount = 'type=volume,src=tfm-ssh-manual-totp,dst=/var/lib/tfm-ssh-totp,volume-nocopy'
        Invoke-Docker run -d --init --name $server --network $prefix -p '127.0.0.1::2022' --label $manualLabel --mount $mount $image bash /opt/tfm-ssh/client.sh manual-server $totpMode | Out-Null
        $port = (Invoke-Docker port $server 2022/tcp).Split(':')[-1]
        if (-not $native) {
            & $docker exec -it $server bash /opt/tfm-ssh/client.sh manual-shell $port
            $result = $LASTEXITCODE
            return
        }

        Invoke-Docker exec $server bash /opt/tfm-ssh/client.sh native-profile $port
        $nativeProfile = Join-Path $state 'native'
        [IO.Directory]::CreateDirectory($nativeProfile) | Out-Null
        Invoke-Docker cp "${server}:/tmp/tfm-ssh/native/." $nativeProfile
        Write-Output 'OpenSSH aliases in TFM: ordinary, tools, challenge, mfa, jump-single, jump-multi'
        Write-Output "Private keys: $(Join-Path $nativeProfile 'client') and $(Join-Path $nativeProfile 'encrypted')"
        Write-Output 'Run the fixture info subcommand in another terminal for a fresh code.'
        $fixtureEnvironment = @{
            HOME = $nativeProfile; USERPROFILE = $nativeProfile
            APPDATA = (Join-Path $nativeProfile 'config'); LOCALAPPDATA = (Join-Path $nativeProfile 'data')
            ProgramData = (Join-Path $nativeProfile 'system')
            XDG_CONFIG_HOME = (Join-Path $nativeProfile 'config'); XDG_DATA_HOME = (Join-Path $nativeProfile 'data')
            XDG_CACHE_HOME = (Join-Path $nativeProfile 'cache')
            SSH_AUTH_SOCK = $null; SSH_AGENT_PID = $null
        }
        $previous = @{}
        Push-Location -LiteralPath $nativeProfile
        try {
            foreach ($variable in $fixtureEnvironment.Keys) {
                $previous[$variable] = [Environment]::GetEnvironmentVariable($variable)
                [Environment]::SetEnvironmentVariable($variable, $fixtureEnvironment[$variable])
            }
            & $native
            $result = $LASTEXITCODE
        } finally {
            foreach ($variable in $previous.Keys) {
                [Environment]::SetEnvironmentVariable($variable, $previous[$variable])
            }
            Pop-Location
        }
        return
    }

    Invoke-Docker network create --internal $prefix | Out-Null
    Invoke-Docker volume create $prefix | Out-Null
    Invoke-Docker run -d --init --name $client --network $prefix --mount "type=volume,src=$prefix,dst=/fixture" $image sleep infinity | Out-Null
    Invoke-Docker exec $client rustc --version
    Invoke-Docker exec $client timeout -k 5s 60s bash /opt/tfm-ssh/client.sh prepare

    $failed = @()
    foreach ($row in $rows) {
        $fixture = if ($trashOnly) { $selection } else { $row.server }
        Write-Output "=== $fixture ==="
        Write-Output "Base image $($row.image)"
        $timer = [Diagnostics.Stopwatch]::StartNew()
        try {
            Start-RunServer $row
            $contract = @(if ($trashOnly) { 'run-trash' } else { 'run'; $row.server })
            # An interrupted docker exec can return zero before the counted scenarios finish.
            Invoke-Docker exec $client bash /opt/tfm-ssh/client.sh @contract | Tee-Object -Variable output
            if ($output -cnotcontains "Completed SSH fixture: $fixture") {
                [Console]::Error.WriteLine("FAIL ${fixture}: Docker disconnected before the fixture completed.")
                return
            }
            Write-Output "PASS $fixture ($([int]$timer.Elapsed.TotalSeconds)s)"
        } catch {
            $failed += $fixture
            [Console]::Error.WriteLine("FAIL $fixture ($([int]$timer.Elapsed.TotalSeconds)s): $_")
            Get-ServerLog --tail 40 | & $docker exec -i $client bash /opt/tfm-ssh/client.sh redact | ForEach-Object {
                [Console]::Error.WriteLine($_)
            }
        }
        Get-ServerLog | Where-Object { $_ -cmatch '^(OpenSSH_|SFTPGo |INFO:__main__:AsyncSSH )' } |
            ForEach-Object { $_ -creplace '^INFO:__main__:', '' }
        Remove-RunContainer $server
        if ($row.server -ceq 'debian') { Remove-RunContainer $relay }
    }
    if ($failed.Count) { [Console]::Error.WriteLine("Failed fixtures: $($failed -join ' ')") }
    $result = [int]($failed.Count -gt 0)
} catch {
    [Console]::Error.WriteLine($_)
    $result = 1
} finally {
    foreach ($cleanup in @(
        { Remove-RunContainer $server }
        { Remove-RunContainer $relay }
        { Remove-RunContainer $client }
        { if (Invoke-Docker network ls -q --filter "name=^$prefix$") { Invoke-Docker network rm $prefix | Out-Null } }
        { if (Invoke-Docker volume ls -q --filter "name=^$prefix$") { Invoke-Docker volume rm $prefix | Out-Null } }
        { if ([IO.Directory]::Exists($state)) { [IO.Directory]::Delete($state, $true) } }
    )) {
        try { & $cleanup } catch {
            [Console]::Error.WriteLine($_)
            if ($result -eq 0) { $result = 1 }
        }
    }
    exit $result
}
