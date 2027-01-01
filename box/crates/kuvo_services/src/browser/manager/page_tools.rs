//! The browser tools an agent calls, run on a page.
use super::*;

pub(super) async fn perform(
    live: &Arc<Living>,
    server: &ToolServer,
    caller: Option<&str>,
    session_bound: bool,
    rights: Access,
    params: &Value,
    cancel: &CancellationToken,
) -> io::Result<Value> {
    let name = words(&params["name"]);
    let args = &params["arguments"];
    if matches!(name, "browser_navigate" | "browser_new_tab")
        && let Some(target) = live.destination(words(&args["url"]))
    {
        if let Err(why) = rights.open(&target).await { return Ok(text(why, true)); }
        if let Some(file) = rights.outside(&target) {
            return Ok(text(rights.refusal(&file), true));
        }
    }
    let mut permit = Some(
        live.turn
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?,
    );
    if let Some(session) = caller && server.root_bot(rights.resources.root().unwrap_or(session)).await {
        live.note_task(session).await?;
    }
    let mut p = if name == "browser_tabs" {
        let action = args["action"].as_str().unwrap_or("list");
        if action == "list" {
            return Ok(text(tab_list(live, &rights, caller).await?, false));
        }
        let number = integer(&args["tab"]).unwrap_or(0);
        let panel_gate = live.panel_gate.lock().await;
        let targets = live.refresh_targets().await?;
        let Some(chosen) = number
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|i| targets.get(i))
        else {
            return Ok(text(
                format!(
                    "There's no tab [{number}]. {}",
                    tab_list(live, &rights, caller).await?
                ),
                false,
            ));
        };
        let state = live.tabs.lock().await;
        if !state.available_to(&chosen.target_id, caller)
            || state.held.contains_key(&chosen.target_id)
            || (action == "close"
                && !state.claims.get(&chosen.target_id).is_some_and(|c| Some(c.session.as_str()) == caller))
        {
            return Ok(text(format!("Tab [{number}] isn’t available for that action."), false));
        }
        drop(state);
        drop(panel_gate);
        if let Err(why) = rights.open(&chosen.url).await { return Ok(text(why, true)); }
        if let Some(file) = rights.outside(&chosen.url) {
            return Ok(text(
                if rights.is_secret(&file) {
                    format!(
                        "Tab [{number}] shows one of Kuvo’s own private files, which Kuvo’s browser never opens. Pick another, or open one with browser_new_tab."
                    )
                } else {
                    format!(
                        "Tab [{number}] shows a file outside this conversation's folder, which this session asks about before reading. Pick another, or open one with browser_new_tab."
                    )
                },
                false,
            ));
        }
        if action == "close" {
            live.close_page(&chosen.target_id).await?;
            return Ok(text(
                format!(
                    "Closed tab [{number}]. {}",
                    tab_list(live, &rights, caller).await?
                ),
                false,
            ));
        }
        live.use_page(&chosen.target_id, caller).await?
    } else if name == "browser_new_tab" {
        live.create(caller).await?
    } else {
        live.choose(caller, &rights, &mut permit).await?
    };
    if rights.checks_addresses() && !matches!(name, "browser_navigate" | "browser_new_tab")
        && let Err(why) = rights.open(&live.address(&p).await).await
    {
        return Ok(text(why, true));
    }
    if !rights.anywhere() {
        let tree = live
            .pipe
            .call("Page.getResourceTree", json!({}), Some(&p.session))
            .await?;
        if access::outside_in_tree(&tree["frameTree"], &rights).is_some() {
            p = live.create(caller).await?;
        }
    }
    let mut context = Context::start(
        live,
        p,
        caller,
        session_bound,
        rights,
        permit.expect("browser turn"),
        args["accept_dialog"] == true,
        cancel,
    )
    .await?;
    if session_bound && let Some(session) = caller
        && matches!(name, "browser_sign_in" | "browser_ask_code" | "browser_ask_user")
    {
        context.ask_author = live.engine.ask_author(session, name, args).await;
    }
    let result = run_tool(&mut context, server, name, args).await;
    // (Looking at the page again could ask the person something else first.)
    if context.left { return result; }
    if context.rights.checks_addresses() {
        drop(context.rights.requests.write().await);
    }
    // Recheck a file page's resources before any model-visible result is returned.
    let held_back = if !context.rights.anywhere() {
        let tree = context
            .live
            .pipe
            .call("Page.getResourceTree", json!({}), Some(&context.p.session))
            .await;
        match tree {
            Ok(tree) => access::outside_in_tree(&tree["frameTree"], &context.rights).map(Some),
            Err(_) => Some(None),
        }
    } else {
        None
    };
    let final_address = if context.rights.checks_addresses() && context.rights.refused.get().is_none() {
        context.rights.open(&live.address(&context.p).await).await
    } else { Ok(()) };
    context.disengage().await;
    if let Some(why) = context.rights.refused.get() { return Ok(text(why.clone(), true)); }
    if let Err(why) = final_address { return Ok(text(why, true)); }
    if let Some(file) = held_back {
        // (One of Kuvo's own files is never opened: taking the step again wouldn't help.)
        if let Some(file) = file.filter(|file| context.rights.is_secret(file)) {
            return Ok(text(context.rights.refusal(&file), true));
        }
        return Ok(text(
            "The page had files from outside this conversation's folder in it, which this session asks about before reading, so this step's result was held back. Take the step again.",
            true,
        ));
    }
    let mut value = result?;
    let notes = context.notes().await;
    if !notes.is_empty()
        && let Some(content) = value["content"].as_array_mut()
    {
        if let Some(first) = content.first_mut().filter(|first| first["type"] == "text") {
            first["text"] = json!(format!("{notes}{}", words(&first["text"])));
        } else {
            content.insert(0, json!({"type":"text","text":notes}));
        }
    }
    Ok(value)
}

pub(super) async fn run_tool(
    ctx: &mut Context<'_>,
    server: &ToolServer,
    name: &str,
    args: &Value,
) -> io::Result<Value> {
    let index = integer(&args["index"]);
    let named = |key: &str| args[key].as_str();
    let say = |message: String| Ok(text(message, false));
    match name {
        "browser_navigate" | "browser_new_tab" => {
            let input = named("url").unwrap_or_default();
            if input.is_empty() {
                return if name == "browser_new_tab" {
                    say(ctx.snapshot().await)
                } else {
                    Ok(text("Missing url.", true))
                };
            }
            let outcome = ctx.live.go(&ctx.p, input).await?;
            if let Some(error) = outcome["errorText"]
                .as_str()
                .filter(|e| *e != "net::ERR_ABORTED")
            {
                ctx.live.settle(&ctx.p, false).await;
                return Ok(text(
                    format!(
                        "Couldn't open {}: {error}\n\n{}",
                        ctx.live.destination(input).unwrap_or_default(),
                        ctx.snapshot().await
                    ),
                    true,
                ));
            }
            ctx.live.settle(&ctx.p, true).await;
            say(ctx.snapshot().await)
        }
        "browser_snapshot" | "browser_tabs" => say(ctx.snapshot().await),
        "browser_text" => {
            let value = ctx.words().await.unwrap_or_default();
            say(if value.is_empty() {
                "(no text)".into()
            } else {
                value
            })
        }
        "browser_click" => {
            let Some(index) = index else {
                return Ok(text("Missing index.", true));
            };
            ctx.point(index, "click").await;
            let before = ctx.live.address(&ctx.p).await;
            let old: HashSet<_> = ctx
                .live
                .refresh_targets()
                .await?
                .into_iter()
                .map(|t| t.target_id)
                .collect();
            let outcome = ctx.action("click", json!({"index":index})).await;
            // (The click closed its page before it could answer.)
            if outcome.is_err() && ctx.left_closed().await? {
                ctx.live.settle(&ctx.p, false).await;
                return say(format!("Clicked [{index}].\n\n{}", ctx.snapshot().await));
            }
            let outcome = outcome?;
            if outcome != "ok" {
                return say(outcome);
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline
                && ctx.live.address(&ctx.p).await == before
                && ctx
                    .live
                    .evaluate(&ctx.p, "document.readyState", false, true)
                    .await
                    .is_ok_and(|v| v != "loading")
            {
                sleep(Duration::from_millis(100)).await;
            }
            let opened = ctx.live.refresh_targets().await?.into_iter().find(|t| {
                !old.contains(&t.target_id) && t.opener_id.as_deref() == Some(&ctx.p.target)
            });
            if let Some(opened) = opened {
                ctx.disengage().await;
                ctx.p = ctx.live.use_page(&opened.target_id, ctx.caller).await?;
                ctx.engage().await?;
                ctx.live.settle(&ctx.p, true).await;
            } else {
                let changed = ctx.live.address(&ctx.p).await != before;
                ctx.settle(changed).await?;
            }
            say(format!("Clicked [{index}].\n\n{}", ctx.snapshot().await))
        }
        "browser_type" => {
            let (Some(index), Some(value)) = (index, named("text")) else {
                return Ok(text("Missing index or text.", true));
            };
            let submit = args["submit"] == true;
            ctx.point(index, "type").await;
            let outcome=ctx.action("type",json!({"index":index,"text":value,"submit":submit,"clear":args["clear"]!=false})).await?;
            if outcome != "ok" {
                return say(outcome);
            }
            ctx.settle(submit).await?;
            say(format!(
                "Typed into [{index}]{}.\n\n{}",
                if submit { " and submitted" } else { "" },
                ctx.snapshot().await
            ))
        }
        "browser_select" => {
            let (Some(index), Some(option)) = (index, named("option")) else {
                return Ok(text("Missing index or option.", true));
            };
            ctx.point(index, "select").await;
            let outcome = ctx
                .action("select", json!({"index":index,"option":option}))
                .await?;
            if outcome != "ok" {
                return say(outcome);
            }
            ctx.live.settle(&ctx.p, false).await;
            say(format!(
                "Selected “{option}” in [{index}].\n\n{}",
                ctx.snapshot().await
            ))
        }
        "browser_scroll" => {
            let pages = args["pages"].as_f64().filter(|n| *n != 0.0).unwrap_or(1.0);
            ctx.run("window.scrollBy({top: (down ? 1 : -1) * window.innerHeight * 0.85 * pages, behavior: 'instant'}); return 'ok';",json!({"down":args["direction"]!="up","pages":pages})).await?;
            sleep(Duration::from_millis(300)).await;
            say(ctx.snapshot().await)
        }
        "browser_press" => {
            let Some(key) = named("key").filter(|s| !s.is_empty()) else {
                return Ok(text("Missing key.", true));
            };
            let outcome = ctx
                .run(ctx.live.config.script("press"), json!({"key":key}))
                .await?;
            if outcome != "ok" {
                return say(outcome);
            }
            ctx.settle(key == "Enter").await?;
            say(format!("Pressed {key}.\n\n{}", ctx.snapshot().await))
        }
        "browser_back" | "browser_forward" => {
            let step = if name == "browser_back" { -1 } else { 1 };
            let history = ctx
                .live
                .pipe
                .call("Page.getNavigationHistory", json!({}), Some(&ctx.p.session))
                .await?;
            let at = history["currentIndex"].as_i64().unwrap_or(0) + step;
            let Some(entry) = usize::try_from(at)
                .ok()
                .and_then(|i| history["entries"].as_array()?.get(i))
            else {
                return Ok(text(
                    if step < 0 {
                        "There's no page to go back to."
                    } else {
                        "There's no page to go forward to."
                    },
                    false,
                ));
            };
            if let Err(why) = ctx.rights.open(words(&entry["url"])).await { return Ok(text(why, true)); }
            if let Some(file) = entry["url"]
                .as_str()
                .and_then(|url| ctx.rights.outside(url))
            {
                return Ok(text(ctx.rights.refusal(&file), true));
            }
            ctx.live
                .pipe
                .call(
                    "Page.navigateToHistoryEntry",
                    json!({"entryId":entry["id"]}),
                    Some(&ctx.p.session),
                )
                .await?;
            ctx.live.settle(&ctx.p, true).await;
            say(ctx.snapshot().await)
        }
        "browser_wait" => {
            if let Some(wanted) = named("text").filter(|s| !s.is_empty()) {
                let deadline = Instant::now() + Duration::from_secs(30);
                let needle = wanted.to_lowercase();
                while Instant::now() < deadline {
                    if ctx.words().await.is_ok_and(|words| words.to_lowercase().contains(&needle))
                    {
                        return say(format!(
                            "“{wanted}” is on the page.\n\n{}",
                            ctx.snapshot().await
                        ));
                    }
                    sleep(Duration::from_millis(500)).await;
                }
                return say(format!(
                    "“{wanted}” didn't show up in 30 seconds.\n\n{}",
                    ctx.snapshot().await
                ));
            }
            let seconds = args["seconds"]
                .as_f64()
                .filter(|s| *s != 0.0)
                .unwrap_or(2.0)
                .clamp(0.0, 10.0);
            sleep(Duration::from_secs_f64(seconds)).await;
            say(ctx.snapshot().await)
        }
        "browser_hover" => {
            let Some(index) = index else {
                return Ok(text("Missing index.", true));
            };
            let Some(rect) = ctx.point(index, "hover").await else {
                return say(format!(
                    "There's no element [{index}] on the page now. Take a fresh browser_snapshot."
                ));
            };
            let n = |key: &str| rect[key].as_f64().unwrap_or(0.0);
            let hover = json!({"type":"mouseMoved","x":n("x")+n("width")/2.0,"y":n("y")+n("height")/2.0});
            ctx.live.dispatch_mouse(&ctx.p, hover).await?;
            sleep(Duration::from_millis(400)).await;
            say(format!(
                "Hovered over [{index}].\n\n{}",
                ctx.snapshot().await
            ))
        }
        "browser_screenshot" => {
            let image = ctx.capture().await;
            match image {
                Ok(data) => {
                    Ok(json!({"content":[{"type":"image","data":data,"mimeType":"image/png"}]}))
                }
                Err(_) => Ok(text("Couldn't capture the page.", true)),
            }
        }
        "browser_save_pdf" => {
            let Some(given) = named("path") else {
                return Ok(text("Give a full path ending in .pdf.", true));
            };
            let file = expand(given);
            if !file.is_absolute() || !given.to_lowercase().ends_with(".pdf") {
                return Ok(text("Give a full path ending in .pdf.", true));
            }
            if !ctx.rights.can_look_up(&file) {
                return Ok(text(kuvo_os::given_path::REFUSAL, true));
            }
            if ctx.rights.is_secret(&file.to_string_lossy()) {
                return Ok(text(format!("Not saved: {} is in one of Kuvo’s own private folders, which Kuvo’s browser never writes in. Save it in the conversation's folder.", file.display()), true));
            }
            if let Err(why) = ctx.rights.resources.files("edit", std::slice::from_ref(&file)).await {
                return Ok(text(why, true));
            }
            if !ctx.rights.allows("edit", &file) {
                return Ok(text(
                    format!(
                        "Not saved: {} is outside this conversation's folder, and this session asks before writing files elsewhere. Save it in the folder; if the user wants it elsewhere, ask them first, then move it there (a command, which asks them).",
                        file.display()
                    ),
                    true,
                ));
            }
            if empty(&ctx.live.address(&ctx.p).await) {
                return Ok(text(
                    "The browser is empty. Open the page first: for a document, write it as an HTML file and open it (file:///…).",
                    true,
                ));
            }
            match ctx.pdf(&file).await {
                Ok(pages) => say(format!(
                    "Saved the page as a {}PDF at {}.",
                    if pages > 0 {
                        format!("{pages}-page ")
                    } else {
                        String::new()
                    },
                    file.display()
                )),
                Err(error) => Ok(text(
                    format!("Couldn't save the page as a PDF: {error}"),
                    true,
                )),
            }
        }
        "browser_upload" => ctx.upload(index, args).await,
        "browser_sign_in" => sign_in(ctx, server, args).await,
        "browser_fill" => fill_vault(ctx, server, args).await,
        "browser_ask_code" => {
            let Some(index) = index else {
                return Ok(text("Missing index.", true));
            };
            let Some(host) = fill_site(&ctx.live.address(&ctx.p).await) else {
                return Ok(text("Open the page that asks for the code first.", false));
            };
            if let Some(problem) = ctx.checked(index, "code").await? {
                return say(problem);
            }
            let answer = ctx
                .ask_user(
                    json!({"kind":"code","host":host,"prompt":named("prompt").unwrap_or_default()}),
                )
                .await?;
            if answer["type"] != "code" || words(&answer["code"]).is_empty() {
                return say(no_answer(&answer, "give a code"));
            }
            if let Some(problem) = ctx.same_page(&host, &[(index, "code")]).await? {
                return say(problem);
            }
            let (said, more) = match ctx.type_code(index, words(&answer["code"]), &host).await? {
                Typed::Whole => ("Typed the code: all of it is in (you can't see it). Submit it if the page doesn't on its own.".to_owned(), true),
                Typed::Taken => ("Typed the whole code (you can't see it), and the page took it by itself.".into(), true),
                Typed::Changed => ("The page changed the code as it was typed. Don't submit it: ask for the code again if it's still needed.".into(), true),
                Typed::Partly(typed, all) => (format!("Only {typed} of the code's {all} characters went in before the page changed. Don't submit it: ask for the code again if it's still needed."), true),
                Typed::Unfit(typed, takes) => (format!("The user's code has {typed} characters and the page takes {takes}: nothing was typed. Ask for it again."), false),
                Typed::Refused(why) => (why, false),
            };
            say(if more { format!("{said}\n\n{}", ctx.snapshot().await) } else { said })
        }
        "browser_ask_user" => {
            let Some(instruction) = named("instruction").filter(|s| !s.is_empty()) else {
                return Ok(text("Missing instruction.", true));
            };
            let host =
                host_of(&ctx.live.address(&ctx.p).await).unwrap_or_else(|| "the page".into());
            let answer = ctx
                .ask_user(json!({"kind":"action","host":host,"instruction":instruction}))
                .await?;
            if answer["type"] != "done" {
                return say(no_answer(&answer, "do it"));
            }
            ctx.live.settle(&ctx.p, false).await;
            say(format!(
                "The user says it's done.\n\n{}",
                ctx.snapshot().await
            ))
        }
        _ => Ok(text(format!("Unknown tool {name}."), true)),
    }
}
