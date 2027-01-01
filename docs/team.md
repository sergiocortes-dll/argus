# The team

A piece of work goes through people with one job each. Argus brings one employee for every job, and your team can add its own.

| Job | What it does | Can change code |
|---|---|---|
| `lead` | Chooses who does each job, and proposes an employee when one is missing | No |
| `tasker` | Clarifies a large request with you and splits it among repositories | No |
| `implementer` | Says what it understood, plans, and builds in the same conversation | Yes |
| `task-reviewer` | Checks that what was asked was done, no more and no less | No |
| `quality-reviewer` | Compares the change with the patterns the repository already follows | No |

## One piece of work

`argus pipeline init generic` writes the usual route:

1. The lead chooses the employees.
2. The implementer reads the request and the code, and writes what it understood, the plan and how it will check it. **You approve the plan.**
3. The same implementer builds it, in the same conversation.
4. The checks of the repository run. See [Checks](checks.md).
5. The two reviewers look, each in a new conversation, without seeing what the other said. The one for quality gets neither the request nor the plan: only the repository, its rules and the change.
6. Anything serious goes back to the implementer, and both look again from the start. If they still do not agree after two rounds, it waits for you with their reports.
7. **You approve the result**, and Argus commits it and opens the pull request.

When the branch already has an open pull request, Argus adds a comment about the new change and rewrites the title and description so they cover the whole branch. If somebody edited that description, Argus leaves it as it is and says so.

## Large work

`argus pipeline init split` adds a route for work that is unclear or touches several repositories:

```sh
argus pipeline start split task=TSK-12 -- "People must be able to log in"
```

The tasker asks what it needs to know; answer with **Send back**. Once you approve its spec, each repository gets its worktree and its own run, all at the same time. Every implementer receives your request word for word, everything you answered and the whole spec, and can ask the tasker about it.

## Employees

An employee is a file, `agents/<name>.toml` in the team folder:

```toml
job = "implementer"
description = "Web pages with plain HTML and JavaScript"
profile = "cc"

instructions = """
Try every page with the keyboard before you say it is done.
"""
```

`profile` is one of the `[agent.profiles.<name>]` of the config file; without it, the usual one works. An employee has no permissions of its own: what agents may do is decided by the team, and a job that only looks can never write.

```sh
argus agent list
argus agent show implementer
argus agent adopt implementer
```

`adopt` copies an employee that comes with Argus into the team folder, where you can change it.

When nobody fits, the lead writes the file of a new employee and the run waits. You read the instructions in the **new employee** tab. **Approve** adds it to the team; **Send back** asks the lead for something else.
