param(
    [Parameter(Mandatory)] [string] $NativeGate,
    [Parameter(Mandatory)] [string] $LocalRuntime,
    [Parameter(Mandatory)] [string] $LinuxBinDir,
    [string] $Image = 'lyrel-m2-610-ssh:fixture'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$NativeGate = (Resolve-Path $NativeGate).Path
$LocalRuntime = (Resolve-Path $LocalRuntime).Path
$LinuxBinDir = (Resolve-Path $LinuxBinDir).Path
$Fixture = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "lyrel-network-gate-$([Guid]::NewGuid())")
$Container = $Fixture.Name
$Remote = '/home/fixture/gate'
$OldConfig = $env:LYREL_CONFIG_DIR
$OldData = $env:LYREL_DATA_DIR
$env:LYREL_CONFIG_DIR = Join-Path $Fixture 'config'
$env:LYREL_DATA_DIR = Join-Path $Fixture 'data'
New-Item -ItemType Directory -Path $env:LYREL_CONFIG_DIR, $env:LYREL_DATA_DIR | Out-Null
$Started = $false
try {
    $Setup = @'
install -d -m 755 /run/sshd
ssh-keygen -q -t ed25519 -N '' -f /tmp/gate-host
ssh-keygen -q -t ed25519 -N '' -f /tmp/gate-client
install -d -m 700 -o fixture -g fixture /home/fixture/.ssh /home/fixture/gate
install -m 600 -o fixture -g fixture /tmp/gate-client.pub /home/fixture/.ssh/authorized_keys
ip link add gate-in type ifb
ip link set gate-in up
tc qdisc add dev eth0 ingress
tc filter add dev eth0 parent ffff: protocol ip u32 match u32 0 0 action mirred egress redirect dev gate-in
tc qdisc add dev gate-in root netem delay 40ms rate 50mbit
tc qdisc add dev eth0 root netem delay 40ms rate 50mbit
tc qdisc show dev eth0
tc qdisc show dev gate-in
exec /usr/sbin/sshd -D -e -h /tmp/gate-host -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -o PermitRootLogin=no -o AllowUsers=fixture
'@
    docker run -d --name $Container --cap-add NET_ADMIN -p '127.0.0.1::22' --entrypoint sh $Image -ec $Setup | Out-Null
    $Started = $true
    $Deadline = [DateTime]::UtcNow.AddSeconds(5)
    while (-not ((docker logs $Container 2>&1 | Out-String) -match 'Server listening')) {
        if ([DateTime]::UtcNow -gt $Deadline) { throw 'Fixture sshd did not start' }
        Start-Sleep -Milliseconds 50
    }
    docker logs $Container
    $Port = [int]((docker port $Container 22/tcp | Select-Object -First 1).Split(':')[-1])
    $Identity = Join-Path $Fixture 'identity'
    $KnownHosts = Join-Path $Fixture 'known_hosts'
    docker cp "${Container}:/tmp/gate-client" $Identity
    $HostPublic = (docker exec $Container cat /tmp/gate-host.pub).Split(' ')[0..1] -join ' '
    Set-Content -Path $KnownHosts -Value "[127.0.0.1]:$Port $HostPublic" -Encoding ascii
    foreach ($Binary in 'lyrel-runtime', 'lyrel-holder') {
        docker cp (Join-Path $LinuxBinDir $Binary) "${Container}:$Remote/$Binary"
    }
    docker cp (Join-Path $PSScriptRoot 'next_transport_job.py') "${Container}:$Remote/job.py"
    docker exec $Container chmod 755 "$Remote/lyrel-runtime" "$Remote/lyrel-holder"
    docker exec -d --user fixture -e LYREL_NEXT_TRANSFER_TRACE=1 $Container sh -ec "exec '$Remote/lyrel-runtime' '$Remote/state' '$Remote/lyrel-holder' >'$Remote/runtime.log' 2>&1"
    docker exec --user fixture $Container timeout 5 sh -ec "until test -s '$Remote/state/terminal-runtime-v2.json'; do sleep .05; done"
    # One inbound and one outbound envelope per v2 client, with 32 admitted clients.
    $ConnectionBudget = 2 * (8MB + 11)
    $RuntimeBudget = 32 * $ConnectionBudget
    "wire_connection_budget=$ConnectionBudget wire_runtime_budget=$RuntimeBudget"
    $Draft = Join-Path $Fixture 'draft.bin'
    $Bytes = [byte[]]::new(4MB)
    [Random]::new(610).NextBytes($Bytes)
    [IO.File]::WriteAllBytes($Draft, $Bytes)
    $Manifest = Join-Path $Fixture 'manifest.json'
    @{
        local_runtime = $LocalRuntime
        managed = @{
            host = @{ host = '127.0.0.1'; port = $Port; user = 'fixture'; identity = $Identity; known_hosts = $KnownHosts }
            runtime = "$Remote/lyrel-runtime"
            state = "$Remote/state"
        }
        job = "$Remote/job.py"
        draft = $Draft
        target_dir = $Remote
    } | ConvertTo-Json -Depth 4 | Set-Content $Manifest -Encoding utf8
    $Process = Start-Process -FilePath $NativeGate -ArgumentList "`"$Manifest`"" -RedirectStandardOutput (Join-Path $Fixture 'window.out') -RedirectStandardError (Join-Path $Fixture 'window.err') -PassThru
    if (-not $Process.WaitForExit(45000)) { $Process.Kill(); throw 'Native gate timed out' }
    Get-Content (Join-Path $Fixture 'window.out')
    Get-Content (Join-Path $Fixture 'window.err')
    $RuntimeLog = @(docker exec $Container cat "$Remote/runtime.log")
    $RuntimeLog
    if ($Process.ExitCode -ne 0) { exit $Process.ExitCode }
    $Expected = (Get-FileHash $Draft -Algorithm SHA256).Hash.ToLowerInvariant()
    $Actual = @(docker exec --user fixture $Container sh -c "sha256sum '$Remote'/save-*.bin")
    if ($Actual.Count -ne 6 -or @($Actual | Where-Object { !$_.StartsWith("$Expected ") }).Count) {
        throw 'Remote saved bytes failed digest verification'
    }
    $Actual
    $Editor = docker exec --user fixture $Container sha256sum "$Remote/editor.bin"
    if (!$Editor.StartsWith("$Expected ")) { throw 'Managed editor save failed digest verification' }
    $Editor
    $Peaks = @($RuntimeLog | Select-String 'wire_connection_peak=(\d+) wire_runtime_peak=(\d+)')
    if ($Peaks.Count -lt 2) { throw 'Both Runtime connections must report wire queue peaks' }
    foreach ($Peak in $Peaks) {
        $Match = $Peak.Matches[0]
        if ([long]$Match.Groups[1].Value -gt $ConnectionBudget -or [long]$Match.Groups[2].Value -gt $RuntimeBudget) {
            throw 'Runtime wire queue exceeded its budget'
        }
    }
} finally {
    if ($Started) { docker rm -f $Container | Out-Null }
    $env:LYREL_CONFIG_DIR = $OldConfig
    $env:LYREL_DATA_DIR = $OldData
    Remove-Item -LiteralPath $Fixture.FullName -Recurse -Force
}
