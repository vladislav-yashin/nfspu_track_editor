# Orchestration state

State is local, ignored bookkeeping. It is not a specification and is not
committed. Keep it under `.tasks-orchestrator/`:

- `batch.json` — one per run, for a single change or a portfolio;
- `<change>.json` — one per change in the run.

Rewrite a file atomically after every transition (write a temporary file in the
same directory, then replace the target) so an interrupted run never leaves
truncated JSON. The OpenSpec checkboxes on the integrated branch are
authoritative for completion; state is authoritative for worktrees, merge order
and deferred work.

## Batch file

```json
{
  "version": 2,
  "batch": "<short-name>",
  "baseline": { "branch": "main", "commit": "<40-hex>" },
  "policy": {
    "agentModel": "<provider/model#variant>",
    "maxConcurrentWorktreeAgents": 3,
    "maxConcurrentAgentsTotal": 4,
    "commitConsent": true,
    "fullCheckCommand": "build.ps1",
    "docConflictPolicy": "union | halt",
    "carryRule": "build tasks run once on the chain tip; manual tasks stay with the user"
  },
  "chain": {
    "branch": "orch/<batch>/chain",
    "worktree": "../wt/<short-slug>",
    "tip": "<40-hex>",
    "mergeOrder": ["<change-a>", "<change-b>"]
  },
  "waves": [
    { "id": "A", "changes": ["<change-a>", "<change-c>"], "status": "running" }
  ],
  "changes": {
    "<change-a>": { "status": "running", "base": "<40-hex>", "current": "t03" },
    "<change-b>": { "status": "pending", "dependsOn": ["<change-a>"] }
  },
  "agents": {
    "<change-a>": { "mode": "inline", "session": "ses_...", "task": "t03" }
  },
  "deferred": {
    "build": ["<change-a>/4.2", "<change-b>/3.2"],
    "manual": ["<change-a>/4.3", "<change-c>/3.4"]
  },
  "updatedAt": "<ISO-8601 UTC>"
}
```

Field rules:

- `version`: bump only on an incompatible shape change; readers reject unknown
  major versions.
- `policy`: the values negotiated in preflight; agents must be launched with the
  recorded model and the regression levels must match `fullCheckCommand`.
- `chain.tip`: the last green integration commit. Every change base is the chain
  tip at the moment the change starts; record it in the change file.
- `waves[].status`: `pending`, `running`, `done`, `halted`.
- `agents`: live session ids so an interrupted run can resume or relaunch a
  task instead of duplicating it. Replace the live writer session ID when a
  review fix is handed to a fresh session.
- `deferred`: tasks intentionally not executed in the change worktree. `build`
  entries are ticked on the chain tip after the batch regression; `manual`
  entries are ticked only after the user confirms them.

## Change file

```json
{
  "version": 2,
  "change": "<change>",
  "base": { "branch": "main", "commit": "<40-hex>", "recordedAt": "<ISO-8601>" },
  "integration": {
    "branch": "orch/<change>/integration",
    "worktree": "../wt/<short-slug>",
    "head": "<40-hex or null>"
  },
  "tasks": [
    {
      "key": "t03",
      "description": "<exact task text>",
      "sourcePath": "openspec/changes/<change>/tasks.md",
      "line": 12,
      "kind": "code | docs | build | manual",
      "mode": "inline | worktree",
      "dependsOn": ["t01"],
      "status": "pending",
      "branch": "orch/<change>/t03",
      "worktree": "../wt/<short-slug>",
      "commit": "<40-hex or null>",
      "attempts": 1,
      "fixRounds": 0,
      "fixHandoffs": [],
      "review": {
        "verdict": "pass | pass-with-notes | block",
        "reviewer": "subagent | self",
        "findings": ["<file:line severity: rationale>"]
      },
      "verification": {
        "command": "cargo test -p <crate> --locked",
        "exitCode": 0,
        "summary": "42 passed"
      },
      "merge": {
        "commit": "<40-hex>",
        "checkedCommand": "build.ps1 | scoped",
        "exitCode": 0,
        "checkedAt": "<ISO-8601 UTC>"
      },
      "lastError": null
    }
  ],
  "merges": [
    { "task": "t03", "commit": "<40-hex>", "result": "green" }
  ],
  "updatedAt": "<ISO-8601 UTC>"
}
```

## Field rules

- `tasks[].key`: positional key (`t01`, `t02`, ...) derived when discovered.
  Keys are stable for the run even though task line numbers move.
- `tasks[].description`: the exact task text copied from `tasks.md`. Pass it to
  the agent verbatim; never paraphrase task numbers.
- `tasks[].kind`: see the skill's task kinds. `build` and `manual` tasks are
  normally recorded under `batch.deferred` instead of being launched.
- `tasks[].status`: `pending`, `ready`, `running`, `review`, `merge-ready`,
  `merged`, `failed`, `blocked`, `skipped`, `deferred-to-chain-tip`.
- `tasks[].mode`: `inline` or `worktree`.
- `tasks[].fixRounds`: bounded by the skill (default 2). Increment when handing
  off each fix round; escalate when the limit is reached.
- `tasks[].fixHandoffs`: ordered records of review fix rounds, each with
  `round`, `reviewedCommit` (the SHA the fix starts from), and `session` (the
  fresh writer session ID). Older runs may omit this field. The task branch
  and worktree do not change between rounds.
- `tasks[].review.verdict`: only `pass` and `pass-with-notes` may be integrated.
- `tasks[].merge.checkedCommand`: the regression level applied when the task
  landed (`scoped` for per-task, `build.ps1` for change or batch level).
- `merges`: one entry per integrated task, in integration order.

## Resume

1. Read `batch.json` and the change files; verify `chain.tip` and every
   `tasks[].commit` still exist and the chain HEAD matches the recorded tip.
2. Re-run `openspec instructions apply --change "<change>" --json` and reconcile
   each task's status with its checkbox. The CLI is authoritative for completion;
   state is authoritative for worktrees, merge order and deferrals.
3. Recreate only missing worktrees. Never reuse a worktree whose branch moved
   away from `tasks[].commit`.
4. Continue from the first task that is not `merged`, in the recorded order, and
   from the first wave that is not `done`.
5. Delete the state files and the empty directory only after the user finishes
   the follow-up (merge, install, archive, cleanup).
