# Shared by the Cargo wrapper, its native test runner and release packaging.
# Integrity is always checked against the repository pin.
function Get-PinnedConptyManifest {
    Get-Content -LiteralPath (Join-Path $PSScriptRoot '../assets/windows/conpty/manifest.json') -Raw | ConvertFrom-Json
}

function Get-ConptyRelativeDirectory($PackageVersion) {
    # Use ASCII digits and an absolute end anchor before deriving any path.
    if ($PackageVersion -isnot [string] -or $PackageVersion -notmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z') {
        throw "invalid ConPTY packageVersion: '$PackageVersion'"
    }
    return "conpty/$PackageVersion"
}

function Get-PinnedConptyFiles {
    param($Manifest = (Get-PinnedConptyManifest))
    $Root = Split-Path $PSScriptRoot -Parent
    $Prepared = if ($env:LYREL_CONPTY_DIR) { $env:LYREL_CONPTY_DIR } else { '.conpty' }
    if (-not [IO.Path]::IsPathRooted($Prepared)) { $Prepared = Join-Path $Root $Prepared }
    $RelativeDirectory = Get-ConptyRelativeDirectory $Manifest.packageVersion
    $Files = @(
        @{ Name = 'conpty.dll'; Source = Join-Path $Prepared 'x64/conpty.dll'; Hash = $Manifest.files.x64.'conpty.dll' },
        @{ Name = 'OpenConsole.exe'; Source = Join-Path $Prepared 'x64/OpenConsole.exe'; Hash = $Manifest.files.x64.'OpenConsole.exe' },
        @{ Name = 'LICENSE-ConPTY.txt'; Source = Join-Path $Prepared 'LICENSE-ConPTY.txt'; Hash = $Manifest.licenseSha256 }
    )
    foreach ($File in $Files) {
        if (-not (Test-Path -LiteralPath $File.Source -PathType Leaf) -or
            (Get-FileHash -LiteralPath $File.Source -Algorithm SHA256).Hash -ne $File.Hash) {
            throw "missing or mismatched ConPTY file: $($File.Source); run pwsh scripts/prepare-conpty.ps1"
        }
        $File.Length = (Get-Item -LiteralPath $File.Source).Length
        $File.RelativeDirectory = $RelativeDirectory
    }
    return $Files
}

function Copy-PinnedConptyFiles {
    param([string]$Directory, [object[]]$Files, [switch]$Flat)
    # Only the remote server's isolated archive stage uses the flat layout.
    if (-not $Flat) { $Directory = Join-Path $Directory $Files[0].RelativeDirectory }
    New-Item -ItemType Directory -Force -Path $Directory | Out-Null
    # Each caller deduplicates directories. Never replace a matching loaded DLL.
    foreach ($File in $Files) {
        $Destination = Join-Path $Directory $File.Name
        if ((Test-Path -LiteralPath $Destination -PathType Leaf) -and
            (Get-Item -LiteralPath $Destination).Length -eq $File.Length -and
            (Get-FileHash -LiteralPath $Destination -Algorithm SHA256).Hash -eq $File.Hash) {
            continue
        }
        Copy-Item -LiteralPath $File.Source -Destination $Destination -Force
        if ((Get-FileHash -LiteralPath $Destination -Algorithm SHA256).Hash -ne $File.Hash) {
            throw "staged ConPTY SHA-256 mismatch: $Destination"
        }
    }
}
