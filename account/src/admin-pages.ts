import { DAY, iso } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { html } from "./html.ts";
import { failureRun, openingProblem, salesOpen } from "./owner-settings.ts";
import { downloadLink } from "./mail.ts";
import { listPauses, listProviderPauses } from "./pauses.ts";
import { PLAN_IDS, PLANS, type PlanId } from "./plans.ts";
import { RELEASE_LISTS, type ReleaseList } from "./release-lists.ts";
import { releaseMailState, type ReleaseMailState } from "./release-mail.ts";
import { overview, salesState } from "./sales.ts";
import type { Signedin } from "./sessions.ts";
import { activeAlerts } from "./spikes.ts";

// Local copies of the website's type and surface tokens. No remote assets on private pages.
const style = `
:root{color-scheme:light;--bg:#f5f5f7;--surface:#fff;--fg:#111114;--fg-2:#52525b;--border:rgb(17 17 22/.08);--accent:#0a7aff}
@media(prefers-color-scheme:dark){
  :root{color-scheme:dark;--bg:#111113;--surface:#1c1c21;--fg:#f4f4f6;--fg-2:#a1a1aa;--border:rgb(255 255 255/.08);--accent:#1d7ef5}
}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:1rem/1.5 "Inter Variable",-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;font-variant-numeric:tabular-nums}
main{max-width:64rem;margin:0 auto;padding:2rem clamp(1rem,4vw,3rem)}
header,nav,.line,.summary,dl>div,footer{display:flex;align-items:center;justify-content:space-between;gap:1rem;flex-wrap:wrap}
header{padding-bottom:1rem;border-bottom:1px solid var(--border)}
header b{font-size:1.25rem;letter-spacing:-.03em}
nav{gap:1.5rem}
nav a,button.link,a{color:var(--fg-2);text-underline-offset:.3em}
nav a{text-decoration:none;padding:.4rem 0;border-bottom:2px solid transparent}
nav a[aria-current]{color:var(--fg);border-color:var(--accent);font-weight:600}
a:hover,button.link:hover{color:var(--fg);text-decoration:underline}
h1{font-size:clamp(2rem,4vw,2.6rem);letter-spacing:-.04em;line-height:1.15;margin:0}
h2{font-size:1.15rem;letter-spacing:-.02em;margin:0}
.line{margin:2.5rem 0 1.5rem}
.switch p{font-weight:400;overflow-wrap:anywhere}
.switch>div{min-width:0;flex:1 1 20rem}
.switch form{display:grid;gap:.75rem}
.switch form a{font-size:1rem;text-align:center}
.switch form a:not(.button){font-weight:400}
.summary{margin-bottom:1.6rem;font-size:1.35rem;font-weight:600}
p,small,footer,th{color:var(--fg-2);font-size:.93rem}
p{margin:.35rem 0 0}
section{background:var(--surface);border:1px solid var(--border);border-radius:1rem;padding:1.4rem 1.6rem}
.grid{display:grid;grid-template-columns:1fr 1fr;gap:1rem;margin-bottom:1rem}
dl{margin:.75rem 0 0}
dl>div,td,th{padding:.75rem 0;border-top:1px solid var(--border)}
dl>div:last-child{padding-bottom:0}
dd{margin:0;font-weight:600}
button,input{font:inherit}
button{font-size:1rem;border:none;border-radius:2rem;font-weight:600;background:#0066e0;color:#fff;padding:.65rem 1.15rem;cursor:pointer}
a.button{display:inline-block;border-radius:2rem;font-weight:600;background:#0066e0;color:#fff;padding:.65rem 1.15rem;text-decoration:none}
button:hover,a.button:hover{filter:brightness(.92);color:#fff;text-decoration:none}
button.link{font-weight:400;padding:0;background:none}
:focus-visible{outline:3px solid var(--accent);outline-offset:3px}
footer{margin-top:2rem}
.rentals{overflow:auto;margin-top:1rem}
table{width:100%;text-align:left;border-collapse:collapse;white-space:nowrap}
td,th{padding-right:1.25rem}
td:last-child,th:last-child{padding-right:0}
th{border:0;font-weight:500}
td small{display:block}
td[data-label="Last refusal"]{white-space:normal;overflow-wrap:anywhere;min-width:8rem}
.login{max-width:32rem;margin:9vh auto}
.login h1{font-size:1.6rem;margin-bottom:1rem}
input{display:block;background:var(--bg);color:inherit;border:1px solid var(--fg-2);border-radius:.5rem;padding:.7rem;width:100%;margin:.4rem 0 1rem}
.login form{margin:1rem 0}
.login button{display:block;margin-top:1rem}
@media(max-width:42rem){
  .grid{grid-template-columns:1fr}
  table,tbody{display:block;white-space:normal}
  thead{position:absolute;clip-path:inset(100%)}
  tr{display:grid;gap:.5rem;padding:1rem 0}
  tr+tr{border-top:1px solid var(--border)}
  tr:first-child{padding-top:0}
  tr:last-child{padding-bottom:0}
  td{display:flex;justify-content:space-between;gap:.5rem;border:none;padding:0;text-align:right;overflow-wrap:anywhere}
  td:first-child{font-weight:600}
  td[data-label]::before{content:attr(data-label);color:var(--fg-2);text-align:left;flex-shrink:0}
  main,section{padding:1rem}
  nav{width:100%;order:3;gap:.6rem}
  .summary{font-size:1.1rem}
  .line{margin:1.5rem 0 1rem;gap:.5rem}
}
`;

function escape(value: string): string {
  return value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

export function loginPage(siteKey: string, challenge: string | null = null, error = ""): Response {
  const fields = challenge
    ? `<p>Check your mail for an 8-character code. It expires in 10 minutes.</p><br>
       <input type="hidden" name="challenge" value="${escape(challenge)}">
       <label>Sign-in code<input name="code" autocomplete="one-time-code" required maxlength="40"></label>
       <button>Sign in</button>`
    : `<label>Email address<input name="email" type="email" autocomplete="email" maxlength="254" required></label>
       <script src="https://challenges.cloudflare.com/turnstile/v0/api.js" async defer></script>
       <div class="cf-turnstile" data-size="flexible" data-sitekey="${escape(siteKey)}"></div><button>Send code</button>`;
  return html(`<main class="login"><section><h1>Sign in to Kuvo</h1>${error ? `<p role="alert">${escape(error)}</p>` : ""}
    <form method="post" action="/v1/signin/web">${fields}</form>
    ${challenge ? '<a href="/v1/signin/web">Request a new code</a>' : ""}</section></main>`,
    200, { title: "Sign in to Kuvo", style, noindex: true, form: true, turnstile: !challenge });
}

function utc(time: number): string {
  return iso(time).slice(0, 16).replace("T", " ");
}

function rows(title: string, entries: [string, number | string][], note = ""): string {
  return `<section><h2>${title}</h2>${note ? `<p>${note}</p>` : ""}<dl>${entries.map(([key, value]) =>
    `<div><dt>${key}</dt><dd>${escape(String(value))}</dd></div>`).join("")}</dl></section>`;
}

function summary(deps: Deps): string {
  const { accounts, openRentals, salesByPlan, licences, includedLicences, feedback } = overview(deps);
  const coverage = feedback.since > deps.clock.now() - 30 * DAY
    ? `Counts start on ${utc(feedback.since)} UTC. Earlier messages aren’t included.` : "";
  return `<div class="summary"><span>${accounts} ${accounts === 1 ? "account" : "accounts"}</span>
    <span>${openRentals} open ${openRentals === 1 ? "rental" : "rentals"}</span></div>
    <div class="grid">${rows("Active plans", PLAN_IDS.map(id =>
      [PLANS[id].name, salesByPlan[id].monthly + salesByPlan[id].yearly]))}
    ${rows("Work licences", [["Included with a plan", includedLicences], ["Monthly", licences.monthly], ["Yearly", licences.yearly]])}</div>
    ${rows("Feedback received", [["Last 24 hours", feedback.day], ["Last 7 days", feedback.week], ["Last 30 days", feedback.month]], coverage)}`;
}

const refunds = { due: "Pending", done: "Refunded", nothing: "Nothing to refund", manual: "Manual review" };

function rentalList(deps: Deps, page: number): string {
  const size = 50;
  const list = deps.db.all<{ id: string; plan: PlanId; created_at: number; phase: string; grant_id: string | null;
    failure: string | null; failure_detail: string | null; refund: keyof typeof refunds | null }>(
    `SELECT s.id, s.plan, s.created_at, r.phase, h.grant_id, r.failure, r.failure_detail, r.refund FROM rentals r
      JOIN sandboxes s ON s.id = r.sandbox_id JOIN holds h ON h.id = s.hold_id
      ORDER BY s.created_at DESC, s.id LIMIT ? OFFSET ?`, size + 1, page * size);
  const previous = page > 0 ? `<a href="/admin/rentals?page=${page - 1}">Newer rentals</a>` : "";
  const next = list.length > size ? `<a href="/admin/rentals?page=${page + 1}">Older rentals</a>` : "";
  if (!list.length) return `<section><p>${page ? "No more rentals." : "No rentals yet."} ${previous}</p></section>`;
  return `<section class="rentals" aria-label="Rental history" tabindex="0"><table>
    <thead><tr><th>Rental</th><th>Started (UTC)</th><th>State</th><th>Last refusal</th><th>Refund</th></tr></thead>
    <tbody>${list.slice(0, size).map(row => `<tr><td>${PLANS[row.plan].name}<small>${escape(row.id.slice(0, 12))}</small></td>
      <td data-label="Started (UTC)">${utc(row.created_at)}</td><td data-label="State">${escape(row.phase.replaceAll("_", " "))}</td>
      <td data-label="Last refusal">${escape(row.failure_detail ?? row.failure?.replaceAll("_", " ") ?? "Not recorded")}</td>
      <td data-label="Refund">${row.refund ? refunds[row.refund] : row.grant_id ? "No payment" : "Not recorded"}</td></tr>`).join("")}</tbody></table>
    ${previous || next ? `<div class="line">${previous}${next}</div>` : ""}</section>`;
}

/** Only show the pauses that stop this sale. */
function pauseLines(deps: Deps, sale: "rentals" | "licence"): string[] {
  return listPauses(deps, 50, sale).filter(pause => pause.endedAt === null)
    .map(pause => `<p>Sales paused at ${utc(Date.parse(pause.startedAt))} UTC. ${escape(pause.reason)}</p>`);
}

/** The work licence's own switch: rentals and their providers don't come into it. */
function licence(deps: Deps, owner: Signedin, hidden: string): string {
  const on = salesOpen(deps, "licence", owner.accountId);
  const problem = openingProblem(deps, "licence");
  const pauses = pauseLines(deps, "licence");
  const hint = problem ?? (deps.config.creem.mode === "test" ? "Payments are in test mode. Only the owner can use checkout."
    : "Licences already bought keep working when this is off.");
  return `<section class="summary switch"><div><h2>The work licence is ${on ? "on sale" : "not on sale"}${on && pauses.length ? ", but sales are paused" : ""}</h2>
    <p>${hint}</p>${pauses.join("")}</div>
    ${problem && !on ? "" : `<form method="post" action="/admin/licence">${hidden}
      <button name="enabled" value="${on ? "off" : "on"}">${on ? "Stop selling the licence" : "Sell the licence"}</button></form>`}</section>`;
}

function rentals(deps: Deps, owner: Signedin, hidden: string, page: number): string {
  const run = failureRun(deps);
  const on = salesOpen(deps, "rentals", owner.accountId);
  const providerPauses = listProviderPauses(deps).filter(pause =>
    pause.endedAt === null && pause.kind !== "failures" && deps.providers.pauseApplies(deps.db, pause));
  const problem = openingProblem(deps, "rentals");
  const pauses = pauseLines(deps, "rentals");
  const hint = problem ?? (deps.config.creem.mode === "test" ? "Payments are in test mode. Only the owner can use checkout."
    : run ? "" : "Existing rentals keep running when paid sales are off.");
  const state = on
    ? (pauses.length || salesState(deps).providersPaused ? "New paid rentals are on, but sales are paused" : "New paid rentals are on")
    : (deps.providers.enabled() ? "New paid rentals are off. Grants and checkouts already opened still start." : "New paid rentals are off.");
  return `<section class="summary switch"><div><h2>${state}</h2>
    ${run ? `<p>Sales paused at ${utc(run.started_at)} UTC. ${escape(run.reason)}.</p>` : ""}
    ${hint ? `<p>${hint}</p>` : ""}
    ${providerPauses.map(pause => `<p>${escape(pause.provider)} paused at ${utc(Date.parse(pause.startedAt))} UTC. ${escape(pause.reason)}</p>`).join("")}
    ${activeAlerts(deps).filter(alert => alert.kind === "provider_scope").map(alert => `<p>${escape(alert.summary)}. Last seen at ${utc(Date.parse(alert.seenAt))} UTC.</p>`).join("")}
    ${pauses.join("")}</div>
    ${problem && !on ? "" : `<form method="post" action="/admin/rentals">${hidden}
      ${run ? `<input type="hidden" name="failureRun" value="${escape(run.id)}">` : ""}
      ${on ? '<button name="enabled" value="off">Turn off paid rentals</button>' : ""}
      ${!problem && (!on || run) ? `<button name="enabled" value="on">${run ? "Reopen" : "Turn on"} paid rentals</button>` : ""}
    </form>`}</section>
    ${licence(deps, owner, hidden)}
    ${rentalList(deps, page)}`;
}

function health(): string {
  const seconds = Math.floor(process.uptime());
  const uptime = `${Math.floor(seconds / 86400)}d ${Math.floor(seconds / 3600) % 24}h ${Math.floor(seconds / 60) % 60}m ${seconds % 60}s`;
  return rows("Account service", [["Uptime", uptime], ["Node.js", process.version]]);
}

const count = (n: number) => n.toLocaleString("en-US");
const people = (n: number) => `${count(n)} ${n === 1 ? "person" : "people"}`;

function releaseMail(deps: Deps, owner: Signedin, hidden: string, confirming: boolean, problem: string): string {
  const state = releaseMailState(deps);
  const { phase, nextTotal, testedAt } = state;
  const { perMinute, perDay, perMonth } = deps.config.releaseMail;
  const act = (what: string, label: string, style = "") => `<button name="do" value="${what}"${style}>${label}</button>`;
  const quiet = ' class="link"';
  const head = (title: string, lines: string[], controls = "") => `<section class="summary switch"><div><h2>${title}</h2>
    ${lines.map(line => `<p>${line}</p>`).join("")}</div>
    ${controls ? `<form method="post" action="/admin/release">${hidden}${controls}</form>` : ""}</section>`;
  const alert = problem ? `<section class="summary" role="alert"><p>${escape(problem)}</p></section>` : "";

  const ses = deps.config.mailer === "ses";
  const limits: [string, string][] = [
    [ses ? "Last 24 hours" : "Today (UTC)", `${count(state.used.day)} of ${count(perDay)}`],
    ["Last 31 days", `${count(state.used.month)} of ${count(perMonth)}`],
    ["A minute", `up to ${count(perMinute)}`],
  ];
  const pace = rows("Pace", limits, ses
    ? "These limits count release emails only. Check the sending quota in Amazon SES and leave room for sign-in codes."
    : "The rest of Resend’s limits stays free for sign-in codes. RELEASE_MAIL_PER_DAY and RELEASE_MAIL_PER_MONTH set these.");
  const who = rows("Who gets which", (Object.keys(RELEASE_LISTS) as ReleaseList[]).map((version) =>
    [`${RELEASE_LISTS[version]} is out<br><small>${escape(downloadLink(version, deps.config.websiteUrl))}</small>`, count(state.next[version])]),
    "One email each, also for people on more than one list.");

  // Before a send: to everyone, or later to those who signed up since.
  const test = act("test", testedAt || state.testStale ? "Send another test" : "Send me a test", testedAt ? quiet : "");
  const testLine = testedAt ? `Test sent to ${escape(owner.email)} at ${utc(testedAt)} UTC. Press the button in each email first: the downloads must be on the website.`
    : `${state.testStale ? "The email changed after your last test. " : ""}The test is all three emails, only to ${escape(owner.email)}.`;
  const send = testedAt ? `<a class="button" href="/admin/release?page=send">Send to ${people(nextTotal)}…</a>` : "";

  const note = state.note ? [escape(state.note)] : [];
  if (confirming && nextTotal && testedAt && (phase === "ready" || phase === "sent")) {
    return `${alert}${head(`Send the release email to ${people(nextTotal)} now?`, [...note, "It can’t be taken back.", takes(state)],
      `<input type="hidden" name="until" value="${state.countedAt}">${act("send", `Yes, send to ${people(nextTotal)}`)}<a href="/admin/release">Cancel</a>`)}
      <div class="grid">${who}${pace}</div>`;
  }
  if (phase === "ready") {
    return `${alert}${head(nextTotal ? `${people(nextTotal)} ${nextTotal === 1 ? "is" : "are"} waiting for this email` : "Nobody is waiting for this email",
      [...note, "Nothing goes out until you send it.", testLine], (nextTotal ? send : "") + test)}<div class="grid">${who}${pace}</div>`;
  }

  const failed = state.refused + state.unconfirmed;
  const progress = rows("Progress", [["Sent", count(state.sent)], ["Left", count(state.left)], ["Failed", count(failed)]]);
  const failures = failed ? head(`${count(failed)} failed`, [
    ...(state.refused ? [`The mail service refused ${people(state.refused)}. Nothing was sent to them.`] : []),
    ...(state.unconfirmed ? [`The mail service didn’t confirm ${people(state.unconfirmed)}. The email may have arrived, so it isn’t sent again.`] : []),
  ], state.canRetry ? act("retry", `Try ${count(state.canRetry)} again`) : "") : "";
  if (phase === "sent") {
    const since = nextTotal ? head(`${people(nextTotal)} signed up since`, [...note, "They get it only if you send it to them.", testLine], send + test) : "";
    return `${alert}${head(`Sent to ${people(state.sent)}`, [`Finished at ${utc(state.finishedAt!)} UTC.`])}${failures}${since}<div class="grid">${progress}${pace}</div>`;
  }
  const paused = phase === "paused";
  const lines = paused ? [...note, testedAt ? "Nothing goes out until you go on." : testLine]
    : state.waiting ? [escape(state.waiting.why), `Goes on by itself at ${utc(state.waiting.until)} UTC.`] : ["It keeps going when you close this page."];
  return `${alert}${head(paused ? "Paused" : state.waiting ? "Waiting to go on" : "Sending", lines, !paused ? act("pause", "Pause") : testedAt ? act("go-on", "Go on") : test)}
    ${failures}<div class="grid">${progress}${pace}</div>`;
}

function takes({ takes, nextTotal }: ReleaseMailState): string {
  if ("minutes" in takes) return `At this pace ${nextTotal === 1 ? "it goes" : "they all go"} out within ${takes.minutes === 1 ? "a minute" : `${takes.minutes} minutes`}.`;
  return `At this pace it takes about ${takes.days === 1 ? "a day" : `${count(takes.days)} days`}.`;
}

export function panel(deps: Deps, owner: Signedin, csrf: string, tab: "Overview" | "Sales" | "Release email" | "Health",
  page: string | null = null, status = 200, problem = ""): Response {
  const hidden = `<input type="hidden" name="csrf" value="${csrf}">`;
  const tabs = { Overview: "/admin", Sales: "/admin/rentals", "Release email": "/admin/release", Health: "/admin/health" };
  const navigation = Object.entries(tabs).map(([name, path]) =>
    `<a href="${path}"${name === tab ? ' aria-current="page"' : ""}>${name}</a>`).join("");
  const content = tab === "Overview" ? summary(deps) : tab === "Health" ? health()
    : tab === "Release email" ? releaseMail(deps, owner, hidden, page === "send", problem)
    : rentals(deps, owner, hidden, page && /^\d{1,7}$/.test(page) ? Number(page) : 0);
  return html(`<main><header><b>Kuvo Admin</b><nav>${navigation}</nav>
    <form method="post" action="/admin/signout">${hidden}<button class="link">Sign out</button></form></header>
    <div class="line"><h1>${tab}</h1><small>${utc(deps.clock.now())} UTC</small></div>${content}
    <footer><a href="https://stats.kuvo.run/" rel="noreferrer">OpenPanel</a></footer></main>`,
    status, { title: `${tab} · Kuvo Admin`, style, noindex: true, form: true });
}
