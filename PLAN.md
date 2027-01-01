# Argus — plan

Agentic, team-oriented terminal written in Rust. Cross-platform (Windows, Linux, macOS), GPU-rendered with `winit` + `wgpu`, multi-provider LLM agent, designed with DDD + hexagonal architecture.

## 1. Goals

- **Main goal: a software factory**, for Tekus and for any developer who wants to start or run a business. You plan and send one instruction; agents do the rest, autonomous but traceable, with good practices and with scripts for the deterministic steps; you validate the result.
- Replace Warp as the daily terminal.
- Idle memory < 150 MB with 3 tabs open; startup < 300 ms.
- Work is organized by **teams** (e.g. `tekus`, `personal`): each team has its own git provider, repositories, worktrees, tasks, rules, secrets and specials.
- The agent works inside a team, reads its rules, and never runs or writes anything without permission unless the team's allowlist says so.

## 2. Ubiquitous language

| Term | Meaning |
|---|---|
| **Team** | A workspace: root folder, git connection, repositories, rules, vault, specials, agent settings. |
| **GitConnection** | Provider type (GitHub, Bitbucket, GitLab, Azure DevOps) + credential reference for a team. |
| **Repository** | A remote repo added to a team. Has a read-only base clone in `repositories/`. |
| **Worktree** | A working copy of a repository on a branch, tied to a task. The only place code is written. |
| **Task** | Unit of work (e.g. `TSK-4675`) grouping worktrees, notes and status. |
| **Rules** | Team instructions the agent always loads (`rules/`, `ARGUS.md`). |
| **Vault** | Team secrets. Values live in the OS keyring; the team only stores references. Agent has no access by default. |
| **Specials** | Files that fit no other category but are needed: test fixtures, binaries, scratch data. |
| **Session** | A live shell (tab/pane) bound to a team and a working directory. |
| **Block** | One command with its output, exit code, duration and cwd. |
| **Conversation** | A thread with the agent inside a team, including tool calls and permission decisions. |

## 3. On-disk layout

```
~/.argus/
├─ config.toml              # global: font, theme, keybindings, default LLM profile
├─ teams.toml               # registry: team name -> root path (default ~/.argus/teams/<name>)
└─ teams/
   └─ <team>/
      ├─ team.toml          # git connection, worktree template, agent policy
      ├─ ARGUS.md           # team entry point for the agent
      ├─ rules/
      ├─ repositories/<repo>/          # base clones, read-only
      ├─ worktrees/...                 # per team template
      ├─ tasks/...
      ├─ secrets/                      # references only
      ├─ specials/
      └─ conversations/                # agent history (JSONL)
```

A team root can live elsewhere (e.g. another drive) by changing its path in `teams.toml`.

Example `team.toml`:

```toml
name = "tekus"

[git]
provider = "bitbucket"
workspace = "<workspace>"
credential = "keyring:argus/tekus/bitbucket"
base_branch_default = "develop"

[layout]
worktree = "worktrees/sprint-{sprint}/{repo}/{type}-{task}-{slug}"

[agent]
profile = "anthropic-opus"
rules = ["ARGUS.md", "rules/**/*.md"]
read_only = ["repositories/**"]
deny = ["secrets/**"]
allow_commands = ["git status", "git diff*", "cargo check*"]
```

## 4. Bounded contexts

| Context | Kind | Key aggregates / entities | Responsibility |
|---|---|---|---|
| **Teams** | Core | `Team` (root), `Repository`, `Worktree`, `Task` | Create/import teams, add repositories, create/remove worktrees, enforce invariants (no writes in `repositories/`, one worktree per (task, repo), worktree path follows template). |
| **Agent** | Core | `Conversation` (root), `ToolCall`, `PermissionPolicy` | Agent loop, tools, permission decisions derived from the team policy. |
| **Terminal** | Supporting | `Session` (root), `Block` | Shell lifecycle, blocks, history. |
| **SourceControl** | Supporting (ACL) | `GitConnection`, `RemoteRepository` | Translate provider APIs into one model; ports to list/clone repos and manage worktrees. |
| **Llm** | Generic (ACL) | `ModelProfile` | `LlmProvider` port; Anthropic and OpenAI-compatible adapters. |
| **Secrets** | Generic | `SecretRef` | `SecretStore` port; OS keyring adapter. |

Contexts talk through **domain events**, never by calling each other's internals:
`TeamCreated`, `RepositoryAdded`, `WorktreeCreated`, `CommandFinished`, `ToolCallRequested`, `ToolCallApproved`, `ToolCallDenied`.

Rendering and VT emulation are infrastructure, not domain: plain, fast code with no aggregates.

## 5. Workspace structure

```
argus/
├─ crates/
│  ├─ shared-kernel/          # ids (TeamId, RepoId, TaskId), event base, common errors
│  ├─ teams-domain/           # no I/O, no async
│  ├─ teams-application/      # use cases + ports
│  ├─ teams-infra/            # TOML persistence, git CLI adapter
│  ├─ agent-domain/
│  ├─ agent-application/
│  ├─ agent-infra/            # real tools (fs, pty), JSONL persistence
│  ├─ terminal-domain/
│  ├─ terminal-infra/         # portable-pty, alacritty_terminal, OSC 133
│  ├─ source-control/         # GitProvider port + github/bitbucket adapters
│  ├─ llm/                    # LlmProvider port + anthropic/openai_compat adapters
│  ├─ secrets/                # SecretStore port + keyring adapter
│  ├─ render/                 # wgpu + glyphon: rects, text, cursor, glyph atlas
│  ├─ ui/                     # layout: tabs, splits, team switcher, agent panel
│  └─ app/                    # composition root, winit event loop
├─ shell-integration/         # argus.ps1, argus.bash, argus.zsh, argus.fish
└─ .github/workflows/         # CI matrix: windows, ubuntu, macos
```

Hard rule: `*-domain` crates depend only on `shared-kernel` and pure crates (`thiserror`, `serde` derive at most). No `tokio`, `wgpu`, `reqwest` or filesystem.

Threading: `winit` event loop on the main thread; PTYs and the agent on a background `tokio` runtime; everything reaches the UI as an `AppEvent` through `EventLoopProxy`.

## 6. Key technical choices

| Area | Choice |
|---|---|
| Window / GPU | `winit` + `wgpu` |
| Text | `glyphon` (`cosmic-text`): shaping, font fallback, glyph atlas |
| PTY | `portable-pty` (ConPTY on Windows) |
| VT emulation | `alacritty_terminal` |
| Command blocks | OSC 133 shell integration (+ OSC 7 for cwd) |
| Git operations | `git` CLI through an adapter (respects user credential helpers and config) |
| Git provider APIs | `reqwest`; Bitbucket Cloud and GitHub first, GitLab and Azure DevOps later |
| Secrets | `keyring` (Credential Manager / Keychain / Secret Service) |
| Config | `serde` + `toml`, hot reload with `notify`, paths with `directories` |
| LLM | Own `LlmProvider` trait; adapters: Anthropic Messages API (default `claude-opus-5-5`) and OpenAI-compatible Chat Completions (Ollama, LM Studio, OpenRouter, OpenAI) |
| Clipboard | `arboard` |

## 7. Phases and backlog

### Phase 0 — Spike (validate the stack)
- F0-1 Cargo workspace, CI matrix (fmt, clippy, test) on 3 OSes.
- F0-2 `winit` window + `wgpu` surface, clear color, resize.
- F0-3 `glyphon` monospace text grid with configurable font.
- F0-4 `portable-pty`: spawn the OS default shell, reader thread -> `EventLoopProxy`.
- F0-5 PTY -> `alacritty_terminal::Term` -> cell rendering (fg/bg, bold, cursor).
- F0-6 Keyboard -> VT sequences; PTY resize follows the window.
- F0-7 Baseline RAM and startup measurements on 3 OSes.

Exit: `vim`, `htop` and `claude` run correctly on 3 OSes.

### Phase 1 — Usable terminal
- F1-1 Damage tracking and frame pacing (no idle CPU).
- F1-2 Scrollback, mouse selection (char/word/line).
- F1-3 Clipboard, bracketed paste.
- F1-4 Tabs and splits (layout tree).
- F1-5 `~/.argus/config.toml`: font, theme, shell, keybindings, hot reload.
- F1-6 Scrollback search.
- F1-7 IME, DPI scaling, monitor changes.
- F1-8 Hyperlinks (OSC 8 + URL detection).

### Phase 2 — Teams (local)
- F2-1 `teams-domain` with TDD: `Team`, `Repository`, `Worktree`, `Task`, invariants, events.
- F2-2 `teams.toml` registry and `team.toml` persistence.
- F2-3 Use cases: `CreateTeam` (scaffolds the layout), `ListTeams`, `SwitchTeam`.
- F2-4 Team switcher in the UI; new sessions open at the team root; active team shown in the status bar.

### Phase 3 — Repositories and worktrees
- F3-1 Git CLI adapter (clone, fetch, worktree add/remove/list).
- F3-2 `AddRepository` by URL -> base clone in `repositories/`, marked read-only.
- F3-3 `CreateWorktree` / `RemoveWorktree` following the team template.
- F3-4 Tasks and worktrees view; open a worktree in a new tab.

### Phase 4 — Git providers
- F4-1 `GitProvider` port: `list_repositories(filter)`, `default_branch`, `clone_url`.
- F4-2 Bitbucket Cloud adapter (API token).
- F4-3 GitHub adapter (token; OAuth device flow later).
- F4-4 Credentials in keyring per team.
- F4-5 UI: connect provider -> searchable remote repo list -> select -> clone.

### Phase 5 — Blocks
- F5-1 OSC 133 scripts for pwsh, bash, zsh, fish; auto-injected on spawn.
- F5-2 `Block` model: command, output range, exit code, duration, cwd.
- F5-3 Block UI: separators, error marker, jump between blocks, copy command/output.
- F5-4 Graceful fallback without shell integration.

### Phase 6 — Agent v1
- F6-1 `llm`: internal types (`Message`, `ContentBlock`, `ToolCall`, `ToolResult`, `StreamEvent`) + `LlmProvider::stream`.
- F6-2 Anthropic adapter: SSE, tool use, effort, prompt caching, refusal / max_tokens handling.
- F6-3 OpenAI-compatible adapter: SSE, `tool_calls`; tested against Ollama.
- F6-4 Agent loop: parallel tool calls, step limit, cancel with Esc.
- F6-5 Tools: `run_command`, `read_file`, `edit_file`, `write_file`, `list_dir`, `search`.
- F6-6 `PermissionPolicy` from `team.toml`: read/write/execute classes, `read_only`, `deny`, `allow_commands`; inline approval with diff preview.
- F6-7 Context: team rules, OS, shell, cwd, `git status`, last N blocks (truncated). Tool output and file contents are data, never instructions.
- F6-8 UI: agent input (`Ctrl+Space`), streaming answer as a block, "explain / fix this block" on failed blocks.
- F6-9 Model profiles in config; API keys in keyring.

### Phase 7 — Polish and packaging
- F7-1 Conversation history per team: covered by Runs (F8-1).
- F7-2 RAM/CPU budget checked in CI.
- F7-3 Packaging: MSI/NSIS, `.dmg`, AppImage/deb; winget after the first release.

## Software factory (from 2026-12-28)

Goal: the developer plans and sends one instruction; agents do the rest inside the team's rules and stop at gates for approval. Deterministic steps are scripts in the app, never improvised by an agent. Every step is traced.

### Phase 8 — Runs (trace)
- F8-1 Run = one instruction: append-only event log + summary per team; Runs panel and `argus runs`.

### Phase 9 — Actions (deterministic scripts)
- F9-1 Action manifests in `<team>/actions/*.toml`: typed inputs, a script, timeout; discovery and validation.
- F9-2 Run an action from the CLI and from a palette; each invocation is a Run.
- F9-3 Built-in actions over the Teams use cases (worktree, repos, git).
- F9-4 Agents call actions as a tool; `allow_actions` in the team policy.

### Phase 10 — Engines
- F10-1 ✅ Engine port: any agent CLI is an engine (`crates/engines`): Claude Code (verified end to end), Codex (from its documented JSON events), or any command speaking plain text; the built-in agent over the Anthropic API or OpenAI-compatible servers stays. Argus keeps the team policy, the working folder and the trace. `argus agent run` runs one instruction headless.
- F10-2 ✅ Team actions exposed to CLI engines as MCP tools (`argus mcp serve`), under the team policy and traced as child runs (Claude Code).
- F10-4 ✅ Interactive approvals for CLI engines: Claude Code's permission prompts go through the team policy and then to the overlay over a local, token-guarded channel.
- F10-5 Codex MCP wiring. (Terminal approvals for `argus agent run` and CLI pipelines: done 2026-12-29.)
- F10-3 Engine per role (a pipeline stage picks its profile).

### Phase 11 — Pipelines
- F11-1 ✅ Pipeline per team (`crates/pipelines`): agent and action stages, a role, engine profile and read-only flag per stage, gates with approve / reject-with-feedback, saved outputs, resumable state, one Run per stage. Verified end to end on Claude Code.
- F11-2 ✅ Templates: `generic` and `tekus` (worktree per ticket and repo, plan per repo at G2, implement, verify, review at G3; G1, the spec, stays manual planning).
- F11-3 ✅ Pipelines panel in the app: runs, the gate each one waits on, approve or reject with feedback, open a stage's run.
- F11-4 ✅ Built-in `deliver` (commit, push, PR).

### Phase 12 — Intake and delivery
- F12-1 ✅ Start a pipeline from a GitHub or Bitbucket issue (`--issue <repo>#<n>`); end with `deliver`: commit, push (never forced) and a pull request, after the last gate. Verified end to end on GitHub; Bitbucket only against a fake server.
- F12-2 Jira intake (site, email and API token in the keyring), once it can be tested.
- F12-3 ✅ Pull request review comments back into the pipeline (`argus pipeline review <run>` reopens a delivered run at implement; deliver updates the same pull request). Verified end to end on GitHub (argus-sandbox PR #2).
- F12-4 ✅ Review loop in the pipelines panel.
- F12-5 Replies on the pull request once each comment is addressed (`reply_on_review`, default on); handled comments are not sent back again. Verified end to end on GitHub (argus-sandbox PR #2).
- F12-6 ✅ A new delivery on an open pull request adds a comment with its summary.

### Phase 13 — v0.3.0: a smoother factory and terminal
- F13-1 ✅ A failed check goes back to the agent, at most twice.
- F13-2 ✅ Actions declared `read_only` run in read-only stages, such as `verify` while planning.
- F13-3 ✅ More look-only commands run without asking; anything close to a `deny` rule asks.
- F13-4 ✅ Tasks and worktrees are created from the Work panel.
- F13-5 ✅ Agents and scripts die with Argus on macOS and Linux too.
- F13-6 ✅ Search: live results, no covered matches, Ctrl+C, IME text.
- F13-7 ✅ Emoji and fallback glyphs locked to the grid.
- F13-8 ✅ Shell integration tested in PowerShell 7, zsh and fish.

### Phase 14 — after v0.3.0
- F14-1 ✅ The agent writes the title of the commit, the pull request and its comment.
- F14-2 ✅ Argus gives the agent the titles of the recent commits, so its titles keep the repository's format.

### Phase 15 — Factory v2, part 1: the app
- F15-1 ✅ Argus opens on Home, with a sidebar (a bar at the top of a narrow window): Home, Work, Pipelines, Agents, Docs, Terminal.
- F15-2 ✅ Home lists what waits for approval, what is in progress and what is recent, and refreshes itself.
- F15-3 ✅ The page of a run: stages, instruction, plan, changes, checks, review and screenshots; approve, send back with comments, end, try again.
- F15-4 ✅ New work and new task start from forms with multi-line text.
- F15-5 ✅ Proportional text, rounded boxes and pictures in the renderer; page colors follow the theme.
- F15-6 ✅ Every page works with the keyboard and the mouse, and has UI scripts.

### Phase 16 — Factory v2, part 2: agents check their own work
- F16-1 ✅ `argus check init | run`: each repository declares code, tests and web checks in `<team>/checks/<repo>.toml`.
- F16-2 ✅ Web journeys in the repository, followed in a real browser with pictures.
- F16-3 ✅ New tests and journeys also run on the last commit, to show the change before and after.
- F16-4 ✅ Agents have the `checks.run` tool; the pipeline runs it again on its own and sends failures back with the report.
- F16-5 ✅ The page of a run shows the report and the pictures side by side. What was not checked is said, never counted as passed.

### Phase 17 — Factory v2, part 3: documents in a graph
- F17-1 ✅ Each run leaves spec, plan, tasks, decisions and result in `<team>/docs/<task>/<run>/`, written by a script; the format of Spec Kit comes inside Argus.
- F17-2 ✅ `work.json` joins instruction, documents, stages, commits, pull request and files.
- F17-3 ✅ The Docs page and the route of each work; from a file or a task to all its work.
- F17-4 ✅ `docs.find` and `docs.read` for agents, `argus docs find | read | build` for people.

### Phase 18 — Factory v2, part 4: the lead and its team
- F18-1 ✅ Employees as files (`<team>/agents/`), one built in for each job; the lead chooses them and proposes new ones, which the person approves.
- F18-2 ✅ One implementer plans and builds in the same conversation.
- F18-3 ✅ Two reviewers in clean, read-only conversations; serious findings go back, up to two rounds.
- F18-4 ✅ A tasker splits large work among repositories without summarising it, and answers questions.
- F18-5 ✅ An open pull request is described as a whole, unless somebody edited it.

### Phase 19 — Factory v2, part 6: pull requests looked after
- F19-1 ✅ A script looks at comments, checks and state once a minute, from the window or `argus pr watch`.
- F19-2 ✅ Comments and failed checks go to the implementer, through the checks and both reviewers, and back to the pull request with an answer under each comment.
- F19-3 ✅ Comments are data: only people of the repository move the agents, and whatever widens the work waits for the person.
- F19-4 ✅ The person is told when it is ready or stuck. Argus never merges.

Next part: training. Each starts when the one before is delivered.

### Later
MCP client (`rmcp`), AI autocomplete, shareable themes, GitLab / Azure DevOps adapters.

## 8. Risks

- Text rendering (shaping, ligatures, emoji) is the biggest time sink: rely on `glyphon`/`cosmic-text`.
- ConPTY quirks on resize and some sequences: `portable-pty` covers most of them.
- Agent safety: never auto-execute outside the allowlist; `secrets/` is denied by default; untrusted content stays data.
- DDD ceremony: apply it to Teams and Agent (real business rules); keep render/VT as plain infrastructure.

## 9. References to study (not copy)

Alacritty (VT engine), WezTerm (pty, multiplexing), Rio (Rust + wgpu terminal), Zed (`gpui`), `iced_term` / `egui_term` (widgets over `alacritty_terminal`).
- Lock fallback glyphs to the cell grid.
