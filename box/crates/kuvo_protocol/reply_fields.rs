//! Additive reply fields beyond the frozen route export.
//! Standby, project folders and activity folders are optional compatibility fields;
//! current Rust setup/list/activity projections do not normally emit them.

use super::{Answers, Child, Compound, Shape, shape};
use std::error::Error;

fn at<'a>(value: &'a mut Shape, path: &[&str]) -> Option<&'a mut Shape> {
    let Some((first, rest)) = path.split_first() else {
        return Some(value);
    };
    let child = match value {
        Shape::Compound(Compound::Object(fields)) => {
            &mut fields
                .0
                .to_mut()
                .iter_mut()
                .find(|field| field.name == *first)?
                .shape
        }
        Shape::Compound(Compound::List(child) | Compound::Map(child)) if *first == "*" => child,
        _ => return None,
    };
    let Child::Owned(child) = child else {
        return None;
    };
    at(child, rest)
}

fn add(
    value: &mut Shape,
    path: &[&str],
    name: &'static str,
    kind: &str,
) -> Result<(), Box<dyn Error>> {
    let Some(Shape::Compound(Compound::Object(fields))) = at(value, path) else {
        return Err(format!("The exported shape at {path:?} has changed").into());
    };
    assert!(!fields.0.iter().any(|field| field.name == name));
    fields.0.to_mut().push(shape::Field {
        name: name.into(),
        optional: true,
        shape: serde_json::from_str(kind)?,
    });
    Ok(())
}

/// A bot's ended session, as its conversation's Activity lists it (`kuvo/work?bot=`'s row).
const FINISHED: &str = r#"{"list":{"object":{"session":"string","title":"string","folder":"string","project?":"string","provider?":"string","startedBy":"string","depth":"number","model?":{"object":{"id":"string","providerID":"string","variant?":"string"}},"mode?":"string","state":{"oneOf":[{"literal":"finished"},{"literal":"failed"},{"literal":"stopped"}]},"started":"number","tokens":"number","cost?":"number"}}}"#;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in &mut answers.routes {
        let Some(answer) = route.answers.get_mut(&200) else {
            continue;
        };
        match route.route.as_str() {
            "GET kuvo/groups/:id" | "GET kuvo/groups/:id/events" => {
                add(answer, &[], "busy", r#""bool""#)?
            }
            "GET kuvo/settings/:section"
            | "GET kuvo/settings/:section/events"
            | "PATCH kuvo/settings/:section"
            | "POST kuvo/settings/:section/:row/:action" => {
                add(
                    answer,
                    &["groups", "*", "rows", "*", "choices", "*"],
                    "mark",
                    r#""string""#,
                )?;
                if let Some(conflict) = route.answers.get_mut(&409) {
                    if at(conflict, &["page"]).is_some() {
                        add(
                            conflict,
                            &["page", "groups", "*", "rows", "*", "choices", "*"],
                            "mark",
                            r#""string""#,
                        )?;
                    }
                }
            }
            "GET kuvo/setup" | "GET kuvo/setup/events" => {
                add(answer, &[], "standby", r#""string""#)?
            }
            "GET kuvo/sessions/list"
            | "GET kuvo/sessions/list/events"
            | "GET kuvo/setup/sessions/list/events" => {
                add(answer, &["projects", "*"], "folders", r#"{"list":"string"}"#)?;
                // A subagent's: at work by the box's one rule (#5606), said on every subagent row.
                add(answer, &["sessions", "*"], "atWork", r#""bool""#)?;
            }
            "GET kuvo/setup/sessions/events" => {
                add(answer, &["projects", "*", "facts"], "folders", r#"{"list":"string"}"#)?;
                add(answer, &["sessions", "*", "facts"], "atWork", r#""bool""#)?;
            }
            "GET kuvo/work" => {
                for rows in ["sessions", "lastSeenSessions"] {
                    add(answer, &["activity", rows, "*"], "folder", r#""string""#)?;
                }
            }
            "GET kuvo/work/background/:session" | "GET kuvo/work/background/:session/events" => {
                for rows in ["sessions", "lastSeenSessions"] {
                    add(answer, &["activity", rows, "*"], "folder", r#""string""#)?;
                }
                // Anything at work for it besides its own turn (#5606), and its bot's sessions
                // that ended, as `kuvo/work?bot=` lists them (#5196: Activity's one feed).
                add(answer, &[], "atWork", r#""bool""#)?;
                add(answer, &[], "finished", FINISHED)?;
            }
            "GET kuvo/sessions/:session/open" => add(answer, &[], "workingTitle", r#""string""#)?,
            "GET kuvo/sessions/:id/queue" | "GET kuvo/peer-session/:computer/:session/queue" => {
                add(answer, &[], "deliveryLine", r#""string""#)?
            }
            "POST kuvo/sessions/:id/queue/resume"
            | "POST kuvo/sessions/:id/queue/:item/now"
            | "POST kuvo/sessions/:id/queue/:item/steer"
            | "POST kuvo/sessions/:id/queue/reorder"
            | "POST kuvo/sessions/:id/stop"
            | "POST kuvo/sessions/:id/queue/hold"
            | "GET kuvo/sessions/:id/queue/:item/edit"
            | "POST kuvo/sessions/:id/queue/:item/edit"
            | "DELETE kuvo/sessions/:id/queue/:item" => {
                for status in [503, 504] {
                    if !route.answers.contains_key(&status) {
                        route.answers.insert(
                            status,
                            serde_json::from_str(r#"{"object":{"message":"string"}}"#)?,
                        );
                    }
                    let refusal = route.answers.get_mut(&status).unwrap();
                    add(refusal, &[], "busy", r#""bool""#)?;
                }
            }
            "DELETE kuvo/sessions/:id/delivery/:message"
            | "POST kuvo/sessions/:id/delivery/:message/now"
            | "POST kuvo/sessions/:id/delivery/:message/steer" => {
                let refusal = route
                    .answers
                    .get_mut(&409)
                    .ok_or("Missing delivery refusal")?;
                add(refusal, &[], "busy", r#""bool""#)?;
            }
            "PATCH kuvo/work-queue/items/:item" => {
                let Some(Shape::Compound(Compound::OneOf(variants))) = route.answers.get_mut(&409)
                else {
                    return Err("The exported work queue conflict shape has changed".into());
                };
                variants.to_mut().push(serde_json::from_str(
                    r#"{"label":"ChangedMeanwhile","shape":{"object":{"message":"string","reason":{"literal":"changed-meanwhile"}}}}"#,
                )?);
            }
            _ => {}
        }
    }
    Ok(())
}
