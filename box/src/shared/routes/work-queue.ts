import { PENDING_COMPUTERS } from "./list-computers";
import { OFFLINE_EDIT_ANSWERS } from "./ownership";
// The Work Queue (PROTOCOL.md, "Per area"): an owner's view and its events, one item whole,
// what `#n` refs name, the statuses, priorities and labels, and what you do from a client. Times
// are milliseconds since 1970.

import { any, bool, BYTES, type Infer, list, map, nullable, number, object, oneOf, type RouteShape, string, words } from "../shape";
import { SAVE_RECEIPT } from "./setup-save";

export const LABEL_RESTORE_ROUTE = "kuvo/work-queue/labels/restore";
export const LABEL_RESTORE_FEATURE = "work-queue.labels.restore";
export const LABEL_RESTORE_PREVIEW_FEATURE = "work-queue.labels.restore.preview";
export const LABEL_RESTORE_RESULT = object({
  restored: number, alreadyPresent: number, conflicts: number,
  details: list(object({ id: string, reason: string })), "save?": SAVE_RECEIPT, "provisional?": bool,
});
const MESSAGE = object({ message: string });

// (You, an agent, or another shape kept as it came: an outside tracker's change, later.)
const WHO = oneOf(object({ user: bool }), object({ session: string, name: string }), map(any));
const STAMP = object({ at: number, by: WHO });
/** A note or a comment; a reply names the comment it answers by when that was written. */
const NOTE = object({ at: number, by: WHO, text: string, "id?": string, "number?": number, "replyTo?": number });
const MENTION = object({ start: number, end: number, number, item: string });
const MENTION_RANGE = object({ start: number, end: number, number });
const ITEM_RELATION = object({ id: string, kind: string, title: string, "number?": number });
/** Activity history. An edit can name its fields (and what its properties became, `values`), a stop
 * the affected session, and a link added or taken off the other item and how they're linked. */
const EVENT = object({ at: number, by: WHO, kind: string, "from?": string, "to?": string, "top?": bool, "fields?": list(string), "values?": map(any), "item?": string, "relation?": string, "session?": string, "fromLabel?": string, "toLabel?": string, "noteId?": string });
const PROGRESS = object({ "value?": number, "note?": string });

/** An outside source's item (an issue or a pull request), named by its ref, never numbered; `name`
 * is what a client shows (`kuvo-ai#12`). */
const SOURCE = object({ kind: string, ref: string, "url?": string, "host?": string, "id?": string, "name?": string });
/** Where its issue or pull request stands on GitHub, as last read, and since when: open, draft,
 * completed, not_planned, merged or closed (a newer box may say more); `gone` when it couldn't be
 * read since (Done then, its mark drawn dimmed); `checked`, when another computer last asked GitHub
 * of it. */
const SEEN = object({ state: string, at: number, "checked?": number, "gone?": bool });
/** Another of your computers, the one an item is on. */
const COMPUTER = object({ key: string, name: string, kind: words("mac", "machine"), "id?": string });

/** A status, as the box lists them, in order; `closed` for Done and Canceled. */
export const QUEUE_STATUS = object({ id: string, name: string, closed: bool });
export const QUEUE_PRIORITY = object({ id: string, name: string });
/** A label; `color` one of the looks' names (graphite for one a client doesn't know). */
export const QUEUE_LABEL = object({ id: string, name: string, color: string });
/** Who an item is, or may be, for: a bot (`look`, its face, in the list of those it may be for) or a
 * coding agent. */
const ASSIGNEE = object({ kind: words("bot", "agent"), id: string, name: string, "look?": any });
/** What whoever asked may do to an item (a client's view and answers; not what's told between
 * computers): change its title and description; where it stands among the open statuses, its
 * priority, labels, assignee, due day and place; close it (Done, Canceled); delete it; bring it back. */
const CAN = object({ edit: bool, set: bool, assign: bool, close: bool, delete: bool, restore: bool, "attach?": bool, "why?": string });

/** An item as a list shows it: everything but its body and notes (how many, and the last). */
const NUMBER_ALIASES = list(object({ setup: string, name: string, number }));

export const QUEUE_ITEM = object({
  id: string,
  /** A sub-item's parent (by id), and a parent's sub-items, how many are done of all (a list's rows). */
  "parent?": string,
  "subItems?": object({ done: number, all: number }),
  /** Where a list's row is drawn, as the box placed it: the listed row it sits under (by id), in
   * that row's lane whatever its own status, and how far under (1, right under it). None: at the top
   * of its own status's lane. A closed parent holds only sub-items in its own status; where parents
   * go round in a ring, none of them is under another. */
  "under?": string,
  "depth?": number,
  "number?": number,
  "numberPending?": bool,
  "numberAliases?": NUMBER_ALIASES,
  "mentionTargets?": list(string),
  "wanted?": number,
  owner: string,
  title: string,
  status: string,
  order: number,
  priority: string,
  labels: list(string),
  "assignee?": ASSIGNEE,
  /** The day it's due, `YYYY-MM-DD`. */
  "due?": string,
  /** Its due day is past, as the box asked counts days, and it's open. */
  "overdue?": bool,
  "can?": CAN,
  "progress?": PROGRESS,
  /** The conversations at work on it; `computer`, the key of the one each is on (#5340). */
  sessions: list(object({ session: string, title: string, working: bool, "computer?": string })),
  noteCount: number,
  "lastNote?": NOTE,
  fileCount: number,
  linkCount: number,
  "handedBy?": string,
  "source?": SOURCE,
  "seen?": SEEN,
  "keptIn?": string,
  "struck?": bool,
  "closesOn?": string,
  /** What a client shows in place of its status while GitHub makes it Done ("Merged on GitHub"). */
  "doneAs?": string,
  "handing?": object({ to: string, name: string }),
  "computer?": COMPUTER,
  created: STAMP,
  updated: STAMP,
  "doneAt?": number,
  "removed?": STAMP,
  /** A change made on the box asked waits for the main computer (by name), away now: it's made
   * there once it's back (#5340). */
  "waitingFor?": string,
});

/** An item whole. One on another of your computers says `told`: false, read whole there (its box
 * answered the box asked); true, as that computer last told it, without what only it keeps.
 * `partial`: that computer answers, but this read didn't bring the rest; read again. */
export const QUEUE_ITEM_WHOLE = object({
  ...QUEUE_ITEM.object,
  "told?": bool,
  "partial?": bool,
  body: string,
  notes: list(object({ ...NOTE.object, "mentions?": list(MENTION) })),
  "bodyMentions?": list(MENTION),
  /** Its links to other items; a mention of one that's linked too, or mentioned already, is left out. */
  "itemRelations?": list(ITEM_RELATION),
  "canLinkItems?": bool,
  "canEditNotes?": bool,
  events: list(EVENT),
  files: list(object({ name: string, size: number, type: string, "at?": number, "id?": string, "anchor?": string, "sha256?": string })),
  links: list(object({ url: string, "title?": string, "kind?": string, "ref?": string })),
  handed: list(object({ from: string, to: string, at: number })),
});

/** An owner in a view: what it is, its title, the bot it is, and who started it. */
export const QUEUE_OWNER = object({ owner: string, kind: words("bot", "session", "group", "you"), title: nullable(string), "bot?": object({ id: string, name: string }), "startedBy?": string });

/** A view's counts (`counts=1`), of the items it lists (those a search left): how many are open,
 * of each status, priority and label (by its id, every one of the view's), from each outside source
 * (by its kind), on each computer (by its key, this box's own too), and how many are deleted. */
export const QUEUE_COUNTS = object({ open: number, statuses: map(number), priorities: map(number), labels: map(number), sources: map(number), computers: map(number), removed: number,
  /** Open items across the owner's queue before search or filters; label ids include zero counts.
   * Count all known rows, including those in incomplete pre-migration summaries (whose
   * omitted rows are reported by each computer's untold). Older boxes may omit these counts. */
  "open_total?": number, "labels_open?": map(number),
  /** Status totals after status narrowing; statuses itself ignores that narrowing. */
  "selected_statuses?": map(number),
  /** The Open chip's count, before status narrowing but after other narrowings. */
  "open_matching?": number,
  /** Each status's lane as the list draws it: its sub-items under a parent in another lane are
   * counted there (`under`), not in their own. */
  "lanes?": map(number),
  /** When each Needs you item on the box asked last changed (ms), all of them: what a badge counts. */
  "needsYouAt?": list(number) });

/** An owner's view; with `counts=1`, its counts too (of all of it, however far it lists); with `q`,
 * only what the words are in. Comma-separated statuses combine with labels and other filters
 * (removed lists Deleted). With `rows=n` each status (and Deleted, `removed`) lists its first
 * n, `more=done:300,…` further for some, and `more` says how many each has beyond what's listed:
 * a client asks further as it's scrolled. The main keeps the list and other computers read its
 * copy; only pre-migration items use last-told summaries, `untold` saying how much was left out. `newest=1` lists what's closed latest first. */
export const QUEUE_VIEW = object({ ...PENDING_COMPUTERS, owner: string, statuses: list(QUEUE_STATUS), priorities: list(QUEUE_PRIORITY), labels: list(QUEUE_LABEL),
  /** The colours a label may be (the looks' names), in the order a picker offers them. */
  colors: list(string),
  assignees: list(ASSIGNEE),
  /** What an item added with nothing said starts as. */
  new: object({ status: string, priority: string }),
  /** The day it is on the box asked (`YYYY-MM-DD`): what `overdue` goes by, and what a client counts days from. */
  today: string,
  /** The filters it was asked with, as taken. */
  "filters?": object({ "computers?": list(string), "sources?": list(string), "owners?": list(string), "labels?": list(string), "statuses?": list(string) }),
  items: list(QUEUE_ITEM), owners: list(QUEUE_OWNER), removed: list(QUEUE_ITEM),
  computers: list(object({ ...COMPUTER.object, at: number, "away?": number, "untold?": number })), "counts?": QUEUE_COUNTS, "q?": string,
  "more?": map(number) });

const REF_FACTS = object({ id: string, "number?": number, "numberPending?": bool, "numberAliases?": NUMBER_ALIASES, "source?": SOURCE, "seen?": SEEN, "struck?": bool, "closesOn?": string, title: string, status: string, owner: string, "removed?": bool, "computer?": COMPUTER });
const REFS = object({ refs: map(nullable(REF_FACTS)), "aliases?": map(list(REF_FACTS)) });

// An item on another of your computers that couldn't be changed there now: 409, a computer that
// doesn't take it from another box (changed there); 503, one that isn't answering.
const ON_ANOTHER = object({ message: string, computer: COMPUTER });

export const WORK_QUEUE_ROUTES: RouteShape[] = [
  // An owner's view (`owner=ses_…|grp_…|usr_you|all`), across your computers; `q`, filters and `counts=1`.
  { route: "GET kuvo/work-queue", feature: "work-queue", answers: { 200: QUEUE_VIEW } },
  { route: "GET kuvo/work-queue/events", feature: "work-queue", answers: { 200: QUEUE_VIEW } },
  // The provider API carried through the coding agents' bridge for Work Queue GitHub sign-in.
  { route: "GET api/integration/github-work-queue", feature: "sign-in.methods", answers: { 200: object({ location: object({ directory: string }), data: any }) } },
  { route: "POST api/integration/github-work-queue/connect/oauth", feature: "sign-in.methods", answers: { 200: object({ location: object({ directory: string }), data: any }) } },
  { route: "GET api/integration/github-work-queue/connect/oauth/:attempt", feature: "sign-in.methods", answers: { 200: object({ location: object({ directory: string }), data: any }) } },
  { route: "DELETE api/integration/github-work-queue/connect/oauth/:attempt", feature: "sign-in.methods", answers: { 200: any } },
  // The agents' `queue_…` tools (MCP definitions) and their instructions, for a tool server to list.
  { route: "GET kuvo/work-queue/tools", feature: "work-queue", answers: { 200: object({ tools: list(any), instructions: string }) } },
  // Runs an agent's `queue_…` call (`{name, arguments, session}`), only while that session is making it.
  { route: "POST kuvo/work-queue/tools", feature: "work-queue", answers: { 200: object({ text: string, isError: bool, "save?": SAVE_RECEIPT }), 503: object({ retryToolCall: bool, message: string }) } },
  // What each ref names (`refs=243,12`: a `#n`, an id or a `gh:` issue), for chips; null for one unknown.
  { route: "GET kuvo/work-queue/refs", feature: "work-queue", answers: { 200: REFS } },
  // Refs as a list (`{refs}`), or `{text}` → the `#n` mentions in a description (UTF-16 ranges).
  { route: "POST kuvo/work-queue/refs", feature: "work-queue", answers: { 200: oneOf(REFS, object({ mentions: list(MENTION_RANGE) })) } },
  { route: "GET kuvo/work-queue/labels", feature: "work-queue.edit", answers: { 200: object({ labels: list(QUEUE_LABEL) }) } },
  // Adds (`{add, color?}`), changes (`{change, name?, color?}`) or removes (`{remove}`) a label.
  { route: "POST kuvo/work-queue/labels", feature: "work-queue.edit", answers: { 200: object({ labels: list(QUEUE_LABEL), "label?": QUEUE_LABEL }) } },
  // Restores saved label definitions with their ids through the main computer (`{library, force?}`).
  { route: `POST ${LABEL_RESTORE_ROUTE}`, feature: LABEL_RESTORE_FEATURE, answers: {
    200: LABEL_RESTORE_RESULT, 400: MESSAGE, 403: MESSAGE, 409: MESSAGE, 503: MESSAGE,
  } },
  // Previews a label restore without saving it; answered by the main computer.
  { route: `GET ${LABEL_RESTORE_ROUTE}`, feature: LABEL_RESTORE_PREVIEW_FEATURE, answers: {
    200: LABEL_RESTORE_RESULT, 400: MESSAGE, 403: MESSAGE, 409: MESSAGE, 503: MESSAGE,
  } },
  // Adds an item; send a client operation id (`x-kuvo-operation`) and reuse it on a retry.
  { route: "POST kuvo/work-queue/items", feature: "work-queue.edit", answers: { ...OFFLINE_EDIT_ANSWERS, 200: oneOf(object({ item: QUEUE_ITEM }), OFFLINE_EDIT_ANSWERS[200]) } },
  // Imports items from Markdown backlog files on the box (`{owner, files}`), keeping their numbers where free.
  { route: "POST kuvo/work-queue/import", feature: "work-queue", answers: { 200: object({ added: number, byStatus: map(number), waiting: number, skipped: list(string), said: string }) } },
  // One item whole, by id or number; one on another computer is read from there (`told: false`) when it can be.
  { route: "GET kuvo/work-queue/items/:item", feature: "work-queue", answers: { 200: object({ item: QUEUE_ITEM_WHOLE }) } },
  // An item's file; one on another computer comes from there, 4 MB at most, else 413.
  { route: "GET kuvo/work-queue/items/:item/files/:name", feature: "work-queue.attachments", answers: { 200: BYTES, 409: ON_ANOTHER, 413: object({ message: string, "computer?": COMPUTER }), 502: ON_ANOTHER, 503: ON_ANOTHER } },
  // Changes only what's sent; one kept on another computer is changed there by its box.
  // With work-queue.notes.edit, send one of {noteEdit:{id,text}} or {noteDelete:{id}}, by the note id from GET.
  // Only clients may use the route; the user can edit or delete any note. Do not combine with other changes or a base revision.
  { route: "PATCH kuvo/work-queue/items/:item", feature: "work-queue.edit", answers: { ...OFFLINE_EDIT_ANSWERS, 200: oneOf(object({ item: QUEUE_ITEM, "itemRelationApplied?": bool, "inlineImagesApplied?": bool }), OFFLINE_EDIT_ANSWERS[200]), 409: oneOf(ON_ANOTHER, OFFLINE_EDIT_ANSWERS[409], MESSAGE), 503: ON_ANOTHER } },
  // Brings a deleted item back (kept 30 days).
  { route: "POST kuvo/work-queue/items/:item/restore", feature: "work-queue.edit", answers: { 200: object({ item: QUEUE_ITEM }), 409: ON_ANOTHER, 503: ON_ANOTHER } },
  // Deletes an item (kept 30 days); one on its way to another computer has its hand-off called off.
  { route: "DELETE kuvo/work-queue/items/:item", feature: "work-queue.edit", answers: { ...OFFLINE_EDIT_ANSWERS, 200: oneOf(object({ item: QUEUE_ITEM }), OFFLINE_EDIT_ANSWERS[200]), 409: oneOf(ON_ANOTHER, OFFLINE_EDIT_ANSWERS[409]), 503: ON_ANOTHER } },
];



export type QueueCounts = Infer<typeof QUEUE_COUNTS>;
