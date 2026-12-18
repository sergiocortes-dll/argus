ZDOTDIR="$__argus_user"
[ -r "$ZDOTDIR/.zshrc" ] && . "$ZDOTDIR/.zshrc"
__argus_user="$ZDOTDIR"
__argus_status() { print -n "\e]133;D;$?\a\e]7;file://${HOST}${PWD}\a" }
__argus_wrap() {
    [[ "$PS1" == *'133;A'* ]] || PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
}
__argus_preexec() { print -n "\e]133;C\a" }
precmd_functions=(__argus_status $precmd_functions __argus_wrap)
preexec_functions+=(__argus_preexec)
if [[ -o login ]]; then ZDOTDIR="$__argus_dir"; else ZDOTDIR="$__argus_user"; fi
