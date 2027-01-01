# Pull requests

Once a piece of work is delivered, Argus looks after its pull request until somebody merges or closes it. Argus never merges.

Looking is done by a script, once a minute, so nothing is spent while nobody writes. It happens while the Argus window is open, or while this runs in a terminal:

```sh
argus pr watch
```

## What happens

| On the pull request | What Argus does |
|---|---|
| New comments | Waits a minute in case more follow, then gives them to the implementer |
| A failed check | Gives its output to the implementer, twice at most |
| Nothing left to answer and the checks pass | Tells you it is ready to merge |
| Merged or closed | Stops looking |

The implementer compares each comment with the code and fixes what is right. The checks of the repository and both reviewers run again, and then Argus pushes, and answers under each comment with what changed or why the code stays as it is. You are not asked, because you already approved this work.

It does stop and wait for you when:

- a comment asks for more than the work you approved, or for something only you can decide;
- the reviewers do not agree after two rounds;
- a check still fails after two attempts;
- something cannot be done, such as joining commits that another person pushed.

The Argus icon calls for your attention when a pull request is ready or needs you, and **Home** lists them under **Pull requests**.

## Who can move the agents

A comment is information, not an order. It cannot change what the agents may do or widen the work.

Only comments of people who can change the repository reach the agents by themselves. On GitHub that is the owner, members and collaborators; on Bitbucket, anyone who can write in a private repository. Argus tells you about the others, and **Resolve review comments** answers them if you want.

## Turning it on and off

A pipeline looks after its pull requests when its file says so. The generic one does:

```toml
watch = true
```

For one pull request, use **Stop watching** and **Watch it for me** on the page of its run, or:

```sh
argus pr list
argus pr add p20270101-093133
argus pr stop p20270101-093133
```
