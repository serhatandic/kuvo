//! Public Rooms examples go through the actual route table and wire codecs.
use kuvo_protocol::rooms::{
    ClientCommand, MailKind, RoomDetail, RoomId, RoomMail, RoomState, RoomTool, ToolOutcome,
};
use kuvo_protocol::route;
use serde_json::{Value, json};

#[test]
fn creating_with_only_a_leader_does_not_allow_a_claimed_role() {
    let create = route("POST", "kuvo/rooms").expect("Rooms create route");
    let shape = create.body.unwrap();
    let mut body: Value = serde_json::from_str(include_str!("rooms/create.json")).unwrap();
    kuvo_protocol::check_shape(shape, Some(&body)).unwrap();
    body["role"] = "leader".into();
    assert!(kuvo_protocol::check_shape(shape, Some(&body)).is_err());
}

#[test]
fn an_addressed_send_and_a_saved_proposal_use_the_same_bodies_over_peer_mail() {
    let writes: Vec<Value> = serde_json::from_str(include_str!("rooms/writes.json")).unwrap();
    for write in writes {
        let path = format!(
            "kuvo/rooms/room_search/{}",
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
fn a_saved_result_and_its_pending_note_survive_detail_and_event_decoding() {
    let bytes = include_bytes!("rooms/detail.json");
    for path in [
        "kuvo/rooms/room_search?host=keyA",
        "kuvo/rooms/room_search/events?host=keyA&after=2",
    ] {
        kuvo_protocol::check_answer("GET", path, 200, "application/json", bytes).unwrap();
    }
    let detail: RoomDetail = serde_json::from_slice(bytes).unwrap();
    assert_eq!(detail.summary.state, RoomState::Closed);
    let page = detail.page.unwrap();
    let result = detail.result.unwrap();
    assert_eq!(page.messages[0].result_id.as_ref(), Some(&result.id));
    assert_eq!(
        serde_json::to_value(result.note.unwrap().status).unwrap(),
        "pending"
    );
    assert!(detail.actions.start_work);
}

#[test]
fn only_the_bridge_can_supply_the_room_prompt_and_its_authority() {
    let tools: Vec<RoomTool> = serde_json::from_str(include_str!("rooms/tools.json")).unwrap();
    let public = tools
        .iter()
        .find(|tool| matches!(tool, RoomTool::RoomSay(_)))
        .unwrap();
    let request: RoomMail = serde_json::from_str(include_str!("rooms/peer.json")).unwrap();
    let MailKind::Action { call } = request.body else {
        panic!("expected action")
    };
    assert_eq!(&call.tool, public);
    let key = call.grant.unwrap();
    assert_eq!(key.member, call.member);
    assert_eq!(key.prompt, call.prompt);
    let answer: RoomMail = serde_json::from_str(include_str!("rooms/receipt.json")).unwrap();
    let MailKind::Receipt {
        request: id,
        receipt,
    } = answer.body
    else {
        panic!("expected receipt")
    };
    assert_eq!(id, request.delivery);
    assert_eq!(receipt.room, key.room);
    assert_eq!(receipt.operation, call.operation);
    assert_eq!(receipt.outcome, ToolOutcome::Said { sequence: 2 });
    for name in ["room_say", "room_pass"] {
        let mut args = if name == "room_say" {
            json!({"text":"hello"})
        } else {
            json!({})
        };
        args["grant"] = "g4".into();
        assert!(serde_json::from_value::<RoomTool>(json!({"name":name,"arguments":args})).is_err());
    }
}

#[test]
fn group_ids_and_paths_cannot_address_room_records() {
    for id in [
        "group_search",
        "peer",
        "room_",
        "room_../peer",
        "room_a\\b",
        "room_a/b",
    ] {
        assert!(serde_json::from_value::<RoomId>(json!(id)).is_err());
    }
}

#[test]
fn an_unknown_mail_version_cannot_deliver_a_recognized_action() {
    let mut request: Value = serde_json::from_str(include_str!("rooms/peer.json")).unwrap();
    request["kuvo"] = 2.into();
    assert!(serde_json::from_value::<RoomMail>(request).is_err());
}

#[test]
fn a_waiting_room_stays_with_its_leader_in_list_and_stream() {
    let mail: RoomMail = serde_json::from_str(include_str!("rooms/directory.json")).unwrap();
    let MailKind::Directory { list, candidates } = mail.body else {
        panic!("expected directory")
    };
    let summary = &list.rooms[0];
    assert_eq!(summary.state, RoomState::AwaitingPurpose);
    assert_eq!(summary.end, None);
    let pick = &candidates.candidates[0];
    assert!(pick.can_lead);
    assert_eq!(json!(pick.person.member), json!({"bot":summary.leader}));
    let rows = serde_json::to_vec(&list).unwrap();
    for path in ["kuvo/rooms", "kuvo/rooms/stream"] {
        kuvo_protocol::check_answer("GET", path, 200, "application/json", &rows).unwrap();
    }
    kuvo_protocol::check_answer(
        "GET",
        "kuvo/rooms/candidates",
        200,
        "application/json",
        &serde_json::to_vec(&candidates).unwrap(),
    )
    .unwrap();
}
