# Documents

Every piece of work leaves its documents in the team folder. A script writes them from what each run already records, so no agent spends time on it and nothing depends on an agent remembering.

```
docs/<task>/<run>/
  spec.md        what was asked, word for word, and what it means
  plan.md        the solution, the files and how it is checked
  tasks.md       the steps, with the finished ones marked
  decisions.md   what you approved or sent back and why, and what the agents chose
  result.md      pull request, commits, files, checks and review
  work.json      the same as data: it joins everything
```

Work outside a task goes to `docs/loose/`. Your own documents live in `docs/` too, in any other folder, and are found with the rest.

If you edit one of these files, Argus leaves it as you left it.

## Follow the route

In the app, **Docs** lists the work, and each one opens its route: instruction, documents, stages, commits and pull request, files. Everything on it opens. A file shows all the work that changed it, and a task shows all the work done for it. **Find** looks through titles, instructions, files and documents.

From the command line:

```
argus docs find <words, file, task or pull request number>
argus docs read <document>
argus docs build
```

`build` writes again the documents of every run that is still recorded, also the ones from before this existed.

## What agents do with it

Agents have the same two searches as tools, `docs.find` and `docs.read`. The planner uses them before reading the repository: who changed this file, what was asked, what was decided and why. They read only the documents of the team, its rules and the guides of its repositories; never `secrets/`.

## The format

The planner writes the spec, the plan, the tasks and its decisions in the format of Spec Kit, which comes inside Argus. To use your own, put it in `docs/templates/format.md`, keeping the four first-level headings: `# Spec`, `# Plan`, `# Tasks` and `# Decisions`.
