# PowerShell 5.1/7+ integration. Install:
# kettle.exe --shell-integration powershell >> $PROFILE

# Kettle's code runs without strict mode whatever the profile sets: each
# function and key handler turns it off for its own scope only.
& {
Set-StrictMode -Off
if (-not $global:__kettle_prompt_installed) {
    $global:__kettle_completion_session = [uint64]0
    $global:__kettle_completion_request = [uint64]0
    $global:__kettle_completion_generation = [uint64]0
    $global:__kettle_completion_counter_max = [uint64]4503599627370495
    $global:__kettle_completion_enabled = $true
    # Capture the body, not FunctionInfo: the latter re-resolves the live
    # `prompt` after this wrapper replaces it and recurses forever.
    $global:__kettle_original_prompt = (Get-Item function:prompt -ErrorAction SilentlyContinue).ScriptBlock

    $global:__kettle_pending_token = ''
    $global:__kettle_command_token = ''
    $global:__kettle_active_token = ''
    $global:__kettle_correlation_enabled = $false
    function global:__kettle_correlation_begin {
        Set-StrictMode -Off
        $global:__kettle_pending_token = ''
    }
    function global:__kettle_correlation_nibble([char]$Digit) {
        Set-StrictMode -Off
        if ($global:__kettle_pending_token.Length -lt 33) {
            $global:__kettle_pending_token += $Digit
        }
    }
    function global:__kettle_correlation_arm {
        Set-StrictMode -Off
        $global:__kettle_command_token = ''
        if ($global:__kettle_pending_token -cmatch '^[0-9a-f]{32}$') {
            $global:__kettle_command_token = $global:__kettle_pending_token
        }
        $global:__kettle_pending_token = ''
    }
    function global:__kettle_command_begin {
        Set-StrictMode -Off
        $global:__kettle_active_token = $global:__kettle_command_token
        $global:__kettle_command_token = ''
        $metadata = if ($global:__kettle_active_token) { ';kettle=' + $global:__kettle_active_token } else { '' }
        [Console]::Write([char]27 + ']133;C' + $metadata + [char]7)
    }
    function global:__kettle_correlation_bindings_owned($Handlers) {
        Set-StrictMode -Off
        try {
            if ((Get-PSReadLineOption).EditMode -eq 'Vi') { return $false }
            if ($null -eq $Handlers) {
                $Handlers = Get-PSReadLineKeyHandler -Bound -ErrorAction Stop
            }
            $expected = @{
                'Enter' = 'KettleAcceptLine'
                'Ctrl+x,g' = 'KettleCorrelationBegin'
                'Ctrl+x,h' = 'KettleCorrelationArm'
                'Ctrl+x,i' = 'KettleCorrelationNewline'
                'Ctrl+x,t' = 'KettleCorrelationTab'
            }
            foreach ($digit in '0123456789abcdef'.ToCharArray()) {
                $expected["Ctrl+x,$digit"] = 'KettleCorrelationNibble'
            }
            foreach ($handler in $Handlers) {
                if ($handler.Key -eq 'Ctrl+x') { return $false }
                if ($expected.ContainsKey($handler.Key)) {
                    if ($handler.Function -ne $expected[$handler.Key]) { return $false }
                    [void]$expected.Remove($handler.Key)
                }
            }
            return $expected.Count -eq 0
        } catch {
            return $false
        }
    }

    function global:prompt {
        # Capture status before a dynamically scoped prompt can overwrite it.
        # `$?` first: any statement, Set-StrictMode included, resets it. Strict
        # mode would then refuse an unset LASTEXITCODE.
        $__kettle_succeeded = $?
        Set-StrictMode -Off
        $__kettle_state = @($__kettle_succeeded, $global:LASTEXITCODE)
        $__kettle_ok = $__kettle_state[0]

        # `$?` covers cmdlets; `$LASTEXITCODE` supplies native numeric status.
        $__kettle_code = if ($__kettle_ok) {
            0
        } elseif ($__kettle_state[1]) {
            $__kettle_state[1]
        } else {
            1
        }

        $esc = [char]27
        $bel = [char]7
        __kettle_completion_clear
        # OSC 133: D is the prior exit; A starts this prompt.
        $metadata = if ($global:__kettle_active_token) { ';kettle=' + $global:__kettle_active_token } else { '' }
        [Console]::Write("$esc]133;D;$__kettle_code$metadata$bel")
        $global:__kettle_active_token = ''
        $global:__kettle_command_token = ''
        $global:__kettle_pending_token = ''
        # One handler read serves both checks. A failed read leaves $null, and
        # each helper then reads again and fails closed on its own.
        $__kettle_handlers = $null
        if ($global:__kettle_correlation_enabled -or $global:__kettle_completion_enabled) {
            try {
                $__kettle_handlers = @(Get-PSReadLineKeyHandler -Bound -ErrorAction Stop)
            } catch {
                $__kettle_handlers = $null
            }
        }
        if ($global:__kettle_correlation_enabled -and
            -not (__kettle_correlation_bindings_owned $__kettle_handlers)) {
            $global:__kettle_correlation_enabled = $false
        }
        $capability = if ($global:__kettle_correlation_enabled) { ';kettle=1;shell=powershell' } else { ';kettle=0' }
        [Console]::Write("$esc]133;A$capability$bel")
        $global:LASTEXITCODE = $__kettle_state[1]
        # `$?` is read-only. Ignore restores failure without polluting `$Error`.
        if (-not $__kettle_ok) {
            Write-Error 'kettle: propagating command failure' -ErrorAction Ignore
        }
        try {
            $rendered = & $global:__kettle_original_prompt
        } catch {
            $rendered = $null
        }
        if ($null -eq $rendered) {
            $rendered = "PS $($ExecutionContext.SessionState.Path.CurrentLocation)$('>' * ($NestedPromptLevel + 1)) "
        }
        if ($global:__kettle_completion_enabled -and
            $global:__kettle_completion_session -lt $global:__kettle_completion_counter_max) {
            $global:__kettle_completion_session =
                [uint64]([uint64]$global:__kettle_completion_session + [uint64]1)
            $global:__kettle_completion_request = [uint64]0
            $__kettle_keys = __kettle_completion_key_mask $__kettle_handlers
            [Console]::Write(
                "$esc]777;kettle-completion;4;sync;$global:__kettle_completion_session;$__kettle_keys$bel"
            )
        } else {
            $global:__kettle_completion_enabled = $false
            __kettle_completion_reset_cycle
        }
        # Report only filesystem locations for new-tab/split cwd inheritance.
        # Windows paths use file://HOST/C:/... with encoded segments.
        $loc = $ExecutionContext.SessionState.Path.CurrentLocation
        $hostname = try { [Environment]::MachineName } catch { '' }
        if ($loc.Provider.Name -eq 'FileSystem' -and
            $hostname.Length -le 255 -and
            $hostname -cmatch '\A[A-Za-z0-9][A-Za-z0-9._-]*\z') {
            $segs = $loc.ProviderPath -replace '\\', '/' -split '/'
            $enc = ($segs | ForEach-Object { [uri]::EscapeDataString($_) }) -join '/'
            # Drive paths need a leading slash; UNC paths already have one.
            if (-not $enc.StartsWith('/')) { $enc = "/$enc" }
            [Console]::Write("$esc]7;file://$hostname$enc$bel")
        }
        # Do not let the prompt renderer replace the user's native exit code.
        $global:LASTEXITCODE = $__kettle_state[1]
        # Return B with the prompt so it lands where input begins.
        return "$rendered$esc]133;B$bel"
    }
    $global:__kettle_prompt_installed = $true

    function global:__kettle_completion_field([string]$Value, [int]$Limit) {
        Set-StrictMode -Off
        if ($null -eq $Value) { return '' }
        try {
            # Bound UTF-8 without cutting a surrogate pair or grapheme.
            $starts = [Globalization.StringInfo]::ParseCombiningCharacters($Value)
            $end = 0
            $bytes = 0
            for ($index = 0; $index -lt $starts.Count; $index++) {
                $next = if ($index + 1 -lt $starts.Count) {
                    $starts[$index + 1]
                } else {
                    $Value.Length
                }
                $part = $Value.Substring($starts[$index], $next - $starts[$index])
                $partBytes = [Text.Encoding]::UTF8.GetByteCount($part)
                if ($bytes + $partBytes -gt $Limit) { break }
                $bytes += $partBytes
                $end = $next
            }
            return [uri]::EscapeDataString($Value.Substring(0, $end))
        } catch {
            return ''
        }
    }

    function global:__kettle_completion_begin_generation {
        Set-StrictMode -Off
        if (-not $global:__kettle_completion_enabled -or
            $global:__kettle_completion_generation -ge $global:__kettle_completion_counter_max) {
            $global:__kettle_completion_enabled = $false
            __kettle_completion_reset_cycle
            return $false
        }
        $global:__kettle_completion_generation =
            [uint64]([uint64]$global:__kettle_completion_generation + [uint64]1)
        return $true
    }

    function global:__kettle_completion_hide {
        Set-StrictMode -Off
        if (-not (__kettle_completion_begin_generation)) { return }
        [Console]::Write(
            [char]27 + ']777;kettle-completion;4;clear;' +
            $global:__kettle_completion_session + ';' +
            $global:__kettle_completion_generation + ';' +
            $global:__kettle_completion_request + [char]7
        )
    }

    function global:__kettle_completion_clear {
        Set-StrictMode -Off
        __kettle_completion_reset_cycle
        __kettle_completion_hide
    }

    function global:__kettle_completion_emit($Selected, $Operation = 'show') {
        Set-StrictMode -Off
        $candidates = $global:__kettle_completion_matches
        if ($null -eq $candidates -or $candidates.Count -eq 0) {
            __kettle_completion_clear
            return
        }
        if (-not (__kettle_completion_begin_generation)) { return }
        $count = $candidates.Count
        if ($count -eq 0) {
            __kettle_completion_clear
        } else {
            $offset = 0
            if ($null -ne $Selected) {
                $offset = [Math]::Floor([int]$Selected / 64) * 64
            }
            # Build against the parser's actual wire cap. Per-field limits make
            # 64 rows fit today, but keeping the aggregate check here prevents a
            # later label-width change from silently dropping the whole reply.
            $token = __kettle_completion_field $global:__kettle_completion_token 128
            $prefix = __kettle_completion_field $global:__kettle_completion_prefix 1024
            $pageAttempts = 0
            while ($pageAttempts -lt 2) {
                $pageAttempts++
                $last = [Math]::Min($offset + 63, $count - 1)
                $page = [Collections.Generic.List[string]]::new()
                $bodyLength = 0
                for ($index = $offset; $index -le $last; $index++) {
                    $row = $global:__kettle_completion_rows[$index]
                    if (256 + $token.Length + $prefix.Length +
                        $bodyLength + $row.Length -gt 65000) { break }
                    $page.Add($row)
                    $bodyLength += $row.Length
                }
                if ($null -eq $Selected -or
                    [int]$Selected -lt $offset + $page.Count) {
                    break
                }
                # Keep the selected row visible if a future wider field makes
                # the original 64-row page exceed the wire budget.
                $offset = [int]$Selected
            }
            if ($page.Count -eq 0) {
                __kettle_completion_clear
                return
            }
            if ($null -ne $Selected -and
                [int]$Selected -ge $offset + $page.Count) {
                __kettle_completion_clear
                return
            }
            $body = $page -join ''
            $selectedField = ''
            if ($null -ne $Selected -and
                [int]$Selected -ge 0 -and
                [int]$Selected -lt $count) {
                $selectedField = [string]([int]$Selected - $offset)
            }
            $payload = '777;kettle-completion;4;' + $Operation + ';' +
                $global:__kettle_completion_session + ';' +
                $global:__kettle_completion_generation +
                ';' + $global:__kettle_completion_request +
                ';completion;' + $selectedField + ';powershell;' +
                $token + ';' + $prefix + ';' + $offset + ';' + $count + $body
            [Console]::Write([char]27 + ']' + $payload + [char]7)
        }
    }

    function global:__kettle_completion_capture_result($Result) {
        Set-StrictMode -Off
        $global:__kettle_completion_result = $null
        $global:__kettle_completion_matches = @()
        $global:__kettle_completion_rows = @()
        $global:__kettle_completion_token = $null
        if ($null -eq $Result) { return $true }
        # Keep the indexed collection: `@(...)` would copy every provider
        # result before the 2048-row retained-memory limit can apply.
        $candidates = $Result.CompletionMatches
        $retained = [Collections.Generic.List[object]]::new()
        $rows = [Collections.Generic.List[string]]::new()
        $sourceBytes = 0
        $last = [Math]::Min($candidates.Count, 2048)
        for ($index = 0; $index -lt $last; $index++) {
            $candidate = $candidates[$index]
            $text = [string]$candidate.CompletionText
            $tooltip = [string]$candidate.ToolTip
            # Reject huge provider objects before scanning their UTF-8 bytes.
            if ($text.Length -gt 4096 -or $tooltip.Length -gt 16384) { break }
            $textBytes = [Text.Encoding]::UTF8.GetByteCount($text)
            $tooltipBytes = [Text.Encoding]::UTF8.GetByteCount($tooltip)
            $rowBytes = $textBytes + $tooltipBytes
            if ($textBytes -gt 4096 -or $tooltipBytes -gt 16384 -or
                $rowBytes -gt 16384 -or $sourceBytes + $rowBytes -gt 262144) {
                break
            }
            $label = __kettle_completion_field $text 64
            if ([string]::IsNullOrEmpty($label)) {
                break
            }
            $description = __kettle_completion_field $tooltip 256
            $row = ";$label;$description"
            $retained.Add([pscustomobject]@{
                CompletionText = $text
                ToolTip = $tooltip
                ResultType = $candidate.ResultType
            })
            $rows.Add($row)
            $sourceBytes += $rowBytes
        }
        $global:__kettle_completion_result = [pscustomobject]@{
            ReplacementIndex = [int]$Result.ReplacementIndex
            ReplacementLength = [int]$Result.ReplacementLength
        }
        $global:__kettle_completion_matches = $retained.ToArray()
        $global:__kettle_completion_rows = $rows.ToArray()
        return $true
    }

    function global:__kettle_completion_reset_cycle {
        Set-StrictMode -Off
        $global:__kettle_completion_result = $null
        $global:__kettle_completion_matches = @()
        $global:__kettle_completion_rows = @()
        $global:__kettle_completion_token = $null
        $global:__kettle_completion_prefix = $null
        $global:__kettle_completion_index = -1
        $global:__kettle_completion_replacement_index = 0
        $global:__kettle_completion_replacement_length = 0
        $global:__kettle_completion_last_line = $null
        $global:__kettle_completion_last_cursor = -1
    }

    function global:__kettle_completion_begin_request {
        Set-StrictMode -Off
        if (-not $global:__kettle_completion_enabled -or
            [uint64]$global:__kettle_completion_request -ge $global:__kettle_completion_counter_max) {
            # Never reuse an id; the next prompt resets the session.
            __kettle_completion_reset_cycle
            return $false
        }
        $global:__kettle_completion_request =
            [uint64]([uint64]$global:__kettle_completion_request + [uint64]1)
        return $true
    }

    function global:__kettle_completion_key_mask($Handlers) {
        Set-StrictMode -Off
        try {
            if ($null -eq $Handlers) { $Handlers = Get-PSReadLineKeyHandler -Bound }
            # A loop, not Where-Object pipelines: this runs at every prompt.
            $tab = $null
            $backtab = $null
            foreach ($handler in $Handlers) {
                if ($null -eq $tab -and $handler.Key -eq 'Tab') {
                    $tab = $handler
                } elseif ($null -eq $backtab -and $handler.Key -eq 'Shift+Tab') {
                    $backtab = $handler
                }
                if ($null -ne $tab -and $null -ne $backtab) { break }
            }
            $mask = 0
            if ($null -ne $tab -and $tab.Function -eq 'KettleCompleteNext') { $mask += 1 }
            if ($null -ne $backtab -and $backtab.Function -eq 'KettleCompletePrevious') { $mask += 2 }
            return $mask
        } catch {
            return 0
        }
    }

    # Narrow editor boundary used by production and the portable fixture.
    function global:__kettle_completion_editor_state {
        Set-StrictMode -Off
        $line = $null
        $cursor = 0
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
        return [pscustomobject]@{ Line = $line; Cursor = $cursor }
    }

    function global:__kettle_completion_capture_prefix(
        [string]$Line,
        [int]$Cursor
    ) {
        Set-StrictMode -Off
        if ($null -eq $Line -or $Cursor -lt 0 -or $Cursor -gt $Line.Length) {
            return ''
        }
        $prefix = $Line.Substring(0, $Cursor)
        $lastBreak = [Math]::Max($prefix.LastIndexOf("`n"), $prefix.LastIndexOf("`r"))
        if ($lastBreak -ge 0) {
            $prefix = $prefix.Substring($lastBreak + 1)
        }
        # `__kettle_completion_field` performs grapheme-safe encoding. Reject
        # an implausibly large editor line before it allocates one index per
        # text element merely to produce the protocol's 1 KiB prefix hint.
        if ($prefix.Length -gt 16384) { return '' }
        return $prefix
    }

    function global:__kettle_completion_capture_token(
        [string]$Line,
        [int]$Index,
        [int]$Length
    ) {
        Set-StrictMode -Off
        if ($null -eq $Line -or $Index -lt 0 -or $Length -lt 0 -or
            $Index -gt $Line.Length -or $Length -gt $Line.Length - $Index -or
            $Length -gt 4096) {
            return ''
        }
        # Bound before the wire encoder indexes every grapheme.
        return $Line.Substring($Index, $Length)
    }

    function global:__kettle_completion_expand([string]$Line, [int]$Cursor) {
        Set-StrictMode -Off
        return TabExpansion2 -inputScript $Line -cursorColumn $Cursor
    }

    function global:__kettle_completion_apply_replacement([int]$Index, [int]$Length, [string]$Text) {
        Set-StrictMode -Off
        [Microsoft.PowerShell.PSConsoleReadLine]::Replace($Index, $Length, $Text)
    }

    function global:__kettle_completion_set_cursor([int]$Position) {
        Set-StrictMode -Off
        [Microsoft.PowerShell.PSConsoleReadLine]::SetCursorPosition($Position)
    }

    function global:__kettle_completion_replacement($Match) {
        Set-StrictMode -Off
        $text = [string]$Match.CompletionText
        $cursorAdjustment = 0
        if ([string]$Match.ResultType -eq 'ProviderContainer') {
            $separator = [string][IO.Path]::DirectorySeparatorChar
            if (-not $text.EndsWith($separator)) {
                if ($text.EndsWith($separator + "'") -or
                    $text.EndsWith($separator + '"')) {
                    $cursorAdjustment = -1
                } elseif ($text.EndsWith("'") -or $text.EndsWith('"')) {
                    $text = $text.Substring(0, $text.Length - 1) +
                        $separator + $text.Substring($text.Length - 1)
                    $cursorAdjustment = -1
                } else {
                    $text += $separator
                }
            }
        }
        return @($text, $cursorAdjustment)
    }

    function global:__kettle_completion_cycle([int]$Direction) {
        Set-StrictMode -Off
        if (-not (__kettle_completion_begin_request)) { return $true }
        $editor = __kettle_completion_editor_state
        $line = [string]$editor.Line
        $cursor = [int]$editor.Cursor
        $continues = $null -ne $global:__kettle_completion_result -and
            $line -ceq $global:__kettle_completion_last_line -and
            $cursor -eq $global:__kettle_completion_last_cursor
        if (-not $continues) {
            $global:__kettle_completion_prefix =
                __kettle_completion_capture_prefix $line $cursor
            try {
                $expanded = __kettle_completion_expand $line $cursor
                __kettle_completion_capture_result $expanded | Out-Null
            } catch {
                # Let the handler clear the card without invoking PSReadLine's
                # inline completion UI.
                throw
            }
            $global:__kettle_completion_index = -1
            if ($null -ne $global:__kettle_completion_result) {
                $global:__kettle_completion_replacement_index =
                    [int]$global:__kettle_completion_result.ReplacementIndex
                $global:__kettle_completion_replacement_length =
                    [int]$global:__kettle_completion_result.ReplacementLength
                $tokenIndex = $global:__kettle_completion_replacement_index
                $tokenLength = $global:__kettle_completion_replacement_length
                $global:__kettle_completion_token =
                    __kettle_completion_capture_token $line $tokenIndex $tokenLength
            }
        }

        $result = $global:__kettle_completion_result
        $candidates = $global:__kettle_completion_matches
        if ($null -eq $result -or $candidates.Count -eq 0) {
            __kettle_completion_clear
            return $true
        }
        $operation = if ($continues) { 'update' } else { 'show' }
        if ($global:__kettle_completion_index -lt 0 -and $Direction -lt 0) {
            $global:__kettle_completion_index = $candidates.Count - 1
        } else {
            $global:__kettle_completion_index =
                ($global:__kettle_completion_index + $Direction +
                    $candidates.Count) % $candidates.Count
        }
        $replacement = __kettle_completion_replacement `
            $candidates[$global:__kettle_completion_index]
        __kettle_completion_apply_replacement `
            $global:__kettle_completion_replacement_index `
            $global:__kettle_completion_replacement_length `
            ([string]$replacement[0])
        $global:__kettle_completion_replacement_length =
            ([string]$replacement[0]).Length
        if ([int]$replacement[1] -ne 0) {
            __kettle_completion_set_cursor (
                $global:__kettle_completion_replacement_index +
                $global:__kettle_completion_replacement_length +
                [int]$replacement[1]
            )
        }

        $after = __kettle_completion_editor_state
        $global:__kettle_completion_last_line = [string]$after.Line
        $global:__kettle_completion_last_cursor = [int]$after.Cursor
        __kettle_completion_emit $global:__kettle_completion_index $operation

        # PSReadLine deliberately re-queries a single directory match on the
        # next Tab so completion can continue inside it. Retain a cycle only
        # when there is actually another candidate to visit.
        if ($candidates.Count -eq 1) {
            $global:__kettle_completion_result = $null
        }
        return $true
    }

    function global:__kettle_completion_cycle_next {
        Set-StrictMode -Off
        __kettle_completion_cycle 1
    }

    function global:__kettle_completion_cycle_previous {
        Set-StrictMode -Off
        __kettle_completion_cycle -1
    }

    function global:__kettle_completion_handle_next {
        Set-StrictMode -Off
        try {
            __kettle_completion_cycle_next | Out-Null
        } catch {
            # Never fall back to PSReadLine's inline completion UI.
            __kettle_completion_clear
        }
    }

    function global:__kettle_completion_handle_previous {
        Set-StrictMode -Off
        try {
            __kettle_completion_cycle_previous | Out-Null
        } catch {
            __kettle_completion_clear
        }
    }

    __kettle_completion_reset_cycle

    # Leave custom Enter handlers intact.
    if (Get-Module -ListAvailable PSReadLine) {
        try {
            $enterHandler = Get-PSReadLineKeyHandler -Bound |
                Where-Object { $_.Key -eq 'Enter' } |
                Select-Object -First 1
            if ($null -ne $enterHandler -and $enterHandler.Function -eq 'AcceptLine') {
                Set-PSReadLineKeyHandler -Key Enter -BriefDescription KettleAcceptLine -ScriptBlock {
                    Set-StrictMode -Off
                    __kettle_completion_clear
                    $errors = $null
                    [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$null, [ref]$null, [ref]$errors, [ref]0)
                    if ($true -notin $errors.IncompleteInput) { __kettle_command_begin }
                    [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
                }
                # Preserve every owner binding (and avoid Vi-mode Ctrl+x collisions)
                # before claiming the private chord family.
                $editMode = (Get-PSReadLineOption).EditMode
                $occupied = Get-PSReadLineKeyHandler -Bound | Where-Object {
                    $_.Key -match '^Ctrl\+x(?:,[0-9a-it])?$'
                }
                if ($editMode -ne 'Vi' -and $null -eq $occupied) {
                    Set-PSReadLineKeyHandler -Chord 'Ctrl+x,g' -BriefDescription KettleCorrelationBegin -ScriptBlock { __kettle_correlation_begin }
                    Set-PSReadLineKeyHandler -Chord 'Ctrl+x,h' -BriefDescription KettleCorrelationArm -ScriptBlock { __kettle_correlation_arm }
                    foreach ($digit in '0123456789abcdef'.ToCharArray()) {
                        $handler = { __kettle_correlation_nibble $digit }.GetNewClosure()
                        Set-PSReadLineKeyHandler -Chord "Ctrl+x,$digit" -BriefDescription KettleCorrelationNibble -ScriptBlock $handler
                    }
                    Set-PSReadLineKeyHandler -Chord 'Ctrl+x,i' -BriefDescription KettleCorrelationNewline -ScriptBlock {
                        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("`n")
                    }
                    Set-PSReadLineKeyHandler -Chord 'Ctrl+x,t' -BriefDescription KettleCorrelationTab -ScriptBlock {
                        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("`t")
                    }
                    $global:__kettle_correlation_enabled = $true
                }
            }

            $tabHandler = Get-PSReadLineKeyHandler -Bound |
                Where-Object { $_.Key -eq 'Tab' } |
                Select-Object -First 1
            $backtabHandler = Get-PSReadLineKeyHandler -Bound |
                Where-Object { $_.Key -eq 'Shift+Tab' } |
                Select-Object -First 1
            if ($env:TERM_PROGRAM -eq 'kettle' -and
                $env:KETTLE_COMPLETION_OVERLAY -eq '1' -and
                [string]::IsNullOrEmpty($env:TMUX) -and
                [string]::IsNullOrEmpty($env:STY) -and
                $null -ne $tabHandler -and
                $tabHandler.Function -eq 'TabCompleteNext') {
                Set-PSReadLineKeyHandler -Key Tab -BriefDescription KettleCompleteNext -Description 'Kettle detached completion' -ScriptBlock {
                    Set-StrictMode -Off
                    __kettle_completion_handle_next
                }
                if ($null -ne $backtabHandler -and
                    $backtabHandler.Function -eq 'TabCompletePrevious') {
                    Set-PSReadLineKeyHandler -Chord Shift+Tab -BriefDescription KettleCompletePrevious -Description 'Kettle detached completion' -ScriptBlock {
                        Set-StrictMode -Off
                        __kettle_completion_handle_previous
                    }
                }
            }
        } catch {}
    }
}
}
