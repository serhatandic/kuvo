//! A bot's notes, read and saved apart from its page, and its job saved as they are.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let note = json!({"object":{"file":"string","title":"string","gist?":"string","summary?":"string",
        "changed?":"number","revision":"string","always?":{"literal":true},"line?":"string","failed?":"string"}});
    let text = json!({"object":{"file":"string","text":"string","revision":"string"}});
    let message = json!({"object":{"message":"string"}});
    let read = json!({"object":{"revision":"string","notes?":{"list":note},"texts?":{"list":text},"folder?":"string","failed?":"string"}});
    let words = json!({"object":{"text":"string","summary?":"string"}});
    let save = json!({"object":{"file":"string","revision":"string","text":"string","summary?":"string","base?":words}});
    let saved = json!({"object":{"note":note,"text":"string","merged?":{"literal":true}}});
    let changed = json!({"object":{"message":"string","note?":note,"text?":"string","theirs?":"string","yours?":"string","gone?":{"literal":true}}});
    let refused = |answers: &[&str]| answers.iter().map(|status| ((*status).to_owned(), message.clone())).collect::<serde_json::Map<_, _>>();
    let mut reads = refused(&["403", "404", "503"]);
    reads.insert("200".into(), read);
    let mut saves = refused(&["400", "403", "404", "503"]);
    saves.insert("200".into(), saved);
    saves.insert("409".into(), changed);
    let mut removes = refused(&["400", "403", "404", "503"]);
    removes.insert("200".into(), json!({"object":{"gone?":{"literal":true}}}));
    removes.insert("409".into(), saves["409"].clone());
    let mut restores = refused(&["400", "403", "404", "409", "503"]);
    restores.insert("200".into(), saves["200"].clone());
    // (A job is saved as a note is: 409 has both versions where it changed meanwhile.)
    let edit = answers.routes.iter_mut().find(|route| route.route == "PATCH kuvo/bots/:id").ok_or("The bots' edit route is gone")?;
    edit.answers.insert(409, serde_json::from_value(json!({"object":{"message":"string","reason?":"string",
        "by?":"string","text?":"string","theirs?":"string","yours?":"string"}}))?);
    for contract in [
        json!({"route":"GET kuvo/bots/:id/memory","feature":"bots.memory","answers":reads}),
        json!({"route":"PUT kuvo/bots/:id/memory","feature":"bots.memory","body":save,"answers":saves}),
        json!({"route":"DELETE kuvo/bots/:id/memory","feature":"bots.memory.remove","body":{"object":{"file":"string","revision":"string","id":"string"}},"answers":removes}),
        json!({"route":"POST kuvo/bots/:id/memory/restore","feature":"bots.memory.remove","body":{"object":{"id":"string"}},"answers":restores}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(contract)?);
    }
    Ok(())
}
