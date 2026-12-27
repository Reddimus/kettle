# kettle shell integration (OSC 133) — bash
#
# Source from your ~/.bashrc to enable prompt-mark navigation
# (`Ctrl+Up` / `Ctrl+Down`, or `Cmd+Up` / `Cmd+Down` on macOS, jump between prompt starts in kettle).
# If your prompt already emits OSC 133, Kettle picks it up automatically and
# this snippet is unnecessary.
#
# One-line install:
#
#     kettle --shell-integration bash >> ~/.bashrc
#
# Marks emitted:
#   OSC 133;A   prompt start (used for jump targets)
#   OSC 133;B   end of prompt / input start
#   OSC 133;C   command started executing
#   OSC 133;D;N command finished (exit code N)
#   OSC 7       current working directory (powers new-tab/split cwd
#               inheritance and `open_cwd`; kettle validates the hostname
#               so an ssh session's remote cwd is never adopted locally)

# Percent-encode $PWD byte-by-byte (LC_ALL=C makes ${p:i:1} a BYTE, so
# multi-byte UTF-8 path characters encode as their UTF-8 byte sequence).
__kettle_osc7() {
  local LC_ALL=C p="$PWD" out='' i ch byte
  for (( i = 0; i < ${#p}; i++ )); do
    ch="${p:i:1}"
    case "$ch" in
      [A-Za-z0-9/:_.~-]) out+="$ch" ;;
      *)
        printf -v byte '%d' "'$ch"
        printf -v ch '%%%02X' "$(( byte & 0xFF ))"
        out+="$ch"
        ;;
    esac
  done
  printf '\033]7;file://%s%s\007' "${HOSTNAME:-localhost}" "$out"
}

__kettle_completion_encode() {
  local LC_ALL=C
  local p="$1" out='' i=0 j ch byte need valid len=${#1} limit=$2
  while (( i < len && i < limit )); do
    ch="${p:i:1}"
    printf -v byte '%d' "'$ch"
    byte=$(( byte & 0xFF ))
    if (( byte < 0x80 )); then
      need=1
    elif (( byte >= 0xC2 && byte <= 0xDF )); then
      need=2
    elif (( byte >= 0xE0 && byte <= 0xEF )); then
      need=3
    elif (( byte >= 0xF0 && byte <= 0xF4 )); then
      need=4
    else
      break
    fi
    (( i + need <= len && i + need <= limit )) || break
    valid=1
    for (( j = 1; j < need; j++ )); do
      ch="${p:i+j:1}"
      printf -v byte '%d' "'$ch"
      byte=$(( byte & 0xFF ))
      (( byte >= 0x80 && byte <= 0xBF )) || valid=0
    done
    (( valid )) || break
    for (( j = 0; j < need; j++ )); do
      ch="${p:i+j:1}"
      printf -v byte '%d' "'$ch"
      byte=$(( byte & 0xFF ))
      case "$ch" in
        [A-Za-z0-9_.~-]) out+="$ch" ;;
        *)
          printf -v ch '%%%02X' "$byte"
          out+="$ch"
          ;;
      esac
    done
    (( i += need ))
  done
  if [[ -n "${3-}" ]]; then
    printf -v "$3" '%s' "$out"
  else
    printf '%s' "$out"
  fi
}

# Cooperative bridge for Bash completion frameworks. Call with
#   kettle_completion_show KIND SOURCE SELECTED LABEL DESCRIPTION [...]
# where SELECTED is empty or a zero-based row. Kettle presents the list but
# never inserts or executes it.
kettle_completion_show() {
  local LC_ALL=C kind="${1:-completion}" source="${2:-bash}" selected="${3-}"
  shift 3 || return
  local payload body='' label description addition emitted_selected=''
  local count=0 input_index=0
  case "$kind" in
    completion|prediction) ;;
    *) kind=completion ;;
  esac
  if [[ ! "$selected" =~ ^[0-9][0-9]?$ ]] || (( 10#$selected >= 64 )); then
    selected=''
  fi
  __kettle_completion_generation=$(( ${__kettle_completion_generation:-0} + 1 ))
  __kettle_completion_encode "$source" 64 source
  while (( $# >= 2 && count < 64 )); do
    __kettle_completion_encode "$1" 64 label
    __kettle_completion_encode "$2" 256 description
    shift 2
    (( ++input_index ))
    [[ -n "$label" ]] || continue
    addition=";$label;$description"
    (( 128 + ${#source} + ${#body} + ${#addition} <= 30000 )) || break
    body+="$addition"
    if [[ -n "$selected" ]] && (( 10#$selected == input_index - 1 )); then
      emitted_selected=$count
    fi
    (( ++count ))
  done
  if (( count == 0 )); then
    kettle_completion_clear
  else
    payload="777;kettle-completion;1;show;$__kettle_completion_generation;$kind;$emitted_selected;$source$body"
    printf '\033]%s\007' "$payload"
  fi
}

kettle_completion_clear() {
  __kettle_completion_generation=$(( ${__kettle_completion_generation:-0} + 1 ))
  printf '\033]777;kettle-completion;1;clear;%s\007' "$__kettle_completion_generation"
}
# The editor consumes metadata separately from the original command buffer.
__kettle_correlation_arm() {
  local __kettle_status=$? LC_ALL=C __kettle_candidate=''
  if IFS= read -r -s -n32 -t1 __kettle_candidate &&
      [[ ${#__kettle_candidate} == 32 && $__kettle_candidate != *[!0-9a-f]* ]]; then
    __kettle_command_token=$__kettle_candidate
  else
    __kettle_command_token=''
  fi
  return "$__kettle_status"
}
# Readline prints every binding line starting with a quote or `#`, so the
# marker line cannot be one.
__kettle_correlation_inventory() {
  bind -m emacs-standard -p; bind -m emacs-standard -s
  printf '@@X\n'
  bind -m emacs-standard -X
}
__kettle_correlation_install() {
  local __kettle_map=emacs-standard __kettle_bindings __kettle_binding __kettle_keys __kettle_handlers
  [[ $- == *i* ]] || return 1
  [[ -o emacs && ! -o vi ]] || return 1
  # Older Readline cannot enumerate bind -x handlers without replacing them.
  bind -X >/dev/null 2>&1 || return 1
  # This runs at every prompt. A keymap still identical to the one our last
  # install left holds our binding and no owner key in its family.
  __kettle_bindings=$(__kettle_correlation_inventory)
  if [[ -n $__kettle_correlation_snapshot && $__kettle_bindings == "$__kettle_correlation_snapshot" ]]; then
    return 0
  fi
  # Split outside double quotes, where $'...' needs no extquote.
  __kettle_keys=${__kettle_bindings%%$'\n'@@X*}
  __kettle_handlers=${__kettle_bindings#*$'\n'@@X}
  # Macros can have the same text as our callback. Only bind -X proves
  # that the entry invokes shell code, rather than inserting owner text.
  while IFS= read -r __kettle_binding; do
    case "$__kettle_binding" in
      '"\C-x"'*|'"\C-x\C-k'*) return 1 ;;
    esac
  done <<< "$__kettle_keys"
  while IFS= read -r __kettle_binding; do
    case "$__kettle_binding" in
      '"\C-x\C-k" "__kettle_correlation_arm"'|'"\C-x\C-k": "__kettle_correlation_arm"') ;;
      '"\C-x"'*|'"\C-x\C-k'*) return 1 ;;
    esac
  done <<< "$__kettle_handlers"
  bind -m "$__kettle_map" -x '"\C-x\C-k":__kettle_correlation_arm' || return
  __kettle_correlation_snapshot=$(__kettle_correlation_inventory)
}
: "${__kettle_command_token=}"
: "${__kettle_active_token=}"
: "${__kettle_correlation_enabled=0}"
: "${__kettle_correlation_snapshot=}"
if [[ -z ${__kettle_shell_integration_installed-} ]]; then
  if __kettle_correlation_install 2>/dev/null; then __kettle_correlation_enabled=1; fi
fi
__kettle_command_begin() {
  __kettle_active_token=${__kettle_command_token-}
  __kettle_command_token=''
  if [[ -n $__kettle_active_token ]]; then
    printf '\033]133;C;kettle=%s\007' "$__kettle_active_token"
  else
    printf '\033]133;C\007'
  fi
}
# Capture the command's status FIRST, and hand it back on the way out.
#
# kettle runs first in PROMPT_COMMAND so its own `$?` read is the real one.
# Returning the saved status keeps this hook transparent. Otherwise every later
# segment sees `$?` as 0 from the last `printf`, and a prompt that colours by
# exit status or appends `[$?]` reports success after a failing command.
__kettle_pc() {
  local __kettle_status=$?
  __kettle_command_ready=0
  __kettle_command_token=''
  __kettle_correlation_enabled=0
  if __kettle_correlation_install 2>/dev/null; then __kettle_correlation_enabled=1; fi
  kettle_completion_clear
  if [[ -n ${__kettle_active_token-} ]]; then
    printf '\033]133;D;%s;kettle=%s\007' "$__kettle_status" "$__kettle_active_token"
    __kettle_active_token=''
  else
    printf '\033]133;D;%s\007' "$__kettle_status"
  fi
  if [[ $__kettle_correlation_enabled == 1 ]]; then
    printf '\033]133;A;kettle=1;shell=bash\007'
  else
    printf '\033]133;A;kettle=0\007'
  fi
  __kettle_osc7
  return "$__kettle_status"
}
__kettle_prompt_ready() {
  local IFS=$'\n'
  # Join array hooks like the scalar form. A later filter or erasedups
  # can still remove a command that history -a would leave on disk.
  if [[ ${TERM_PROGRAM-} == kettle && ${KETTLE_BASH_HISTORY-prompt} == prompt &&
        "${PROMPT_COMMAND[*]-}" == *$'\n__kettle_prompt_ready' &&
        :${HISTCONTROL-}: != *:erasedups:* &&
        -o history && -n ${HISTFILE-} && ${HISTFILESIZE-} != 0 &&
        ( ! -e $HISTFILE || -f $HISTFILE ) ]] && builtin shopt -q histappend; then
    builtin history -a 2>/dev/null || :
  fi
  __kettle_command_ready=1
  return "${__kettle_prompt_status:-0}"
}
__kettle_restore_status() {
  return "$1"
}
__kettle_chain_debug() {
  local previous=$1
  if [[ -n $previous ]]; then
    previous=${previous#"trap -- '"}
    previous=${previous%"' DEBUG"}
    previous=${previous//"'\''"/"'"}
    # Keep failing status and last argument ($_) visible to the user trap
    # without triggering errexit.
    __kettle_debug_body='__kettle_debug_status=$? __kettle_debug_last=$_'$'\n'"$__kettle_debug_body"'
__kettle_restore_status "$__kettle_debug_status" "$__kettle_debug_last" && : "$__kettle_debug_last"
'"$previous"
  fi
}
# bash 5.1 allows PROMPT_COMMAND to be an ARRAY. The string form below works on
# one only by accident. It replaces only element 0, so later elements still
# run, but it folds the user's first element into a compound string. Prepending
# to the array keeps every element intact, and each still runs exactly once.
#
# `declare -p` is checked rather than `${PROMPT_COMMAND@a}` because that
# transformation is itself 5.1-only and is a parse error on the bash 5.0 Ubuntu
# 20.04 ships and the 3.2 macOS ships. Converting a scalar to an array would be
# worse than doing nothing, since bash below 5.1 ignores an array-valued
# PROMPT_COMMAND entirely.
# shellcheck disable=SC2128,SC2178 # The fallback arm is specifically scalar.
if [[ -z ${__kettle_shell_integration_installed-} ]]; then
  __kettle_shell_integration_installed=1
  PS1="${PS1-}"'\[\033]133;B\007\]'
  __kettle_command_ready=0
  # Readline sets READLINE_LINE only while a `bind -x` widget (fzf, Atuin)
  # runs at the prompt; that is not the typed command. Bash 3.2 sets none.
  # Bash also exports it then, so a shell started from a widget (a file
  # manager's subshell) inherits one and would mark no command at all. No
  # widget is running while this file is sourced: drop an inherited one,
  # which is always a plain exported variable. A nameref, a readonly or a
  # function of the name is the user's own and stays.
  case "$(declare -p READLINE_LINE 2>/dev/null)" in
    "declare -x READLINE_LINE="*) unset -v READLINE_LINE ;;
  esac
  # Without functrace both source and functions hide the caller's DEBUG trap.
  # Install at the first top-level prompt while __kettle_pc has disarmed marks.
  __kettle_prompt_tail='__kettle_prompt_status=$?'
  if [[ -n ${bash_preexec_imported-} ]]; then
    preexec_functions+=(__kettle_command_begin)
  else
    __kettle_debug_body='if [[ ${__kettle_command_ready:-0} == 1 && -z ${READLINE_LINE+x} &&
      $BASH_COMMAND != __kettle_pc && ${FUNCNAME[0]-} != __kettle_pc &&
      $BASH_COMMAND != __kettle_prompt_ready && ${FUNCNAME[0]-} != __kettle_prompt_ready &&
      $BASH_COMMAND != __kettle_correlation_arm && ${FUNCNAME[0]-} != __kettle_correlation_arm ]]; then
    __kettle_command_ready=0
    __kettle_command_begin
  fi'
    __kettle_prompt_tail+='
if [[ -n ${__kettle_debug_body-} ]]; then
  __kettle_chain_debug "$(trap -p DEBUG)"
  trap -- "$__kettle_debug_body" DEBUG
  unset -v __kettle_debug_body
fi'
  fi
  case "$(declare -p PROMPT_COMMAND 2>/dev/null)" in
    "declare -a"*) PROMPT_COMMAND=(__kettle_pc "${PROMPT_COMMAND[@]}" "$__kettle_prompt_tail" __kettle_prompt_ready) ;;
    *) PROMPT_COMMAND="__kettle_pc${PROMPT_COMMAND:+; $PROMPT_COMMAND}"$'\n'"$__kettle_prompt_tail"$'\n__kettle_prompt_ready' ;;
  esac
  unset -v __kettle_prompt_tail
fi
