//! Signing in on a page: the user's own sign-in and filling it from the vault.
use super::*;

impl Context<'_> {
    pub(super) async fn capture(&self) -> io::Result<String> {
        if self.run(&self.hiding_code("mask"), self.codes().await).await? != "ok" {
            return Err(bad("Couldn't hide the filled fields."));
        }
        let capture=async {
            let metrics=self.live.pipe.call("Page.getLayoutMetrics",json!({}),Some(&self.p.session)).await?;
            let view=&metrics["cssVisualViewport"];
            let ratio=self.live.evaluate(&self.p,"window.devicePixelRatio",false,true).await.ok().and_then(|v|v.as_f64()).unwrap_or(1.0);
            let width=view["clientWidth"].as_f64().unwrap_or(1280.0).max(1.0);let scale=(1280.0/width).min(1.0);
            let captured=self.live.pipe.call("Page.captureScreenshot",json!({"format":"png","clip":{"x":view["pageX"],"y":view["pageY"],"width":width,"height":view["clientHeight"],"scale":scale/ratio}}),Some(&self.p.session)).await?;
            captured["data"].as_str().map(str::to_owned).ok_or_else(||bad("No picture."))
        }.await;
        let _ = self.run(self.live.config.script("unmask"), json!({})).await;
        capture
    }
    pub(super) async fn pdf(&self, file: &Path) -> io::Result<usize> {
        if self
            .run(&self.hiding_code("printMask"), self.codes().await)
            .await?
            != "ok"
        {
            return Err(bad("Couldn't hide the filled fields."));
        }
        let data = self.live.pipe.print(&self.p.session).await;
        let _ = self
            .run(self.live.config.script("printUnmask"), json!({}))
            .await;
        let data = STANDARD
            .decode(words(&data?["data"]))
            .map_err(io::Error::other)?;
        let count = regex::bytes::Regex::new(r"/Type\s*/Page[^s]")
            .map_err(io::Error::other)?
            .find_iter(&data)
            .count();
        kuvo_store::files::write_secret(file, &data)?;
        Ok(count)
    }
    pub(super) async fn upload(&self, index: Option<i64>, args: &Value) -> io::Result<Value> {
        let paths: Vec<_> = args["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(expand)
            .map(|p| {
                if p.is_absolute() {
                    p
                } else {
                    std::env::current_dir().unwrap_or_default().join(p)
                }
            })
            .collect();
        let Some(index) = index.filter(|_| !paths.is_empty()) else {
            return Ok(text("Missing index or files.", true));
        };
        if let Err(why) = self.rights.resources.files("read", &paths).await {
            return Ok(text(why, true));
        }
        if let Some(file) = paths.iter().find(|p| !p.is_file()) {
            return Ok(text(
                format!(
                    "Can't read {} on this machine. Give its full path.",
                    file.display()
                ),
                false,
            ));
        }
        if let Some(file) = paths.iter().find(|p| self.rights.is_secret(&p.to_string_lossy())) {
            return Ok(text(format!("Not attached: {} is one of Kuvo’s own private files, which Kuvo’s browser never uploads.", file.display()), true));
        }
        if let Some(file) = paths.iter().find(|p| !self.rights.allows("read", p)) {
            return Ok(text(
                format!(
                    "Not attached: {} is outside this conversation's folder, and this session asks before reading files elsewhere. Ask the user first; if they agree, copy it into the folder (a command, which asks them) and attach it from there.",
                    file.display()
                ),
                true,
            ));
        }
        let body = format!(
            "{}\n{}",
            self.live.config.script("find"),
            self.live.config.script("fileInput")
        );
        let found = self
            .script_value(&body, json!({"index":index}), false)
            .await?;
        if found["type"] == "string" && found["value"] == "missing" {
            return Ok(text(
                format!(
                    "There's no element [{index}] on the page now. Take a fresh browser_snapshot."
                ),
                false,
            ));
        }
        if let Some(object) = found["objectId"].as_str() {
            self.live
                .pipe
                .call(
                    "DOM.setFileInputFiles",
                    json!({"files":paths,"objectId":object}),
                    Some(&self.p.session),
                )
                .await?;
        } else {
            self.live
                .pipe
                .call(
                    "Page.setInterceptFileChooserDialog",
                    json!({"enabled":true}),
                    Some(&self.p.session),
                )
                .await?;
            let mut events = self.live.pipe.events();
            let attached = async {
                self.action("click", json!({"index":index})).await?;
                let chooser = tokio::time::timeout(Duration::from_secs(4), async {
                    loop {
                        let event = events.recv().await.ok()?;
                        if event.method == "Page.fileChooserOpened"
                            && event.session_id.as_deref() == Some(&self.p.session)
                        {
                            return event.params["backendNodeId"].as_u64();
                        }
                    }
                })
                .await
                .ok()
                .flatten();
                if let Some(node) = chooser {
                    self.live
                        .pipe
                        .call(
                            "DOM.setFileInputFiles",
                            json!({"files":paths,"backendNodeId":node}),
                            Some(&self.p.session),
                        )
                        .await?;
                    Ok::<_, io::Error>(true)
                } else {
                    Ok(false)
                }
            }
            .await;
            if !attached? {
                return Ok(text(
                    format!(
                        "[{index}] didn't open a file picker. Give the number of the upload button or its file input."
                    ),
                    false,
                ));
            }
        }
        sleep(Duration::from_millis(400)).await;
        Ok(text(
            format!(
                "Attached {}.\n\n{}",
                if paths.len() == 1 {
                    "the file".into()
                } else {
                    format!("{} files", paths.len())
                },
                self.snapshot().await
            ),
            false,
        ))
    }
}
pub(super) async fn sign_in(
    ctx: &mut Context<'_>,
    server: &ToolServer,
    args: &Value,
) -> io::Result<Value> {
    let username = integer(&args["username"]);
    let password = integer(&args["password"]);
    if username.is_none() && password.is_none() {
        return Ok(text(
            "Name the username field, the password field, or both, by number.",
            true,
        ));
    }
    let address = ctx.live.address(&ctx.p).await;
    let Some(host) = fill_site(&address) else {
        return Ok(text("Open the sign-in page first.", false));
    };
    let fields: Vec<_> = [
        (password, "password", "the password"),
        (username, "text", "the username"),
    ]
    .into_iter()
    .filter_map(|(index, wanted, what)| Some((index?, wanted, what)))
    .collect();
    for (index, wanted, _) in &fields {
        if let Some(problem) = ctx.checked(*index, wanted).await? {
            return Ok(text(problem, false));
        }
    }
    let why = args["why"].as_str().and_then(kuvo_engine::ask_reason);
    let mut request = json!({"origin":address,"purpose":"sign-in"});
    if let Some(why) = &why {
        request["why"] = json!(why);
    }
    if let Some(item) = args["item"].as_str() {
        request["item"] = json!(item);
    }
    let vault = ctx.vault(server, request).await?;
    let mut kept_name = None;
    let answer=match vault {
        Some((200,vault))=>{kept_name=vault["item"]["name"].as_str().map(str::to_owned);json!({"type":"signIn","username":vault["username"],"password":vault["values"]["password"]})},
        Some((status,error)) if status==403||status==409||(args["item"].is_string()&&status!=423)=>{let said=error["message"].as_str().unwrap_or("The vault didn't fill that.");return Ok(text(said,status!=403&&!crate::vault::asked_and_open(said)))},
        _ => {
            let mut ask = json!({
                "kind":"signIn", "host":host, "username":username.is_some(), "password":password.is_some(),
                "origin":url::Url::parse(&address).ok().map(|url| url.origin().ascii_serialization()),
            });
            if let Some(why) = why {
                ask["prompt"] = json!(why);
            }
            ctx.ask_user(ask).await?
        }
    };
    if answer["type"] != "signIn" {
        return Ok(text(no_answer(&answer, "sign in"), false));
    }
    let offered = [
        (username, "text", "the username", words(&answer["username"])),
        (
            password,
            "password",
            "the password",
            words(&answer["password"]),
        ),
    ];
    let offered: Vec<_> = offered
        .into_iter()
        .filter_map(|(index, wanted, what, value)| Some((index?, wanted, what, value)))
        .filter(|(_, _, _, value)| !value.is_empty())
        .collect();
    if offered.is_empty() {
        return Ok(text(
            kept_name.map_or_else(
                || "The user didn't give a sign-in for that.".into(),
                |name| format!("“{name}” has nothing for those fields."),
            ),
            false,
        ));
    }
    let check = offered
        .iter()
        .map(|(index, wanted, _, _)| (*index, *wanted))
        .collect::<Vec<_>>();
    if let Some(problem) = ctx.same_page(&host, &check).await? {
        return Ok(text(problem, false));
    }
    let mut filled = Vec::new();
    for (index, wanted, what, value) in offered {
        let result = ctx.fill(index, value, wanted, &host).await?;
        if result != "ok" {
            return Ok(text(result, false));
        }
        filled.push(what);
    }
    sleep(Duration::from_millis(300)).await;
    let from = kept_name.map_or_else(String::new, |name| format!(" from the vault's “{name}”"));
    Ok(text(
        format!(
            "Filled {} for {host}{from} (you can't see them). Submit the form to sign in.\n\n{}",
            filled.join(" and "),
            ctx.snapshot().await
        ),
        false,
    ))
}
pub(super) async fn fill_vault(
    ctx: &mut Context<'_>,
    server: &ToolServer,
    args: &Value,
) -> io::Result<Value> {
    let (Some(index), Some(item)) = (
        integer(&args["index"]),
        args["item"].as_str().filter(|s| !s.is_empty()),
    ) else {
        return Ok(text(
            "Name the field by its number and the vault item to fill it from.",
            true,
        ));
    };
    let address = ctx.live.address(&ctx.p).await;
    let Some(host) = fill_site(&address) else {
        return Ok(text("Open the page first.", false));
    };
    let kind = ctx.action("fieldKind", json!({"index":index})).await?;
    if kind == "missing" {
        return Ok(text(
            format!("There's no element [{index}] on the page now. Take a fresh browser_snapshot."),
            false,
        ));
    }
    if !matches!(kind.as_str(), "text" | "password") {
        return Ok(text(format!("[{index}] isn't a field to fill."), false));
    }
    let mut request = json!({"origin":address,"purpose":"field","item":item});
    for name in ["field", "why"] {
        if let Some(value) = args[name].as_str() {
            request[name] = json!(value);
        }
    }
    let Some((status, answer)) = ctx.vault(server, request).await? else {
        return Ok(text(
            "This machine's vault can't be reached now. Try again in a moment.",
            true,
        ));
    };
    if status != 200 {
        let said = answer["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("The vault didn't fill that ({status})."));
        let failed = status != 403 && !crate::vault::asked_and_open(&said);
        return Ok(text(said, failed));
    }
    let name = words(&answer["item"]["name"]);
    let Some((field, value)) = answer["values"].as_object().and_then(|m| m.iter().next()) else {
        return Ok(text(format!("“{name}” has nothing to fill there."), false));
    };
    let wanted = if field == "password" {
        "password"
    } else {
        "code"
    };
    if let Some(problem) = ctx.same_page(&host, &[(index, wanted)]).await? {
        return Ok(text(problem, false));
    }
    let result = ctx.fill(index, words(value), wanted, &host).await?;
    if result != "ok" {
        return Ok(text(result, false));
    }
    sleep(Duration::from_millis(300)).await;
    Ok(text(
        format!(
            "Filled [{index}] with “{name}”'s {field} (you can't see it).\n\n{}",
            ctx.snapshot().await
        ),
        false,
    ))
}
