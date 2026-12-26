---
name: code-style
description: How the video editor code reads, in Rust and Kotlin. Short obvious code a newcomer follows on first read, realistic cases only, why-comments, naming, errors, time, money and ids, where files go. Use whenever writing or reviewing any code here, adding a module, file, dependency, config value or component, and when tempted to add a check, branch, helper or comment "just in case".
---

# Code style

This code is read by newcomers. A function is right when someone new to Rust or GPUI reads it once
and can say what it does and why it is there. Senior-grade means *plain*, never clever.

## Short and obvious

- **Prefer the plain version.** A `match` or an `if` beats a clever chain; two clear lines beat
  one dense line.
- **Name things so they need no comment.** A well-named local beats a comment on an expression.
- **No ceremony.** No helper called once, no trait with one impl, no wrapper that only forwards,
  no builder for two fields, no conversion the caller did not need.
- **Search before writing.** Before a new function or component, `rg` the codebase (or ask
  the codebase-memory MCP) for one that already does it. The second copy of anything moves to the
  shared parent and both copies are deleted.
- **Separate logical blocks with empty lines**: parse, validate, act, return.
- **Constants are for numbers only.** Limits, sizes and durations get a named `const` at the top
  of the file; text stays inline where it is used.

## Realistic cases only

- Handle what real input and real use produce. Skip branches nobody will hit; let them fail with
  a clear error.
- **Never cut a check that guards security or data**: budget checks, input from
  media, agents or the network, anything that runs a process or a shell, anything that can destroy or leak data.
  Those stay however unlikely.

## Comments

- **The default is no comment.** The reader is smart and reads the code. A comment earns its place
  only when the code cannot show the fact: a vendor quirk, an order that matters, a deliberate
  omission, a security reason. One line, the concrete fact.
- No module headers, no doc comments that restate a name or signature, no narration of a block, no
  comment in a test that repeats the test's name. CLI commands keep a docstring: it is `--help`.
- A shortcut with a known ceiling says so: `// shortcut: <limit>, <when to upgrade>`.
- No commented-out code, no TODOs (file an issue).

## Names

- **An id says it is an id**: `clip_id`, `media_id`, `task_id`. Never a bare `id` field;
  `clip` names a clip, never its id.
- Domain words come from the product, the same in the project file, Rust, Kotlin and the agent
  tools. One word per concept: never `Layer` in Rust and `clip` in a tool for the same thing.
- Booleans read as questions: `is_muted`, `has_audio`, `can_undo`.

## Rust

- Types imported at the top and used by short name; no wildcard imports.
- **Closed sets are enums** dispatched with `match`; a trait is for an open set.
- **State is a variant, not a flag**: `JobState::Running { progress }`, never `is_running`
  beside an `Option`.
- **Structured values stay structured**: parsed once at the edge into a type, never passed as a
  magic string and re-split later.
- **Time and money are integers.** Timeline positions are frames at the project rate; source positions are
  ticks of the source time base. Costs are integer micro-dollars. Never `f64` arithmetic on either.
- **Errors by handling**: a `thiserror` variant only when a caller branches on it; otherwise
  `anyhow::Result` with context. No `unwrap`/`expect` outside tests and startup.
- **Share, don't copy**: large read-only data passed to many tasks is `Arc`.
- **Hot paths allocate on purpose**: borrow over clone, stream over buffer, `with_capacity` when
  the size is known. No allocation per pixel, and none per frame that a pool can
  avoid.
- **Network bodies are capped** and every outbound call has a timeout.
- `#[derive(Copy)]` only on small plain values.

## GPUI

- **The view draws, the core decides.** Timeline math, snapping and validation live in the core crate,
  which knows nothing about GPUI. A view reads state and sends operations.
- **Nothing slow in `render`**: no file, network, decode or lock wait. Work runs on a background task
  and ends with `cx.notify()`.
- **Derive, don't store.** State that can be computed from the project is computed.
- **Compose elements** from gpui-component and the app's own parts before drawing a new one.
- **Styling uses theme tokens**, never raw colors.
- **Actions are commands.** Define the action once; the button, the menu, the shortcut and the agent
  tool all dispatch it.

## Kotlin (Android)

- Compose UI with state hoisted to a `ViewModel`; composables are pure: state in, events out.
- Closed sets are `sealed interface`s handled with an exhaustive `when`.
- Coroutines with structured concurrency; never `GlobalScope`. Codec and GL work stays on its own thread.
- No `!!`. Codecs, surfaces and textures are released in the same class that creates them.

## Dependencies

Before a new crate or Gradle dependency: this codebase, then std and what `Cargo.lock` or the
Gradle version catalog already has, then a popular, maintained, small, secure package. **Every new
dependency needs the user's approval: hard stop.** Propose it with its current version, why
existing code does not cover it, and the alternative considered; then wait.

## Review question

Read the change as a newcomer: is there a line you would have to decode, a branch you cannot
imagine running, or an item you would ask "what is this for?" about? Simplify or delete it.
