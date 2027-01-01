param(
    [ValidateSet("fast", "rust", "ts", "full", "changed")]
    [string]$Tier = "full",
    [switch]$Profile,
    [switch]$Coverage,
    [int]$Repeat = 1,
    [int]$NshJobs = 0,
    [switch]$KeepArtifacts
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($Repeat -lt 1) {
    throw "-Repeat must be >= 1 (got $Repeat)"
}
if ($NshJobs -le 0) {
    $NshJobs = [Math]::Min(10, [Environment]::ProcessorCount)
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $RepoRoot

function Get-LeakedTempDirs {
    $nshDir = Join-Path $RepoRoot ".nsh"
    if (-not (Test-Path $nshDir)) {
        return @()
    }
    return @(Get-ChildItem -Path $nshDir -Directory -Filter "lyrel-*" -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
}

function Get-StrayProcesses {
    $procs = Get-Process -Name "lyrel-daemon", "lyrel-terminal-worker" -ErrorAction SilentlyContinue
    if (-not $procs) {
        return @()
    }
    return @($procs | ForEach-Object { "$($_.ProcessName):$($_.Id)" })
}

function Get-ProfrawFiles {
    return @(Get-ChildItem -Path $RepoRoot -Filter "*.profraw" -Recurse -File -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -notmatch '\\\.git\\' -and $_.FullName -notmatch '\\node_modules\\' } |
        ForEach-Object { $_.FullName })
}

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][scriptblock]$Action
    )
    Write-Host "==> [$Name]" -ForegroundColor Cyan
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    & $Action
    $exitCode = $LASTEXITCODE
    $sw.Stop()
    $secs = [math]::Round($sw.Elapsed.TotalSeconds, 2)
    $script:StepResults += [PSCustomObject]@{
        Step    = $Name
        Seconds = $secs
        Exit    = $exitCode
    }
    if ($exitCode -ne 0) {
        Write-Host "FAIL [$Name] exit=$exitCode (${secs}s)" -ForegroundColor Red
        throw "Step '$Name' failed with exit code $exitCode"
    }
    Write-Host "PASS [$Name] (${secs}s)" -ForegroundColor Green
}

function Resolve-ChangedTiers {
    $status = @(git status --porcelain 2>$null)
    $diff = @(git diff --name-only HEAD 2>$null)
    $paths = @($status | ForEach-Object {
        if ($_.Length -ge 4) { $_.Substring(3).Trim() } else { $_ }
    }) + $diff | Where-Object { $_ } | Sort-Object -Unique

    if ($paths.Count -eq 0) {
        return @("fast")
    }

    $needsFull = $false
    $needsRust = $false
    $needsTs = $false
    foreach ($p in $paths) {
        $norm = $p -replace "\\", "/"
        if ($norm -match "^(Cargo\.toml|Cargo\.lock|nsh\.json|nsh\.lock|theme\.json|tsconfig\.json|\.config/)") {
            $needsFull = $true
            break
        }
        if ($norm -match "^ext/lyrel-native/") {
            $needsFull = $true
            break
        }
        if ($norm -match "^crates/") {
            $needsRust = $true
        }
        if ($norm -match "^(App\.tsx|App\.test\.tsx|src/|locales/)") {
            $needsTs = $true
        }
    }

    if ($needsFull -or ($needsRust -and $needsTs)) {
        return @("check", "build", "rust", "ts")
    }
    $out = @()
    if ($needsRust) { $out += "rust" }
    if ($needsTs) { $out += @("check", "build", "ts") }
    if ($out.Count -eq 0) { return @("fast") }
    return $out
}

function Show-TsProfile {
    param([string]$JsonPath)
    if (-not (Test-Path $JsonPath)) { return }
    $raw = Get-Content -Path $JsonPath -Raw -Encoding UTF8
    if (-not $raw) { return }
    $data = $raw | ConvertFrom-Json
    $fileRows = @()
    foreach ($f in $data.files) {
        $totalMs = 0
        foreach ($t in $f.tests) {
            $totalMs += [int]$t.elapsed_ms
        }
        $fileRows += [PSCustomObject]@{
            File = $f.file
            Tests = @($f.tests).Count
            Seconds = [math]::Round($totalMs / 1000.0, 2)
        }
    }
    Write-Host "`nTop 10 slowest TS test files:" -ForegroundColor Yellow
    $fileRows | Sort-Object Seconds -Descending | Select-Object -First 10 | Format-Table -AutoSize
}

try {
    for ($iter = 1; $iter -le $Repeat; $iter++) {
        $script:StepResults = @()
        $beforeDirs = Get-LeakedTempDirs
        $beforeProcs = Get-StrayProcesses
        $beforeProfraw = Get-ProfrawFiles
        $iterSw = [System.Diagnostics.Stopwatch]::StartNew()

        Write-Host "`n=== Lyrel Test Suite (tier=$Tier, run $iter/$Repeat) ===" -ForegroundColor Magenta

        $plan = @()
        switch ($Tier) {
            "fast"    { $plan = @("check", "build", "rust-fast") }
            "rust"    { $plan = @("rust") }
            "ts"      { $plan = @("ts") }
            "full"    { $plan = @("check", "build", "rust", "ts") }
            "changed" { $plan = Resolve-ChangedTiers }
        }

        if ($Coverage -and -not ($plan -contains "ts")) {
            Write-Host "Note: -Coverage applies to TS/TSX tests only (Rust llvm-cov is disabled in this repository)." -ForegroundColor Yellow
        }

        foreach ($stage in $plan) {
            switch ($stage) {
                "check"     { Invoke-Step "nsh-check" { nsh check } }
                "build"     { Invoke-Step "nsh-build" { nsh build } }
                "rust-fast" { Invoke-Step "rust-fast" { cargo nextest run -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows } }
                "rust" {
                    Invoke-Step "rust-nextest" { cargo nextest run --workspace }
                    if (-not ($plan -contains "ts")) {
                        Invoke-Step "lyrel-native-cargo-test" { cargo test --manifest-path ext/lyrel-native/Cargo.toml }
                    }
                }
                "ts" {
                    $jsonOut = Join-Path $env:TEMP "lyrel_nsh_suite.json"
                    if ($Coverage) {
                        Invoke-Step "nsh-test-coverage" {
                            nsh test --coverage --reporter json -j $NshJobs | Set-Content -Path $jsonOut -Encoding UTF8
                        }
                    } else {
                        Invoke-Step "nsh-test" {
                            nsh test --reporter json -j $NshJobs | Set-Content -Path $jsonOut -Encoding UTF8
                        }
                    }
                    if ($Profile) { Show-TsProfile -JsonPath $jsonOut }
                    if (-not $KeepArtifacts -and (Test-Path $jsonOut)) { Remove-Item $jsonOut -Force -ErrorAction SilentlyContinue }
                }
            }
        }

        $iterSw.Stop()
        $afterDirs = Get-LeakedTempDirs
        $afterProcs = Get-StrayProcesses
        $afterProfraw = Get-ProfrawFiles
        $newDirs = @($afterDirs | Where-Object { $beforeDirs -notcontains $_ })
        $newProcs = @($afterProcs | Where-Object { $beforeProcs -notcontains $_ })
        $newProfraw = @($afterProfraw | Where-Object { $beforeProfraw -notcontains $_ })

        Write-Host "`n--- Summary (run $iter/$Repeat, total=$([math]::Round($iterSw.Elapsed.TotalSeconds, 2))s) ---" -ForegroundColor Cyan
        $script:StepResults | Format-Table -AutoSize
        Write-Host "Hygiene: new .nsh/lyrel-* dirs=$($newDirs.Count), new stray procs=$($newProcs.Count), new *.profraw=$($newProfraw.Count)"
        if ($newDirs.Count -gt 0) {
            $newDirs | ForEach-Object { Write-Host "  LEAKED DIR: $_" -ForegroundColor Red }
            throw "Detected $($newDirs.Count) leaked .nsh/lyrel-* temp directories."
        }
        if ($newProfraw.Count -gt 0) {
            $newProfraw | ForEach-Object { Write-Host "  LEAKED PROFRAW: $_" -ForegroundColor Red }
            throw "Detected $($newProfraw.Count) leaked *.profraw files."
        }
        if ($newProcs.Count -gt 0) {
            $newProcs | ForEach-Object { Write-Host "  STRAY PROC: $_" -ForegroundColor Yellow }
        }
    }
} finally {
    Pop-Location
}
