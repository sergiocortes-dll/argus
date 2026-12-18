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
        printf '\e]133;D;%s\a\e]7;file://%s%s\a' "$1" "${HOSTNAME:-localhost}" "$PWD"
    }
    __argus_wrap() {
        case "$PS1" in
            *'133;A'*) ;;
            *) PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]' ;;
        esac
    }
    PROMPT_COMMAND='__argus_status "$?"'"${PROMPT_COMMAND:+;$PROMPT_COMMAND}"';__argus_wrap'
    PS0='\e]133;C\a'"$PS0"
fi
