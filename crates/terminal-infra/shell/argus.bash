if [ -z "$ARGUS_BASH_LOADED" ]; then
    ARGUS_BASH_LOADED=1
    if [ "$ARGUS_BASH_LOGIN" = 1 ]; then
        [ -r /etc/profile ] && . /etc/profile
        for __argus_f in ~/.bash_profile ~/.bash_login ~/.profile; do
            if [ -r "$__argus_f" ]; then . "$__argus_f"; break; fi
        done
        unset __argus_f
    elif [ -r ~/.bashrc ]; then
        . ~/.bashrc
    fi
    __argus_status() {
        __argus_ready=
        printf '\e]133;D;%s\a\e]7;file://%s%s\a' "$1" "${HOSTNAME:-localhost}" "$PWD"
    }
    __argus_wrap() {
        case "$PS1" in
            *'133;A'*) ;;
            *) PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]' ;;
        esac
        __argus_ready=1
    }
    PROMPT_COMMAND='__argus_status "$?"'"${PROMPT_COMMAND:+;$PROMPT_COMMAND}"';__argus_wrap'
    if [ "${BASH_VERSINFO[0]}${BASH_VERSINFO[1]}" -ge 44 ]; then
        PS0='\e]133;C\a'"$PS0"
    elif [ -z "$(trap -p DEBUG)" ]; then
        # macOS ships bash 3.2, which has no PS0.
        __argus_preexec() {
            [ -n "$__argus_ready" ] && [ -z "$COMP_LINE" ] || return 0
            case "$BASH_COMMAND" in __argus_*) return 0 ;; esac
            __argus_ready=
            printf '\e]133;C\a'
        }
        trap '__argus_preexec' DEBUG
    fi
fi
