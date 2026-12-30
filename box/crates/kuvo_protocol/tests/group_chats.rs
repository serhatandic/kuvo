//! Public Group chats examples go through the actual route table and wire codecs.
use kuvo_protocol::group_chats::{
    ClientCommand, MailKind, GroupChatDetail, GroupChatId, GroupChatMail, GroupChatState, GroupChatTool, Settlement, ToolOutcome,
};
use kuvo_protocol::route;
use serde_json::{Value, json};

#[test]
fn a_parting_title_shortens_only_the_chat_name() {
    use kuvo_protocol::group_chats::PartingTitle;
    let names = PartingTitle::new(" 星 ", &"月".repeat(100)).unwrap();
    assert_eq!(names.member, "星");
    assert_eq!(names.chat, "月".repeat(76));
    assert!(PartingTitle::new("Star", "  ").is_none());
    assert!(PartingTitle::new(&"A".repeat(78), "Wide").is_none());
}

#[test]
fn creating_with_only_a_leader_does_not_allow_a_claimed_role() {
    let create = route("POST", "kuvo/group_chats").expect("GroupChats create route");
    let shape = create.body.unwrap();
    let mut body: Value = serde_json::from_str(include_str!("group_chats/create.json")).unwrap();
    kuvo_protocol::check_shape(shape, Some(&body)).unwrap();
    body["role"] = "leader".into();
    assert!(kuvo_protocol::check_shape(shape, Some(&body)).is_err());
}

#[test]
fn an_addressed_send_and_a_saved_proposal_use_the_same_bodies_over_peer_mail() {
    let writes: Vec<Value> = serde_json::from_str(include_str!("group_chats/writes.json")).unwrap();
    for write in writes {
        let path = format!(
            "kuvo/group_chats/group_chat_search/{}",
            write["action"].as_str().unwrap()
        );
        let spec = route("POST", &path).unwrap();
        kuvo_protocol::check_shape(spec.body.unwrap(), write.get("body")).unwrap();
        let typed: ClientCommand = serde_json::from_value(write.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), write);
        let mut forged = write;
        forged["body"]["grant"] = "g4".into();
        assert!(serde_json::from_value::<ClientCommand>(forged).is_err());
    }
}

#[test]
fn a_saved_result_survives_detail_and_event_decoding() {
    let bytes = include_bytes!("group_chats/detail.json");
    for path in [
        "kuvo/group_chats/group_chat_search?host=keyA",
        "kuvo/group_chats/group_chat_search/events?host=keyA&after=2",
    ] {
        kuvo_protocol::check_answer("GET", path, 200, "application/json", bytes).unwrap();
    }
    let detail: GroupChatDetail = serde_json::from_slice(bytes).unwrap();
    assert_eq!(detail.summary.state, GroupChatState::Resting);
    let page = detail.page.unwrap();
    let result = detail.result.unwrap();
    assert_eq!(page.messages[0].result_id.as_ref(), Some(&result.id));
    assert!(detail.actions.send);
    // What it asks the person comes in the shapes every conversation's asks have.
    let asks = serde_json::to_value(detail.asks.unwrap()).unwrap();
    assert_eq!(detail.summary.waits_for_you.unwrap().as_u64(), Some(2));
    assert_eq!(asks[0]["questions"][0]["options"][0]["description"], "Neon suggests it");
    assert_eq!(asks[1]["proposal"]["changes"][0]["title"], "Neon");
}

#[test]
fn only_the_bridge_can_supply_the_group_chat_prompt_and_its_authority() {
    let tools: Vec<GroupChatTool> = serde_json::from_str(include_str!("group_chats/tools.json")).unwrap();
    let public = tools
        .iter()
        .find(|tool| matches!(tool, GroupChatTool::GroupChatSay(_)))
        .unwrap();
    let request: GroupChatMail = serde_json::from_str(include_str!("group_chats/peer.json")).unwrap();
    let MailKind::Action { call } = request.body else {
        panic!("expected action")
    };
    assert_eq!(&call.tool, public);
    let key = call.grant.unwrap();
    assert_eq!(key.member, call.member);
    assert_eq!(key.prompt, call.prompt);
    let answer: GroupChatMail = serde_json::from_str(include_str!("group_chats/receipt.json")).unwrap();
    let MailKind::Receipt {
        request: id,
        receipt,
    } = answer.body
    else {
        panic!("expected receipt")
    };
    assert_eq!(id, request.delivery);
    assert_eq!(receipt.group_chat, key.group_chat);
    assert_eq!(receipt.operation, call.operation);
    assert_eq!(receipt.outcome, ToolOutcome::Said { sequence: 2 });
    for name in ["group_chat_say", "group_chat_pass"] {
        let mut args = if name == "group_chat_say" {
            json!({"text":"hello"})
        } else {
            json!({})
        };
        args["grant"] = "g4".into();
        assert!(serde_json::from_value::<GroupChatTool>(json!({"name":name,"arguments":args})).is_err());
    }
}

#[test]
fn group_ids_and_paths_cannot_address_group_chat_records() {
    for id in [
        "group_search",
        "peer",
        "group_chat_",
        "group_chat_../peer",
        "group_chat_a\\b",
        "group_chat_a/b",
    ] {
        assert!(serde_json::from_value::<GroupChatId>(json!(id)).is_err());
    }
}

#[test]
fn an_unknown_mail_version_cannot_deliver_a_recognized_action() {
    let mut request: Value = serde_json::from_str(include_str!("group_chats/peer.json")).unwrap();
    request["kuvo"] = 2.into();
    assert!(serde_json::from_value::<GroupChatMail>(request).is_err());
}

// The end of a turn goes to the chat's computer as before, and a few bytes more only where the turn
// was cut off. A computer before that reads the same end, without the word.
#[test]
fn only_the_end_of_a_turn_that_was_cut_off_says_so() {
    let key = json!({"groupChat":{"host":"A","id":"group_chat_test"},"revision":4,"grant":"g","member":{"session":"s"},"computer":"B","conversation":"s","prompt":"msg_1"});
    let before = json!({"kind":"settle","key":key,"outcome":"cancelled"});
    let end = |cut| MailKind::Settle { key: serde_json::from_value(key.clone()).unwrap(), outcome: Settlement::Cancelled, cut, unposted: None };
    assert_eq!(serde_json::to_value(end(false)).unwrap(), before);
    assert_eq!(serde_json::from_value::<MailKind>(before.clone()).unwrap(), end(false));
    let bytes = |mail| serde_json::to_vec(&mail).unwrap().len();
    assert_eq!(bytes(end(true)) - bytes(end(false)), r#","cut":true"#.len());
}

#[test]
fn a_waiting_group_chat_stays_with_its_leader_in_list_and_stream() {
    let mail: GroupChatMail = serde_json::from_str(include_str!("group_chats/directory.json")).unwrap();
    let MailKind::Directory { list, candidates } = mail.body else {
        panic!("expected directory")
    };
    let summary = &list.group_chats[0];
    assert_eq!(summary.state, GroupChatState::AwaitingPurpose);
    assert_eq!(summary.end, None);
    let pick = &candidates.candidates[0];
    assert!(pick.can_lead);
    assert_eq!(json!(pick.person.member), json!({"bot":summary.leader}));
    let rows = serde_json::to_vec(&list).unwrap();
    for path in ["kuvo/group_chats", "kuvo/group_chats/stream"] {
        kuvo_protocol::check_answer("GET", path, 200, "application/json", &rows).unwrap();
    }
    kuvo_protocol::check_answer(
        "GET",
        "kuvo/group_chats/candidates",
        200,
        "application/json",
        &serde_json::to_vec(&candidates).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_chat_in_a_list_is_marked_from_what_its_computer_last_said() {
    use kuvo_protocol::{bot_words::MarkKind, group_chats::GroupChatSummary};
    let directory: Value = serde_json::from_str(include_str!("group_chats/directory.json")).unwrap();
    let row = &directory["body"]["list"]["groupChats"][0];
    let mark = |state: &str, unread: bool, freshness: &str| {
        let mut row = row.clone();
        row["state"] = state.into();
        row["unread"] = unread.into();
        row["freshness"] = freshness.into();
        serde_json::from_value::<GroupChatSummary>(row).unwrap().mark().map(|mark| mark.kind)
    };
    assert_eq!(mark("awaitingPurpose", false, "fresh"), Some(MarkKind::NeedsYou));
    for state in ["planning", "discussing", "waitingForEvidence", "recording"] {
        assert_eq!(mark(state, true, "fresh"), Some(MarkKind::AtWork), "{state}");
        assert_eq!(mark(state, true, "stale"), Some(MarkKind::Offline), "{state}: its computer is away");
    }
    assert_eq!(mark("resting", true, "fresh"), Some(MarkKind::Unread));
    assert_eq!(mark("resting", true, "stale"), Some(MarkKind::Unread));
    assert_eq!(mark("resting", false, "fresh"), None);
}

#[test]
fn a_chat_says_what_goes_on_in_a_few_words() {
    use kuvo_protocol::group_chats::GroupChatSummary;
    let directory: Value = serde_json::from_str(include_str!("group_chats/directory.json")).unwrap();
    let row = &directory["body"]["list"]["groupChats"][0];
    let says = |changes: Value| {
        let mut row = row.clone();
        row.as_object_mut().unwrap().remove("end");
        for (field, value) in [("state", json!("resting")), ("status", json!("")), ("waitsForYou", json!(0)), ("activity", json!("You: Go on")), ("freshness", json!("fresh"))] {
            row[field] = value;
        }
        for (field, value) in changes.as_object().unwrap() { row[field] = value.clone(); }
        serde_json::from_value::<GroupChatSummary>(row).unwrap().goes_on().to_owned()
    };
    for (said, words) in [
        (json!({"state":"discussing","status":"Neon is answering…"}), "Neon is answering"),
        (json!({"state":"discussing","status":"Waiting for Neon on Atlas","waiting":true}), "Waiting for Neon on Atlas"),
        (json!({"state":"discussing","status":"Neon is answering…","waitsForYou":1}), "Needs your answer"),
        (json!({"end":"decided"}), "Decided"),
        (json!({"end":"decided","waitsForYou":2}), "Needs your answer"),
        (json!({"end":"open"}), "Still open"),
        (json!({"end":"stopped"}), "Stopped by you"),
        (json!({"attention":"Mira ended its turn without asking anyone."}), "Mira ended its turn without asking anyone."),
        // (At rest with no result: the last thing said there.)
        (json!({}), "You: Go on"),
        (json!({"state":"discussing","status":"Neon is answering…","freshness":"unavailable","notice":"Studio is offline."}), "Studio is offline."),
    ] {
        assert_eq!(says(said.clone()), words, "{said}");
    }
}
