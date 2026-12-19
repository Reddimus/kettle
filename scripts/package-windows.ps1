#Requires -Version 7.4
param([Parameter(Mandatory)][string]$Archive)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((rustc -vV) -cnotcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Windows releases require the x86_64 MSVC host toolchain'
}
$version = python -c "import tomllib; print(tomllib.load(open('Cargo.toml', 'rb'))['workspace']['package']['version'])"
$revision = git rev-parse --short=12 HEAD
$baseTemp = if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    [IO.Path]::GetTempPath()
} else {
    $env:RUNNER_TEMP
}
$archiveFull = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Archive)
$archiveDir = Split-Path -Parent $archiveFull
if (-not [string]::IsNullOrWhiteSpace($archiveDir)) {
    [void][IO.Directory]::CreateDirectory($archiveDir)
}
$workDir = Join-Path $baseTemp ('kettle-windows-package-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($workDir)
try {
    $stagedArchive = Join-Path $workDir 'kettle.zip'
    $root = Join-Path $workDir 'extracted'
    python scripts/package-manifest.py package-windows --archive $stagedArchive --root $root --version $version

    foreach ($name in 'kettle.exe', 'kettle.com') {
        $path = Join-Path $root $name
        # The updater reads the fixed product version, independent of the CLI.
        $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($path)
        $product = $info.ProductMajorPart, $info.ProductMinorPart, $info.ProductBuildPart, $info.ProductPrivatePart
        if (($product -join '.') -cne "$version.0") {
            throw "$name has fixed product version $($product -join '.'), expected $version.0"
        }
        $actual = (& $path --version | Out-String).Trim()
        if ($actual -cne "kettle $version ($revision)") {
            throw "$name reported '$actual', expected kettle $version ($revision)"
        }
    }

    # --version is handled by the shim itself. Require a real round trip to kettle.exe.
    $snippet = & "$root/kettle.com" --shell-integration powershell
    $expected = Get-Content -LiteralPath "$root/shell-integration/kettle.ps1"
    if (($snippet -join "`n") -cne ($expected -join "`n")) {
        throw 'The extracted console launcher did not return the packaged PowerShell integration'
    }

    $digest = (Get-FileHash -LiteralPath $stagedArchive -Algorithm SHA256).Hash.ToLowerInvariant()
    $filename = Split-Path -Leaf $archiveFull
    $stagedSha = "$stagedArchive.sha256"
    Set-Content -LiteralPath $stagedSha -Value "$digest  $filename`n" -Encoding ascii -NoNewline
    Move-Item -LiteralPath $stagedArchive -Destination $archiveFull -Force
    Move-Item -LiteralPath $stagedSha -Destination "$archiveFull.sha256" -Force
} finally {
    if (Test-Path -LiteralPath $workDir) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
