//! DevTools' NUL-delimited pipe. The one reader owns response routing and the
//! browser process. No TCP debugging port, and no task while Chrome is stopped.
mod desktop;
use desktop::Desktop;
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
use super::super::locale::PageLocale;
use kuvo_os::chrome;
use kuvo_protocol::settings_pages::computer::UnprotectedBrowser;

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
    Frames(String, mpsc::Sender<Value>),
}
#[derive(Clone)]
pub(super) struct Pipe {
    next: Arc<AtomicU64>,
    send: mpsc::Sender<Command>,
    events: broadcast::Sender<Event>,
    stop: CancellationToken,
    pid: u32,
    finished: watch::Receiver<bool>,
    pub(super) unprotected: Option<UnprotectedBrowser>,
    identity: Option<Arc<Identity>>,
    desktop: Desktop,
    locale: Arc<PageLocale>,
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
    // Frames must never enter the 512-event control backlog. Chrome limits
    // outstanding frames until the stream acknowledges each one.
    pub fn frames(&self, session: &str) -> impl std::future::Future<Output = io::Result<mpsc::Receiver<Value>>> + Send {
        let (send, receive) = mpsc::channel(4);
        let command = Command::Frames(session.to_owned(), send);
        async move {
            self.send
                .send(command)
                .await
                .map_err(|_| io::Error::other("The browser closed."))?;
            Ok(receive)
        }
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
    /// browser's own launch argument has no client hints, and a page's is its own), and ask for
    /// this computer's languages.
    pub async fn present_as_chrome(&self, session: &str) -> io::Result<()> {
        self.set_page_identity(session).await?;
        self.work_area(session).await
    }
    pub(super) async fn set_page_identity(&self, session: &str) -> io::Result<()> {
        if let Some(identity) = self.identity() {
            let mut params = identity.page_override();
            if let Some(languages) = self.locale.accept_language() {
                params["acceptLanguage"] = languages.into();
            }
            self.call("Emulation.setUserAgentOverride", params, Some(session))
                .await?;
        }
        Ok(())
    }
    /// The page as a PDF, on this computer's paper.
    pub async fn print(&self, session: &str) -> io::Result<Value> {
        self.call_for(
            "Page.printToPDF",
            self.locale.print_settings(),
            Some(session),
            Duration::from_secs(60),
        )
        .await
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
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{method} did not answer in time.")))?
            .map_err(|_| gone())?;
        drop(guard);
        result
    }
    pub async fn launch(home: &Path, build: &Path, locale: &PageLocale) -> io::Result<Self> {
        if kuvo_os::platform::effective_user_id() == Some(0) {
            let why = if chrome::container() { UnprotectedBrowser::Container } else { UnprotectedBrowser::Root };
            return platform::launch(home, build, Some(why), locale).await.map_err(|e| e.cause);
        }
        let first = match platform::launch(home, build, None, locale).await {
            Ok(pipe) => return Ok(pipe),
            Err(error) if kuvo_os::platform::ON_WINDOWS => return Err(error.cause),
            Err(error) => error,
        };
        // A full namespace quota can produce the same fatal message as a policy
        // denial. Retry protected first, then require independent OS confirmation.
        let second = match platform::launch(home, build, None, locale).await {
            Ok(pipe) => return Ok(pipe),
            Err(error) => error,
        };
        if first.no_sandbox && second.no_sandbox
            && let Ok(Some(block)) = tokio::task::spawn_blocking(chrome::restriction).await
        {
            let why = match block {
                _ if chrome::container() => UnprotectedBrowser::Container,
                chrome::Restriction::Ubuntu => UnprotectedBrowser::Ubuntu,
                _ => UnprotectedBrowser::Restricted,
            };
            return platform::launch(home, build, Some(why), locale).await.map_err(|_| first.cause);
        }
        Err(first.cause)
    }
}

struct LaunchError {
    cause: io::Error,
    no_sandbox: bool,
}
impl From<io::Error> for LaunchError {
    fn from(cause: io::Error) -> Self {
        Self { cause, no_sandbox: false }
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
    pub async fn launch(
        home: &Path,
        build: &Path,
        unprotected: Option<UnprotectedBrowser>,
        locale: &PageLocale,
    ) -> Result<Pipe, LaunchError> {
        let host = Host::current();
        let pinned = files::text_of(&build.join("chromium-version"))
            .and_then(|version| Identity::of(version.trim(), &host));
        let (pipe, product) = start(home, build, unprotected, pinned.as_ref(), locale).await?;
        let real = Identity::version_in(&product).and_then(|version| Identity::of(version, &host));
        if real == pinned {
            return Ok(Pipe {
                identity: real.map(Arc::new),
                ..pipe
            });
        }
        pipe.stop_and_wait().await;
        let (pipe, _) = start(home, build, unprotected, real.as_ref(), locale).await?;
        Ok(Pipe {
            identity: real.map(Arc::new),
            ..pipe
        })
    }
    async fn start(
        home: &Path,
        build: &Path,
        unprotected: Option<UnprotectedBrowser>,
        identity: Option<&Identity>,
        locale: &PageLocale,
    ) -> Result<(Pipe, String), LaunchError> {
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
        let desktop = Desktop::current().await;
        let mut args = vec![
            "--headless".into(),
            "--enable-unsafe-swiftshader".into(),
            "--password-store=basic".into(),
            "--disable-background-timer-throttling".into(),
            "--disable-renderer-backgrounding".into(),
            "--disable-backgrounding-occluded-windows".into(),
            "--remote-debugging-pipe".into(),
            format!("--user-data-dir={}", profile.display()).into(),
            "--disable-blink-features=AutomationControlled".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-dev-shm-usage".into(),
            "--hide-scrollbars".into(),
            "--mute-audio".into(),
            "--disable-smooth-scrolling".into(),
        ];
        args.extend(desktop.arguments().map(std::ffi::OsString::from));
        if ON_MAC {
            args.extend([
                "--use-mock-keychain".into(),
                "--disable-features=MediaRouter,DialMediaRouteProvider".into(),
            ]);
        }
        if unprotected.is_some() {
            args.push("--no-sandbox".into());
        }
        if kuvo_os::platform::ON_LINUX {
            // Chrome prefers namespaces and uses the helper only if it needs one.
            spawn.env.remove(std::ffi::OsStr::new("CHROME_DEVEL_SANDBOX"));
            if unprotected.is_none() && let Some(helper) = chrome::helper() {
                spawn.env.insert("CHROME_DEVEL_SANDBOX".into(), helper.into_os_string());
            }
        }
        if let Some(identity) = identity {
            args.push(identity.launch_argument().into());
        }
        args.extend(locale.launch_arguments().into_iter().map(std::ffi::OsString::from));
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
        // Hold the file for this attempt only. Local setup, spawn errors and
        // version changes must never consult another process's diagnostics.
        let diagnostics = (kuvo_os::platform::ON_LINUX && unprotected.is_none())
            .then(|| fs::File::open(home.join("run/browser.log")).ok()).flatten();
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
            unprotected,
            identity: None,
            desktop,
            locale: Arc::new(locale.clone()),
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
                let no_sandbox = error.kind() != io::ErrorKind::TimedOut && diagnostics.is_some_and(|file| {
                    use std::io::Read;
                    let mut text = String::new();
                    file.take(32 * 1024).read_to_string(&mut text).is_ok() && text.lines().any(|line| {
                        line.contains("FATAL:") && line.contains("zygote_host_impl_linux.cc")
                            && line.contains("] No usable sandbox!")
                    })
                });
                Err(LaunchError { cause: error, no_sandbox })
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
        let mut streams = HashMap::<String, mpsc::Sender<Value>>::new();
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
                    Some(Command::Frames(id, send))=>{
                        streams.retain(|_,stream| !stream.is_closed());
                        streams.insert(id,send);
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
                        }else if let Ok(event)=serde_json::from_value::<Event>(message){
                            if event.method=="Page.screencastFrame" {
                                if let Some(id)=event.session_id && let Some(stream)=streams.get(&id)
                                    && stream.try_send(event.params).is_err(){ streams.remove(&id); }
                            }else if !event.method.starts_with("Runtime.") || event.method=="Runtime.bindingCalled" {
                                // Manual sign-in can enable Runtime. Keep console traffic
                                // and execution context events out of the control backlog.
                                if event.method=="Target.detachedFromTarget" && let Some(id)=event.params["sessionId"].as_str(){ streams.remove(id); }
                                let _=events.send(event);
                            }
                        }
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
    use kuvo_os::locale::{Facts, Paper};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    type Requests = Arc<Mutex<Vec<(String, String)>>>;

    /// What a page, worker or frame of the test says about itself.
    const REPORT: &str = "navigator.userAgent + '|' + JSON.stringify(navigator.userAgentData.brands)";

    /// A server of the test's own, on `127.0.0.1` and (as another site) `localhost`: pages and
    /// workers that report what they see, and every request's headers.
    fn serve() -> (u16, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Requests::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || answer(stream, &log));
            }
        });
        (port, seen)
    }
    fn answer(mut stream: std::net::TcpStream, log: &Requests) {
        let mut buffer = [0u8; 8192];
        let count = stream.read(&mut buffer).unwrap_or(0);
        // Chrome opens spare connections ahead of its requests: they say nothing.
        if count == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..count]).to_string();
        let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
        log.lock().unwrap().push((path.clone(), request));
        let (kind, body) = match path.as_str() {
            "/worker.js" => ("text/javascript", format!("postMessage({REPORT});")),
            "/shared.js" => ("text/javascript", format!("onconnect = e => e.ports[0].postMessage({REPORT});")),
            "/sw.js" => ("text/javascript", format!("addEventListener('message', e => e.source.postMessage({REPORT}));")),
            "/frame" => ("text/html", format!("<script>parent.postMessage({REPORT}, '*')</script>")),
            _ => ("text/html", "<!doctype html><title>t</title>".to_owned()),
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\naccess-control-allow-origin: *\r\n\r\n{body}",
            body.len()
        );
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
                json!({"expression":expression,"awaitPromise":true,"returnByValue":true,"userGesture":true}),
                Some(session),
            )
            .await
            .unwrap();
        assert!(answer.get("exceptionDetails").is_none(), "{answer}");
        answer["result"]["value"].clone()
    }

    /// Stops Chrome and clears the temporary home, even when the test fails.
    struct Cleanup(Pipe, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.0.stop();
            std::thread::sleep(Duration::from_millis(500));
            let _ = fs::remove_dir_all(&self.1);
        }
    }

    /// A copy of the build whose `chromium-version` is whatever the test says, made of links to it.
    fn build_saying(build: &Path, version: &str, folder: &Path) -> std::path::PathBuf {
        let copy = folder.join("build");
        fs::create_dir_all(&copy).unwrap();
        for entry in fs::read_dir(build).unwrap().flatten() {
            if entry.file_name() != "chromium-version" {
                #[cfg(unix)]
                std::os::unix::fs::symlink(entry.path(), copy.join(entry.file_name())).unwrap();
            }
        }
        fs::write(copy.join("chromium-version"), format!("{version}\n")).unwrap();
        copy
    }

    fn locale(languages: &[&str], paper: Option<Paper>) -> PageLocale {
        let languages = languages.iter().map(|tag| (*tag).to_owned()).collect();
        PageLocale::of(Facts { languages, paper }, None)
    }

    /// A stand-in for Chrome on its DevTools pipe, which keeps what it was started with and asked.
    #[cfg(unix)]
    const CHROME: &str = r#"
use strict;
use IO::Handle;
$/ = "\0";
open(my $kept, '>', "$0.asked") or die;
open(my $in, '<&=', 3) or die;
open(my $out, '>&=', 4) or die;
$_->autoflush(1) for $kept, $out;
print $kept "$_\n" for @ARGV;
while (my $request = <$in>) {
    chomp $request;
    print $kept "$request\n";
    my ($id) = $request =~ /"id":(\d+)/;
    print $out "{\"id\":$id,\"result\":{\"product\":\"Chrome/158.0.8127.91\"}}\0";
}
"#;

    /// What Chrome is started with, and asked as a page opens and is saved as a PDF: the launch
    /// arguments, the page's override and the print settings.
    #[cfg(unix)]
    async fn asked_of_chrome(locale: &PageLocale) -> Option<(Vec<String>, Value, Value)> {
        use std::os::unix::fs::PermissionsExt as _;
        let Some(perl) = ["/usr/bin/perl", "/bin/perl"]
            .into_iter()
            .find(|path| Path::new(path).exists())
        else {
            eprintln!("skipped: no perl to stand in for Chrome");
            return None;
        };
        let folder = tempfile::tempdir().unwrap();
        let (home, build) = (folder.path().join("home"), folder.path().join("build"));
        fs::create_dir_all(home.join("run")).unwrap();
        fs::create_dir_all(&build).unwrap();
        fs::write(build.join("chromium-version"), "158.0.8127.91\n").unwrap();
        let chrome = build.join("chrome");
        fs::write(&chrome, format!("#!{perl}\n{CHROME}")).unwrap();
        fs::set_permissions(&chrome, fs::Permissions::from_mode(0o700)).unwrap();

        let pipe = Pipe::launch(&home, &build, locale).await.unwrap();
        pipe.present_as_chrome("page").await.unwrap();
        pipe.print("page").await.unwrap();
        pipe.stop_and_wait().await;

        let asked = fs::read_to_string(build.join("chrome.asked")).unwrap();
        let (requests, arguments): (Vec<_>, Vec<_>) =
            asked.lines().partition(|line| line.starts_with('{'));
        let params = |method: &str| {
            requests
                .iter()
                .map(|request| serde_json::from_str::<Value>(request).unwrap())
                .find(|request| request["method"] == method)
                .unwrap_or_else(|| panic!("{method} wasn't asked: {asked}"))["params"]
                .clone()
        };
        Some((
            arguments.into_iter().map(str::to_owned).collect(),
            params("Emulation.setUserAgentOverride"),
            params("Page.printToPDF"),
        ))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pages_and_pdfs_take_the_computers_languages_and_paper() {
        let american = locale(&["es-US", "en-US"], Some(Paper::Letter));
        let Some((arguments, page, pdf)) = asked_of_chrome(&american).await else {
            return;
        };
        for expected in ["--lang=es-US", "--accept-lang=es-US,es,en-US,en"] {
            assert!(arguments.iter().any(|one| one == expected), "{expected}: {arguments:?}");
        }
        assert_eq!(page["acceptLanguage"], "es-US,es,en-US,en");
        // The page is still named as Chrome.
        assert!(page["userAgent"].as_str().unwrap().contains("Chrome/158.0.0.0"), "{page}");
        assert_eq!((&pdf["paperWidth"], &pdf["paperHeight"]), (&json!(8.5), &json!(11.0)));
        // A page's own CSS size comes before the computer's paper.
        assert_eq!(pdf["preferCSSPageSize"], true);

        let german = locale(&["de-DE"], Some(Paper::A4));
        let (_, page, pdf) = asked_of_chrome(&german).await.unwrap();
        assert_eq!(page["acceptLanguage"], "de-DE,de");
        assert_eq!((&pdf["paperWidth"], &pdf["paperHeight"]), (&json!(8.27), &json!(11.69)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_computer_that_says_nothing_keeps_chromes_languages_and_a4() {
        let Some((arguments, page, pdf)) = asked_of_chrome(&locale(&[], None)).await else {
            return;
        };
        assert!(!arguments.iter().any(|one| one.starts_with("--lang") || one.starts_with("--accept-lang")), "{arguments:?}");
        assert!(page.get("acceptLanguage").is_none(), "{page}");
        assert_eq!(pdf["paperWidth"], 8.27);
    }

    /// Real headless Chrome, a profile of its own in a temporary home: a page, its workers, its
    /// frames, its popups and its requests never say "Headless", and name the browser's real
    /// version. `pinned` is what the build's `chromium-version` says (`None`: the build's own).
    async fn check(pinned: Option<&str>) {
        let build = std::path::PathBuf::from(
            std::env::var_os("KUVO_TEST_CHROME_BUILD").expect("KUVO_TEST_CHROME_BUILD"),
        );
        let home = std::env::temp_dir().join(format!(
            "kuvo-identity-{}-{}",
            std::process::id(),
            pinned.is_some()
        ));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("run")).unwrap();
        let build = match pinned {
            Some(version) => build_saying(&build, version, &home),
            None => build,
        };
        let pipe = Pipe::launch(&home, &build, &locale(&["tr-TR", "en-US"], None))
            .await
            .unwrap();
        let _cleanup = Cleanup(pipe.clone(), home.clone());
        let identity = pipe.identity().expect("the browser's identity").clone();
        let real = pipe.call("Browser.getVersion", json!({}), None).await.unwrap();
        let version = Identity::version_in(real["product"].as_str().unwrap()).unwrap().to_owned();
        let major = version.split('.').next().unwrap().to_owned();
        assert_eq!(identity.user_agent, Identity::of(&version, &Host::current()).unwrap().user_agent);
        // The browser's own answer, before any page is asked.
        assert_eq!(real["userAgent"], identity.user_agent.as_str());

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
        // As the manager does: a frame of another site is its own process, dressed before it loads.
        pipe.call(
            "Target.setAutoAttach",
            json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}),
            Some(&session),
        )
        .await
        .unwrap();
        let mut events = pipe.events();
        let dresser = pipe.clone();
        let page_session = session.clone();
        let dressing = tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                if event.method == "Target.attachedToTarget"
                    && event.session_id.as_deref() == Some(page_session.as_str())
                    && let Some(frame) = event.params["sessionId"].as_str()
                {
                    if event.params["targetInfo"]["type"] == "iframe" {
                        dresser.present_as_chrome(frame).await.unwrap();
                    }
                    let _ = dresser.call("Runtime.runIfWaitingForDebugger", json!({}), Some(frame)).await;
                }
            }
        });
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

        let mut reports = vec![("page", evaluate(&pipe, &session, REPORT).await)];
        for (name, script) in [
            ("dedicated worker", "new Promise(done => { const w = new Worker('/worker.js'); w.onmessage = e => done(e.data); })"),
            ("shared worker", "new Promise(done => { const w = new SharedWorker('/shared.js'); w.port.onmessage = e => done(e.data); })"),
            ("service worker", "navigator.serviceWorker.register('/sw.js').then(() => navigator.serviceWorker.ready).then(r => new Promise(done => { navigator.serviceWorker.onmessage = e => done(e.data); r.active.postMessage(1); }))"),
            ("cross-site frame", &format!("new Promise(done => {{ onmessage = e => done(e.data); const f = document.createElement('iframe'); f.src = 'http://localhost:{port}/frame'; document.body.append(f); }})")),
        ] {
            reports.push((name, evaluate(&pipe, &session, script).await));
        }
        assert_eq!(evaluate(&pipe, &session, "fetch('/echo').then(r => r.status)").await, 200);
        assert_eq!(
            evaluate(&pipe, &session, "navigator.languages").await,
            json!(["tr-TR", "tr", "en-US", "en"])
        );
        // A popup's first request is made before anything can be applied to it.
        evaluate(&pipe, &session, "window.open('/popup') && true").await;
        for _ in 0..100 {
            if seen.lock().unwrap().iter().any(|(path, _)| path == "/popup") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let high = evaluate(
            &pipe,
            &session,
            "navigator.userAgentData.getHighEntropyValues(['fullVersionList','platform','architecture','platformVersion']).then(v => JSON.stringify(v))",
        )
        .await;
        let requests = seen.lock().unwrap().clone();
        dressing.abort();

        for (name, report) in &reports {
            let (agent, brands) = report.as_str().unwrap().split_once('|').unwrap();
            assert_eq!(agent, identity.user_agent, "{name}");
            assert!(agent.contains(&format!("Chrome/{major}.0.0.0")), "{name}");
            assert!(!report.as_str().unwrap().contains("Headless"), "{name}: {report}");
            assert!(brands.contains(&format!("\"brand\":\"Chromium\",\"version\":\"{major}\"")), "{name}: {brands}");
            // Only a page's own override adds "Google Chrome": Chrome for Testing's own list for
            // the workers that no page owns (shared and service) names Chromium alone.
            if !name.ends_with("worker") || *name == "dedicated worker" {
                assert!(brands.contains(&format!("\"brand\":\"Google Chrome\",\"version\":\"{major}\"")), "{name}: {brands}");
            }
        }
        let high = high.as_str().unwrap();
        assert!(!high.contains("Headless"), "{high}");
        assert!(high.contains(&format!("\"version\":\"{version}\"")), "{high}");
        let mut checked = 0;
        for (path, request) in requests.iter().filter(|(path, _)| ["/", "/echo", "/frame", "/worker.js", "/sw.js"].contains(&path.as_str())) {
            let agent = header(request, "user-agent").unwrap_or_else(|| panic!("{path} sent no User-Agent: {requests:?}"));
            assert_eq!(agent, identity.user_agent, "{path}");
            if path != "/worker.js" && path != "/sw.js" {
                let hints = header(request, "sec-ch-ua").unwrap_or_else(|| panic!("{path} sent no Sec-CH-UA: {request}"));
                assert!(!hints.contains("Headless") && hints.contains("Google Chrome") && hints.contains(&format!("v=\"{major}\"")), "{path}: {hints}");
            }
            checked += 1;
        }
        assert!(checked >= 4, "{requests:?}");
        // The popup's very first request: a Chrome user agent, and no sign of "Headless".
        let popup = requests.iter().find(|(path, _)| path == "/popup").expect("the popup's request");
        assert_eq!(header(&popup.1, "user-agent").as_deref(), Some(identity.user_agent.as_str()));
        if let Some(hints) = header(&popup.1, "sec-ch-ua") {
            assert!(!hints.contains("Headless"), "popup: {hints}");
        }
        for path in ["/", "/popup"] {
            let (_, request) = requests.iter().find(|(seen, _)| seen == path).unwrap();
            let languages = header(request, "accept-language").unwrap_or_default();
            assert!(languages.starts_with("tr-TR,tr;q="), "{path}: {languages}");
        }
        eprintln!("popup first request Sec-CH-UA: {:?}", header(&popup.1, "sec-ch-ua"));
    }

    #[tokio::test]
    #[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build (read only)"]
    async fn chrome_names_itself_as_regular_chrome_everywhere() {
        check(None).await;
    }

    /// A build whose version file is wrong is started again with what Chrome itself reports.
    #[tokio::test]
    #[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build (read only)"]
    async fn a_wrong_version_file_is_corrected_by_chromes_own_answer() {
        check(Some("1.0.0.0")).await;
    }
}
