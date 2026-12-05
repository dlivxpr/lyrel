param(
    [Parameter(Mandatory)][string]$CandidateSetup,
    [Parameter(Mandatory)][string]$CandidateZip,
    [Parameter(Mandatory)][string]$EvidenceDir
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'The v0.5.x installer scenarios require a disposable GitHub-hosted Windows runner.'
}
$CandidateSetup = (Resolve-Path -LiteralPath $CandidateSetup).Path
$candidateArchive = Get-Item -LiteralPath $CandidateZip
$EvidenceDir = [IO.Path]::GetFullPath($EvidenceDir)
$legacyId = '{E57DD2B4-E65D-4F13-9E2E-8D929125780A}_is1'
$sideId = '{9AD2869D-01BD-46A3-B607-4038FDEAF912}_is1'
foreach ($hive in @('HKCU', 'HKLM')) {
    foreach ($id in @($legacyId, $sideId)) {
        if (Test-Path "${hive}:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$id") {
            throw 'The runner already has a Lyrel registration.'
        }
    }
}

$fixture = Join-Path $env:RUNNER_TEMP "lyrel-602-$([Guid]::NewGuid().ToString('N'))"
$legacyDir = Join-Path $fixture 'legacy-program'
$sideDir = Join-Path $fixture 'next-program'
$oldConfig = Join-Path $fixture 'legacy-config'
$nextConfig = Join-Path $fixture 'next-config'
New-Item -ItemType Directory -Force $fixture, $oldConfig, $nextConfig, $EvidenceDir | Out-Null
$env:LYREL_CONFIG_DIR = $oldConfig
$env:LYREL_DATA_DIR = $oldConfig
Remove-Item Env:LYREL_WS, Env:LYREL_PANE, Env:LYREL_DAEMON_SOCK -ErrorAction SilentlyContinue
$started = [Collections.Generic.List[Diagnostics.Process]]::new()

function Wait-For([scriptblock]$Condition, [string]$Failure) {
    $until = [DateTime]::UtcNow.AddSeconds(12)
    while (-not (& $Condition)) {
        if ([DateTime]::UtcNow -gt $until) { throw $Failure }
        Start-Sleep -Milliseconds 100
    }
}

function Run-Setup([string]$Setup, [string]$Directory, [string]$Label, [string[]]$Extra = @()) {
    $log = Join-Path $EvidenceDir "$Label.log"
    $args = @('/SP-', '/CURRENTUSER', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/TASKS=', "/DIR=$Directory", "/LOG=$log") + $Extra
    $info = [Diagnostics.ProcessStartInfo]::new($Setup)
    $info.UseShellExecute = $false
    foreach ($arg in $args) { $info.ArgumentList.Add($arg) }
    $process = [Diagnostics.Process]::Start($info)
    if (-not $process.WaitForExit(90000)) { $process.Kill($true); throw "$Label timed out" }
    if ($process.ExitCode -ne 0) { throw "$Label exited with code $($process.ExitCode). See its setup log." }
    if (-not (Test-Path -LiteralPath (Join-Path $Directory 'lyrel-app.exe'))) { throw "$Label did not populate its fixture directory" }
    return $log
}

function Start-Daemon([string]$Directory, [string]$ConfigDir) {
    $env:LYREL_CONFIG_DIR = $ConfigDir
    $env:LYREL_DATA_DIR = $ConfigDir
    $info = [Diagnostics.ProcessStartInfo]::new((Join-Path $Directory 'lyrel-app.exe'))
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $fixture
    $info.ArgumentList.Add('--daemon')
    $info.ArgumentList.Add('--config-dir')
    $info.ArgumentList.Add($ConfigDir)
    $daemon = [Diagnostics.Process]::Start($info)
    $started.Add($daemon)
    Wait-For { -not $daemon.HasExited -and (Test-Path -LiteralPath "$ConfigDir/control.port") } "Daemon did not bind in $ConfigDir"
    return $daemon
}

function Invoke-Cli([string]$Cli, [string[]]$Arguments) {
    $lines = & $Cli @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Lyrel CLI failed: $($Arguments -join ' ')" }
    return ($lines -join "`n")
}

try {
    $legacySetup = Join-Path $fixture 'lyrel-0.5.6-windows-x86_64-setup.exe'
    Invoke-WebRequest 'https://github.com/dlivxpr/lyrel/releases/download/v0.5.6/lyrel-0.5.6-windows-x86_64-setup.exe' -OutFile $legacySetup
    $sha = (Get-FileHash -LiteralPath $legacySetup -Algorithm SHA256).Hash
    if ($sha -ne '286B88D6A7EFF2CFB3BF481DEE75E7EA2F462525E00D0DAEB6371BEB3D86586A') { throw 'Released v0.5.6 Setup digest changed' }
    $null = Run-Setup $legacySetup $legacyDir 'legacy-install'
    $legacyDaemon = Start-Daemon $legacyDir $oldConfig
    $oldCli = Join-Path $legacyDir 'lyrel.exe'
    $workspace = (Invoke-Cli $oldCli @('--json', 'new', $fixture)) | ConvertFrom-Json
    $pane = [string]$workspace.pane
    # The fixture shell writes its own PID and an independent file for each
    # received line. Echoed keystrokes or rendered history cannot satisfy it.
    $processFile = Join-Path $fixture 'foreground-pid.txt'
    $answer = Join-Path $fixture 'foreground-response.txt'
    $command = "[IO.File]::WriteAllText('$processFile', `$PID); Write-Output ('ORIGINAL ' + `$PID)"
    $null = Invoke-Cli $oldCli @('send', "%$pane", '--enter', $command)
    Wait-For { Test-Path -LiteralPath $processFile } 'The released foreground process did not start'
    $original = Get-Process -Id ([int](Get-Content -LiteralPath $processFile))
    $oldDaemonId = $legacyDaemon.Id

    $sideLog = Run-Setup $CandidateSetup $sideDir 'next-side-by-side' @('/SIDE-BY-SIDE=1')
    if (-not (Select-String -Quiet -LiteralPath $sideLog -SimpleMatch 'Your existing Lyrel installation and its running terminals stay available.')) {
        throw 'Setup did not disclose the side-by-side consequence'
    }
    if ($legacyDaemon.HasExited -or $original.HasExited) { throw 'Side-by-side setup stopped the original job' }
    $nextDaemon = Start-Daemon $sideDir $nextConfig
    $nextCli = Join-Path $sideDir 'lyrel.exe'
    $capture = (Invoke-Cli $nextCli @('--json', 'legacy', '--legacy-dir', $oldConfig, 'open', $pane)) | ConvertFrom-Json
    if ($capture.role -ne 'observer' -or $capture.text -notlike "*ORIGINAL $($original.Id)*" -or $capture.retained.end -le $capture.retained.start) {
        throw 'Next did not observe the original session and its retained replay'
    }
    $command = "[IO.File]::WriteAllText('$answer', (`$PID.ToString() + ':LEGACY-602'))"
    $null = Invoke-Cli $nextCli @('legacy', '--legacy-dir', $oldConfig, 'take-control', $pane, $command)
    Wait-For { (Test-Path -LiteralPath $answer) -and (Get-Content -Raw -LiteralPath $answer) -eq "$($original.Id):LEGACY-602" } 'Original process did not accept input after takeover'
    $new = Invoke-Cli $nextCli @('run', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', 'Write-Output ("NEXT-602 " + $PID)')
    if ($new -notmatch 'NEXT-602 (\d+)' -or [int]$Matches[1] -eq $original.Id) { throw 'Separate Next terminal did not return a different PID' }
    $nextPid = [int]$Matches[1]
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows installer side-by-side kept daemon $oldDaemonId and original process $($original.Id) interactive. Next terminal PID $nextPid responded."
    Write-Output "Windows Setup side-by-side: daemon=$oldDaemonId foreground=$($original.Id) next=$nextPid"

    # Target the same released installation and its owned config, leaving
    # the independently running Next installation in the other directory.
    $env:LYREL_CONFIG_DIR = $oldConfig
    $env:LYREL_DATA_DIR = $oldConfig
    $replaceLog = Run-Setup $CandidateSetup $legacyDir 'next-in-place'
    $replaceText = Get-Content -Raw -LiteralPath $replaceLog
    $warning = $replaceText.IndexOf('Installing over Lyrel stops its background service and ends running terminal processes.')
    $preflight = $replaceText.IndexOf('--stop-daemon --leave-legacy-conpty')
    if ($warning -lt 0 -or $preflight -le $warning) { throw 'In-place pre-install notice did not precede the stop preflight' }
    Wait-For { $legacyDaemon.HasExited -and $original.HasExited } 'In-place setup did not end the original daemon and foreground process'
    if ($nextDaemon.HasExited) { throw 'In-place setup stopped the independent Next daemon' }
    $env:LYREL_CONFIG_DIR = $nextConfig
    $env:LYREL_DATA_DIR = $nextConfig
    $output = & $nextCli legacy --legacy-dir $oldConfig open $pane 2>&1
    if ($LASTEXITCODE -eq 0 -or ($output -join "`n") -notmatch 'legacy Pane endpoint') { throw 'The legacy entry did not report the ended session' }
    if (Test-Path -LiteralPath "$oldConfig/daemon.port") { throw 'Opening the ended legacy entry started a replacement endpoint' }
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows installer in-place disclosed terminal loss before preflight. Daemon $oldDaemonId and process $($original.Id) ended. Opening the entry reported the missing endpoint."
    Write-Output "Windows Setup in-place: stopped daemon=$oldDaemonId foreground=$($original.Id), independent Next daemon survives"

    $portableZip = Join-Path $fixture 'lyrel-0.5.6-windows-x86_64.zip'
    Invoke-WebRequest 'https://github.com/dlivxpr/lyrel/releases/download/v0.5.6/lyrel-0.5.6-windows-x86_64.zip' -OutFile $portableZip
    if ((Get-FileHash -LiteralPath $portableZip -Algorithm SHA256).Hash -ne '2CFBDAC817383A196178B8DDE9BB004B83D9E814F6687B12FBAA1A2BE748B80D') {
        throw 'Released v0.5.6 portable ZIP digest changed'
    }
    $portableDir = Join-Path $fixture 'legacy-portable'
    $nextPortableDir = Join-Path $fixture 'next-portable'
    Expand-Archive -LiteralPath $portableZip -DestinationPath $portableDir
    Expand-Archive -LiteralPath $candidateArchive.FullName -DestinationPath $nextPortableDir
    $portableConfig = Join-Path $portableDir 'data'
    New-Item -ItemType Directory -Path $portableConfig | Out-Null
    $portableDaemon = Start-Daemon $portableDir $portableConfig
    $portableCli = Join-Path $portableDir 'lyrel.exe'
    $workspace = (Invoke-Cli $portableCli @('--json', 'new', $fixture)) | ConvertFrom-Json
    $portablePane = [string]$workspace.pane
    $portableProcessFile = Join-Path $fixture 'portable-foreground-pid.txt'
    $portableAnswer = Join-Path $fixture 'portable-foreground-response.txt'
    $command = "[IO.File]::WriteAllText('$portableProcessFile', `$PID); Write-Output ('ORIGINAL ' + `$PID)"
    $null = Invoke-Cli $portableCli @('send', "%$portablePane", '--enter', $command)
    Wait-For { Test-Path -LiteralPath $portableProcessFile } 'The released portable foreground did not start'
    $portableOriginal = Get-Process -Id ([int](Get-Content -LiteralPath $portableProcessFile))
    $nextPortableConfig = Join-Path $nextPortableDir 'data-next-v1'
    New-Item -ItemType Directory -Path $nextPortableConfig | Out-Null
    $nextPortableDaemon = Start-Daemon $nextPortableDir $nextPortableConfig
    $nextPortableCli = Join-Path $nextPortableDir 'lyrel.exe'
    $capture = (Invoke-Cli $nextPortableCli @('--json', 'legacy', '--legacy-dir', $portableConfig, 'open', $portablePane)) | ConvertFrom-Json
    if ($capture.text -notlike "*ORIGINAL $($portableOriginal.Id)*" -or $capture.role -ne 'observer') { throw 'The separate portable package did not observe the released pane' }
    $command = "[IO.File]::WriteAllText('$portableAnswer', (`$PID.ToString() + ':LEGACY-602'))"
    $null = Invoke-Cli $nextPortableCli @('legacy', '--legacy-dir', $portableConfig, 'take-control', $portablePane, $command)
    Wait-For { (Test-Path -LiteralPath $portableAnswer) -and (Get-Content -Raw -LiteralPath $portableAnswer) -eq "$($portableOriginal.Id):LEGACY-602" } 'Original portable process did not accept input'
    $new = Invoke-Cli $nextPortableCli @('run', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', 'Write-Output ("NEXT-PORTABLE-602 " + $PID)')
    if ($new -notmatch 'NEXT-PORTABLE-602 (\d+)' -or [int]$Matches[1] -eq $portableOriginal.Id) { throw 'Separate portable Next terminal did not return a different PID' }
    $portableNextPid = [int]$Matches[1]
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows portable side-by-side kept foreground PID $($portableOriginal.Id) interactive. Next terminal PID $portableNextPid responded."
    Write-Output "Windows portable side-by-side: daemon=$($portableDaemon.Id) foreground=$($portableOriginal.Id) next=$portableNextPid"

    $portableStage = Join-Path $fixture 'portable-update'
    New-Item -ItemType Directory -Path $portableStage | Out-Null
    $updater = Join-Path $portableStage 'lyrel-updater.exe'
    Copy-Item -LiteralPath (Join-Path $portableDir 'lyrel-updater.exe') -Destination $updater
    $checksums = Join-Path $portableStage 'checksums.txt'
    $candidateHash = (Get-FileHash -LiteralPath $candidateArchive.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $checksums -Value "$candidateHash  $($candidateArchive.Name)" -Encoding ascii
    $version = $candidateArchive.Name -replace '^lyrel-(\d+\.\d+\.\d+)-windows-x86_64\.zip$', '$1'
    $resultFile = Join-Path $EvidenceDir 'portable-update-result.json'
    $updateLog = Join-Path $EvidenceDir 'portable-in-place.log'
    $finishedParent = [Diagnostics.Process]::Start($env:ComSpec, '/d /c exit 0')
    $finishedParent.WaitForExit()
    $env:LYREL_CONFIG_DIR = $portableConfig
    Remove-Item Env:LYREL_DATA_DIR -ErrorAction SilentlyContinue
    $update = [Diagnostics.ProcessStartInfo]::new($updater)
    $update.UseShellExecute = $false
    foreach ($arg in @('install-portable', [string]$finishedParent.Id, $candidateArchive.FullName, $checksums, $candidateArchive.Name,
        $portableDir, $version, $updateLog, $portableStage, '--config-dir', $portableConfig, '--result-file', $resultFile)) {
        $update.ArgumentList.Add($arg)
    }
    $updated = [Diagnostics.Process]::Start($update)
    if (-not $updated.WaitForExit(90000)) { $updated.Kill($true); throw 'Released portable updater timed out' }
    if ($updated.ExitCode -ne 0 -or -not ((Get-Content -Raw -LiteralPath $resultFile | ConvertFrom-Json).ok)) { throw 'Released portable updater failed' }
    Wait-For { $portableDaemon.HasExited -and $portableOriginal.HasExited } 'Portable replacement did not stop the original process'
    if ($nextDaemon.HasExited -or $nextPortableDaemon.HasExited) { throw 'Portable replacement stopped an independent Next daemon' }
    $env:LYREL_CONFIG_DIR = $nextPortableConfig
    $env:LYREL_DATA_DIR = $nextPortableConfig
    $output = & $nextPortableCli legacy --legacy-dir $portableConfig open $portablePane 2>&1
    if ($LASTEXITCODE -eq 0 -or ($output -join "`n") -notmatch 'legacy Pane endpoint') { throw 'Portable replacement left the old legacy entry reachable' }
    if (Test-Path -LiteralPath "$portableConfig/daemon.port") { throw 'Opening the ended portable entry started a replacement endpoint' }
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Released Windows portable updater ended foreground PID $($portableOriginal.Id) and the old daemon. The separate Next daemon survived."
    Write-Output "Windows portable in-place: stopped daemon=$($portableDaemon.Id) foreground=$($portableOriginal.Id), independent Next daemons survive"
} finally {
    foreach ($daemon in $started) {
        if (-not $daemon.HasExited) { $daemon.Kill($true); $daemon.WaitForExit(5000) | Out-Null }
        $daemon.Dispose()
    }
}

# The final legacy CLI probe must fail. Report the scenario's own result
# after its assertions and cleanup so the runner does not copy that probe's exit code.
exit 0
