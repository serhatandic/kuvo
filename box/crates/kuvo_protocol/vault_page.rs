//! The Vault page's own pieces in a box's settings description (#5656), wherever a settings page
//! is answered. A row may say what kind of thing it is (`icon`, a name from the set a section's
//! icon is from) or the bot it's about (`face`: its id and look), quiet words for what isn't as
//! usual (`tags`), words at its end (`aside`), and, in a list, which filter it's under (`filter`).
//! A list may offer its `filters`, say how many it holds (`count`), be folded to one line
//! (`folded`), and offer first steps while it's empty (`emptyActions`). An action may be drawn
//! with an `icon`, set apart in a menu by a line (`divider`) or words over it (`heading`), offer a `menu` of actions of its own
//! (Add…'s kinds) and be styled `primary` or `quiet`. A form may have a `line` under its title and
//! say who asked for what it adds (`from`); a choice field may offer picks of several under one of
//! its choices (`many`, its `line` saying which may be missing), each choice drawn by a bot's `face`. The page has every bot
//! once (`bots`): `many.all` offers them all, and an item's form has only those that may use it, with
//! what it offers each of the others (`rest`; `here`: only those not `elsewhere`); a file field may say what its button
//! says once one is chosen (`replace`) and that one can be dropped on it (`drop`).
use super::{Answers, Child, Compound, Shape, shape::{Field, Fields}};
use serde_json::{Value, json};
use std::error::Error;

fn shape(value: Value) -> Result<Shape, Box<dyn Error>> {
    Ok(serde_json::from_value(value)?)
}

fn optional(name: &str, shape: Shape) -> Field {
    Field { name: name.to_owned().into(), optional: true, shape: Child::Owned(Box::new(shape)) }
}

/// Every object in `shape`, deepest last.
fn objects(shape: &mut Shape, each: &mut dyn FnMut(&mut Fields)) {
    walk(shape, &[], each);
}

/// Every object in `shape`, deepest last, not looking into the fields named in `skip` (what's just
/// been added to an object, which holds objects like it).
fn walk(shape: &mut Shape, skip: &[&str], each: &mut dyn FnMut(&mut Fields)) {
    let Shape::Compound(compound) = shape else { return };
    match compound {
        Compound::Object(fields) => {
            each(fields);
            for field in fields.0.to_mut().iter_mut().filter(|field| !skip.contains(&field.name.as_ref())) {
                if let Some(child) = field.shape.owned_mut() {
                    walk(child, skip, each);
                }
            }
        }
        Compound::List(child) | Compound::Map(child) => {
            if let Some(child) = child.owned_mut() {
                walk(child, skip, each);
            }
        }
        Compound::OneOf(children) => {
            for child in children.to_mut().iter_mut() {
                if let Some(child) = child.owned_mut() {
                    walk(child, skip, each);
                }
            }
        }
        Compound::Literal(_) => {}
    }
}

fn has(fields: &Fields, name: &str) -> bool {
    fields.0.iter().any(|field| field.name == name)
}

fn push(fields: &mut Fields, field: Field) {
    if !has(fields, &field.name) {
        fields.0.to_mut().push(field);
    }
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let face = shape(json!({"object": {"bot": "string", "color": "string", "shape": "string", "face": "string", "material?": "string", "paint?": "string"}}))?;
    let model_provider = shape(json!({"object": {
        "id":"string", "name":"string",
        "group?":{"object":{"id":"string", "name":"string", "heading":"string"}},
        "label?":"string",
        "account?":{"object":{"agent":"string","id":"string","agentName":"string","name":"string","shortName?":"string","plan?":"string"}},
        "speed?":"string"
    }}))?;
    let style = shape(json!({"oneOf": [{"literal": "default"}, {"literal": "destructive"}, {"literal": "primary"}, {"literal": "quiet"}]}))?;
    let bots = shape(json!({"list": {"object": {"id": "string", "title": "string", "line?": "string", "place?": "string", "elsewhere?": "bool"}}}))?;
    let mut found = (0, 0, 0, 0);
    for route in answers.routes.iter_mut().filter(|route| route.route.contains("kuvo/settings")) {
        for answer in route.answers.values_mut() {
            // A sign-in sheet that signs in on another computer, and as whom; its agent's mark.
            let mut sheet = None;
            objects(answer, &mut |fields| {
                if has(fields, "sheetTitle") && has(fields, "side") {
                    push(fields, optional("computer", Shape::Primitive(super::shape::Primitive::String)));
                    push(fields, optional("note", Shape::Primitive(super::shape::Primitive::String)));
                    push(fields, optional("mark", Shape::Primitive(super::shape::Primitive::String)));
                    sheet.get_or_insert_with(|| Shape::Compound(Compound::Object(fields.clone())));
                }
            });
            objects(answer, &mut |fields| {
                // A page that needs the person, in words beside its name.
                if has(fields, "pendingComputers") && has(fields, "groups") {
                    push(fields, optional("needs", Shape::Primitive(super::shape::Primitive::String)));
                    let mut bots = bots.clone();
                    objects(&mut bots, &mut |bot| push(bot, optional("face", face.clone())));
                    push(fields, optional("bots", bots));
                }
                // What an action leads on to, where no row offers it yet; and a form's choice that
                // opens a sheet instead of being sent.
                let next = fields.0.len() == 2 && has(fields, "row") && has(fields, "action");
                if let Some(sheet) = &sheet && (next || has(fields, "verified") && has(fields, "model")) {
                    push(fields, optional("accountAction", sheet.clone()));
                }
            });
            // Actions: their icon, their line in a menu, their styles; then the action as it is
            // now, as each of a menu's.
            let mut action = None;
            objects(answer, &mut |fields| {
                if !has(fields, "copies") {
                    return;
                }
                push(fields, optional("icon", Shape::Primitive(super::shape::Primitive::String)));
                push(fields, optional("divider", Shape::Primitive(super::shape::Primitive::Bool)));
                push(fields, optional("heading", Shape::Primitive(super::shape::Primitive::String)));
                if let Some(field) = fields.0.to_mut().iter_mut().find(|field| field.name == "style") {
                    field.shape = Child::Owned(Box::new(style.clone()));
                }
                action.get_or_insert_with(|| Shape::Compound(Compound::Object(fields.clone())));
            });
            let Some(action) = action else { continue };
            let actions = Shape::Compound(Compound::List(Child::Owned(Box::new(action))));
            walk(answer, &["menu"], &mut |fields| {
                if has(fields, "copies") {
                    push(fields, optional("menu", actions.clone()));
                    found.0 += 1;
                }
            });
            // Choices drawn by a bot's face, and a choice field's picks of several.
            let mut choice = None;
            objects(answer, &mut |fields| {
                if has(fields, "verified") && has(fields, "model") {
                    push(fields, optional("face", face.clone()));
                    push(fields, optional("modelProvider", model_provider.clone()));
                    choice.get_or_insert_with(|| Shape::Compound(Compound::Object(fields.clone())));
                }
            });
            let rest = choice.clone().map(|choice| -> Result<Shape, Box<dyn Error>> {
                let mut rest = shape(json!({"object": {"value": "string", "can?": {"object": {"why": "string"}}, "here?": "bool"}}))?;
                if let Shape::Compound(Compound::Object(fields)) = &mut rest {
                    fields.0.to_mut().push(Field { name: "choices".into(), optional: false, shape: Child::Owned(Box::new(Shape::Compound(Compound::List(Child::Owned(Box::new(choice)))))) });
                }
                Ok(rest)
            }).transpose()?;
            let many = choice.map(|choice| -> Result<Shape, Box<dyn Error>> {
                let mut many = shape(json!({"object": {"id": "string", "on": "string", "value": {"list": "string"}, "line?": "string", "all?": "bool"}}))?;
                if let Shape::Compound(Compound::Object(fields)) = &mut many {
                    fields.0.to_mut().push(Field { name: "choices".into(), optional: false, shape: Child::Owned(Box::new(Shape::Compound(Compound::List(Child::Owned(Box::new(choice)))))) });
                }
                Ok(many)
            }).transpose()?;
            let from = shape(json!({"object": {"title": "string", "line": "string"}}))?;
            objects(answer, &mut |fields| {
                // A form's field.
                if has(fields, "multi") && has(fields, "shows") && let Some(many) = &many {
                    push(fields, optional("many", many.clone()));
                    push(fields, optional("face", face.clone()));
                    found.1 += 1;
                }
                // A file field's words.
                if has(fields, "choose") && has(fields, "none") && !has(fields, "clear") {
                    push(fields, optional("replace", Shape::Primitive(super::shape::Primitive::String)));
                    push(fields, optional("drop", Shape::Primitive(super::shape::Primitive::String)));
                }
                // A form.
                if has(fields, "submit") && has(fields, "fields") {
                    push(fields, optional("line", Shape::Primitive(super::shape::Primitive::String)));
                    if let Some(rest) = &rest { push(fields, optional("rest", rest.clone())); }
                    push(fields, optional("accessTitle", Shape::Primitive(super::shape::Primitive::String)));
                    // (Sent, it closes: its row says how it goes.)
                    push(fields, optional("behind", Shape::Primitive(super::shape::Primitive::Bool)));
                    let mut from = from.clone();
                    if let Shape::Compound(Compound::Object(said)) = &mut from {
                        push(said, optional("face", face.clone()));
                    }
                    push(fields, optional("from", from));
                    found.2 += 1;
                }
                // A row, or a list's.
                if has(fields, "address") && has(fields, "revision") {
                    for (name, kind) in [("icon", "string"), ("aside", "string"), ("filter", "string"), ("count", "number"), ("folded", "bool")] {
                        if let Ok(kind) = shape(json!(kind)) {
                            push(fields, optional(name, kind));
                        }
                    }
                    push(fields, optional("face", face.clone()));
                    if let Ok(tags) = shape(json!({"list": "string"})) {
                        push(fields, optional("tags", tags));
                    }
                    if let Ok(filters) = shape(json!({"list": {"object": {"id": "string", "title": "string"}}})) {
                        push(fields, optional("filters", filters));
                    }
                    found.3 += 1;
                }
            });
            // A list's first steps: actions as they are now, menus and all.
            if let Some(actions) = objects_with_menu(answer) {
                walk(answer, &["emptyActions"], &mut |fields| {
                    if has(fields, "address") && has(fields, "revision") {
                        push(fields, optional("emptyActions", actions.clone()));
                    }
                });
            }
        }
    }
    if found.0 == 0 || found.1 == 0 || found.2 == 0 || found.3 == 0 {
        return Err("The settings page shape has changed".into());
    }
    Ok(())
}

/// A list of actions as they are now, menus and all.
fn objects_with_menu(answer: &mut Shape) -> Option<Shape> {
    let mut action = None;
    objects(answer, &mut |fields| {
        if has(fields, "copies") && has(fields, "menu") {
            action.get_or_insert_with(|| Shape::Compound(Compound::Object(fields.clone())));
        }
    });
    action.map(|action| Shape::Compound(Compound::List(Child::Owned(Box::new(action)))))
}
