//! One field for skills and services: what a pasted text leads to, and adding what was chosen.

use super::{
    Answers, Route,
    shape::{Compound, Field, Shape},
};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    // `add` goes back as it came: it names exactly the files that were looked at.
    let skill = json!({"object":{
        "name":"string","title":"string","line":"string","description":"string","from":"string","add":"any",
        "by?":"string","picture?":"string","inside?":"string","insideNote?":"string","note?":"string","refused?":"string","text?":"string",
        "installed?":"string","as?":"string","clash?":"string"
    }});
    let kind = json!({"oneOf":[
        {"literal":"looking"},{"literal":"search"},{"literal":"skill"},{"literal":"skills"},{"literal":"service"},
        {"literal":"command"},{"literal":"nothing"},{"literal":"wait"},{"literal":"failed"}
    ]});
    let look = json!({"object":{
        "kind":kind,"title?":"string","line?":"string",
        "trail?":{"list":{"object":{"line":"string","code":"string"}}},
        // While looking: whose it is, or what stands for it.
        "owner?":"string","icon?":"string","picture?":"string",
        "skill?":skill,"skills?":{"list":skill},"others?":{"object":{"title":"string","text":"string"}},
        "app?":"any","custom?":"any",
        "command?":"string","note?":"string","nameTaken?":"bool","computers?":"any",
        "hint?":"string","url?":"string",
        // When GitHub takes requests again, in milliseconds.
        "until?":"number"
    }});
    let added = json!({"object":{"id":"string","title":"string"}});
    let failed = json!({"object":{"name":"string","title":"string","message":"string"}});
    for route in [
        json!({
            "route":"POST kuvo/marketplace/look","feature":"marketplace.look",
            "body":{"object":{"text?":"string","first?":"bool","skill?":"any"}},
            "answers":{"200":look}
        }),
        json!({
            "route":"POST kuvo/marketplace/look/add","feature":"marketplace.look",
            "body":{"object":{"skills":{"list":{"object":{"add":"any","as?":"string","name?":"string"}}}}},
            "answers":{"200":{"object":{"added":{"list":added},"failed":{"list":failed},"problems":{"list":"any"}}}}
        }),
        json!({
            "route":"POST kuvo/marketplace/look/stop","feature":"marketplace.look",
            "body":{"object":{"text":"string"}},"answers":{"200":{"object":{}}}
        }),
        json!({"route":"GET kuvo/marketplace/makers/:id","feature":"marketplace.look","answers":{"200":"bytes"}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    // The page in the order it's drawn: Yours and Browse, each row whole (`needs`: someone has to
    // act; `state`: its word at the end; `find`: what typed words are looked for in). A row's
    // details are its item's, by id, in `areas`.
    // (`catalogLate`: Kuvo's own list couldn't be checked, so what's offered is the last good one.)
    let row = json!({"object":{
        "id":"string","kind":"string","title":"string","by?":"string","place?":"string","line":"string","needs?":"bool","picture?":"string","icon?":"string",
        // `look`: the text pressing it looks at. A `wait`'s line has `{time}` where `until` goes.
        "look?":"string","until?":"number",
        "state?":"string","action?":{"object":{"id":"string","title":"string"}},"on?":"bool","onWhy?":"string","find":"string"
    }});
    let sections = json!({"list":{"object":{"id":"string","title":"string","line":"string","rows":{"list":row}}}});
    let page = json!({"object":{"line":"string","late?":"string","catalogLate?":"string","yours":sections,"browse":sections}});
    let market = answers.routes.iter_mut().find(|r| r.route == "GET kuvo/marketplace").ok_or("Missing Marketplace page shape")?;
    let Some(Shape::Compound(Compound::Object(fields))) = market.answers.get_mut(&200) else { return Err("Changed Marketplace page shape".into()); };
    fields.0.to_mut().push(Field { name: "page".into(), optional: true, shape: serde_json::from_value(page)? });
    Ok(())
}
