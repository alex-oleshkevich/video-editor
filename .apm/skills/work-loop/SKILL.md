---
name: work-loop
description: How to carry a change from start to hand-back in the video editor. Batch related tasks, build the batch, verify it (just verify, a live run of the app, a security pass for anything that takes outside input or spends money), fix findings, at most three rounds, then stop for review. Use for every implementation task, issue or epic, before writing the first line and before saying anything is done.
---

# Work loop

## 1. Batch

Group related tasks into a batch: tasks that touch the same area, share a contract, or can only be
verified together. Unrelated work goes in another batch.

Before starting, read the issue (`issue_get`) and the decisions already recorded (`memory_list`);
record each new decision with `memory_record` the moment it is made. `docs/` says
how the feature behaves and what it is built with. A batch with
a new mechanism starts from a plan per `planning`; a feature with a screen starts with
`states-first`.

## 2. Build the batch

Do every task in the batch before verifying any of it. Make surgical edits; rewrite a whole file
only when most of it changes.

## 3. Verify the batch

Every round runs all of these against the whole batch:

1. **`just fmt`, then `just verify`.** Zero warnings, zero failures.
2. **Live run. Always, before reporting.** Follow the `live-testing` skill. Start the app and use the change the way a person
   would: in the real app, with real footage. Check
   keyboard-only use, an empty project, a long project, and a slow or missing network for anything
   that uses one. Judge each result against the spec and the design, never against the code just
   written. For every UI change, attach screenshots from the live run to the issue.
   For dynamic behavior, you may also attach a short video. Use `criteria_update` to mark each
   criterion you tested as `passed` or `failed` based on what the live run showed.
   - **Never a smoke check.** Run the happy path and the realistic error paths a user hits:
     a broken file, a missing source, a full disk, a failed request, a cancelled export, a
     reached budget, undo after an agent edit. Check what the UI shows for each.
   - **Review every screenshot by eye** at 1280×800 and at full screen, for layout breaks,
     clipping, overlap, spacing, contrast and UX bugs (unclear flow, no feedback, dead end).
   - **Test it yourself, end to end.** Create the projects, footage and scripts the test needs.
     Paid calls use the cheapest model that proves the point, inside a budget the user agreed to.
     Keys stay out of logs and output. When the host lacks a GPU, a display or a platform, say what
     was not run because of it.
3. **Security pass** for every change to agent tools, permissions, budgets, keys, network calls, or
   the parsing of media and project files: a read-only reviewer with live probes (a hostile file, a
   path outside the project, a tool call over budget, instructions hidden in a transcript). Each finding gets a fix or an
   issue.
4. **Record findings**: every failure, warning, wrong output, rough edge or gap against the
   acceptance criteria. Reviewers report correctness and spec gaps; style belongs to the linters.
   A finding outside the batch's scope becomes an issue, not a fix.

## 4. Fix and iterate

Fix every finding, then run step 3 again on the whole batch. **At most three rounds.**

## 5. Hand back

Move an issue to In Review only after local checks pass, live tests confirm both happy and
error paths, and every acceptance criterion is `passed`. This applies even when a PR is open.

- **Still failing after three rounds: stop.** Report what fails, what each round tried, and the
  best hypothesis. Wait for the user.
- **Clean round: run `accept-work`, then ask the user to review.** Report changed files, what
  each round found and fixed, and the final evidence (commands and their output, screenshots). Do not close issues or start
  the next batch until the user has reviewed.
- **When the user asks "why"**, answer with concrete inputs and outputs, before and after.
