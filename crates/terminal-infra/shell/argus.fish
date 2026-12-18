if not set -q __argus_loaded
    set -g __argus_loaded 1
    functions -q fish_prompt; and functions -c fish_prompt __argus_user_prompt
    function fish_prompt
        set -l code $status
        printf '\e]133;D;%s\a\e]7;file://%s%s\a\e]133;A\a' $code (hostname) $PWD
        functions -q __argus_user_prompt; and __argus_user_prompt
        printf '\e]133;B\a'
    end
    function __argus_preexec --on-event fish_preexec
        printf '\e]133;C\a'
    end
end
