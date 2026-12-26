//! Cursor's Bun sidecar script (`kuvo-cursor-worker.mjs`) and short-lived account/catalog calls.

use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain},
    time::{Duration, Instant},
};

use kuvo_os::{
    platform::{Environment, Platform, env_value, which},
    process::{ChildGroup, GroupSignal, Priority, Spawn, Stdio},
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    runtime::AdapterCall,
    sign_in::{Attempt, Mode, Page, Status},
};

// A new SDK cannot build without its own complete Bun lockfile.
macro_rules! sdk {
    ($version:literal) => {
        pub const CURSOR_SDK: &str = $version;
        pub const SDK_LOCK: &[u8] = include_bytes!(concat!("sdk-", $version, ".lock"));
    };
}
sdk!("1.6.0");
// COMPAT(2027-03-11): Retire this compatibility entry only once no supported predecessor holder remains.
// Goes when no supported predecessor holder can remain running or be resumed.
pub(crate) const PREVIOUS_CURSOR_SDK: &str = "1.5.3";

const WORKER_SCRIPT: &str = r#"import { dirname, join } from "node:path"
import { createRequire } from "node:module"
import { fileURLToPath, pathToFileURL } from "node:url"
console.log = console.error
for (const n of ["BUN_BE_BUN", "BUN_RUNTIME_TRANSPILER_CACHE_PATH"]) delete process.env[n]
const dir = dirname(fileURLToPath(import.meta.url))
process.argv[1] = join(dir, "package.json")
const resolved = globalThis.Bun ? Bun.resolveSync("@cursor/sdk", dir) : createRequire(import.meta.url).resolve("@cursor/sdk")
const sdk = await import(pathToFileURL(resolved).href)
const agents = new Map(), runs = new Map()
let activeLogin = null, warmed = false
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n")
const plain = (e) => ({
  message: String(e?.message ?? (typeof e?.error === "string" ? e.error : e)),
  code: e?.code, name: e?.name, status: e?.status,
  auth: Boolean(sdk.AuthenticationError && e instanceof sdk.AuthenticationError) || e?.status === 401,
})
const made = (o) => o?.local?.store ? { ...o, local: { ...o.local, store: new sdk.JsonlLocalAgentStore(o.local.store.root) } } : o
async function inspect(apiKey) {
  const me = await sdk.Cursor.me({ apiKey })
  let models = null
  try { const list = await sdk.Cursor.models.list({ apiKey }); if (Array.isArray(list)) models = list } catch {}
  return { userEmail: me?.userEmail ?? null, models }
}
async function answer(method, params) {
  if (method === "create") {
    const { workerPrewarm, stateRoot, ...options } = params.options
    if (workerPrewarm && !warmed) {
      warmed = true
      try {
        const cwd = options.local.cwd
        const p = await sdk.createAgentPlatform({ workspaceRef: cwd, stateRoot })
        await (await p.prewarmLocalWorkspace({ apiKey: options.apiKey, local: { cwd, settingSources: [], sandboxOptions: { enabled: true } } }))?.()
      } catch {}
    }
    const agent = params.resume ? await sdk.Agent.resume(params.resume, made(options)).catch(() => undefined) : await sdk.Agent.create(made(options))
    if (!agent) return { agentId: null }
    agents.set(agent.agentId, agent)
    return { agentId: agent.agentId }
  }
  if (method === "send") {
    const agent = agents.get(params.agent)
    if (!agent) throw new Error("Grok Build's agent isn't here anymore.")
    const run = await agent.send(params.message, {
      ...params.options,
      onDelta: async ({ update }) => { try { send({ method: "delta", params: { run: params.run, update } }) } catch (e) { console.error(plain(e).message) } },
    })
    runs.set(params.run, run)
    run.wait().then(
      (r) => send({ method: "ended", params: { run: params.run, result: r?.error ? { ...r, error: plain(r.error) } : r } }),
      (e) => send({ method: "ended", params: { run: params.run, error: plain(e) } }),
    ).finally(() => runs.delete(params.run))
    return {}
  }
  if (method === "steer") {
    const run = runs.get(params.run)
    if (!run || typeof run.steer !== "function") return { outcome: "unsupported" }
    // It answers once the turn has the message, however long its step takes.
    const outcome = await run.steer(params.text)
    // Said among the turn's own updates, so it's known what came before the message.
    if (outcome === "complete_delivered" && params.message) send({ method: "read", params: { run: params.run, message: params.message } })
    return { outcome }
  }
  // Asked after a steer: that one's with the SDK by now.
  if (method === "handed") return {}
  if (method === "cancel") { await runs.get(params.run)?.cancel(); return {} }
  if (method === "close") { const a = agents.get(params.agent); agents.delete(params.agent); a?.close?.(); return {} }
  if (method === "identity") {
    const me = await sdk.Cursor.me({ apiKey: params.apiKey })
    return { userId: me?.userId ?? null }
  }
  if (method === "inspect") {
    if (!params.catalogOnly) return inspect(params.apiKey)
    const models = await sdk.Cursor.models.list({ apiKey: params.apiKey })
    if (!params.includeIdentity) return { models }
    // Account identity is useful but not necessary to list models.
    let timer
    const me = await Promise.race([
      sdk.Cursor.me({ apiKey: params.apiKey }).catch(() => null),
      new Promise(resolve => { timer = setTimeout(() => resolve(null), 1000) }),
    ]).finally(() => clearTimeout(timer))
    return { models, userEmail: me?.userEmail ?? null }
  }
  if (method === "answer") {
    const agent = await sdk.Agent.create(made({
      model: params.model,
      name: "Kuvo: check",
      mode: "agent",
      apiKey: params.apiKey,
      local: {
        cwd: params.cwd,
        autoReview: false,
        settingSources: [],
        sandboxOptions: { enabled: true },
        store: { root: params.store },
      },
    }))
    let text = ""
    try {
      const run = await agent.send(params.prompt, {
        model: params.model,
        mode: "agent",
        onDelta: async ({ update }) => {
          if (update?.type === "text-delta") text += update.text ?? ""
        },
      })
      const result = await run.wait()
      if (result?.status === "cancelled") throw new Error("Grok Build cancelled the answer.")
      if (result?.status === "error") throw Object.assign(new Error(result.error?.message ?? "Grok Build couldn't answer."), { code: result.error?.code })
      return { text: text || (typeof result?.result === "string" ? result.result : "") }
    } finally {
      agent.close?.()
    }
  }
  if (method === "login_start") {
    const pending = new sdk.InMemoryCredentialStore(), abort = new AbortController()
    activeLogin = abort
    sdk.Cursor.auth.login({ openBrowser: false, store: pending, signal: abort.signal, apiKeyName: "Kuvo", onLoginUrl: (url) => send({ method: "login_url", params: { url } }) })
      .then(async () => {
        const credentials = await pending.load()
        if (!credentials) throw new Error("Grok Build didn't hand over the sign-in.")
        let userEmail = null, models = null
        if (credentials.apiKey) {
          try { ({ userEmail, models } = await inspect(credentials.apiKey)) } catch {}
        }
        send({ method: "login_done", params: { credentials, userEmail, models } })
      })
      .catch((e) => send({ method: "login_done", params: { error: abort.signal.aborted ? { message: "Cancelled." } : plain(e) } }))
      .finally(() => { if (activeLogin === abort) activeLogin = null })
    return {}
  }
  if (method === "login_cancel") { activeLogin?.abort(); return {} }
  throw new Error("Method not found: " + method)
}
let buf = ""
process.stdin.setEncoding("utf8")
process.stdin.on("data", (c) => {
  buf += c
  for (let at; (at = buf.indexOf("\n")) >= 0;) {
    let m; try { m = JSON.parse(buf.slice(0, at)) } catch {}
    buf = buf.slice(at + 1)
    if (m?.id === undefined) continue
    answer(m.method, m.params ?? {}).then(
      (result) => send({ id: m.id, result }),
      (e) => send({ id: m.id, error: { code: -32000, message: String(e?.message ?? e), data: plain(e) } }),
    )
  }
})
process.stdin.on("end", () => process.exit(0))
"#;

#[derive(Clone, Debug)]
pub struct SidecarError {
    pub message: String,
    pub code: Option<String>,
    pub name: Option<String>,
    pub status: Option<u16>,
    pub auth: bool,
}

impl SidecarError {
    pub(crate) fn from_rpc(error: &Value) -> Self {
        let d = error.get("data").unwrap_or(error);
        let status = d["status"].as_u64().and_then(|c| u16::try_from(c).ok());
        Self {
            message: d["message"]
                .as_str()
                .or_else(|| error["message"].as_str())
                .unwrap_or("Grok Build stopped with an error.")
                .to_owned(),
            code: d["code"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| d["code"].as_i64().map(|n| n.to_string())),
            name: d["name"].as_str().map(str::to_owned),
            status,
            auth: d["auth"] == true || status == Some(401),
        }
    }

    /// As a turn's end reads an error.
    pub(crate) fn details(&self) -> Value {
        json!({ "message": self.message, "code": self.code, "name": self.name, "status": self.status, "auth": self.auth })
    }
}

pub(crate) fn stderr_tail(text: &str, fallback: &str) -> String {
    let lines: Vec<_> = text.trim().lines().collect();
    let tail = lines[lines.len().saturating_sub(3)..].join("\n");
    if tail.is_empty() {
        fallback.to_owned()
    } else {
        tail
    }
}

pub(crate) fn ensure_script(runtime_dir: &Path) -> io::Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(runtime_dir)?;
    let script = runtime_dir.join("kuvo-cursor-worker.mjs");
    if fs::read_to_string(&script).ok().as_deref() != Some(WORKER_SCRIPT) {
        kuvo_store::files::write_atomic(&script, WORKER_SCRIPT.as_bytes())?;
    }
    let config = runtime_dir.join("kuvo-bunfig.toml");
    if !config.is_file() {
        kuvo_store::files::write_atomic(&config, b"")?;
    }
    Ok((script, config))
}

pub(crate) fn launch_args(script: &Path, config: &Path) -> Vec<OsString> {
    let mut cfg = OsString::from("--config=");
    cfg.push(config.as_os_str());
    vec![
        cfg,
        OsString::from("--no-env-file"),
        script.as_os_str().to_owned(),
    ]
}

/// Where the SDK keeps what's no conversation's. (Each conversation's worker and one-off answer
/// has a data folder of its own: `keep_data_in`.)
pub(crate) fn apply_cursor_dirs(env: &mut Environment, home_root: &Path) {
    for (name, folder) in [
        ("CURSOR_DATA_DIR", "run/agents/cursor/data"),
        ("CURSOR_SANDBOX_POLICY_DIR", "agents/cursor/sandbox-policies"),
        ("CUA_APP_SUPPORT_DIR", "agents/cursor/computer-use"),
    ] {
        if env_value(Platform::current(), env, name).is_none() {
            env.insert(name.into(), home_root.join(folder).into_os_string());
        }
    }
    crate::tool_relay::unproxied_loopback(env);
}

/// Has the SDK keep its transcripts in `folder`, whatever the user's own environment says.
pub(crate) fn keep_data_in(env: &mut Environment, folder: PathBuf) {
    env.retain(|name, _| !name.eq_ignore_ascii_case("CURSOR_DATA_DIR"));
    env.insert("CURSOR_DATA_DIR".into(), folder.into_os_string());
}

fn spawn_sidecar(bun: PathBuf, runtime_dir: PathBuf, env: Environment) -> io::Result<ChildGroup> {
    let (script, config) = ensure_script(&runtime_dir)?;
    let executable = which(bun.as_os_str(), &env, &[]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Grok Build's runtime wasn't found at {}.", bun.display()),
        )
    })?;
    let mut spawn = Spawn::new(bun, env);
    spawn.priority = Priority::Background;
    spawn.executable = executable;
    spawn.args = launch_args(&script, &config);
    spawn.cwd = Some(runtime_dir);
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.stderr = Stdio::Pipe;
    spawn.spawn()
}

pub(crate) async fn call_oneshot(
    bun: PathBuf,
    runtime_dir: PathBuf,
    env: Environment,
    method: &'static str,
    params: Value,
    timeout: Duration,
) -> io::Result<Result<Value, SidecarError>> {
    let never = tokio_util::sync::CancellationToken::new();
    call_stoppable(bun, runtime_dir, env, method, params, timeout, never).await
}

/// The same, its program ended early once `stop` says so.
pub(crate) async fn call_stoppable(
    bun: PathBuf,
    runtime_dir: PathBuf,
    env: Environment,
    method: &'static str,
    params: Value,
    timeout: Duration,
    stop: tokio_util::sync::CancellationToken,
) -> io::Result<Result<Value, SidecarError>> {
    kuvo_os::process::wait_for_background_memory().await;
    tokio::task::spawn_blocking(move || {
        let mut child = spawn_sidecar(bun, runtime_dir, env)?;
        let (mut stdin, stdout, stderr) = (
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take(),
        );
        let err_reader = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut p) = stderr {
                let _ = io::Read::read_to_string(&mut p, &mut text);
            }
            text
        });
        writeln!(
            stdin,
            "{}",
            json!({ "id": 1, "method": method, "params": params })
        )?;
        stdin.flush()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let found = BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
                .find(|v| v["id"].as_u64() == Some(1));
            let _ = tx.send(found);
        });
        let deadline = std::time::Instant::now() + timeout;
        let answer = loop {
            let answer = rx.recv_timeout(Duration::from_millis(50));
            let waits = matches!(answer, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            if !waits || stop.is_cancelled() || std::time::Instant::now() >= deadline {
                break answer;
            }
        };
        drop(stdin);
        let _ = child.stop(Duration::from_secs(1), |_| {});
        let _ = child.wait();
        let err_text = err_reader.join().unwrap_or_default();
        match answer {
            Ok(Some(msg)) => Ok(msg.get("error").map(SidecarError::from_rpc).map_or_else(
                || Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                Err,
            )),
            Ok(None) => Err(io::Error::other(stderr_tail(
                &err_text,
                "Grok Build stopped before answering.",
            ))),
            Err(_) if stop.is_cancelled() => Err(crate::generate::stopped()),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Grok Build didn't answer in time.",
            )),
        }
    })
    .await
    .map_err(io::Error::other)?
}

pub struct LoginAttempt {
    status: Arc<Plain<Status>>,
    finished: Arc<tokio::sync::Notify>,
    quiesced: tokio::sync::watch::Receiver<bool>,
    cancel: Arc<Plain<Option<Box<dyn FnOnce() + Send>>>>,
}

impl Attempt for LoginAttempt {
    fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn terminal(&self) -> AdapterCall<'_, Status> {
        Box::pin(crate::sign_in::wait_for_terminal(&self.finished, || self.status()))
    }

    fn submit_code(&self, _: String) -> AdapterCall<'_, ()> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "This sign-in finishes in the browser.",
            ))
        })
    }
    fn cancel_and_wait(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.cancel();
            let mut quiesced = self.quiesced.clone();
            quiesced.wait_for(|done| *done).await.map_err(io::Error::other)?;
            Ok(())
        })
    }

    fn cancel(&self) {
        if let Some(stop) = self.cancel.lock().unwrap_or_else(|e| e.into_inner()).take() {
            stop();
        }
        let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*s, Status::Pending { .. }) {
            *s = Status::Failed {
                message: "Cancelled.".into(),
            };
            self.finished.notify_waiters();
        }
    }
}

pub type OnSignedIn =
    Box<dyn FnOnce(Value, Option<String>, Option<Vec<Value>>) -> io::Result<()> + Send>;

pub(crate) async fn start_login(
    bun: PathBuf,
    runtime_dir: PathBuf,
    env: Environment,
    on_signed_in: OnSignedIn,
) -> io::Result<Arc<dyn Attempt>> {
    kuvo_os::process::wait_for_background_memory().await;
    let mut child = spawn_sidecar(bun, runtime_dir, env)?;
    let (mut stdin, stdout, stderr) = (
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
        child.stderr.take(),
    );
    writeln!(
        stdin,
        "{}",
        json!({ "id": 1, "method": "login_start", "params": {} })
    )?;
    stdin.flush()?;

    let status = Arc::new(Plain::new(Status::Pending {
        page: Page {
            url: String::new(),
            instructions: "Finish signing in to Grok Build in your browser. It makes an API key for Kuvo, kept on the computer it runs on.".into(),
            mode: Mode::Auto, accepts_code: false, user_code: None,
        },
    }));
    let (child_slot, stdin_slot) = (
        Arc::new(Plain::new(Some(child))),
        Arc::new(Plain::new(Some(stdin))),
    );
    let (url_tx, url_rx) = oneshot::channel::<Result<String, String>>();
    let (status_bg, child_bg, stdin_bg) = (status.clone(), child_slot.clone(), stdin_slot.clone());
    let finished = Arc::new(tokio::sync::Notify::new());
    let finished_bg = finished.clone();
    let (quiescence, quiesced) = tokio::sync::watch::channel(false);

    std::thread::spawn(move || {
        std::thread::spawn(move || {
            if let Some(mut p) = stderr {
                let _ = io::copy(&mut p, &mut io::sink());
            }
        });
        let (mut url_tx, mut on_signed_in) = (Some(url_tx), Some(on_signed_in));
        let mut outcome = None;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            match msg["method"].as_str() {
                Some("login_url") => {
                    let url = msg["params"]["url"].as_str().unwrap_or("").to_owned();
                    if let Some(tx) = url_tx.take() {
                        let _ = tx.send(Ok(url.clone()));
                    }
                    if let Status::Pending { page } =
                        &mut *status_bg.lock().unwrap_or_else(|e| e.into_inner())
                    {
                        page.url = url;
                    }
                }
                Some("login_done") => {
                    let p = &msg["params"];
                    outcome = Some(if let Some(err) = p.get("error").filter(|v| !v.is_null()) {
                        let m = SidecarError::from_rpc(err).message;
                        if let Some(tx) = url_tx.take() {
                            let _ = tx.send(Err(m.clone()));
                        }
                        Status::Failed { message: m }
                    } else if let Some(f) = on_signed_in.take() {
                        match f(
                            p["credentials"].clone(),
                            p["userEmail"].as_str().map(str::to_owned),
                            p["models"].as_array().cloned(),
                        ) {
                            Ok(()) => Status::Complete,
                            Err(e) => Status::Failed {
                                message: e.to_string(),
                            },
                        }
                    } else {
                        Status::Failed {
                            message: "Grok Build sign-in stopped before completing.".into(),
                        }
                    });
                    break;
                }
                _ => {}
            }
        }
        let final_status = outcome.unwrap_or_else(|| {
            let m = "Grok Build sign-in stopped before completing.".to_owned();
            if let Some(tx) = url_tx.take() {
                let _ = tx.send(Err(m.clone()));
            }
            Status::Failed { message: m }
        });
        let mut s = status_bg.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*s, Status::Pending { .. }) {
            *s = final_status;
            finished_bg.notify_waiters();
        }
        drop(stdin_bg.lock().unwrap_or_else(|e| e.into_inner()).take());
        if let Some(mut c) = child_bg.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.stop(Duration::from_secs(1), |_| {});
            let _ = c.wait();
        }
        quiescence.send_replace(true);
    });

    let url =
        match tokio::time::timeout_at((Instant::now() + Duration::from_secs(30)).into(), url_rx)
            .await
        {
            Ok(Ok(Ok(link))) => link,
            Ok(Ok(Err(msg))) => return Err(io::Error::other(msg)),
            _ => String::new(),
        };
    if let Status::Pending { page } = &mut *status.lock().unwrap_or_else(|e| e.into_inner())
        && page.url.is_empty()
    {
        page.url = url;
    }

    let cancel: Box<dyn FnOnce() + Send> = Box::new(move || {
        if let Some(mut p) = stdin_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = writeln!(
                p,
                "{}",
                json!({ "id": 9, "method": "login_cancel", "params": {} })
            );
            let _ = p.flush();
        }
        if let Some(mut c) = child_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.signal(GroupSignal::Terminate);
            let _ = c.stop(Duration::from_secs(1), |_| {});
            let _ = c.wait();
        }
    });
    Ok(Arc::new(LoginAttempt {
        status,
        finished,
        quiesced,
        cancel: Arc::new(Plain::new(Some(cancel))),
    }))
}
