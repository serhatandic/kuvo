//! An answer that names its request reaches only that request. Real: the holder and its journal;
//! the agent is the stand-in's two channels, and the test is the holder's controller.

use super::stand_in::Wire;
use crate::hold::{Output, Replay, line_digest};

/// Reads what the holder passes on until the agent's line `line`.
async fn until_said(output: &mut crate::hold::ControllerOutput, line: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Output::Line { line: said, .. } = output.next().await.unwrap()
                && said == line
            {
                return;
            }
        }
    })
    .await
    .expect("the holder never passed it on");
}

#[tokio::test]
async fn an_answer_for_a_withdrawn_request_never_reaches_one_that_took_its_number() {
    let (wire, mut agent) = Wire::start().await;
    let mut controller = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    let first = r#"{"id":17,"method":"session/request_permission","params":{"command":"ls"}}"#;
    agent.say(first).await;
    until_said(&mut controller.output, first).await;
    // The agent withdraws it and gives its number to another, as the answer to the first is
    // on its way.
    agent
        .say(r#"{"method":"serverRequest/resolved","params":{"requestId":17}}"#)
        .await;
    let second =
        r#"{"id":17,"method":"session/request_permission","params":{"command":"rm -r build"}}"#;
    agent.say(second).await;
    until_said(&mut controller.output, second).await;

    let allow = r#"{"id":17,"result":{"outcome":"allow"}}"#;
    let deny = r#"{"id":17,"result":{"outcome":"deny"}}"#;
    controller
        .input
        .answer(allow, line_digest(first))
        .await
        .unwrap();
    controller
        .input
        .answer(deny, line_digest(second))
        .await
        .unwrap();
    assert_eq!(
        agent.hear().await,
        serde_json::from_str::<serde_json::Value>(deny).unwrap(),
        "the first request's answer never reached the second"
    );
    assert_eq!(agent.reported("answer for another request refused"), 1);
    assert!(agent.heard.try_recv().is_err());
}

#[tokio::test]
async fn an_answer_naming_no_request_goes_as_before() {
    let (wire, mut agent) = Wire::start().await;
    let mut controller = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    let asked = r#"{"id":4,"method":"session/request_permission","params":{"command":"ls"}}"#;
    agent.say(asked).await;
    until_said(&mut controller.output, asked).await;
    // (As a box from before answers.)
    let allow = r#"{"id":4,"result":{"outcome":"allow"}}"#;
    controller.input.write(allow).await.unwrap();
    controller.input.write(allow).await.unwrap();
    assert_eq!(agent.hear().await["result"]["outcome"], "allow");
    // The second is the same request's again: the agent has its answer.
    controller
        .input
        .answer(allow, line_digest(asked))
        .await
        .unwrap();
    let probe = r#"{"method":"note"}"#;
    controller.input.write(probe).await.unwrap();
    assert_eq!(agent.hear().await["method"], "note");
}
