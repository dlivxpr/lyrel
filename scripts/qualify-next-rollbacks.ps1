# M3 <-> M4 bidirectional compatibility and rollback qualification gate (#630) for Windows.
# Builds real M3 (193aa420) and M4 (HEAD) release binaries for lyrel-runtime,
# lyrel-holder, and lyrel-client via scripts/cargo-windows.ps1, stages them into
# isolated directories (including pinned ConPTY), and executes the cross-version
# test suite covering both M3 -> M4 upgrade and M4 -> M3 rollback.
param(
    [string]$OutDir = '',
    [string]$Target = '',
    [string]$M3Commit = '193aa42008b42663a1a3070407b511a56184e09e',
    [string]$M3BinDir = '',
    [string]$M4BinDir = ''
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

$Repo = (& git -C $PSScriptRoot rev-parse --show-toplevel).Trim()
if ($LASTEXITCODE -ne 0) { throw 'Failed to resolve git repository root' }
$M4Rev = (& git -C $Repo rev-parse --verify HEAD).Trim()
if ($LASTEXITCODE -ne 0) { throw 'Failed to resolve HEAD commit' }

function Resolve-M3Commit {
    param([string]$Commit)
    $resolved = & git -C $Repo rev-parse --verify "$Commit^{commit}" 2>$null
    if ($LASTEXITCODE -eq 0 -and $resolved) {
        return $resolved.Trim()
    }
    Write-Host "M3 baseline $Commit not present locally; attempting git fetch from origin..."
    & git -C $Repo fetch --no-tags origin $Commit 2>$null
    if ($LASTEXITCODE -ne 0) {
        & git -C $Repo fetch --no-tags origin lyrel-next 2>$null
    }
    $resolved = & git -C $Repo rev-parse --verify "$Commit^{commit}" 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $resolved) {
        throw "M3 baseline commit $Commit is unavailable in git history."
    }
    return $resolved.Trim()
}

function Find-ReleaseDir {
    param([string]$WorkDir, [string]$PreferredTargetDir, [string]$TargetTriple)
    $candidates = @()
    if ($PreferredTargetDir) {
        $candidates += if ($TargetTriple) { Join-Path $PreferredTargetDir (Join-Path $TargetTriple 'release') } else { Join-Path $PreferredTargetDir 'release' }
    }
    $meta = (& cargo metadata --manifest-path (Join-Path $WorkDir 'Cargo.toml') --no-deps --format-version 1) | ConvertFrom-Json
    if ($LASTEXITCODE -eq 0 -and $meta.target_directory) {
        $candidates += if ($TargetTriple) { Join-Path $meta.target_directory (Join-Path $TargetTriple 'release') } else { Join-Path $meta.target_directory 'release' }
    }
    $localTarget = Join-Path $WorkDir 'target'
    $candidates += if ($TargetTriple) { Join-Path $localTarget (Join-Path $TargetTriple 'release') } else { Join-Path $localTarget 'release' }
    foreach ($dir in $candidates) {
        if (Test-Path -LiteralPath (Join-Path $dir 'lyrel-runtime.exe') -PathType Leaf) {
            return $dir
        }
    }
    throw "Could not locate built release binaries in any of: $($candidates -join ', ')"
}

function Copy-StagedBinaries {
    param([string]$SrcDir, [string]$DstDir)
    New-Item -ItemType Directory -Path $DstDir -Force | Out-Null
    foreach ($bin in @('lyrel-runtime.exe', 'lyrel-holder.exe', 'lyrel-client.exe')) {
        $src = Join-Path $SrcDir $bin
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
            throw "Missing required binary: $src"
        }
        Copy-Item -Force -LiteralPath $src -Destination (Join-Path $DstDir $bin)
    }
    $conptyDir = Join-Path $SrcDir 'conpty'
    if (Test-Path -LiteralPath $conptyDir -PathType Container) {
        Copy-Item -Recurse -Force -LiteralPath $conptyDir -Destination (Join-Path $DstDir 'conpty')
    }
}

function Write-BinaryHashes {
    param([string]$Dir, [string]$DestFile)
    $lines = @()
    foreach ($name in @('lyrel-runtime.exe', 'lyrel-holder.exe', 'lyrel-client.exe')) {
        $p = Join-Path $Dir $name
        $h = (Get-FileHash -Path $p -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines += "$h  $name"
    }
    Set-Content -Path $DestFile -Value $lines -Encoding utf8NoBOM
}

$ConptySource = Join-Path $Repo '.conpty'
if (-not (Test-Path -LiteralPath $ConptySource -PathType Container)) {
    throw "Missing $ConptySource. Run scripts/prepare-conpty.ps1 before qualification."
}

$TargetArgs = @()
if ($Target) {
    $TargetArgs = @('--target', $Target)
}

$TmpRoot = Join-Path ([IO.Path]::GetTempPath()) ("lyrel-m3-m4-qual-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $TmpRoot -Force | Out-Null
$M3Worktree = ''
$OldM3Env = $env:LYREL_M3_BIN_DIR
$OldM4Env = $env:LYREL_M4_BIN_DIR

try {
    if (-not $M3BinDir) {
        $M3Rev = Resolve-M3Commit -Commit $M3Commit
        $M3Worktree = Join-Path $TmpRoot 'm3-src'
        $M3TargetDir = Join-Path $TmpRoot 'm3-target'
        $M3StagedDir = Join-Path $TmpRoot 'm3-bin'

        Write-Host "Checking out M3 baseline $M3Rev into $M3Worktree..."
        & git -C $Repo worktree add --detach $M3Worktree $M3Rev
        if ($LASTEXITCODE -ne 0) { throw "git worktree add failed for $M3Rev" }

        Copy-Item -Recurse -Force -LiteralPath $ConptySource -Destination (Join-Path $M3Worktree '.conpty')

        Write-Host "Building M3 ($M3Rev) release binaries (lyrel-runtime, lyrel-holder, lyrel-client)..."
        Push-Location $M3Worktree
        try {
            & pwsh -NoProfile -File (Join-Path $M3Worktree 'scripts\cargo-windows.ps1') build --release --locked @TargetArgs --target-dir $M3TargetDir -p lyrel-runtime -p lyrel-holder -p lyrel-client
            if ($LASTEXITCODE -ne 0) { throw 'Building M3 release binaries failed' }
        } finally {
            Pop-Location
        }

        $m3Out = Find-ReleaseDir -WorkDir $M3Worktree -PreferredTargetDir $M3TargetDir -TargetTriple $Target
        Copy-StagedBinaries -SrcDir $m3Out -DstDir $M3StagedDir
        $M3BinDir = $M3StagedDir
    } else {
        $M3Rev = $M3Commit
        $M3BinDir = (Resolve-Path -LiteralPath $M3BinDir).Path
    }

    if (-not $M4BinDir) {
        $M4StagedDir = Join-Path $TmpRoot 'm4-bin'
        Write-Host "Building M4 ($M4Rev) release binaries (lyrel-runtime, lyrel-holder, lyrel-client)..."
        Push-Location $Repo
        try {
            & pwsh -NoProfile -File (Join-Path $Repo 'scripts\cargo-windows.ps1') build --release --locked @TargetArgs -p lyrel-runtime -p lyrel-holder -p lyrel-client
            if ($LASTEXITCODE -ne 0) { throw 'Building M4 release binaries failed' }
        } finally {
            Pop-Location
        }

        $m4Out = Find-ReleaseDir -WorkDir $Repo -PreferredTargetDir '' -TargetTriple $Target
        Copy-StagedBinaries -SrcDir $m4Out -DstDir $M4StagedDir
        $M4BinDir = $M4StagedDir
    } else {
        $M4BinDir = (Resolve-Path -LiteralPath $M4BinDir).Path
    }

    foreach ($dir in @($M3BinDir, $M4BinDir)) {
        foreach ($bin in @('lyrel-runtime.exe', 'lyrel-holder.exe', 'lyrel-client.exe')) {
            $exe = Join-Path $dir $bin
            if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
                throw "Missing required binary: $exe"
            }
        }
    }

    if ($OutDir) {
        New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
        $OutDir = (Resolve-Path -LiteralPath $OutDir).Path
        Set-Content -Path (Join-Path $OutDir 'revisions') -Value @("M3=$M3Rev", "M4=$M4Rev") -Encoding utf8NoBOM
        Write-BinaryHashes -Dir $M3BinDir -DestFile (Join-Path $OutDir 'M3-SHA256SUMS')
        Write-BinaryHashes -Dir $M4BinDir -DestFile (Join-Path $OutDir 'M4-SHA256SUMS')
    }

    $env:LYREL_M3_BIN_DIR = $M3BinDir
    $env:LYREL_M4_BIN_DIR = $M4BinDir

    Write-Host "Running M3 ($M3Rev) <-> M4 ($M4Rev) bidirectional qualification suite..."
    Push-Location $Repo
    try {
        if ($OutDir) {
            $LogPath = Join-Path $OutDir 'm3_m4_compat.log'
            & pwsh -NoProfile -File (Join-Path $Repo 'scripts\cargo-windows.ps1') test --locked @TargetArgs -p lyrel-runtime --test m3_m4_compat -- --include-ignored --nocapture 2>&1 | Tee-Object -FilePath $LogPath
        } else {
            & pwsh -NoProfile -File (Join-Path $Repo 'scripts\cargo-windows.ps1') test --locked @TargetArgs -p lyrel-runtime --test m3_m4_compat -- --include-ignored --nocapture
        }
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Pop-Location
    }
} finally {
    $env:LYREL_M3_BIN_DIR = $OldM3Env
    $env:LYREL_M4_BIN_DIR = $OldM4Env
    if ($M3Worktree -and (Test-Path -LiteralPath $M3Worktree)) {
        & git -C $Repo worktree remove --force $M3Worktree 2>$null
    }
    if ($TmpRoot -and (Test-Path -LiteralPath $TmpRoot)) {
        Remove-Item -Recurse -Force -LiteralPath $TmpRoot -ErrorAction SilentlyContinue
    }
}
