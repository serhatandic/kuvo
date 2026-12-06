//! This computer as its own app's first run names it (`kuvo/info`'s `thisComputer`, #5629): its
//! kind in a sentence ("this Mac", "this PC"), and the words of the Welcome card's row for it while
//! its Kuvo starts, or if it couldn't. Once it's ready the card shows no row for it. A client keeps
//! the last it read, as the box can't say them while it's down.

use serde_json::{Value, json};

/// `mac`: the box is a Mac's (its kind in `kuvo/info`); `windows`: it runs on Windows.
pub(super) fn words(mac: bool, windows: bool) -> Value {
    let called = if mac {
        "this Mac"
    } else if windows {
        "this PC"
    } else {
        "this computer"
    };
    json!({ "called": called, "starting": format!("Setting up {called}…"), "failed": "Couldn’t start" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_computer_is_named_as_it_is() {
        assert_eq!(words(true, false), json!({ "called": "this Mac", "starting": "Setting up this Mac…", "failed": "Couldn’t start" }));
        assert_eq!(words(false, true)["starting"], "Setting up this PC…");
        assert_eq!(words(false, false)["called"], "this computer");
    }
}
