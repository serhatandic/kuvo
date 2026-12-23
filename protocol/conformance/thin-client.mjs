// A client of a box with no rules of its own (#741). It reaches one box as the desktop app does
// (loopback HTTP and the line), sends what the user picked, and keeps what the box said exactly as
// it said it. It makes up no words, keeps no state machine of its own, reads nothing out of text,
// retries nothing, and counts, sorts or filters nothing. Whatever a feature needs beyond that is
// logic still living in the app: thin-client.test.mjs lists each such gap as a test.todo naming its
// Work Queue item.
import { openLine, request } from "./adapter.mjs";

const app = { "x-kuvo-from": "app" };
const segment = value => encodeURIComponent(value);
/** What's there to draw: a value the box sent, 0 and false included. */
const present = value => value !== undefined && value !== null && value !== "";

/** A number in the unit the box gave it (its factor, decimals and name): formatting, not a rule. */
const inUnit = (value, unit) => `${(value / unit.factor).toFixed(unit.decimals)} ${unit.name}`;
/** A row's value as the box gives it: in its unit where it names one. */
const valueWords = row => present(row.value) && typeof row.value !== "boolean"
  ? [row.unit && typeof row.value === "number" ? inUnit(row.value, row.unit) : String(row.value)] : [];

/**
 * The words a row of each Settings kind shows, each the row's own (the contract's kinds, PROTOCOL.md
 * "Settings"). Where the box sends none (a secret's set state, a meter window's share, a flow's
 * steps), nothing is drawn: those are #5620's. `custom` is what only an installed app draws.
 */
const rowWords = {
  switch: () => [],
  choice: row => [row.choices.find(choice => choice.id === row.value)?.title],
  text: row => [present(row.value) ? row.value : row.placeholder],
  number: row => valueWords(row),
  folder: row => [present(row.value) ? row.value : row.placeholder, row.folder?.choose],
  secret: row => [row.placeholder],
  status: row => valueWords(row),
  actions: row => row.actions.map(action => action.title),
  list: row => row.items.length ? row.items.map(each => each.title) : [row.empty],
  meter: row => [row.busy, ...(row.parts ?? []).flatMap(part => [part.title, part.words]),
    ...(row.windows ?? []).map(window => window.title), ...(row.actions ?? []).map(action => action.title)],
  open: () => [],
  steps: () => [],
  custom: () => [],
};
/**
 * Whether a row can be changed, and the box's words for why not: only where it says `can: true`.
 * An action can be run unless it says why not. (As the desktop reads them; the route doesn't say
 * it, #5620.)
 */
const rowState = row => ({ can: row.can === true, why: row.can?.why });
const actionState = action => ({ can: !action.can?.why, why: action.can?.why, confirm: action.confirm });

/** The groups a row's tool steps are in, as the box marks them. */
const stepGroups = groups => groups?.map(group => ({ key: group.key, parts: group.parts, line: group.line, done: group.done, partial: group.partial }));

/**
 * What a client shows, drawn from the box's fields alone. Every word is the box's; where the box
 * sends none, nothing is drawn (never a word of the client's).
 */
export const draw = {
  kinds: Object.keys(rowWords),
  /**
   * A conversation's page, in the box's order (newest first): your message from its parts, each
   * block of the agent's words as the box splits them, the groups the box put its tool steps in
   * with each group's counted line, how a step that stopped with an error says so, and a turn's
   * end in the box's words and tone (none where it says none).
   */
  conversation: open => open.data.map(row => ({
    type: row.type,
    words: row.type === "user" ? (row.metadata?.kuvo?.parts ?? open.parts?.find(each => each.id === row.id)?.parts)?.words
      : row.type === "assistant" ? row.content.filter(part => part.type === "text").map(part => part.text)
        : undefined,
    outcome: row.outcome,
    line: row.line, tone: row.tone,
    groups: stepGroups(row.metadata?.kuvo?.stepGroups),
    stopped: row.metadata?.kuvo?.stopped,
  })),
  /** A tool step heard as it goes (an event of the agents' feed): its row, and the groups the box puts it in. */
  liveStep: event => ({ row: event.data.assistantMessageID, groups: stepGroups(event.data.stepGroups) }),
  /** What a running turn's line says, while the box says it runs: what it's doing, else (an older box) that as one sentence, else that it works. */
  working: open => {
    if (!open.running) return undefined;
    const line = open.activity?.line;
    if (!line) return open.activity?.title ?? open.workingTitle;
    return [[line.verb, line.object].filter(Boolean).join(" "), line.note].filter(Boolean).join(" · ");
  },
  /**
   * What waits over the composer, while the conversation runs or not (`running`, as the box says
   * it): the queue's line and what's offered over it, and each message with its own line, where
   * it's drawn and what's offered on it, each as the box words it for that state.
   */
  queue: (queue, running) => {
    const state = running ? "running" : "idle";
    return {
      line: queue.line, paused: queue.paused, bar: queue.bar?.[state],
      items: (queue.items ?? []).map(each => ({
        id: each.id, words: each.words, line: each.deliveryLine, held: each.held, shownIn: each.shownIn, offered: each.actions?.[state],
      })),
    };
  },
  /**
   * A message of the user's on its way, before any list has it: where it's drawn and what's
   * offered on it, as the box said beforehand (`kuvo/info`). Once a list has it, its row's are.
   */
  sending: (info, running) => ({ shownIn: info.sendingOffer?.shownIn, offered: info.sendingOffer?.actions[running ? "running" : "idle"] }),
  /** Why the box said no, in its words. */
  refusal: answer => answer.json?.message,
  /** What to say beside a change the box didn't save, with what to do with it. */
  unsaved: answer => answer.json?.note,
  /** What's said, before why, of an answer to an ask that didn't reach the box. */
  unanswered: info => info.answerFailed,
  /** An ask's card: its words, where it is among the asks, and its choices. */
  ask: card => ({ kind: card.kind, title: card.title, message: card.message, of: card.of, choices: (card.choices ?? []).map(choice => ({ title: choice.title })) }),
  /** The choice a key (`return`, `escape`) gives on a card, as the box marks it: none where it gives none. */
  keyChoice: (card, key) => card.keys?.[key] === undefined ? undefined : card.choices.find(choice => choice.answer === card.keys[key]),
  /** What a choice the user picked sends: the choice as the card has it. */
  answerOf: choice => ({ answer: choice.answer, ...(choice.item ? { item: choice.item } : {}) }),
  settingsRow: row => {
    const words = rowWords[row.kind];
    if (!words) throw new Error(`No way to draw a ${row.kind} row (${row.id})`);
    return {
      kind: row.kind, title: row.title, line: row.line, words: words(row).filter(present), ...rowState(row),
      actions: [...(row.actions ?? []), ...(row.add ? [row.add] : [])].map(action => ({ title: action.title, ...actionState(action) })),
    };
  },
  account: row => ({
    title: row.title, hint: row.hint,
    lines: (row.connections ?? []).map(each => each.line),
    actions: (row.actions ?? []).map(action => action.label),
  }),
  /**
   * A usage card: its title, and each window's words as the box gives them: a piece that names a
   * moment whole (`words`), the rest their `text`; and its reset as a row's last column says it.
   */
  usageCard: card => ({
    title: card.title, name: card.name, note: card.note,
    lines: card.lines.map(each => ({
      title: each.title,
      words: each.words.map(piece => piece.words ?? piece.text).join(""),
      resets: each.resets?.words,
    })),
  }),
  /**
   * A Work Queue item's history as the box lists it, oldest first: what happened in its words, and
   * each comment with its replies, by their ids among the item's notes.
   */
  history: item => {
    const text = id => item.notes.find(note => note.id === id)?.text;
    return (item.activity ?? []).map(entry => entry.words !== undefined ? { at: entry.at, words: entry.words }
      : { at: entry.at, comment: text(entry.note), replies: (entry.replies ?? []).map(text) });
  },
  /** Where the setup's update stands, as the box says it: nothing where it has no title. */
  setupUpdate: list => list.setupUpdate?.title && { title: list.setupUpdate.title, words: list.setupUpdate.words },
  /** How a computer stands: at its row's right, under its name, and what's offered or said of it. */
  standing: row => ({ status: row.status, line: row.line, older: row.compatibilityNotice, makeMain: row.makeMain?.label }),
  /** An item page's main button, as the box words it. */
  finish: item => item.finish?.title,
  /** A Work Queue list: what it says when it lists nothing, and the rail's count, as the box says them. */
  workQueue: list => ({ empty: list.empty, badge: list.counts?.badge }),
  computer: row => ({ name: row.name, title: row.title, working: row.workingTitle, actions: row.actions.map(action => action.label) }),
  /** A bot's row (what it's doing, else its job; its mark) and its model, as its box words them. */
  bot: bot => ({ name: bot.name, state: bot.now?.state, line: bot.line?.words ?? bot.job, mark: bot.mark?.words, model: bot.modelWords }),
  /**
   * A conversation's Activity, from its one feed as the box sends it (#5196): the dot on its button
   * (`atWork`, the box's one rule: never a bot's other sessions, #5606), each session at work under
   * it with its state, what it left running, and its bot's sessions that ended.
   */
  activity: feed => ({
    dot: feed.atWork,
    sessions: (feed.activity?.sessions ?? []).map(row => ({ session: row.session, state: row.state, subagent: row.subagent })),
    processes: feed.commands.map(command => command.command),
    finished: feed.finished.map(row => ({ session: row.session, state: row.state })),
  }),
  /**
   * A line of counts (Activity's Sessions heading, `activity.words`; its Subagents heading and row,
   * `words` and `rowWords`): the box's pieces one right after the other, its shorter words in a
   * `narrow` place, and which of them wait on you. Nothing where the box sends none.
   */
  counts: (pieces, narrow = false) => {
    const said = (pieces ?? []).map(piece => ({ words: narrow ? piece.short ?? piece.text : piece.text, attention: piece.attention === true }));
    return { line: said.map(piece => piece.words).join(""), attention: said.filter(piece => piece.attention).map(piece => piece.words) };
  },
  /** A conversation's row in a list, and a project's: called what the box calls it. */
  row: facts => ({ title: facts.displayTitle }),
  project: project => ({ name: project.displayName }),
  /**
   * A list as the box cuts it (a project's, Chats, Pinned): its rows in the box's order, and how
   * many more "Show more" adds of how many in all.
   */
  list: (list, sessions) => ({
    rows: list.shown.map(id => draw.row(sessions[id]).title), total: list.total, more: list.more?.count,
  }),
  /** The Subagents tab: those at work and those done, in the box's order. */
  subagentsTab: tab => ({ active: tab.active.map(row => row.session), done: tab.done.map(row => row.session) }),
  /** A subagent's line in the sidebar: its spinner is the box's `atWork`. */
  subagentLine: facts => ({ title: facts.title, atWork: facts.atWork }),
  /**
   * The bell: its number and its dot as the box counts them, and its own rows as it lists them
   * (newest first), each with its words, where it opens, whether it's seen and its one button or
   * progress.
   */
  bell: bell => ({
    count: bell.bellCount, unseen: bell.unseenCount,
    rows: (bell.bell ?? []).map(row => ({
      id: row.id, title: row.title, detail: row.detail, seen: row.seen,
      opens: { computer: row.computer, session: row.session },
      button: row.action?.title, progress: row.progress?.title,
    })),
  }),
};

/** One box, reached as a client reaches it. `record` is its `run/serve.json`. */
export function thinClient(record, { timeout = 30000 } = {}) {
  /** A route's answer as the box gave it: its status and its JSON (or text). */
  const call = async (method, route, body, headers = {}) => {
    const answer = await request(record, method, route, body, { ...app, ...headers }, timeout);
    return { status: answer.status, json: answer.json, text: answer.text };
  };
  const get = route => call("GET", route);

  return {
    /** What the box is, read first: with what to draw while it can't be asked. */
    info: () => get("kuvo/info"),

    // Projects and conversations.
    projects: () => get("kuvo/projects"),
    /** Starts a conversation, with the fields the user picked, on the computer Runs On offered. */
    start: fields => call("POST", "kuvo/sessions", fields),
    /** A message, under the client's own id: `delivery` is what the user picked (`steer`, `queue`). */
    send: (session, message) => call("POST", `kuvo/sessions/${segment(session)}/send`, message),
    /** The conversation as the box opens it: where it is, whether it runs, its newest page. */
    open: (session, limit = 40) => get(`kuvo/sessions/${segment(session)}/open?limit=${limit}`),
    /** The page before one the box gave, by that page's own cursor. */
    earlier: (session, page, limit = 40) =>
      get(`kuvo/agents/api/session/${segment(session)}/message?limit=${limit}&cursor=${segment(page.cursor.next)}`),
    queue: session => get(`kuvo/sessions/${segment(session)}/queue?items=1`),
    /**
     * What waits at this box to reach the conversation, each with the box's line for it
     * (`computer`: the conversation's, where it's on another).
     */
    outbox: (session, computer = "here") => get(`kuvo/sessions/${segment(session)}/delivery?computer=${segment(computer)}`),
    /** A message left with this box, for it to take to the conversation's computer. */
    leave: (session, computer, message) => call("POST", `kuvo/sessions/${segment(session)}/delivery?computer=${segment(computer)}`, message),
    /** Does what's offered on a message that waits here (its `id` names the route), on this list's routes. */
    outboxAction: (session, computer, action, item) => {
      const at = suffix => `kuvo/sessions/${segment(session)}/delivery/${segment(item)}${suffix}?computer=${segment(computer)}`;
      return {
        steer: () => call("POST", at("/steer"), {}),
        now: () => call("POST", at("/now"), {}),
        edit: () => get(at("/edit")),
        remove: () => call("DELETE", at("")),
      }[action.id]();
    },
    /** Saves what the user changed in a message that waits here, from the revision it was opened at. */
    saveOutboxEdit: (session, computer, opened, words) =>
      call("POST", `kuvo/sessions/${segment(session)}/delivery/${segment(opened.id)}/edit?computer=${segment(computer)}`,
        { words, files: opened.files, revision: opened.revision }),
    /** The same, for one in the conversation's queue. */
    saveEdit: (session, opened, words) =>
      call("POST", `kuvo/sessions/${segment(session)}/queue/${segment(opened.id)}/edit`, { words, files: opened.files, revision: opened.revision }),
    /** Does what a queue's action offers (its `id` names the route), on `item` where it's one's. */
    queueAction: (session, action, item) => {
      const queue = `kuvo/sessions/${segment(session)}/queue`;
      const one = item === undefined ? undefined : `${queue}/${segment(item)}`;
      return {
        steer: () => call("POST", `${one}/steer`, {}),
        now: () => call("POST", `${one}/now`, {}),
        edit: () => get(`${one}/edit`),
        remove: () => call("DELETE", one),
        resume: () => call("POST", `${queue}/resume`, {}),
      }[action.id]();
    },
    stop: session => call("POST", `kuvo/sessions/${segment(session)}/stop`, {}),
    /** The conversation's asks, as the box words their cards. */
    asks: session => get(`kuvo/sessions/${segment(session)}/asks`),
    /** Answers an ask with the choice the user picked (`draw.answerOf`). */
    answer: (session, ask, body) => call("POST", `kuvo/sessions/${segment(session)}/asks/${segment(ask)}`, body),
    /** The models the box offers for a new session or a bot. */
    offeredModels: () => get("kuvo/models/offered?refresh=1"),

    /** "Show more" under a list: as far as the cursor the box gave it goes. */
    showMore: (list, cursor) => get(`kuvo/sessions/page?project=${segment(list)}&cursor=${segment(cursor)}`),
    /** Pins a conversation, or archives it, as its menu does. */
    pin: (session, pinned) => call("POST", `kuvo/sessions/${segment(session)}/pin`, { pinned }),
    archive: (session, archived) => call("POST", `kuvo/sessions/${segment(session)}/archive`, { archived }),
    rename: (session, title) => call("POST", `kuvo/sessions/${segment(session)}/rename`, { title }),

    // The sidebar's lists (the rest come on the line: sessions, waiting counts, Runs On, the bell).
    waitingCounts: () => get("kuvo/setup/waiting/counts"),
    atWork: () => get("kuvo/box/at-work"),

    // A conversation's Activity: its one feed, and its Subagents tab.
    activity: session => get(`kuvo/work/background/${segment(session)}`),
    subagents: session => get(`kuvo/work/subagents/${segment(session)}`),

    // Settings.
    settings: () => get("kuvo/settings"),
    settingsPage: section => get(`kuvo/settings/${segment(section)}`),
    /** Changes one row to the value the user gave, against the revision the page was read at. */
    change: (section, row, value) => call("PATCH", `kuvo/settings/${segment(section)}`, { row: row.id, was: row.revision, value }),
    /**
     * Runs one of a row's actions, with the values the user gave its form, against the revision
     * the box gave it: its form's, where it has one (a rule the route doesn't say yet, #5620).
     */
    act: (section, row, action, values) =>
      call("POST", `kuvo/settings/${segment(section)}/${segment(row.id)}/${segment(action.id)}`,
        { was: action.form?.revision ?? row.revision, ...(values === undefined ? {} : { values }) }),

    // Accounts and usage.
    catalog: () => get("kuvo/accounts/catalog?agents=1"),
    limits: () => get("kuvo/agents/api/kuvo/limits"),
    /** Refresh, as the user asks it: the box reads each account again. */
    refreshLimits: () => call("POST", "kuvo/agents/api/kuvo/limits/refresh", {}),

    // Computers.
    computers: () => get("kuvo/computers"),

    // Work Queue.
    workQueue: query => get(`kuvo/work-queue?${query}`),
    item: ref => get(`kuvo/work-queue/items/${segment(ref)}`),
    /** Adds an item under the client's own operation id. */
    addItem: (operation, fields) => call("POST", "kuvo/work-queue/items", { ...fields, operation }),
    updateItem: (operation, ref, fields) =>
      call("PATCH", `kuvo/work-queue/items/${segment(ref)}`, fields, { "x-kuvo-operation": operation }),
    itemFile: (ref, name) => get(`kuvo/work-queue/items/${segment(ref)}/files/${segment(name)}`),
    /** The Work Queue opened: the box starts its rail's count again. */
    seenWorkQueue: () => call("POST", "kuvo/work-queue/seen", {}),

    // Bots.
    bots: () => get("kuvo/bots"),
    makeBot: (request, fields) => call("POST", "kuvo/bots", { ...fields, request }),

    /**
     * Follows routes on the line, as a client does: `topics` names each route. It keeps each
     * topic's last word (a list's state, or an event) as the box sent it; `refused` holds a topic
     * the box ended, and `again` a topic it said to read again. `next(name)` is the topic's next
     * word, for a view that reads again whenever its topic says something; `listen(name, hear)`
     * gives each of its words as it comes, until what it returns is called.
     */
    async follow(topics) {
      const watch = Buffer.from(JSON.stringify(topics)).toString("base64url");
      const line = await openLine(record, `?watch=${watch}`, "kuvo/line", app, 10 * 60 * 1000);
      const seen = { hello: undefined, state: {}, refused: {}, again: {} };
      const waiting = new Set();
      const listeners = new Set();
      const told = name => {
        for (const waiter of waiting) if (waiter.name === name) { waiting.delete(waiter); waiter.resolve(); }
      };
      const reading = (async () => {
        try {
          for await (const frame of line.frames()) {
            if (frame.hello) seen.hello = frame.hello;
            else if (frame.refused !== undefined) seen.refused[frame.t] = frame.refused;
            else if (frame.gap) seen.again[frame.t] = true;
            else if (frame.t !== undefined) {
              seen.state[frame.t] = frame.d;
              for (const each of listeners) if (each.name === frame.t) each.hear(frame.d);
            }
            if (frame.t !== undefined) told(frame.t);
          }
        } catch {
          // (Closed by `close`.)
        }
      })();
      return Object.assign(seen, {
        next: name => new Promise(resolve => waiting.add({ name, resolve })),
        listen: (name, hear) => {
          const listener = { name, hear };
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
        close: async () => { line.close(); await reading; },
      });
    },
  };
}
