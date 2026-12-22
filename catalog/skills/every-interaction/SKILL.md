---
name: every-interaction
description: Think an app screen or interaction through from first principles, walk its whole path and design every state it can be in. Use it before designing, building, changing or reviewing any screen, dialog, popover, card, form, list or control in an app, and whenever one feels unfinished or cheap. When the question is what it should be at all, use first-principles before this.
---

# Every interaction

The person using this should feel that someone spent time on it. That feeling rarely comes from how a screen looks when all is well. It comes from the wait, the refusal, the empty list, the way back: the moments nobody looked at.

This skill covers whether something should exist, how it behaves and which states it has. Use a visual design skill for its look and a writing skill for its words, if you have them. In an app that already has a look, that look wins over any advice to be distinctive.

## 1. Start from the person, not from the screen
Answer in a line or two each, before drawing or coding:
- Who gets here, in what moment, with what question or wish?
- What is the least that answers it? What matters only when something is wrong? What belongs somewhere else?
- Should this exist at all? A dialog that opens only to say it can't open, a confirmation for something that can be undone, or a choice the app could make itself: remove it instead of polishing it.

If what's there now has been patched several times, don't patch it again. Put it aside, answer these, then compare.

## 2. Walk the whole path
Go through it step by step as the person would, and write the steps down:
- Getting there, from every place that leads to it.
- Each press and key. What has focus on arrival? What do Enter, Escape, Tab and a click outside do?
- The wait: short, long, and never ending.
- How it ends: where does the result show, and is the person looking there? What would they do next?
- Leaving halfway, and coming back later. Is what they typed or chose still there, above all after a failure?

## 3. Design every state
Go through this list and draw each one that can happen. A state nobody has looked at isn't finished.
- First time, empty, nothing found
- Loading, and partly loaded
- Refused, failed, offline, waiting on something outside
- Not allowed or not available here
- One item, very many, very long names, a narrow window
- Working, just done, undone

For each one:
- The frame keeps its title, its place and roughly its size. Never swap the content for one sentence in an empty shell.
- Say what the app knows: what happened, what still works, when it will be over. A real time, not "in a while".
- One clear next step, as a real control right there. If the app can retry by itself, it does, and says so.
- Nothing jumps when one state turns into another.

## 4. Answer every action
- Something visible happens at once on every press: hover, pressed, focus and busy all have a look.
- Movement only shows what changed: short, interruptible, off when the person asked for reduced motion. No movement for its own sake.
- The same thing looks and works the same everywhere. Use the shared component. If it doesn't fit, improve it for everyone instead of making a second one.
- Every fact and every control appears once.

## 5. Look at it, then take something away
- Run it, or render it, and look at your own pictures of each state: light and dark, narrow and wide, with real names and real amounts of data. Reading the code isn't looking.
- Click through the path once more, as someone in a hurry and as someone seeing it for the first time.
- Then remove one thing. Care shows as restraint: fewer things, each one right. It never means more decoration, more motion or more scope than was asked for.

## When you report
Say in a few lines: what the person comes to do, the path in steps, the states you looked at (with their pictures, if you can show them), what you removed, and what you're still not happy with. Never call a state fine if you haven't looked at it; say you haven't.
