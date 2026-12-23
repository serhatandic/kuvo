//! The one field, through its routes: what an app is told, and what's in the setup afterwards.

use super::*;
use crate::skills::stand_in::{Sites, StandIn, skill};
use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Transport};

struct Bench { service: Arc<MarketplaceService>, dispatcher: Dispatcher, _web: StandIn, tmp: tempfile::TempDir }

async fn bench(sites: Sites) -> Bench {
    let tmp = tempfile::tempdir().unwrap();
    let (home, account) = (tmp.path().join("box"), tmp.path().join("home"));
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let web = sites.open().await;
    let library = Arc::new(web.library(&skills));
    let vault = crate::vault::Resident::new_fixture(&home, account.clone(), &account, Some("TestBox".into()));
    let installs = Arc::new(InstallationsStore::new(&home, &account, None, skills.clone(), config.clone()));
    let connections = Arc::new(Connections::new(installs.clone(), vault, config.clone(), "TestBox".into()));
    let service = Arc::new(MarketplaceService::new(&home, &account, false, "TestBox".into(), Arc::new(CatalogStore::new(&home, &account)), installs, connections, skills, library, config, Arc::new(StandalonePeers)));
    let mut routes = Registry::new();
    register(&mut routes, service.clone());
    Bench { service, dispatcher: routes.build(LineTiming::default()), _web: web, tmp }
}

impl Bench {
    async fn post(&self, path: &str, body: Value) -> Value { self.ask(Method::POST, format!("kuvo/marketplace/{path}"), body).await }
    async fn page(&self) -> Value { self.ask(Method::GET, "kuvo/marketplace".into(), Value::Null).await["page"].take() }
    async fn ask(&self, method: Method, path: String, body: Value) -> Value {
        let said = method.to_string();
        let reply = self.dispatcher.dispatch(DispatchRequest {
            method, path: path.clone(), headers: HeaderMap::new(), body: body.to_string().into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, tokio_util::sync::CancellationToken::new()).await;
        let status = reply.status;
        let answer = reply.checked_body(&said, &path).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&answer));
        serde_json::from_slice(&answer).unwrap()
    }
    async fn look(&self, text: &str) -> Value { self.post("look", json!({ "text": text })).await }
    fn installed(&self) -> Vec<String> { self.service.installations.read().unwrap().skills.into_iter().map(|s| s.name).collect() }
}

fn kit() -> Sites {
    Sites::default().repository("acme/kit", &[
        ("skills/notes/SKILL.md", skill("notes", "Turns a meeting into notes. Use when someone shares a transcript.")), ("skills/notes/run.sh", b"echo".to_vec()),
        ("skills/recap/SKILL.md", skill("recap", "Recaps.")), ("skills/chess/SKILL.md", skill("chess", "Chess.")),
    ])
}

#[tokio::test]
async fn several_skills_are_added_together_and_then_known_as_had() {
    let bench = bench(kit()).await;
    let first = bench.post("look", json!({ "text": "acme/kit", "first": true })).await;
    assert_eq!((&first["kind"], &first["title"], &first["line"]), (&json!("looking"), &json!("kit"), &json!("by acme, looking for its skills…")));
    let list = bench.look("acme/kit").await;
    assert_eq!((&list["kind"], &list["title"], &list["line"], &list["picture"]), (&json!("skills"), &json!("3 skills by acme"), &json!("github.com/acme/kit"), &json!("kuvo/marketplace/makers/acme")));
    let notes = &list["skills"][1];
    assert_eq!((&notes["title"], &notes["line"], &notes["inside"]), (&json!("Notes"), &json!("Turns a meeting into notes."), &json!("Instructions and 1 more file")));
    // Read one of them, then add two.
    let read = bench.post("look", json!({ "skill": notes["add"] })).await;
    assert!(read["skill"]["text"].as_str().unwrap().contains("# notes"));
    let mut gone = list["skills"][0]["add"].clone();
    gone["path"] = json!("skills/moved");
    let answer = bench.post("look/add", json!({ "skills": [{ "add": notes["add"] }, { "add": gone, "name": "chess" }, { "add": list["skills"][2]["add"] }] })).await;
    assert_eq!(answer["added"], json!([{ "id": "notes", "title": "Notes" }, { "id": "recap", "title": "Recap" }]));
    assert_eq!(answer["failed"][0]["title"], "Chess");
    assert_eq!(bench.installed(), ["notes", "recap"]);
    let again = bench.look("acme/kit").await;
    assert_eq!(again["skills"].as_array().unwrap().iter().map(|s| s["installed"].as_str()).collect::<Vec<_>>(), [None, Some("notes"), Some("recap")]);
    // Adding one that's there already changes nothing.
    let same = bench.post("look/add", json!({ "skills": [{ "add": notes["add"] }] })).await;
    assert_eq!((same["added"][0]["id"].as_str(), bench.installed().len()), (Some("notes"), 2));
}

/// One that was removed can be added from its link again, under its own name.
#[tokio::test]
async fn a_removed_skill_is_added_again_from_its_link() {
    let bench = bench(kit()).await;
    let link = "https://github.com/acme/kit/tree/main/skills/recap";
    let add = json!({ "skills": [{ "add": bench.look(link).await["skill"]["add"] }] });
    assert_eq!(bench.post("look/add", add.clone()).await["failed"], json!([]));
    bench.ask(Method::DELETE, "kuvo/marketplace/skills/recap".into(), json!({ "was": skill_revision(&bench.service.installations.read().unwrap().skills[0]) })).await;
    assert!(bench.installed().is_empty());
    let again = bench.look(link).await;
    assert_eq!((&again["skill"]["installed"], &again["skill"]["as"]), (&Value::Null, &Value::Null), "{again}");
    let added = bench.post("look/add", add).await;
    assert_eq!((&added["failed"], bench.installed()), (&json!([]), vec!["recap".to_owned()]));
}

/// A skill that lost where it's from isn't offered as a second one, and adding it links it again.
#[tokio::test]
async fn a_skill_that_lost_where_its_from_is_linked_again_by_its_link() {
    let bench = bench(kit()).await;
    let link = "https://github.com/acme/kit/tree/main/skills/notes";
    let add = json!({ "skills": [{ "add": bench.look(link).await["skill"]["add"] }] });
    bench.post("look/add", add.clone()).await;
    let whole = bench.service.installations.read().unwrap().skills[0].clone();
    let saved = bench.service.installations.save(|mut state| {
        (state.skills[0].origin, state.skills[0].source) = ("folder".into(), None);
        Ok(state)
    }).await;
    assert!(matches!(saved, SaveOutcome::Saved { .. }));
    let again = bench.look(link).await;
    assert_eq!((&again["skill"]["installed"], &again["skill"]["as"]), (&Value::Null, &Value::Null), "{again}");
    assert_eq!(bench.post("look/add", add).await["failed"], json!([]));
    assert_eq!(bench.service.installations.read().unwrap().skills, [whole]);
}

fn rows<'a>(page: &'a Value, half: &str, section: &str) -> Vec<&'a Value> {
    page[half].as_array().unwrap().iter().find(|s| s["id"] == section).unwrap()["rows"].as_array().unwrap().iter().collect()
}

#[tokio::test]
async fn what_is_added_moves_from_browse_to_yours_and_says_whose_it_is() {
    let bench = bench(kit()).await;
    let page = bench.page().await;
    assert!(rows(&page, "yours", "skills").is_empty() && page.get("late").is_none(), "{page}");
    let kuvos = rows(&page, "browse", "kuvo-skills");
    let titles: Vec<String> = kuvos.iter().map(|r| r["title"].as_str().unwrap().to_lowercase()).collect();
    assert!(titles.len() > 1 && titles.is_sorted(), "{titles:?}");
    assert!(kuvos.iter().all(|r| r["action"] == json!({ "id": "add", "title": "Add" }) && r.get("on").is_none()));
    assert!(rows(&page, "browse", "integrations").iter().all(|r| ["Add", "Connect"].contains(&r["action"]["title"].as_str().unwrap())));
    // One of Kuvo's, and one from someone's repository.
    let first = kuvos[0]["id"].clone();
    let id = first.as_str().unwrap();
    let read = bench.ask(Method::GET, format!("kuvo/marketplace/skills/{id}"), Value::Null).await;
    bench.post(&format!("skills/{id}/add"), json!({ "version": read["available"]["version"], "revision": read["available"]["revision"] })).await;
    let list = bench.look("acme/kit").await;
    bench.post("look/add", json!({ "skills": [{ "add": list["skills"][1]["add"] }] })).await;
    let page = bench.page().await;
    assert!(rows(&page, "browse", "kuvo-skills").iter().all(|r| r["id"] != first));
    let yours = rows(&page, "yours", "skills");
    let notes = yours.iter().find(|r| r["id"] == "notes").unwrap();
    assert_eq!((&notes["title"], &notes["by"], &notes["line"], &notes["on"]), (&json!("Notes"), &json!("acme"), &json!("Turns a meeting into notes."), &json!(true)));
    assert_eq!(notes["picture"], "kuvo/marketplace/makers/acme");
    // (Words from anywhere in its description find it.)
    assert!(notes["find"].as_str().unwrap().contains("transcript"));
    assert_eq!(yours.iter().find(|r| r["id"] == first).unwrap()["by"], "Kuvo");
}

#[tokio::test]
async fn a_taken_name_gets_a_number_and_its_updates_keep_it() {
    let bench = bench(kit()).await;
    let own = bench.tmp.path().join("home/own/notes");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("SKILL.md"), skill("notes", "My own.")).unwrap();
    let mine = bench.look("~/own/notes").await;
    assert_eq!((&mine["kind"], &mine["skill"]["from"]), (&json!("skill"), &json!("notes")));
    bench.post("look/add", json!({ "skills": [{ "add": mine["skill"]["add"] }] })).await;
    let theirs = bench.look("acme/kit@notes").await;
    assert_eq!((&theirs["skill"]["as"], &theirs["skill"]["clash"]), (&json!("notes-2"), &json!("You have one with this name. This one is added as “Notes 2”.")));
    assert_eq!(theirs["others"], json!({ "title": "2 more skills in this repository", "text": "https://github.com/acme/kit" }));
    let refused = bench.post("look/add", json!({ "skills": [{ "add": theirs["skill"]["add"] }] })).await;
    assert_eq!((refused["added"].as_array().unwrap().len(), refused["failed"].as_array().unwrap().len()), (0, 1), "never over the person's own");
    bench.post("look/add", json!({ "skills": [{ "add": theirs["skill"]["add"], "as": theirs["skill"]["as"] }] })).await;
    let kept = bench.service.installations.read().unwrap().skills;
    assert_eq!(kept.iter().map(|s| (s.name.as_str(), s.origin.as_str())).collect::<Vec<_>>(), [("notes", "folder"), ("notes-2", "github")]);
    assert!(skill_text(&kept[1]).contains("name: notes-2"));
    // The same commit is no update, though its name differs.
    let (status, preview) = { let answer = bench.post("skills/notes-2/update-preview", json!({})).await; (200, answer) };
    assert_eq!((status, preview["preview"].as_str().unwrap()), (200, skill_revision(&kept[1]).as_str()));
}

#[tokio::test]
async fn a_service_or_a_command_is_told_from_a_skill_without_asking_the_web() {
    let bench = bench(Sites::default()).await;
    let app = bench.service.catalog.offered_apps().into_iter().find(|a| a.url.contains("://mcp.")).expect("a service with its own address");
    for text in [app.url.clone(), app.url.replace("https://", "")] {
        let answer = bench.post("look", json!({ "text": text, "first": true })).await;
        assert_eq!((&answer["kind"], &answer["app"]["id"], &answer["app"]["installed"]), (&json!("service"), &json!(app.id), &json!(false)), "{text}");
    }
    let answer = bench.post("look", json!({ "text": "npx -y @acme/server-orders --port 1", "first": true })).await;
    assert_eq!((&answer["kind"], &answer["title"], &answer["command"]), (&json!("command"), &json!("orders"), &json!("npx -y @acme/server-orders --port 1")));
    assert!(answer["note"].as_str().unwrap().contains("npm"));
    assert_eq!(bench.look("meeting notes").await, json!({ "kind": "search", "title": "meeting notes" }));
}

#[tokio::test]
async fn nothing_there_and_not_being_able_to_look_are_different_answers() {
    let bench = bench(kit().page("plain.example/", "<p>Hi</p>").limited()).await;
    let nothing = bench.look("plain.example").await;
    assert_eq!((&nothing["kind"], &nothing["title"], &nothing["url"]), (&json!("nothing"), &json!("No skill found there"), &json!("https://plain.example/")));
    // GitHub's limit is neither: it says whose it is and when Kuvo can look again.
    let wait = bench.look("acme/kit").await;
    assert_eq!((&wait["kind"], &wait["title"], &wait["owner"], &wait["line"]), (&json!("wait"), &json!("kit"), &json!("acme"), &json!("by acme")), "{wait}");
    assert!(wait["until"].as_i64().unwrap() > kuvo_store::now_ms(), "{wait}");
}

#[tokio::test]
async fn what_github_makes_wait_stays_in_yours_until_its_looked_at_or_stopped() {
    let busy = bench(kit().limited()).await;
    let until = busy.look("acme/kit").await["until"].clone();
    let page = busy.page().await;
    let row = rows(&page, "yours", "skills")[0];
    assert_eq!((&row["kind"], &row["title"], &row["look"], &row["until"]), (&json!("wait"), &json!("kit"), &json!("acme/kit"), &until), "{row}");
    assert_eq!((&row["line"], &row["action"]["id"]), (&json!("GitHub is busy. Kuvo looks again at {time}."), &json!("stop")));
    busy.post("look/stop", json!({ "text": "acme/kit" })).await;
    assert!(rows(&busy.page().await, "yours", "skills").iter().all(|row| row["kind"] == "skill"));

    // GitHub answers again: it's looked at with nobody there, and nothing is added.
    let open = bench(kit()).await;
    open.service.waits.wait("acme/kit", "kit", None, 1, 1);
    let wait = open.service.waits.all().remove(0);
    assert_eq!(open.service.look_later(wait).await, crate::marketplace::waits::Outcome::Found { title: "kit is ready".into(), line: "3 skills to choose from. Nothing is added yet.".into() });
    assert!(open.installed().is_empty());
    // Whoever looks at it themselves has seen what it leads to.
    open.look("acme/kit").await;
    assert!(open.service.waits.all().is_empty());
}

#[tokio::test]
async fn browse_ends_with_skills_by_others_and_says_nobody_checked_them() {
    let page = bench(kit()).await.page().await;
    let last = page["browse"].as_array().unwrap().last().unwrap();
    assert_eq!((&last["id"], &last["title"], &last["line"]), (&json!("collections"), &json!("Skills by others"), &json!("Published on GitHub. Kuvo hasn’t checked them.")));
    assert!(last["rows"].as_array().unwrap().iter().all(|row| row["kind"] == "collection" && row["look"].is_string() && row.get("action").is_none()));
}

#[test]
fn a_row_shows_a_descriptions_first_sentence() {
    for (text, first) in [
        ("Turns a meeting into notes. Use when asked.", "Turns a meeting into notes."), ("Works with v2.1 and e.g. older ones", "Works with v2.1 and e.g. older ones"), ("One line", "One line"),
        ("Reads\n  the page.  “Go” starts it.", "Reads the page."),
    ] { assert_eq!(first_sentence(text), first); }
}
