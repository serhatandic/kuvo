//! Start and stop ten stand-in turns twice while the sidebar and Work Queue
//! follow the changes. Once the conversations and queue are closed, the
//! heap should cost little more than when just the sidebar was open.

use super::*;

const COUNT: usize = 10;
const HISTORY: usize = 5_000;
const QUEUE: &str = "kuvo/work-queue/events?owner=all&counts=1";
const SIDEBAR: &str = "kuvo/sessions/list/events";

struct Heap {
    live: f64,
    held: f64,
}

/// The malloc zone total includes live objects and the gaps between them.
/// The process footprint also counts empty large mappings until macOS
/// reclaims them, which varies with activity elsewhere on the Mac.
fn heap(pid: u32) -> Heap {
    let output = std::process::Command::new("vmmap").args(["-summary", &pid.to_string()]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report = String::from_utf8(output.stdout).unwrap();
    let row = report
        .lines()
        .rev()
        .find(|line| line.starts_with("TOTAL ") && line.contains('%'))
        .expect("vmmap's malloc zone totals");
    let fields: Vec<_> = row.split_whitespace().collect();
    let mib = |i: usize| {
        let field = fields[i];
        let (number, unit) = field.split_at(field.len() - 1);
        number.parse::<f64>().unwrap()
            * match unit {
                "K" => 1.0 / 1024.0,
                "M" => 1.0,
                "G" => 1024.0,
                _ => panic!("unexpected vmmap size in {row}"),
            }
    };
    Heap { live: mib(6), held: mib(3) + mib(4) } // allocated, dirty + swapped
}

fn conversations(home: &Path) {
    fs::write(home.join("run/agent-fixture-program"), std::env::current_exe().unwrap().to_str().unwrap()).unwrap();
    for index in 0..COUNT {
        let id = format!("ses_active{index}");
        let dir = format!("agents/sessions/{id}");
        write(
            home,
            &format!("{dir}/session.json"),
            json!({
                "id":id, "title":format!("Working {index}"), "projectID":"fixture", "agent":"build",
                "location":{"directory":home}, "model":{"providerID":"codex-cli","id":"stand-in"},
                "time":{"created":1,"updated":1,"activity":1},
            }),
        );
        let messages = (1..=160).map(|at| json!({
            "type":"assistant","id":format!("msg_old{index}_{at}"), "time":{"created":at,"completed":at},
            "model":{"providerID":"codex-cli","id":"stand-in"},
            "content":[{"type":"text","text":"Earlier reply"},{"type":"tool","id":format!("part_{index}_{at}"),
                "name":"shell","state":{"status":"completed","input":{"command":"fixture"},"output":"x".repeat(8192)}}]
        })).collect();
        write(home, &format!("{dir}/messages.json"), Value::Array(messages));
    }
}

async fn follow(record: &Value, route: &str) -> tokio::task::JoinHandle<()> {
    let (status, mut stream) = request_start(record, "GET", route, None, true).await;
    assert_eq!(status, 200, "{route}");
    match route {
        SIDEBAR => {
            while next_line(&mut stream).await["sessions"].as_object().is_none_or(|rows| rows.len() < HISTORY + COUNT) {
            }
        }
        QUEUE => assert_eq!(next_line(&mut stream).await["items"].as_array().unwrap().len(), 3_000),
        // Only the conversation event feed has no initial snapshot.
        path if path.starts_with("kuvo/agents/api/event?") => {}
        _ => {
            next_line(&mut stream).await;
        }
    }
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
    })
}

async fn steps(record: &Value, round: usize, running: bool) {
    for index in 0..COUNT {
        let action = if running { "prompt" } else { "interrupt" };
        let path = format!("kuvo/agents/api/session/ses_active{index}");
        let body = running.then(|| json!({"id":format!("msg_work{round}_{index}"),"text":"wait for interrupt"}));
        let (code, reply) = request(record, "POST", &format!("{path}/{action}"), body, true).await;
        assert_eq!(code, 200, "{reply}");
        time::timeout(Duration::from_secs(30), async {
            loop {
                let (code, messages) = request(record, "GET", &format!("{path}/message?limit=2"), None, true).await;
                assert_eq!(code, 200);
                if messages["data"].as_array().unwrap().iter().any(|row| {
                    if running {
                        row["content"][0]["text"] == "Fixture received wait for interrupt"
                            && row["time"]["completed"].is_null()
                    } else {
                        row["type"] == "idle"
                    }
                }) {
                    break;
                }
                // The transcript is read over HTTP: pace the reads, the timeout around them bounds the wait.
                time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("session {index} did not complete {action}"));
    }
}

async fn open(record: &Value, index: usize) -> Vec<tokio::task::JoinHandle<()>> {
    let id = format!("ses_active{index}");
    let readers = vec![
        follow(record, &format!("kuvo/agents/api/event?session={id}&changes=append")).await,
        follow(record, &format!("kuvo/sessions/{id}/queue/events")).await,
    ];
    let (code, page) =
        request(record, "GET", &format!("kuvo/sessions/{id}/open?limit=50&since=&takes=1"), None, true).await;
    assert_eq!(code, 200);
    assert_eq!(page["data"].as_array().unwrap().len(), 50);
    readers
}

async fn close(readers: Vec<tokio::task::JoinHandle<()>>) {
    for reader in readers {
        reader.abort();
        let _ = reader.await;
    }
}

#[tokio::test]
#[ignore = "measures the optimized resident with stand-in turns, run with --release and --ignored"]
async fn after_closing_busy_conversations() {
    let _turn = measures().await;
    assert!(std::env::var_os("KUVO_TEST_BIN").is_none(), "use this test build with its stand-in agent");
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fixture(home, "", 1, None);
    busy_computer(home, HISTORY, 3_000);
    conversations(home);
    time::timeout(HUNG, async {
        let (resident, record) = start(home).await;
        let pid = resident.id().unwrap();
        get_after_loading(
            &record,
            "kuvo/work-queue/items/wqi_00000000000000002999",
            true,
            "The Work Queue is still starting.",
        )
        .await;
        let sidebar = follow(&record, SIDEBAR).await;
        settled(pid, 0.1, HUNG).await;
        let before = heap(pid);
        let start = memory_megabytes(pid);
        let mut live = before.live;
        for round in 0..2 {
            let mut readers = vec![follow(&record, QUEUE).await];
            for index in 0..COUNT {
                readers.extend(open(&record, index).await);
            }
            steps(&record, round, true).await;
            settled(pid, 0.1, HUNG).await;
            live = live.max(heap(pid).live);
            // A few full reads while the live list is changing.
            for _ in 0..3 {
                let (code, answer) =
                    request(&record, "GET", "kuvo/work-queue?owner=all&glance=1&counts=1", None, true).await;
                assert_eq!(code, 200);
                assert_eq!(answer["items"].as_array().unwrap().len(), 3_000);
            }
            steps(&record, round, false).await;
            close(readers).await;
        }
        settled(pid, 0.1, HUNG).await;
        let after = heap(pid);
        eprintln!(
            "MiB live {:.1} -> {live:.1} -> {:.1}, heap including gaps {:.1} -> {:.1}, footprint {start} -> {}",
            before.live,
            after.live,
            before.held,
            after.held,
            memory_megabytes(pid)
        );
        close(vec![sidebar]).await;
        assert!(live - before.live <= 24.0, "an open Work Queue must not retain a copy of the list");
        assert!(after.held - before.held <= 64.0, "too much heap left behind after closing");
    })
    .await
    .unwrap();
}
