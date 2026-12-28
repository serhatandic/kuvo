//! What the Insights page says of the person's other computers whose latest usage isn't in it: which,
//! why, and how old theirs is. The words are this box's; a client draws them.
use jiff::tz::TimeZone;
use kuvo_peers::stale::when;
use serde_json::Value;

/// At most this many are named; more are counted.
const NAMED: usize = 2;

/// `behind` as `behindComputers` has them, `silent` those that never sent any and don't answer now.
pub(super) fn notes(behind: &[Value], silent: &[Value], now: i64, zone: &TimeZone) -> Vec<String> {
    let name = |row: &Value| row["name"].as_str().unwrap_or("Another computer").to_owned();
    let (older, late): (Vec<&Value>, Vec<&Value>) = behind.iter().chain(silent).partition(|row| row["older"] == true);
    let (sleeping, late): (Vec<_>, Vec<_>) = late.into_iter().partition(|row| row["standby"] == true);
    let mut notes = vec![];
    for row in sleeping {
        let who = name(row);
        notes.push(match row["at"].as_i64() {
            Some(at) => format!("{who}’s usage is from {}", when(at, now, zone)),
            None => format!("{who} hasn’t sent its usage yet"),
        });
    }
    if late.iter().any(|row| row["cutOff"] == true) {
        let whose = match late.as_slice() {
            [one] => format!("{}’s", name(one)),
            [one, two] => format!("{}’s and {}’s", name(one), name(two)),
            _ => format!("{} computers’", late.len()),
        };
        let times: Option<Vec<i64>> = late.iter().map(|row| row["at"].as_i64()).collect();
        notes.push(match times.and_then(|times| times.into_iter().min()) {
            Some(at) if late.len() == 1 => format!("This computer can’t reach the others · {whose} usage is from {}, updated once it can", when(at, now, zone)),
            Some(at) => format!("This computer can’t reach the others · {whose} oldest usage is from {}, updated once it can", when(at, now, zone)),
            None => format!("This computer can’t reach the others · {whose} latest usage comes once it can"),
        });
    } else if !late.is_empty() {
        let one = late.len() == 1;
        let who = if late.len() <= NAMED {
            late.iter().map(|row| name(row)).collect::<Vec<_>>().join(" and ")
        } else {
            format!("{} computers", late.len())
        };
        let state = match (late.iter().all(|row| row["away"] == true), one) {
            (true, true) => "is offline",
            (true, false) => "are offline",
            (false, true) => "isn’t answering",
            (false, false) => "aren’t answering",
        };
        let back = if one { "once it’s back" } else { "once they’re back" };
        let times: Option<Vec<i64>> = late.iter().map(|row| row["at"].as_i64()).collect();
        notes.push(match times {
            Some(times) if one => format!("{who} {state} · its usage is from {}, updated {back}", when(times[0], now, zone)),
            Some(times) if late.len() <= NAMED => {
                let times = times.into_iter().map(|at| when(at, now, zone)).collect::<Vec<_>>().join(" and ");
                format!("{who} {state} · their usage is from {times}, updated {back}")
            }
            Some(times) => format!("{who} {state} · their oldest usage is from {}, updated {back}", when(times.into_iter().min().unwrap_or(now), now, zone)),
            None if one => format!("{who} {state} · its latest usage comes {back}"),
            None => format!("{who} {state} · their latest usage comes {back}"),
        });
    }
    if !older.is_empty() {
        let who = if older.len() <= NAMED { older.iter().map(|row| name(row)).collect::<Vec<_>>().join(" and ") } else { format!("{} computers", older.len()) };
        notes.push(if older.len() == 1 { format!("{who} sends its usage once Kuvo is updated there") } else { format!("{who} send their usage once Kuvo is updated there") });
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // 2026-12-06 09:00 UTC.
    const NOW: i64 = 1_796_547_600_000;
    const HOUR: i64 = 3_600_000;

    #[test]
    fn it_says_which_computers_are_behind_why_and_since_when() {
        let said = |behind: Value, silent: Value| notes(behind.as_array().unwrap(), silent.as_array().unwrap(), NOW, &TimeZone::UTC);
        assert!(said(json!([]), json!([])).is_empty());
        assert_eq!(said(json!([{"name":"Lab","standby":true}]), json!([])), ["Lab hasn’t sent its usage yet"]);
        let lab = json!({"id":"lab","name":"Lab","away":true,"at":NOW - 3 * HOUR});
        let mini = json!({"id":"mini","name":"Mini","away":true,"at":NOW - 72 * HOUR});
        assert_eq!(said(json!([lab]), json!([])), ["Lab is offline · its usage is from 06:00, updated once it’s back"]);
        assert_eq!(said(json!([lab, mini]), json!([])), ["Lab and Mini are offline · their usage is from 06:00 and Dec 3, updated once they’re back"]);
        assert_eq!(said(json!([lab, mini, lab]), json!([])), ["3 computers are offline · their oldest usage is from Dec 3, updated once they’re back"]);
        // In reach, and says nothing.
        assert_eq!(said(json!([{"id":"lab","name":"Lab","away":false,"at":NOW - 14 * HOUR}]), json!([])),
            ["Lab isn’t answering · its usage is from yesterday at 19:00, updated once it’s back"]);
        // Nothing is known of them while this computer is the one that's cut off.
        let cut = |row: &Value| { let mut row = row.clone(); row["away"] = json!(false); row["cutOff"] = json!(true); row };
        assert_eq!(said(json!([cut(&lab)]), json!([])), ["This computer can’t reach the others · Lab’s usage is from 06:00, updated once it can"]);
        assert_eq!(said(json!([cut(&lab), cut(&mini)]), json!([])), ["This computer can’t reach the others · Lab’s and Mini’s oldest usage is from Dec 3, updated once it can"]);
        assert_eq!(said(json!([cut(&lab)]), json!([{"id":"mini","name":"Mini"}])), ["This computer can’t reach the others · Lab’s and Mini’s latest usage comes once it can"]);
        // Never any of it yet, or not known since when.
        assert_eq!(said(json!([]), json!([{"id":"lab","name":"Lab"}])), ["Lab isn’t answering · its latest usage comes once it’s back"]);
        assert_eq!(said(json!([lab, {"id":"mini","name":"Mini","away":true}]), json!([])), ["Lab and Mini are offline · their latest usage comes once they’re back"]);
        assert_eq!(said(json!([lab, {"id":"old","name":"Attic","away":false,"older":true}]), json!([])),
            ["Lab is offline · its usage is from 06:00, updated once it’s back", "Attic sends its usage once Kuvo is updated there"]);
    }
}
