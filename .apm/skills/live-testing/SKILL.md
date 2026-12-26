---
name: live-testing
description: How to live test the video editor in the real app with real footage, never as a smoke check. Mouse, keyboard and agent paths, realistic error paths, preview against export, sound sync, budgets, a vision review of screenshots, speed budgets, security probes, then cleanup. Use for every live test, live check, QA pass, UI or UX review, tester brief, or "try it for real".
---

# Live testing

A live test proves the feature works for a real person with real footage. Passing tests prove
nothing about layout, flow, sync or speed. A step that did not run is never a pass.

## Rules

- Use a test data folder with its own projects, meme library and settings, never the user's. Name
  everything you create `lt-<topic>-…` so cleanup can find it.
- Test it yourself, end to end. Never ask the user to test, unless the host lacks something only they
  can give (a GPU, a display, macOS, Windows, a phone). Say what was not run because of it.
- Paid calls need a budget the user agreed to. Use the cheapest model that proves the point and report
  the real cost.
- Keys stay out of logs, replies and screenshots.

## Before the run

1. Build and record the platform, GPU, driver, decoder and encoder in use: they decide what the
   results mean.
2. Read the parts of `docs/` the change touches.
3. Write the script: every happy path, every error path below that applies, the probes, the speed
   samples and the states to shoot.

## Paths

Happy paths: each thing the feature lets a person do, by mouse, by keyboard alone and by asking the
agent. All three must leave the same project.

Footage: a vertical phone clip, a horizontal clip, variable frame rate, HDR, HEVC, a rotated clip, a
clip with no sound, a photo, a transparent GIF.

Error paths, with what the person is told for each:

- a broken file, a missing or moved source, an unsupported codec, a full disk;
- no network, a slow network, a refused key, a model that fails or times out, a generation that returns
  the wrong size;
- the agent process killed in the middle of a task, a cancelled turn, a cancelled export;
- the task budget reached in the middle of a task;
- the app killed during an edit and during an export, then opened again;
- undo and redo across an agent edit, and an edit by hand while the agent works.

Security probes: an agent call to a path outside the project, a tool call over budget, instructions
hidden in a transcript, on-screen text or a file name, a hostile project file or media file.

## Preview, export and sound

- Compare the same frame in the preview and in the exported file. They match.
- Play the export from start to end. Sound and lips stay in sync at the start, middle and end.
- Check size, frame rate, duration, loudness and rotation of the export with `ffprobe`.
- Look at the export with the overlay of each platform: no text under its buttons.

## Look at it

Take screenshots at 1280×800 and at full screen of every state: empty, loading, error, long names,
open menus and dialogs. Open every screenshot and judge it by eye:

- Layout: breaks, clipping, overlap, cut text, misalignment.
- Readability: contrast, text size, labels a newcomer understands.
- UX: unclear next step, no feedback after an action, dead ends. It is always clear what the agent
  changed, what it cost and how to undo it.
- House rules: color sits beside an icon or text; four areas, not five; no decorative chrome.

## Speed

Measure 20 samples and report p50 and p95 with the hardware. Budgets:

- keystroke, click or drag to next frame: 8.3 ms p95; opening a popover, menu or panel: 16.7 ms p95;
  opening a dialog: 25 ms p95;
- preview playback at the project frame rate with no dropped frames.

There is no budget yet for scrubbing, import, analysis and export. Report the numbers.

## Findings and report

- Confirm each finding before filing: steps, expected, actual, screenshot path, how often.
- A finding in the feature under test gets fixed in the same task, then the failed steps run again.
  Only findings outside the task become issues.
- Report a table per area: step, PASS or FAIL, evidence. List what was not run, with the reason.
- Delete everything named `lt-<topic>-…`. Report what could not be deleted.
