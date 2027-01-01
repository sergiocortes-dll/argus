# Argus

A GPU-rendered terminal that doubles as a software factory: you plan and give one instruction, AI agents do the work, and you approve the result. Written in Rust for Windows, macOS and Linux.

- **You plan and approve.** A pipeline stops at gates, by default at the plan and again before anything is pushed.
- **Agents do the work, in isolation.** Each task has its own git worktree, and the team's policy decides what an agent may read, write or run.
- **Scripts do what does not need an agent.** Checks, commits, pushes and pull requests are actions, not prompts.
- **Everything is recorded.** Each run keeps its messages, tool calls, approvals and output, live or later.
- **Bring your own agent.** Claude Code, the Anthropic API, OpenAI-compatible servers such as Ollama, or any command that reads a prompt and prints a reply.

Argus opens on **Home**: what waits for your approval, what is in progress and what finished lately. The sidebar has the rest, each on its own page:

| Page | What it shows |
|---|---|
| Work | Open tasks, their worktrees and the team's repositories |
| Pipelines | The stages of each pipeline, every run and the team's actions |
| Agents | Who does each stage and what each run cost |
| Docs | The rules, pipelines and guides of the team and its repositories |
| Terminal | Tabs, splits, search, clickable links and command blocks, for daily use |

> Argus is young (v0.3). It is developed and tested on Windows; the macOS and Linux packages are built and tested in CI, with real shells, but have not been tried by hand.

## Install

Download a package from the [latest release](https://github.com/sergiocortes-dll/argus/releases/latest):

| System | File |
|---|---|
| Windows, your user only | `argus_<version>_x64-setup.exe` |
| Windows, all users | `argus_<version>_x64_en-US.msi` |
| macOS, Apple silicon | `Argus_<version>_aarch64.dmg` |
| Debian, Ubuntu | `argus_<version>_amd64.deb` |

The packages are not signed yet, so Windows and macOS may warn you the first time. `SHA256SUMS.txt` in the release has the checksums.

To build from source you need stable Rust: `cargo build --release`. The binary is `target/release/argus`.

## Your first pipeline

You need [git](https://git-scm.com), a GitHub repository you can push to, and an agent. This example uses [Claude Code](https://code.claude.com), already installed and signed in. Agents use your own account and its limits.

1. Choose the agent in `~/.argus/config.toml` (on Windows, `%USERPROFILE%\.argus\config.toml`):

   ```toml
   [agent]
   profile = "cc"

   [agent.profiles.cc]
   provider = "claude-code"
   ```

2. Create a team, sign in to GitHub and add the repository:

   ```sh
   argus team new demo
   argus git login
   argus repo add https://github.com/you/your-repo.git --name your-repo
   ```

3. Open a task and give it a worktree:

   ```sh
   argus task new T-1 "Add a health endpoint" --type feat
   argus worktree new T-1 your-repo
   ```

   In the app: **Work → New task**.

4. Start the pipeline:

   ```sh
   argus pipeline init generic
   argus pipeline start generic workdir=T-1 -- "Add a /health endpoint that returns 200"
   ```

   To work from an issue, replace the instruction with `--issue your-repo#12`.

5. It stops when the plan is ready. Read it, then approve it or send it back:

   ```sh
   argus pipeline status <run>
   argus pipeline approve <run>
   argus pipeline reject <run> "Cover the error case too"
   ```

6. The agent implements and reviews the change, and the pipeline stops again. Approving this gate commits, pushes and opens the pull request. Argus never force-pushes.

7. If the pull request gets review comments, `argus pipeline review <run>` sends them back to the agent. After you approve, it updates the same pull request, comments on it with what changed and replies to each comment.

If a stage fails, fix the cause and run `argus pipeline retry <run>`: it continues from that stage and keeps the finished work. Argus checks the git sign-in before it starts, so an expired one stops the run before any agent works.

Everything after step 2 can be done in the app. **New work** opens a form for the instruction, as long as you need. The page of a run shows its stages, the plan, the changes, the output of the checks and the screenshots, next to the buttons to approve, send back with comments or try again. **Watch it work** shows the agent live, even when the run was started from another terminal. `argus --help` lists every command.

An action can leave screenshots for the run's page: give it `{evidence}`, the folder of the run, as an input and save `.png` files there. PNG files among the changes are shown too.

## Make it yours

Each team is a folder of plain files:

| Path in the team folder | What it holds |
|---|---|
| `rules/` | Instructions every agent gets |
| `actions/` | Your scripts, each with a small `.toml` describing its inputs |
| `docs/` | The documents of each piece of work, and your own |
| `checks/` | How to check each repository, in `.toml` |
| `pipelines/` | Stages, gates and prompts, in `.toml` |
| `agents/` | The employees of the team, beside the ones Argus brings |
| `runs/` | The record of every run |

Tell Argus how to check a repository and it checks the work of the agents before you see it: the code, the tests and, for a web app, journeys followed in a real browser, with pictures from before and after the change. Start with `argus check init <repo>`; [Checks](docs/checks.md) explains the rest. A failure goes back to the agent, which gets two attempts to fix it before the pipeline stops. A team action named `verify` that runs your tests works too.

A lead chooses who does the work: one implementer plans and builds it, and two reviewers who do not see each other's report look at the result. Large work starts with a tasker, who asks you what is missing and splits it among repositories. You approve every new employee. See [The team](docs/team.md).

After the delivery, Argus watches the pull request: the team fixes and answers its comments and failed checks, and you are told when it is ready to merge. See [Pull requests](docs/pull-requests.md).

Every piece of work leaves its spec, plan, tasks, decisions and result in `docs/`, joined to its commits, pull request and files. You follow that route in the app, and agents search it before they plan: see [Documents](docs/documents.md).

The settings, with their defaults, are in [`config.example.toml`](config.example.toml).

## Shortcuts

Defaults on Windows and Linux. On macOS most use `Cmd` instead of `Ctrl+Shift`. All of them can be changed in the config file.

| Keys | Action |
|---|---|
| `Ctrl+Shift+H`, `Ctrl+Shift+B` | Switch between Home and the terminal, show or hide the sidebar |
| `Tab`, `Enter`, `Esc`, `1`…`6` | On a page: move, open, go back, go to a section |
| `Ctrl+Enter` | Send a form |
| `Ctrl+Shift+T`, `Ctrl+Shift+W` | New tab, close pane |
| `Ctrl+Tab`, `Ctrl+1`…`9` | Next tab, go to a tab |
| `Ctrl+Shift+D`, `Ctrl+Shift+E` | Split right, split down |
| `Alt+arrows` | Move between panes |
| `Ctrl+Shift+C`, `Ctrl+Shift+V` | Copy, paste |
| `Ctrl+Shift+F` | Search |
| `Ctrl+Shift+Up`, `Ctrl+Shift+Down` | Select a command block |
| `Ctrl+Space` | Agent |
| `Ctrl+Shift+P`, `Ctrl+Shift+R`, `Ctrl+Shift+A` | Pipelines, runs, actions |
| `Ctrl+Shift+O`, `Ctrl+Shift+K` | Teams, tasks and worktrees |

## Security

- Git tokens and API keys stay in the operating system's credential store, never in the team folder.
- Agents run on your machine with your user's permissions. The team policy limits them, but it is not a sandbox: read the plan and the changes before you approve. Commands that only look at the working folder (`git status`, `git diff`, `ls`, `cat`, `grep`…) run without asking, unless a `deny` rule matches.

## Development

[`PLAN.md`](PLAN.md) has the design and the roadmap; [`CLAUDE.md`](CLAUDE.md) has the working notes. `cargo test --workspace` runs the tests, `scripts/ui.sh` the interface scripts and `scripts/bench.sh` the startup and memory budgets.

## License

[MIT](LICENSE)
