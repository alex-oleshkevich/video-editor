---
name: ui-design
description: How the screens of the video editor look and behave. The approved look, the size scale for a 13-inch laptop, the window layout with the status bar and areas that hide, patterns for forms, choices, results, long work, money and agent questions, UI words, and how to draw and show mockups. Use before drawing a mockup, before adding or changing any panel, dialog, toolbar, chat card, icon or UI text, and when reviewing a screen or a screenshot.
---

# UI design

The person is an experienced SMM specialist who edits all day on a 13-inch laptop. They look at the
footage; the interface is what stands around it. Each decision answers one question: **does the
video get more room, or the next step get clearer?** If neither, leave it out.

`gpui-kit-design-guides` holds the general craft (focus, states, overlays, accessibility). This file
holds what is ours, and it wins where they differ. Colors live in `theme.rs`, parts in `parts.rs`.

## Look

- **Only the footage has color.** The interface is neutral grey. The blue accent marks the playhead,
  the selection and the keyboard focus, and nothing else.
- **One exception: the lilac of the agent** (`theme::agent()`) marks what the agent changed or looks
  at, on the timeline, over the video and on the seek line. A label or an icon stands beside it; on the
  seek line, which has no room, the step in the chat names it. Nothing else takes this color.
- **One white button per area**: the action the person came for. All other actions are grey or plain.
- **Space separates, not boxes.** A panel is a flat ground. A raised ground is for things a person
  can press or type in. A card never holds a card.
- **Three text sizes**: 14 for titles, 12 for all text and controls, 11 for times, labels under icons
  and the status bar. Weight and grey make the other steps.

## Sizes

Draw for a window of **1440 × 850**: a 13-inch MacBook with its Dock. Then check 1100 wide and 1920.

| Part | Height |
|---|---|
| Title bar | 40 |
| Panel header | 36 |
| Button, field, choice, list row | 28 |
| List row with a picture or a wave | 40 |
| Status bar | 28 |

- Spacing is 4, 8, 12, 16 or 24. Inside one group 8, between groups 16 to 24. When all gaps are
  equal, the panel reads as one lump: this is the first thing to look for.
- Panel padding is 16 on both sides, and everything in the panel starts on that one line.
- Give the height of the video in pixels before and after each layout change.

## Window

- Title bar, four areas (add or properties, video, agent, timeline) and the status bar.
- **The agent is the main way to work.** Its chat has the whole right side and stays there while the
  person changes a clip. The properties of what is selected take the place of the left panel.
- **The status bar turns each area on and off**: on its left what is on the left and at the bottom,
  on its right what is on the right. A button has an icon and a word, a shortcut in its tooltip and a
  visible "on" state. The same action is in the command palette.
- **Each area hides completely**, the timeline too, and the choice stays after a restart. An area
  opens by itself only when the person's own action needs it.
- **Nothing is lost with an area.** With the timeline hidden, playback, seeking and the time stay
  under the video. With the agent hidden, the status bar shows that it works or waits.
- The agent uses the full height, beside the timeline and not above it.
- One panel has one title and at most one row of tabs.

## Patterns

- **Form**: what the person writes comes first and is the biggest thing. Settings go under it, one
  per row, the name on the left and the control on the right. The button ends the form.
- **Choice**: two to four short options in one row are a segmented control; more is a menu; yes or no
  is a switch. Two segmented controls never stand one under the other without names.
- **Properties**: the title names what is selected. Then groups with a name each, split by a thin
  line, the most used first. A rare group is folded and shows its value in its row.
- **Result list**: one row per result with its own small action. The full-width button belongs to the
  form, not to each result. New results go on top and do not move what the person looks at.
- **Tools of a clip**: the frequent ones have words, the rare ones an icon and a tooltip. Hide what
  does not fit the selection.
- **Long work**: a line that says what happens now, for how long, and how to stop it. The rest of the
  app stays usable. A finished thing says where it is.
- **Money**: the price is on the button that spends it. What is left of the budget is in one place,
  the status bar.
- **Error**: what happened, then the button that repairs it, in the place where it happened.
- **Empty**: one sentence and the one action that fills it.
- **Scroll**: the scrollbar is thin, sits on the edge of the area and shows only while needed. The
  main button of a form is visible without scrolling at 1440 × 850.

## Motion

- What appears takes 150 ms (`parts.rs`): a dialog rises, a popup comes down, a control slides.
- Never make input wait. No motion on close, on hover, on a list item or on a size change.
- Do not fade or move a `.cached()` panel: put `veil` over it.
- A new control stands in its place. An open popup does not play again when its content changes.
- **The agent's layer replays an edit that is already applied.** A moved clip flies and a trimmed
  edge runs in 450 ms; an outline comes in 150 ms, holds and fades in 300 ms; at the end of a turn
  all it touched glows once. With reduce motion the end state shows without motion.

## Agent

Each question stops the person's work. `docs/agents.md` and the Safety rules say what needs a yes;
within them:

- **Do it, show it, let it be undone.** An answer to a question is remembered, so the same question
  does not come twice. After a yes the agent goes on by itself: never "ask again".
- One question at a time, right above the input, with the verb and the price on the button.
- **A spinner means "the app works".** While the agent waits for the person, nothing spins.
- Finished steps fold into one line. The step that runs now is open, with its time.
- The input takes text at any moment, also while the agent works.
- The first change by hand pauses the agent. It goes on from the person's version, never over it.
- What is selected shows in the input, so "make it brighter" has one meaning.
- If footage is missing, make the video without it and say where the gap is.
- **Show the work where it happens**: a cursor with a few words on the change. The layer never delays
  the agent, moves the person's playhead, selection or scroll, or takes the mouse (only the pill
  for changes out of view does). It is never part of the picture. A hand edit or drag clears it.

## Words

- A button is a verb with its object. A state says what is true now. No "please", no "successfully".
- Russian text is about a third longer than English: draw with the Russian text, check both.
- A step or a status says what was done without "I": "Паузы вырезаны". In its chat text the agent
  speaks for itself (`docs/agents.md`).

## Mockups

No code for a new or changed screen until the owner says yes to its mockup.

1. Read the real screen in the code: its labels, states and sizes. Do not invent functions; name
   each new one as a proposal.
2. Draw it in HTML with the colors of `theme.rs`, the icons of `assets/icons` and photographs as
   footage, never drawn pictures.
3. Show the everyday state, the most crowded state, and the state with areas hidden. Add a close-up
   of each part that changed: a full window is too small to read in a chat.
4. Open each PNG and go through the list below. Fix, then show.
5. Send PNG files in the reply, not a link or live HTML. Say what changed and what needs a decision.

## Check before you show or merge

- Blur your eyes: the video first, then one action.
- No cut-off words, no overlap, no text that touches an edge, in Russian and in English.
- The left edges in each panel stand on one line, and the gaps show the groups.
- The keyboard reaches everything, and each icon without a word has a tooltip.
- Nothing can be removed any more without losing a function.
