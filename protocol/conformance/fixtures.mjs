// Given steps seed private files or supply input at the engine/browser boundaries.
import fs from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { launch, request, typescriptRuntime, until, write } from "./adapter.mjs";
import { askFirst, headers } from "./claude.mjs";
import { git, sessionOf } from "./engine.mjs";

const files = new URL("../../box/test/fixtures/routes/box/", import.meta.url);
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
const wake = new URL("../../box/resources/keeper/kuvo-wake", import.meta.url);

export function seed(home, root, mac, engine) {
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  for (const name of ["integrations.json", "mcp-catalog.json"]) {
    write(path.join(home, "bin", name), fs.readFileSync(new URL(name, files)));
  }
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(home, "bin", "kuvo-wake"), fs.readFileSync(wake), { mode: 0o755 });
  if (mac) {
    write(path.join(home, "box", "kind"), "mac\n");
    write(path.join(home, "bots", "kit.json"), fs.readFileSync(new URL("mac-bot-kit.json", files)));
  }
  write(path.join(home, "box", "opencode.json"), "{}\n");
  write(path.join(home, "run", "engine.json"), JSON.stringify(engine));
  fs.mkdirSync(path.join(root, "work"));
}

export function routeFixtures({ binary, home, root, env, engine, children, agents, live, scenario }) {
  const rust = !binary.typescript;
  const botsRoot = path.join(home, "bots");
  const wakesRoot = path.join(home, "wakes");
  const vars = { chats: path.join(home, "chats"), skills: path.join(home, "config", "opencode", "skills"),
    work: path.join(root, "work"), keys: path.join(home, "box", "keys"), home };
  let browserProcess;

  const look = { color: "mint", shape: "round", face: "calm" };
  const botFolder = id => path.join(botsRoot, id);

  // A conversation, as this box keeps it: the stand-in engine's for the reference, the coding
  // agents' store for the Rust box (it has no engine). There, one that takes a turn in the
  // scenario takes it on the scripted Grok, in a folder, asking before it does anything.
  const takesTurns = new Set(scenario.steps.flatMap(step => [step.given?.session?.running && step.given.session.id, step.given?.engineEvent?.data?.sessionID]).filter(Boolean));
  const conversation = data => {
    engine.sessions.push(data);
    if (!rust) return;
    const turns = takesTurns.has(data.id) && {
      location: { directory: data.location?.directory || vars.work }, permissions: askFirst,
      model: data.model ?? { providerID: "grok-cli", id: "acp-test" },
    };
    write(path.join(home, "agents", "sessions", data.id, "session.json"), JSON.stringify({ ...data, ...turns }));
  };

  // On the Rust box: what each conversation's next turn is to say (its `messages` given while the
  // box runs), and a turn on the scripted Grok, begun as a message to it.
  const said = new Map();
  let turnNumber = 0;
  const prompt = async (id, text, steps) => {
    const listener = await live();
    agents.script(text, steps);
    const sent = await request(listener, "POST", `kuvo/agents/api/session/${id}/prompt`, { id: `msg_fixture-event-${String(++turnNumber).padStart(6, "0")}`, text }, headers, 45000);
    if (sent.status !== 200) throw new Error(`${id} wasn't sent its turn: ${sent.text}`);
    return listener;
  };
  const turn = async (id, text, steps) => {
    const listener = await prompt(id, text, steps);
    await until(async () => {
      const rows = await agents.rows(listener, id);
      const start = rows.findLastIndex(row => row.type === "user" && row.text?.includes(text));
      return start >= 0 && rows.slice(start + 1).some(row => row.type === "idle");
    }, `${id}'s turn never ended.`, 30000);
    agents.forget(text);
  };
  // What runs for a session besides its turn, as a place that runs work keeps it there.
  const background = change => {
    const file = path.join(home, "run", "work", "background.json");
    const places = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
    const place = places.fixture ?? { sessions: {}, folders: [] };
    change(place.sessions);
    write(file, JSON.stringify({ ...places, fixture: place }));
  };

  // `given`: box state, as this box keeps it.
  const fixtures = {
    boxServices() {
      // The resident starts services itself.
    },
    async session(given) {
      // (A conversation's folder is there, as any real one's is: one gone is told so before its turn.)
      if (given.directory) fs.mkdirSync(given.directory, { recursive: true });
      conversation({ ...sessionOf(given), ...(given.model ? { model: given.model } : {}), ...(given.metadata ? { metadata: given.metadata } : {}) });
      if (given.running && rust) {
        await live();
        await agents.holdTurn(given.id);
      }
      if (given.running) engine.running.add(given.id);
      engine.emit({ type: "session.created", data: { sessionID: given.id } });
      if (given.running) engine.emit({ type: "session.execution.started", data: { sessionID: given.id } });
    },
    bot(given) {
      const folder = botFolder(given.id);
      const created = given.created ?? "2026-10-01T09:00:00Z";
      write(path.join(folder, "bot.json"), JSON.stringify({
        kuvo: 1, id: given.id, name: given.name, job: given.job ?? "", look: given.look ?? look,
        ...(given.personality ? { personality: given.personality } : {}), ...(given.model ? { model: given.model } : {}),
        ...(given.project ? { project: given.project } : {}), created, updated: created,
      }));
      write(path.join(folder, "session"), given.session);
      write(path.join(folder, "MEMORY.md"), `# ${given.name}'s memory\n`);
      fs.mkdirSync(path.join(folder, "wakes"), { recursive: true });
      const directory = given.project ?? path.join(folder, "workspace");
      fs.mkdirSync(path.join(folder, "workspace"), { recursive: true });
      write(path.join(folder, "directory"), directory);
      conversation(sessionOf({ id: given.session, title: given.name, directory }));
    },
    wake(given) {
      const due = Math.floor(Date.now() / 1000) + given.in;
      write(path.join(ownerFolder(given.session), "wakes", `${due}-${given.letters}${given.every ? `-${given.every}` : ""}`), given.note);
    },
    watch(given) {
      const folder = path.join(ownerFolder(given.session), "watches", given.letters);
      write(path.join(folder, "check"), given.check);
      write(path.join(folder, "every"), given.every);
      write(path.join(folder, "note"), given.note ?? "");
    },
    pause(given) {
      write(path.join(ownerFolder(given.session), "paused"), "paused");
    },
    skill(given) {
      const folder = path.join(vars.skills, given.name);
      write(path.join(folder, "SKILL.md"), given.text);
      if (given.github) write(path.join(folder, ".kuvo-source.json"), JSON.stringify({ branch: "main", path: given.github.path, repository: given.github.repository }));
    },
    // One in Recently Deleted, put away `daysAgo` days ago, named by when, as the box keeps them.
    trashedSkill(given) {
      const when = Date.now() - given.daysAgo * 86_400_000;
      const folder = path.join(home, "trash", "skills", `${given.name}-${Math.floor(when / 1000)}`);
      write(path.join(folder, "SKILL.md"), given.text);
    },
    settings(given) {
      write(path.join(home, rust ? "box/kuvo-settings-v1.json" : "box/opencode.json"), given.text ?? JSON.stringify(given.value));
    },
    key(given) {
      write(path.join(home, "box", "keys", given.name), given.value);
    },
    credential(given) {
      engine.credentials.push({ id: given.id, integrationID: given.integrationID, label: given.label ?? "", active: given.active ?? false, value: { type: "api" } });
    },
    file(given, vars) {
      const file = path.join(root, "work", given.name);
      write(file, given.text);
      vars[`${given.as}.path`] = file;
      vars[`${given.as}.uri`] = pathToFileURL(file).href;
    },
    repository(given, vars) {
      const folder = path.join(root, "work", given.as);
      fs.mkdirSync(folder, { recursive: true });
      git(env, folder, "init", "-q", "-b", "main");
      for (const [name, text] of Object.entries(given.files ?? { "README.md": "# Project\n" })) write(path.join(folder, name), text);
      git(env, folder, "add", "-A");
      git(env, folder, "commit", "-q", "-m", "First");
      vars[given.as] = folder;
    },
    write(given) {
      const relative = path.relative(root, given.path);
      if (!relative || relative === ".." || relative.startsWith(".." + path.sep) || path.isAbsolute(relative)) {
        throw new Error(`Fixture write escapes its scratch folder: ${given.path}`);
      }
      write(given.path, given.text);
    },
    // The engine's models, as `api/model` lists them.
    models(given) {
      engine.models = given;
    },
    // A session's messages, oldest first, as its conversation has them (read newest first).
    messages(given) {
      engine.orderedMessages = true;
      engine.messages.set(given.session, given.rows);
      if (!rust) return;
      // (Before the box runs, what was said is in its store; once it runs, its next turn says it.)
      said.set(given.session, given.rows);
      if (!live.running()) write(path.join(home, "agents", "sessions", given.session, "messages.json"), JSON.stringify(given.rows));
    },
    // A command a session left running in its folder, as the engine lists it.
    shell(given) {
      if (rust) background(sessions => {
        sessions[given.session] = { commands: [{ id: given.id, command: given.command ?? "npm test", started: Date.now(), folder: given.folder }], subagents: [], tasks: [] };
      });
      engine.shells = [...(engine.shells ?? []), { id: given.id, status: "running", command: given.command ?? "npm test", folder: given.folder, metadata: { sessionID: given.session }, time: { started: Date.now() } }];
      engine.emit({ type: "shell.created", location: { directory: given.folder }, data: { id: given.id } });
    },
    // That command ended.
    shellEnded(given) {
      if (rust) background(sessions => {
        for (const [id, work] of Object.entries(sessions)) if (work.commands.some(each => each.id === given.id)) delete sessions[id];
      });
      const job = (engine.shells ?? []).find(each => each.id === given.id);
      engine.shells = (engine.shells ?? []).filter(each => each.id !== given.id);
      engine.emit({ type: "shell.exited", location: { directory: job?.folder }, data: { id: given.id } });
    },
    // One of the engine's events, as its feed tells it.
    // (On the Rust box, what it tells happens on the scripted Grok: a turn that ends so, or asks.)
    async engineEvent(given, vars) {
      if (rust) return agentEvent(given, vars);
      // All these scenarios give a live event after starting the resident.
      // A route answering doesn't mean the engine's event stream is connected yet.
      await until(() => engine.hasEventStream(), "The resident did not subscribe to the engine's events.");
      engine.emit(given);
      if (given.type === "permission.asked") vars[given.data.id] = given.data.id;
    },
    // What a conversation asks before it's done (`run/work/asks.json`), asked just now: making a
    // project unless it says otherwise.
    workAsk(given) {
      const file = path.join(home, "run", "work", "asks.json");
      const asks = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")).asks : [];
      const { id, session, name = "Your chat", project, action = "makeProject", clone, late, git } = given;
      const made = { name: project, ...(git === undefined ? {} : { git }), ...(clone ? { clone } : {}) };
      const ask = { id, action, session, name, project, ...(clone ? { clone } : {}), folderName: project.toLowerCase(), folder: null, at: Date.now(), given: made, ...(late ? { late } : {}), ...(given.answered ? { answered: { answer: "allow", text: given.answered, isError: false, at: Date.now() } } : {}) };
      write(file, JSON.stringify({ asks: [...asks, ask] }));
    },
    // What an agent browsing here asks you for, as the browser's keeper leaves it for the bridge
    // (`run/browser-asks.json`, while the keeper runs: a process named as it is stands in for it).
    ask(given) {
      if (!browserProcess) {
        browserProcess = launch(process.execPath, ["-e", "process.stdin.resume()", "kuvo-browser"], env, home);
        children.push(browserProcess);
      }
      write(path.join(home, "run", "browser.pid"), String(browserProcess.child.pid));
      const file = path.join(home, "run", "browser-asks.json");
      const asks = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")).asks : [];
      const { id, kind, host } = given;
      const details = kind === "code" ? { prompt: given.prompt ?? "" } : kind === "action" ? { instruction: given.instruction ?? "" } : { username: given.username ?? true, password: given.password ?? true };
      write(file, JSON.stringify({ asks: [...asks, { id, kind, host, ...details }] }));
    },
    async agentsBridge(given) {
      if (!binary.typescript) return;
      if (!given.groups) throw new Error("No stand-in for the legacy agents bridge fixture");
      const bundled = path.join(path.dirname(binary.file), "kuvo-agents.js");
      const child = launch(typescriptRuntime(), ["run", bundled], {
        ...env, BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0",
        KUVO_AGENTS_HOME: path.join(home, "agents"), OPENCODE_PASSWORD: "conformance-agents",
        KUVO_GROUPS: path.join(home, "groups"), KUVO_BOTS: botsRoot, KUVO_TRASH: path.join(home, "trash"),
        KUVO_ARTIFACTS: path.join(home, "artifacts"), KUVO_RUN: path.join(home, "run"),
      }, home, "pipe");
      children.push(child);
      const lines = createInterface({ input: child.child.stdout });
      try {
        for await (const line of lines) {
          if (!line.startsWith("{")) continue;
          const port = Number(new URL(JSON.parse(line).url).port);
          write(path.join(home, "run", "bridge.json"), JSON.stringify({
            formatVersion: 1, pid: child.child.pid, port, password: "conformance-agents",
          }));
          return;
        }
        throw new Error(`Agents bridge did not publish its endpoint\n${child.log()}`);
      } finally {
        lines.close();
      }
    },
    peers(given) {
      // Seed what a resident keeps after a peer announces its agents. The running
      // box reads the directory and shares it with its workers on startup.
      const keyFor = key => createHash("sha256").update(key).digest("base64url");
      const macPeers = given.boxes.map(box => ({
        key: keyFor(box.key), sign: keyFor(box.key + ":sign"), name: box.name, kind: "machine",
        address: createHash("sha256").update(box.key).digest().subarray(0, 16).toString("base64url"),
      }));
      const known = Object.fromEntries(given.boxes.map(box => [keyFor(box.key), {
        heard: Date.now(), features: box.seats ? ["groups.seats"] : [],
        list: given.bots.filter(bot => bot.box === box.key).map(bot => ({
          kind: "bot", id: bot.id, name: bot.name, session: bot.session ?? "", about: bot.job, look: bot.look,
        })),
      }]));
      write(path.join(home, "run", "link.json"), JSON.stringify({ phones: [], macPeers }));
      write(path.join(home, "run", "peer-agents.json"), JSON.stringify(known));
    },
  };

  async function agentEvent(given, vars) {
    const id = given.data.sessionID;
    const rows = said.get(id) ?? [];
    const asked = rows.findLast(row => row.type === "user")?.text ?? `Go on, ${id}.`;
    const reply = rows.filter(row => row.type === "assistant")
      .flatMap(row => row.content.filter(part => part.type === "text").map(part => part.text)).join("\n");
    const chunk = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
    if (given.type === "session.execution.succeeded") return turn(id, asked, reply ? [chunk(reply)] : []);
    if (given.type === "session.execution.failed") return turn(id, asked, [{ error: { code: -32603, message: given.data.error.message } }]);
    if (given.type !== "permission.asked") throw new Error(`No turn on the scripted Grok stands for ${given.type}`);
    const { id: ask, action, resources } = given.data;
    const toolCallId = "call_" + ask;
    const call = ["bash", "shell"].includes(action)
      ? { kind: "execute", title: `Run \`${resources[0]}\``, rawInput: { command: resources[0] } }
      : { kind: "edit", title: `Edit ${resources.join(", ")}`, locations: resources.map(each => ({ path: each })), rawInput: {} };
    const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "always", kind: "allow_always", name: "Always" }, { optionId: "no", kind: "reject_once", name: "No" }];
    const listener = await prompt(id, `Ask ${ask}.`, [
      { update: { sessionUpdate: "tool_call", toolCallId, status: "pending", ...call } },
      { ask: ["session/request_permission", { toolCall: { toolCallId }, options }] },
    ]);
    let card;
    await until(async () => {
      const listed = await request(listener, "GET", `kuvo/sessions/${id}/asks`, undefined, headers);
      card = listed.json?.asks?.find(each => each.kind === "permission");
      return card;
    }, `${id} never asked (${ask}).`, 30000);
    vars[ask] = card.id;
  }

  // Where a session's wake-ups are kept: its bot's folder, or its own (made as kuvo-wake makes one).
  function ownerFolder(session) {
    for (const id of fs.existsSync(botsRoot) ? fs.readdirSync(botsRoot) : []) {
      if (fs.existsSync(path.join(botFolder(id), "session")) && fs.readFileSync(path.join(botFolder(id), "session"), "utf8").trim() === session) return botFolder(id);
    }
    const folder = path.join(wakesRoot, session);
    if (!fs.existsSync(path.join(folder, "session"))) {
      write(path.join(folder, "session"), session);
      write(path.join(folder, "directory"), engine.sessions.find(each => each.id === session)?.location.directory ?? "");
    }
    return folder;
  }

  return { fixtures, vars };
}
