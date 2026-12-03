//! Per-computer Marketplace sign-in. Rust-only until the old box is retired.
use super::{
    Answers, Route,
    shape::{Child, Compound, Field, Shape},
};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let computer = json!({"object":{"key":"string","name":"string","state":"string","signedInAt?":"number","skipped?":"bool","problem?":"string"}});
    let connections = json!({"object":{"computers":{"list":computer},"offered":{"list":"string"}}});
    let progress = json!({"object":{"attempt":"string","state":"string","computers":{"list":computer},
        "current?":{"object":{"computer":"string","signIn?":{"object":{"attempt":"string","opens":"string","title":"string","callbackLabel":"string","submit":"string"}}}},"cancelPending?":"string"}});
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
                {"object":{"action":{"literal":"start"}}},
                {"object":{"action":{"literal":"next"},"attempt":"string","computer?":"string"}},
                {"object":{"action":{"literal":"skip"},"attempt":"string","computer":"string"}},
                {"object":{"action":{"literal":"cancel"},"attempt":"string"}}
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
    let custom = answers
        .routes
        .iter_mut()
        .find(|r| r.route == "POST kuvo/marketplace/apps/custom")
        .ok_or("Missing custom integration shape")?;
    let Some(Shape::Compound(Compound::OneOf(variants))) = custom.answers.get_mut(&200) else {
        return Err("Changed custom integration shape".into());
    };
    for variant in variants.to_mut() {
        let Child::Owned(variant) = variant else {
            return Err("Changed custom integration variant".into());
        };
        let Shape::Compound(Compound::Object(fields)) = variant.as_mut() else {
            return Err("Changed custom integration fields".into());
        };
        fields.0.to_mut().extend([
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
        json!({"object":{"id":"string","kind":"string","installed":"bool","usedExisting":"bool"}}),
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
