# Checks

Argus checks the work of its agents. The implementer uses the checks while it works, and the pipeline runs them again on its own before the review: an agent saying that it works is not enough.

There are three kinds:

- **Code**: commands that must succeed, such as the build, the lint and the complexity rules of your linter.
- **Tests**: commands that run your tests.
- **Web**: Argus starts your app, opens it in a real browser without a window and follows journeys: short files that say what a person does and what they should see.

## Say how to check a repository

```
argus check init <repo>
```

writes `checks/<repo>.toml` in the team folder with a proposal made from the repository. Read it and change what is wrong. Agents cannot change this file from their worktree, and once it exists they may use the `checks.run` tool without asking.

```toml
[setup]                       # optional: runs before the checks
run = 'npm ci'
unless = "node_modules"       # skipped when this exists

[[code]]
name = "lint"
run = 'npm run lint'

[[tests]]
name = "unit"
run = 'npm run test'
files = ["**/*.test.*"]       # which files are tests
timeout_secs = 600            # the default

[[web]]
name = "app"
run = 'npm run dev'           # {port} is a free port, also given as the variable PORT
url = "http://127.0.0.1:{port}"   # the default; only addresses of this computer
journeys = ".argus/journeys"      # the default
ready_secs = 60               # how long the app may take to answer
wait_secs = 5                 # how long a step waits for the page
width = 1280
height = 720
```

Commands run in PowerShell on Windows and in `sh` elsewhere, in the folder of the worktree.

Without this file, Argus runs the team's action named `verify`, if there is one.

## Journeys

A journey is a file `<name>.journey` in the repository, one step per line. Agents can add them, and you see them in the changes like any other file.

```
# The total is the sum of both numbers
open /
fill First = 2
fill Second = 3
click Add
expect Total: 5
```

| Step | What it does |
|---|---|
| `open /path` | Opens a path of the app |
| `click <text>` | Clicks what has that text or label |
| `fill <field> = <value>` | Replaces what a field has |
| `choose <list> = <option>` | Chooses an option of a list |
| `type <text>`, `press <key>` | Uses the keyboard |
| `expect <text>`, `expect-not <text>` | The page says it, or does not |
| `expect-at <field> = <text>` | A field or an element has exactly that |
| `size <width> <height>` | Changes the size of the page |
| `shot <name>` | Keeps a picture |
| `allow-errors` | Errors of the page do not fail this journey |

Use `css:<selector>` in place of a text when nothing on the page names the element. A step fails when a person could not do it: the element is hidden, disabled or covered by another. A journey also fails when the page has an error of its own.

Argus uses Chrome, Edge or Chromium, whichever it finds. `ARGUS_BROWSER` points to another one.

## Before and after

When a change brings a test or a journey, Argus also runs it on a clean copy of the last commit. If it fails there and passes with the change, it proves the change, and the page of the run shows both pictures side by side. If it passes in both, the report says that it does not prove it.

## The report

`argus check run <task>` runs the checks of a worktree by hand. In a pipeline, the report and the pictures of every attempt stay with the run, and its page shows the last one.

Each check is **passed**, **failed** or **not checked**. A failure goes back to the agent with the report, and the pipeline stops after two attempts to fix it. Something not checked does not stop the pipeline, but it is never counted as passed: you see it before you approve. The report also says when a change edits or removes existing tests or journeys.
