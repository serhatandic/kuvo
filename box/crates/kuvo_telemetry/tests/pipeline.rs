//! The sender end to end, against a capture server on this computer: the switch and opt-outs,
//! the failure queue, the sent log, nothing unlisted or private going out, and no cost at idle.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kuvo_telemetry::{
    Analytics, Config, OffTaken, SetupSwitch, Why,
    catalog::{self, *},
    classify,
    send::now_ms,
    store::{self, Outgoing},
    values::{Count, Frames, Model, Ms, Seconds, Tokens, Usd, Version},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// A server that keeps every batch it's sent and answers each with the next status given (202
/// once they run out), noting when each came.
#[derive(Clone, Default)]
struct Capture {
    batches: Arc<Mutex<Vec<(Instant, Value)>>>,
    answers: Arc<Mutex<VecDeque<u16>>>,
    /// While true, what's sent arrives and isn't answered.
    holding: tokio::sync::watch::Sender<bool>,
}

impl Capture {
    async fn start(answers: &[u16]) -> (Self, String) {
        let capture = Self::default();
        capture.answers.lock().unwrap().extend(answers);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
        let kept = capture.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut buffer = [0u8; 8192];
                    let body = loop {
                        let Ok(read) = stream.read(&mut buffer).await else { return };
                        if read == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length: usize = head
                                .lines()
                                .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap()))
                                .unwrap_or(0);
                            if body.len() >= length {
                                break body[..length].to_owned();
                            }
                        }
                    };
                    let status = kept.answers.lock().unwrap().pop_front().unwrap_or(202);
                    kept.batches.lock().unwrap().push((Instant::now(), serde_json::from_str(&body).unwrap()));
                    let _ = kept.holding.subscribe().wait_for(|holding| !holding).await;
                    let reply = format!("HTTP/1.1 {status} X\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}");
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        (capture, url)
    }

    fn events(&self) -> Vec<Value> {
        self.batches.lock().unwrap().iter().flat_map(|(_, batch)| batch["events"].as_array().unwrap().clone()).collect()
    }

    fn requests(&self) -> usize {
        self.batches.lock().unwrap().len()
    }
}

fn config(url: &str, batch_ms: u64) -> Config {
    let url = url.to_owned();
    Config::from_env("0.8.1", move |name| match name {
        "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
        "KUVO_TEST_ANALYTICS_BATCH_MS" => Some(batch_ms.to_string()),
        _ => None,
    })
}

/// A sender whose first-launch note was shown.
async fn noted(folder: std::path::PathBuf, config: Config) -> Analytics {
    let (analytics, _) = Analytics::start(folder, config);
    analytics.change(None, true).await.unwrap();
    analytics
}

async fn until(what: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < deadline, "timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn names(events: &[Value]) -> Vec<String> {
    events.iter().map(|event| event["name"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn on_by_default_with_every_common_property() {
    let home = tempfile::tempdir().unwrap();
    let (capture, url) = Capture::start(&[]).await;
    let analytics = noted(home.path().join("analytics"), config(&url, 0)).await;
    let status = analytics.status();
    assert!(status.enabled && status.noted && status.sending && status.why.is_none() && !status.setup_wide);
    let identity = status.identity.clone().unwrap();
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.flush().await;
    let events = capture.events();
    assert_eq!(names(&events), ["box_installed", "feature_used"]);
    for event in &events {
        let properties = event["properties"].as_object().unwrap();
        for common in catalog::COMMON {
            assert!(properties.contains_key(common.name), "{} lacks {}", event["name"], common.name);
        }
        assert_eq!(properties["surface"], "box");
        assert_eq!(properties["install_id"], json!(identity.install));
        assert_eq!(properties["setup_origin"], true);
        catalog::check(event["name"].as_str().unwrap(), properties).unwrap();
    }
    // What went is in the sent log.
    assert_eq!(analytics.store().sent(now_ms()).len(), 2);
}

#[tokio::test]
async fn the_country_follows_the_original_identity_across_a_join_and_reinstall() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (capture, url) = Capture::start(&[]).await;
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 600_000));
    analytics.change(None, true).await.unwrap();
    let original = analytics.status().identity.unwrap();
    let setup = |id: &str| SetupSwitch::Kept {
        enabled: true, noted: true, setup_id: id.into(), setup_since: None, revision: 1, taken: None, epoch: 2,
    };
    // The install event and this event wait in the same batch for different setups.
    let joined = "00112233445566778899aabbccddeeff";
    analytics.setup_switch(setup(joined)).await;
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.flush().await;
    let events = capture.events();
    assert_eq!(names(&events), ["box_installed", "feature_used"]);
    assert_eq!(events[0]["properties"]["setup_origin"], true);
    assert_eq!(events[1]["properties"]["setup_origin"], false);
    assert_eq!(events[1]["properties"]["setup_id"], joined);
    assert!(!events[1].to_string().contains(&original.setup));
    assert_eq!(serde_json::to_value(analytics.store().sent(now_ms())).unwrap(), json!(events));
    analytics.store().ended();
    drop(analytics);
    ended.wait().await;

    // An older queue has no flag. A reinstall that keeps the home can still prove
    // which setup began here, even for events queued under a different setup.
    let waiting = [&original.setup[..], joined].map(|id| {
        let mut event = events[0].clone();
        event["name"] = json!("agent_crashed");
        event["properties"]["version"] = json!("0.8.0");
        event["properties"]["setup_id"] = json!(id);
        event["properties"].as_object_mut().unwrap().remove("setup_origin");
        format!("{event}\n")
    });
    std::fs::write(folder.join("queue.jsonl"), waiting.concat()).unwrap();
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 600_000));
    analytics.setup_switch(setup(&original.setup)).await;
    analytics.flush().await;
    let sent = capture.events();
    assert_eq!(names(&sent[2..]), ["agent_crashed", "agent_crashed"]);
    assert_eq!(sent[2]["properties"]["setup_origin"], true);
    assert_eq!(sent[3]["properties"]["setup_origin"], false);
    analytics.store().ended();
    drop(analytics);
    ended.wait().await;

    // With the local identity gone, even the same hardware rejoining cannot claim it.
    std::fs::remove_file(folder.join("identity.json")).unwrap();
    let (analytics, _) = Analytics::start(folder, config(&url, 600_000));
    analytics.setup_switch(setup(&original.setup)).await;
    analytics.flush().await;
    let sent = capture.events();
    assert_eq!(names(&sent[4..]), ["box_installed"]);
    let installed = &sent.last().unwrap()["properties"];
    assert_ne!(installed["install_id"], original.install);
    assert_eq!(installed["setup_id"], original.setup);
    assert_eq!(installed["setup_origin"], false);
}

#[tokio::test]
async fn an_unconfirmed_member_never_offers_its_local_id_as_the_origin() {
    let home = tempfile::tempdir().unwrap();
    let (capture, url) = Capture::start(&[]).await;
    let (analytics, _) = Analytics::start(home.path().join("analytics"), config(&url, 600_000));
    analytics.setup_switch(SetupSwitch::Unconfirmed).await;
    analytics.change(None, true).await.unwrap();
    analytics.flush().await;
    assert_eq!(capture.events()[0]["properties"]["setup_origin"], false);
    analytics.change(Some(false), false).await.unwrap();
    analytics.flush().await;
    assert_eq!(capture.events()[1]["properties"]["setup_origin"], false);
}

#[test]
fn live_usage_needs_the_residents_decision_and_respects_opt_outs() {
    let local = |key: &str| (key == "KUVO_TEST_ANALYTICS_URL").then(|| "http://127.0.0.1:4567/capture".into());
    let config = |live| Config::for_resident("0.8.1", live, local);
    assert_eq!(config(false).endpoint.as_deref(), Ok("http://127.0.0.1:4567/capture"));
    assert_eq!(config(true).endpoint.as_deref(), Ok(kuvo_telemetry::send::ENDPOINT));
    for (name, reason) in [("CI", Why::Ci), ("DO_NOT_TRACK", Why::DoNotTrack)] {
        let opted_out = Config::for_resident("0.8.1", true, |key| (key == name).then(|| "1".into()));
        assert_eq!(opted_out.endpoint, Err(reason));
    }
}

#[tokio::test]
async fn an_unreadable_switch_and_the_opt_outs_send_nothing() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("switch.json"), b"{\"enabled\": \"yes\"}").unwrap();
    let (analytics, _) = Analytics::start(folder, config(&url, 0));
    let status = analytics.status();
    assert!(!status.enabled && !status.sending);
    assert_eq!(status.why, Some(Why::Unreadable));
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.flush().await;

    // The setup's value, unreadable, is off too.
    let home = tempfile::tempdir().unwrap();
    let (setup, _) = Analytics::start(home.path().join("analytics"), config(&url, 0));
    setup.setup_switch(SetupSwitch::Unreadable).await;
    setup.flush().await;
    assert!(!setup.status().sending);

    for (name, value, why) in [("DO_NOT_TRACK", "1", Why::DoNotTrack), ("CI", "true", Why::Ci)] {
        let url = url.clone();
        let config = Config::from_env("0.8.1", move |key| {
            (key == name).then(|| value.to_owned()).or_else(|| (key == "KUVO_TEST_ANALYTICS_URL").then(|| url.clone()))
        });
        assert_eq!(config.endpoint, Err(why));
        let home = tempfile::tempdir().unwrap();
        let (analytics, _) = Analytics::start(home.path().join("analytics"), config);
        assert_eq!(analytics.status().why, Some(why));
        analytics.flush().await;
    }
    // A development build sends only to a capture server on this computer.
    assert_eq!(Config::from_env("0.8.1", |_| None).endpoint, Err(Why::Development));
    let elsewhere = Config::from_env("0.8.1", |key| (key == "KUVO_TEST_ANALYTICS_URL").then(|| "http://example.com/x".into()));
    assert_eq!(elsewhere.endpoint, Err(Why::Development));
    assert_eq!(capture.requests(), 0);
}

#[tokio::test]
async fn turning_it_off_deletes_what_waits_and_only_says_that_it_was_turned_off() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let analytics = noted(folder.clone(), config(&url, 600_000)).await;
    analytics.record(SystemOperationFailed { operation: Some(Operation::SetupPublish), code: Some(Code::DiskFull) });
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.change(Some(false), false).await.unwrap();
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.flush().await;
    assert_eq!(names(&capture.events()), ["analytics_preference_changed"], "nothing recorded before the off goes");
    assert_eq!(capture.events()[0]["properties"]["enabled"], false);
    assert_eq!(capture.events()[0]["properties"]["setup_origin"], true);
    assert!(capture.events()[0]["properties"]["setup_id"].is_string());
    assert_eq!(analytics.store().sent(now_ms()).len(), 1, "the sent log has what went");
    assert!(!folder.join("queue.jsonl").exists());
    assert!(!analytics.status().sending);
    let switch: Value = serde_json::from_slice(&std::fs::read(folder.join("switch.json")).unwrap()).unwrap();
    assert_eq!((&switch["enabled"], &switch["noted"]), (&json!(false), &json!(true)), "{switch}");
    assert!(switch["pendingOff"]["id"].is_u64(), "kept as pending until a setup takes it: {switch}");
    // On again: sends that it's back on, and nothing from before.
    analytics.change(Some(true), false).await.unwrap();
    analytics.flush().await;
    assert_eq!(names(&capture.events()), ["analytics_preference_changed"; 2]);
    assert_eq!(capture.events()[1]["properties"]["enabled"], true);
}

/// Sharing turned off while a send is under way, here or by another computer: the batches after
/// the one already on its way never go.
#[tokio::test]
async fn an_off_during_a_send_stops_what_is_left_of_it() {
    let kept = |enabled: bool, revision: u64| SetupSwitch::Kept {
        enabled, noted: true, setup_id: "00112233445566778899aabbccddeeff".into(), setup_since: None, revision, taken: None, epoch: 1,
    };
    for here in [true, false] {
        let (capture, url) = Capture::start(&[]).await;
        let home = tempfile::tempdir().unwrap();
        let (analytics, _ended) = Analytics::start(home.path().join("analytics"), config(&url, 600_000));
        analytics.setup_switch(kept(true, 1)).await;
        analytics.flush().await;
        let before = capture.requests();
        capture.holding.send_replace(true);
        // (What waits on disk goes first, then what's in memory: two batches.)
        analytics.record(AgentCrashed { agent: Some(Agent::Codex) });
        analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
        let sending = tokio::spawn({ let analytics = analytics.clone(); async move { analytics.flush().await } });
        until(|| capture.requests() == before + 1).await;
        let off = tokio::spawn({
            let analytics = analytics.clone();
            let kept = kept(false, 2);
            async move {
                if here { analytics.change(Some(false), false).await.unwrap() } else { analytics.setup_switch(kept).await }
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        capture.holding.send_replace(false);
        sending.await.unwrap();
        off.await.unwrap();
        analytics.flush().await;
        assert!(!analytics.status().sending);
        let sent = names(&capture.events());
        assert!(!sent.iter().any(|name| name == "feature_used"), "off here: {here}: {sent:?}");
        // What had reached the server by then is in the log of what was sent.
        let logged = analytics.store().sent(now_ms());
        assert!(logged.iter().any(|event| event.name == "agent_crashed"), "off here: {here}");
        // Only the computer it was turned off on says so.
        assert_eq!(sent.iter().any(|name| name == "analytics_preference_changed"), here, "{sent:?}");
    }
}

#[tokio::test]
async fn failures_wait_on_disk_with_backoff_and_survive_a_restart() {
    let (down, url) = Capture::start(&[500; 20]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.change(None, true).await.unwrap();
    analytics.record(AgentCrashed { agent: Some(Agent::Codex) });
    until(|| down.requests() >= 3).await;
    let times: Vec<Instant> = down.batches.lock().unwrap().iter().map(|(at, _)| *at).collect();
    // 1 s, then 2 s apart.
    assert!(times[1] - times[0] >= Duration::from_millis(900), "{:?}", times[1] - times[0]);
    assert!(times[2] - times[1] >= Duration::from_millis(1900), "{:?}", times[2] - times[1]);
    drop(analytics);
    ended.wait().await;
    let kept = store::Store::new(folder.clone()).queue(now_ms());
    assert_eq!(kept.iter().filter(|event| event.name == "agent_crashed").count(), 1);
    assert!(kept.iter().all(|event| !event.properties.contains_key("setup_origin")), "0.8.0 must still read the queue");
    // The next run sends what waited; only a 200 or 202 counted as sent.
    let (up, url) = Capture::start(&[]).await;
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    until(|| up.events().iter().any(|e| e["name"] == "agent_crashed")).await;
    analytics.flush().await;
    assert!(store::Store::new(folder).queue(now_ms()).is_empty());
}

#[tokio::test]
async fn turning_sharing_off_clears_run_state_and_turning_it_on_marks_a_fresh_run() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, _ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.change(None, true).await.unwrap();
    assert!(folder.join("running").exists() && folder.join("daily.json").exists());
    analytics.store().keep_crash(&store::CrashMark {
        commit: Some("45240f21b".into()),
        phase: Some("turn".into()),
        uptime_s: Some(5),
    }).unwrap();
    std::fs::write(folder.join("daily.json"), br#"{"last":1}"#).unwrap();

    analytics.change(Some(false), false).await.unwrap();
    assert!(!folder.join("running").exists(), "off ends the run");
    assert!(!folder.join("crashed").exists(), "off clears the crash fallback");
    assert!(!folder.join("daily.json").exists(), "off clears the day's state");
    analytics.heartbeat(999);
    analytics.pause(Duration::from_secs(3));
    assert!(!folder.join("running").exists(), "a heartbeat while off writes nothing");

    analytics.change(Some(true), false).await.unwrap();
    assert!(folder.join("running").exists(), "turning on marks a fresh run");
    let running: Value = serde_json::from_slice(&std::fs::read(folder.join("running")).unwrap()).unwrap();
    assert_eq!(running["version"], "0.8.1");
    assert!(!folder.join("crashed").exists());
    analytics.flush().await;
    assert!(capture.events().iter().all(|event| event["name"] != "system_crashed" && event["name"] != "system_unclean_exit"));
}

#[tokio::test]
async fn a_persisted_crash_clears_its_fallback_mark_and_is_sent_once() {
    let (_down, url) = Capture::start(&[500; 20]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    store.set_local(None, true, None).unwrap();
    store.keep_crash(&store::CrashMark {
        commit: Some("45240f21b".into()),
        phase: Some("turn".into()),
        uptime_s: Some(12),
    }).unwrap();
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    until(|| !folder.join("crashed").exists()).await;
    assert!(store::Store::new(folder.clone()).queue(now_ms()).iter().any(|event| event.name == "system_crashed"), "the fallback mark goes once the crash is queued");
    drop(analytics);
    ended.wait().await;
    assert!(folder.join("running").exists(), "the first run stopped without ending cleanly");

    // The next run sends the queued crash once, with no second crash from the cleared mark.
    let (up, url) = Capture::start(&[]).await;
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    analytics.flush().await;
    let events = up.events();
    let crashes: Vec<_> = events.iter().filter(|event| event["name"] == "system_crashed").collect();
    assert_eq!(crashes.len(), 1, "{events:?}");
    assert_eq!(crashes[0]["properties"]["phase"], "turn");
    assert!(events.iter().any(|event| event["name"] == "system_unclean_exit"));
}

/// Recreate the files at the instant the queue is durable but the crash mark is still there.
#[tokio::test]
async fn a_crash_queued_before_interruption_is_reported_once() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    store.set_local(None, true, None).unwrap();
    let mark = store::CrashMark { commit: None, phase: Some("turn".into()), uptime_s: Some(12) };
    store.keep_crash(&mark).unwrap();
    let original = home.path().join("original");
    std::fs::hard_link(folder.join("crashed"), &original).unwrap();
    let (analytics, ended) = Analytics::start(folder.clone(), unreachable());
    analytics.setup_switch(SetupSwitch::Local).await;
    drop(analytics);
    ended.wait().await;
    assert_eq!(store.queue(now_ms()).iter().filter(|event| event.name == "system_crashed").count(), 1);
    std::fs::rename(original, folder.join("crashed")).unwrap();

    let (capture, url) = Capture::start(&[]).await;
    // The upgrade knows its own build commit even though the earlier crash did not.
    let mut upgraded = config(&url, 0);
    upgraded.commit = Some("45240f21b".into());
    let (analytics, _) = Analytics::start(folder.clone(), upgraded);
    analytics.setup_switch(SetupSwitch::Local).await;
    analytics.flush().await;
    assert_eq!(capture.events().iter().filter(|event| event["name"] == "system_crashed").count(), 1);
    assert!(!folder.join("crashed").exists());
}

#[tokio::test]
async fn update_steps_wait_on_disk_and_survive_a_restart() {
    let (_down, url) = Capture::start(&[500; 20]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.change(None, true).await.unwrap();
    analytics.record(UpdateStep {
        step: Some(UpdateStage::Prepared),
        code: None,
        from_version: Version::new("0.8.0"),
        to_version: Version::new("0.8.1"),
    });
    until(|| store::Store::new(folder.clone()).queue(now_ms()).iter().any(|event| event.name == "update_step")).await;
    drop(analytics);
    ended.wait().await;
    assert!(folder.join("queue.jsonl").exists(), "the update step waited on disk while offline");

    // The next run sends it once the server answers.
    let (up, url) = Capture::start(&[]).await;
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    until(|| up.events().iter().any(|event| event["name"] == "update_step")).await;
    analytics.flush().await;
    let event = up.events().into_iter().find(|event| event["name"] == "update_step").unwrap();
    assert_eq!(event["properties"]["step"], "prepared");
    assert_eq!(event["properties"]["from_version"], "0.8.0");
    assert_eq!(event["properties"]["to_version"], "0.8.1");
    assert!(store::Store::new(folder).queue(now_ms()).is_empty());
}

#[test]
fn the_queue_keeps_a_week_and_its_caps() {
    let now = now_ms();
    let event = |at: u64, size: usize| Outgoing {
        name: "system_stalled".into(),
        at,
        properties: serde_json::Map::from_iter([("pad".to_owned(), json!("x".repeat(size)))]),
    };
    let mut queue = vec![event(now - 8 * store::DAY_MS, 10), event(now - store::DAY_MS, 10)];
    store::trim_queue(&mut queue, now);
    assert_eq!(queue.len(), 1, "over a week old goes");
    let mut queue: Vec<_> = (0..1500).rev().map(|i| event(now - i, 10)).collect();
    store::trim_queue(&mut queue, now);
    assert_eq!(queue.len(), store::QUEUE_EVENTS);
    assert_eq!((queue[0].at, queue.last().unwrap().at), (now - 999, now), "the newest stay");
    let mut queue: Vec<_> = (0..100).rev().map(|i| event(now - i, 20_000)).collect();
    store::trim_queue(&mut queue, now);
    assert!(queue.iter().map(Outgoing::size).sum::<usize>() <= store::QUEUE_BYTES);
}

#[tokio::test]
async fn a_marker_in_anything_private_never_goes_out() {
    const MARKER: &str = "zq7marker";
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let analytics = noted(home.path().join("analytics"), config(&url, 0)).await;
    analytics.price_with(Arc::new(|model, _, _| (model == "claude-haiku-5-5").then(|| ("claude-haiku-5-5".into(), Some(0.01)))));
    // Words a person wrote reach the box's mapping functions: each gives back only a listed word.
    let error = format!("Error at /Users/{MARKER}/project/{MARKER}.rs: {MARKER} prompt failed with network");
    analytics.record(TurnFinished {
        agent: classify::agent("claude"),
        provider: Some(classify::provider(&format!("{MARKER}-provider"))),
        model: Some(Model::priced(&format!("{MARKER}-model"))),
        end: Some(TurnEnd::Failed),
        cause: Some(classify::cause("agent", None, &error)),
        ..Default::default()
    });
    analytics.record(ToolUsed { agent: Some(Agent::Claude), tool: Some(classify::tool(&format!("{MARKER}_tool"))), calls: Count::new(1) });
    analytics.record(ToolUsed { agent: Some(Agent::Claude), tool: Some(classify::tool(&format!("mcp__{MARKER}__run"))), calls: Count::new(1) });
    analytics.record(IntegrationStatus { name: Some(classify::integration(MARKER)), state: Some(IntegrationState::Failed), ..Default::default() });
    analytics.record(SystemUncleanExit { previous_version: Version::new(MARKER), previous_uptime_s: None });
    // From the app: an unlisted property or value is refused whole.
    let refused = analytics.record_app(vec![("notification_acted".into(), serde_json::Map::from_iter([("kind".to_owned(), json!(MARKER))]))]);
    assert!(refused.is_err());
    let refused = analytics.record_app(vec![("update_now_shown".into(), serde_json::Map::from_iter([("title".to_owned(), json!(MARKER))]))]);
    assert!(refused.is_err());
    assert!(analytics.record_app(vec![("turn_finished".into(), serde_json::Map::new())]).is_err(), "the app sends only its own");
    assert_eq!(analytics.record_app(vec![("update_now_shown".into(), serde_json::Map::new())]), Ok(1));
    analytics.flush().await;
    let sent = serde_json::to_string(&capture.events()).unwrap();
    let logged = std::fs::read_to_string(analytics.store().log_path()).unwrap();
    for text in [&sent, &logged] {
        assert!(!text.contains(MARKER), "{text}");
    }
    let events = capture.events();
    let turn = events.iter().find(|e| e["name"] == "turn_finished").unwrap();
    assert_eq!(turn["properties"]["provider"], "custom");
    assert_eq!(turn["properties"]["model"], "other");
    assert_eq!(turn["properties"]["cause"], "network");
    assert!(events.iter().any(|e| e["name"] == "update_now_shown" && e["properties"]["surface"] == "desktop"));
}

#[tokio::test]
async fn a_turn_is_priced_by_the_box_and_named_only_from_its_price_list() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let analytics = noted(home.path().join("analytics"), config(&url, 0)).await;
    analytics.price_with(Arc::new(|model, _, [input, _, _, output]| {
        (model == "claude-haiku-5-5").then(|| ("claude-haiku-5-5".into(), Some((input + output) as f64 / 1_000_000.0)))
    }));
    analytics.record(TurnFinished {
        agent: Some(Agent::Claude),
        provider: Some(Provider::Anthropic),
        model: Some(Model::priced("Claude-Haiku-5-5")),
        started_by: Some(StartedBy::User),
        end: Some(TurnEnd::Completed),
        duration_ms: Ms::new(4200),
        tokens_input: Tokens::new(1_000_000),
        tokens_output: Tokens::new(500_000),
        cost_usd: Usd::new(99.0),
        ..Default::default()
    });
    analytics.flush().await;
    let turn = capture.events().into_iter().find(|e| e["name"] == "turn_finished").unwrap();
    assert_eq!(turn["properties"]["model"], "claude-haiku-5-5");
    assert_eq!(turn["properties"]["cost_usd"], 1.5);
    assert!(turn["properties"].get("tokens_cached").is_none(), "unknown is left out");
}

/// One event for each dashboard, through the real sender to the capture server.
#[tokio::test]
async fn an_event_for_each_dashboard_arrives_checked() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let analytics = noted(home.path().join("analytics"), config(&url, 0)).await;
    let events: Vec<Event> = vec![
        TurnFinished { agent: Some(Agent::OpenCode), end: Some(TurnEnd::Completed), started_by: Some(StartedBy::User), ..Default::default() }.into(),
        UpdateStep { step: Some(UpdateStage::Failed), code: Some(UpdateCode::Network), from_version: Version::new("0.8.0"), to_version: Version::new("0.8.1") }.into(),
        SystemCrashed { commit: None, phase: Some(CrashPhase::Turn), uptime_s: Seconds::new(75) }.into(),
        SystemUncleanExit { previous_version: Version::new("0.8.0"), previous_uptime_s: Seconds::new(30) }.into(),
        SystemStalled { duration_ms: Ms::new(2000), frames: Frames::new("kuvo_server::dispatch::dispatch_scoped"), area: Some(StallArea::Server) }.into(),
        AgentSignIn { agent: Some(Agent::Antigravity), step: Some(SignInStep::Succeeded), method: Some(SignInMethod::Browser), plan: Some(Plan::Subscription) }.into(),
        ProviderChanged { provider: Some(Provider::Xai), change: Some(ProviderChange::Connected) }.into(),
        DailyInventory { computers: Count::new(3), ..Default::default() }.into(),
        ComputerConnected { connect_ms: Ms::new(900) }.into(),
        ComputerDisconnected { reason: Some(DisconnectReason::Network), connected_s: Seconds::new(120) }.into(),
        SetupCurrent { spread_ms: Ms::new(60_000), computers: Count::new(3) }.into(),
        FeatureUsed { feature: Some(Feature::WorktreeCreated) }.into(),
        RoutineFinished { kind: Some(RoutineKind::Watch), status: Some(RoutineStatus::Completed), duration_ms: Ms::new(10) }.into(),
        BoxStarted { start_ms: Ms::new(300), ..Default::default() }.into(),
        ToolUsed { agent: Some(Agent::Cursor), tool: Some(ToolKind::Shell), calls: Count::new(2) }.into(),
        AskFinished { agent: Some(Agent::Antigravity), kind: Some(AskKind::Question), outcome: Some(AskOutcome::Answered), wait_ms: Ms::new(5) }.into(),
    ];
    let wanted: Vec<&str> = events.iter().map(Event::name).collect();
    for event in events {
        analytics.record(event);
    }
    let app = |name: &str, properties: Value| {
        let map: serde_json::Map<String, Value> = properties.as_object().expect("object").clone();
        (name.to_owned(), map)
    };
    analytics
        .record_app(vec![
            app("notification_sent", json!({"kind": "turn_done", "result": "shown", "permission": "allowed", "foreground": false})),
            app("app_started", json!({"window_ms": 5, "opened_area": "sessions"})),
        ])
        .unwrap();
    analytics.flush().await;
    let sent = capture.events();
    for name in wanted.into_iter().chain(["notification_sent", "app_started"]) {
        let event = sent.iter().find(|e| e["name"] == name).unwrap_or_else(|| panic!("{name} wasn't sent"));
        catalog::check(name, event["properties"].as_object().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn crash_and_unclean_context_survives_a_restart_and_reports_uptime() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    store.set_local(None, true, None).unwrap();
    store.began("0.8.0", 77).unwrap();
    store.keep_crash(&store::CrashMark {
        commit: Some("45240f21b".into()),
        phase: Some("turn".into()),
        uptime_s: Some(12),
    }).unwrap();
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    analytics.flush().await;
    let events = capture.events();
    let crash = events.iter().find(|event| event["name"] == "system_crashed").expect("system_crashed");
    assert_eq!(crash["properties"]["commit"], "45240f21b");
    assert_eq!(crash["properties"]["phase"], "turn");
    assert_eq!(crash["properties"]["uptime_s"], 12);
    let unclean = events.iter().find(|event| event["name"] == "system_unclean_exit").expect("system_unclean_exit");
    assert_eq!(unclean["properties"]["previous_version"], "0.8.0");
    assert_eq!(unclean["properties"]["previous_uptime_s"], 77);
    assert!(!folder.join("crashed").exists(), "the crash marker is sent once");
    analytics.heartbeat(90);
    let running: Value = serde_json::from_slice(&std::fs::read(folder.join("running")).unwrap()).unwrap();
    assert_eq!(running["uptime_s"], 90);
}

/// An idle computer with analytics on makes no requests and its sender doesn't wake.
#[tokio::test(start_paused = true)]
async fn an_idle_sender_makes_no_requests_and_takes_no_wakeups() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    // An existing install: nothing waits to be sent.
    store::Store::new(folder.clone()).identity().unwrap();
    store::Store::new(folder.clone()).set_local(None, true, None).unwrap();
    let (capture, url) = Capture::start(&[]).await;
    let (analytics, _) = Analytics::start(folder, config(&url, 180_000));
    analytics.setup_switch(SetupSwitch::Local).await;
    analytics.flush().await;
    assert!(analytics.status().sending);
    let woke = analytics.wakes();
    tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
    assert_eq!(capture.requests(), 0);
    assert_eq!(analytics.wakes(), woke, "the sender slept through six idle hours");
}

#[tokio::test]
async fn nothing_is_recorded_or_written_before_the_first_launch_note() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    let status = analytics.status();
    assert!(status.enabled && !status.noted && !status.sending && status.identity.is_none());
    assert_eq!(status.why, Some(Why::NotShown));
    analytics.record(AgentCrashed { agent: Some(Agent::Codex) });
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    assert_eq!(analytics.record_app(vec![("update_now_shown".into(), serde_json::Map::new())]), Ok(1));
    analytics.flush().await;
    // The setup's value, the note not shown yet, holds it too.
    let setup_id = "00112233445566778899aabbccddeeff".to_owned();
    analytics.setup_switch(SetupSwitch::Kept { enabled: true, noted: false, setup_id: setup_id.clone(), setup_since: None, revision: 1, taken: None, epoch: 1 }).await;
    analytics.flush().await;
    assert_eq!(capture.requests(), 0);
    assert!(!folder.exists(), "nothing written: no IDs, queue, log or markers");
    // Shown on another of the setup's computers: this one starts.
    analytics.setup_switch(SetupSwitch::Kept { enabled: true, noted: true, setup_id: setup_id.clone(), setup_since: None, revision: 1, taken: None, epoch: 1 }).await;
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.flush().await;
    let events = capture.events();
    assert_eq!(names(&events), ["box_installed", "feature_used"], "what came before the note is gone");
    assert!(events.iter().all(|event| event["properties"]["setup_id"] == json!(setup_id)));
    assert!(events.iter().all(|event| event["properties"]["setup_origin"] == false));
    assert!(folder.join("identity.json").exists() && folder.join("sent.log").exists());
}

/// #5603: turned off here while the main computer can't hear it, the "off" stays pending and holds
/// against the setup's value, however new, until the main computer says which change took it and
/// the value here has that change: across a restart, and when the note's Keep On reaches the
/// setup. Then the setup's value holds again, and an "on" after it works.
#[tokio::test]
async fn an_off_here_holds_until_the_setups_value_here_has_taken_it() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let setup_id = "00112233445566778899aabbccddeeff".to_owned();
    let kept = |enabled: bool, revision: u64| SetupSwitch::Kept { enabled, noted: true, setup_id: setup_id.clone(), setup_since: None, revision, taken: None, epoch: 1 };
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(kept(true, 3)).await;
    analytics.flush().await;
    assert!(analytics.status().sending);
    analytics.change(Some(false), false).await.unwrap();
    // The main computer couldn't take it: the setup's value as it was comes again.
    analytics.setup_switch(kept(true, 3)).await;
    analytics.flush().await;
    let status = analytics.status();
    let pending = status.pending_off.clone().expect("the off is pending");
    assert_eq!(pending.taken, None);
    assert!(!status.enabled && !status.sending, "{status:?}");
    let before = capture.requests();
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.record_app(vec![("update_now_shown".into(), serde_json::Map::new())]).unwrap();
    analytics.flush().await;
    // Keep On answered on another computer, or any newer value before the main computer took the
    // off: still off here (no clock is compared).
    for revision in [4, 1_000] {
        analytics.setup_switch(kept(true, revision)).await;
        analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
        analytics.flush().await;
        assert!(!analytics.status().sending, "the setup's value {revision}");
    }
    drop(analytics);
    ended.wait().await;

    // After a restart it still holds, before and after the setup's value reaches it.
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    assert_eq!(analytics.status().pending_off, Some(pending.clone()));
    analytics.setup_switch(kept(true, 4)).await;
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.flush().await;
    assert!(!analytics.status().sending);
    // The main computer took another off (an earlier one of this computer's): not this one.
    let change = |revision| OffTaken { setup_id: setup_id.clone(), revision, at: None, epoch: None };
    analytics.taken(pending.id + 1, change(5)).await;
    analytics.flush().await;
    assert_eq!(analytics.status().pending_off, Some(pending.clone()));
    // It took this one, in change 5: off here until the value here is that change.
    analytics.taken(pending.id, change(5)).await;
    analytics.flush().await;
    assert_eq!(analytics.status().pending_off.and_then(|pending| pending.taken), Some(change(5)));
    analytics.setup_switch(kept(true, 4)).await;
    analytics.flush().await;
    assert!(!analytics.status().sending);
    // Another setup's value (this computer moved to another setup), however new: still off here,
    // and passed on again, to that setup.
    let elsewhere = SetupSwitch::Kept { enabled: true, noted: true, setup_id: "ffeeddccbbaa99887766554433221100".into(), setup_since: None, revision: 9, taken: None, epoch: 1 };
    analytics.setup_switch(elsewhere).await;
    analytics.flush().await;
    assert!(!analytics.status().sending);
    assert_eq!(analytics.status().pending_off.map(|pending| pending.taken), Some(None), "to be passed on again");
    analytics.setup_switch(kept(true, 4)).await;
    analytics.taken(pending.id, change(5)).await;
    analytics.flush().await;
    assert_eq!(capture.requests(), before, "nothing went while the off was pending");

    // The setup's value has it: off everywhere, and no longer pending.
    analytics.setup_switch(kept(false, 5)).await;
    analytics.flush().await;
    assert_eq!(analytics.status().pending_off, None);
    let switch: Value = serde_json::from_slice(&std::fs::read(folder.join("switch.json")).unwrap()).unwrap();
    assert!(switch.get("pendingOff").is_none(), "{switch}");
    // An "on" after it, from another computer: this one sends again.
    analytics.setup_switch(kept(true, 6)).await;
    analytics.flush().await;
    assert!(analytics.status().sending);
    // An older value, read before and passed on late: an older "on" never replaces a newer value;
    // an older "off" stops it all the same.
    analytics.setup_switch(kept(false, 7)).await;
    analytics.setup_switch(kept(true, 6)).await;
    analytics.flush().await;
    assert!(!analytics.status().sending, "an older on replaced a newer off");
    analytics.setup_switch(kept(true, 8)).await;
    analytics.setup_switch(kept(false, 7)).await;
    analytics.flush().await;
    assert!(!analytics.status().sending);
}

/// This computer's own switch unreadable: off, whatever the setup's value says (#5603: it may have
/// held an "off" not yet taken).
#[tokio::test]
async fn an_unreadable_switch_here_is_off_against_the_setups_on() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("switch.json"), b"{\"enabled\": false, \"pendingOff\": \"later\"}").unwrap();
    let (analytics, _) = Analytics::start(folder, config(&url, 0));
    analytics.setup_switch(SetupSwitch::Kept { enabled: true, noted: true, setup_id: "00112233445566778899aabbccddeeff".into(), setup_since: None, revision: 3, taken: None, epoch: 1 }).await;
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    analytics.flush().await;
    assert!(!analytics.status().sending);
    assert_eq!(capture.requests(), 0);
}

/// Turned off where its switch can't be written: off all the same, and pending (#5603).
#[cfg(unix)]
#[tokio::test]
async fn an_off_that_cant_be_written_still_holds() {
    use std::os::unix::fs::PermissionsExt;
    let (_capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let analytics = noted(folder.clone(), config(&url, 0)).await;
    assert!(analytics.status().sending);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let changed = analytics.change(Some(false), false).await;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(changed.is_err(), "it says it couldn't be written");
    let status = analytics.status();
    assert!(!status.enabled && !status.sending && status.pending_off.is_some(), "{status:?}");
}

#[test]
fn a_pending_off_holds_until_the_setups_value_has_the_change_that_took_it() {
    use kuvo_telemetry::{OffTaken, PendingOff, pending_off_stands};
    let id = || "00112233445566778899aabbccddeeff".to_owned();
    let kept = |enabled, revision| SetupSwitch::Kept { enabled, noted: true, setup_id: id(), setup_since: None, revision, taken: None, epoch: 1 };
    let waiting = PendingOff { id: 7, taken: None };
    for setup in [SetupSwitch::Local, SetupSwitch::Unreadable, kept(true, 9), kept(false, 9), kept(true, u64::MAX)] {
        assert!(pending_off_stands(&waiting, &setup), "not taken yet: {setup:?}");
    }
    let taken = PendingOff { id: 7, taken: Some(OffTaken { setup_id: id(), revision: 5, at: None, epoch: None }) };
    assert!(pending_off_stands(&taken, &SetupSwitch::Local));
    assert!(pending_off_stands(&taken, &SetupSwitch::Unreadable));
    assert!(pending_off_stands(&taken, &kept(true, 4)), "the value here is older than the change");
    assert!(!pending_off_stands(&taken, &kept(false, 5)), "the value here has it");
    assert!(!pending_off_stands(&taken, &kept(true, 6)), "an on after it");
    // A main computer that keeps each computer's last choice: the value has this very one, or not.
    let has = |revision, here| SetupSwitch::Kept { enabled: true, noted: true, setup_id: id(), setup_since: None, revision, taken: Some(here), epoch: 2 };
    let numbered = PendingOff { id: 7, taken: Some(OffTaken { setup_id: id(), revision: 5, at: Some(70), epoch: Some(1) }) };
    assert!(pending_off_stands(&numbered, &has(9, 60)), "another main computer's changes, never this one");
    assert!(!pending_off_stands(&numbered, &has(6, 70)), "an on after it");
    assert!(!pending_off_stands(&numbered, &kept(true, 6)), "an older main computer kept the value since");
    let other = SetupSwitch::Kept { enabled: true, noted: true, setup_id: "f".repeat(32), setup_since: None, revision: 99, taken: None, epoch: 1 };
    assert!(pending_off_stands(&taken, &other), "another setup's value");
}

#[tokio::test]
async fn daily_summary_sends_setup_weeks_from_setup_date_and_omits_when_unknown() {
    let now = kuvo_telemetry::send::now_ms();
    let days_ago = |days: u64| store::utc_day_from_ms(now - days * store::DAY_MS);
    let make_due = |folder: &std::path::Path| {
        std::fs::create_dir_all(folder).unwrap();
        // Move the clock without losing the switch revision recorded with the day.
        let mut due = store::Store::new(folder.to_path_buf()).daily();
        due.last = now.saturating_sub(store::DAY_MS + 1_000);
        std::fs::write(folder.join("daily.json"), serde_json::to_vec(&due).unwrap()).unwrap();
    };
    async fn wait_daily(analytics: &Analytics, capture: &Capture) -> Vec<Value> {
        analytics.sending_starts().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            analytics.flush().await;
            let events = capture.events();
            if events.iter().any(|e| e["name"] == "daily_summary") {
                return events;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for daily_summary");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    // 1. Setup from before setup_since existed (no date yet): omits setup_weeks, never sends 0.
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    make_due(&folder);
    analytics.setup_switch(SetupSwitch::Kept {
        enabled: true,
        noted: true,
        setup_id: "00112233445566778899aabbccddeeff".into(),
        setup_since: None,
        revision: 1,
        taken: None,
        epoch: 1,
    }).await;
    let events = wait_daily(&analytics, &capture).await;
    let summary = events.iter().find(|e| e["name"] == "daily_summary").expect("daily_summary");
    assert!(summary["properties"].get("setup_weeks").is_none(), "missing date must omit setup_weeks: {summary}");
    assert!(events.iter().filter(|e| e["name"] != "daily_summary").all(|e| e["properties"].get("setup_weeks").is_none()));
    drop(analytics);
    ended.wait().await;

    // 2. Setup with a date 28 days ago -> setup_weeks == 4 on daily_summary (and nowhere else).
    let (capture, url) = Capture::start(&[]).await;
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    make_due(&folder);
    analytics.setup_switch(SetupSwitch::Kept {
        enabled: true,
        noted: true,
        setup_id: "00112233445566778899aabbccddeeff".into(),
        setup_since: Some(days_ago(28)),
        revision: 1,
        taken: None,
        epoch: 1,
    }).await;
    analytics.record(FeatureUsed { feature: Some(Feature::AskAside) });
    let events = wait_daily(&analytics, &capture).await;
    let summary = events.iter().find(|e| e["name"] == "daily_summary").expect("daily_summary");
    assert_eq!(summary["properties"]["setup_weeks"], 4);
    assert!(events.iter().filter(|e| e["name"] != "daily_summary").all(|e| e["properties"].get("setup_weeks").is_none()));
    drop(analytics);
    ended.wait().await;

    // 3. Joining another setup (14 days old): the joined setup's date holds (setup_weeks == 2).
    let (capture, url) = Capture::start(&[]).await;
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    make_due(&folder);
    analytics.setup_switch(SetupSwitch::Kept {
        enabled: true,
        noted: true,
        setup_id: "ffeeddccbbaa99887766554433221100".into(),
        setup_since: Some(days_ago(14)),
        revision: 2,
        taken: None,
        epoch: 1,
    }).await;
    let events = wait_daily(&analytics, &capture).await;
    let summary = events.iter().find(|e| e["name"] == "daily_summary").expect("daily_summary");
    assert_eq!(summary["properties"]["setup_id"], "ffeeddccbbaa99887766554433221100");
    assert_eq!(summary["properties"]["setup_weeks"], 2);
    drop(analytics);
    ended.wait().await;

    // 4. Standalone computer (not in a setup) uses its own identity.json creation date (today -> 0).
    let (capture, url) = Capture::start(&[]).await;
    let solo = tempfile::tempdir().unwrap();
    let solo_folder = solo.path().join("analytics");
    let (analytics, _) = Analytics::start(solo_folder.clone(), config(&url, 0));
    make_due(&solo_folder);
    analytics.change(None, true).await.unwrap();
    let events = wait_daily(&analytics, &capture).await;
    let summary = events.iter().find(|e| e["name"] == "daily_summary").expect("daily_summary");
    assert_eq!(summary["properties"]["setup_weeks"], 0);
}

/// Earlier versions sent each site the browser opened as an event with its domain. One they
/// left waiting never goes, and what waited beside it still does.
#[tokio::test]
async fn an_event_left_waiting_with_a_sites_domain_is_dropped() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let (analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.change(None, true).await.unwrap();
    drop(analytics);
    ended.wait().await;
    let waiting = [
        json!({"name": "site_visited", "at": now_ms(), "properties": {"surface": "box", "domain": "example.com"}}),
        json!({"name": "agent_crashed", "at": now_ms(), "properties": {"surface": "box", "agent": "claude"}}),
    ];
    std::fs::write(folder.join("queue.jsonl"), waiting.map(|event| format!("{event}\n")).concat()).unwrap();

    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.setup_switch(SetupSwitch::Local).await;
    analytics.flush().await;
    let sent = capture.events();
    assert!(sent.iter().any(|event| event["name"] == "agent_crashed"), "{sent:?}");
    assert!(sent.iter().filter(|event| event["name"] == "agent_crashed").all(|event| event["properties"]["setup_origin"] == false));
    let logged = std::fs::read_to_string(analytics.store().log_path()).unwrap();
    for text in [serde_json::to_string(&sent).unwrap(), logged] {
        assert!(!text.contains("site_visited") && !text.contains("example.com"), "{text}");
    }
}

/// A sender whose endpoint never answers: nothing goes out, and nothing waits on the network.
fn unreachable() -> Config {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/analytics/v1/batch", closed.local_addr().unwrap().port());
    drop(closed);
    config(&url, 600_000)
}

fn files_in(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// With sharing off nothing is recorded or written, and no timer wakes the sender: not the
/// day's summary, not a heartbeat, over days.
#[tokio::test(start_paused = true)]
async fn off_writes_nothing_and_runs_no_timer() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let analytics = noted(folder.clone(), unreachable()).await;
    analytics.heartbeat(30);
    analytics.record(AgentCrashed { agent: Some(Agent::Codex) });
    analytics.flush().await;
    assert!(folder.join("running").exists() && folder.join("daily.json").exists());

    analytics.change(Some(false), false).await.unwrap();
    // What stays: the computer's random IDs and its switch, which holds the "off".
    let left = files_in(&folder);
    assert_eq!(left, ["identity.json", "switch.json"], "off clears everything pending");
    analytics.flush().await;
    let woke = analytics.wakes();
    tokio::time::sleep(Duration::from_secs(3 * 86_400)).await;
    assert_eq!(analytics.wakes(), woke, "no daily timer while off");

    analytics.heartbeat(999);
    analytics.pause(Duration::from_secs(5));
    analytics.record(AgentCrashed { agent: Some(Agent::Codex) });
    assert_eq!(analytics.while_sending(|_| ()), None, "nothing runs a write while off");
    analytics.flush().await;
    assert_eq!(files_in(&folder), left, "nothing written while off");
}

/// Turning sharing off clears the main computer's version record and any crash files, whether
/// it's turned off here or by the setup.
#[tokio::test]
async fn off_clears_versions_and_crash_files() {
    for setup_off in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("analytics");
        let analytics = noted(folder.clone(), unreachable()).await;
        let store = analytics.store();
        analytics.while_sending(|store| std::fs::write(store.folder().join(store::VERSIONS), br#"{"first":{},"current":"0.8.1"}"#).unwrap()).unwrap();
        store.keep_crash(&store::CrashMark { commit: None, phase: Some("idle".into()), uptime_s: Some(3) }).unwrap();
        assert!(folder.join(store::VERSIONS).exists() && folder.join("crashed").exists());
        if setup_off {
            let setup_id = "00112233445566778899aabbccddeeff".to_owned();
            analytics.setup_switch(SetupSwitch::Kept { enabled: false, noted: true, setup_id, setup_since: None, revision: 2, taken: None, epoch: 1 }).await;
            analytics.flush().await;
        } else {
            analytics.change(Some(false), false).await.unwrap();
        }
        assert!(!analytics.status().sending);
        // A panic hook that first saw sharing on, but reached the write after it went off.
        analytics.crashed(store::CrashMark { commit: None, phase: Some("idle".into()), uptime_s: Some(4) });
        analytics.flush().await;
        assert!(!folder.join(store::VERSIONS).exists(), "versions.json is cleared (setup off: {setup_off})");
        assert!(!folder.join("crashed").exists(), "the crash mark is cleared (setup off: {setup_off})");
        assert!(!folder.join("running").exists() && !folder.join("queue.jsonl").exists());
    }
}

/// Start-up clears and sends nothing until the setup's switch arrives: a computer whose own
/// switch is stale off keeps its crash and reports it once the setup says sharing is on; one whose
/// setup turned sharing off while it was away never sends what it kept, and clears it.
#[tokio::test]
async fn start_waits_for_the_setups_switch_before_clearing_or_sending() {
    let setup_id = "00112233445566778899aabbccddeeff".to_owned();
    let kept = |enabled: bool| SetupSwitch::Kept { enabled, noted: true, setup_id: setup_id.clone(), setup_since: None, revision: 4, taken: None, epoch: 1 };

    // Stale off here, on in the setup. The crash belongs to a run that saw this same on.
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    store.set_local(Some(false), true, None).unwrap();
    let (previous, ended) = Analytics::start(folder.clone(), config(&url, 0));
    previous.setup_switch(kept(true)).await;
    drop(previous);
    ended.wait().await;
    store.keep_crash(&store::CrashMark { commit: None, phase: Some("turn".into()), uptime_s: Some(9) }).unwrap();
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.flush().await;
    assert!(!analytics.status().sending);
    assert!(folder.join("crashed").exists() && folder.join("running").exists(), "nothing cleared before the setup's switch");
    analytics.setup_switch(kept(true)).await;
    analytics.flush().await;
    let sent = names(&capture.events());
    for name in ["system_crashed", "system_unclean_exit", "feature_used"] {
        assert!(sent.iter().any(|sent| sent == name), "{name} in {sent:?}");
    }

    // On here, turned off by the setup while this computer was away.
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    store.set_local(None, true, None).unwrap();
    store.began("0.8.0", 40).unwrap();
    let waiting = Outgoing { name: "agent_crashed".into(), at: now_ms(), properties: Default::default() };
    std::fs::write(folder.join("queue.jsonl"), format!("{}\n", serde_json::to_string(&waiting).unwrap())).unwrap();
    let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.flush().await;
    analytics.setup_switch(kept(false)).await;
    analytics.flush().await;
    assert_eq!(capture.requests(), 0, "nothing kept goes out once the setup says off");
    assert_eq!(files_in(&folder), ["identity.json", "switch.json"]);
}

/// The setup's switch as this computer last had it is "on", and its main computer hasn't said how
/// it stands now: nothing goes, at a start or after a new connection, and what waits is counted.
/// "Off" then deletes it; "on" sends it.
#[tokio::test]
async fn nothing_goes_until_the_main_computer_has_said_how_the_switch_stands() {
    let setup_id = "00112233445566778899aabbccddeeff".to_owned();
    let kept = |enabled: bool, revision| SetupSwitch::Kept { enabled, noted: true, setup_id: setup_id.clone(), setup_since: None, revision, taken: None, epoch: 1 };
    let event = || FeatureUsed { feature: Some(Feature::BotCreated) };
    for on in [true, false] {
        let (capture, url) = Capture::start(&[]).await;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("analytics");
        let store = store::Store::new(folder.clone());
        store.identity().unwrap();
        store.set_local(None, true, None).unwrap();
        let crash = Outgoing { name: "agent_crashed".into(), at: now_ms(), properties: Default::default() };
        std::fs::write(folder.join("queue.jsonl"), format!("{}\n", serde_json::to_string(&crash).unwrap())).unwrap();
        let (analytics, _) = Analytics::start(folder.clone(), config(&url, 0));
        analytics.setup_unheard(kept(true, 4)).await;
        for _ in 0..150 {
            analytics.record(event());
        }
        analytics.flush().await;
        let status = analytics.status();
        assert!(status.enabled && status.waiting && !status.sending && status.why == Some(Why::Waiting), "{status:?}");
        assert_eq!(capture.requests(), 0, "sent before the main computer said how the switch stands");
        analytics.setup_switch(kept(on, if on { 4 } else { 5 })).await;
        analytics.flush().await;
        if !on {
            assert_eq!(capture.requests(), 0, "what waited went out though it's off");
            assert_eq!(files_in(&folder), ["identity.json", "switch.json"]);
            continue;
        }
        let sent = names(&capture.events());
        assert_eq!(sent.iter().filter(|name| *name == "feature_used").count(), 100, "a hundred wait at most");
        assert!(sent.iter().any(|name| name == "agent_crashed"), "{sent:?}");

        // A new connection: held again, then turned off elsewhere meanwhile.
        analytics.setup_unheard(kept(true, 4)).await;
        assert!(analytics.status().waiting);
        let before = capture.requests();
        analytics.record(event());
        analytics.flush().await;
        assert_eq!(capture.requests(), before, "sent before it was heard again");
        analytics.setup_switch(kept(false, 5)).await;
        analytics.flush().await;
        assert_eq!(capture.requests(), before);
        // On again once heard: it goes by itself.
        analytics.setup_switch(kept(true, 6)).await;
        analytics.setup_unheard(kept(true, 6)).await;
        analytics.record(event());
        analytics.flush().await;
        assert_eq!(capture.requests(), before);
        analytics.setup_switch(kept(true, 6)).await;
        until(|| capture.requests() > before).await;
    }
}

/// An "off" its main computer took, when another took over that never had it: it holds, and is
/// passed on again.
#[tokio::test]
async fn an_off_the_next_main_computer_never_had_is_passed_on_again() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let setup_id = "00112233445566778899aabbccddeeff".to_owned();
    let kept = |enabled: bool, revision, taken, epoch| SetupSwitch::Kept { enabled, noted: true, setup_id: setup_id.clone(), setup_since: None, revision, taken: Some(taken), epoch };
    let (analytics, _) = Analytics::start(home.path().join("analytics"), config(&url, 0));
    analytics.setup_switch(kept(true, 3, 0, 1)).await;
    analytics.change(Some(false), false).await.unwrap();
    analytics.flush().await;
    let before = capture.requests();
    let id = analytics.status().pending_off.unwrap().id;
    let took = |revision, at, epoch| OffTaken { setup_id: setup_id.clone(), revision, at: Some(at), epoch: Some(epoch) };
    analytics.taken(id, took(4, 70, 1)).await;
    assert!(analytics.status().pending_off.unwrap().taken.is_some());
    // The next one is at the same change by another computer's choice.
    analytics.setup_switch(kept(true, 4, 0, 2)).await;
    let status = analytics.status();
    assert!(!status.sending && status.pending_off == Some(kuvo_telemetry::PendingOff { id, taken: None }), "{status:?}");
    analytics.taken(id, took(5, 90, 2)).await;
    analytics.setup_switch(kept(false, 5, 90, 2)).await;
    assert!(!analytics.status().sending && analytics.status().pending_off.is_none());
    analytics.setup_switch(kept(true, 6, 90, 2)).await;
    assert!(analytics.status().sending);
    assert_eq!(capture.requests(), before);
}

#[tokio::test]
async fn sharing_off_and_on_while_away_discards_the_old_batch_even_after_restart() {
    for restart in [false, true] {
        let (capture, url) = Capture::start(&[]).await;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("analytics");
        let kept = |revision| SetupSwitch::Kept { enabled: true, noted: true,
            setup_id: "00112233445566778899aabbccddeeff".into(), setup_since: None,
            revision, taken: None, epoch: 1 };
        let (mut analytics, ended) = Analytics::start(folder.clone(), config(&url, 0));
        analytics.setup_switch(kept(4)).await;
        analytics.flush().await;
        analytics.setup_unheard(kept(4)).await;
        analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
        if restart {
            drop(analytics);
            ended.wait().await;
            let crash = Outgoing { name: "agent_crashed".into(), at: now_ms(), properties: Default::default() };
            std::fs::write(folder.join("queue.jsonl"), format!("{}\n", serde_json::to_string(&crash).unwrap())).unwrap();
            analytics = Analytics::start(folder.clone(), config(&url, 0)).0;
            analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
        }
        analytics.setup_switch(kept(6)).await;
        analytics.flush().await;
        let sent = names(&capture.events());
        assert!(!sent.iter().any(|s| s == "feature_used" || s == "agent_crashed"), "{sent:?}");
        analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
        analytics.flush().await;
        assert_eq!(names(&capture.events()).iter().filter(|s| *s == "feature_used").count(), 1);
    }
}

#[tokio::test]
async fn sharing_off_and_on_while_away_drops_a_beta_queue_without_a_revision() {
    let (capture, url) = Capture::start(&[]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("analytics");
    let store = store::Store::new(folder.clone());
    store.identity().unwrap();
    let crash = Outgoing { name: "agent_crashed".into(), at: now_ms(), properties: Default::default() };
    std::fs::write(folder.join("queue.jsonl"), format!("{}\n", serde_json::to_string(&crash).unwrap())).unwrap();
    let (analytics, _) = Analytics::start(folder, config(&url, 0));
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.setup_switch(SetupSwitch::Kept { enabled: true, noted: true,
        setup_id: "00112233445566778899aabbccddeeff".into(), setup_since: None,
        revision: 6, taken: None, epoch: 1 }).await;
    analytics.flush().await;
    assert_eq!(capture.requests(), 0, "the beta batch and early events may predate an off");
    analytics.record(FeatureUsed { feature: Some(Feature::BotCreated) });
    analytics.flush().await;
    assert_eq!(names(&capture.events()), ["feature_used"]);
}
