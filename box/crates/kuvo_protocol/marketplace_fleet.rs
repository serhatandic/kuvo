//! Per-computer Marketplace sign-in. Rust-only until the old box is retired.
use super::{
    Answers, Route,
    shape::{Compound, Field, Shape},
};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let computer = json!({"object":{"key":"string","name":"string","state":"string","signedInAt?":"number","skipped?":"bool","problem?":"string","removed?":"bool","leftOut?":"bool"}});
    let connections = json!({"object":{"computers":{"list":computer},"offered":{"list":"string"}}});
    let progress = json!({"object":{"attempt":"string","state":"string","computers":{"list":computer},
        "current?":{"object":{"computer":"string","callbackComputer?":"string","signIn?":{"object":{"attempt":"string","opens":"string","title":"string","callbackLabel":"string","submit":"string"}}}},"cancelPending?":"string",
        "step?":"string","next?":"string","done?":"string","doneTone?":"string"}});
    let duplicates = json!({"list":{"object":{"id":"string","title":"string","kind":"string","revision":"string","computer?":"string","computerName?":"string"}}});
    let unchecked = json!({"list":{"object":{"key":"string","name":"string"}}});
    let duplicate_view = json!({"object":{"duplicates":duplicates,"uncheckedComputers":unchecked}});
    for (route, shape) in [
        ("GET kuvo/marketplace/apps/:id/connections", connections),
        ("POST kuvo/marketplace/apps/:id/sign-in-all", progress),
        ("GET kuvo/marketplace/apps/:id/duplicates", duplicate_view),
    ] {
        let mut contract =
            json!({"route":route,"feature":"marketplace.sign-in-all","answers":{"200":shape}});
        if route.ends_with("/sign-in-all") {
            contract["body"] = json!({"oneOf":[
                {"label":"Object","shape":{"object":{"action":{"literal":"start"},"computers?":{"list":"string"}}}},
                {"label":"Object2","shape":{"object":{"action":{"literal":"next"},"attempt":"string","computer?":"string"}}},
                {"label":"Object3","shape":{"object":{"action":{"literal":"skip"},"attempt":"string","computer":"string"}}},
                {"label":"Object4","shape":{"object":{"action":{"literal":"cancel"},"attempt":"string"}}}
            ]});
        }
        answers
            .routes
            .push(serde_json::from_value::<Route>(contract)?);
    }
    answers.routes.push(serde_json::from_value::<Route>(json!({
        "route":"POST kuvo/marketplace/skills/add-to-kuvo",
        "feature":"marketplace.skills.add-to-kuvo",
        "body":{"object":{"folder":"string"}},
        "answers":{"200":{"map":"any"}}
    }))?);
    // The checklist's fields (`signIns`, `signedIn`, `pick`) are additive to the existing
    // map-valued cards. Browse no longer carries returning computers' reminders (#5571).
    for action in ["sign-in", "sign-in-again", "try-again", "sign-out", "rename"] {
        let body = if action == "rename" { json!({"object":{"name":"string"}}) }
            else if action == "sign-out" { json!({"object":{"computer":"string"}}) }
            else { json!({"object":{"computer":"string","token?":"string"}}) };
        let answer = match action {
            "sign-in" | "sign-in-again" | "try-again" =>
                json!({"oneOf":[{"label":"Object","shape":{"object":{"attempt":"string","opens":"string","title":"string","callbackLabel":"string","submit":"string"}}},
                    {"label":"Object2","shape":{"object":{"connection":"string","problems":{"list":"string"}}}}]}),
            "sign-out" => json!({"object":{"connection":"string","problems":{"list":"string"}}}),
            _ => json!({"map":"any"}),
        };
        answers.routes.push(serde_json::from_value(json!({
            "route":format!("POST kuvo/marketplace/apps/:id/{action}"),
            "feature":"marketplace.remote-sign-in","body":body,"answers":{"200":answer}
        }))?);
    }
    // A service turned off or on for one computer (`computer`, its key; none: the one that answers),
    // which stays signed in to it. Answers the integration's page (`app`) and row (`row`) as they
    // are then; neither, where that computer doesn't say: read again.
    for action in ["turn-off", "turn-on"] {
        answers.routes.push(serde_json::from_value(json!({
            "route":format!("POST kuvo/marketplace/apps/:id/{action}"),"feature":"marketplace.turn-off",
            "body":{"object":{"computer?":"string"}},
            "answers":{"200":{"object":{"app?":{"map":"any"},"row?":{"map":"any"}}}}
        }))?);
    }
    // Followed by an open Marketplace page: `n` counts what was turned off or on since the box that
    // answers started, by it or on it. The first line has only that; each one after says which
    // (`id`), with its page and row as they are then. Where `n` skips, or they're left out, the page
    // is read again. Nothing is asked of another computer for a line.
    answers.routes.push(serde_json::from_value(json!({
        "route":"GET kuvo/marketplace/turned/events","feature":"marketplace.turn-off",
        "answers":{"200":{"object":{"n":"number","id?":"string","app?":{"map":"any"},"row?":{"map":"any"}}}}
    }))?);
    // A token pasted once, checked with the service, then saved on each computer picked
    // (#5571): `check: true` only checks it (`checked`); else each computer's outcome. A token
    // the service refuses answers 422, one that can't be checked 502, with its words.
    answers.routes.push(serde_json::from_value(json!({
        "route":"POST kuvo/marketplace/apps/:id/save-token","feature":"marketplace.token-copies",
        "body":{"object":{"token":"string","computers":{"list":"string"},"check?":"bool"}},
        "answers":{"200":{"object":{"checked?":"bool","computers?":{"list":{"object":{"computer":"string","name":"string","state":"string","words":"string",
            "line?":"string","actions?":{"list":{"object":{"id":"string","title":"string"}}},"pasteAgain?":"string"}}}}}}
    }))?);
    // Each integration's credential where a computer keeps one (#5638), for the Vault: facts only.
    // `item`: the vault item keeping a pasted token on the computer that answers, whose value only
    // the vault's own values route shows (never another computer's, nor a sign-in's).
    answers.routes.push(serde_json::from_value(json!({
        "route":"GET kuvo/marketplace/tokens","feature":"marketplace.tokens",
        "answers":{"200":{"object":{"tokens":{"list":{"object":{"app":"string","title":"string","auth":"string","computer":"string",
            "computerName":"string","here":"bool","item?":"string","refused?":"bool","logo?":"string"}}}}}}
    }))?);
    // A settings row may open an integration's sheet in Integrations (`integration`, its id: the
    // Vault's Integration Tokens, #5638) at one computer's row (`integrationComputer`, its key),
    // and be drawn with the integration's picture (`logo`, a route of the same box), wherever a
    // row may open an address.
    let (integration, logo) = (super::remove_kuvo::field("integration", json!("string"))?, super::remove_kuvo::field("logo", json!("string"))?);
    let on = super::remove_kuvo::field("integrationComputer", json!("string"))?;
    let mut rows = 0;
    for route in answers.routes.iter_mut().filter(|route| route.route.contains("kuvo/settings")) {
        for shape in route.answers.values_mut() {
            rows += super::remove_kuvo::add_beside(shape, "address", &integration);
            super::remove_kuvo::add_beside(shape, "address", &on);
            super::remove_kuvo::add_beside(shape, "address", &logo);
        }
    }
    if rows == 0 { return Err("The settings row shape has changed".into()); }
    answers.routes.push(serde_json::from_value(json!({
        "route":"POST kuvo/marketplace/reminders/later","feature":"marketplace.remote-sign-in",
        "body":{"object":{"computer":"string"}},"answers":{"200":{"object":{"dismissed":"bool"}}}
    }))?);
    answers.routes.push(serde_json::from_value(json!({
        "route":"POST kuvo/marketplace/apps/:id/remove","feature":"marketplace.remote-sign-in",
        "body":{"object":{"scope":{"oneOf":[{"literal":"here"},{"literal":"all"}]}}},
        "answers":{"200":{"map":"any"}}
    }))?);
    // The page is read from the computer's own list at once. `listState`: whether that list is
    // confirmed with the main computer (`confirmed`, `checking`, `unanswered`; an older box doesn't
    // say, and its list is as confirmed). `readAgainIn` (ms) while the page is still being
    // completed (its list checked, or another computer's part of it still to come).
    let page = answers
        .routes
        .iter_mut()
        .find(|r| r.route == "GET kuvo/marketplace")
        .ok_or("Missing Marketplace page shape")?;
    let Some(Shape::Compound(Compound::Object(fields))) = page.answers.get_mut(&200) else {
        return Err("Changed Marketplace page shape".into());
    };
    fields.0.to_mut().extend([
        Field { name: "readAgainIn".into(), optional: true, shape: serde_json::from_value(json!("number"))? },
        Field { name: "listState".into(), optional: true, shape: serde_json::from_value(json!("string"))? },
    ]);
    // An area's buttons (and its filters, drawn the same) may be off: adding waits for the main.
    let enabled = super::remove_kuvo::field("enabled", json!("bool"))?;
    if super::remove_kuvo::add_beside(page.answers.get_mut(&200).ok_or("Missing Marketplace page shape")?, "form", &enabled) == 0 {
        return Err("Changed Marketplace page actions".into());
    }
    let custom = answers
        .routes
        .iter_mut()
        .find(|r| r.route == "POST kuvo/marketplace/apps/custom")
        .ok_or("Missing custom integration shape")?;
    let Some(Shape::Compound(Compound::OneOf(variants))) = custom.answers.get_mut(&200) else {
        return Err("Changed custom integration shape".into());
    };
    for variant in variants.to_mut() {
        let Some(variant) = variant.owned_mut() else {
            return Err("Changed custom integration variant".into());
        };
        let Shape::Compound(Compound::Object(fields)) = variant else {
            return Err("Changed custom integration fields".into());
        };
        fields.0.to_mut().extend([
            Field { name:"name".into(), optional:true, shape:serde_json::from_value(json!("string"))? },
            Field { name:"address".into(), optional:true, shape:serde_json::from_value(json!("string"))? },
            Field { name:"keySupported".into(), optional:true, shape:serde_json::from_value(json!("bool"))? },
            Field { name:"suggestedKey".into(), optional:true, shape:serde_json::from_value(json!({"object":{"id":"string","name":"string","changed":"number","shared":"bool","computer?":"string"}}))? },
            Field { name:"savedKey".into(), optional:true, shape:serde_json::from_value(json!({"object":{"id":"string","name":"string","changed":"number","shared":"bool","computer?":"string"}}))? },
            Field { name:"enableError".into(), optional:true, shape:serde_json::from_value(json!("string"))? },
            Field { name:"host".into(), optional:true, shape:serde_json::from_value(json!("string"))? },
            Field {
                name: "duplicates".into(),
                optional: true,
                shape: serde_json::from_value(duplicates.clone())?,
            },
            Field {
                name: "uncheckedComputers".into(),
                optional: true,
                shape: serde_json::from_value(unchecked.clone())?,
            },
        ]);
    }
    variants.to_mut().push(serde_json::from_value(
        json!({"label":"Object2","shape":{"object":{"id":"string","kind":"string","installed":"bool","usedExisting":"bool"}}}),
    )?);
    // An add can be refused with the exact reviewed rows. The shared add path
    // also carries the existing generic error fields when forwarding fails.
    for name in [
        "POST kuvo/marketplace/apps/custom",
        "POST kuvo/marketplace/apps/:id/add",
    ] {
        let route = answers
            .routes
            .iter_mut()
            .find(|r| r.route == name)
            .ok_or("Missing app add shape")?;
        route
            .answers
            .insert(409, serde_json::from_value(json!({"map":"any"}))?);
    }
    Ok(())
}
