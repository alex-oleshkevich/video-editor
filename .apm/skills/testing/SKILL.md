---
name: testing
description: Testing in the video editor. Which tests to write and which to delete (Rust only; the UI has no automated tests), where a test lives (`tests/*.rs` through the public surface), the GIVEN/WHEN/THEN criterion block, behavior over implementation, keeping tests off real data, deterministic race tests, the mutation check, and what stays a manual list. Use when writing, judging, reviewing or deleting any test, when fixing a bug, when a change seems to need a test, and before claiming a change is verified.
---

# Testing

A test is code that every later change must carry. Write one only when it guards something that
would hurt a user or another system if it broke. Fewer, stronger tests beat many weak ones.

## What earns a test

A Rust test earns its place only if it guards one of these:

- **Security and money**: budget limits and reservations, tool permissions (allowed and refused),
  allowed paths, input caps and validation at a trust boundary, secrets never leaked.
- **Data integrity**: sources never changed, undo restores the exact project, crash recovery,
  ordering and races, migrations of the project file.
- **A contract others depend on**: the project file format, agent tool inputs and outputs,
  subtitle import and export, and the look of each effect (a golden frame).
- **One happy path and the main error paths of a feature.**

Everything else gets no test:

- **No regression tests.** A bug fix gets a test only when the bug was in one of the areas above
  and no existing test covers it.
- No test of framework behavior, wiring, forwarding, defaults, config loading or wording outside a
  contract.
- No second test of the same branch with other values or fields: keep the clearest one, or one
  `#[test_case]` table.
- No test for a rare edge case users never see, and no test that cannot fail.
- When you touch a file with tests outside these areas, delete them in the same change.

**The UI has no automated tests.** Check a UI change by looking at it: screenshots of every
state and a live run (skill `live-testing`).

## Where a test lives

| The code touches | Test |
|---|---|
| Pure logic with real branching: ripple, snapping, keyframes, word timing, cost math | plain `#[test]` in `tests/` |
| An effect, a transition, text, chroma key | a golden frame: render one frame, compare with a stored image within a tolerance |
| Decode, export, loudness | `tests/` in the media crate, with short clips made by the test |
| Agent tools, ACP, OpenRouter | `tests/` in the agent crate, against a scripted fake agent or a fake HTTP server |
| Android codec and GL code | an instrumented test on an emulator, only for the golden frames shared with desktop |
| Any UI: a component, a page, a flow | no test: a visual story and a live run |

**Rust tests live in `tests/*.rs` and go through the public surface** (project operations, agent
tools, the crate's public API). No `tests.rs` and no `#[cfg(test)]` module in `src/`: private code
is tested through the public behavior that uses it.

`docs/` is the spec: every behavior a test asserts is written there. Fix the spec
when a test shows it is wrong.

If a property needs a window or a running agent to assert, move the bookkeeping (snapping, ripple,
word timing, cost math) into a free function and test that. The rest is wiring: a live run covers
it.

## Every test states its acceptance criterion

Each test is preceded by a comment block that states the criterion it proves, one clause per line:
a one-line description, then `GIVEN`, `WHEN`, `THEN`, and `AND` for each further condition or
outcome, in the test's literal values. Write it for a newcomer: short lines, plain words, the
caller's point of view. Never edit an existing block except to match an approved spec change.

```rust
// crates/agent/tests/budget.rs
// A paid call that does not fit the task budget never starts.
// GIVEN a task budget of $1.00 with $0.86 spent
// WHEN the agent asks to generate a clip estimated at $0.42
// THEN the call is refused before any request goes out
// AND the reply says $0.14 is left
#[tokio::test]
async fn a_call_over_the_task_budget_is_refused() {
```

- snake_case test names that read as the criterion.
- Assert what a caller sees: the project after the operation, the reply, the file written. Never
  private fields, call counts or internal order. A refactor that keeps the behavior keeps every
  test green.

## Never touch real data

Tests use temporary project folders and short generated clips, never the user's projects, meme
library, keychain or API keys. No test makes a paid call. Never mutate the process environment in a test (tests run
threaded): pass values in.

## Races, deterministically

Test an ordering race by holding one step back, never by sleeping or looping until it flakes:

1. Drive to the state just before the window (an export is running).
2. Hold back the step that closes the window: stop a fake before it answers.
3. Run the racing action, then release the held step.
4. Assert what the caller saw: one result, in order.

Drive time with Tokio's paused clock. No `sleep`.

## The mutation check

For a security- or data-critical decision (budget check, tool permission, allowed path,
undo, file migration), break the decision and watch a test fail:

```bash
cp src/<path>.rs <scratchpad>/f.bak
# invert the condition, delete the guard, drop the filter
just test 2>&1 | rg "FAILED|panicked"
cp -f <scratchpad>/f.bak src/<path>.rs
```

If nothing fails, the test asserts less than it appears to. That is the finding.

## What only a human can check

A change that only a person can confirm (every UI change, the feel of an animation, drag and drop,
sound and picture in sync, the speed budgets in AGENTS.md) ends with a numbered manual list in the reply: what to
do, what to expect, what counts as failure.

```
1. Drag the edge of a clip while the video plays.
   Expect: the clip follows the pointer and the later clips close the gap.
   Fails if: the picture stutters, or sound and lips drift apart.
```

## Done

- `just verify` clean with zero warnings.
- Every new test guards security, data, a contract, or a feature's happy or main error path; no
  regression test, no UI test.
- Every critical decision survived the mutation check.
- Anything no test reaches is in a manual list, never implied to be covered.
