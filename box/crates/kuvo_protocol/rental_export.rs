//! Rented computers: what a client draws of one (its standby, its line, the plan-ended banner,
//! its export and a granted plan's billing), and the export to a file the client picks. A
//! plan-ended rental's snapshot is downloaded on the buying computer; only archive data stays local.
use super::{Answers, Child, Compound, Route, Shape, shape::Field};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let message = serde_json::json!({"object":{"message":"string"}});
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route":"POST kuvo/account/rentals/:id/export",
        "feature":"rental.export",
        "body":{"object":{}},
        "answers":{"200":{"object":{"path":"string","generations":"number"}},
            "400":message,"403":message,"409":message,"503":message}
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route":"GET kuvo/account/rentals/:id/export/file",
        "feature":"rental.export.file",
        "answers":{"200":"bytes","403":message,"409":message,"503":message}
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route":"POST kuvo/account/rentals/:id/export/saved",
        "feature":"rental.export.file",
        "body":{"object":{"bytes":"number","path?":"string"}},
        "answers":{"200":export_shape(),"409":message}
    }))?);
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route":"DELETE kuvo/account/rentals/:id/export",
        "feature":"rental.export.file",
        "answers":{"204":"bytes","409":message}
    }))?);
    // What the box says of a rented computer on its Computers row.
    for name in ["GET kuvo/computers", "GET kuvo/computers/events"] {
        let mismatch = || format!("{name}: the rented computer's shape has changed");
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else { return Err(mismatch().into()) };
        // (Computers still joining are listed in the same shape.)
        for list in ["computers", "joining"] {
        let sandbox = object_in(list_in(fields.0.to_mut(), list).ok_or_else(mismatch)?, "sandbox").ok_or_else(mismatch)?;
        add(sandbox, &[
            ("sleeping", serde_json::json!("bool")),
            ("savingFiles", serde_json::json!("bool")),
            ("exportUntil", serde_json::json!({"oneOf":["string","null"]})),
            // (Kept past its window as its owner's main computer: deleted then anyway.)
            ("erasesAt", serde_json::json!({"oneOf":["string","null"]})),
            ("granted", serde_json::json!("bool")),
            // (Ended: whether Resubscribe brings it back now, as the account service says, and
            // whether that's on its grant, with nothing to pay.)
            ("resumable", serde_json::json!("bool")),
            ("resumesOnGrant", serde_json::json!("bool")),
            // Only the account can confirm sleep. The box words the bots' state here
            // so a wake can supersede sleep before the rental answers.
            ("botStatus", serde_json::json!({"object":{"asleep":"bool","words":"string"}})),
            ("standby", serde_json::json!({"object":{"words":"string"}})),
            ("line", serde_json::json!({"object":{"words":"string","short?":"string","tone":{"oneOf":[{"literal":"quiet"},{"literal":"urgent"}]}}})),
            ("planOnly", serde_json::json!("bool")),
            // (`words` under its title over a conversation; `page`: its computer's page, whole.)
            ("banner", serde_json::json!({"object":{"title":"string","words?":"string","deletesAt":"string","fileName":"string","exportLabel?":"string","exportNote?":"string","resubscribeLabel?":"string","billingLabel?":"string","heading?":"string","page?":ended_page()}})),
            ("export", export_shape()),
            ("grant", serde_json::json!({"object":{"title":"string","words":"string"}})),
            // Its plan as its page says it (price, renewal, a change at renewal), what needs doing
            // about it (with the label of the billing action that does it), cancelling it (its row's heading
            // and line, its button, the question that confirms it), its size.
            ("planLine", serde_json::json!({"object":{"title":"string","words":"string"}})),
            ("notice", serde_json::json!({"object":{"title":"string","words":"string","billingLabel?":"string"}})),
            ("cancel", serde_json::json!({"object":{"label":"string","title":"string","message":"string","heading":"string","line":"string",
                // (Others its subscription bills go on: it's cancelled by the sandbox's own route.)
                "only?":"bool"}})),
            ("size", serde_json::json!("string")),
        ])?;
        }
    }
    // What the account service says of a subscription: whether it's an admin's grant, and until
    // when an ended plan's data can be exported.
    for name in ["GET kuvo/account/subscriptions", "POST kuvo/account/subscriptions/:id/change", "POST kuvo/account/subscriptions/:id/cancel"] {
        let mismatch = || format!("{name}: the subscription shape has changed");
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else { return Err(mismatch().into()) };
        let subscription = if name == "GET kuvo/account/subscriptions" {
            list_in(fields.0.to_mut(), "subscriptions").ok_or_else(mismatch)?
        } else {
            fields.0.to_mut()
        };
        // (`changes`: which plans it can change to now, as only what a change adds needs room.)
        let room = serde_json::json!({"oneOf":[{"literal":"room"},{"literal":"sold_out"},{"literal":"sales_paused"}]});
        add_fields(subscription, &[("granted", serde_json::json!("bool")), ("paid", paid_shape()),
            ("changes", serde_json::json!({"object":{"starter?":room,"pro?":room,"max?":room}}))])?;
        let Some(Shape::Compound(Compound::OneOf(choices))) = subscription.iter_mut().find(|f| f.name == "sandbox").and_then(|f| f.shape.owned_mut()) else { return Err(mismatch().into()) };
        let Some(Shape::Compound(Compound::Object(sandbox))) = choices.to_mut().iter_mut().filter_map(Child::owned_mut).find(|choice| matches!(choice, Shape::Compound(Compound::Object(_)))) else { return Err(mismatch().into()) };
        add(sandbox, &[
            ("sleeping", serde_json::json!("bool")),
            ("savingFiles", serde_json::json!("bool")),
            ("exportUntil", serde_json::json!({"oneOf":["string","null"]})),
            // (Kept past its window as its owner's main computer: deleted then anyway.)
            ("erasesAt", serde_json::json!({"oneOf":["string","null"]})),
            // (Said by the box, as on the Computers row: a granted plan's one line.)
            ("grant", serde_json::json!({"object":{"title":"string","words":"string"}})),
            ("resumable", serde_json::json!("bool")),
            ("resumesOnGrant", serde_json::json!("bool")),
            // (Cancelled by itself while the others of its subscription go on: when it stops.)
            ("endsAt", serde_json::json!({"oneOf":["string","null"]})),
            ("paid", paid_shape()),
        ])?;
        // Every sandbox it bills (one checkout can buy several), each said the same way.
        if let Some(listed) = list_in(subscription, "sandboxes") {
            add_fields(listed, &[
                ("sleeping", serde_json::json!("bool")),
                ("savingFiles", serde_json::json!("bool")),
                ("exportUntil", serde_json::json!({"oneOf":["string","null"]})),
            // (Kept past its window as its owner's main computer: deleted then anyway.)
            ("erasesAt", serde_json::json!({"oneOf":["string","null"]})),
                ("grant", serde_json::json!({"object":{"title":"string","words":"string"}})),
                ("resumable", serde_json::json!("bool")),
                ("resumesOnGrant", serde_json::json!("bool")),
                ("endsAt", serde_json::json!({"oneOf":["string","null"]})),
                ("paid", paid_shape()),
            ])?;
        }
    }
    // One of the sandboxes a subscription bills, cancelled while the others go on: it answers as
    // cancelling the subscription does.
    {
        let whole = "POST kuvo/account/subscriptions/:id/cancel";
        let mut one = answers.routes.iter().find(|route| route.route == whole).cloned().ok_or("no route cancels a subscription")?;
        one.route = "POST kuvo/account/subscriptions/:id/sandboxes/:sandbox/cancel".into();
        answers.routes.push(one);
    }
    // A sandbox checkout's spot while it's paid for, as the account service says it: held with the
    // time left, over, or never kept, and whether what it's for still fits.
    for (name, status) in [("POST kuvo/account/holds", 201), ("GET kuvo/account/holds/:id", 200)] {
        let mismatch = || format!("{name}: the checkout's shape has changed");
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&status) else { return Err(mismatch().into()) };
        add(fields, &[("reservation", serde_json::json!({"object":{
            "state":{"oneOf":[{"literal":"held"},{"literal":"ended"},{"literal":"none"}]},"secondsLeft?":"number","room":"bool"}}))])?;
    }
    // How they heard about Kuvo, which a first purchase may be asked: whether this one is, and the
    // answer. The box takes it at once and sends it on by itself.
    {
        let (paid, gone) = ("GET kuvo/account/holds/:id", "DELETE kuvo/account/holds/:id");
        let mismatch = || format!("{paid}: the checkout's shape has changed");
        let route = answers.routes.iter_mut().find(|route| route.route == paid).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else { return Err(mismatch().into()) };
        add(fields, &[("askHeard", serde_json::json!("bool"))])?;
        let mut heard = answers.routes.iter().find(|route| route.route == gone).cloned().ok_or("no route lets a checkout go")?;
        heard.route = "POST kuvo/account/holds/:id/heard".into();
        heard.body = Some(serde_json::from_value(serde_json::json!({"object":{"answer":"string","words?":"string"}}))?);
        answers.routes.push(heard);
    }
    // A plan off sale only because sales are paused (not full), and the most of it one rent takes
    // now (said by the account service where a grant puts it on sale; the box adds the account's
    // room).
    {
        let name = "GET kuvo/account/availability";
        let mismatch = || format!("{name}: the plans' shape has changed");
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else { return Err(mismatch().into()) };
        let plans = list_in(fields.0.to_mut(), "plans").ok_or_else(mismatch)?;
        add_fields(plans, &[("paused", serde_json::json!("bool")), ("most", serde_json::json!("number"))])?;
        // Whether the licence is sold now, apart from `sales`. (An app that knows only `available`
        // can't sell it while sandboxes aren't on sale.)
        add(object_in(fields.0.to_mut(), "licence").ok_or_else(mismatch)?, &[("onSale", serde_json::json!("bool"))])?;
    }
    Ok(())
}

/// The page of a computer whose plan ended: its line under its name, the bots asleep on it (none
/// where none are known; the first few, of `botCount` in all), what's kept and until when, its one strong button, its export or, in its
/// place, why there's none here.
fn ended_page() -> serde_json::Value {
    let look = serde_json::json!({"object":{"color":"string","shape":"string","face":"string","material?":"string"}});
    serde_json::json!({"object":{
        "line":{"object":{"words":"string","tone":{"oneOf":[{"literal":"quiet"},{"literal":"urgent"}]}}},
        "title":"string","words":"string",
        "bots?":{"list":{"object":{"id":"string","name":"string","look?":look}}},"botCount?":"number",
        "button?":{"object":{"label":"string","does":{"oneOf":[{"literal":"resubscribe"},{"literal":"billing"}]},"ready":"bool"}},
        "export?":{"object":{"label":"string","ready":"bool"}},
        "note?":"string"}})
}

/// What it costs and when it renews, or what's wrong with paying it, with what can be done about it
/// (`src/paid.rs`).
fn paid_shape() -> serde_json::Value {
    serde_json::json!({"object":{"words":"string","warning?":"bool","ended?":"bool","billingLabel?":"string",
        "cancel?":{"object":{"label":"string","title":"string","message":"string"}}}})
}

/// An export under way or done: how it stands, in words, with its sizes and the labels of what can
/// be done with it.
fn export_shape() -> serde_json::Value {
    serde_json::json!({"object":{
        "state":{"oneOf":[{"literal":"exporting"},{"literal":"verifying"},{"literal":"saved"},{"literal":"failed"}]},
        "words":"string","short":"string","doneBytes":"number","totalBytes?":"number","path?":"string",
        "cancelLabel?":"string","retryLabel?":"string","revealLabel?":"string"}})
}

fn list_in<'a>(fields: &'a mut Vec<Field>, name: &str) -> Option<&'a mut Vec<Field>> {
    let Shape::Compound(Compound::List(item)) = fields.iter_mut().find(|f| f.name == name)?.shape.owned_mut()? else { return None };
    let Shape::Compound(Compound::Object(item)) = item.owned_mut()? else { return None };
    Some(item.0.to_mut())
}

fn object_in<'a>(fields: &'a mut Vec<Field>, name: &str) -> Option<&'a mut super::shape::Fields> {
    let Shape::Compound(Compound::Object(object)) = fields.iter_mut().find(|f| f.name == name)?.shape.owned_mut()? else { return None };
    Some(object)
}

fn add(fields: &mut super::shape::Fields, added: &[(&str, serde_json::Value)]) -> Result<(), Box<dyn Error>> {
    add_fields(fields.0.to_mut(), added)
}

fn add_fields(fields: &mut Vec<Field>, added: &[(&str, serde_json::Value)]) -> Result<(), Box<dyn Error>> {
    for (name, shape) in added {
        fields.push(Field { name: name.to_string().into(), optional: true, shape: serde_json::from_value(shape.clone())? });
    }
    Ok(())
}
