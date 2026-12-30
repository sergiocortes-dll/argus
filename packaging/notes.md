## New

- Watch a running pipeline live from the Pipelines panel.
- Retry a pipeline from the stage that stopped, with `argus pipeline retry <run>` or from the panel. This includes runs cut short because Argus was closed.
- The GitHub sign-in is checked before any agent works, and sign-ins that expire renew by themselves.
- Pull requests carry only the title, the agent's summary and the result of the checks, plus a link to the issue they came from.
- Agents can look around (`git status`, `git diff`, `ls`…) without asking.
- `argus --help` and `argus --version`.

## Fixed

- **Security:** a command on a second line could run without approval when the team allowed the first one (`allow_commands`). Update if your team uses that setting.
- Read-only stages are now read-only for every tool of the agent.
- Two windows can no longer work on the same pipeline run.
- On Windows, closing Argus stops the agents and scripts it started.
- Argus opened from a Warp terminal starts about 200 ms faster.

Existing teams keep their own pipeline files. To get the new texts, delete `pipelines/generic.toml` (or `tekus.toml`) in the team folder, if you have not edited it, and run `argus pipeline init generic` (or `tekus`).

The packages are not signed yet, so Windows and macOS may warn you the first time. `SHA256SUMS.txt` has the checksums.
