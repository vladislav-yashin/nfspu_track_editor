---
name: tasks-orchestrator
description: Orchestrate OpenSpec task execution in isolated Git worktrees for one change or a batch of changes, with wave scheduling, tiered regression checks and sequential integration. Use when a change has several independent ready tasks, or when several changes must be run in parallel, in a batch, or through an orchestrator.
license: MIT
compatibility: Requires git and the OpenSpec CLI; a full regression check also needs the repository build script and an agent runtime that can spawn subagents and create worktrees.
metadata:
  author: nfs_modhook
  version: "2.0"
---

# Tasks orchestrator

Run ready OpenSpec tasks concurrently in isolated worktrees, then integrate them
one at a time so a conflicting or broken task never reaches the baseline branch.
Parallelism is an optimization, not a license to relax scope: every task keeps
the acceptance rules of `openspec-apply-change`.

The skill supports two shapes:

- **Single change**: several ready tasks of one change run as a batch.
- **Portfolio**: several changes are scheduled in waves across a shared chain
  branch. Changes whose production files overlap never run concurrently.

## Hard rules

1. **Consent before commits.** This repository commits only on explicit request.
   Before creating branches or commits, ask; if the user declines, execute the
   same tasks inline and sequentially with no worktrees.
2. **Never push, tag, publish or open a pull request.** Integration stops at a
   local branch that the user reviews. Never merge that branch into `main`
   yourself; offer the command and wait.
3. **Never launch the game, drive menus or modify an installation.** In-game
   checks and manual installation steps are the user's job; offline success is
   not runtime evidence.
4. **Never reset, clean or force-push user work.** Do not delete a worktree that
   still holds unmerged commits.
5. **One writing agent per task at a time.** An agent must not edit another
   task's checkbox or expand scope beyond its task description. Each review fix
   round gets a fresh subagent session and retains the task's branch and
   worktree.
6. **Sequential integration with tiered regression.** Tasks land one at a time
   and a red check halts the batch. Regression depth scales with the integration
   point (see step 6), not with every individual task.
7. **Manual tasks belong to the user.** Never tick a task that requires a game
   launch, a real installation, a visual check or a physical device.

## 0. Preflight

- Resolve the work: a named change, a list of changes, or an inferred set. If
  ambiguous, run `openspec list --json` and ask. Record the selection.
- If the project selects a store, pass `--store <id>` to every spec command and
  keep it sticky.
- Verify a clean-enough baseline: `git status --short` and `git rev-parse HEAD`.
  Unrelated dirty files stay untouched. If they overlap the batch, stop and ask.
- **Verify change artifacts are committed.** Worktrees branch from a commit, so
  `openspec/changes/<change>/` must be tracked before the first worktree is
  created; otherwise agents cannot read tasks and checkbox ticks cannot merge.
  If the artifacts are untracked, propose one baseline prep commit and wait for
  consent. Never commit user work silently.
- Confirm the toolchain: `openspec --version`, `git --version`, and the build
  script. If the i686 MinGW-w64 toolchain is missing, resolve it with
  `.agents/skills/find-mingw-toolchain/SKILL.md` for that command only. Every
  agent brief must set that PATH per command; never persist or hardcode it.
- Negotiate and record the run policies before launching anything:
  - commit consent (hard rule 1);
  - doc-conflict policy: `union` (merge both documentation sides, then build) or
    `halt` (stop on any conflict, including docs);
  - agent model and reasoning variant, plus reviewer independence (same-model
    review is allowed but must be disclosed);
  - concurrency budget: total concurrent agents and worktree agents
    (default: 3 worktree, at most 4 agents total).
- Create the state directory `.tasks-orchestrator/` (ignored). Record one
  `batch.json` plus one file per change; see `references/state-schema.md`.

## 1. Discover ready tasks

For each change in scope:

```text
openspec status --change "<change>" --json
openspec instructions apply --change "<change>" --json
```

From the apply payload, take every unchecked task with its `sourcePath`, `line`
and exact description. Tasks carry no stable IDs, so derive a key from position
and description (`t01`, `t02`, ...) and always pass the exact task text to the
agent. Never cache line numbers across steps: checkboxes already ticked by
another agent shift them, so re-read the instructions before any edit.

A task is **ready** only when:

- its checkbox is unchecked;
- any textual prerequisite it names is complete;
- the apply state is not `blocked` or `all_done`.

If the state is `blocked`, stop and report the CLI message; do not invent a
tracking file or start implementation.

### Classify task kind

Every task gets one kind before scheduling:

| Kind | Examples | Handling |
| --- | --- | --- |
| `code` | production code, parsers, hooks, cache writer | normal triage |
| `docs` | README/SPEC/MW_MVP updates | may run in a wave with code when files are disjoint |
| `build` | "run the full build.ps1" | defer to the chain tip (carry rule) |
| `manual` | game launch, DPI/keyboard check, real install | user-owned; never executed or ticked by agents |

The carry rule: verification tasks that duplicate the orchestrator's own
regression are executed once on the final chain tip and ticked there. A manual
task stays unchecked until the user confirms it.

## 2. Triage, waves and scheduling

Classify each ready task before spawning anything. Record the verdict in state.

| Signal | Inline (sequential) | Isolated worktree |
| --- | --- | --- |
| Files touched | same function or region of one file; shared lockfile | disjoint production files |
| Same file, different functions | risky but allowed when regions are clearly disjoint; record the risk | allowed |
| Global state | `Cargo.lock`, generated files, migrations, version bumps, spec or archive edits | none |
| Size | documentation, renames, one-line fixes | multi-file implementation |
| Dependencies | depends on a task in this batch | self-contained |
| Risk | `unsafe`/hooks/VLT writer/parsers/assets | ordinary code and tests |

Rules:

- Two tasks that edit the same function or overlapping region, or any task
  editing `Cargo.lock`, run inline in task order.
- A task with an unmet prerequisite is **blocked**, not parallelizable.
- Cap concurrency at 3 worktree agents by default (2 on a constrained machine)
  and at most 4 agents in total including inline streams. Extra tasks wait.
- Prefer worktree isolation for the riskiest independent tasks; keep each batch
  small enough to review.
- **Wave inside a change**: a docs task or a regression-test task may run in its
  own worktree in parallel with inline code tasks when the files are disjoint.
  Merge it after the code tasks that it documents or tests.

### Portfolio scheduling

For several changes:

1. Build a file-overlap graph from each change's proposal impact section and
   task texts (production files only; documentation is handled by policy).
2. Add explicit dependencies between changes (for example an installer that
   consumes a CLI doctor contract).
3. Compute independent sets (waves) greedily, width <= 3.
4. Record the merge order. Within a wave, order by completion; across waves, a
   dependent change never starts before its prerequisite is merged.
5. Use one chain branch for the whole portfolio:

   ```text
   git worktree add <chain-worktree> -b orch/<batch>/chain <baseline>
   ```

   Each change's integration branch is created from the chain tip at the moment
   the change starts, never from a moving `main`.

6. Merge each completed change into the chain in order, running the tiered
   regression from step 6. Only the final chain tip contains all changes.

Present the plan as a table (wave, change, task key, mode, depends on, branch)
and get confirmation only if it changes the user's stated scope.

## 3. Prepare worktrees

For each worktree task, branch from the change's recorded base commit (the chain
tip when the change started), not from a moving `main`:

```text
git worktree add <worktree-path> -b orch/<change>/<task-key> <base-commit>
```

Put worktrees outside the checkout and keep paths short, for example
`../wt/<short-slug>`. Long directory names plus deep `target/` trees can exceed
the Windows path limit and make cleanup fail; see the cleanup note in step 9. Do
not add a worktree inside a directory that Cargo or ripgrep scans.

Seed any local, ignored configuration the task needs (for example an existing
`.env` or local `refs/` evidence) by copying it into the worktree; never commit
it.

Update state to `running` with the branch, path and agent session id before
launching the agent.

## 4. Launch agents

Give every agent the same contract, customized with its exact task:

```text
Change: <change>
Task: <t03> <exact task text copied from tasks.md>
Repository: <worktree path>
Branch: orch/<change>/t03
Base commit: <sha>

Follow .agents/skills/openspec-apply-change/SKILL.md for this task only.
1. Read the apply instructions in this worktree and confirm the task text and
   its unchecked state match this brief. If they differ, stop and report.
2. Read every context file before editing.
3. Make the minimal change that satisfies the task; no unrelated refactors.
4. Tick only this task's checkbox at its current sourcePath and line, then
   verify with `git show --unified=0 <path>` that no other line changed.
5. Run scoped checks: cargo fmt --all -- --check, then
   cargo clippy -p <crate> --all-targets --locked -- -D warnings and
   cargo test -p <crate> --locked when Rust code changed. Put the repository
   toolchain on PATH for that command only.
6. If the task needs a game launch, a real installation or a visual check,
   stop and report the manual steps; never perform them.
7. Commit once with message "task: <t03> <short description>" and report:
   commit sha, files changed, commands run, results, open questions.

Do not merge, push, rebase, amend, touch other checkboxes, or edit another
task's files. Amend or rebase only when the orchestrator explicitly authorizes
it for an unmerged branch. If the task is ambiguous, stop and report instead
of guessing.
```

Launch worktree tasks in parallel and inline tasks afterwards, or interleave
inline tasks only when they do not touch the same files as a running agent.

- **Liveness**: an agent must finish with a report and a commit. If a session
  goes idle without a report, inspect its worktree; when no commit exists,
  relaunch the task with a fresh session instead of waiting.
- **Branch freshness**: before merging, verify the branch contains the change's
  recorded base commit. A branch based on an older tip is rebased or merged
  forward by its owner first.
- Poll by waiting for results, not by sleeping in a loop. As each agent reports,
  record its commit and verification in state and set the task to `review`.

## 5. Review gate

Review the commit, not the working tree:

```text
git show --stat <commit>
git diff <base>..<commit> -- <production paths>
```

- **Freeze the tree while reviewing.** Never run a reviewer or a regression
  check against a worktree that an inline agent is editing. Review commits by
  sha; run regressions only on a stable checkout.
- For `unsafe`, FFI, hooks, the VLT writer, parsers, asset publication or any
  path where a failure could produce a partial patch, run the read-only
  workflow in `.agents/skills/bounded-review/SKILL.md`.
- Review production changes only; tests and docs do not need a reviewer.
- Record a verdict (`pass`, `pass-with-notes`, `block`) and findings.

### Severity and fix rounds

| Finding | Action |
| --- | --- |
| High or Medium | fix before integration |
| Low | one batched fix round, or accept with a recorded rationale |
| Test gap on a safety claim | require a test that fails when the behaviour is reverted |

- For a `block` or a batched set of accepted Low findings, start a fresh
  implementation subagent session using the recorded model and reasoning
  variant. Do not resume the previous writer session for review fixes.
- Before handing off, confirm the previous writer and reviewers are done, and
  the task's checkout is clean at the reviewed commit. Preserve and investigate
  any unexpected changes before handing off. Reuse the same checkout and branch
  (including for inline tasks); do not create a new branch or worktree.
- Give the new session a short handoff: the exact task, branch and path, original
  task base and reviewed commit, accepted findings, allowed files and context,
  and required scoped checks. Ask it to confirm HEAD, fix only those findings,
  leave the task checkbox alone, and make one fix commit on top. Do not forward
  the previous session transcript.
- Record the fresh session and reviewed commit in state as the active handoff
  for that round. If interrupted, reconcile that session and its commit before
  starting another writer.
- Allow at most two fix rounds per task, then escalate to the user.
- After a fix round, re-review only the delta (delta-only mode of
  `bounded-review`).
- Inline tasks have already landed when reviewed; a `block` produces a fix
  commit on top, not a revert.
- Review is not runtime evidence. Never claim game behavior from it.
- If no reviewer subagent is available, self-review and say so explicitly.

Only `pass` or `pass-with-notes` tasks may be integrated.

## 6. Integration and tiered regression

Single change: create `orch/<change>/integration` from the change base. Portfolio:
merge into the chain branch from step 2.

For each approved task, in a deterministic order (non-overlapping first, then
declared task order):

1. Verify the branch is fresh and only the task's checkbox changed.
2. `git merge --no-ff orch/<change>/<task-key>` in the integration worktree.
3. If the merge conflicts, run `git merge --abort` and halt. For documentation
   files only, apply the agreed `union` policy and then run the regression; for
   code files, stop and ask. Resolved intent is the user's decision.
4. Run the regression level for this integration point.
5. Green: record the merge commit and move on. Red: stop, keep every worktree,
   and report the failing command, its output tail and the last good commit.

### Regression levels

| Level | When | Check |
| --- | --- | --- |
| scoped | after each task | fmt, Clippy and tests for the touched crates |
| change | after a change merges into the chain | full `build.ps1` |
| batch | final chain tip, before completion | full `build.ps1`, then tick every deferred `build` task in one commit |

Documentation-only merges use the scoped check that covers the touched area;
the full build still runs at the change and batch levels.

Never integrate the next task before the previous integration point is green.
Never merge the chain into `main` yourself; offer the command and wait.

## 7. Design gaps and bailout

A design gap is different from an ambiguous task. When an agent reports that the
change's own design does not define required behavior:

- stop that task; do not let the agent invent a spec;
- decide the minimal behavior consistent with the spec and design, or ask the
  user when the decision changes observable behavior;
- record the decision in state and in the change's design notes;
- resume the same owner with the decision and the allowed scope.

Stop the whole batch and report when:

- a task reports ambiguity or reveals a design gap that the user must decide;
- an agent's scoped check fails after the allowed fix rounds;
- a merge conflicts in code or a post-merge regression fails;
- a worktree's base drifts from the recorded commit.

On bailout: leave branches and worktrees in place, mark the task `failed` or
`blocked`, summarize completed merges, and propose concrete options (retry,
narrow the task, split the change, abandon the batch). Do not keep merging
"green" tasks into a baseline that already failed a check.

## 8. Persist state

Write state after every transition so an interrupted run can be resumed from
facts rather than memory. Keep it under `.tasks-orchestrator/`:

- `batch.json` — chain branch and tip, waves, merge order, policies, agent
  sessions, carry-rule deferrals;
- `<change>.json` — one file per change with tasks, verdicts, fix rounds and
  merges.

Follow `references/state-schema.md`. The OpenSpec checkboxes on the integrated
branch are authoritative for completion; state is authoritative for worktrees,
merge order and deferred work.

## 9. Finish

1. Run the batch-level regression on the chain tip.
2. Tick every deferred `build` task in one commit on the chain tip, with a note
   naming the verified commit.
3. Report the manual checks the user must perform, per change. Tick `manual`
   tasks only after the user confirms them.
4. After confirmation, run the OpenSpec completion workflow: sync delta specs
   into main specs, archive each change, validate, and commit.
5. Offer, but do not perform without explicit request: merging the chain into
   `main`, pushing, installing a built artifact into a game, and deleting
   branches or worktrees.
6. Cleanup commands (run only on request):

   ```text
   git worktree remove --force <path>
   git branch -d <branch>          # only when merged
   ```

   On Windows, a worktree that fails to delete because of long paths can be
   removed with `cmd /c rmdir /s /q \\?\<absolute-path>`. Delete the state files
   and the empty state directory once the follow-up is finished.

Report the outcome:

```text
## Orchestration complete: <batch or change>

Baseline:      <sha> (<branch>)
Chain:         orch/<batch>/chain @ <sha>
Merged:        <change> (tasks), ...
Deferred:      <build tasks ticked on tip>, <manual tasks left to the user>
Regression:    scoped per task, build.ps1 per change, final build.ps1 on tip
Review:        <task> pass, <task> pass-with-notes, <task> blocked then fixed
Unmerged:      <branch> @ <sha>
```

## Guardrails

- Keep each agent's brief identical except for its task; do not let one agent
  spawn worktree agents of its own.
- Do not parallelize spec, archive, version or lockfile edits.
- Do not mark a task complete when behavior is partial or deferred.
- Do not merge on a "probably fine" review; a missing verdict is a `block`.
- Do not run reviewers or regressions against a tree that is being edited.
- Do not report throughput as a result: report merged tasks, checks and
  remaining manual verification.
