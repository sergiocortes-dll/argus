## New

**Software factory**

- When a delivery updates a pull request that is already open, Argus adds a comment with what changed.
- If the checks fail, the agent gets their output and up to two attempts to fix the work before the pipeline stops.
- The agent can run your `verify` action while it plans, if the action says `read_only = true`.
- Agents ask less: `cat`, `head`, `tail`, `grep`, tool versions and similar look-only commands run without approval inside the working folder. `deny` rules still win.
- Create tasks and worktrees from the app: `Ctrl+Shift+K`, then "new task".
- On macOS and Linux, closing Argus now stops the agents and scripts it started, as on Windows.

**Terminal**

- Search follows new output, moves out of the way of matches and shows text being composed with an input method. Ctrl+C still stops the running command while you search.
- Emoji and other wide characters stay on their columns.
- PowerShell 7, zsh and fish are now tested with the shell integration, on the systems where they run.

## Fixed

- Command blocks now work with the old bash that macOS ships (3.2).
- Spaces typed in the panels were lost, so an instruction given in the Pipelines panel reached the agent without them.

Existing teams keep their own pipeline files. To get the new texts, delete `pipelines/generic.toml` (or `tekus.toml`) in the team folder, if you have not edited it, and run `argus pipeline init generic` (or `tekus`).

The packages are not signed yet, so Windows and macOS may warn you the first time. `SHA256SUMS.txt` has the checksums.
