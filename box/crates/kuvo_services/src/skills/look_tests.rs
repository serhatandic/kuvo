//! Each way people hand a skill around, pasted as they have it, down to the files that are added.
//! The repositories, pages and people are made up; their shapes are real ones.

use super::*;
use crate::skills::{stand_in::{Sites, StandIn, commit, skill, zip}, store::SkillStore};

struct Bench { library: SkillLibrary, web: StandIn, home: tempfile::TempDir }

async fn bench(sites: Sites) -> Bench {
    let home = tempfile::tempdir().unwrap();
    let store = SkillStore::for_home(&home.path().join("box"), &home.path().join("home"));
    let web = sites.open().await;
    Bench { library: web.library(&store), web, home }
}

impl Bench {
    async fn look(&self, text: &str) -> Look { self.library.look(text, &self.home.path().join("home")).await.unwrap_or_else(|e| panic!("{text}: {}", e.message)) }

    async fn skills(&self, text: &str) -> (Vec<Offer>, Vec<(String, String)>, usize) {
        let look = self.look(text).await;
        match look.found { Found::Skills { offers, others } => (offers, look.trail, others), other => panic!("{text}: {other:?}") }
    }

    async fn one(&self, text: &str) -> Offer {
        let (mut offers, ..) = self.skills(text).await;
        assert_eq!(offers.len(), 1, "{text}: {offers:?}");
        offers.remove(0)
    }

    /// The files adding it brings.
    async fn added(&self, offer: &Offer) -> Vec<String> {
        let package = self.library.package(&offer.add).await.unwrap_or_else(|e| panic!("{}: {}", offer.name, e.message));
        assert_eq!(package.name, offer.name);
        let mut files: Vec<String> = package.files.into_iter().map(|f| f.path).collect();
        files.sort();
        files
    }
}

fn names(offers: &[Offer]) -> Vec<&str> { offers.iter().map(|o| o.name.as_str()).collect() }
fn trail(trail: &[(String, String)]) -> Vec<(&str, &str)> { trail.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect() }

#[tokio::test]
async fn a_repository_with_a_copy_for_each_agent_is_one_skill() {
    let mut files = Vec::new();
    for at in [".agent", ".agents", ".claude", ".cursor", "cursor-plugin", "plugin", "tests/oracle/ctx/.claude", "workspace"] {
        files.push((format!("{at}/skills/polish/SKILL.md"), skill("polish", "Makes a page look finished. Use it before you ship.")));
        files.push((format!("{at}/skills/polish/scripts/check.mjs"), b"// check".to_vec()));
    }
    files.push(("tests/oracle/ctx/.claude/skills/audit/SKILL.md".into(), skill("audit", "A fixture.")));
    files.push(("README.md".into(), b"# Polish".to_vec()));
    let files: Vec<_> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    let bench = bench(Sites::default().repository("mira/polish", &files)).await;
    let offer = bench.one("https://github.com/mira/polish").await;
    assert_eq!((offer.name.as_str(), offer.title.as_str(), offer.by.as_deref(), offer.files, offer.scripts), ("polish", "Polish", Some("mira"), 2, 1));
    assert_eq!(offer.note.as_deref(), Some("The repository keeps a copy for each agent. This is the one for all of them, .agents/skills/polish."));
    assert!(offer.text.as_deref().unwrap().contains("Do it well."));
    assert_eq!(bench.web.api_requests(), 1, "one look costs one of GitHub's hourly requests");
    assert_eq!(bench.added(&offer).await, ["SKILL.md", "scripts/check.mjs"]);
    assert_eq!(bench.web.api_requests(), 1, "adding it costs none");
}

#[tokio::test]
async fn a_repository_without_one_is_followed_to_where_its_readme_says() {
    let readme = b"# Interface rules\n\nInstall:\n\n```bash\nnpx skills add https://github.com/acme/agent-skills --skill interface-rules\n```\nSee [others](https://github.com/acme/unrelated).\n".to_vec();
    let bench = bench(Sites::default()
        .repository("acme/interface-rules", &[("README.md", readme), ("command.md", b"x".to_vec())])
        .repository("acme/agent-skills", &[("skills/interface-rules/SKILL.md", skill("interface-rules", "Reviews an interface.")), ("skills/deploy/SKILL.md", skill("deploy", "Deploys."))])).await;
    let (offers, steps, others) = bench.skills("https://github.com/acme/interface-rules").await;
    assert_eq!((names(&offers), others), (vec!["interface-rules"], 1));
    assert_eq!(trail(&steps), [("No skill in that repository. Its README says where it is:", "npx skills add https://github.com/acme/agent-skills --skill interface-rules")]);
    assert_eq!(bench.added(&offers[0]).await, ["SKILL.md"]);
}

#[tokio::test]
async fn a_website_that_links_only_to_its_makers_page_leads_to_their_skills() {
    let bench = bench(Sites::default()
        .page("slopless.example/", r#"<html><body><h1>Slopless</h1><a href="https://github.com/slopless">GitHub</a></body></html>"#)
        .page("slopless.example/quiet", r#"<html><head><script type="application/ld+json">{"@type":"Organization","sameAs":["https://social.example/slopless","https://github.com/slopless"]}</script></head><body><h1>Slopless</h1></body></html>"#)
        .person("slopless", json!([{ "name": "website", "description": null, "topics": [] }, { "name": "slopless", "description": "Skills against slop", "topics": ["agent-skills"] }]))
        .repository("slopless/slopless", &[
            ("skills/anti-slop/SKILL.md", skill("anti-slop", "No slop.")), ("skills/ui-radar/SKILL.md", skill("ui-radar", "Finds it.")),
            ("plugins/one/skills/anti-slop/SKILL.md", skill("anti-slop", "No slop.")),
            ("starter/.claude/skills/anti-slop/SKILL.md", skill("anti-slop", "No slop.")),
        ])).await;
    let (offers, steps, _) = bench.skills("slopless.example").await;
    assert_eq!(offers.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["Anti slop", "UI radar"]);
    assert_eq!(offers[0].add["path"], "skills/anti-slop");
    assert_eq!(trail(&steps), [("slopless.example links to", "github.com/slopless/slopless")]);
    for offer in &offers { assert_eq!(bench.added(offer).await, ["SKILL.md"]); }
    // Said only in what the page tells search engines.
    let (offers, steps, _) = bench.skills("slopless.example/quiet").await;
    assert_eq!((offers.len(), trail(&steps)), (2, vec![("slopless.example links to", "github.com/slopless/slopless")]));
}

#[tokio::test]
async fn an_article_leads_to_the_skill_its_install_line_names() {
    let bench = bench(Sites::default()
        .page("juno.example/writing/better-buttons", r#"<p>Some <a href="https://github.com/juno">me</a>, <a href="https://github.com/else/library">a library</a>.</p>
            <pre><code><span>npx</span> <span>skills</span> <span>add</span> <span>juno/better-buttons</span></code></pre><button>Copy</button><p>Skills (opens in a new tab)</p>"#)
        .repository("juno/better-buttons", &[("skills/better-buttons/SKILL.md", skill("better-buttons", "Buttons that feel right.")), ("skills/better-buttons/surfaces.md", b"x".to_vec())])).await;
    let (offers, steps, _) = bench.skills("https://juno.example/writing/better-buttons").await;
    assert_eq!(trail(&steps), [("The page says", "npx skills add juno/better-buttons")]);
    assert_eq!(bench.added(&offers[0]).await, ["SKILL.md", "surfaces.md"]);
    assert_eq!(bench.web.api_requests(), 1);
}

#[tokio::test]
async fn a_folder_too_large_for_kuvo_is_added_from_its_authors_zip() {
    let mb = 1024 * 1024;
    let packed = zip(&[
        ("fine-taste/SKILL.md", skill("fine-taste", "Taste.")), ("fine-taste/subskills/print/SKILL.md", skill("print", "Print.")),
        ("__MACOSX/fine-taste/._SKILL.md", b"x".to_vec()), ("fine-taste/.DS_Store", b"x".to_vec()),
    ]);
    let readme = b"[Download](https://github.com/pia/taste/releases/download/v2/fine-taste-2.zip) or <a href=\"https://github.com/pia/taste/releases/download/v2/other.zip\">other</a>".to_vec();
    let bench = bench(Sites::default()
        .sized("pia/taste", &[
            ("README.md", readme.len(), readme.clone()),
            ("skills/taste-writing/SKILL.md", 80, skill("taste-writing", "Words.")),
            ("skills/taste/SKILL.md", 80, skill("fine-taste", "Taste.")),
            ("skills/taste/subskills/print/SKILL.md", 80, skill("print", "Print.")),
            ("skills/taste/subskills/print/plate.png", 117 * mb, vec![]),
        ])
        .at("github.com/pia/taste/releases/download/v2/fine-taste-2.zip", 302, "https://files.example/fine-taste", vec![])
        .at("files.example/fine-taste", 200, "application/octet-stream", packed)).await;
    let (offers, ..) = bench.skills("github.com/pia/taste").await;
    assert_eq!(names(&offers), ["fine-taste", "taste-writing"], "a skill inside another is part of it");
    assert_eq!(offers[0].refused, None);
    assert_eq!(offers[0].note.as_deref().unwrap(), "The full folder is 117 MB, over Kuvo’s 20 MB. This adds the author’s smaller ZIP, 1 KB.");
    assert_eq!((offers[0].by.as_deref(), offers[0].from.as_str()), (Some("pia"), "github.com/pia/taste"));
    assert_eq!(bench.added(&offers[0]).await, ["SKILL.md", "subskills/print/SKILL.md"]);
    assert_eq!(bench.added(&offers[1]).await, ["SKILL.md"]);
}

#[tokio::test]
async fn a_folder_too_large_with_no_zip_says_so_and_the_rest_can_be_added() {
    let bench = bench(Sites::default().sized("pia/taste", &[
        ("skills/huge/SKILL.md", 80, skill("huge", "Too much.")), ("skills/huge/film.mov", 30 * 1024 * 1024, vec![]), ("skills/small/SKILL.md", 80, skill("small", "Fine.")),
    ])).await;
    let (offers, ..) = bench.skills("pia/taste").await;
    assert_eq!(offers[0].refused.as_deref(), Some("This skill is 30 MB. Kuvo takes one of up to 20 MB."));
    assert_eq!(offers[1].refused, None);
}

#[tokio::test]
async fn a_persons_page_leads_to_their_repository_of_skills() {
    let files: Vec<(String, Vec<u8>)> = (0..23).map(|n| (format!("skills/move-{n}/SKILL.md"), skill(&format!("move-{n}"), "Moves."))).collect();
    let files: Vec<_> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    let bench = bench(Sites::default()
        .person("ezra", json!([{ "name": "toasts", "description": "Toasts for React" }, { "name": "skills", "description": null }, { "name": "old-skills", "fork": true }]))
        .repository("ezra/skills", &files)).await;
    let (offers, steps, _) = bench.skills("https://github.com/ezra").await;
    assert_eq!(offers.len(), 23);
    assert_eq!(trail(&steps), [("One of ezra’s repositories has skills:", "github.com/ezra/skills")]);
    assert_eq!(bench.web.api_requests(), 2);
    assert_eq!(bench.added(&offers[22]).await, ["SKILL.md"]);
}

#[tokio::test]
async fn a_website_leads_to_its_own_repository_before_others_it_links_to() {
    let mut files = vec![("skills/feelings/SKILL.md".to_owned(), skill("feelings", "Interfaces that feel."))];
    files.extend((0..551).map(|n| (format!("skills/feelings/examples/{n}.md"), b"x".to_vec())));
    let files: Vec<_> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    let bench = bench(Sites::default()
        .page("feelings.example/", r#"<a href="https://github.com/some/framework">Built with</a> <a href="https://github.com/noor/feelings">Source</a>"#)
        .repository("some/framework", &[("skills/internal/SKILL.md", skill("internal", "Not this one."))])
        .repository("noor/feelings", &files)).await;
    let offer = bench.one("https://feelings.example").await;
    assert_eq!((offer.name.as_str(), offer.files), ("feelings", 552));
    let source = bench.library.package(&offer.add).await.unwrap();
    assert_eq!(source.files.len(), 552);
    let source = source.source.unwrap();
    assert_eq!((source.repository.as_str(), source.path.as_str(), source.commit, source.r#ref), ("noor/feelings", "skills/feelings", commit("noor/feelings"), None), "its updates follow the default branch");
}

#[tokio::test]
async fn a_link_into_a_repository_is_what_it_points_at() {
    let bench = bench(Sites::default().repository("acme/kit", &[
        ("skills/work/notes/SKILL.md", skill("notes", "Notes.")), ("skills/work/notes/deep/er.md", b"x".to_vec()),
        ("skills/work/recap/SKILL.md", skill("recap", "Recaps.")), ("skills/play/chess/SKILL.md", skill("chess", "Chess.")),
    ])).await;
    for text in ["https://github.com/acme/kit/tree/fix/wide/skills/work/notes", "https://github.com/acme/kit/blob/main/skills/work/notes/deep/er.md", "acme/kit@notes", "acme/kit/skills/work/notes", "npx skills add acme/kit --skill notes"] {
        let (offers, _, others) = bench.skills(text).await;
        assert_eq!((names(&offers), others), (vec!["notes"], 2), "{text}");
    }
    let (offers, ..) = bench.skills("https://github.com/acme/kit/tree/main/skills/work").await;
    assert_eq!(names(&offers), ["notes", "recap"]);
    assert_eq!(offers[0].add["ref"], "main", "its updates follow that branch");
    let (offers, steps, _) = bench.skills("npx skills add acme/kit --skill nots").await;
    assert_eq!(offers.len(), 3);
    assert_eq!(trail(&steps), [("There’s no “nots” in that repository. It has:", "github.com/acme/kit")]);
    // One of a list, in full.
    let one = bench.library.look_at(&offers[0].add).await.unwrap();
    assert!(one.text.unwrap().contains("# chess"));
}

#[tokio::test]
async fn nothing_there_says_what_was_looked_at() {
    let bench = bench(Sites::default()
        .page("plain.example/", "<p>Hello</p>")
        .page("linked.example/", r#"<a href="https://github.com/acme/one">1</a><a href="https://github.com/acme/two">2</a><a href="https://github.com/acme/gone">3</a>"#)
        .repository("acme/one", &[("README.md", b"See https://github.com/acme/two".to_vec())]).repository("acme/two", &[("main.rs", vec![])])
        .person("acme", json!([{ "name": "one" }]))
        .at("api.example/v1", 405, "text/plain", vec![])).await;
    for (text, said) in [
        ("plain.example", "Kuvo read the page. It doesn’t lead to a skill."),
        ("github.com/acme/one", "github.com/acme/one has no SKILL.md, and its README doesn’t lead to one."),
        ("github.com/acme", "None of acme’s repositories looks like it has skills. If you know which one does, paste its link."),
    ] {
        match bench.look(text).await.found { Found::Nothing { line, url } => { assert_eq!(line, said, "{text}"); assert!(url.is_some()); } other => panic!("{text}: {other:?}") }
    }
    assert!(matches!(bench.look("linked.example").await.found, Found::Nothing { line, .. } if line.starts_with("Kuvo read the page and 3 repositories")));
    assert!(matches!(bench.look("https://api.example/v1").await.found, Found::Address(_)));
    let gone = bench.library.look("github.com/acme/gone", bench.home.path()).await.unwrap_err();
    assert_eq!((gone.status, gone.message.as_str()), (404, "acme/gone wasn’t found on GitHub."));
}

#[tokio::test]
async fn a_page_never_leads_kuvo_into_the_persons_own_network() {
    let bench = bench(Sites::default().at("sly.example/", 302, "https://192.168.1.1/admin", vec![]).at("192.168.1.1/admin", 200, "text/html", b"secret".to_vec())).await;
    for text in ["https://sly.example", "https://192.168.1.1/admin", "http://localhost:8080/", "https://router.local/skills.zip"] {
        assert_eq!(bench.library.look(text, bench.home.path()).await.unwrap_err().status, 422, "{text}");
    }
    assert!(!bench.web.asked("/web/192.168.1.1/admin"));
}

#[tokio::test]
async fn github_out_of_requests_is_a_failure_to_look_and_not_an_empty_answer() {
    let sites = || Sites::default().repository("acme/kit", &[("skills/notes/SKILL.md", skill("notes", "Notes."))]).page("kit.example/", r#"<a href="https://github.com/acme/kit">x</a>"#);
    let bench = bench(sites().limited()).await;
    for text in ["acme/kit", "https://kit.example"] { assert_eq!(bench.library.look(text, bench.home.path()).await.unwrap_err().status, 503, "{text}"); }
}

#[tokio::test]
async fn a_skill_file_or_zip_on_the_web_is_added_as_it_was_looked_at() {
    let packed = zip(&[("team/notes/SKILL.md", skill("notes", "Notes.")), ("team/notes/a.md", b"x".to_vec()), ("team/recap/SKILL.md", skill("recap", "Recaps."))]);
    let bench = bench(Sites::default().at("team.example/skill.md", 200, "text/markdown", skill("handbook", "How we work.")).at("team.example/all.zip", 200, "application/zip", packed)).await;
    let offer = bench.one("https://team.example/skill.md").await;
    assert_eq!((offer.name.as_str(), offer.from.as_str()), ("handbook", "team.example/skill.md"));
    assert_eq!(bench.added(&offer).await, ["SKILL.md"]);
    let mut changed = offer.add.clone();
    changed["sha256"] = json!("0".repeat(64));
    assert_eq!(bench.library.package(&changed).await.unwrap_err().status, 409);
    let (offers, ..) = bench.skills("https://team.example/all.zip").await;
    assert_eq!(names(&offers), ["notes", "recap"]);
    assert_eq!(bench.added(&offers[0]).await, ["SKILL.md", "a.md"]);
}

#[tokio::test]
async fn a_folder_or_zip_on_this_computer_shows_each_skill_in_it() {
    let bench = bench(Sites::default()).await;
    let home = bench.home.path().join("home");
    let write = |path: &str, bytes: Vec<u8>| { let at = home.join(path); std::fs::create_dir_all(at.parent().unwrap()).unwrap(); std::fs::write(at, bytes).unwrap(); };
    write("work/skills/notes/SKILL.md", skill("notes", "Notes."));
    write("work/skills/notes/a.md", b"x".to_vec());
    write("work/skills/recap/SKILL.md", skill("recap", "Recaps."));
    write("work/node_modules/other/SKILL.md", skill("other", "Not theirs."));
    write("team skills.zip", zip(&[("SKILL.md", skill("packed", "Packed.")), ("b.md", b"x".to_vec())]));
    write("empty/readme.txt", vec![]);
    let (offers, ..) = bench.skills("~/work").await;
    assert_eq!(names(&offers), ["notes", "recap"]);
    assert_eq!(bench.added(&offers[0]).await, ["SKILL.md", "a.md"]);
    for text in ["~/work/skills/notes".to_owned(), home.join("work/skills/notes/SKILL.md").display().to_string()] { assert_eq!(bench.one(&text).await.name, "notes", "{text}"); }
    let packed = bench.one("~/team skills.zip").await;
    assert_eq!((packed.name.as_str(), packed.from.as_str()), ("packed", "team skills.zip"));
    assert_eq!(bench.added(&packed).await, ["SKILL.md", "b.md"]);
    for (text, status) in [("~/empty", 404), ("~/nowhere", 404), ("~/empty/readme.txt", 422)] { assert_eq!(bench.library.look(text, &home).await.unwrap_err().status, status, "{text}"); }
}

#[test]
fn a_name_reads_as_people_write_it() {
    for (name, title) in [("web-design-guidelines", "Web design guidelines"), ("ui-radar", "UI radar"), ("ios-review", "iOS review"), ("vercel-cli-with-tokens", "Vercel CLI with tokens"), ("Brand Voice", "Brand Voice"), ("pr_checklist", "PR checklist")] {
        assert_eq!(plain_title(name), title);
    }
}
