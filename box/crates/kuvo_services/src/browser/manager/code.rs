//! Typing the user's one-time code into a page: real keys, so a page that listens to them (a box for
//! each digit, one that formats what's typed) has it as from their own keyboard. What went in is
//! checked key by key, and only how much of it is told.
use super::*;

const LANDS: Duration = Duration::from_millis(600);
const MOVES_ON: Duration = Duration::from_millis(150);
const LOOK: Duration = Duration::from_millis(15);

pub(super) enum Typed {
    Whole,
    /// Every key went in, and the page went on with it or emptied its field.
    Taken,
    /// Every key went in, and the field has something else now.
    Changed,
    /// How many of all its characters went in.
    Partly(usize, usize),
    /// It has this many characters, and the page takes that many.
    Unfit(usize, u64),
    Refused(String),
}

/// How long a code typed here is kept out of what agents read: longer than any site takes one.
const SECRET: Duration = Duration::from_secs(900);

/// A code typed lately, and the page's origin it was typed into (`fill_site`).
struct Lately {
    at: Instant,
    site: String,
    code: String,
    shown: regex::Regex,
}

/// The codes typed lately. A page can put one in its next page, or in its address.
#[derive(Default)]
pub(in super::super) struct Codes(std::sync::Mutex<Vec<Lately>>);
impl Codes {
    fn keep(&self, code: &[char], site: &str) {
        // (Shorter, it would hide any number.)
        if code.len() < 4 { return; }
        let letters: Vec<String> = code.iter().map(|letter| regex::escape(&letter.to_string())).collect();
        // (As `shownAs` in the page has it: together, a character in each box, or in groups of three
        // or four. "12" and "34" in neighbouring cells are two numbers, not 1234.)
        let mut ways = vec![letters.join(r"[^\p{L}\p{N}\t\r\n]{0,3}"), letters.join(r"[^\p{L}\p{N}]{1,3}")];
        for size in [3, 4] {
            if letters.len() > size && letters.len() % size == 0 {
                ways.push(letters.chunks(size).map(|group| group.concat()).collect::<Vec<_>>().join(r"[^\p{L}\p{N}]{1,3}"));
            }
        }
        let Ok(shown) = regex::Regex::new(&format!("(?i){}", ways.join("|"))) else { return };
        let mut codes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        codes.retain(|one| one.at.elapsed() < SECRET);
        codes.push(Lately { at: Instant::now(), site: site.to_owned(), code: code.iter().collect::<String>().to_lowercase(), shown });
    }

    /// `words` without them.
    pub(super) fn hide(&self, words: &str) -> String {
        let codes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        codes.iter().filter(|one| one.at.elapsed() < SECRET).fold(words.to_owned(), |words, one| one.shown.replace_all(&words, "•••").into_owned())
    }

    /// Those typed into a page of `site`, for what marks them in its next one before it's pictured:
    /// a page of another could tell a code by its mark.
    pub(super) fn typed(&self, site: &str) -> Vec<String> {
        let codes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        codes.iter().filter(|one| one.site == site && one.at.elapsed() < SECRET).map(|one| one.code.clone()).collect()
    }
}

/// The page still emulates being the one in use only while its code is typed.
struct Focus<'a>(&'a Living, &'a str);
impl Focus<'_> {
    async fn set(&self, on: bool) -> io::Result<()> {
        let params = json!({"enabled":on});
        self.0.pipe.call("Emulation.setFocusEmulationEnabled", params, Some(self.1)).await.map(drop)
    }
}

impl Context<'_> {
    pub(super) async fn type_code(&self, index: i64, code: &str, host: &str) -> io::Result<Typed> {
        // Spaces and dashes are how a code is shown ("123 456"); no page needs them typed.
        let code: Vec<char> = code.chars().filter(|c| c.is_alphanumeric()).collect();
        if code.is_empty() {
            return Ok(Typed::Refused("What the user gave has no letter or digit in it: nothing was typed. Ask for the code again.".into()));
        }
        let ask = json!({"step":"start","index":index,"length":code.len(),"at":0,"typed":"","site":site_of(host),"wanted":"code"});
        // (Never the page's own words from here on: they could have the code.)
        let start = self.code_step(ask.clone()).await.map_err(|_| bad("The browser couldn't type into the field."))?;
        if let Some(why) = start["problem"].as_str() {
            return Ok(Typed::Refused(why.into()));
        }
        if let Some(takes) = start["takes"].as_u64() {
            return Ok(Typed::Unfit(code.len(), takes));
        }
        self.live.codes.keep(&code, host);
        let boxes = start["boxes"].as_u64().unwrap_or(1) > 1;
        let focus = Focus(self.live, &self.p.session);
        focus.set(true).await.map_err(|_| bad("The browser couldn't type into the field."))?;
        let typed = self.type_keys(&code, boxes, &ask).await;
        let _ = focus.set(false).await;
        if typed == code.len() {
            // (A page that sends it by itself is on its way by now.)
            sleep(Duration::from_millis(300)).await;
        }
        let end = self.code_step(step(&ask, "end", 0, &code[..typed])).await;
        Ok(if typed < code.len() {
            Typed::Partly(typed, code.len())
        } else {
            match end.as_ref().map(words) {
                Ok("whole") => Typed::Whole,
                Ok("changed") => Typed::Changed,
                _ => Typed::Taken,
            }
        })
    }

    async fn code_step(&self, args: Value) -> io::Result<Value> {
        let config = &self.live.config;
        let body = format!("{}\n{}\n{}", config.script("find"), config.script("hideCode"), config.script("code"));
        self.script_value(&body, args, true).await
    }

    /// How many of its characters went in, one after another.
    async fn type_keys(&self, code: &[char], boxes: bool, ask: &Value) -> usize {
        for (at, key) in code.iter().enumerate() {
            let typed = &code[..=at];
            if self.code_until(&step(ask, "focus", at, typed), LANDS, &["ok"]).await.is_none() {
                return at;
            }
            if self.key(*key).await.is_err() {
                return at;
            }
            let landed = step(ask, "landed", at, typed);
            let Some(state) = self.code_until(&landed, LANDS, &["landed", "moved", "gone"]).await else { return at };
            if state == "gone" {
                // The last one sent it, and the page with it.
                return if at + 1 == code.len() { code.len() } else { at };
            }
            if boxes && state == "landed" && at + 1 < code.len() {
                // One that goes to the next box by itself may do so a moment later: then that's over
                // before the next key, which would go into the wrong one.
                self.code_until(&landed, MOVES_ON, &["moved"]).await;
            }
        }
        code.len()
    }

    /// The page's answer to `ask` once it's one of `wanted`.
    async fn code_until(&self, ask: &Value, within: Duration, wanted: &[&str]) -> Option<String> {
        let until = Instant::now() + within;
        loop {
            let said = match self.code_step(ask.clone()).await {
                Ok(said) => words(&said).to_owned(),
                Err(_) => "gone".into(),
            };
            if wanted.contains(&said.as_str()) {
                return Some(said);
            }
            if said == "gone" || Instant::now() >= until {
                return None;
            }
            sleep(LOOK).await;
        }
    }

    async fn key(&self, key: char) -> io::Result<()> {
        let upper = key.to_ascii_uppercase();
        let code = match key {
            '0'..='9' => format!("Digit{key}"),
            _ if key.is_ascii_alphabetic() => format!("Key{upper}"),
            _ => String::new(),
        };
        let number = if key.is_ascii_alphanumeric() { u32::from(upper) } else { 0 };
        let shift = if key.is_ascii_uppercase() { 8 } else { 0 };
        for (kind, text) in [("keyDown", json!(key)), ("keyUp", Value::Null)] {
            let mut event = json!({"type":kind,"key":key,"code":code,"windowsVirtualKeyCode":number,"modifiers":shift});
            if text.is_string() {
                event["text"] = text;
            }
            self.live.pipe.call("Input.dispatchKeyEvent", event, Some(&self.p.session)).await?;
        }
        Ok(())
    }
}

/// `ask` at another step, with `typed` as the page's own words are compared: small letters.
fn step(ask: &Value, step: &str, at: usize, typed: &[char]) -> Value {
    let mut ask = ask.clone();
    ask["step"] = json!(step);
    ask["at"] = json!(at);
    ask["typed"] = json!(typed.iter().collect::<String>().to_lowercase());
    ask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_code_stays_out_of_what_is_read_later() {
        let codes = Codes::default();
        codes.keep(&['7', '3', '9', '1', '4', '6'], "shop.example");
        codes.keep(&['K', '4', 'x', 'Q'], "bank.example");
        codes.keep(&['1', '2'], "shop.example");
        assert_eq!(codes.hide("https://shop.example/in?code=739146&step=12"), "https://shop.example/in?code=•••&step=12");
        assert_eq!(codes.hide("You entered 739 - 146, then k4XQ"), "You entered •••, then •••");
        assert_eq!(codes.hide("Order 739147"), "Order 739147");
        assert_eq!(codes.hide("7\n3\n9\n1\n4\n6, 739\n146"), "•••, •••");
        assert_eq!(codes.hide("K4\txQ"), "K4\txQ", "neighbouring cells");
        assert_eq!(codes.typed("shop.example"), ["739146"]);
        assert_eq!(codes.typed("bank.example"), ["k4xq"]);
        assert!(codes.typed("evil.example").is_empty());
    }
}
