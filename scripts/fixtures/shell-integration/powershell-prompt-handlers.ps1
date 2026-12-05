param([Parameter(Mandatory = $true)][string]$IntegrationPath)

# The prompt runs at every command. It reads the key handlers once for both
# the correlation check and the completion key mask, and finds Tab and
# Shift+Tab without script-block pipelines.
$ErrorActionPreference = 'Stop'
Remove-Variable __kettle_prompt_installed -Scope Global -ErrorAction SilentlyContinue
Import-Module PSReadLine -ErrorAction Stop
Set-PSReadLineOption -EditMode Emacs
Set-PSReadLineKeyHandler -Key Enter -Function AcceptLine
Remove-PSReadLineKeyHandler -Chord Ctrl+x -ErrorAction SilentlyContinue
$env:KETTLE_COMPLETION_OVERLAY = '0'
. $IntegrationPath
if (-not $global:__kettle_correlation_enabled) { throw 'correlation was not installed' }

# Functions take precedence over cmdlets of the same name.
$global:__fixture_where = 0
$global:__fixture_reads = 0
function global:Where-Object {
    $global:__fixture_where++
    $input | Microsoft.PowerShell.Core\Where-Object @args
}
function global:Get-PSReadLineKeyHandler {
    $global:__fixture_reads++
    PSReadLine\Get-PSReadLineKeyHandler @args
}

# Control: both counters see a call, so a zero below is not vacuous.
$null = @(1, 2) | Where-Object { $_ -gt 1 }
$null = Get-PSReadLineKeyHandler -Bound -ErrorAction Stop
if ($global:__fixture_where -ne 1 -or $global:__fixture_reads -ne 1) {
    throw "the counting proxies missed a call: where=$($global:__fixture_where) reads=$($global:__fixture_reads)"
}

$stdout = [Console]::Out
$cases = @(
    @{ Tab = $false; Backtab = $false; Mask = 0 },
    @{ Tab = $true; Backtab = $false; Mask = 1 },
    @{ Tab = $false; Backtab = $true; Mask = 2 },
    @{ Tab = $true; Backtab = $true; Mask = 3 }
)
foreach ($case in $cases) {
    if ($case.Tab) {
        Set-PSReadLineKeyHandler -Key Tab -BriefDescription KettleCompleteNext -ScriptBlock { }
    } else {
        Set-PSReadLineKeyHandler -Key Tab -Function TabCompleteNext
    }
    if ($case.Backtab) {
        Set-PSReadLineKeyHandler -Chord Shift+Tab -BriefDescription KettleCompletePrevious -ScriptBlock { }
    } else {
        Set-PSReadLineKeyHandler -Chord Shift+Tab -Function TabCompletePrevious
    }
    $global:__fixture_where = 0
    $global:__fixture_reads = 0
    $capture = [System.IO.StringWriter]::new()
    [Console]::SetOut($capture)
    try { $null = prompt } finally { [Console]::SetOut($stdout) }
    $output = $capture.ToString()
    if ($global:__fixture_where -ne 0 -or $global:__fixture_reads -ne 1) {
        throw "prompt ran Where-Object $($global:__fixture_where) times and read the handlers $($global:__fixture_reads) times; expected 0 and 1"
    }
    $sync = [regex]::Match($output, '\]777;kettle-completion;4;sync;([0-9]+);([0-9]+)' + [char]7)
    if (-not $sync.Success -or [int]$sync.Groups[2].Value -ne $case.Mask) {
        throw "Tab=$($case.Tab) Shift+Tab=$($case.Backtab) published key mask '$($sync.Groups[2].Value)', expected $($case.Mask)"
    }
    if (-not $output.Contains(']133;A;kettle=1;shell=powershell')) {
        throw 'the shared handler read dropped command correlation'
    }
}

Write-Output 'KETTLE_POWERSHELL_PROMPT_HANDLERS_OK'
