# Private PTY smoke tests only. Install in the fixture HOME, never in the user's shell.
export HISTFILE=/dev/null
set -o history
unset HISTCONTROL HISTIGNORE HISTTIMEFORMAT
__canvas_running=0
__canvas_ready=0
__canvas_sequence=0
canvas_sample() {
    printf '\033[38;2;241;88;200mCANVAS ANCHOR %02d  continuous native transcript\033[0m\n' "$1"
}
__canvas_start() {
    [[ $__canvas_ready == 1 && $BASH_COMMAND != __canvas_prompt ]] || return
    __canvas_ready=0
    __canvas_running=1
    ((__canvas_sequence++)) || :
    local command encoded='' ch i LC_ALL=C
    command=$(builtin history 1)
    command=${command#*[0-9]  }
    for ((i=0; i<${#command}; i++)); do
        ch=${command:i:1}
        case $ch in
            [a-zA-Z0-9._~-]) encoded+=$ch ;;
            *) printf -v encoded '%s%%%02X' "$encoded" "'$ch" ;;
        esac
    done
    printf '\e]133;C;id=canvas-%s;cmdline_url=%s\a' "$__canvas_sequence" "$encoded"
}
__canvas_prompt() {
    local status=$?
    if [[ $__canvas_running == 1 ]]; then
        printf '\e]133;D;%s;id=canvas-%s\a' "$status" "$__canvas_sequence"
    fi
    __canvas_running=0
    printf '\e]133;A\a'
    __canvas_ready=1
    printf '%s\n' "$__canvas_sequence" > "$CANVAS_PROBE_READY"
}
PROMPT_COMMAND=__canvas_prompt
PS0=''
PS1='canvas> \[\e]133;B\a\]'
trap '__canvas_start' DEBUG
