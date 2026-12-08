param(
    [Parameter(Mandatory)][string]$CandidateSetup,
    [Parameter(Mandatory)][string]$CandidateZip,
    [Parameter(Mandatory)][string]$EvidenceDir
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'The Windows installer and portable verification scenarios require a disposable GitHub-hosted Windows runner.'
}
$CandidateSetup = (Resolve-Path -LiteralPath $CandidateSetup).Path
$candidateArchive = Get-Item -LiteralPath $CandidateZip
$EvidenceDir = [IO.Path]::GetFullPath($EvidenceDir)
if ($candidateArchive.Name -notmatch '^lyrel-(\d+\.\d+\.\d+)-windows-x86_64\.zip$') {
    throw "Unexpected candidate portable ZIP name: $($candidateArchive.Name)"
}
$version = $Matches[1]

$legacyId = '{E57DD2B4-E65D-4F13-9E2E-8D929125780A}_is1'
$sideId = '{9AD2869D-01BD-46A3-B607-4038FDEAF912}_is1'
foreach ($hive in @('HKCU', 'HKLM')) {
    foreach ($id in @($legacyId, $sideId)) {
        if (Test-Path "${hive}:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$id") {
            throw 'The runner already has a Lyrel registration.'
        }
    }
}

$fixture = Join-Path $env:RUNNER_TEMP "lyrel-m4-win-$([Guid]::NewGuid().ToString('N'))"
$installDir = Join-Path $fixture 'inno-program'
$sideDir = Join-Path $fixture 'side-program'
$portableDir = Join-Path $fixture 'portable-program'
$prevState = Join-Path $fixture 'prev-state'
$installState = Join-Path $fixture 'inno-state'
$sideState = Join-Path $fixture 'side-state'
$portableState = Join-Path $fixture 'portable-state'
# Only create the fixture root and evidence directory; let lyrel-runtime.exe
# create each state directory itself via store::windows::create_private so it
# receives a private owner-only DACL instead of inheriting $RUNNER_TEMP's ACL.
New-Item -ItemType Directory -Force $fixture, $EvidenceDir | Out-Null
Remove-Item Env:LYREL_WS, Env:LYREL_PANE, Env:LYREL_BLOCK_ID, Env:LYREL_CONFIG_DIR, Env:LYREL_DATA_DIR -ErrorAction SilentlyContinue
$started = [Collections.Generic.List[Diagnostics.Process]]::new()
$foreground = $null

function Wait-For([scriptblock]$Condition, [string]$Failure) {
    $until = [DateTime]::UtcNow.AddSeconds(15)
    while (-not (& $Condition)) {
        if ([DateTime]::UtcNow -gt $until) { throw $Failure }
        Start-Sleep -Milliseconds 100
    }
}

function Assert-VersionedHelpers([string]$Directory, [string]$Label) {
    foreach ($required in @(
        'lyrel-app.exe',
        'lyrel.exe',
        'lyrel-updater.exe',
        "server/next/$version/lyrel-runtime.exe",
        "server/next/$version/lyrel-holder.exe"
    )) {
        if (-not (Test-Path -LiteralPath (Join-Path $Directory $required) -PathType Leaf)) {
            throw "$Label is missing required binary: $required"
        }
    }
    foreach ($flat in @('server/next/lyrel-runtime.exe', 'server/next/lyrel-holder.exe')) {
        if (Test-Path -LiteralPath (Join-Path $Directory $flat)) {
            throw "$Label carries retired flat helper path: $flat"
        }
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
    Assert-VersionedHelpers $Directory $Label
    return $log
}

function Start-NextRuntime([string]$HelperDir, [string]$StateDir) {
    $runtimeExe = Join-Path $HelperDir 'lyrel-runtime.exe'
    $holderExe = Join-Path $HelperDir 'lyrel-holder.exe'
    $info = [Diagnostics.ProcessStartInfo]::new($runtimeExe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardError = $true
    $info.WorkingDirectory = $fixture
    $info.ArgumentList.Add($StateDir)
    $info.ArgumentList.Add($holderExe)
    $runtime = [Diagnostics.Process]::Start($info)
    $stderrTask = $runtime.StandardError.ReadToEndAsync()
    $started.Add($runtime)
    $endpoint = Join-Path $StateDir 'terminal-runtime-v2.json'
    $until = [DateTime]::UtcNow.AddSeconds(15)
    while (-not (Test-Path -LiteralPath $endpoint -PathType Leaf)) {
        if ($runtime.HasExited) {
            $errText = $stderrTask.GetAwaiter().GetResult().Trim()
            throw "Next lyrel-runtime exited with code $($runtime.ExitCode) before binding terminal-runtime-v2.json in ${StateDir}: $errText"
        }
        if ([DateTime]::UtcNow -gt $until) {
            throw "Next lyrel-runtime did not bind terminal-runtime-v2.json in $StateDir"
        }
        Start-Sleep -Milliseconds 100
    }
    return $runtime
}

function Invoke-Cli([string]$Cli, [string]$RuntimeDir, [string[]]$Arguments) {
    $allArgs = @('--runtime-dir', $RuntimeDir) + $Arguments
    $lines = & $Cli @allArgs
    if ($LASTEXITCODE -ne 0) { throw "Lyrel CLI failed: $($allArgs -join ' ')" }
    return ($lines -join "`n")
}

try {
    # 1. Fresh Inno Setup install with versioned server/next/<version>/ helpers.
    $null = Run-Setup $CandidateSetup $installDir 'next-inno-install'
    if (-not (Test-Path -LiteralPath (Join-Path $installDir '.lyrel-inno-install') -PathType Leaf)) {
        throw 'Inno install did not write .lyrel-inno-install marker'
    }
    if (Test-Path -LiteralPath (Join-Path $installDir '.lyrel-portable')) {
        throw 'Inno install unexpectedly wrote .lyrel-portable marker'
    }

    # 2. Simulate a running previous generation under server/next/0.0.0-prev/ with
    #    a live, image-locked lyrel-holder.exe and foreground shell, then run an
    #    in-place Inno Setup upgrade over the same install directory.
    $prevHelperDir = Join-Path $installDir 'server/next/0.0.0-prev'
    New-Item -ItemType Directory -Force -Path $prevHelperDir | Out-Null
    Copy-Item -LiteralPath (Join-Path $installDir "server/next/$version/lyrel-runtime.exe") -Destination (Join-Path $prevHelperDir 'lyrel-runtime.exe')
    Copy-Item -LiteralPath (Join-Path $installDir "server/next/$version/lyrel-holder.exe") -Destination (Join-Path $prevHelperDir 'lyrel-holder.exe')

    $prevRuntime = Start-NextRuntime $prevHelperDir $prevState
    $installCli = Join-Path $installDir 'lyrel.exe'
    $prevStatus = (Invoke-Cli $installCli $prevState @('--json', 'status')) | ConvertFrom-Json
    if ([int]$prevStatus.protocol_version -ne 4) {
        throw "Expected Next protocol_version 4 from previous-generation runtime, got $($prevStatus.protocol_version)"
    }

    $processFile = Join-Path $fixture 'foreground-pid.txt'
    $holdCmd = "[IO.File]::WriteAllText('$processFile', `$PID); Start-Sleep -Seconds 120"
    $null = Invoke-Cli $installCli $prevState @('--json', 'run', '--wait=false', '--keep', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', $holdCmd)
    Wait-For { Test-Path -LiteralPath $processFile -PathType Leaf } 'Kept Next foreground process did not start'
    $foreground = Get-Process -Id ([int](Get-Content -LiteralPath $processFile))

    $null = Run-Setup $CandidateSetup $installDir 'next-inno-upgrade'
    if ($prevRuntime.HasExited -or $foreground.HasExited) {
        throw 'In-place Inno Setup upgrade terminated a running previous-generation lyrel-runtime/lyrel-holder session'
    }

    $installRuntime = Start-NextRuntime (Join-Path $installDir "server/next/$version") $installState
    $setupRun = Invoke-Cli $installCli $installState @('run', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', 'Write-Output (''NEXT-SETUP '' + $PID); Start-Sleep -Milliseconds 300')
    if ($setupRun -notmatch 'NEXT-SETUP (\d+)' -or [int]$Matches[1] -eq $foreground.Id) {
        throw 'Upgraded Inno Setup Next runtime did not execute a distinct foreground process'
    }
    $setupPid = [int]$Matches[1]
    if ($env:GITHUB_STEP_SUMMARY) {
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows Inno Setup install & upgrade kept previous-generation runtime $($prevRuntime.Id) and foreground PID $($foreground.Id) alive; upgraded runtime $($installRuntime.Id) ran PID $setupPid."
    }
    Write-Output "Windows Inno Setup install & upgrade: prev_runtime=$($prevRuntime.Id) kept_foreground=$($foreground.Id) upgraded_runtime=$($installRuntime.Id) ran=$setupPid"

    # 3. Side-by-side Inno Setup install (/SIDE-BY-SIDE=1) keeps existing runtime alive.
    $sideLog = Run-Setup $CandidateSetup $sideDir 'next-side-by-side' @('/SIDE-BY-SIDE=1')
    if (-not (Select-String -Quiet -LiteralPath $sideLog -SimpleMatch 'Your existing Lyrel installation and its running terminals stay available.')) {
        throw 'Setup did not disclose the side-by-side consequence'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $sideDir '.lyrel-side-by-side') -PathType Leaf)) {
        throw 'Side-by-side Setup did not write .lyrel-side-by-side marker'
    }
    if ($prevRuntime.HasExited -or $foreground.HasExited) {
        throw 'Side-by-side Setup stopped the running previous-generation session'
    }
    $sideRuntime = Start-NextRuntime (Join-Path $sideDir "server/next/$version") $sideState
    $sideCli = Join-Path $sideDir 'lyrel.exe'
    $sideRun = Invoke-Cli $sideCli $sideState @('run', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', 'Write-Output (''NEXT-SIDE '' + $PID); Start-Sleep -Milliseconds 300')
    if ($sideRun -notmatch 'NEXT-SIDE (\d+)' -or [int]$Matches[1] -eq $foreground.Id) {
        throw 'Side-by-side Next runtime did not execute a distinct foreground process'
    }
    $sidePid = [int]$Matches[1]
    if ($env:GITHUB_STEP_SUMMARY) {
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows Inno Setup side-by-side kept foreground PID $($foreground.Id) alive; side-by-side runtime $($sideRuntime.Id) ran PID $sidePid."
    }
    Write-Output "Windows Inno Setup side-by-side: runtime=$($sideRuntime.Id) ran=$sidePid"

    # 4. Portable ZIP extraction verifies versioned helpers and Next runtime binding.
    Expand-Archive -LiteralPath $candidateArchive.FullName -DestinationPath $portableDir
    if (-not (Test-Path -LiteralPath (Join-Path $portableDir '.lyrel-portable') -PathType Leaf)) {
        throw 'Portable ZIP is missing .lyrel-portable marker'
    }
    if (Test-Path -LiteralPath (Join-Path $portableDir '.lyrel-inno-install')) {
        throw 'Portable ZIP unexpectedly contains .lyrel-inno-install marker'
    }
    Assert-VersionedHelpers $portableDir 'Portable ZIP'
    $portableRuntime = Start-NextRuntime (Join-Path $portableDir "server/next/$version") $portableState
    $portableCli = Join-Path $portableDir 'lyrel.exe'
    $portableStatus = (Invoke-Cli $portableCli $portableState @('--json', 'status')) | ConvertFrom-Json
    if ([int]$portableStatus.protocol_version -ne 4) {
        throw "Expected Next protocol_version 4 from portable runtime, got $($portableStatus.protocol_version)"
    }
    $portableRun = Invoke-Cli $portableCli $portableState @('run', '--', 'powershell.exe', '-NoLogo', '-NoProfile', '-Command', 'Write-Output (''NEXT-PORTABLE '' + $PID); Start-Sleep -Milliseconds 300')
    if ($portableRun -notmatch 'NEXT-PORTABLE (\d+)' -or [int]$Matches[1] -eq $foreground.Id) {
        throw 'Portable Next runtime did not execute a distinct foreground process'
    }
    $portablePid = [int]$Matches[1]
    if ($env:GITHUB_STEP_SUMMARY) {
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "- Windows portable ZIP bound terminal-runtime-v2.json on runtime $($portableRuntime.Id) and ran PID $portablePid."
    }
    Write-Output "Windows portable ZIP: runtime=$($portableRuntime.Id) ran=$portablePid"
} finally {
    if ($foreground -and -not $foreground.HasExited) {
        try { $foreground.Kill($true); $foreground.WaitForExit(5000) | Out-Null } catch {}
    }
    foreach ($runtime in $started) {
        if (-not $runtime.HasExited) {
            try { $runtime.Kill($true); $runtime.WaitForExit(5000) | Out-Null } catch {}
        }
        $runtime.Dispose()
    }
    Get-Process -Name 'lyrel-holder' -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -and $_.Path.StartsWith($fixture, [StringComparison]::OrdinalIgnoreCase) } catch { $false }
    } | ForEach-Object {
        try { $_.Kill($true) } catch {}
    }
}

exit 0
