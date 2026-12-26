---
title: Agents
description: The coding agents Kuvo runs, signed in with your own plans, and how much of each plan is left.
updated: 2026-12-26
---

Kuvo runs these coding agents as their makers built them, with your own subscriptions:

| Agent | Sign in with |
|---|---|
| Claude Code | Your Claude plan, or Anthropic Console |
| Codex | ChatGPT, or an OpenAI API key |
| Grok Build (called Cursor until November 2026) | Your Grok Build plan, or a Grok Build API key |
| Antigravity | Google |
| OpenCode | An API key for a provider, or free models with no account |

## Sign in

Open **Settings › Accounts** (⇧⌘K) and choose **Add Account…**. Kuvo installs the agent first if it isn't there yet. New versions are in **Settings › Updates**. Signing in opens the maker's page in your browser. Some show a code to enter there.

Each computer has its own sign-ins, all on this one page. With several computers, **Add Account…** asks which one to sign in on. An account that's signed out somewhere says on which computer, with **Sign In…** beside it. Its **…** menu signs it in on the computers that don't have it.

## Pick a model

Every session picks its agent and model in the message field's model menu (⇧⌘M). To set what new sessions start with, open **Settings › Sessions**: it counts on all your computers.

<!-- picture: the usage circles at the foot of the sidebar with one card open -->

## Usage circles

At the foot of the sidebar, each account you're signed in to has a circle that fills as you use your plan's limits. An agent signed in with two accounts shows one circle, for the account closest to its limit. When there are more than fit, **+** with a number opens the rest.

Rest the pointer on a circle to see how much of each limit is left and when it resets. If your plan has a reset to spend, choose **Use a Reset**.

Click a circle to keep the card open. Pick an account, then drag the mark on its five-hour or weekly bar to set how much you can use before Kuvo pauses new turns. Each step is 5%. Drag all the way right to turn pausing off. Click outside to close the card.

When a limit is reached, you don't have to wait for the reset: [continue with another agent](/docs/sessions/#continue-with-another-agent) in the same conversation.

**A plan is almost used up**, under **Settings › Notifications**, tells you when you have less than 10% left. It's on or off for all your computers.

**Insights** (⌃6) looks back at where your usage went, by bot, provider, model and computer.

You can also ask any agent: "How much did I use this week?", "What used most of my Claude limit today?" or "How much did this session cost?" It answers with the numbers from **Insights**. The price is what the tokens cost at the provider's list price, not a bill. No provider says how much of a limit one session used, so an agent can't either.
