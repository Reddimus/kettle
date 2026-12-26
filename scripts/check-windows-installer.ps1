#requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne 'Win32NT') {
    throw 'The installer smoke requires Windows.'
}
$savedEnv = @{}
foreach ($entry in Get-ChildItem Env:) {
    $savedEnv[$entry.Name] = $entry.Value
}
$tempRoot = $null
try {
# Windows PowerShell cannot load PowerShell 7's modules from inherited paths.
if ($PSVersionTable.PSEdition -ne 'Core') {
    $env:PSModulePath = Join-Path $PSHOME 'Modules'
}

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$installer = Join-Path $repo 'scripts\install.ps1'
# CI temp directories may grant other users Modify. Never adopt a prior root.
$tempRoot = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) (
    'kettle ' + [guid]::NewGuid().ToString('N')
)
New-Item -ItemType Directory -Path $tempRoot -ErrorAction Stop | Out-Null
$prefix = Join-Path $tempRoot 'portable\kettle'
$integrationRoot = Join-Path $tempRoot 'default'
$startMenuDir = Join-Path $integrationRoot 'Start Menu\Programs'
$shortcutPath = Join-Path $startMenuDir 'kettle.lnk'
$profilePath = Join-Path $integrationRoot 'WindowsPowerShell\profile.ps1'
$testUninstallKey = Join-Path $integrationRoot 'uninstall.json'
$testPathFile = Join-Path $integrationRoot 'user-path.txt'
$initialPath = '%USERPROFILE%\bin;;C:\Tools;'
$env:LOCALAPPDATA = $tempRoot
$env:APPDATA = Join-Path $tempRoot 'Roaming'
$env:XDG_CONFIG_HOME = Join-Path $tempRoot 'config'
$env:XDG_STATE_HOME = Join-Path $tempRoot 'state'
$env:TEMP = $env:TMP = $tempRoot
Get-ChildItem Env:KETTLE_INSTALLER_* | Remove-Item

function Assert-PathPresent {
    param([string] $Path, [string] $Label)
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "missing ${Label}: $Path"
    }
}

function Assert-PathAbsent {
    param([string] $Path, [string] $Label)
    if (Test-Path -LiteralPath $Path) {
        throw "${Label} survived uninstall: $Path"
    }
}

function Assert-Equal {
    param([string] $Actual, [string] $Expected, [string] $Label)
    if ($Actual -cne $Expected) {
        throw "${Label} mismatch: expected '$Expected', got '$Actual'"
    }
}

function Assert-PathEqual {
    param([string] $Actual, [string] $Expected, [string] $Label)
    if ($Actual -ine $Expected) {
        throw "${Label} mismatch: expected '$Expected', got '$Actual'"
    }
}

function Invoke-ChildProcess {
    param(
        [Parameter(Mandatory = $true)]
        [string] $FilePath,
        [string] $Arguments = '',
        [switch] $CaptureStdOut
    )

    # PowerShell 5.1 Start-Process -NoNewWindow -PassThru -Wait races
    # fast-exiting children and throws InvalidOperationException.
    $startInfo = New-Object System.Diagnostics.ProcessStartInfo
    $startInfo.FileName = $FilePath
    $startInfo.Arguments = $Arguments
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    if ($CaptureStdOut) {
        $startInfo.RedirectStandardOutput = $true
    }
    $process = [System.Diagnostics.Process]::Start($startInfo)
    try {
        $stdout = if ($CaptureStdOut) {
            $process.StandardOutput.ReadToEnd()
        } else {
            $null
        }
        $process.WaitForExit()
        [PSCustomObject]@{
            ExitCode = $process.ExitCode
            StdOut = $stdout
        }
    } finally {
        $process.Dispose()
    }
}

function Get-DeadProcessId {
    # An exited child's PID can remain open or be reused. Require the same
    # kernel result as DeleteRustAtomicTemporaryLeaf for an unused high PID.
    if (-not ('KettleInstaller.ProcessProbe' -as [type])) {
        Add-Type -Namespace KettleInstaller -Name ProcessProbe -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
private static extern IntPtr OpenProcess(uint access, bool inherit, int id);
[DllImport("kernel32.dll")]
private static extern bool CloseHandle(IntPtr handle);
public static bool IsAbsent(int id) {
    const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
    const int ERROR_INVALID_PARAMETER = 87;
    IntPtr handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id);
    if (handle == IntPtr.Zero)
        return Marshal.GetLastWin32Error() == ERROR_INVALID_PARAMETER;
    CloseHandle(handle);
    return false;
}
'@
    }
    for ($candidate = 2000000000; $candidate -gt 1999999900; $candidate -= 4) {
        if ([KettleInstaller.ProcessProbe]::IsAbsent($candidate)) { return $candidate }
    }
    throw 'Could not confirm an unused Windows process ID.'
}

function Assert-KettleProtectedAcl {
    param(
        [Parameter(Mandatory = $true)]
        [string] $Path,
        [Parameter(Mandatory = $true)]
        [bool] $Directory
    )

    $acl = Get-Acl -LiteralPath $Path
    if (-not $acl.AreAccessRulesProtected) {
        throw "Kettle ACL inherits from its parent: $Path"
    }
    $currentSid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $ownerSid = $acl.GetOwner(
        [Security.Principal.SecurityIdentifier]
    ).Value
    if ($ownerSid -ne $currentSid.Value) {
        throw "Kettle ACL has the wrong owner '$ownerSid': $Path"
    }

    $expected = @($currentSid.Value)
    if ((Split-Path $Path -Leaf) -notin '.kettle-running.lock', '.kettle-update.lock') {
        $expected += 'S-1-5-18', 'S-1-5-32-544'
    }
    $rules = @(
        $acl.GetAccessRules(
            $true,
            $true,
            [Security.Principal.SecurityIdentifier]
        )
    )
    if ($rules.Count -ne $expected.Count) {
        throw "Kettle ACL has $($rules.Count) rules instead of $($expected.Count): $Path"
    }
    foreach ($rule in $rules) {
        if (
            $rule.AccessControlType -ne
                [Security.AccessControl.AccessControlType]::Allow -or
            $rule.FileSystemRights -ne
                [Security.AccessControl.FileSystemRights]::FullControl -or
            $expected -notcontains $rule.IdentityReference.Value
        ) {
            throw "Kettle ACL has an unexpected rule '$rule': $Path"
        }
        $expected = @(
            $expected | Where-Object {
                $_ -ne $rule.IdentityReference.Value
            }
        )
        if ($Directory) {
            $requiredInheritance = (
                [Security.AccessControl.InheritanceFlags]::ContainerInherit -bor
                [Security.AccessControl.InheritanceFlags]::ObjectInherit
            )
            if (
                $rule.InheritanceFlags -ne $requiredInheritance -or
                $rule.PropagationFlags -ne
                    [Security.AccessControl.PropagationFlags]::None
            ) {
                throw "Kettle directory ACL has unexpected inheritance: $Path"
            }
        } elseif (
            $rule.InheritanceFlags -ne
                [Security.AccessControl.InheritanceFlags]::None -or
            $rule.PropagationFlags -ne
                [Security.AccessControl.PropagationFlags]::None
        ) {
            throw "Kettle file ACL unexpectedly propagates: $Path"
        }
    }
    if ($expected.Count -ne 0) {
        throw "Kettle ACL is missing a required trustee: $Path"
    }
}

function Assert-KettleProtectedTree {
    param([Parameter(Mandatory = $true)][string] $Path)

    Assert-KettleProtectedAcl -Path $Path -Directory $true
    foreach ($item in Get-ChildItem -LiteralPath $Path -Force -Recurse) {
        Assert-KettleProtectedAcl -Path $item.FullName `
            -Directory ([bool]$item.PSIsContainer)
    }
}

function ConvertTo-KettleComparableDaclSddl {
    param([string] $Sddl)
    # Windows clears the informational SE_DACL_AUTO_INHERITED bit when the
    # same inherited ACE set is assigned explicitly to a replacement file.
    # Compare owner/group, protection, and every ACE while ignoring only that
    # non-enforcement control bit.
    return ($Sddl -replace 'D:PAI', 'D:P' -replace 'D:AI', 'D:')
}

function Assert-InstallerRejected {
    param(
        [Parameter(Mandatory = $true)]
        [hashtable] $Arguments,
        [Parameter(Mandatory = $true)]
        [string] $MessagePattern,
        [Parameter(Mandatory = $true)]
        [string] $Label,
        [string] $Script = $installer
    )

    try {
        & $Script -IntegrationTestRoot $integrationRoot @Arguments | Out-Null
    } catch {
        if ($_.Exception.Message -notlike $MessagePattern) {
            throw "${Label} failed for the wrong reason: $($_.Exception.Message)"
        }
        return
    }
    throw "$Label was not rejected"
}

# Add-Type persists for the life of the process. Isolate the older profile API.
$staleError = & (Get-Process -Id $PID).Path -NoProfile -NonInteractive -Command {
    Add-Type -Namespace KettleInstaller -Name NativeFileSystemV1 -MemberDefinition @'
public class ProfileSnapshot {}
public static bool PublishProfile(ProfileSnapshot snapshot, byte[] bytes, bool fail) { return true; }
'@
    try { & $args[0] -IntegrationTestRoot $args[1] -Prefix 'invalid' } catch { $_.Exception.Message }
} -Args $installer, $integrationRoot
if ($staleError -notlike '*restart PowerShell*') { throw "Unexpected stale helper result: $staleError" }

$profileMatrixRoot = Join-Path $tempRoot 'profiles'
try {
    $atomicProfilePath = Join-Path $profileMatrixRoot `
        'atomic-replacement\profile.ps1'
    [void][System.IO.Directory]::CreateDirectory(
        (Split-Path $atomicProfilePath -Parent)
    )
    $atomicProfileBytes = (
        New-Object System.Text.UTF8Encoding($false, $true)
    ).GetBytes("# atomic profile sentinel`r`n")
    [System.IO.File]::WriteAllBytes(
        $atomicProfilePath,
        $atomicProfileBytes
    )
    $env:KETTLE_INSTALLER_TEST_PROFILE_ONLY = $atomicProfilePath
    $env:KETTLE_INSTALLER_TEST_PROFILE_FAIL_BEFORE_REPLACE = '1'
    $profileFaultObserved = $false
    try {
        & $installer `
            -IntegrationTestRoot $profileMatrixRoot | Out-Null
    } catch {
        $profileFaultObserved = (
            $_.Exception.Message -like
                '*Injected profile publication failure before atomic replacement*'
        )
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_FAIL_BEFORE_REPLACE `
            -ErrorAction SilentlyContinue
        Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_ONLY `
            -ErrorAction SilentlyContinue
    }
    if (-not $profileFaultObserved) {
        throw 'the profile pre-replacement fault checkpoint was not observed'
    }
    Assert-Equal (
        [Convert]::ToBase64String(
            [System.IO.File]::ReadAllBytes($atomicProfilePath)
        )
    ) (
        [Convert]::ToBase64String($atomicProfileBytes)
    ) 'PowerShell profile pre-replacement preservation'
    $profilePublicationArtifacts = @(
        Get-ChildItem -LiteralPath (
            Split-Path $atomicProfilePath -Parent
        ) -Force |
            Where-Object {
                $_.Name -like '.kettle-install-retired-*' -or
                $_.Name -like '.kettle-install-tmp-*'
            }
    )
    if ($profilePublicationArtifacts.Count -ne 0) {
        throw 'profile failure left a retired or temporary publication artifact'
    }
    Write-Output 'windows-installer check: profile atomic fault boundary OK'

    $fullProfile = Join-Path $integrationRoot 'full-profile.ps1'
    [void][IO.Directory]::CreateDirectory($integrationRoot)
    $env:KETTLE_INSTALLER_TEST_PROFILE_ONLY = $fullProfile
    try {
        [IO.File]::WriteAllText($fullProfile, ('#' * 4MB))
        Assert-InstallerRejected -Arguments @{} -MessagePattern '*4 MiB PowerShell profile*' `
            -Label 'encoded profile limit'
        Assert-Equal (Get-Item -LiteralPath $fullProfile).Length (4MB) 'unchanged full profile'
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_ONLY -ErrorAction SilentlyContinue
    }

    $encodingCases = @(
        [pscustomobject]@{
            Name = 'utf8'
            Encoding = (New-Object System.Text.UTF8Encoding($false, $true))
        },
        [pscustomobject]@{
            Name = 'utf8-bom'
            Encoding = (New-Object System.Text.UTF8Encoding($true, $true))
        },
        [pscustomobject]@{
            Name = 'utf16-le'
            Encoding = (New-Object System.Text.UnicodeEncoding($false, $true, $true))
        },
        [pscustomobject]@{
            Name = 'utf16-be'
            Encoding = (New-Object System.Text.UnicodeEncoding($true, $true, $true))
        }
    )
    $newlineCases = @(
        [pscustomobject]@{ Name = 'crlf'; Value = "`r`n" },
        [pscustomobject]@{ Name = 'lf'; Value = "`n" },
        [pscustomobject]@{ Name = 'cr'; Value = "`r" }
    )
    foreach ($encodingCase in $encodingCases) {
        foreach ($newlineCase in $newlineCases) {
            foreach ($trailing in @($false, $true)) {
                $caseName = (
                    $encodingCase.Name + '-' +
                    $newlineCase.Name + '-' +
                    $(if ($trailing) { 'trailing' } else { 'unterminated' })
                )
                $casePath = Join-Path $profileMatrixRoot (
                    $caseName + '\profile.ps1'
                )
                [void][System.IO.Directory]::CreateDirectory(
                    (Split-Path $casePath -Parent)
                )
                $originalText = (
                    '# first user line' +
                    $newlineCase.Value +
                    '# final user line' +
                    $(if ($trailing) { $newlineCase.Value } else { '' })
                )
                [System.IO.File]::WriteAllText(
                    $casePath,
                    $originalText,
                    $encodingCase.Encoding
                )
                $before = [System.IO.File]::ReadAllBytes($casePath)
                $env:KETTLE_INSTALLER_TEST_PROFILE_ONLY = $casePath
                Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_REMOVE `
                    -ErrorAction SilentlyContinue
                & $installer `
                    -IntegrationTestRoot $profileMatrixRoot | Out-Null
                $env:KETTLE_INSTALLER_TEST_PROFILE_REMOVE = '1'
                & $installer `
                    -IntegrationTestRoot $profileMatrixRoot | Out-Null
                Assert-Equal (
                    [Convert]::ToBase64String(
                        [System.IO.File]::ReadAllBytes($casePath)
                    )
                ) (
                    [Convert]::ToBase64String($before)
                ) "PowerShell profile round trip $caseName"
            }
        }
    }
    Write-Output 'windows-installer check: profile encoding/newline matrix OK'
} finally {
    Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_ONLY `
        -ErrorAction SilentlyContinue
    Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_REMOVE `
        -ErrorAction SilentlyContinue
    Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_FAIL_BEFORE_REPLACE `
        -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $profileMatrixRoot) {
        [System.IO.Directory]::Delete($profileMatrixRoot, $true)
    }
}

# Windows PowerShell's CodeDOM compiler can emit a tiny console fixture without
# adding a repository artifact. Exercise both denial paths of the fixed-buffer
# version probe there; PowerShell 7 still covers its normal-output path below.
if ($PSVersionTable.PSEdition -eq 'Desktop') {
    $versionProbeRoot = Join-Path $tempRoot 'version'
    [void][System.IO.Directory]::CreateDirectory($versionProbeRoot)
    $versionProbeExe = Join-Path $versionProbeRoot 'probe-fixture.exe'
    $versionProbeSource = @'
using System;
using System.Threading;
public static class KettleInstallerProbeFixture
{
    public static int Main(string[] args)
    {
        if (Environment.GetEnvironmentVariable(
            "KETTLE_INSTALLER_PROBE_FIXTURE") == "overflow")
        {
            Console.Out.Write(new string('x', 100000));
        }
        else
        {
            Thread.Sleep(5000);
        }
        return 0;
    }
}
'@
    try {
        Add-Type -TypeDefinition $versionProbeSource `
            -OutputAssembly $versionProbeExe -OutputType ConsoleApplication
        $env:KETTLE_INSTALLER_PROBE_FIXTURE = 'overflow'
        $probeTimer = [System.Diagnostics.Stopwatch]::StartNew()
        $overflowRejected = $false
        try {
            [void][KettleInstaller.NativeFileSystemV1]::ProbeExecutableVersion(
                $versionProbeExe,
                4096,
                15000
            )
        } catch {
            $overflowRejected = (
                $_.Exception.Message -like '*output limit*'
            )
        }
        if (
            -not $overflowRejected -or
            $probeTimer.ElapsedMilliseconds -ge 5000
        ) {
            throw 'The version probe did not reject bounded output promptly.'
        }

        $env:KETTLE_INSTALLER_PROBE_FIXTURE = 'timeout'
        $timeoutRejected = $false
        try {
            [void][KettleInstaller.NativeFileSystemV1]::ProbeExecutableVersion(
                $versionProbeExe,
                4096,
                100
            )
        } catch {
            $timeoutRejected = (
                $_.Exception.Message -like '*time limit*'
            )
        }
        if (-not $timeoutRejected) {
            throw 'The version probe did not enforce its time limit.'
        }
        Write-Output 'windows-installer check: bounded version probe OK'
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_PROBE_FIXTURE `
            -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $versionProbeRoot) {
            [System.IO.Directory]::Delete($versionProbeRoot, $true)
        }
    }
}

# Every supplied component is validated before normalization. Win32 device
# aliases, ADS syntax, wildcard/invalid characters, control characters,
# trailing aliases, and traversal spellings must all fail before touching disk.
$unsafePrefixes = @(
    (Join-Path $tempRoot 'installer-path-CON\CON\kettle'),
    (Join-Path $tempRoot 'installer-path-CON-space\CON .txt\kettle'),
    (Join-Path $tempRoot 'installer-path-COM1\COM1.txt\kettle'),
    (Join-Path $tempRoot (
        'installer-path-COM-superscript\COM' + [char]0x00B9 + '\kettle'
    )),
    (Join-Path $tempRoot 'installer-path-ads\parent:stream\kettle'),
    (Join-Path $tempRoot 'installer-path-wild\bad*\kettle'),
    (Join-Path $tempRoot 'installer-path-invalid\bad<name\kettle'),
    (Join-Path $tempRoot ('installer-path-control\bad' + [char]1 + '\kettle')),
    (Join-Path $tempRoot ('installer-path-c1\bad' + [char]0x0085 + '\kettle')),
    (Join-Path $tempRoot 'installer-path-trailing\outer.\kettle'),
    ((Join-Path $tempRoot 'installer-path-dot\outer') + '\..\kettle')
)
foreach ($unsafePrefix in $unsafePrefixes) {
    Assert-InstallerRejected `
        -Arguments @{ Prefix = $unsafePrefix; Uninstall = $true } `
        -MessagePattern '*unsafe Win32 path component*' `
        -Label "unsafe prefix $unsafePrefix"
}

# A junction in the prefix chain must be rejected even when its textual path is
# otherwise valid and ends in the required dedicated `kettle` leaf.
$chainTarget = Join-Path $tempRoot 'kettle-installer-chain-target'
$chainLink = Join-Path $tempRoot 'kettle-installer-chain-link'
try {
    New-Item -ItemType Directory -Force -Path $chainTarget | Out-Null
    New-Item -ItemType Junction -Path $chainLink -Target $chainTarget |
        Out-Null
    Assert-InstallerRejected `
        -Arguments @{ Prefix = (Join-Path $chainLink 'kettle'); Uninstall = $true } `
        -MessagePattern '*reparse point*' `
        -Label 'junction-bearing prefix chain'
} finally {
    if (Test-Path -LiteralPath $chainLink) {
        [KettleInstaller.NativeFileSystemV1]::RemoveEmptyDirectory($chainLink)
    }
    Remove-Item -LiteralPath $chainTarget -Recurse -Force `
        -ErrorAction SilentlyContinue
}

# An otherwise valid fixed-volume prefix must not be created below an ancestor
# that another local user can modify. Such a user could replace the permanent
# root after installation even if the root itself received a private DACL.
$broadAclRoot = Join-Path $tempRoot 'kettle-installer-broad-acl-parent'
$broadAclPrefix = Join-Path $broadAclRoot 'kettle'
[void][System.IO.Directory]::CreateDirectory($broadAclRoot)
$broadAcl = Get-Acl -LiteralPath $broadAclRoot
$everyoneSid = New-Object Security.Principal.SecurityIdentifier `
    -ArgumentList 'S-1-1-0'
$broadAclRule = New-Object Security.AccessControl.FileSystemAccessRule `
    -ArgumentList @(
        $everyoneSid,
        [Security.AccessControl.FileSystemRights]::Modify,
        (
            [Security.AccessControl.InheritanceFlags]::ContainerInherit -bor
            [Security.AccessControl.InheritanceFlags]::ObjectInherit
        ),
        [Security.AccessControl.PropagationFlags]::None,
        [Security.AccessControl.AccessControlType]::Allow
    )
$broadAcl.AddAccessRule($broadAclRule)
Set-Acl -LiteralPath $broadAclRoot -AclObject $broadAcl
Assert-InstallerRejected `
    -Arguments @{ Prefix = $broadAclPrefix } `
    -MessagePattern '*grants untrusted replacement access*' `
    -Label 'broad-ACL install ancestor'
Assert-PathAbsent $broadAclPrefix 'broad-ACL install prefix'
Remove-Item -LiteralPath $broadAclRoot -Recurse -Force
Write-Output 'windows-installer check: broad-ACL ancestor rejection OK'

# A portable install owns only its prefix. Seed isolated default-install state
# and verify the portable uninstaller cannot remove it.
New-Item -ItemType Directory -Force -Path $startMenuDir | Out-Null
$ws = New-Object -ComObject WScript.Shell
$sentinel = $ws.CreateShortcut($shortcutPath)
$sentinel.TargetPath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe')
$sentinel.Arguments = '-NoProfile -File "default-install-sentinel.ps1"'
$sentinel.WorkingDirectory = $tempRoot
$sentinel.Save()
$registrationSentinel = '{"DisplayName":"other"}'
[IO.File]::WriteAllText($testUninstallKey, $registrationSentinel)
[IO.File]::WriteAllText($testPathFile, $initialPath)
$profileSentinel = @'
# >>> kettle shell-integration (managed by install.ps1)
# default-install sentinel
# <<< kettle shell-integration (managed by install.ps1)
'@
New-Item -ItemType Directory -Force -Path (Split-Path $profilePath -Parent) | Out-Null
Set-Content -LiteralPath $profilePath -Value $profileSentinel -NoNewline

# Installing into a nonempty but unowned directory named `kettle` must fail
# before overwriting or adopting unrelated content.
$unownedRoot = Join-Path $tempRoot 'kettle-windows-unowned-prefix'
$unownedPrefix = Join-Path $unownedRoot 'kettle'
$unownedSentinel = Join-Path $unownedPrefix 'must-survive.txt'
New-Item -ItemType Directory -Force -Path $unownedPrefix | Out-Null
Set-Content -LiteralPath $unownedSentinel -Value 'sentinel' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $unownedPrefix } `
    -MessagePattern '*does not have Kettle''s protected owner/DACL*' `
    -Label 'unowned nonempty install prefix'
$unownedAcl = (Get-Acl -LiteralPath $unownedPrefix).Sddl
Assert-InstallerRejected -Arguments @{ Prefix = $unownedPrefix; MigrateLegacyPermissions = $true } `
    -MessagePattern '*Installed kettle.exe is missing*' -Label 'unowned permission migration'
Assert-Equal (Get-Acl -LiteralPath $unownedPrefix).Sddl $unownedAcl 'unowned prefix DACL'
Assert-PathPresent $unownedSentinel 'unowned-prefix sentinel'
Remove-Item -LiteralPath $unownedRoot -Recurse -Force

# A predictable sibling transaction name is recovery evidence only when the
# initiating Windows identity owns a protected, exact trustee ACL. Reject a
# preseeded broad directory before reading its attacker-controlled journal.
$preseededTransaction = $prefix + '.install-transaction'
[void][System.IO.Directory]::CreateDirectory($preseededTransaction)
$preseededSentinel = Join-Path $preseededTransaction 'must-survive.txt'
Set-Content -LiteralPath $preseededSentinel -Value 'sentinel' -NoNewline
$preseededAcl = Get-Acl -LiteralPath $preseededTransaction
# Force a broad grant even when LocalAppData has a private DACL.
$preseededAcl.AddAccessRule($broadAclRule)
$preseededAcl.SetAccessRuleProtection($true, $true)
Set-Acl -LiteralPath $preseededTransaction -AclObject $preseededAcl
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*private installer transaction directory*' `
    -Label 'preseeded broad-ACL package transaction'
Assert-PathPresent $preseededSentinel 'preseeded transaction sentinel'
Remove-Item -LiteralPath $preseededTransaction -Recurse -Force
if (Test-Path -LiteralPath $prefix) {
    Remove-Item -LiteralPath $prefix -Recurse -Force
}

# A reparse point at the same sibling name must likewise fail closed without
# traversing or modifying its target.
$preseededTarget = Join-Path $tempRoot `
    'kettle-installer-transaction-junction-target'
[void][System.IO.Directory]::CreateDirectory($preseededTarget)
$preseededTargetSentinel = Join-Path $preseededTarget 'must-survive.txt'
Set-Content -LiteralPath $preseededTargetSentinel -Value 'sentinel' -NoNewline
New-Item -ItemType Junction -Path $preseededTransaction `
    -Target $preseededTarget | Out-Null
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*not a real directory*' `
    -Label 'preseeded transaction junction'
Assert-PathPresent $preseededTargetSentinel `
    'preseeded transaction junction target sentinel'
[KettleInstaller.NativeFileSystemV1]::RemoveEmptyDirectory(
    $preseededTransaction
)
Remove-Item -LiteralPath $preseededTarget -Recurse -Force
if (Test-Path -LiteralPath $prefix) {
    Remove-Item -LiteralPath $prefix -Recurse -Force
}
Write-Output 'windows-installer check: private transaction root preseed rejection OK'

& $installer -Prefix $prefix -IntegrationTestRoot $integrationRoot |
    Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-install.out')

Assert-PathPresent (Join-Path $prefix 'kettle.exe') 'kettle.exe'
Assert-PathPresent (Join-Path $prefix 'kettle.com') 'kettle.com console launcher'
Assert-PathPresent (Join-Path $prefix 'install.ps1') 'saved install.ps1'
Assert-PathPresent (Join-Path $prefix '.kettle-install-prefix') 'prefix marker'
Assert-PathPresent (Join-Path $prefix '.kettle-install.json') 'self-update ownership marker'
$marker = Get-Content -LiteralPath (Join-Path $prefix '.kettle-install.json') -Raw | ConvertFrom-Json
Assert-Equal $marker.channel 'local-dev' 'repo install marker channel'
& (Join-Path $prefix 'install.ps1') -IntegrationTestRoot $integrationRoot |
    Out-Null
$savedHelperMarker = Get-Content -LiteralPath (
    Join-Path $prefix '.kettle-install.json'
) -Raw | ConvertFrom-Json
Assert-Equal $savedHelperMarker.channel 'local-dev' `
    'saved local-development helper marker channel'
Assert-PathPresent (Join-Path $prefix 'kettle.ico') 'icon'
Assert-PathPresent (Join-Path $prefix 'shell-integration\kettle.ps1') 'PowerShell shell integration'
Assert-KettleProtectedTree -Path $prefix

# Legacy installers inherited their root and file ACLs. A normal rerun must
# fail closed, while an explicit migration from this trusted source checkout
# must repair both the root and every bounded managed leaf before publication.
$legacyInstallerPath = Join-Path $prefix 'install.ps1'
& (Join-Path ([Environment]::SystemDirectory) 'icacls.exe') $prefix /grant '*S-1-1-0:(OI)(CI)M' | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "could not prepare legacy writable root ACL (icacls $LASTEXITCODE)"
}
& (Join-Path ([Environment]::SystemDirectory) 'icacls.exe') $legacyInstallerPath /grant '*S-1-1-0:M' | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "could not prepare legacy writable file ACL (icacls $LASTEXITCODE)"
}
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*does not have Kettle''s protected owner/DACL*' `
    -Label 'legacy writable install without migration opt-in'
& $installer -Prefix $prefix `
    -IntegrationTestRoot $integrationRoot -MigrateLegacyPermissions |
    Out-Null
Assert-KettleProtectedTree -Path $prefix
Write-Output 'windows-installer check: permanent ACL migration OK'

# Rust atomic writes use a distinct PID-bearing staging grammar. Remove only
# exact leaves whose owner process is provably dead; retain live or linked
# lookalikes and fail before managed payload mutation.
$deadProcessId = Get-DeadProcessId
$deadRustTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId.1.0"
)
# Rust explicitly owns the file as TokenUser, including under elevation.
$rustAcl = Get-Acl -LiteralPath (Join-Path $prefix '.kettle-update.lock')
$rustAcl.SetOwner([Security.Principal.WindowsIdentity]::GetCurrent().User)
[IO.File]::WriteAllText($deadRustTemp, 'dead process temp')
Set-Acl -LiteralPath $deadRustTemp -AclObject $rustAcl
& $installer -Prefix $prefix `
    -IntegrationTestRoot $integrationRoot | Out-Null
Assert-PathAbsent $deadRustTemp 'dead-process Rust atomic temporary leaf'

$maximumRustTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId." +
    '340282366920938463463374607431768211455.' +
    '18446744073709551615'
)
[IO.File]::WriteAllText($maximumRustTemp, 'maximum canonical Rust temp')
Set-Acl -LiteralPath $maximumRustTemp -AclObject $rustAcl
& $installer -Prefix $prefix `
    -IntegrationTestRoot $integrationRoot | Out-Null
Assert-PathAbsent $maximumRustTemp `
    'maximum canonical Rust atomic temporary leaf'

$overflowNanosecondsTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId." +
    '340282366920938463463374607431768211456.0'
)
Set-Content -LiteralPath $overflowNanosecondsTemp `
    -Value 'overflow nanoseconds sentinel' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*noncanonical Rust atomic temporary file*' `
    -Label 'overflowing Rust atomic nanoseconds'
Assert-PathPresent $overflowNanosecondsTemp `
    'overflowing Rust atomic nanoseconds sentinel'
Remove-Item -LiteralPath $overflowNanosecondsTemp -Force

$overflowSequenceTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId.1.18446744073709551616"
)
Set-Content -LiteralPath $overflowSequenceTemp `
    -Value 'overflow sequence sentinel' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*noncanonical Rust atomic temporary file*' `
    -Label 'overflowing Rust atomic sequence'
Assert-PathPresent $overflowSequenceTemp `
    'overflowing Rust atomic sequence sentinel'
Remove-Item -LiteralPath $overflowSequenceTemp -Force

$liveRustTemp = Join-Path $prefix ".README.md.tmp.$PID.1.0"
Set-Content -LiteralPath $liveRustTemp -Value 'live process temp' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*still belongs to a live process*' `
    -Label 'live-process Rust atomic temporary leaf'
Assert-PathPresent $liveRustTemp 'live-process Rust temporary sentinel'
Remove-Item -LiteralPath $liveRustTemp -Force

$linkedRustTarget = Join-Path $tempRoot `
    'kettle-installer-rust-temp-hardlink-target'
Set-Content -LiteralPath $linkedRustTarget -Value 'linked sentinel' -NoNewline
$linkedRustTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId.2.0"
)
New-Item -ItemType HardLink -Path $linkedRustTemp `
    -Target $linkedRustTarget | Out-Null
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*single-link ordinary file*' `
    -Label 'hard-linked Rust atomic temporary leaf'
Assert-Equal (Get-Content -LiteralPath $linkedRustTarget -Raw) `
    'linked sentinel' 'hard-linked Rust temporary target'
Remove-Item -LiteralPath $linkedRustTemp -Force
Remove-Item -LiteralPath $linkedRustTarget -Force

$rustJunctionTarget = Join-Path $tempRoot `
    'kettle-installer-rust-temp-junction-target'
[void][System.IO.Directory]::CreateDirectory($rustJunctionTarget)
$rustJunctionSentinel = Join-Path $rustJunctionTarget 'must-survive.txt'
Set-Content -LiteralPath $rustJunctionSentinel -Value 'sentinel' -NoNewline
$rustJunctionTemp = Join-Path $prefix (
    ".README.md.tmp.$deadProcessId.3.0"
)
New-Item -ItemType Junction -Path $rustJunctionTemp `
    -Target $rustJunctionTarget | Out-Null
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*reparse point*' `
    -Label 'junction Rust atomic temporary path'
Assert-PathPresent $rustJunctionSentinel `
    'Rust atomic temporary junction target sentinel'
[KettleInstaller.NativeFileSystemV1]::RemoveEmptyDirectory(
    $rustJunctionTemp
)
Remove-Item -LiteralPath $rustJunctionTarget -Recurse -Force
Write-Output 'windows-installer check: Rust atomic temporary recovery OK'

# Reject non-volume spellings without creating a user-session drive mapping.
foreach ($nonLocal in @('\\server\share\kettle', '\\?\C:\kettle', 'C:kettle')) {
    Assert-InstallerRejected -Arguments @{ Prefix = $nonLocal } `
        -MessagePattern '*must be an absolute local drive path*' -Label 'nonlocal path'
}

$prefixFile = Join-Path $prefix '.kettle-install-prefix'
$savedPrefix = [IO.File]::ReadAllText($prefixFile)
if ($savedPrefix.Trim() -ne $prefix) {
    throw "prefix marker mismatch: expected $prefix, got $savedPrefix"
}

# Upgrade publication must replace a destination directory entry atomically,
# not open an existing hard link and overwrite its unrelated backing file.
$hardLinkTarget = Join-Path $tempRoot 'kettle-installer-hardlink-target.txt'
$installedReadme = Join-Path $prefix 'README.md'
Set-Content -LiteralPath $hardLinkTarget -Value 'must-survive' -NoNewline
Remove-Item -LiteralPath $installedReadme -Force
New-Item -ItemType HardLink -Path $installedReadme -Target $hardLinkTarget |
    Out-Null
& $installer -Prefix $prefix `
    -IntegrationTestRoot $integrationRoot | Out-Null
Assert-Equal (Get-Content -LiteralPath $hardLinkTarget -Raw) `
    'must-survive' 'hard-link target after atomic upgrade'
if ((Get-Content -LiteralPath $installedReadme -Raw) -eq 'must-survive') {
    throw 'atomic upgrade did not replace the managed README directory entry'
}
Remove-Item -LiteralPath $hardLinkTarget -Force
Write-Output 'windows-installer check: atomic managed-file upgrade OK'

# Preserve compatibility with the exact bounded backup names left by older
# Windows installers. Near-miss `.bak-*` files remain unmanaged.
foreach ($legacyBackup in @(
    'kettle.com.bak-2.36.6-20260722',
    'kettle.exe.bak-2.36.6-20260722',
    'kettle.exe.bak-2026-07-21',
    'kettle.exe.bak-2036-6'
)) {
    [IO.File]::WriteAllText((Join-Path $prefix $legacyBackup), 'legacy backup')
}
$legacyNearMiss = Join-Path $prefix 'kettle.exe.bak-user-copy'
Set-Content -LiteralPath $legacyNearMiss -Value 'must-survive' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*unmanaged file*' `
    -Label 'noncanonical legacy binary backup'
Assert-PathPresent $legacyNearMiss 'legacy-backup near-miss sentinel'
Remove-Item -LiteralPath $legacyNearMiss -Force
Write-Output 'windows-installer check: exact legacy binary backups accepted'

# Ownership JSON is a security decision, not a loose configuration file.
# Duplicate/extra keys and scalar type changes must all fail closed, with the
# installed binary preserved.
$ownershipPath = Join-Path $prefix '.kettle-install.json'
$ownershipBytes = [System.IO.File]::ReadAllBytes($ownershipPath)
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$badOwnershipMarkers = @(
    '{"schema":1,"schema":1,"product":"kettle","managed_by":"kettle-installer","channel":"local-dev","target":"x86_64-pc-windows-msvc","version":"1.2.3"}',
    '{"schema":"1","product":"kettle","managed_by":"kettle-installer","channel":"local-dev","target":"x86_64-pc-windows-msvc","version":"1.2.3"}',
    '{"schema":1,"product":"kettle","managed_by":"kettle-installer","channel":"local-dev","target":"x86_64-pc-windows-msvc","version":"1.2.3","extra":true}',
    '{"schema":1,"product":1,"managed_by":"kettle-installer","channel":"local-dev","target":"x86_64-pc-windows-msvc","version":"1.2.3"}'
)
try {
    foreach ($badOwnershipMarker in $badOwnershipMarkers) {
        [System.IO.File]::WriteAllText(
            $ownershipPath,
            $badOwnershipMarker,
            $utf8NoBom
        )
        Assert-InstallerRejected `
            -Arguments @{ Prefix = $prefix; Uninstall = $true } `
            -MessagePattern '*install ownership marker*' `
            -Label 'malformed ownership marker'
        Assert-PathPresent (Join-Path $prefix 'kettle.exe') `
            'kettle.exe after rejected ownership marker'
    }
} finally {
    [System.IO.File]::WriteAllBytes($ownershipPath, $ownershipBytes)
}

# The uninstaller accepts one exact, bounded product tree. It must preserve an
# unexpected leaf, directory, or nested shell file rather than recursively
# sweeping it.
$unmanagedFile = Join-Path $prefix 'user-data.txt'
Set-Content -LiteralPath $unmanagedFile -Value 'must-survive' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*unmanaged file*' `
    -Label 'unmanaged root file'
Assert-PathPresent $unmanagedFile 'unmanaged root file'
Remove-Item -LiteralPath $unmanagedFile -Force

$unmanagedDirectory = Join-Path $prefix 'user-data'
$unmanagedDirectorySentinel = Join-Path $unmanagedDirectory 'must-survive.txt'
New-Item -ItemType Directory -Path $unmanagedDirectory | Out-Null
Set-Content -LiteralPath $unmanagedDirectorySentinel `
    -Value 'must-survive' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*unmanaged directory*' `
    -Label 'unmanaged root directory'
Assert-PathPresent $unmanagedDirectorySentinel 'unmanaged-directory sentinel'
Remove-Item -LiteralPath $unmanagedDirectory -Recurse -Force

$unmanagedShellFile = Join-Path $prefix 'shell-integration\user-data'
Set-Content -LiteralPath $unmanagedShellFile -Value 'must-survive' -NoNewline
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*shell-integration*' `
    -Label 'unmanaged shell-integration file'
Assert-PathPresent $unmanagedShellFile 'unmanaged shell-integration file'
Remove-Item -LiteralPath $unmanagedShellFile -Force

# Replacing the only managed subdirectory with a junction must not make either
# upgrade or uninstall traverse into the junction target.
$shellPath = Join-Path $prefix 'shell-integration'
$shellBackup = Join-Path $tempRoot 'kettle-installer-shell-backup'
$shellTarget = Join-Path $tempRoot 'kettle-installer-shell-target'
$shellTargetSentinel = Join-Path $shellTarget 'must-survive.txt'
try {
    Move-Item -LiteralPath $shellPath -Destination $shellBackup
    New-Item -ItemType Directory -Path $shellTarget | Out-Null
    Set-Content -LiteralPath $shellTargetSentinel `
        -Value 'must-survive' -NoNewline
    New-Item -ItemType Junction -Path $shellPath -Target $shellTarget |
        Out-Null
    Assert-InstallerRejected `
        -Arguments @{ Prefix = $prefix; Uninstall = $true } `
        -MessagePattern '*reparse point*' `
        -Label 'shell-integration junction'
    Assert-PathPresent $shellTargetSentinel 'junction-target sentinel'
} finally {
    if (Test-Path -LiteralPath $shellPath) {
        [KettleInstaller.NativeFileSystemV1]::RemoveEmptyDirectory($shellPath)
    }
    if (Test-Path -LiteralPath $shellBackup) {
        Move-Item -LiteralPath $shellBackup -Destination $shellPath
    }
    Remove-Item -LiteralPath $shellTarget -Recurse -Force `
        -ErrorAction SilentlyContinue
}

# A saved helper must never let a mutable marker redirect recursive deletion.
# Corrupt the marker toward an unrelated sentinel tree and prove that both the
# install and unrelated target survive the rejected uninstall.
$redirectRoot = Join-Path $integrationRoot 'redirect-target'
$redirectSentinel = Join-Path $redirectRoot 'must-survive.txt'
New-Item -ItemType Directory -Force -Path $redirectRoot | Out-Null
Set-Content -LiteralPath $redirectSentinel -Value 'sentinel' -NoNewline
[IO.File]::WriteAllText($prefixFile, $redirectRoot)
$redirectRejected = $false
try {
    & (Join-Path $prefix 'install.ps1') -Uninstall `
        -IntegrationTestRoot $integrationRoot | Out-Null
} catch {
    $redirectRejected = (
        $_.Exception.Message -like
            '*installed prefix marker does not name its helper directory*' -or
        $_.Exception.Message -like
            '*Install prefix must be a dedicated directory named kettle*'
    )
}
if (-not $redirectRejected) {
    throw 'a redirected uninstall prefix marker was not rejected'
}
Assert-PathPresent $redirectSentinel 'redirect-target sentinel'
Assert-PathPresent (Join-Path $prefix 'kettle.exe') `
    'installed kettle.exe after rejected redirected uninstall'
[IO.File]::WriteAllText($prefixFile, $prefix)

# Explicit broad/shared targets are also fail-closed before ownership or
# deletion. This guard protects invocations made from the source helper.
$broadRejected = $false
try {
    & $installer -Uninstall `
        -Prefix $integrationRoot -IntegrationTestRoot $integrationRoot |
        Out-Null
} catch {
    $broadRejected = (
        $_.Exception.Message -like
            '*Install prefix must be a dedicated directory named kettle*' -or
        $_.Exception.Message -like
            '*protected broad directory*'
    )
}
if (-not $broadRejected) {
    throw 'a broad explicit uninstall prefix was not rejected'
}
Assert-PathPresent $redirectSentinel 'broad-target sentinel'

function Get-InstalledVersion([string] $Directory) {
    $process = Invoke-ChildProcess `
        -FilePath (Join-Path $Directory 'kettle.exe') `
        -Arguments '--version' -CaptureStdOut
    Assert-Equal $process.ExitCode 0 'installed version exit code'
    $process.StdOut.Trim()
}

$version = Get-InstalledVersion $prefix
if ($version -notmatch '^kettle \d+\.\d+\.\d+') {
    throw "unexpected installed kettle version output: $version"
}
Write-Output "windows-installer check: installed $version"

# A bare command must resolve to the console shim before kettle.exe so
# PowerShell waits and propagates CLI exit codes.
$processPathBefore = $env:Path
try {
    $env:Path = "$prefix;$processPathBefore"
    $resolvedKettle = (Get-Command kettle -CommandType Application | Select-Object -First 1).Source
    Assert-PathEqual $resolvedKettle (Join-Path $prefix 'kettle.com') 'bare kettle command resolution'
    $shimVersion = (& $resolvedKettle --version | Out-String).Trim()
    Assert-Equal $LASTEXITCODE 0 'kettle.com version exit code'
    Assert-Equal $shimVersion $version 'installed console and GUI versions'
    Assert-Equal $marker.version ($version.Split(' ')[1]) 'local build marker version'
} finally {
    $env:Path = $processPathBefore
}

# Interrupted authenticated-update state remains a managed, bounded tree. The
# saved installer must accept exact transaction artifacts, reject a near-miss,
# and be able to uninstall without following recursive aliases.
foreach ($badStageName in @(
    '.kettle-update-stage-not-exact',
    '.kettle-update-stage-4294967296-1',
    '.kettle-update-stage-01-2'
)) {
    $badStage = Join-Path $prefix $badStageName
    New-Item -ItemType Directory -Path $badStage | Out-Null
    Set-Content -LiteralPath (Join-Path $badStage 'README.md') `
        -Value 'must-survive' -NoNewline
    Assert-InstallerRejected `
        -Arguments @{ Prefix = $prefix; Uninstall = $true } `
        -MessagePattern '*unmanaged directory*' `
        -Label 'noncanonical updater stage'
    Assert-PathPresent (Join-Path $badStage 'README.md') `
        'noncanonical-stage sentinel'
    Remove-Item -LiteralPath $badStage -Recurse -Force
}

$stageJunctionDir = Join-Path $prefix '.kettle-update-stage-99-1'
$stageJunctionTarget = Join-Path $tempRoot 'kettle-stage-junction-target'
$stageJunctionLink = Join-Path $stageJunctionDir 'shell-integration'
try {
    New-Item -ItemType Directory -Path $stageJunctionDir, $stageJunctionTarget | Out-Null
    Set-Content -LiteralPath (Join-Path $stageJunctionTarget 'must-survive.txt') -Value 'sentinel' -NoNewline
    New-Item -ItemType Junction -Path $stageJunctionLink -Target $stageJunctionTarget | Out-Null
    Assert-InstallerRejected -Arguments @{ Prefix = $prefix; Uninstall = $true } `
        -MessagePattern '*reparse point*' -Label 'junction inside updater stage'
    Assert-PathPresent (Join-Path $stageJunctionTarget 'must-survive.txt') 'stage junction target sentinel'
} finally {
    if (Test-Path -LiteralPath $stageJunctionLink) {
        [KettleInstaller.NativeFileSystemV1]::RemoveEmptyDirectory($stageJunctionLink)
    }
    Remove-Item -LiteralPath $stageJunctionDir, $stageJunctionTarget -Recurse -Force -ErrorAction SilentlyContinue
}

$transactionId = '123-456'
$stagePath = Join-Path $prefix ".kettle-update-stage-$transactionId"
$stageShell = Join-Path $stagePath 'shell-integration'
New-Item -ItemType Directory -Path $stageShell | Out-Null
Copy-Item -LiteralPath (Join-Path $prefix 'README.md') `
    -Destination (Join-Path $stagePath 'README.md')
Copy-Item -LiteralPath (Join-Path $prefix 'shell-integration\kettle.ps1') `
    -Destination (Join-Path $stageShell 'kettle.ps1')
$helperName = ".kettle-update-helper-$transactionId.exe"
$helperPath = Join-Path $prefix $helperName
Copy-Item -LiteralPath (Join-Path $prefix 'kettle.exe') `
    -Destination $helperPath
$archiveName = ".kettle-update-archive-$transactionId.zip"
$archivePath = Join-Path $prefix $archiveName
[System.IO.File]::WriteAllBytes(
    $archivePath,
    [System.Text.Encoding]::UTF8.GetBytes('bounded updater archive fixture')
)
$archiveSize = (Get-Item -LiteralPath $archivePath).Length
$archiveHash = (Get-FileHash -LiteralPath $archivePath `
    -Algorithm SHA256).Hash.ToLowerInvariant()
$pendingFiles = @(
    [ordered]@{
        path = 'README.md'
        size = (Get-Item -LiteralPath (
            Join-Path $stagePath 'README.md'
        )).Length
        sha256 = (Get-FileHash -LiteralPath (
            Join-Path $stagePath 'README.md'
        ) -Algorithm SHA256).Hash.ToLowerInvariant()
        mode = $null
    },
    [ordered]@{
        path = 'shell-integration/kettle.ps1'
        size = (Get-Item -LiteralPath (
            Join-Path $stageShell 'kettle.ps1'
        )).Length
        sha256 = (Get-FileHash -LiteralPath (
            Join-Path $stageShell 'kettle.ps1'
        ) -Algorithm SHA256).Hash.ToLowerInvariant()
        mode = $null
    }
)
$asset = [ordered]@{
    target = 'x86_64-pc-windows-msvc'
    name = 'kettle-windows-x86_64.zip'
    size = $archiveSize
    sha256 = $archiveHash
}
$packageManifest = [ordered]@{
    schema = 1
    product = 'kettle'
    target = 'x86_64-pc-windows-msvc'
    version = '99.0.0'
    files = $pendingFiles
} | ConvertTo-Json -Compress -Depth 5
$releaseManifest = [ordered]@{
    schema = 1
    product = 'kettle'
    channel = 'stable'
    version = '99.0.0'
    tag = 'v99.0.0'
    published_at = '2026-07-31T00:00:00Z'
    assets = @($asset)
} | ConvertTo-Json -Compress -Depth 5
$pending = [ordered]@{
    schema = 3
    product = 'kettle'
    target = 'x86_64-pc-windows-msvc'
    transaction_id = $transactionId
    target_version = '99.0.0'
    archive = $archiveName
    archive_size = $archiveSize
    archive_sha256 = $archiveHash
    release_manifest = $releaseManifest
    release_signature = [Convert]::ToBase64String((New-Object byte[] 64))
    asset = $asset
    package_manifest = $packageManifest
    helper = $helperName
    helper_size = (Get-Item -LiteralPath $helperPath).Length
    helper_sha256 = (Get-FileHash -LiteralPath $helperPath `
        -Algorithm SHA256).Hash.ToLowerInvariant()
    attempts = 0
    handoff_timeouts = 0
    last_error = $null
} | ConvertTo-Json -Depth 5
[System.IO.File]::WriteAllText(
    (Join-Path $prefix '.kettle-update-pending.json'),
    $pending,
    $utf8NoBom
)
$pendingPath = Join-Path $prefix '.kettle-update-pending.json'
$legacyPending = $pending | ConvertFrom-Json
$legacyPending.schema = 2
[System.IO.File]::WriteAllText(
    $pendingPath,
    ($legacyPending | ConvertTo-Json -Depth 5),
    $utf8NoBom
)
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*pending update record has an invalid artifact identity*' `
    -Label 'legacy pending-update schema'
$unknownPending = $pending | ConvertFrom-Json
$unknownPending | Add-Member -NotePropertyName unexpected `
    -NotePropertyValue 'must-fail-closed'
[System.IO.File]::WriteAllText(
    $pendingPath,
    ($unknownPending | ConvertTo-Json -Depth 5),
    $utf8NoBom
)
Assert-InstallerRejected `
    -Arguments @{ Prefix = $prefix; Uninstall = $true } `
    -MessagePattern '*pending update record has an invalid artifact identity*' `
    -Label 'pending-update unknown field'
[System.IO.File]::WriteAllText($pendingPath, $pending, $utf8NoBom)
Assert-InstallerRejected -Arguments @{ Prefix = $prefix } `
    -MessagePattern '*unfinished Kettle update*' -Label 'pending update before publication'

$backupPath = Join-Path $prefix ".kettle-update-backup-$transactionId"
New-Item -ItemType Directory -Path $backupPath | Out-Null
$backupReadme = Join-Path $backupPath 'README.md'
Copy-Item -LiteralPath (Join-Path $prefix 'README.md') `
    -Destination $backupReadme
$backupSize = (Get-Item -LiteralPath $backupReadme).Length
$backupHash = (Get-FileHash -LiteralPath $backupReadme `
    -Algorithm SHA256).Hash.ToLowerInvariant()
$backupMarker = [ordered]@{
    schema = 2
    product = 'kettle'
    transaction_id = $transactionId
} | ConvertTo-Json
$journal = [ordered]@{
    schema = 2
    transaction_id = $transactionId
    target_version = '99.0.0'
    backup_dir = ".kettle-update-backup-$transactionId"
    entries = @(
        [ordered]@{
            relative = 'README.md'
            existed = $true
            previous_unix_mode = $null
            previous_size = $backupSize
            previous_sha256 = $backupHash
            replacement_size = $backupSize
            replacement_sha256 = $backupHash
        }
    )
}

$journalPath = Join-Path $prefix '.kettle-update-journal.json'
function Write-UpdateJournal {
    param([string] $Phase, [string] $State)
    $journal.phase = $Phase
    $journal.entries[0].state = $State
    [IO.File]::WriteAllText($journalPath, ($journal | ConvertTo-Json -Depth 5), $utf8NoBom)
}
$backupMarkerPath = Join-Path $backupPath '.kettle-update-backup.json'
[IO.File]::WriteAllText($backupMarkerPath, $backupMarker, $utf8NoBom)
Write-UpdateJournal applying installed
Set-Content -LiteralPath (
    Join-Path $prefix ".kettle-update-failed-$transactionId.txt"
) -Value 'bounded diagnostic' -NoNewline

& (Join-Path $prefix 'install.ps1') -RefreshIntegration `
    -IntegrationTestRoot $integrationRoot | Out-Null
Write-Output 'windows-installer check: schema-3 pending updater tree accepted'
Remove-Item -LiteralPath $pendingPath, $archivePath -Force
$installedHelper = Join-Path $prefix 'install.ps1'
foreach ($scriptPath in @($installer, $installedHelper)) {
    Assert-InstallerRejected -Script $scriptPath -Arguments @{ Prefix = $prefix } `
        -MessagePattern '*unfinished Kettle update*' -Label 'interrupted update with complete backups'
}
Write-UpdateJournal committed installed
Assert-InstallerRejected -Script $installedHelper -Arguments @{} `
    -MessagePattern '*unfinished Kettle update*' -Label 'update awaiting its first start'
$olderBackup = Join-Path $prefix '.kettle-update-backup-123-455'
New-Item -ItemType Directory -Path $olderBackup | Out-Null
[IO.File]::WriteAllText(
    (Join-Path $olderBackup '.kettle-update-backup.json'),
    $backupMarker.Replace($transactionId, '123-455'), $utf8NoBom
)
& $installedHelper -RefreshIntegration -Prefix $prefix -IntegrationTestRoot $integrationRoot | Out-Null
Assert-PathPresent $journalPath 'committed journal after integration refresh'
Assert-PathPresent $olderBackup 'older orphan during committed refresh'
Remove-Item -LiteralPath (Join-Path $olderBackup '.kettle-update-backup.json') -Force
Remove-Item -LiteralPath $journalPath -Force
[IO.File]::WriteAllText($pendingPath, $pending, $utf8NoBom)
& $installedHelper -RefreshIntegration -IntegrationTestRoot $integrationRoot | Out-Null
Write-Output 'windows-installer check: post-commit orphan backup accepted'

$uninstallArguments = @{ Prefix = $prefix; Uninstall = $true }
$original = [IO.File]::ReadAllBytes($installedReadme)
[IO.File]::WriteAllBytes($backupReadme, $original[0..7])
Write-UpdateJournal applying prepared
Assert-InstallerRejected -Arguments $uninstallArguments `
    -MessagePattern '*failed its journal hash*' -Label 'truncated prepared backup'
Write-UpdateJournal applying backing_up
$changed = $original.Clone()
$changed[-1] = $changed[-1] -bxor 1
[IO.File]::WriteAllBytes($installedReadme, $changed)
Assert-InstallerRejected -Arguments $uninstallArguments `
    -MessagePattern '*Cannot verify the interrupted backup*' -Label 'changed backup source'
Assert-PathPresent $backupReadme 'partial copy after refused uninstall'
[IO.File]::WriteAllBytes($installedReadme, $original)
[IO.File]::WriteAllBytes($backupReadme, $original[1..8])
Assert-InstallerRejected -Arguments $uninstallArguments `
    -MessagePattern '*Cannot verify the interrupted backup*' -Label 'unrelated partial bytes'
Write-UpdateJournal rolling_back backup_discarded
Assert-InstallerRejected -Arguments $uninstallArguments `
    -MessagePattern '*unjournaled file*' -Label 'discarded backup still present'
[IO.File]::WriteAllBytes($backupReadme, $original[0..7])
Write-UpdateJournal applying backing_up

$heldBackup = [IO.File]::OpenRead($backupReadme)
try {
    Assert-InstallerRejected -Arguments $uninstallArguments `
        -MessagePattern '*Cannot delete *README.md*' -Label 'busy partial backup'
    Assert-PathPresent $backupMarkerPath 'backup marker before retry'
    Assert-PathAbsent $journalPath 'retired update journal before retry'
} finally {
    $heldBackup.Dispose()
}

# Run the saved helper without -Prefix; it should infer $prefix from the marker.
& (Join-Path $prefix 'install.ps1') -Uninstall -IntegrationTestRoot $integrationRoot |
    Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-uninstall.out')

Assert-PathAbsent $prefix 'uninstall during backup streaming'
foreach ($state in @('backing_up', 'backup_discarded')) {
    & $installer -Prefix $prefix -IntegrationTestRoot $integrationRoot | Out-Null
    New-Item -ItemType Directory -Path $backupPath | Out-Null
    [IO.File]::WriteAllText($backupMarkerPath, $backupMarker, $utf8NoBom)
    if ($state -ceq 'backup_discarded') {
        $entry = $journal.entries[0]
        $entry.relative = 'shell-integration/kettle.ps1'
        $live = Join-Path $prefix $entry.relative
        $entry.previous_size = (Get-Item -LiteralPath $live).Length
        $entry.previous_sha256 = (Get-FileHash -LiteralPath $live).Hash
        New-Item -ItemType Directory -Path (Join-Path $backupPath 'shell-integration') | Out-Null
    }
    Write-UpdateJournal rolling_back $state
    & $installedHelper -Uninstall -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-PathAbsent $prefix "uninstall with missing $state copy"
}
Assert-PathAbsent (Join-Path $prefix 'kettle.exe') 'kettle.exe'
Assert-PathAbsent (Join-Path $prefix 'install.ps1') 'install helper'
Assert-PathAbsent (Join-Path $prefix '.kettle-install-prefix') 'prefix marker'
Assert-PathPresent $shortcutPath 'default-install shortcut sentinel'
Assert-PathPresent $testUninstallKey 'default-install registry sentinel'
$sentinelAfter = $ws.CreateShortcut($shortcutPath)
Assert-Equal $sentinelAfter.Arguments '-NoProfile -File "default-install-sentinel.ps1"' 'shortcut sentinel arguments'
Assert-Equal ([IO.File]::ReadAllText($testUninstallKey)) $registrationSentinel 'registration sentinel'
Assert-Equal (Get-Content -LiteralPath $profilePath -Raw) $profileSentinel 'PowerShell profile sentinel'
Assert-Equal ([IO.File]::ReadAllText($testPathFile)) $initialPath 'portable user PATH'

Write-Output 'windows-installer check: custom-prefix install/uninstall OK'

$integrationPrefix = Join-Path $integrationRoot 'Programs\kettle'
Assert-InstallerRejected -Arguments @{ Prefix = $integrationPrefix } `
    -MessagePattern '*Installed apps entry belongs*' -Label 'unrelated registration'
[IO.File]::Delete($testUninstallKey)
Assert-InstallerRejected -Arguments @{ Prefix = $integrationPrefix } `
    -MessagePattern '*shortcut belongs*' -Label 'unrelated Start menu shortcut'
Assert-PathPresent $shortcutPath 'unrelated Start menu shortcut'
[IO.File]::Delete($shortcutPath)
$profileAdsName = 'kettle-installer-audit'
Set-Content -LiteralPath $profilePath -Stream $profileAdsName `
    -Value 'unsupported stream' -NoNewline
$adsRejected = $false
try {
    & $installer `
        -IntegrationTestRoot $integrationRoot -WithShellIntegration |
        Out-Null
} catch {
    $adsRejected = (
        $_.Exception.Message -like '*unsupported alternate stream*'
    )
} finally {
    Remove-Item -LiteralPath $profilePath -Stream $profileAdsName `
        -ErrorAction SilentlyContinue
}
if (-not $adsRejected) {
    throw 'a PowerShell profile alternate data stream was not rejected'
}
Assert-PathAbsent (Join-Path $integrationPrefix 'kettle.exe') `
    'kettle.exe after profile ADS preflight'

$brokenProfile = @"
# user profile sentinel
# >>> kettle shell-integration (managed by install.ps1)
"@
[System.IO.File]::WriteAllText(
    $profilePath,
    $brokenProfile,
    (New-Object System.Text.UTF8Encoding($false))
)
$brokenProfileBytes = [System.IO.File]::ReadAllBytes($profilePath)
$brokenRejected = $false
try {
    & $installer `
        -IntegrationTestRoot $integrationRoot -WithShellIntegration |
        Out-Null
} catch {
    $brokenRejected = (
        $_.Exception.Message -like
            '*ambiguous or unbalanced Kettle managed markers*'
    )
}
if (-not $brokenRejected) {
    throw 'a broken PowerShell profile managed block was not rejected'
}
Assert-PathAbsent (Join-Path $integrationPrefix 'kettle.exe') `
    'kettle.exe after broken-profile preflight'
Assert-Equal (
    [Convert]::ToBase64String(
        [System.IO.File]::ReadAllBytes($profilePath)
    )
) (
    [Convert]::ToBase64String($brokenProfileBytes)
) 'broken PowerShell profile preservation'

$installedHelper = Join-Path $integrationPrefix 'install.ps1'
[IO.File]::WriteAllBytes($profilePath, [byte[]]@(0x81, 0xFF))
foreach ($owner in @('none', 'other host', 'legacy')) {
    & $installer -IntegrationTestRoot $integrationRoot -NoPath | Out-Null
    if ($owner -ne 'none') {
        $registration = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
        if ($owner -eq 'legacy') {
            $registration.PSObject.Properties.Remove('ProfilePaths')
            [IO.File]::WriteAllText($profilePath, $profileSentinel)
        } else {
            $registration.ProfilePaths = @(Join-Path $integrationRoot 'PowerShell\profile.ps1')
        }
        [IO.File]::WriteAllText($testUninstallKey, ($registration | ConvertTo-Json))
    }
    $unrelatedHash = (Get-FileHash -LiteralPath $profilePath).Hash
    & $installedHelper -IntegrationTestRoot $integrationRoot -Uninstall | Out-Null
    Assert-PathAbsent $integrationPrefix "uninstall with unrelated profile ($owner)"
    Assert-Equal (Get-FileHash -LiteralPath $profilePath).Hash $unrelatedHash "profile ($owner)"
}

$profileUserText = "# user profile sentinel`n# no trailing newline"
$profileEncoding = New-Object System.Text.UnicodeEncoding(
    $false,
    $true,
    $true
)
[System.IO.File]::WriteAllText(
    $profilePath,
    $profileUserText,
    $profileEncoding
)
$profileAcl = Get-Acl -LiteralPath $profilePath
$profileAcl.SetAccessRuleProtection($true, $true)
Set-Acl -LiteralPath $profilePath -AclObject $profileAcl
$profileItem = Get-Item -LiteralPath $profilePath -Force
$profileItem.Attributes = (
    [System.IO.FileAttributes]::Hidden -bor
    [System.IO.FileAttributes]::ReadOnly
)
$profileBytesBefore = [System.IO.File]::ReadAllBytes($profilePath)
$profileAclBeforeObject = Get-Acl -LiteralPath $profilePath
$profileAclBefore = $profileAclBeforeObject.Sddl
$profileAttributesBefore = (
    Get-Item -LiteralPath $profilePath -Force
).Attributes
$profileCreationBefore = [System.IO.File]::GetCreationTimeUtc($profilePath)
$profileWriteBefore = [System.IO.File]::GetLastWriteTimeUtc($profilePath)
[System.IO.File]::SetAttributes(
    $profilePath,
    [System.IO.FileAttributes](
        [int]$profileAttributesBefore -band
        (-bnot [int][System.IO.FileAttributes]::ReadOnly)
    )
)
$retainedProfile =
    [KettleInstaller.NativeFileSystemV1]::CaptureProfile(
        $profilePath,
        4194304
)
try {
    foreach ($phase in @('capture', 'replacement')) {
        if ($phase -eq 'replacement') {
            try {
                [KettleInstaller.NativeFileSystemV1]::PublishProfile(
                    $retainedProfile, $profileBytesBefore, $true
                )
                throw 'profile publication did not stop before replacement'
            } catch {
                if ($_.Exception.Message -notlike '*Injected profile publication failure*') { throw }
            }
        }
        try {
            $writer = [IO.File]::Open($profilePath, 'Open', 'Write', 'ReadWrite, Delete')
            $writer.Dispose()
            throw "a concurrent profile write was allowed during $phase"
        } catch {
            if (($_.Exception.GetBaseException().HResult -band 0xffff) -ne 32) { throw }
        }
    }
} finally {
    $retainedProfile.Dispose()
    [System.IO.File]::SetAttributes($profilePath, $profileAttributesBefore)
}
Assert-Equal (
    [Convert]::ToBase64String(
        [System.IO.File]::ReadAllBytes($profilePath)
    )
) (
    [Convert]::ToBase64String($profileBytesBefore)
) 'retained PowerShell profile identity'

try {
    & $installer -IntegrationTestRoot $integrationRoot -NoPath | Out-Null
    Assert-Equal ([IO.File]::ReadAllText($testPathFile)) $initialPath 'NoPath'
    Assert-Equal ([IO.File]::ReadAllText($profilePath)) $profileUserText 'profile without opt-in'

    $foreign = @{ InstallLocation = $integrationPrefix; Publisher = 'other' } | ConvertTo-Json
    [IO.File]::WriteAllText($testUninstallKey, $foreign)
    Assert-InstallerRejected -Arguments @{ RefreshIntegration = $true } -Script $installedHelper `
        -MessagePattern '*Installed apps entry belongs*' -Label 'foreign partial registration'
    Assert-Equal ([IO.File]::ReadAllText($testUninstallKey)) $foreign 'foreign registration'

    foreach ($partial in @(@{}, @{ InstallLocation = $integrationPrefix })) {
        [IO.File]::WriteAllText($testUninstallKey, ($partial | ConvertTo-Json))
        & $installedHelper -IntegrationTestRoot $integrationRoot -RefreshIntegration | Out-Null
        $restored = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
        Assert-Equal $restored.DisplayName 'kettle' 'interrupted registration'
        Assert-Equal $restored.InstallLocation $integrationPrefix 'registration location'
    }

    [IO.File]::WriteAllText($testUninstallKey, '{}')
    $originalDirectory = [Environment]::CurrentDirectory
    try {
        [Environment]::CurrentDirectory = $integrationPrefix
        Assert-InstallerRejected -Script $installedHelper -Arguments @{ Uninstall = $true } `
            -MessagePattern '*Cannot remove the nonempty or busy directory*' -Label 'busy install directory'
        Assert-PathAbsent $testUninstallKey 'incomplete registration at removal'
        Assert-PathAbsent $shortcutPath 'shortcut before directory removal'
    } finally {
        [Environment]::CurrentDirectory = $originalDirectory
    }
    & $installer -IntegrationTestRoot $integrationRoot -NoPath | Out-Null

    $heldPath = [IO.File]::OpenRead($testPathFile)
    try {
        Assert-InstallerRejected -Arguments @{} -MessagePattern '*WriteAllText*' -Label 'PATH write'
        $pending = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
        Assert-Equal $pending.PathAdded 0 'no ownership after failed PATH write'
    } finally {
        $heldPath.Dispose()
    }
    [IO.File]::WriteAllText($testPathFile, "$initialPath;$integrationPrefix")
    & $installer -IntegrationTestRoot $integrationRoot | Out-Null
    $retried = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
    Assert-Equal $retried.PathAdded 0 'manual PATH entry after failed install'
    [IO.File]::WriteAllText($testPathFile, $initialPath)

    $stale = $ws.CreateShortcut($shortcutPath)
    $windowsShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $recorder = '-NoProfile -WindowStyle Hidden -File "kettle-rec.ps1"'
    foreach ($case in @(
        @($stale.TargetPath, '', $integrationPrefix),
        @($stale.TargetPath, 'quick-terminal', $integrationPrefix),
        @($windowsShell, '-NoProfile -WindowStyle Hidden -File "elsewhere\kettle-rec.ps1"', $integrationPrefix),
        @($windowsShell, $recorder, $tempRoot),
        @((Join-Path $tempRoot 'powershell.exe'), $recorder, $integrationPrefix)
    )) {
        $stale.TargetPath = $case[0]
        $stale.Arguments = $case[1]
        $stale.WorkingDirectory = $case[2]
        $stale.Save()
        if (-not $case[1]) {
            $linkBytes = [IO.File]::ReadAllBytes($shortcutPath)
            $linkBytes[21] = $linkBytes[21] -bor 0x20
            [IO.File]::WriteAllBytes($shortcutPath, $linkBytes)
        }
        $before = (Get-FileHash -LiteralPath $shortcutPath).Hash
        foreach ($action in @('RefreshIntegration', 'Uninstall')) {
            Assert-InstallerRejected -Script $installedHelper -Arguments @{ $action = $true } `
                -MessagePattern '*shortcut belongs*' -Label "$action customized shortcut"
            Assert-Equal (Get-FileHash -LiteralPath $shortcutPath).Hash $before "$action shortcut"
            Assert-PathPresent $installedHelper "$action rejected before removal"
        }
    }

    # An older shortcut may still run the PowerShell recording wrapper.
    $stale.TargetPath = $windowsShell
    $stale.Arguments = $recorder
    $stale.WorkingDirectory = $integrationPrefix
    $stale.Save()

    $env:KETTLE_INSTALLER_TEST_PROFILE_FAIL_BEFORE_REPLACE = '1'
    try {
        Assert-InstallerRejected -Arguments @{ WithShellIntegration = $true } `
            -MessagePattern '*Injected profile publication failure*' -Label 'profile write ahead'
        $reserved = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
        Assert-Equal $reserved.ProfilePaths.Count 0 'no ownership after failed profile replacement'

        # An interruption can leave this host registered before its block exists.
        $otherProfile = Join-Path $integrationRoot 'PowerShell\profile.ps1'
        $reserved.ProfilePaths = @($profilePath, $otherProfile)
        [IO.File]::WriteAllText($testUninstallKey, ($reserved | ConvertTo-Json))
        Assert-InstallerRejected -Arguments @{ WithShellIntegration = $true } `
            -MessagePattern '*Injected profile publication failure*' -Label 'interrupted profile retry'
        $retried = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
        Assert-Equal ($retried.ProfilePaths -join '|') $otherProfile 'remaining profile ownership'
        Assert-Equal ([IO.File]::ReadAllText($profilePath)) $profileUserText 'profile before retry'
        if (Get-ChildItem -LiteralPath (Split-Path $profilePath -Parent) -Force -Filter '.kettle-install-tmp-*') {
            throw 'profile replacement left a read-only temporary copy'
        }
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_TEST_PROFILE_FAIL_BEFORE_REPLACE -ErrorAction SilentlyContinue
    }
    & $installer -IntegrationTestRoot $integrationRoot -WithShellIntegration |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-default-install.out')

    Assert-PathPresent $shortcutPath 'Start menu shortcut'
    Assert-PathPresent $testUninstallKey 'isolated Add/Remove Programs entry'
    Assert-PathPresent (Join-Path $integrationPrefix '.kettle-install.json') 'default self-update ownership marker'
    $integrationMarker = Get-Content -LiteralPath (Join-Path $integrationPrefix '.kettle-install.json') -Raw | ConvertFrom-Json
    Assert-Equal $integrationMarker.channel 'local-dev' 'default repo install marker channel'
    Assert-Equal ([IO.File]::ReadAllText($testPathFile)) "$initialPath;$integrationPrefix" 'added PATH entry'
    $registration = [IO.File]::ReadAllText($testUninstallKey) | ConvertFrom-Json
    Assert-Equal $registration.InstallLocation $integrationPrefix 'Installed apps path'
    Assert-Equal $registration.DisplayVersion $integrationMarker.version 'Installed apps version'
    Assert-Equal $registration.PathAdded 1 'PATH ownership'
    Assert-Equal ($registration.ProfilePaths -contains $profilePath) $true 'PowerShell profile ownership'
    if (-not $registration.UninstallString.EndsWith("\install.ps1`" -Uninstall")) {
        throw 'The uninstall command does not quote the saved installer.'
    }
    $shortcut = $ws.CreateShortcut($shortcutPath)
    Assert-PathEqual $shortcut.TargetPath (Join-Path $integrationPrefix 'kettle.exe') 'shortcut target'
    Assert-Equal $shortcut.Arguments '' 'shortcut arguments'
    Assert-PathEqual $shortcut.WorkingDirectory $integrationPrefix 'shortcut working directory'
    & $installer -IntegrationTestRoot $integrationRoot | Out-Null
    # Exercise the updater-only metadata refresh path while the installed
    # executable remains in place. This must not attempt a self-copy.
    [IO.File]::Delete($shortcutPath)
    & (Join-Path $integrationPrefix 'install.ps1') -RefreshIntegration -Prefix $integrationPrefix `
        -IntegrationTestRoot $integrationRoot |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-refresh-integration.out')
    Assert-PathPresent $shortcutPath 'refreshed Start menu shortcut'
    Assert-PathPresent $testUninstallKey 'refreshed Add/Remove Programs entry'
    if ((Get-Content -LiteralPath $profilePath -Raw) -notmatch 'kettle shell-integration \(managed by install\.ps1\)') {
        throw 'default install did not write isolated PowerShell profile integration'
    }
    $profileBytesInstalled = [System.IO.File]::ReadAllBytes($profilePath)
    if (
        $profileBytesInstalled[0] -ne 0xFF -or
        $profileBytesInstalled[1] -ne 0xFE
    ) {
        throw 'profile integration did not preserve the UTF-16LE BOM'
    }
    Assert-Equal (
        ConvertTo-KettleComparableDaclSddl (
            Get-Acl -LiteralPath $profilePath
        ).Sddl
    ) (
        ConvertTo-KettleComparableDaclSddl $profileAclBefore
    ) 'PowerShell profile DACL preservation'
    Assert-Equal (
        (Get-Acl -LiteralPath $profilePath).AreAccessRulesProtected.ToString()
    ) $profileAclBeforeObject.AreAccessRulesProtected.ToString() `
        'PowerShell profile DACL protection'
    Assert-Equal (
        (Get-Item -LiteralPath $profilePath -Force).Attributes
    ) $profileAttributesBefore 'PowerShell profile attribute preservation'
    Assert-Equal (
        [System.IO.File]::GetCreationTimeUtc($profilePath).Ticks
    ) $profileCreationBefore.Ticks 'PowerShell profile creation-time preservation'
    Assert-Equal (
        [System.IO.File]::GetLastWriteTimeUtc($profilePath).Ticks
    ) $profileWriteBefore.Ticks 'PowerShell profile write-time preservation'

    # Model a user edit after installation where the original profile did not
    # end in a newline. Uninstall must preserve a separator between the
    # original final line and this appended suffix.
    $installedProfileText = [System.IO.File]::ReadAllText(
        $profilePath,
        $profileEncoding
    )
    [System.IO.File]::SetAttributes(
        $profilePath,
        [System.IO.FileAttributes](
            [int]$profileAttributesBefore -band
            (-bnot [int][System.IO.FileAttributes]::ReadOnly)
        )
    )
    $profileSuffix = '# appended after the managed block'
    [byte[]]$profileUserEditBytes = @(
        $profileEncoding.GetPreamble()
    ) + @(
        $profileEncoding.GetBytes($installedProfileText + $profileSuffix)
    )
    $profileUserEditStream = [System.IO.File]::Open(
        $profilePath,
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Write,
        [System.IO.FileShare]::Read
    )
    try {
        $profileUserEditStream.SetLength(0)
        $profileUserEditStream.Write(
            $profileUserEditBytes,
            0,
            $profileUserEditBytes.Length
        )
        $profileUserEditStream.Flush($true)
    } finally {
        $profileUserEditStream.Dispose()
        [System.IO.File]::SetAttributes(
            $profilePath,
            $profileAttributesBefore
        )
    }
    $profileAclAfterUserEdit = (Get-Acl -LiteralPath $profilePath).Sddl
    $profileWriteAfterUserEdit = [System.IO.File]::GetLastWriteTimeUtc($profilePath)

    $heldExe = [IO.File]::Open(
        (Join-Path $integrationPrefix 'kettle.exe'), [IO.FileMode]::Open,
        [IO.FileAccess]::Read, [IO.FileShare]'Read, Delete'
    )
    try {
        Assert-InstallerRejected -Script $installedHelper -Arguments @{ Uninstall = $true } `
            -MessagePattern '*Cannot safely open*kettle.exe*' -Label 'default-install busy uninstall'
    } finally {
        $heldExe.Dispose()
    }
    Assert-PathPresent (Join-Path $integrationPrefix 'kettle.exe') 'busy-uninstall kettle.exe'
    Assert-PathPresent $shortcutPath 'busy-uninstall shortcut'
    Assert-PathPresent $testUninstallKey 'busy-uninstall registration'
    Assert-Equal ([IO.File]::ReadAllText($testPathFile)) "$initialPath;$integrationPrefix" 'busy-uninstall PATH'
    Assert-PathAbsent ($integrationPrefix + '.install-transaction') 'busy-uninstall transaction'

    & (Join-Path $integrationPrefix 'install.ps1') -Uninstall -IntegrationTestRoot $integrationRoot |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-default-uninstall.out')

    Assert-PathAbsent (Join-Path $integrationPrefix 'kettle.exe') 'default-install kettle.exe'
    Assert-PathAbsent $shortcutPath 'Start menu shortcut'
    Assert-PathAbsent $testUninstallKey 'isolated Add/Remove Programs entry'
    Assert-Equal ([IO.File]::ReadAllText($testPathFile)) $initialPath 'restored user PATH'
    $ownerPath = "$initialPath;$integrationPrefix"
    [IO.File]::WriteAllText($testPathFile, $ownerPath)
    & $installer -IntegrationTestRoot $integrationRoot | Out-Null
    & (Join-Path $integrationPrefix 'install.ps1') -Uninstall -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-Equal ([IO.File]::ReadAllText($testPathFile)) $ownerPath 'pre-existing user PATH'
    if ((Get-Content -LiteralPath $profilePath -Raw) -match 'kettle shell-integration \(managed by install\.ps1\)') {
        throw 'default uninstall left isolated PowerShell profile integration behind'
    }
    Assert-Equal (
        [System.IO.File]::ReadAllText($profilePath, $profileEncoding)
    ) (
        $profileUserText + "`n" + $profileSuffix
    ) 'PowerShell profile appended-suffix separation'
    Assert-Equal (
        ConvertTo-KettleComparableDaclSddl (
            Get-Acl -LiteralPath $profilePath
        ).Sddl
    ) (
        ConvertTo-KettleComparableDaclSddl $profileAclAfterUserEdit
    ) 'PowerShell profile uninstall DACL preservation'
    Assert-Equal (
        (Get-Item -LiteralPath $profilePath -Force).Attributes
    ) $profileAttributesBefore 'PowerShell profile uninstall attribute preservation'
    Assert-Equal (
        [System.IO.File]::GetLastWriteTimeUtc($profilePath).Ticks
    ) $profileWriteAfterUserEdit.Ticks 'PowerShell profile uninstall write-time preservation'
    Write-Output 'windows-installer check: stale-shortcut upgrade repair OK'
} finally {
    Remove-Item -LiteralPath $integrationRoot -Recurse -Force
}

$zipRoot = Join-Path $tempRoot 'zip'
$zipInstallRoot = Join-Path $tempRoot 'zip-install'
$zipPrefix = Join-Path $zipInstallRoot 'kettle'
try {
    New-Item -ItemType Directory -Force -Path $zipRoot | Out-Null
    Copy-Item -LiteralPath (Join-Path $repo 'target\release\kettle.exe') (Join-Path $zipRoot 'kettle.exe')
    Copy-Item -LiteralPath (Join-Path $repo 'target\release\kettle-console.exe') (Join-Path $zipRoot 'kettle.com')
    Copy-Item -LiteralPath $installer (Join-Path $zipRoot 'install.ps1')
    Copy-Item -LiteralPath (Join-Path $repo 'packaging\windows\kettle.ico') `
        (Join-Path $zipRoot 'kettle.ico')
    Copy-Item -LiteralPath (Join-Path $repo 'shell-integration') `
        (Join-Path $zipRoot 'shell-integration') -Recurse
    foreach ($name in @('LICENSE', 'NOTICE', 'README.md', 'CHANGELOG.md')) {
        Copy-Item -LiteralPath (Join-Path $repo $name) -Destination $zipRoot
    }
    $zipVersionMatch = [regex]::Match($version, '^kettle ([0-9]+\.[0-9]+\.[0-9]+)(?: \([0-9a-f]{12}(?:\+dirty)?\))?$')
    if (-not $zipVersionMatch.Success) {
        throw 'Could not determine the release-zip fixture version.'
    }
    $zipInstaller = Join-Path $zipRoot 'install.ps1'
    $zipArguments = @{ Prefix = $zipPrefix }
    Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
        -MessagePattern '*Release package manifest*' -Label 'missing manifest'
    Assert-PathAbsent $zipPrefix 'missing release manifest prefix'
    & python (Join-Path $repo 'scripts\package-manifest.py') generate `
        --root $zipRoot --target x86_64-pc-windows-msvc `
        --version $zipVersionMatch.Groups[1].Value
    if ($LASTEXITCODE -ne 0) {
        throw 'Could not generate the release-zip provenance fixture.'
    }
    $manifestFile = Join-Path $zipRoot 'kettle-package-manifest.json'
    $canonicalManifest = [IO.File]::ReadAllText($manifestFile)
    $changedFile = Join-Path $zipRoot 'NOTICE'
    $originalNotice = [IO.File]::ReadAllBytes($changedFile)
    try {
        $duplicate = $canonicalManifest.Replace('"schema":1', '"schema":1,"schema":1')
        [IO.File]::WriteAllText($manifestFile, $duplicate)
        Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
            -MessagePattern '*manifest is not*' -Label 'duplicate schema'
        [IO.File]::WriteAllText($manifestFile, $canonicalManifest)
        $modified = $originalNotice.Clone()
        $modified[0] = $modified[0] -bxor 1
        [IO.File]::WriteAllBytes($changedFile, $modified)
        Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
            -MessagePattern '*hash does not match*' -Label 'changed package bytes'
        Assert-PathAbsent $zipPrefix 'invalid package prefix'
    } finally {
        [IO.File]::WriteAllText($manifestFile, $canonicalManifest)
        [IO.File]::WriteAllBytes($changedFile, $originalNotice)
    }
    $hardKillShell = (Get-Process -Id $PID).Path
    foreach ($hardKillPhase in @(
        'initial-journal',
        'shell-directory',
        'stage',
        'publication-journal',
        'destination',
        'prefix-marker',
        'ownership-marker',
        'after-package-commit'
    )) {
        $hardKillRoot = Join-Path $zipInstallRoot (
            'hard-kill-' + $hardKillPhase
        )
        $hardKillPrefix = Join-Path $hardKillRoot 'kettle'
        [void][System.IO.Directory]::CreateDirectory($hardKillRoot)
        $env:KETTLE_INSTALLER_HARD_KILL_PHASE = $hardKillPhase
        try {
            $hardKillChild = Invoke-ChildProcess -FilePath $hardKillShell `
                -Arguments (
                    '-NoLogo -NoProfile -NonInteractive ' +
                    "-File `"$zipInstaller`" " +
                    "-Prefix `"$hardKillPrefix`" " +
                    "-IntegrationTestRoot `"$hardKillRoot`""
                )
        } finally {
            Remove-Item Env:\KETTLE_INSTALLER_HARD_KILL_PHASE `
                -ErrorAction SilentlyContinue
        }
        if ($hardKillChild.ExitCode -ne 197) {
            throw (
                "hard-kill phase $hardKillPhase exited " +
                "$($hardKillChild.ExitCode), expected 197"
            )
        }
        if ($hardKillPhase -cne 'after-package-commit') {
            Assert-PathPresent ($hardKillPrefix + '.install-transaction') `
                "hard-kill transaction $hardKillPhase"
        }
        if ($hardKillPhase -ceq 'prefix-marker') {
            Assert-PathPresent (
                Join-Path $hardKillPrefix '.kettle-install-prefix'
            ) 'post-publication prefix marker'
            Assert-PathAbsent (
                Join-Path $hardKillPrefix '.kettle-install.json'
            ) 'pre-publication ownership marker'
        } elseif ($hardKillPhase -ceq 'ownership-marker') {
            Assert-PathPresent (
                Join-Path $hardKillPrefix '.kettle-install-prefix'
            ) 'post-publication prefix marker before ownership checkpoint'
            Assert-PathPresent (
                Join-Path $hardKillPrefix '.kettle-install.json'
            ) 'post-publication ownership marker'
        }
        if (
            $hardKillPhase -ceq 'after-package-commit' -and (
                -not (Test-Path -LiteralPath (
                    Join-Path $hardKillPrefix '.kettle-install-prefix'
                ) -PathType Leaf) -or
                -not (Test-Path -LiteralPath (
                    Join-Path $hardKillPrefix '.kettle-install.json'
                ) -PathType Leaf)
            )
        ) {
            throw 'post-commit hard kill did not retain both ownership markers'
        }
        if ($hardKillPhase -cne 'after-package-commit') {
            $env:KETTLE_INSTALLER_TEST_RECOVER_ONLY = '1'
            try {
                & $zipInstaller `
                    -Prefix $hardKillPrefix `
                    -IntegrationTestRoot $hardKillRoot | Out-Null
            } finally {
                Remove-Item Env:\KETTLE_INSTALLER_TEST_RECOVER_ONLY `
                    -ErrorAction SilentlyContinue
            }
            Assert-PathAbsent ($hardKillPrefix + '.install-transaction') `
                "recovery-only transaction $hardKillPhase"
            $recoveredFirstInstallChildren = @(
                Get-ChildItem -LiteralPath $hardKillPrefix -Force |
                    Where-Object {
                        $_.Name -cnotin @(
                            '.kettle-update.lock',
                            '.kettle-running.lock'
                        )
                    }
            )
            if ($recoveredFirstInstallChildren.Count -ne 0) {
                throw (
                    'first-install recovery retained managed payload after ' +
                    "$hardKillPhase"
                )
            }
        }
        & $zipInstaller -Prefix $hardKillPrefix `
            -IntegrationTestRoot $hardKillRoot | Out-Null
        Assert-PathAbsent ($hardKillPrefix + '.install-transaction') `
            "recovered hard-kill transaction $hardKillPhase"
        Assert-PathPresent (
            Join-Path $hardKillPrefix '.kettle-install-prefix'
        ) "recovered prefix marker $hardKillPhase"
        Assert-PathPresent (
            Join-Path $hardKillPrefix '.kettle-install.json'
        ) "recovered ownership marker $hardKillPhase"
        $hardKillTemps = @(
            Get-ChildItem -LiteralPath $hardKillPrefix -Force -Recurse |
                Where-Object {
                    $_.Name -cmatch
                        '^\.kettle-install-tmp-[0-9a-f]{32}$'
                }
        )
        if ($hardKillTemps.Count -ne 0) {
            throw "hard-kill recovery left a temporary file: $hardKillPhase"
        }
        & $zipInstaller -Uninstall `
            -Prefix $hardKillPrefix -IntegrationTestRoot $hardKillRoot |
            Out-Null
    }
    Write-Output 'windows-installer check: subprocess hard-kill recovery OK'

    # A published ownership marker can still be rolled back until commit.
    $upgradeKillRoot = Join-Path $zipInstallRoot 'hard-kill-upgrade'
    $upgradeKillPrefix = Join-Path $upgradeKillRoot 'kettle'
    [void][System.IO.Directory]::CreateDirectory($upgradeKillRoot)
    & $zipInstaller -Prefix $upgradeKillPrefix `
        -IntegrationTestRoot $upgradeKillRoot | Out-Null
    $upgradeTransaction = $upgradeKillPrefix + '.install-transaction'
    $savedHelper = Join-Path $upgradeKillPrefix 'install.ps1'
    foreach ($upgradeKillPhase in @('prefix-marker', 'ownership-marker', 'backup-cleanup')) {
        $upgradeReadme = Join-Path $upgradeKillPrefix 'README.md'
        $upgradeOwnership = Join-Path $upgradeKillPrefix '.kettle-install.json'
        $upgradeSentinel = (
            "pre-upgrade sentinel for $upgradeKillPhase"
        )
        [System.IO.File]::WriteAllBytes(
            $upgradeReadme,
            (New-Object System.Text.UTF8Encoding($false)).GetBytes(
                $upgradeSentinel
            )
        )
        $oldOwnershipObject = Get-Content -LiteralPath $upgradeOwnership `
            -Raw | ConvertFrom-Json
        $oldOwnershipObject.version = '3.3.0'
        $oldOwnershipObject.channel = 'local-dev'
        [System.IO.File]::WriteAllBytes(
            $upgradeOwnership,
            (New-Object System.Text.UTF8Encoding($false)).GetBytes(
                (($oldOwnershipObject | ConvertTo-Json) + "`n")
            )
        )
        $expectedReadme =
            [System.IO.File]::ReadAllBytes($upgradeReadme)
        $expectedOwnership =
            [System.IO.File]::ReadAllBytes($upgradeOwnership)
        $env:KETTLE_INSTALLER_HARD_KILL_PHASE = $upgradeKillPhase
        try {
            $upgradeKillChild = Invoke-ChildProcess -FilePath $hardKillShell `
                -Arguments (
                    '-NoLogo -NoProfile -NonInteractive ' +
                    "-File `"$zipInstaller`" " +
                    "-Prefix `"$upgradeKillPrefix`" " +
                    "-IntegrationTestRoot `"$upgradeKillRoot`""
                )
        } finally {
            Remove-Item Env:\KETTLE_INSTALLER_HARD_KILL_PHASE `
                -ErrorAction SilentlyContinue
        }
        if ($upgradeKillChild.ExitCode -ne 197) {
            throw (
                "upgrade hard-kill phase $upgradeKillPhase exited " +
                "$($upgradeKillChild.ExitCode), expected 197"
            )
        }
        $publishedOwnership =
            [System.IO.File]::ReadAllBytes($upgradeOwnership)
        $ownershipChanged = (
            [Convert]::ToBase64String($publishedOwnership) -cne
            [Convert]::ToBase64String($expectedOwnership)
        )
        if (
            ($upgradeKillPhase -ceq 'prefix-marker' -and $ownershipChanged) -or
            ($upgradeKillPhase -cne 'prefix-marker' -and -not $ownershipChanged)
        ) {
            throw "marker publication boundary was incorrect: $upgradeKillPhase"
        }
        if ($upgradeKillPhase -ceq 'backup-cleanup') {
            Assert-PathAbsent (Join-Path $upgradeTransaction 'backup\kettle.exe') 'first backup'
            Assert-PathPresent (Join-Path $upgradeTransaction 'backup\kettle.com') 'next backup'
            $committed = Get-Content -LiteralPath (
                Join-Path $upgradeTransaction 'journal.json'
            ) -Raw | ConvertFrom-Json
            Assert-Equal $committed.phase 'committed' 'durable package commit'
            $expectedReadme = [IO.File]::ReadAllBytes((Join-Path $zipRoot 'README.md'))
            $expectedOwnership = $publishedOwnership
        }
        if ($upgradeKillPhase -ceq 'ownership-marker') {
            foreach ($operation in @('Uninstall', 'RefreshIntegration')) {
                Assert-InstallerRejected -Script $savedHelper -Arguments @{ $operation = $true } `
                    -MessagePattern '*verified extracted release with -Prefix*' -Label $operation
                Assert-PathPresent $upgradeTransaction "pending transaction after $operation"
            }
            $editedReadme = [IO.File]::ReadAllBytes($upgradeReadme)
            $editedReadme[0] = $editedReadme[0] -bxor 1
            [IO.File]::WriteAllBytes($upgradeReadme, $editedReadme)
            $editedHash = (Get-FileHash -LiteralPath $upgradeReadme).Hash
            $upgradeJournal = Join-Path $upgradeTransaction 'journal.json'
            $journalHash = (Get-FileHash -LiteralPath $upgradeJournal).Hash
            Assert-InstallerRejected -Script $zipInstaller -Arguments @{ Prefix = $upgradeKillPrefix } `
                -MessagePattern '*rollback conflict*README.md*Move*' -Label 'edited upgrade file'
            Assert-Equal (Get-FileHash -LiteralPath $upgradeReadme).Hash $editedHash 'edited README'
            Assert-Equal (Get-FileHash -LiteralPath $upgradeJournal).Hash $journalHash 'upgrade journal'
            Assert-Equal ([Convert]::ToBase64String([IO.File]::ReadAllBytes($upgradeOwnership))) `
                ([Convert]::ToBase64String($publishedOwnership)) 'ownership before resolving conflict'
            [IO.File]::Move($upgradeReadme, (Join-Path $upgradeKillRoot 'saved-README.md'))
            & $savedHelper -IntegrationTestRoot $upgradeKillRoot | Out-Null
        } else {
            $env:KETTLE_INSTALLER_TEST_RECOVER_ONLY = '1'
            try {
                & $zipInstaller -Prefix $upgradeKillPrefix `
                    -IntegrationTestRoot $upgradeKillRoot | Out-Null
            } finally {
                Remove-Item Env:\KETTLE_INSTALLER_TEST_RECOVER_ONLY `
                    -ErrorAction SilentlyContinue
            }
        }
        Assert-Equal (
            [Convert]::ToBase64String(
                [System.IO.File]::ReadAllBytes($upgradeReadme)
            )
        ) ([Convert]::ToBase64String($expectedReadme)) `
            "upgrade README recovery $upgradeKillPhase"
        Assert-Equal (
            [Convert]::ToBase64String(
                [System.IO.File]::ReadAllBytes($upgradeOwnership)
            )
        ) ([Convert]::ToBase64String($expectedOwnership)) `
            "upgrade ownership recovery $upgradeKillPhase"
        Assert-PathAbsent $upgradeTransaction `
            "upgrade hard-kill transaction $upgradeKillPhase"
    }
    $env:KETTLE_INSTALLER_HARD_KILL_PHASE = 'uninstall-ownership'
    try {
        $child = Invoke-ChildProcess -FilePath $hardKillShell `
            -Arguments (
                '-NoLogo -NoProfile -NonInteractive ' +
                "-File `"$savedHelper`" -Uninstall " +
                "-IntegrationTestRoot `"$upgradeKillRoot`""
            )
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_HARD_KILL_PHASE -ErrorAction SilentlyContinue
    }
    Assert-Equal $child.ExitCode '197' 'interrupted uninstall'
    Assert-PathAbsent $savedHelper 'interrupted uninstall helper'
    Assert-PathAbsent (Join-Path $upgradeKillPrefix '.kettle-install-prefix') 'moved prefix marker'
    Assert-PathAbsent $upgradeOwnership 'moved ownership marker'
    [IO.File]::WriteAllText($savedHelper, 'must-survive')
    Assert-InstallerRejected -Script $zipInstaller -Arguments @{ Prefix = $upgradeKillPrefix } `
        -MessagePattern '*occupied path*install.ps1*' -Label 'uninstall rollback collision'
    Assert-Equal ([IO.File]::ReadAllText($savedHelper)) 'must-survive' 'replacement helper'
    [IO.File]::Delete($savedHelper)
    & $zipInstaller -Prefix $upgradeKillPrefix -IntegrationTestRoot $upgradeKillRoot | Out-Null
    Assert-PathAbsent $upgradeTransaction 'recovered uninstall transaction'
    Assert-PathPresent $upgradeReadme 'reinstalled README'
    & $zipInstaller -Uninstall `
        -Prefix $upgradeKillPrefix -IntegrationTestRoot $upgradeKillRoot |
        Out-Null
    Write-Output 'windows-installer check: marker rollback and committed cleanup OK'

    $env:KETTLE_INSTALLER_FAULT_AFTER_JOURNAL = '1'
    $env:KETTLE_INSTALLER_TEST_LEAVE_TRANSACTION = '1'
    $journalFaultObserved = $false
    try {
        & $zipInstaller -Prefix $zipPrefix `
            -IntegrationTestRoot $integrationRoot | Out-Null
    } catch {
        $journalFaultObserved = (
            $_.Exception.Message -like
                '*Injected installer journal failure before publication 1*'
        )
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_FAULT_AFTER_JOURNAL `
            -ErrorAction SilentlyContinue
        Remove-Item Env:\KETTLE_INSTALLER_TEST_LEAVE_TRANSACTION `
            -ErrorAction SilentlyContinue
    }
    if (-not $journalFaultObserved) {
        throw 'the write-ahead package journal checkpoint was not observed'
    }
    $writeAheadTransaction = $zipPrefix + '.install-transaction'
    Assert-PathPresent $writeAheadTransaction `
        'write-ahead package transaction evidence'
    $writeAheadTransactionLock =
        [KettleInstaller.NativeFileSystemV1]::LockPrivateDirectory(
            $writeAheadTransaction
        )
    $writeAheadTransactionLock.Dispose()
    if (-not (Get-Acl -LiteralPath $writeAheadTransaction).AreAccessRulesProtected) {
        throw 'write-ahead transaction DACL was not protected'
    }
    $writeAheadJournal = Get-Content -LiteralPath (
        Join-Path $writeAheadTransaction 'journal.json'
    ) -Raw | ConvertFrom-Json
    Assert-Equal $writeAheadJournal.published.ToString() '1' `
        'write-ahead package journal coverage'
    $prePublicationPayload = @(
        Get-ChildItem -LiteralPath $zipPrefix -Force -Recurse |
            Where-Object {
                $_.FullName -cnotin @(
                    (Join-Path $zipPrefix '.kettle-update.lock'),
                    (Join-Path $zipPrefix '.kettle-running.lock'),
                    (Join-Path $zipPrefix 'shell-integration')
                )
            }
    )
    if ($prePublicationPayload.Count -ne 0) {
        throw 'write-ahead journal checkpoint published a package file early'
    }
    $occupiedExe = Join-Path $zipPrefix 'kettle.exe'
    [IO.File]::WriteAllText($occupiedExe, 'must-survive')
    $journalFile = Join-Path $writeAheadTransaction 'journal.json'
    $journalHash = (Get-FileHash -LiteralPath $journalFile).Hash
    Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
        -MessagePattern '*rollback conflict*kettle.exe*Move*' -Label 'occupied first destination'
    Assert-Equal ([IO.File]::ReadAllText($occupiedExe)) 'must-survive' 'replacement kettle.exe'
    Assert-Equal (Get-FileHash -LiteralPath $journalFile).Hash $journalHash 'write-ahead journal'
    [IO.File]::Move($occupiedExe, (Join-Path $zipInstallRoot 'saved-kettle.exe'))
    & $zipInstaller -Prefix $zipPrefix `
        -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-PathAbsent $writeAheadTransaction `
        'recovered write-ahead package transaction evidence'
    & $zipInstaller -Uninstall -Prefix $zipPrefix `
        -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-PathAbsent (Join-Path $zipPrefix 'kettle.exe') `
        'write-ahead recovery fixture kettle.exe'
    Write-Output 'windows-installer check: write-ahead package recovery OK'

    foreach ($faultCheckpoint in 1..4) {
        $env:KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS =
            $faultCheckpoint.ToString()
        $faultObserved = $false
        try {
            & $zipInstaller -Prefix $zipPrefix `
                -IntegrationTestRoot $integrationRoot | Out-Null
        } catch {
            $faultObserved = (
                $_.Exception.Message -like
                    '*Injected installer publication failure*'
            )
        } finally {
            Remove-Item Env:\KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS `
                -ErrorAction SilentlyContinue
        }
        if (-not $faultObserved) {
            throw "installer fault checkpoint $faultCheckpoint was not observed"
        }
        $publishedPayload = @(
            Get-ChildItem -LiteralPath $zipPrefix -Force |
                Where-Object {
                    $_.Name -cnotin @(
                        '.kettle-update.lock',
                        '.kettle-running.lock'
                    )
                }
        )
        if ($publishedPayload.Count -ne 0) {
            throw "installer fault checkpoint $faultCheckpoint left partial payload"
        }
        Assert-PathAbsent ($zipPrefix + '.install-transaction') `
            "installer transaction after fault checkpoint $faultCheckpoint"
    }
    $env:KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS = '2'
    $env:KETTLE_INSTALLER_TEST_LEAVE_TRANSACTION = '1'
    try {
        & $zipInstaller -Prefix $zipPrefix `
            -IntegrationTestRoot $integrationRoot | Out-Null
        throw 'the interrupted installer transaction fixture did not fail'
    } catch {
        if (
            $_.Exception.Message -notlike
                '*Injected installer publication failure*'
        ) {
            throw
        }
    } finally {
        Remove-Item Env:\KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS `
            -ErrorAction SilentlyContinue
        Remove-Item Env:\KETTLE_INSTALLER_TEST_LEAVE_TRANSACTION `
            -ErrorAction SilentlyContinue
    }
    Assert-PathPresent ($zipPrefix + '.install-transaction') `
        'interrupted installer transaction evidence'
    & $zipInstaller -Prefix $zipPrefix -IntegrationTestRoot $integrationRoot |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-zip-install.out')
    Assert-PathAbsent ($zipPrefix + '.install-transaction') `
        'recovered installer transaction evidence'
    $zipMarker = Get-Content -LiteralPath (Join-Path $zipPrefix '.kettle-install.json') -Raw | ConvertFrom-Json
    Assert-Equal $zipMarker.channel 'stable' 'release zip install marker channel'
    Assert-Equal $zipMarker.version $zipVersionMatch.Groups[1].Value 'release zip install marker version'
    Assert-Equal $zipMarker.target 'x86_64-pc-windows-msvc' 'release zip install marker target'
    Assert-KettleProtectedTree -Path $zipPrefix
    foreach ($record in ($canonicalManifest | ConvertFrom-Json).files) {
        $installed = Join-Path $zipPrefix $record.path
        Assert-Equal (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash.ToLowerInvariant() $record.sha256 $record.path
    }
    Assert-PathAbsent (Join-Path $zipPrefix 'kettle-media-worker') 'Unix worker'
    # Only a stable installation takes the startup locks.
    Assert-Equal (Get-InstalledVersion $zipPrefix) $version 'stable launch'
    $zipJournal = Join-Path $zipPrefix '.kettle-update-journal.json'
    [IO.File]::WriteAllText($zipJournal, '{}', $utf8NoBom)
    Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
        -MessagePattern '*unfinished Kettle update*verified ZIP*-Prefix*' -Label 'release ZIP over a damaged update journal'
    Assert-InstallerRejected -Script (Join-Path $zipPrefix 'install.ps1') -Arguments @{ Uninstall = $true } `
        -MessagePattern '*journal has an invalid artifact identity*' -Label 'removal with a damaged update journal'
    $separate = Join-Path $tempRoot 'separate\kettle'
    & $zipInstaller -Prefix $separate -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-Equal (Get-InstalledVersion $separate) $version 'separate copy during recovery'
    & (Join-Path $separate 'install.ps1') -Uninstall -IntegrationTestRoot $integrationRoot | Out-Null
    Assert-Equal ([IO.File]::ReadAllText($zipJournal)) '{}' 'preserved update journal'
    Remove-Item -LiteralPath $zipJournal -Force
    foreach ($name in '.kettle-update.lock', '.kettle-running.lock') {
        $lockPath = Join-Path $zipPrefix $name
        Assert-KettleProtectedAcl -Path $lockPath -Directory $false
        $held = [KettleInstaller.NativeFileSystemV1]::AcquireExclusiveFileLock($lockPath)
        try {
            Assert-InstallerRejected -Script $zipInstaller -Arguments $zipArguments `
                -MessagePattern '*Close Kettle*' -Label "active $name"
        } finally {
            $held.Dispose()
        }
    }
    & (Join-Path $zipPrefix 'install.ps1') -RefreshIntegration `
        -Prefix $zipPrefix -IntegrationTestRoot $integrationRoot | Out-Null
    $zipBytesBeforeFaults = @{}
    foreach ($item in Get-ChildItem -LiteralPath $zipPrefix -File -Recurse) {
        $relative = $item.FullName.Substring($zipPrefix.Length)
        $zipBytesBeforeFaults[$relative] = (
            Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256
        ).Hash
    }
    foreach ($faultCheckpoint in 1..4) {
        $env:KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS =
            $faultCheckpoint.ToString()
        try {
            & $zipInstaller -Prefix $zipPrefix `
                -IntegrationTestRoot $integrationRoot | Out-Null
            throw "upgrade fault checkpoint $faultCheckpoint did not fail"
        } catch {
            if (
                $_.Exception.Message -notlike
                    '*Injected installer publication failure*'
            ) {
                throw
            }
        } finally {
            Remove-Item Env:\KETTLE_INSTALLER_FAULT_AFTER_PUBLICATIONS `
                -ErrorAction SilentlyContinue
        }
        $zipFilesAfterFault = @(
            Get-ChildItem -LiteralPath $zipPrefix -File -Recurse
        )
        if ($zipFilesAfterFault.Count -ne $zipBytesBeforeFaults.Count) {
            throw "upgrade rollback changed the file set at checkpoint $faultCheckpoint"
        }
        foreach ($item in $zipFilesAfterFault) {
            $relative = $item.FullName.Substring($zipPrefix.Length)
            if (
                -not $zipBytesBeforeFaults.ContainsKey($relative) -or
                $zipBytesBeforeFaults[$relative] -cne (
                    Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256
                ).Hash
            ) {
                throw "upgrade rollback changed $relative at checkpoint $faultCheckpoint"
            }
        }
        Assert-PathAbsent ($zipPrefix + '.install-transaction') `
            "upgrade transaction after fault checkpoint $faultCheckpoint"
    }
    & (Join-Path $zipPrefix 'install.ps1') -IntegrationTestRoot $integrationRoot |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-saved-helper-rerun.out')
    $rerunMarker = Get-Content -LiteralPath (Join-Path $zipPrefix '.kettle-install.json') -Raw | ConvertFrom-Json
    Assert-Equal $rerunMarker.channel 'stable' 'saved helper preserves install marker channel'
    Assert-Equal $rerunMarker.version $zipMarker.version 'saved helper preserves version'
    $savedHelper = Join-Path $zipPrefix 'install.ps1'
    foreach ($name in @('README.md', '.kettle-install.json')) {
        $held = [IO.File]::Open(
            (Join-Path $zipPrefix $name), [IO.FileMode]::Open,
            [IO.FileAccess]::Read, [IO.FileShare]::Read
        )
        try {
            $expectedError = if ($name -ceq 'README.md') { '*Cannot delete *README.md*' } else { '*"Move"*' }
            Assert-InstallerRejected -Script $savedHelper -Arguments @{ Uninstall = $true } `
                -MessagePattern $expectedError -Label "busy $name"
        } finally {
            $held.Dispose()
        }
        Assert-PathAbsent ($zipPrefix + '.install-transaction') "failed removal of $name"
    }
    & $savedHelper -Uninstall -IntegrationTestRoot $integrationRoot |
        Tee-Object -FilePath (Join-Path $tempRoot 'kettle-windows-zip-uninstall.out')
    Assert-PathAbsent $zipPrefix 'release zip prefix after uninstall retry'
    Assert-PathAbsent ($zipPrefix + '.install-transaction') 'uninstall transaction'
    Write-Output 'windows-installer check: release zip stable channel OK'
} finally {
    Remove-Item Env:\KETTLE_INSTALLER_FAULT_AFTER_JOURNAL `
        -ErrorAction SilentlyContinue
}
[IO.Directory]::Delete($tempRoot, $true)
} finally {
    if ($null -ne $tempRoot -and (Test-Path -LiteralPath $tempRoot)) {
        try { [IO.Directory]::Delete($tempRoot, $true) } catch {}
    }
    foreach ($entry in @(Get-ChildItem Env:)) {
        if (-not $savedEnv.ContainsKey($entry.Name)) {
            Remove-Item -LiteralPath "Env:\$($entry.Name)" -ErrorAction SilentlyContinue
        }
    }
    foreach ($key in $savedEnv.Keys) {
        Set-Item -LiteralPath "Env:\$key" -Value $savedEnv[$key]
    }
}
Write-Output 'windows-installer check: isolated smoke passed'
