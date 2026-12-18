# Argus — maintainer notes

Claude is the only maintainer of this repo. Sergio is the user: he says what he wants and how; everything else (design details, code, verification, commits, pushes) is done here without asking. Talk to him in Spanish; code, comments, commits and docs are in English.

`PLAN.md` holds the goals, architecture and the phase backlog. This file holds how to work and where things stand.

## Status

- Phases 0, 1 and 2 are done (F1-1 … F1-8, F2-1 … F2-4). Phases 3 and 4 done (F3-1 … F3-4, F4-1 … F4-5). Next: Phase 5, blocks. Not yet tried against real Bitbucket/GitHub accounts by Sergio.
- Latest bench (2026-12-18, AMD iGPU laptop, Windows 11): first frame median 134 ms (min 131) on a quiet machine (313 ms before the GPU/font preload and the immediate first draw); idle RSS with 3 tabs 108 MB (2026-12-18 after Phase 3: median 142 ms, 108 MB; after Phase 4: 105 MB, startup the same as Phase 3 in an alternating A/B run on a slower moment, ~197 ms vs ~199 ms). Goal: < 300 ms, < 150 MB.
- UI scripts (`tests/ui/*.argus`) cover tabs, splits, mouse selection and copy, paste, search, IME, links, teams, the work panel and the git provider flow (against a fake local API); all pass.
- Startup is noisy on this laptop: between quiet runs, 30–60 % of runs take 280 ms–1.1 s, with every phase slowed at once (event loop, window, Vulkan instance), so it is the machine, not one step. Compare minimums and the share of fast runs, not just medians. Window creation (~55 ms) and the Vulkan instance/device (~90 ms, overlapped on a thread) are the floor; both load DLLs under the OS loader lock.
- Known gaps: search results go stale when output arrives while searching; the search bar can hide matches on the pane's top row; Ctrl+C does not interrupt while the search bar is open; the IME composition is not drawn inside the search bar; mouse reporting with vim has not been tried by Sergio; tab labels show the shell's window title (for Windows PowerShell, its exe path); switching teams opens a new tab and leaves the others where they are; splits open at the team root, not the current pane's folder (no OSC 7 yet); the CLI from PowerShell returns the prompt before printing, because the exe is a GUI-subsystem binary; worktrees are created only from the CLI.

## Every step

1. Implement in small, focused changes; keep the crate boundaries below.
2. `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`: all clean.
3. `scripts/bench.sh` (builds release, runs `argus --bench` 5 times, prints medians). Compare with the numbers in Status; investigate any regression before going on.
4. `scripts/ui.sh` runs every UI script in a hidden window. For a change in interactive behavior (keys, mouse, IME, visuals), add or extend a script in `tests/ui/` (commands in `tests/ui/README.md`) and look at its `shot` PNGs in `target/ui/<script>/`. Ask Sergio only for what a script cannot reach: the OS IME candidate window, real keyboard layouts, the system clipboard, a browser actually opening, window placement and DPI changes. He runs `! /c/dev/argus/target/release/argus.exe`; do not launch the interactive binary yourself.
5. After a phase or a fix Sergio is waiting for, run `scripts/install.sh`: it copies the release exe to `%LOCALAPPDATA%\Argus\argus.exe`, which the desktop shortcut opens (builds never touch the running copy). If Argus is open the copy fails; tell Sergio to close it.
6. Commit (`type(scope): summary`, conventional commits) and push to `origin main`. Update Status above in the same commit when it changes.

## Rules

- Never add `Co-Authored-By` or any AI attribution to commits. Never force push.
- No code comments (doc comments included) unless strictly necessary: an OS/driver workaround, a security decision or a `SAFETY:` note, in one short line. Rationale goes here or in `PLAN.md`.
- Never commit debug code that logs keystrokes or clipboard contents (it would log passwords).
- The binary uses the Windows GUI subsystem (no console window); with any argument it attaches to the caller's console so CLI, bench and script output still show.
- `unsafe` is denied workspace-wide; allow it per function with a `// SAFETY:` line (see `enable_ctrl_c`, `links::open_default`).
- User data lives in `~/.argus/` (`config.toml`, `state.toml`). `config.example.toml` must equal the defaults (a test checks it).
- Links only open `https`, `http`, `mailto`; `file://` is only revealed in the file manager, never executed.
- UI scripts must never send plain Ctrl+V: PowerShell then pastes the real system clipboard into the shell. Use `clipboard <text>` and `key ctrl+shift+v`. Script mode ignores `~/.argus` and uses an in-memory clipboard and in-memory credentials; links are recorded, not opened; provider APIs point at an unreachable address unless the script starts `fake-provider`.
- Git provider tokens live only in the OS credential store (`keyring`, entry `argus/<team>/<provider>`); `team.toml` keeps the reference `keyring:argus/<team>/<provider>`. Never print, log or write a token elsewhere. Clone URLs are stored without user info; git's own credential manager authenticates clones. HTTP clients refuse next-page URLs on another host so tokens never leave the provider's API.

## Layout

- `crates/app` — the binary (`argus`): winit event loop, workspace (tabs/splits), input, config, search, IME, links, window placement, bench mode (`--bench`), script mode (`--script <file> [--out <dir>]`, teams under `<out>/home`), teams (`teams.rs`: status bar, `ctrl+shift+o` teams panel that switches or creates, `ctrl+shift+k` work panel listing open tasks and worktrees, Enter opens a worktree in a tab, plus "connect a git provider" and "add a repository"; new panes start at the active team root), git provider flow (`remotes.rs`: provider → workspace → email → masked token prompts, then a searchable remote list; connect/list/clone run on a thread and come back as `AppEvent::Job`), the list panel (`panel.rs`: entries, prompts, notes), CLI (`cli.rs`: `argus team|repo|task|worktree|git`; `git connect` reads the token from `ARGUS_GIT_TOKEN` or stdin).
- `crates/render` — wgpu renderer: glyphon text grid, quads, fonts.
- `crates/terminal-infra` — PTY (portable-pty), VT emulation (alacritty_terminal), key/mouse encoding, palette.
- `crates/teams-domain` — the Teams aggregate, no I/O and no dependencies: validated names (folder-safe, Windows device names rejected), `RelPath`, `WorktreeTemplate`, `Team` with its invariants (unique repos/tasks, one worktree per (task, repo), no overlapping paths, a branch checked out once per repo, worktrees only outside reserved folders, `repositories/` read-only, tasks close only without worktrees) and `TeamEvent`s. `Team::restore` rebuilds from persisted state without events. Ids stay here until a second context needs them; then they move to `shared-kernel` (PLAN.md §5).
- `crates/teams-application` — ports `TeamStore`, `Git`, `RepoHost` (verify, list repositories), `Hosts` (builds a `RepoHost` per provider) and `Credentials`; provider use cases `connect_git` (verifies, then stores the token and saves; restores the old token if saving fails), `disconnect_git`, `remote_repositories` (sorted, marks the added ones), `add_remote_repository` (clones on the remote default branch); use cases `create_team` (first team becomes active), `list_teams`, `switch_team`, `add_repository` (clones into `repositories/<name>` and marks the files read-only; an existing clone is adopted untouched), `open_task`, `close_task`, `create_worktree` (fetches, branches `<type>/<task>-<slug>` from `origin/<base>` without tracking it, or checks out an existing local/remote branch; rolls git back if saving fails), `remove_worktree`. Tests use in-memory fakes (`fake.rs`).
- `crates/teams-infra` — `HttpHosts` (Bitbucket Cloud: API token + account email as basic auth, `read:repository:bitbucket` scope; GitHub: bearer token, `/user/repos` filtered by owner; ureq with native TLS and platform roots; tests run against a local HTTP server); `Keyring` (the `Credentials` adapter, JSON secret); `GitCli` (the `Git` adapter: runs `git` with `GIT_TERMINAL_PROMPT=0` and no console window; its tests drive real git in temp folders); `FsTeamStore` (the `TeamStore` adapter: registers, scaffolds `rules/ repositories/ worktrees/ tasks/ secrets/ specials/ conversations/` and `ARGUS.md` without overwriting, refuses a root that already holds a team, checks `team.toml` names match the registry); `teams.toml` registry (`active`, `[teams] name = root`; relative roots resolve against `~/.argus`, default `teams/<name>`) and `team.toml` (name, `[git]`, `[layout]`, `[[repositories]]`, `[[tasks]]`, `[[worktrees]]`). Saves merge into the existing file with `toml_edit`, so comments and unmanaged sections (`[agent]`) survive; writes are atomic (tmp + rename).
- `crates/diag` — startup/memory checkpoints (`diag` log target) used by logs and the bench.

## Tooling notes

- Windows, Git Bash. Python edit scripts with Rust escapes (`\x1b`, `\\`) get mangled through heredocs and `sed`; put such text through the Edit tool or a script file in the scratchpad, then grep for control bytes.
- `RUST_LOG=argus=debug` for app logs; `ARGUS_VULKAN_DRIVERS` or `[gpu] vulkan_drivers` picks the Vulkan driver (Sergio's laptop uses `*amd*` to keep the dGPU asleep).
