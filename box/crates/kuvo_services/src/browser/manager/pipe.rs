//! DevTools' NUL-delimited pipe. The one reader owns response routing and the
//! browser process. No TCP debugging port, and no task while Chrome is stopped.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::super::identity::{Host, Identity};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Event {
    pub method: String,
    #[serde(default)]
    pub params: Value,
    pub session_id: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: u64,
    method: String,
    params: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}
struct Call {
    request: Request,
    reply: oneshot::Sender<io::Result<Value>>,
}
enum Command {
    Call(Call),
    Forget(u64),
}
#[derive(Clone)]
pub(super) struct Pipe {
    next: Arc<AtomicU64>,
    send: mpsc::Sender<Command>,
    events: broadcast::Sender<Event>,
    stop: CancellationToken,
    pid: u32,
    finished: watch::Receiver<bool>,
    identity: Option<Arc<Identity>>,
}
impl Pipe {
    /// How this browser names itself, from the version it reported at launch.
    pub fn identity(&self) -> Option<&Identity> {
        self.identity.as_deref()
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub fn running(&self) -> bool {
        !self.stop.is_cancelled() && !self.send.is_closed()
    }
    pub fn stopping(&self) -> CancellationToken {
        self.stop.clone()
    }
    pub fn stop(&self) {
        self.stop.cancel();
    }
    pub(crate) async fn stop_and_wait(&self) {
        self.stop();
        let mut finished = self.finished.clone();
        while !*finished.borrow() {
            if finished.changed().await.is_err() {
                break;
            }
        }
    }
    /// Makes one page say it is regular Chrome in its requests and `navigator.userAgentData` (the
    /// browser's own launch argument has no client hints, and a page's is its own).
    pub async fn present_as_chrome(&self, session: &str) -> io::Result<()> {
        if let Some(identity) = self.identity() {
            self.call(
                "Emulation.setUserAgentOverride",
                identity.page_override(),
                Some(session),
            )
            .await?;
        }
        Ok(())
    }
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> io::Result<Value> {
        self.call_for(method, params, session, Duration::from_secs(30))
            .await
    }
    pub async fn call_for(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> io::Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        let request = Request {
            id,
            method: method.into(),
            params,
            session_id: session.map(str::to_owned),
        };
        let gone = || io::Error::other("The browser closed.");
        self.send
            .send(Command::Call(Call { request, reply }))
            .await
            .map_err(|_| gone())?;
        let guard = Pending {
            send: self.send.clone(),
            id,
        };
        let result = tokio::time::timeout(timeout, answer)
            .await
            .map_err(|_| io::Error::other(format!("{method} did not answer in time.")))?
            .map_err(|_| gone())?;
        drop(guard);
        result
    }
    pub async fn launch(home: &Path, build: &Path, sandbox: bool) -> io::Result<Self> {
        platform::launch(home, build, sandbox).await
    }
}
struct Pending {
    send: mpsc::Sender<Command>,
    id: u64,
}
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = self.send.try_send(Command::Forget(self.id));
    }
}

mod platform {
    use super::*;
    use kuvo_os::platform::{ON_MAC, ON_WINDOWS, SOCKET_PATH_LIMIT};
    use kuvo_os::process::{ChildGroup, Spawn, Stdio};
    use kuvo_store::files;
    use std::{fs, path::PathBuf};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    const MAX_FRAME: usize = 80 << 20;
    /// Starts Chrome naming itself as regular Chrome, so workers and every first request say so.
    /// The pinned version is on disk; Chrome's own answer decides, and a different one restarts it.
    pub async fn launch(home: &Path, build: &Path, sandbox: bool) -> io::Result<Pipe> {
        let host = Host::current();
        let pinned = files::text_of(&build.join("chromium-version"))
            .and_then(|version| Identity::of(version.trim(), &host));
        let (pipe, product) = start(home, build, sandbox, pinned.as_ref()).await?;
        let real = Identity::version_in(&product).and_then(|version| Identity::of(version, &host));
        if real == pinned {
            return Ok(Pipe {
                identity: real.map(Arc::new),
                ..pipe
            });
        }
        pipe.stop_and_wait().await;
        let (pipe, _) = start(home, build, sandbox, real.as_ref()).await?;
        Ok(Pipe {
            identity: real.map(Arc::new),
            ..pipe
        })
    }
    async fn start(
        home: &Path,
        build: &Path,
        sandbox: bool,
        identity: Option<&Identity>,
    ) -> io::Result<(Pipe, String)> {
        let browser = home.join("browser");
        let profile = browser.join("profile");
        let own_home = browser.join("home");
        let temporary = browser.join("tmp");
        for folder in [&profile, &own_home, &temporary] {
            files::create_private_dirs(folder)?;
        }
        let binary = super::super::super::install::BROWSER_NAMES
            .into_iter()
            .map(|name| build.join(name))
            .find(|file| file.is_file())
            .ok_or_else(|| io::Error::other("The browser on this machine isn't whole."))?;
        let mut spawn = Spawn::new(&binary, std::env::vars_os().collect());
        spawn.cwd = Some(own_home.clone());
        let mut args = vec![
            "--headless".into(),
            "--enable-unsafe-swiftshader".into(),
            "--password-store=basic".into(),
            "--disable-background-timer-throttling".into(),
            "--disable-renderer-backgrounding".into(),
            "--disable-backgrounding-occluded-windows".into(),
            "--remote-debugging-pipe".into(),
            format!("--user-data-dir={}", profile.display()).into(),
            "--window-size=1280,800".into(),
            "--force-device-scale-factor=2".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-dev-shm-usage".into(),
            "--hide-scrollbars".into(),
            "--mute-audio".into(),
            "--disable-smooth-scrolling".into(),
        ];
        if ON_MAC {
            args.extend([
                "--use-mock-keychain".into(),
                "--disable-features=MediaRouter,DialMediaRouteProvider".into(),
            ]);
        }
        if !sandbox {
            args.push("--no-sandbox".into());
        }
        if let Some(identity) = identity {
            args.push(identity.launch_argument().into());
        }
        args.push("about:blank".into());
        spawn.args = args;
        for name in [
            "HOME",
            "CFFIXED_USER_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
        ] {
            let path = match name {
                "XDG_CONFIG_HOME" => own_home.join(".config"),
                "XDG_CACHE_HOME" => own_home.join(".cache"),
                "XDG_DATA_HOME" => own_home.join(".local/share"),
                "XDG_STATE_HOME" => own_home.join(".local/state"),
                _ => own_home.clone(),
            };
            spawn.env.insert(name.into(), path.into_os_string());
        }
        if !ON_WINDOWS
            && temporary.as_os_str().len() + "/org.chromium.Chromium.XXXXXX/SingletonSocket".len()
                <= SOCKET_PATH_LIMIT
        {
            spawn
                .env
                .insert("TMPDIR".into(), temporary.clone().into_os_string());
        }
        if !ON_WINDOWS {
            let lib = build.join("lib");
            let lib_env = std::env::join_paths(
                std::iter::once(lib.clone()).chain(
                    std::env::var_os("LD_LIBRARY_PATH")
                        .iter()
                        .flat_map(std::env::split_paths),
                ),
            )
            .map_err(io::Error::other)?;
            spawn.env.insert("LD_LIBRARY_PATH".into(), lib_env);
            spawn.env.insert(
                "GIO_MODULE_DIR".into(),
                lib.join("gio-modules").into_os_string(),
            );
            spawn
                .env
                .insert("GSETTINGS_BACKEND".into(), "memory".into());
            let font_config = own_home.join("fonts.conf");
            let xml = |p: PathBuf| {
                p.to_string_lossy()
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
            };
            files::write_secret(&font_config,format!("<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\"><fontconfig><dir>{}</dir><include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include><cachedir>{}</cachedir></fontconfig>",xml(build.join("fonts")),xml(own_home.join(".cache/fontconfig"))).as_bytes())?;
            spawn
                .env
                .insert("FONTCONFIG_FILE".into(), font_config.into_os_string());
        }
        if ON_WINDOWS {
            for (name, path) in [
                ("USERPROFILE", &own_home),
                ("LOCALAPPDATA", &own_home),
                ("APPDATA", &own_home),
                ("TEMP", &temporary),
                ("TMP", &temporary),
            ] {
                spawn.env.insert(name.into(), path.clone().into_os_string());
            }
        }
        spawn.env.remove(std::ffi::OsStr::new("BUN_BE_BUN"));
        files::write_secret(&home.join("run/browser.log"), b"")?;
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join("run/browser.log"))?;
        spawn.stdout = Stdio::File(log.try_clone()?);
        spawn.stderr = Stdio::File(log);
        let (child, input, output) = spawn.spawn_debug_pipe()?;
        let pid = child.identity().pid;
        let (send, commands) = mpsc::channel(32);
        let (events, _) = broadcast::channel(512);
        let stop = CancellationToken::new();
        let (finished, done) = watch::channel(false);
        let pipe = Pipe {
            next: Arc::new(AtomicU64::new(1)),
            send,
            events: events.clone(),
            stop: stop.clone(),
            pid,
            finished: done,
            identity: None,
        };
        tokio::spawn(run(child, input, output, commands, events, stop, finished));
        let version = pipe
            .call_for(
                "Browser.getVersion",
                json!({}),
                None,
                Duration::from_secs(30),
            )
            .await;
        match version {
            Ok(version) => Ok((pipe, version["product"].as_str().unwrap_or_default().into())),
            Err(error) => {
                pipe.stop_and_wait().await;
                Err(error)
            }
        }
    }
    async fn run(
        mut child: ChildGroup,
        mut input: impl tokio::io::AsyncWrite + Unpin,
        output: impl tokio::io::AsyncRead + Unpin,
        mut commands: mpsc::Receiver<Command>,
        events: broadcast::Sender<Event>,
        stop: CancellationToken,
        finished: watch::Sender<bool>,
    ) {
        let mut reader = BufReader::new(output);
        let mut pending = HashMap::<u64, oneshot::Sender<io::Result<Value>>>::new();
        let mut bytes = Vec::new();
        let exited = child.identity().watch_exit();
        let mut exited = exited.ok();
        loop {
            tokio::select! {
                ()=stop.cancelled()=>break,
                _=async{if let Some(exit)=&mut exited{let _=exit.await;}else{std::future::pending().await}}=>break,
                command=commands.recv()=>match command {
                    Some(Command::Call(Call{request,reply}))=>{
                        if reply.is_closed(){continue;}
                        let id=request.id;
                        let Ok(mut bytes)=serde_json::to_vec(&request) else{let _=reply.send(Err(io::Error::other("Couldn't encode the browser call.")));continue;};
                        bytes.push(0);
                        let sent=tokio::select!{sent=async {input.write_all(&bytes).await?; input.flush().await}=>sent,()=stop.cancelled()=>break};
                        if sent.is_err(){break;}
                        pending.insert(id,reply);
                    },
                    Some(Command::Forget(id))=>{pending.remove(&id);},
                    None=>break,
                },
                read=reader.read_until(0,&mut bytes)=>{
                    let Ok(count)=read else{break;};
                    if count==0||bytes.len()>MAX_FRAME{break;}
                    if bytes.last()!=Some(&0){continue;}
                    bytes.pop();
                    if let Ok(message)=serde_json::from_slice::<Value>(&bytes){
                        if let Some(id)=message["id"].as_u64(){
                            if let Some(reply)=pending.remove(&id){
                                let result=if let Some(error)=message.get("error"){Err(io::Error::other(error["message"].as_str().unwrap_or("The browser refused that call.")))}else{Ok(message.get("result").cloned().unwrap_or_else(||json!({})))};
                                let _=reply.send(result);
                            }
                        }else if let Ok(event)=serde_json::from_value(message){let _=events.send(event);}
                    }
                    bytes.clear();
                }
            }
        }
        stop.cancel();
        drop(pending);
        drop(input);
        let _ =
            tokio::task::spawn_blocking(move || child.stop(Duration::from_secs(2), |_| {})).await;
        finished.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// A server of the test's own: a page that reports what it and its worker see, and every
    /// request's headers.
    fn serve() -> (u16, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0u8; 8192];
                let count = stream.read(&mut buffer).unwrap_or(0);
                // Chrome opens spare connections ahead of its requests: they say nothing.
                if count == 0 {
                    continue;
                }
                let request = String::from_utf8_lossy(&buffer[..count]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                log.lock().unwrap().push((path.clone(), request));
                let (kind, body) = match path.as_str() {
                    "/worker.js" => ("text/javascript", "postMessage(navigator.userAgent + '|' + JSON.stringify(navigator.userAgentData && navigator.userAgentData.brands));".to_owned()),
                    _ => ("text/html", "<!doctype html><title>t</title>".to_owned()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\naccess-control-allow-origin: *\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (port, seen)
    }
    fn header(request: &str, name: &str) -> Option<String> {
        request.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim().to_owned())
        })
    }
    async fn evaluate(pipe: &Pipe, session: &str, expression: &str) -> Value {
        let answer = pipe
            .call(
                "Runtime.evaluate",
                json!({"expression":expression,"awaitPromise":true,"returnByValue":true}),
                Some(session),
            )
            .await
            .unwrap();
        assert!(answer.get("exceptionDetails").is_none(), "{answer}");
        answer["result"]["value"].clone()
    }

    /// Real headless Chrome, a profile of its own in a temporary home: a page, its dedicated worker
    /// and its requests never say "Headless", and name the browser's real version.
    #[tokio::test]
    #[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build (read only)"]
    async fn chrome_names_itself_as_regular_chrome_everywhere() {
        let build = std::path::PathBuf::from(
            std::env::var_os("KUVO_TEST_CHROME_BUILD").expect("KUVO_TEST_CHROME_BUILD"),
        );
        let home = std::env::temp_dir().join(format!("kuvo-identity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("run")).unwrap();
        let sandbox = kuvo_os::platform::effective_user_id() != Some(0);
        let pipe = Pipe::launch(&home, &build, sandbox).await.unwrap();
        let identity = pipe.identity().expect("the browser's identity").clone();
        let real = pipe.call("Browser.getVersion", json!({}), None).await.unwrap();
        let version = Identity::version_in(real["product"].as_str().unwrap()).unwrap().to_owned();
        let major = version.split('.').next().unwrap().to_owned();

        let (port, seen) = serve();
        let created = pipe
            .call("Target.createTarget", json!({"url":"about:blank"}), None)
            .await
            .unwrap();
        let attached = pipe
            .call(
                "Target.attachToTarget",
                json!({"targetId":created["targetId"],"flatten":true}),
                None,
            )
            .await
            .unwrap();
        let session = attached["sessionId"].as_str().unwrap().to_owned();
        pipe.call("Page.enable", json!({}), Some(&session)).await.unwrap();
        pipe.present_as_chrome(&session).await.unwrap();
        let address = format!("http://127.0.0.1:{port}/");
        pipe.call("Page.navigate", json!({"url":address}), Some(&session))
            .await
            .unwrap();
        for _ in 0..100 {
            if evaluate(&pipe, &session, "document.readyState === 'complete' && location.port !== ''").await == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let page = evaluate(&pipe, &session, "navigator.userAgent").await;
        assert_eq!(page, identity.user_agent);
        let worker = evaluate(
            &pipe,
            &session,
            "new Promise(done => { const w = new Worker('/worker.js'); w.onmessage = e => done(e.data); })",
        )
        .await;
        let (worker_agent, worker_brands) = worker.as_str().unwrap().split_once('|').unwrap();
        assert_eq!(worker_agent, identity.user_agent);
        let brands = evaluate(&pipe, &session, "JSON.stringify(navigator.userAgentData.brands)").await;
        let brands = brands.as_str().unwrap();
        let fetched = evaluate(&pipe, &session, "fetch('/echo').then(r => r.status)").await;
        assert_eq!(fetched, 200);
        let high = evaluate(
            &pipe,
            &session,
            "navigator.userAgentData.getHighEntropyValues(['fullVersionList','platform','architecture']).then(v => JSON.stringify(v))",
        )
        .await;
        let requests = seen.lock().unwrap().clone();
        let _ = pipe.stop_and_wait().await;
        let _ = fs::remove_dir_all(&home);

        assert!(page.as_str().unwrap().contains(&format!("Chrome/{major}.0.0.0")));
        for text in [page.as_str().unwrap(), worker_agent, brands, worker_brands, high.as_str().unwrap()] {
            assert!(!text.contains("Headless"), "{text}");
        }
        assert!(brands.contains(&format!("\"Google Chrome\",\"version\":\"{major}\"")), "{brands}");
        assert!(brands.contains(&format!("\"Chromium\",\"version\":\"{major}\"")), "{brands}");
        assert!(high.as_str().unwrap().contains(&format!("\"version\":\"{version}\"")), "{high}");
        let mut checked = 0;
        for (path, request) in requests.iter().filter(|(path, _)| path == "/" || path == "/echo") {
            let agent = header(request, "user-agent").unwrap_or_else(|| panic!("{path} sent no User-Agent: {requests:?}"));
            let hints = header(request, "sec-ch-ua").unwrap_or_else(|| panic!("{path} sent no Sec-CH-UA: {request}"));
            assert_eq!(agent, identity.user_agent, "{path}");
            assert!(!hints.contains("Headless") && hints.contains("Google Chrome") && hints.contains(&format!("v=\"{major}\"")), "{path}: {hints}");
            checked += 1;
        }
        assert_eq!(checked, 2, "{requests:?}");
    }
}
