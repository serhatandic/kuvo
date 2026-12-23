---
name: bugfix
description: Find and fix the real cause of a bug instead of patching its symptom, and question the design when the design is what's wrong. Use it before fixing any bug, crash, regression, flaky test, edge case or wrong behavior in code, and whenever the same area keeps breaking.
---

# Bugfix

A symptom patch makes one report go away and leaves the cause to come back somewhere else. The aim is a fix after which this kind of bug can't happen, not only this one.

Work in two steps: first the diagnosis, then the fix. Don't change product code during the diagnosis.

## Step 1: the diagnosis

1. **Check it still happens.** The code may have changed since the report. If it's already fixed, say what fixed it and stop.
2. **Show the failure.** Reproduce it with a failing test or a concrete trace through the code. If you can't, say what you checked. Don't change code on a guess.
3. **Find where it starts, not where it shows.** Keep asking "why does this happen?" until you reach the place where the wrong state, value or order is first created. Name it in one line, with file and line.
4. **Read what was fixed here before.** Look at the history of these files and at related issues. If this area was fixed two or more times for similar problems, assume the design is wrong until you can show it isn't.
5. **Question the design.** What rule should always hold here, and which part of the code owns it? Can the code represent the wrong state at all? If you wrote this part today, would it work this way? If not, say so plainly.
6. **Find the relatives.** Look for the same cause in sibling code paths, other callers, other platforms and other versions.

Then write the diagnosis:

- the cause in one line, with the evidence;
- the rule that should hold, and why the code lets it break;
- what else has the same cause;
- the fix you recommend: where it goes, why there, what it removes, how big it is, and what it risks for saved data and older versions;
- the smaller fix, if there is one, and which failures it would leave.

**When to stop and wait for an answer:** when whoever gave you the work asked to see the diagnosis first, or when the right fix changes the design, a saved format, a protocol or what the person sees, or is much bigger than the bug sounded. Otherwise go on to step 2.

## Step 2: the fix

1. **Fix it where it starts.** Change the part that owns the cause: the data model, the protocol, the owner of the state.
2. **Know a patch when you write one.** A guard, a retry, a sleep, a longer timeout, a caught and ignored error, a special case or hiding it in the UI is a patch when the cause is elsewhere. Any of them can be right when it sits where the cause is: a retry belongs around a network that really does fail.
3. **Remove what the fix makes unnecessary,** such as older guards and special cases for the same problem.
4. **Test the rule, not only the reported case.** The test fails without the fix, checks behavior and not wording, and covers the relatives you found.
5. **If the work turns out different from the diagnosis, stop and say so.** Don't bend the fix to fit.
6. **Ship a stopgap only when it's agreed.** Mark it as temporary in the code, and say what the real fix is.

## The report

The cause, where you fixed it and why there, what you removed, which other places you checked, how it was tested, and anything left.

Keep the effort in proportion. For a typo or a wrong constant, the diagnosis is one line.
