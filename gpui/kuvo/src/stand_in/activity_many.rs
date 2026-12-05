//! A conversation with far more of everything than its Activity card was drawn for: over two
//! hundred outputs (pictures, documents and code), sessions at work and waiting, subagents at work
//! and done, side chats and commands left running, all with long names. A bot's card also gets as
//! many finished sessions. The shots draw it to see how the card holds up.

use serde_json::{Value, json};

use super::StandIn;

/// How many of each.
pub const MANY: usize = 216;

const FOLDER: &str = "/Users/sam/Projects/website";

/// Long, varied words to build names from.
const TOPICS: [&str; 12] = [
    "signup form validation", "email rate limiting", "password reset flow", "onboarding checklist",
    "billing page redesign", "dark mode contrast audit", "mobile navigation drawer", "search results ranking",
    "account deletion request", "webhook retry policy", "dashboard loading skeletons", "invoice export to CSV",
];

const MODELS: [(&str, &str); 4] = [("claude-code", "opus"), ("codex-cli", "gpt-6"), ("claude-code", "sonnet"), ("google", "gemini-3-pro")];

const DONE_MODELS: [&str; 4] = ["Claude Opus 4.6", "GPT-5.4", "Gemini 3 Pro", "Claude Sonnet 4.6"];

fn topic(ix: usize) -> &'static str {
    TOPICS[ix % TOPICS.len()]
}

fn picture(ix: usize) -> Vec<u8> {
    let hue = [[10u8, 122, 255], [46, 158, 91], [220, 120, 96], [150, 96, 220], [230, 180, 40], [40, 44, 60]][ix % 6];
    let img = image::RgbImage::from_fn(240, 152, |x, y| {
        if y > 24 && y < 128 && x > 20 && x < 220 && (y / 10 + ix as u32) % 3 != 0 { image::Rgb(hue) } else { image::Rgb([240, 241, 244]) }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).expect("a picture");
    out.into_inner()
}

/// Its outputs: a third pictures, a third documents, a third code, in many folders.
fn outputs(stand_in: &StandIn, session: &str) {
    for ix in 0..MANY {
        let slug = topic(ix).replace(' ', "-");
        let (name, kind, mime, bytes) = match ix % 3 {
            0 => (format!("{slug}-screenshot-at-1440px-wide-{ix:03}-light-and-dark-side-by-side.png"), "image", "image/png", picture(ix)),
            1 => (format!("{slug}-review-notes-and-open-questions-for-the-team-{ix:03}.md"), "document", "text/markdown", b"# Notes".to_vec()),
            _ => (format!("{}ValidationHandlerWithRetriesAndBackoff{ix:03}.tsx", slug.replace('-', "_")), "code", "text/plain", b"export {}".to_vec()),
        };
        let folder = format!("{FOLDER}/packages/app-{}/src/features/{slug}/very/deep/folder", ix % 7);
        stand_in.add_output(session, json!({
            "id": format!("art_many_{ix:018}"), "path": format!("{folder}/{name}"), "name": name,
            "kind": kind, "type": mime, "latest": { "n": 1 }
        }), &bytes);
    }
}

/// The sessions at work for it (a third waiting for you), as the box lists them.
fn active_sessions() -> Vec<Value> {
    (0..MANY).map(|ix| json!({
        "session": format!("ses_many_{ix:03}"),
        "title": format!("Look into the {} and write up everything that still needs a decision ({ix})", topic(ix)),
        "state": if ix % 3 == 1 { "asking" } else { "working" },
        "provider": MODELS[ix % MODELS.len()].0,
    })).collect()
}

/// Everything but the sessions' own list: subagents, side chats, commands and outputs.
fn the_rest(stand_in: &StandIn, session: &str, sessions: Vec<Value>, now: f64) {
    let commands: Vec<Value> = (0..MANY).map(|ix| json!({
        "id": format!("sh_many_{ix:03}"),
        "command": format!("npx vitest --watch --reporter=verbose packages/app-{}/src/features/{}/**/*.test.tsx", ix % 7, topic(ix).replace(' ', "-")),
        "started": now - (ix as f64 + 1.) * 47_000.,
    })).collect();
    let subagents: Vec<Value> = (0..MANY).map(|ix| json!({
        "session": format!("ses_many_sub{ix:03}"),
        "title": format!("Read every file that touches the {} and list what each one does ({ix})", topic(ix)),
        "since": now - (ix as f64 + 1.) * 30_000., "asking": ix % 9 == 4, "provider": MODELS[ix % MODELS.len()].0,
    })).collect();
    let asking = sessions.iter().filter(|row| row["state"] == "asking").count();
    stand_in.set_background(session, json!({
        "commands": commands, "subagents": subagents,
        "activity": { "working": sessions.len() - asking, "asking": asking, "sessions": sessions },
    }), &[]);
    for ix in 0..MANY {
        let (provider, model) = MODELS[ix % MODELS.len()];
        stand_in.set_model_state(&format!("ses_many_sub{ix:03}"), json!({ "model": { "providerID": provider, "id": model }, "runs": true }));
        stand_in.set_model_state(&format!("ses_many_{ix:03}"), json!({ "model": { "providerID": provider, "id": model }, "runs": true }));
    }
    stand_in.set_subagents_done(session, (0..MANY).map(|ix| json!({
        "session": format!("ses_many_done{ix:03}"),
        "title": format!("Check how the {} behaves when the network drops halfway through ({ix})", topic(ix)),
        "started": now - (ix as f64 + 2.) * 600_000., "ended": now - (ix as f64 + 1.) * 600_000.,
        "state": "finished", "model": DONE_MODELS[ix % DONE_MODELS.len()],
    })).collect());
    stand_in.set_side_questions(session, (0..MANY).map(|ix| json!({
        "id": format!("q_many_{ix:03}"),
        "question": format!("Why does the {} still behave differently on the narrow layout than on the wide one? ({ix})", topic(ix)),
        "asked": now - (ix as f64 + 2.) * 120_000., "answered": now - (ix as f64 + 1.) * 120_000.,
        "state": "answered", "answer": "Because the narrow layout reads its own copy of the settings.",
    })).collect());
    // (Its box counts them all, and its pictures apart.)
    stand_in.enable_output_kind_filter();
    outputs(stand_in, session);
    stand_in.set_activity_card(&[("side-chats", true)]);
    stand_in.set_queue(session, vec![]);
}

/// `session` with far more of everything.
pub fn conversation(stand_in: &StandIn, session: &str, now: f64) {
    the_rest(stand_in, session, active_sessions(), now);
}

/// `bot`'s conversation `session` with far more of everything, and as many sessions it started
/// that finished (some failed, some stopped).
pub fn bot(stand_in: &StandIn, bot: &str, session: &str, now: f64) {
    let at_work = active_sessions();
    let mut work: Vec<Value> = at_work.iter().enumerate().map(|(ix, row)| {
        let (provider, model) = MODELS[ix % MODELS.len()];
        let mut row = row.clone();
        row["folder"] = json!(FOLDER);
        row["project"] = json!(FOLDER);
        row["startedBy"] = json!(bot);
        row["depth"] = json!(1);
        row["started"] = json!(now - (ix as f64 + 1.) * 60_000.);
        row["tokens"] = json!(40_000 + ix * 113);
        row["model"] = json!({ "providerID": provider, "id": model });
        if row["state"] == "asking" {
            row["asks"] = json!("Wants to run a command: npm run migrate -- --all-environments");
        }
        row
    }).collect();
    work.extend((0..MANY).map(|ix| {
        let (provider, model) = MODELS[ix % MODELS.len()];
        json!({
            "session": format!("ses_many_fin{ix:03}"),
            "title": format!("Tidy the {} and open a pull request with the smallest change that works ({ix})", topic(ix)),
            "folder": FOLDER, "project": FOLDER, "startedBy": bot, "depth": 1,
            "state": match ix % 10 { 3 => "failed", 7 => "stopped", _ => "finished" },
            "started": now - (ix as f64 + 2.) * 3_600_000.,
            "tokens": 20_000 + ix * 97, "provider": provider, "model": { "providerID": provider, "id": model },
        })
    }));
    stand_in.set_bot_work(bot, work);
    the_rest(stand_in, session, at_work, now);
}
