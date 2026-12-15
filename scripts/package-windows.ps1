#Requires -Version 7.4
param([Parameter(Mandatory)][string]$Archive)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((rustc -vV) -cnotcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Windows releases require the x86_64 MSVC host toolchain'
}
$version = python -c "import tomllib; print(tomllib.load(open('Cargo.toml', 'rb'))['workspace']['package']['version'])"
$revision = git rev-parse --short=12 HEAD
$root = Join-Path $env:RUNNER_TEMP 'kettle-windows-extracted'
python scripts/package-manifest.py package-windows --archive $Archive --root $root --version $version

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

$digest = (Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash.ToLowerInvariant()
$filename = Split-Path -Leaf $Archive
Set-Content -LiteralPath "$Archive.sha256" -Value "$digest  $filename`n" -Encoding ascii -NoNewline
