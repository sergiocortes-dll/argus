# UI scripts

`argus --script <file> [--out <dir>]` runs a script in a hidden 1200×720 window with default settings, then exits 0 (`SCRIPT ok`) or 1 with the failing line. `scripts/ui.sh` runs them all. Captures go to `--out`, by default `target/ui/<script name>/`.

One command per line; `#` starts a comment line.

| Command | Does |
|---|---|
| `wait <ms>` | Sleeps. |
| `wait-for <text>` | Waits up to 15 s for the text anywhere in the frame. |
| `wait-long <text>` | The same, up to 30 minutes, for real agents. |
| `type <text>` | Types each character as a key press. |
| `key <combo>` | Presses one key with modifiers: `ctrl+shift+t`, `enter`, `alt+left`, `f5`, `plus`. |
| `hold <mods>` | Keeps modifiers down for later mouse steps (`hold ctrl`, `hold none`). |
| `move <x> <y>` | Moves the pointer to physical pixels. |
| `cell <col> <row>` | Moves the pointer to the left half of a cell of the focused pane. |
| `press`, `release`, `click` `[left\|right\|middle]` | Mouse buttons. |
| `click-text <text>` | Clicks what shows the text on a page or a panel: something clickable first, an exact match first. |
| `wheel <lines>` | Scrolls; positive is up. |
| `preedit <text>`, `commit <text>` | IME composition and commit. |
| `resize <w> <h>` | Resizes the surface in physical pixels. |
| `shot <name>` | Saves the frame as `<name>.png`. |
| `dump <name>` | Saves the frame text as `<name>.txt`. |
| `expect <text>`, `expect-not <text>` | The frame text contains, or not, the text. |
| `expect-focused <text>` | The focused pane contains the text. |
| `clipboard <text>`, `expect-clipboard <text>` | Sets or checks the in-memory clipboard. |
| `expect-opened <uri>` | A link with that URI was opened. |
| `wait-blocks <n>` | Waits up to 15 s until the focused pane has `n` finished command blocks (needs shell integration). |
| `type` | `{home}` in the text becomes the script's absolute home (`<out>/home`), and `{cwd}` the folder Argus was started from. |
| `cli <args>` | Runs `argus <args>` (`team`, `repo`, `task`, `worktree`, `git`, `agent`, `runs`) on the script's teams, kept in `<out>/home` and fresh each run. Arguments split on spaces. |
| `fake-provider <name>=<path>...` | Serves a local Bitbucket-shaped API listing those repositories, cloned from the given paths. Without it, script mode points the provider APIs at an unreachable address. Script mode keeps credentials in memory, never in the OS keyring. |
| `fake-comment <text>`, `expect-comment <text>` | Writes a comment of a person on the pull request of the fake provider, or checks that one contains the text. |
| `fake-llm <file.json>` | Replaces the agent's model with scripted replies: a JSON array of `{"text", "calls": [{"name", "input"}], "stop"}`. The tools are real, so `cd` the shell into the script home first; script mode refuses an agent working directory outside it. |

Scripts start in the terminal; `key ctrl+shift+h` opens Home.

`--live` uses your own `~/.argus`, settings and credentials instead of a fresh home, so everything the script does is real. No script in this folder uses it.

Typed commands echo, so wait for output the command line does not contain, e.g. `echo ("argus-" + 2)` and `wait-for argus-2`.
