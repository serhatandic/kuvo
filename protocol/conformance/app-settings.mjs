// A stand-in for the open app on a computer: it says its own settings to that computer's box and
// makes the changes wished of it, as the app does (gpui/kuvo/src/yours/agents.rs).
import assert from "node:assert/strict";
import { openLine, request } from "./adapter.mjs";

const app = { "x-kuvo-from": "app" };
const choice = (id, title, value, choices) => ({ id, title, kind: "choice", value, choices: Object.entries(choices).map(([id, title]) => ({ id, title })) });
const own = () => ({ groups: [
  { title: "General", rows: [
    choice("theme", "Light or dark", "light", { system: "Follow System", light: "Light", dark: "Dark" }),
    choice("theme-dark", "Theme when dark", "kuvo-dark", { "kuvo-dark": "Kuvo Dark", dusk: "Dusk" }),
    choice("text-size", "Text size", "default", { small: "Small", default: "Default", large: "Large", larger: "Larger" }),
    // (One this box doesn't know: an app may be newer.)
    { id: "share-usage", title: "Share anonymous usage", kind: "switch", value: true },
  ] },
  { title: "Notifications", rows: [
    { id: "sound", title: "Play a sound", kind: "switch", value: true },
    { id: "notify-bots", title: "A bot or group chat writes", kind: "switch", value: true },
  ] },
] });

/** The app open on this computer. `at`: whether the person is there ("here", "away" or "unknown"). */
export async function openApp(t, record, { id = "this-app", at = "here", says = true } = {}) {
  const page = own();
  const row = id => page.groups.flatMap(group => group.rows).find(row => row.id === id);
  const post = (route, body) => request(record, "POST", route, { app: id, ...body }, app, 45000);
  const lines = [];
  const follow = async (route, heard) => {
    const line = await openLine(record, `?app=${id}`, route, app, 600_000);
    assert.equal(line.status, 200, route);
    lines.push(line);
    void (async () => { try { for await (const said of line.frames()) await heard(said); } catch { /* closed */ } })();
  };
  const wishes = [];
  if (says) await follow("kuvo/app-settings/events", async said => {
    if (!said.wish) return void await post("kuvo/app-settings", { page });
    wishes.push(said.wish.changes);
    for (const change of said.wish.changes) {
      row(change.row).value = change.value;
      // A theme picked shows at once, where the app doesn't follow the system.
      if (change.row === "theme-dark" && row("theme").value !== "system") row("theme").value = "dark";
    }
    await post("kuvo/app-settings", { page, did: said.wish.id });
  });
  await follow("kuvo/at-computer/app/events", async () => { await post("kuvo/at-computer/app", { state: at, offset: 0, ...(at === "away" ? { since: Date.now() - 3_600_000 } : {}) }); });
  const close = () => lines.splice(0).forEach(line => line.close());
  t.after(close);
  return { row, wishes, close, set: async (id, value) => { row(id).value = value; assert.equal((await post("kuvo/app-settings", { page })).status, 200); } };
}
