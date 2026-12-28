//! A service turned off and on for one computer, between real Marketplace services, vaults and
//! relays: it stays signed in, no agent there uses it, and the page and the agents' tool agree.
use super::*;
use crate::marketplace::routes::skill_tools::Came;

fn network(lab_away: bool) -> Arc<Network> { super::older_skills::network(lab_away) }

fn seat<'a>(card: &'a Value, name: &str) -> &'a Value {
    card["signIns"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap_or_else(|| panic!("{name} in {card}"))
}

fn offers(row: &Value) -> Vec<&str> { row["actions"].as_array().unwrap().iter().map(|action| str_at(action, "id")).collect() }

/// The list's row for `id`, as the page is opened.
async fn listed(svc: &Arc<MarketplaceService>, id: &str) -> Value {
    let (status, market) = ask_at(svc, http::Method::GET, "kuvo/marketplace", None).await;
    assert_eq!(status, 200, "{market}");
    market["page"]["yours"].as_array().unwrap().iter().flat_map(|section| section["rows"].as_array().unwrap()).find(|row| row["id"] == id).unwrap().clone()
}

/// What agents on `name` are given for `id` (null: nothing they can use).
fn given(root: &Path, name: &str, id: &str) -> Value {
    let text = std::fs::read(root.join(name).join("box/marketplace/mcp-tools-v1.json")).unwrap();
    let given = serde_json::from_slice::<Value>(&text).unwrap()[format!("marketplace-{id}")].clone();
    if given["disabled"] == true { assert!(given.get("url").is_none(), "{given}"); return Value::Null; }
    given
}

/// What an open page on `svc` follows, from now on.
async fn following(svc: &Arc<MarketplaceService>) -> impl FnMut() -> futures_util::future::BoxFuture<'static, Value> + use<> {
    let told = Arc::new(tokio::sync::Mutex::new(Box::pin(svc.clone().follow_turned())));
    let first = told.lock().await.next().await.unwrap();
    assert_eq!(first.as_object().unwrap().keys().collect::<Vec<_>>(), ["n"], "as it opens it knows only how often: {first}");
    let mut now = first["n"].as_u64().unwrap();
    move || {
        now += 1;
        let (told, now) = (told.clone(), now);
        Box::pin(async move {
            let line = tokio::time::timeout(Duration::from_secs(20), async { told.lock().await.next().await.unwrap() }).await.expect("the open page is told");
            assert_eq!(line["n"], now, "{line}");
            line
        })
    }
}

async fn tool(svc: &Arc<MarketplaceService>, act: &str) -> Came {
    svc.change_service(json!({ "service": "token-example", "do": act }).as_object().unwrap(), false).await.unwrap()
}

/// Studio, Desk and Lab with one integration that takes a token, each signed in to it.
struct Three {
    root: tempfile::TempDir,
    network: Arc<Network>,
    client: reqwest::Client,
    boxes: Vec<(Arc<MarketplaceService>, Arc<VaultResident>, crate::marketplace::connections::RelayServer)>,
    server: tokio::task::JoinHandle<()>,
}

impl Three {
    async fn signed_in() -> Self {
        let root = tempfile::tempdir().unwrap();
        let network = network(false);
        let (provider, client, server) = provider().await;
        let mut boxes = Vec::new();
        for name in ["Studio", "Desk", "Lab"] { boxes.push(computer(root.path(), name, network.clone(), client.clone(), None).await); }
        let studio = &boxes[0].0;
        let (status, added) = ask(studio, http::Method::POST, "custom", Some(json!({ "title": "Token example", "url": format!("{}/mcp", provider.origin), "auth": "token" }))).await;
        assert_eq!(status, 200, "{added}");
        let app = studio.require_app("token-example").unwrap();
        for (svc, ..) in &boxes[1..] { assert_eq!(svc.shared_mutation("save-app", &json!({ "app": app })).await.0, 200); }
        provider.issued.lock().unwrap().push(SECRET.into());
        let (_, saved) = ask(studio, http::Method::POST, "token-example/save-token", Some(json!({ "token": SECRET, "computers": ["Studio", "Desk", "Lab"] }))).await;
        assert!(saved["computers"].as_array().unwrap().iter().all(|row| row["state"] == "signed-in"), "{saved}");
        // (As a resident does when its vault changes; these have none.)
        for (svc, ..) in &boxes { svc.connections.project_apps(None).await; }
        Self { root, network, client, boxes, server }
    }

    fn on(&self, name: &str) -> &Arc<MarketplaceService> {
        &self.boxes[["Studio", "Desk", "Lab"].iter().position(|each| *each == name).unwrap()].0
    }

    /// The token `name` keeps for it.
    async fn kept(&self, name: &str) -> Option<String> {
        let at = ["Studio", "Desk", "Lab"].iter().position(|each| *each == name).unwrap();
        let named = crate::marketplace::connections::credentials_name(&self.boxes[0].0.require_app("token-example").unwrap());
        self.boxes[at].1.with_vault(move |v| {
            let Some(item) = v.named(&named)? else { return Ok(None) };
            Ok(Some(v.values(&item.id)?["token"].expose().to_owned()))
        }).await.unwrap()
    }

    /// Everything asked of the other computers since this was last called.
    fn asked(&self) -> Vec<(String, String)> {
        self.network.asked.lock().unwrap().drain(..).map(|(name, item, _)| (name, item)).collect()
    }

    async fn stop(self) {
        for (_, _, relay) in self.boxes { relay.stop().await; }
        self.server.abort();
    }
}

const SECRET: &str = "fixture-token-for-turning-off";

/// Turned off for Desk from Studio: only Desk is told, once. No agent there gets it, one that has
/// it already is told why, and the token is still in Desk's vault, so on again asks for nothing.
#[tokio::test]
async fn off_on_another_computer_is_one_message_and_keeps_its_sign_in() {
    let three = Three::signed_in().await;
    let (studio, root) = (three.on("Studio"), three.root.path());
    let (_, page) = ask(studio, http::Method::GET, "token-example", None).await;
    assert_eq!(offers(seat(&page, "Desk")), ["turn-off", "sign-out", "sign-in-again"]);
    let had = given(root, "Desk", "token-example");
    let call = |id: u32, method: &str| three.client.post(had["url"].as_str().unwrap()).header("authorization", had["headers"]["Authorization"].as_str().unwrap()).json(&json!({ "jsonrpc": "2.0", "id": id, "method": method }));
    assert_eq!(call(1, "initialize").send().await.unwrap().status(), 200);
    three.asked();

    let (status, turned) = ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({ "computer": "Desk" }))).await;
    assert_eq!(status, 200, "{turned}");
    let bytes: usize = three.network.asked.lock().unwrap().iter().map(|(_, _, bytes)| bytes).sum();
    assert!(bytes < 400, "a question and an answer about one computer: {bytes} bytes");
    assert_eq!(three.asked(), [("Desk".to_owned(), "app-connection/remote-turn-off/token-example".to_owned())]);
    let card = &turned["app"];
    assert_eq!((str_at(seat(card, "Desk"), "words"), offers(seat(card, "Desk"))), ("Off", vec!["turn-on"]));
    assert_eq!((str_at(seat(card, "Studio"), "words"), str_at(seat(card, "Lab"), "words")), ("Signed in", "Signed in"));
    assert_eq!((&card["off"]["words"], &card["off"]["everywhere"]), (&json!("Off on Desk"), &json!(false)));
    assert_eq!(card["signedIn"]["words"], "Signed in. Off on Desk");
    assert!(card["signedIn"].get("action").is_none() && card.get("pick").is_none(), "nothing's missing: {card}");
    assert_eq!(turned["row"]["state"], "Off on Desk");
    assert_eq!(turned["row"], listed(studio, "token-example").await, "the row as the list has it");

    assert_eq!(given(root, "Desk", "token-example"), Value::Null);
    assert!(given(root, "Studio", "token-example").is_object() && given(root, "Lab", "token-example").is_object());
    // A session that had it, or calls just then, is answered: never a connection that broke.
    let answer = |id: u32, method: &'static str| { let asking = call(id, method).send(); async move {
        let answer = asking.await.unwrap();
        assert_eq!(answer.status(), 200, "{method}");
        answer.json::<Value>().await.unwrap()["result"].clone()
    } };
    let told = answer(2, "tools/call").await;
    assert_eq!(told, json!({ "isError": true, "content": [{ "type": "text", "text": "Token example is turned off on this computer. The user can turn it on in Marketplace." }] }));
    assert_eq!(answer(3, "tools/list").await["tools"], json!([]));
    assert!(answer(4, "initialize").await["protocolVersion"].is_string());
    let stranger = three.client.post(had["url"].as_str().unwrap()).json(&json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call" })).send().await.unwrap();
    assert_eq!(stranger.status(), 404, "only who had it is told");
    assert_eq!(three.kept("Desk").await.as_deref(), Some(SECRET));

    // Asked twice, it's the same.
    assert_eq!(ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({ "computer": "Desk" }))).await.0, 200);
    three.asked();
    let (status, turned) = ask(studio, http::Method::POST, "token-example/turn-on", Some(json!({ "computer": "Desk" }))).await;
    assert_eq!(status, 200, "{turned}");
    assert_eq!(three.asked().len(), 1);
    assert_eq!(str_at(seat(&turned["app"], "Desk"), "words"), "Signed in");
    assert!(turned["app"].get("off").is_none());
    assert_eq!(turned["row"]["state"], "Connected");
    assert_eq!(given(root, "Desk", "token-example")["url"], had["url"]);
    assert_eq!(call(6, "initialize").send().await.unwrap().status(), 200);
    three.stop().await;
}

/// An agent on Desk asks to turn it off: on a card, which says it stays signed in, and nothing is
/// done before the yes. Then the page says the same, on Desk and on Studio; and what the page does
/// the tool then says.
#[tokio::test]
async fn the_agents_tool_and_the_page_always_agree() {
    let three = Three::signed_in().await;
    let (studio, desk) = (three.on("Studio"), three.on("Desk"));
    let Came::Ask(card) = tool(desk, "turn_off").await else { panic!("turned off without a yes") };
    let (_, untouched) = ask(desk, http::Method::GET, "token-example", None).await;
    assert_eq!(str_at(seat(&untouched, "Desk"), "words"), "Signed in");
    let cards = crate::marketplace::routes::service_tools::ServiceProposals(desk.clone());
    let shown = kuvo_view(&cards, &card.payload).await;
    assert_eq!((shown.verb.as_deref(), shown.line.as_deref(), &shown.warning), (Some("Turn Off"), Some("Turns it off on Desk. It stays signed in."), &None));
    // (Its yes goes the page's own way: answered for real in marketplace-by-agents.test.mjs.)
    desk.switch("token-example", None, false).await.map(|_| ()).unwrap();
    assert_eq!(kuvo_view(&cards, &card.payload).await.stale.as_deref(), Some("It’s off already."));
    assert_eq!(three.kept("Desk").await.as_deref(), Some(SECRET));
    for svc in [studio, desk] {
        let (_, card) = ask(svc, http::Method::GET, "token-example", None).await;
        assert_eq!((str_at(seat(&card, "Desk"), "words"), &card["off"]["words"]), ("Off", &json!("Off on Desk")));
        assert_eq!(listed(svc, "token-example").await["state"], "Off on Desk");
    }
    desk.switch("token-example", None, true).await.map(|_| ()).unwrap();
    let (_, card) = ask(studio, http::Method::GET, "token-example", None).await;
    assert_eq!(str_at(seat(&card, "Desk"), "words"), "Signed in");

    // The other way round: from the page of another computer.
    ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({ "computer": "Desk" }))).await;
    assert!(desk.read_services().await.unwrap().contains("off on Desk"));
    assert!(studio.read_services().await.unwrap().contains("works on Studio"));
    let Came::Said(said) = tool(desk, "turn_off").await else { panic!("done twice") };
    assert!(said.contains("is off on Desk already"), "{said}");
    // On gives agents more: that's asked, and asks for no sign-in.
    let Came::Ask(asked) = tool(desk, "turn_on").await else { panic!("turned on without a yes") };
    assert_eq!(asked.payload["do"], "turn_on");
    three.stop().await;
}

/// An open page is told of every change made on its computer or for it, with how things are then,
/// and no computer is asked anything for it.
#[tokio::test]
async fn an_open_page_is_told_at_once_and_no_other_computer_is_asked() {
    let three = Three::signed_in().await;
    let (studio, desk) = (three.on("Studio"), three.on("Desk"));
    for svc in [studio, desk] { listed(svc, "token-example").await; }
    let (mut on_studio, mut again, mut on_desk) = (following(studio).await, following(studio).await, following(desk).await);
    three.asked();
    // As a card answered on Studio does it.
    studio.switch("token-example", None, false).await.map(|_| ()).unwrap();
    for line in [on_studio().await, again().await] {
        assert_eq!((&line["id"], &line["row"]["state"]), (&json!("token-example"), &json!("Off on Studio")));
        assert_eq!((str_at(seat(&line["app"], "Studio"), "words"), str_at(seat(&line["app"], "Desk"), "words")), ("Off", "Signed in"));
    }
    assert_eq!(three.asked(), []);
    // From Studio for Desk: Desk's own page says so as well.
    let (_, turned) = ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({ "computer": "Desk" }))).await;
    let line = on_studio().await;
    assert_eq!((&line["app"], &line["row"]), (&turned["app"], &turned["row"]));
    let theirs = on_desk().await;
    assert_eq!(str_at(seat(&theirs["app"], "Desk"), "words"), "Off");
    assert_eq!(three.asked().len(), 1, "only the change itself");
    // Two before they're read: both are told, in their order.
    let mut behind = Box::pin(studio.clone().follow_turned());
    let from = behind.next().await.unwrap()["n"].as_u64().unwrap();
    for on in [true, false] { studio.switch("token-example", None, on).await.map(|_| ()).unwrap(); }
    for n in [from + 1, from + 2] { assert_eq!(behind.next().await.unwrap()["n"], n); }
    // A computer that never said how it stands isn't asked for this either: it's being checked,
    // and the page asks it as it would have.
    studio.last_said.lock().unwrap().clear();
    let mut on_studio = following(studio).await;
    three.asked();
    studio.switch("token-example", None, true).await.map(|_| ()).unwrap();
    let line = on_studio().await;
    assert_eq!((str_at(seat(&line["app"], "Studio"), "words"), str_at(seat(&line["app"], "Desk"), "state")), ("Signed in", "checking"));
    assert_eq!(three.asked(), []);
    three.stop().await;
}

async fn kuvo_view(cards: &crate::marketplace::routes::service_tools::ServiceProposals, payload: &Value) -> crate::proposals::View {
    use crate::proposals::ProposalKind;
    cards.view(payload).await.unwrap()
}

/// One computer: nothing to choose and nothing to name.
#[tokio::test]
async fn with_one_computer_the_page_itself_turns_it_off() {
    let three = Three::signed_in().await;
    three.network.alone.store(true, Ordering::SeqCst);
    let studio = three.on("Studio");
    three.asked();
    let switch = |card: &Value| card["checklistActions"].as_array().unwrap().iter().find(|action| str_at(action, "id").starts_with("turn-")).cloned().unwrap();
    let (_, card) = ask(studio, http::Method::GET, "token-example", None).await;
    assert_eq!(switch(&card), json!({ "id": "turn-off", "title": "Turn Off" }));
    assert_eq!(offers(seat(&card, "Studio")), ["sign-out", "sign-in-again"], "said once, by the page");
    let (status, turned) = ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({}))).await;
    assert_eq!(status, 200, "{turned}");
    assert_eq!((&turned["app"]["connection"], &turned["app"]["off"]), (&json!("off"), &json!({ "words": "Off", "everywhere": true })));
    assert_eq!(switch(&turned["app"]), json!({ "id": "turn-on", "title": "Turn On" }));
    assert_eq!(turned["app"]["about"]["off"], "Off. No agent uses it until you turn it on. It stays signed in.");
    assert_eq!(turned["row"]["state"], "Off");
    assert_eq!(turned["row"].get("needs").filter(|needs| **needs == true), None);

    // Its sign-in ends meanwhile: nobody's asked till it's on.
    assert_eq!(ask(studio, http::Method::POST, "token-example/sign-out", Some(json!({ "computer": "Studio" }))).await.0, 200);
    let (_, card) = ask(studio, http::Method::GET, "token-example", None).await;
    assert_eq!(card["about"]["off"], "Off. No agent uses it until you turn it on. You sign in again then.");
    assert!(card["about"].get("needs").is_none());
    let (_, turned) = ask(studio, http::Method::POST, "token-example/turn-on", Some(json!({}))).await;
    assert_eq!((&turned["app"]["connection"], &turned["row"]["needs"]), (&json!("sign-in"), &json!(true)));

    // Signed in to while it's off, it's wanted again.
    ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({}))).await;
    let (_, saved) = ask(studio, http::Method::POST, "token-example/save-token", Some(json!({ "token": SECRET, "computers": ["Studio"] }))).await;
    assert_eq!(saved["computers"][0]["state"], "signed-in", "{saved}");
    let (_, card) = ask(studio, http::Method::GET, "token-example", None).await;
    assert_eq!(card["connection"], "ready");
    assert!(three.asked().is_empty(), "there's nobody else to ask");
    three.stop().await;
}

/// A computer that's away, one on an older Kuvo and one that doesn't answer each say so by name,
/// and nothing is changed or shown as if it were.
#[tokio::test]
async fn a_computer_that_cant_be_told_says_why_by_name() {
    let three = Three::signed_in().await;
    let studio = three.on("Studio");
    three.network.cant_switch_lab.store(true, Ordering::SeqCst);
    let (_, card) = ask(studio, http::Method::GET, "token-example", None).await;
    let offered = &seat(&card, "Lab")["actions"][0];
    assert_eq!((str_at(offered, "id"), &offered["enabled"], str_at(offered, "why")), ("turn-off", &json!(false), "Once Kuvo updates on Lab"));
    three.asked();
    let turn = |computer: &'static str| ask(studio, http::Method::POST, "token-example/turn-off", Some(json!({ "computer": computer })));
    let (status, said) = turn("Lab").await;
    assert_eq!((status, str_at(&said, "message")), (409, "Lab needs a newer version of Kuvo for this. It updates by itself."));
    three.network.lab_away.store(true, Ordering::SeqCst);
    let (status, said) = turn("Lab").await;
    assert_eq!((status, str_at(&said, "message")), (503, "Lab is away. Try again when it’s back."));
    assert_eq!(three.asked(), [], "neither was asked");
    three.network.computers.lock().unwrap().remove("Desk");
    let (status, said) = turn("Desk").await;
    assert_eq!((status, str_at(&said, "message")), (503, "Desk didn’t answer. Try again."));
    assert_eq!(turn("Attic").await.0, 404);
    assert!(given(three.root.path(), "Desk", "token-example").is_object());
    three.stop().await;
}

/// A service nobody signs in to goes off the same way: each computer says so on its page, and in
/// the list with what it already answers there.
#[tokio::test]
async fn a_service_without_a_sign_in_is_turned_off_for_one_computer_too() {
    let root = tempfile::tempdir().unwrap();
    let network = network(false);
    let (provider, client, server) = provider().await;
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network.clone(), client.clone(), None).await;
    let (lab, _, lab_relay) = computer(root.path(), "Lab", network.clone(), client, None).await;
    let (status, added) = ask(&studio, http::Method::POST, "custom", Some(json!({ "input": format!("{}/metadata", provider.origin), "title": "Our Cloud" }))).await;
    assert_eq!(status, 200, "{added}");
    let app = studio.require_app("our-cloud").unwrap();
    for svc in [&desk, &lab] { assert_eq!(svc.shared_mutation("save-app", &json!({ "app": app })).await.0, 200); }
    network.cant_switch_lab.store(true, Ordering::SeqCst);
    let (_, card) = ask(&studio, http::Method::GET, "our-cloud", None).await;
    assert_eq!(["Studio", "Desk", "Lab"].map(|name| str_at(seat(&card, name), "words")), ["On", "On", "Can’t tell yet"]);
    network.asked.lock().unwrap().clear();
    let (status, turned) = ask(&studio, http::Method::POST, "our-cloud/turn-off", Some(json!({ "computer": "Desk" }))).await;
    assert_eq!(status, 200, "{turned}");
    assert_eq!(network.asked.lock().unwrap().len(), 1);
    assert_eq!((str_at(seat(&turned["app"], "Desk"), "words"), offers(seat(&turned["app"], "Desk"))), ("Off", vec!["turn-on"]));
    assert_eq!(given(root.path(), "Desk", "our-cloud"), Value::Null);
    network.asked.lock().unwrap().clear();
    assert_eq!(listed(&studio, "our-cloud").await["state"], "Off on Desk");
    let asked: std::collections::BTreeSet<String> = network.asked.lock().unwrap().iter().map(|(_, item, _)| item.clone()).collect();
    assert_eq!(asked.iter().collect::<Vec<_>>(), ["local-integrations"], "the list asks what it did before");
    assert_eq!(listed(&desk, "our-cloud").await["state"], "Off on Desk");
    let (_, turned) = ask(&studio, http::Method::POST, "our-cloud/turn-on", Some(json!({ "computer": "Desk" }))).await;
    assert_eq!(turned["row"]["state"], "Connected");
    assert!(given(root.path(), "Desk", "our-cloud").is_object());
    for relay in [studio_relay, desk_relay, lab_relay] { relay.stop().await; }
    server.abort();
}

/// A server in this computer's own settings: its answer has its page and row too.
#[tokio::test]
async fn a_server_in_a_computers_own_settings_answers_with_its_page() {
    let root = tempfile::tempdir().unwrap();
    let (_, client, server) = provider().await;
    let network = network(false);
    let (studio, _, studio_relay) = computer(root.path(), "Studio", network.clone(), client.clone(), None).await;
    let (desk, _, desk_relay) = computer(root.path(), "Desk", network, client, None).await;
    let (status, added) = ask(&desk, http::Method::POST, "custom", Some(json!({ "input": "node /nowhere/notes.mjs", "title": "notes" }))).await;
    assert_eq!(status, 200, "{added}");
    for svc in [&desk, &studio] {
        let (status, turned) = ask(svc, http::Method::POST, "local:Desk:notes/turn-off", Some(json!({}))).await;
        assert_eq!(status, 200, "{turned}");
        assert_eq!((str_at(&turned["app"], "id"), str_at(&turned["app"], "computerName"), str_at(&turned["row"], "state")), ("local:Desk:notes", "Desk", "Off"));
        assert_eq!(turned["app"]["about"]["off"], "Off. No agent uses it until you turn it on.");
        assert_eq!(turned["app"]["checklistActions"], json!([{ "id": "turn-on", "title": "Turn On" }]));
        let (_, turned) = ask(svc, http::Method::POST, "local:Desk:notes/turn-on", Some(json!({}))).await;
        assert_ne!(turned["row"]["state"], "Off");
        assert_eq!(turned["app"]["checklistActions"], json!([{ "id": "turn-off", "title": "Turn Off" }]));
    }
    studio_relay.stop().await;
    desk_relay.stop().await;
    server.abort();
}

/// Turned off while something of its sign-in is under way: a token being renewed is still kept,
/// as the old one is spent, and neither that nor a sign-in left open in a browser turns it on.
#[tokio::test]
async fn what_was_under_way_as_it_was_turned_off_doesnt_turn_it_on() {
    let root = tempfile::tempdir().unwrap();
    let network = network(true);
    network.alone.store(true, Ordering::SeqCst);
    let (provider, client, server) = provider().await;
    provider.short_lived.store(true, Ordering::SeqCst);
    let (studio, _, relay) = computer(root.path(), "Studio", network, client.clone(), None).await;
    let (status, added) = ask(&studio, http::Method::POST, "custom", Some(json!({ "input": format!("{}/mcp", provider.origin), "title": "Example" }))).await;
    assert_eq!(status, 200, "{added}");
    let begin = || async {
        let (status, flow) = ask(&studio, http::Method::POST, "example/connect", Some(json!({}))).await;
        assert_eq!(status, 202, "{flow}");
        let back = client.get(flow["opens"].as_str().unwrap()).send().await.unwrap();
        json!({ "attempt": flow["attempt"], "address": back.headers()["location"].to_str().unwrap() })
    };
    let (status, signed) = ask(&studio, http::Method::POST, "example/finish", Some(begin().await)).await;
    assert_eq!(status, 200, "{signed}");
    let had = given(root.path(), "Studio", "example");
    let call = |id: u32| client.post(had["url"].as_str().unwrap()).header("authorization", had["headers"]["Authorization"].as_str().unwrap()).json(&json!({ "jsonrpc": "2.0", "id": id, "method": "initialize" })).send();
    let open = begin().await;

    let asking = tokio::spawn(call(1));
    provider.refresh_asked.notified().await;
    assert_eq!(ask(&studio, http::Method::POST, "example/turn-off", Some(json!({}))).await.0, 200);
    provider.refresh_go.notify_one();
    asking.await.unwrap().unwrap();
    assert_ne!(ask(&studio, http::Method::POST, "example/finish", Some(open)).await.0, 200);
    let (_, card) = ask(&studio, http::Method::GET, "example", None).await;
    assert_eq!(card["connection"], "off");
    assert_eq!(given(root.path(), "Studio", "example"), Value::Null);

    assert_eq!(ask(&studio, http::Method::POST, "example/turn-on", Some(json!({}))).await.0, 200);
    assert_eq!(call(2).await.unwrap().status(), 200, "with the renewed token: another renewal would wait for good");
    relay.stop().await;
    server.abort();
}

#[tokio::test]
async fn requested_switches_and_their_undos_leave_the_sign_in_alone() {
    let three = Three::signed_in().await;
    let desk = three.on("Desk");
    let change = |act: &str| json!({ "service": "token-example", "do": act });
    let mut steps = Vec::new();
    for (act, off) in [("turn_off", true), ("turn_on", false)] {
        assert!(matches!(tool(desk, act).await, Came::Ask(_)));
        let args = change(act);
        let Came::Done(step, _) = desk.change_service(args.as_object().unwrap(), true).await.unwrap() else { panic!("no Undo") };
        assert_eq!(step.undo, "Undo");
        steps.push(step.payload);
        assert_eq!(given(three.root.path(), "Desk", "token-example").is_null(), off);
        assert_eq!(three.kept("Desk").await.as_deref(), Some(SECRET));
        assert!(matches!(desk.change_service(args.as_object().unwrap(), true).await.unwrap(), Came::Said(_)));
    }
    // A label edit doesn't install a different service.
    let renamed = desk.installations.save(|mut state| {
        let app = state.apps.iter_mut().find(|a| a.id == "token-example").unwrap();
        app.title = "Renamed example".into();
        Ok(state)
    }).await;
    assert!(matches!(renamed, SaveOutcome::Saved { .. }));
    for (payload, off) in steps.iter().rev().zip([true, false]) {
        desk.undo_service_change(payload).await.unwrap();
        assert_eq!(given(three.root.path(), "Desk", "token-example").is_null(), off);
        assert_eq!(three.kept("Desk").await.as_deref(), Some(SECRET));
    }
    assert!(matches!(desk.change_service(change("remove").as_object().unwrap(), true).await.unwrap(), Came::Ask(_)));
    three.stop().await;
}
