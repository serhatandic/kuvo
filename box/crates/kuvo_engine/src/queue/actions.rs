//! What a client offers on each waiting message, and over a paused queue, in the box's words
//! (#5616). Each is said for both of a conversation's states, `running` and `idle`: a client draws
//! the one its conversation is in, as the box says that (`running`), and decides nothing else.
//! Each state is `{line?, go?, menu?}`: a line of words, the main action and the rest.

use serde_json::{Value, json};

fn action(id: &str, title: &str, tooltip: Option<&str>) -> Value {
    let mut action = json!({ "id": id, "title": title });
    if let Some(tooltip) = tooltip {
        action["tooltip"] = json!(tooltip);
    }
    action
}

fn menu(yours: bool, steer: bool, now: Option<&str>) -> Vec<Value> {
    let mut menu = Vec::new();
    if steer {
        menu.push(action("steer", "Steer", None));
    }
    if let Some(title) = now {
        menu.push(action("now", title, None));
    }
    if yours {
        menu.push(action("edit", "Edit", None));
    }
    menu.push(action("remove", "Remove", None));
    menu
}

/// A waiting message's actions in each state, and where it's drawn (`shownIn`): over the composer,
/// or in the conversation, for the agent's next step. `steers`: its agent reads one at its next
/// step; others read it when they finish.
pub(crate) fn item(row: &mut Value, steers: bool) {
    let taken_mid_turn = steers;
    let on_box = row["on"] == "box";
    let queued = row["delivery"] != "steer";
    let held = row["held"] == true;
    let yours = row["from"].is_null();
    // Taken into the run for its next step (steered), in the agent's own line.
    let steered = !queued && !on_box;
    // (Where nothing is taken before the run ends, there's nothing to steer it into.)
    let steers = queued && !on_box && taken_mid_turn;
    let menu = |steer| menu(yours, steer, Some("Send Now"));
    // While the run goes on: Steer one that waits for it to end; one already for the agent's next
    // step, or held on the box, goes as Send Now sends it.
    let go = if steers {
        action("steer", "Steer", Some("Steer: the agent takes this at its next step, without waiting for the run to end"))
    } else {
        action("now", "Send Now", Some("Send Now: stops the agent's current step and gives it this"))
    };
    let mut running = json!({ "go": go, "menu": menu(steers) });
    if steered {
        running["line"] = json!(if taken_mid_turn { "At its next step" } else { "When it finishes" });
    }
    let idle = json!({ "go": action("now", "Send Now", Some("Send it now")), "menu": menu(false) });
    // (Said by what's offered, not as a field: an older box refuses a queue with one it doesn't know.)
    if row.as_object_mut().and_then(|row| row.remove("handedOver")) == Some(json!(true)) {
        // Its agent has it: nothing takes it back, and it's where it'll be read.
        running = json!({ "line": "At its next step", "menu": [] });
        row["actions"] = json!({ "running": running, "idle": { "menu": [] } });
        row["shownIn"] = json!("conversation");
        return;
    }
    row["actions"] = json!({ "running": running, "idle": idle });
    row["shownIn"] = json!(if !queued && !held { "conversation" } else { "composer" });
}

/// The shared view includes command actions. Strip them only from the
/// reply to a client that can't echo the offer (including beta.104).
pub(crate) fn for_client(mut queue: Value, stops: bool) -> Value {
    if !stops && let Some(items) = queue.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            let Some(actions) = item.get_mut("actions").and_then(Value::as_object_mut) else { continue };
            for offer in actions.values_mut() {
                if offer["go"]["stop"].is_string() {
                    offer.as_object_mut().unwrap().remove("go");
                    if let Some(menu) = offer["menu"].as_array_mut() {
                        menu.retain(|action| !action["stop"].is_string());
                    }
                }
            }
        }
    }
    queue
}

/// A previous turn still owns the conversation. There is no running turn
/// to steer into. Only offer to stop work the agent can already identify.
pub(super) fn waiting(row: &mut Value, line: &str, turn: &str, commands: &[String]) {
    let stop = match commands.len() {
        0 => None,
        1 => Some(("Stop and Send Now", "Stop this command and send your message")),
        _ => Some(("Stop Commands and Send Now", "Stop these commands and send your message")),
    };
    let menu = menu(row["from"].is_null(), false, stop.map(|(title, _)| title));
    let mut offer = json!({ "line": line, "menu": menu });
    if let Some((title, tip)) = stop {
        offer["go"] = action("now", title, Some(tip));
        // The two controls carry the same snapshot of public command IDs.
        // An old client or an ordinary retry sends no permission to stop.
        let ids = format!("{turn}:{}", commands.join(","));
        offer["go"]["stop"] = json!(ids);
        for action in offer["menu"].as_array_mut().unwrap() {
            if action["id"] == "now" {
                action["stop"] = json!(ids);
            }
        }
    }
    row["shownIn"] = json!("composer");
    row["actions"] = json!({ "idle": offer, "running": offer });
}

/// One that waits until there's a model to answer it goes by itself then, never before: it's in the
/// conversation as sent, with what it waits for (`line`) under it, to change or take back.
pub(super) fn for_a_model(row: &mut Value, line: Option<&str>) {
    let offer = json!({ "menu": menu(row["from"].is_null(), false, None) });
    row["shownIn"] = json!("conversation");
    row["actions"] = json!({ "running": offer, "idle": offer });
    if let Some(line) = line {
        row["deliveryLine"] = json!(line);
    }
}

/// What's offered on a message of yours on its way, before any list has it: what its row will offer
/// and where it'll be drawn, for a client to draw meanwhile. A client reads it beforehand
/// (`kuvo/info`'s `sendingOffer`), so nothing is asked as a message is sent.
pub fn sending_offer() -> Value {
    let mut row = json!({ "from": null, "on": "engine", "delivery": "queue", "held": false });
    item(&mut row, true);
    json!({ "actions": row["actions"], "shownIn": row["shownIn"] })
}

/// What a held queue says.
pub(crate) const PAUSED: &str = "Queue paused";

/// What's said over the queue in each state (`bar`): held after Stop, it says so where it says
/// nothing else (`line`), and offers Resume, while nothing runs. `unseen`: all it holds isn't listed
/// (what others told a bot). A client draws a queue with nothing listed only where that's said: as
/// its `line`, or at a usage limit, which has a line of its own, in the `bar`.
///
/// Where the agent takes nothing at its next step (`steers`), the running state's `menu` offers
/// `queue`: whatever is sent meanwhile waits for the run to end.
/// (Not a field of its own: an older box refuses a queue with one it doesn't know.)
pub(crate) fn bar(shown: &mut Value, unseen: bool, steers: bool) {
    if shown["needs"].is_object() {
        shown["bar"] = json!({ "running": {}, "idle": {} });
        return;
    }
    let mut idle = json!({});
    let unseen = unseen && shown["paused"] == true;
    if unseen && shown["line"].is_null() {
        shown["line"] = json!(PAUSED);
    } else if unseen {
        idle["line"] = json!(PAUSED);
    }
    // (Held at a usage limit, or waiting for you after one: what waits goes before the limit
    // resets, #5631.)
    let limited = shown["limit"].is_object() || shown["waitsForYou"].is_object();
    if shown["paused"] == true {
        if shown["line"].is_null() {
            idle["line"] = json!(PAUSED);
        }
        idle["go"] = if limited {
            action("resume", "Send All Now", Some("Send the waiting messages now, one after another"))
        } else {
            action("resume", "Resume", Some("Send the waiting messages, one after another"))
        };
    }
    let running = if steers { json!({}) } else {
        json!({ "menu": [action("queue", "Queue for After This Run", None)] })
    };
    shown["bar"] = json!({ "running": running, "idle": idle });
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    fn acted(row: Value) -> Value {
        let mut row = row;
        super::item(&mut row, true);
        row
    }
    fn ids(state: &Value) -> Vec<&str> {
        state["menu"].as_array().unwrap().iter().map(|action| action["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_stop_is_offered_only_when_the_agent_knows_which_commands_are_running() {
        let mut row = json!({ "from": null });
        super::waiting(&mut row, "Checking", "turn", &[]);
        for state in ["idle", "running"] {
            let offer = &row["actions"][state];
            assert_eq!(ids(offer), ["edit", "remove"]);
            assert!(offer.get("go").is_none());
        }
        super::waiting(&mut row, "Waiting for 2 commands", "turn", &["a".into(), "b".into()]);
        let offer = &row["actions"]["idle"];
        assert_eq!(offer["go"]["stop"], "turn:a,b");
        assert_eq!(offer["menu"][0]["stop"], "turn:a,b");
        assert!(offer["menu"][1].get("stop").is_none());
        assert_eq!(ids(offer), ["now", "edit", "remove"]);
        assert_eq!(offer["go"]["title"], "Stop Commands and Send Now");
        assert_eq!(offer["go"]["title"], offer["menu"][0]["title"]);
    }

    // Each waiting message says what's offered on it, in each state, in the box's words (#5616):
    // a client never picks Steer, Send Now or Send itself.
    #[test]
    fn a_waiting_message_offers_steer_while_the_run_goes_on_and_send_once_it_ends() {
        let row = acted(json!({ "id": "m1", "from": null, "on": "engine", "delivery": "queue", "held": false }));
        let actions = &row["actions"];
        assert_eq!((&actions["running"]["go"]["id"], &actions["running"]["go"]["title"]), (&json!("steer"), &json!("Steer")));
        assert_eq!(ids(&actions["running"]), ["steer", "now", "edit", "remove"]);
        assert!(actions["running"]["line"].is_null());
        assert_eq!((&actions["idle"]["go"]["id"], &actions["idle"]["go"]["title"]), (&json!("now"), &json!("Send Now")));
        assert_eq!(ids(&actions["idle"]), ["now", "edit", "remove"]);
        assert_eq!(row["shownIn"], "composer");
    }

    // An agent that takes nothing partway through its turn: no words promise its next step.
    #[test]
    fn an_agent_that_takes_nothing_meanwhile_reads_it_when_it_finishes() {
        for delivery in ["queue", "steer"] {
            let mut row = json!({ "id": "m1", "from": null, "on": "engine", "delivery": delivery, "held": false });
            super::item(&mut row, false);
            assert!(!row.to_string().contains("next step"), "{row}");
            assert_eq!((&row["actions"]["running"]["go"]["id"], ids(&row["actions"]["running"])), (&json!("now"), vec!["now", "edit", "remove"]));
            assert_eq!(row["actions"]["running"]["line"], if delivery == "steer" { json!("When it finishes") } else { Value::Null });
        }
        for steers in [true, false] {
            let mut shown = json!({ "paused": false });
            super::bar(&mut shown, false, steers);
            assert_eq!(shown["bar"]["running"]["menu"][0]["id"], if steers { Value::Null } else { json!("queue") });
        }
    }

    // On its way, a message is offered exactly what its row offers once it's listed: nothing
    // changes under the pointer as it arrives.
    #[test]
    fn a_message_on_its_way_offers_what_its_row_will() {
        let offer = super::sending_offer();
        let listed = acted(json!({ "id": "m1", "from": null, "on": "engine", "delivery": "queue", "held": false }));
        assert_eq!(offer, json!({ "actions": listed["actions"], "shownIn": listed["shownIn"] }));
        assert_eq!(offer["actions"]["running"]["go"]["title"], "Steer");
        assert_eq!(offer["shownIn"], "composer");
    }

    #[test]
    fn a_steered_message_is_for_the_next_step_and_one_on_the_box_goes_now() {
        let steered = acted(json!({ "id": "m1", "from": "Mira", "on": "engine", "delivery": "steer", "held": false }));
        assert_eq!(steered["actions"]["running"]["go"]["title"], "Send Now");
        assert_eq!(steered["actions"]["running"]["line"], "At its next step");
        // (Not yours: nothing to edit.)
        assert_eq!(ids(&steered["actions"]["running"]), ["now", "remove"]);
        assert_eq!(steered["shownIn"], "conversation");
        let on_box = acted(json!({ "id": "m2", "from": null, "on": "box", "delivery": "queue", "held": true }));
        assert_eq!(on_box["actions"]["running"]["go"]["id"], "now");
        assert!(on_box["actions"]["running"]["line"].is_null());
        assert_eq!(on_box["shownIn"], "composer");
    }

    // Once the agent has it, nothing is offered that can't be done any more.
    #[test]
    fn a_message_its_agent_has_waits_in_the_conversation_with_nothing_to_press() {
        for held in [false, true] {
            let row = acted(json!({ "id": "m1", "from": null, "on": "engine", "delivery": "steer", "held": held, "handedOver": true }));
            assert_eq!(row["shownIn"], "conversation");
            assert!(row.get("handedOver").is_none(), "an older box knows no such field");
            for state in ["running", "idle"] {
                assert!(row["actions"][state]["go"].is_null() && ids(&row["actions"][state]).is_empty(), "{state}: {row}");
            }
            assert_eq!(row["actions"]["running"]["line"], "At its next step");
        }
    }

    #[test]
    fn a_paused_queue_says_so_and_offers_resume_while_nothing_runs() {
        let mut paused = json!({ "paused": true, "held": [] });
        super::bar(&mut paused, false, true);
        assert_eq!(paused["bar"]["idle"]["line"], "Queue paused");
        assert_eq!(paused["bar"]["idle"]["go"]["id"], "resume");
        assert_eq!(paused["bar"]["running"], json!({}));
        // (Held at a limit, its line says why: no second line.)
        let mut limited = json!({ "paused": true, "held": [], "line": "Waiting for the limit." });
        super::bar(&mut limited, false, true);
        assert!(limited["bar"]["idle"]["line"].is_null());
        // (At a usage limit, all of them go now.)
        let mut held = json!({ "paused": true, "held": [], "line": "Waiting for the limit.", "limit": { "goesOn": "reset" } });
        super::bar(&mut held, false, true);
        assert_eq!((&held["bar"]["idle"]["go"]["id"], &held["bar"]["idle"]["go"]["title"]), (&json!("resume"), &json!("Send All Now")));
        let mut going = json!({ "paused": false, "held": [] });
        super::bar(&mut going, false, true);
        assert_eq!(going["bar"], json!({ "running": {}, "idle": {} }));
    }

    // What it holds isn't listed: it says so where a client that draws nothing for an empty queue
    // looks.
    #[test]
    fn a_queue_that_holds_only_whats_unseen_says_its_paused() {
        let limit = json!({ "goesOn": "reset" });
        for (held, line, over) in [
            (json!({ "paused": true, "items": [] }), "Queue paused", Value::Null),
            (json!({ "paused": true, "items": [], "line": "Waiting for the limit.", "limit": limit }), "Waiting for the limit.", json!("Queue paused")),
        ] {
            let mut shown = held;
            super::bar(&mut shown, true, true);
            assert_eq!((&shown["line"], &shown["bar"]["idle"]["line"], &shown["bar"]["idle"]["go"]["id"]), (&json!(line), &over, &json!("resume")));
        }
        let mut going = json!({ "paused": false, "items": [] });
        super::bar(&mut going, true, true);
        assert_eq!((&going["line"], &going["bar"]), (&Value::Null, &json!({ "running": {}, "idle": {} })));
    }
}
