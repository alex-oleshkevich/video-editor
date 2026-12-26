---
name: logging
description: How the video editor logs and traces: structured events and spans with tracing, in a local file. Event messages, field names, span context, errors, levels, what must never be logged. Use when adding or changing a log line, a span, a job, a retry loop or an integration call, and when deciding a log level.
---

# Logging

Logs are structured data, not prose: every line is an event with a fixed message and typed
fields, nested in spans that carry the context. One field query must answer "every failed
decode for media 42", never a regex over text.

## Events

```rust
info!(render_id = %render.render_id, duration_ms, size_bytes, "render finished");
warn!(media_id = %media_id, error = %format_args!("{error:#}"), "hardware decode failed");
```

- **The message is a constant**: a short lowercase past-tense event (`render finished`,
  `hardware decode failed`). Values never go into the message string; they go in fields, so
  every occurrence groups under one message.
- **Fields are a schema.** snake_case; ids are `<entity>_id` as in the code; units in the name
  (`duration_ms`, `size_bytes`, `count`); one name means one thing everywhere.
- **Field values keep their type**: numbers, bools and strings bare; `%` for `Display` (ids,
  timestamps); `?` for `Debug` (enums, outside text, which `?` escapes).
- No `println!`/`eprintln!`/`dbg!`: they bypass levels, spans and the JSON format.

## Context lives in spans

Set a fact once where it becomes known; every event below inherits it.

- **Per project**: work on an open project runs in a span with `project_id`; every later line carries it.
  Do not repeat it on events.
- **A unit of work** (an import, an analysis, an export, an agent turn, a paid call) gets
  `#[tracing::instrument(skip_all, fields(media_id = %media_id))]`. Always `skip_all`, then name the
  fields: arguments may hold prompts, paths or content.
- **A value known only later** (a created id, a result count): declare it
  `fields(render_id = tracing::field::Empty)` and fill it with `Span::current().record(..)`.
- `tokio::spawn` drops the span: attach it with `.instrument(Span::current())`.

## Errors

- A function returns its error; the job or command that ends it logs it once, with its chain. A refused
  budget and a cancelled job are expected outcomes, not errors.
- Log an error only where it is handled and not returned (a retry, a fallback, a swallowed
  failure): `error = %format_args!("{error:#}")` keeps the whole chain on one line.

## Levels

| Level | Examples |
|---|---|
| `error` | an export failed, the project could not be saved, startup failed |
| `warn` | hardware decode fell back to software, a request will retry, an agent process died |
| `info` | a change a person cares about: project opened, render finished, paid call settled |
| `debug` | each retry attempt, cache hits, tool calls without arguments |
| `trace` | per-frame detail |

## Output

Text on a terminal in development. In a release build, JSON lines in a rotating file in the app's log
folder. In MCP bridge mode stdout belongs to the protocol: log to stderr. Tune noise with targets, not
by deleting events.

## Never log

Keys, prompts, transcripts, on-screen text, media content, full file paths and agent messages: log ids
and sizes instead. A type that holds a secret gets a `Debug` impl that hides it.
