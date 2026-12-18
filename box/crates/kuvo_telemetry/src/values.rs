//! The kinds of value a property may hold. Each kind checks what it's given, so a value that
//! could carry someone's words (a path, a name, a message) has no kind to go out as.

use serde_json::Value;

/// What a property may hold, as the published list says it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// One word of a fixed list.
    Word(&'static [&'static str]),
    /// Some words of a fixed list, sorted, joined with commas.
    Words(&'static [&'static str]),
    /// A finite number from 0 up to `max`, in `unit`.
    Number { unit: &'static str, max: f64 },
    Flag,
    /// A site's registrable domain, such as `example.co.uk`.
    Domain,
    /// A model on Kuvo's public price list, or `other`.
    Model,
    /// A Kuvo version, such as `0.8.1` or `0.8.0-beta.2`.
    Version,
    /// A Kuvo build's commit, 7 to 40 hex digits.
    Commit,
    /// One of Kuvo's own random IDs: 32 hex digits.
    Id,
    /// Up to 16 names of Kuvo's own functions, outermost last.
    Frames,
}

impl Kind {
    pub fn check(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Word(words), Value::String(s)) => words.contains(&s.as_str()),
            (Self::Words(words), Value::String(s)) => {
                let given: Vec<&str> = s.split(',').collect();
                s.is_empty()
                    || (given.iter().all(|w| words.contains(w)) && given.is_sorted_by(|a, b| a < b))
            }
            (Self::Number { max, .. }, Value::Number(n)) => {
                n.as_f64().is_some_and(|n| n.is_finite() && (0.0..=max).contains(&n))
            }
            (Self::Flag, Value::Bool(_)) => true,
            (Self::Domain, Value::String(s)) => Domain::of_host(s).is_some_and(|d| d.0 == *s),
            (Self::Model, Value::String(s)) => s == "other" || model_shape(s),
            (Self::Version, Value::String(s)) => version_shape(s),
            (Self::Commit, Value::String(s)) => {
                (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
            }
            (Self::Id, Value::String(s)) => {
                s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }
            (Self::Frames, Value::String(s)) => {
                let frames: Vec<&str> = s.split(',').collect();
                frames.len() <= 16 && frames.iter().all(|f| frame_shape(f))
            }
            _ => false,
        }
    }

    /// How the published list says it.
    pub fn describe(self) -> String {
        let quoted = |words: &[&str]| {
            words.iter().map(|w| format!("`{w}`")).collect::<Vec<_>>().join(", ")
        };
        match self {
            Self::Word(words) => format!("one of {}", quoted(words)),
            Self::Words(words) => format!("some of {}, joined with commas", quoted(words)),
            Self::Number { unit, max } => format!("{unit}, 0 to {max}"),
            Self::Flag => "`true` or `false`".into(),
            Self::Domain => "a site's registrable domain only, such as `example.co.uk`".into(),
            Self::Model => "a model on Kuvo's public price list, or `other`".into(),
            Self::Version => "a Kuvo version".into(),
            Self::Commit => "the commit Kuvo was built from".into(),
            Self::Id => "a random ID".into(),
            Self::Frames => "up to 16 names of Kuvo's own functions".into(),
        }
    }
}

/// A value an event's property holds.
pub trait Prop {
    const KIND: Kind;
    fn json(&self) -> Value;
}

/// A fixed list of words, as an enum.
pub trait Word: Copy + 'static {
    const ALL: &'static [&'static str];
    fn text(self) -> &'static str;
}

macro_rules! words {
    ($($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }
        impl $crate::values::Word for $name {
            const ALL: &'static [&'static str] = &[$($text),+];
            fn text(self) -> &'static str { match self { $(Self::$variant => $text),+ } }
        }
        impl $crate::values::Prop for $name {
            const KIND: $crate::values::Kind =
                $crate::values::Kind::Word(<Self as $crate::values::Word>::ALL);
            fn json(&self) -> serde_json::Value {
                <Self as $crate::values::Word>::text(*self).into()
            }
        }
        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, ()> {
                match s { $($text => Ok(Self::$variant),)+ _ => Err(()) }
            }
        }
    )*};
}
pub(crate) use words;

/// Some words of one list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct List<T>(pub Vec<T>);

impl<T: Word + Ord> Prop for List<T> {
    const KIND: Kind = Kind::Words(T::ALL);
    fn json(&self) -> Value {
        let mut words: Vec<&str> = self.0.iter().map(|w| w.text()).collect();
        words.sort_unstable();
        words.dedup();
        words.join(",").into()
    }
}

macro_rules! numbers {
    ($($(#[$meta:meta])* $name:ident($inner:ty) $unit:literal $max:literal;)*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
        pub struct $name($inner);
        impl $name {
            pub const MAX: $inner = $max;
            /// `None` when it isn't a plausible reading: unknown is never sent as 0.
            pub fn new(value: $inner) -> Option<Self> {
                let wide = value as f64;
                (wide.is_finite() && wide >= 0.0 && value <= $max).then_some(Self(value))
            }
            pub fn get(self) -> $inner { self.0 }
        }
        impl Prop for $name {
            const KIND: Kind = Kind::Number { unit: $unit, max: Self::MAX as f64 };
            fn json(&self) -> Value { serde_json::json!(self.0) }
        }
    )*};
}

numbers! {
    /// A span of time, up to a week.
    Ms(u64) "milliseconds" 604_800_000;
    /// Something counted.
    Count(u64) "a count" 10_000_000;
    /// Tokens a model read or wrote.
    Tokens(u64) "tokens" 10_000_000_000;
    /// An estimated API cost.
    Usd(f64) "US dollars" 10_000.0;
    /// Memory.
    Mb(u64) "megabytes" 1_048_576;
    /// Processor time, where 100 is one core.
    Percent(f64) "percent of one core" 25_600.0;
    /// A span of time in whole seconds.
    Seconds(u64) "seconds" 31_536_000;
    /// How long Kuvo had been running.
    Minutes(u64) "minutes" 527_040;
    /// Whole weeks since the setup's random ID was made.
    Weeks(u64) "weeks" 520;
}

impl Prop for bool {
    const KIND: Kind = Kind::Flag;
    fn json(&self) -> Value {
        (*self).into()
    }
}

/// A site's registrable domain: never its path, query or the rest of its address.
#[derive(Clone, Debug, PartialEq)]
pub struct Domain(String);

/// Second-level labels under a country code that are registries of their own.
const SHARED_SECOND: &[&str] = &["ac", "co", "com", "edu", "gov", "ne", "net", "or", "org"];

impl Domain {
    /// The registrable domain of a host name. `None` for addresses, local names and anything
    /// that isn't a host.
    pub fn of_host(host: &str) -> Option<Self> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let labels: Vec<&str> = host.split('.').collect();
        let good = |label: &&str| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        };
        let tld = labels.last()?;
        if labels.len() < 2
            || !labels.iter().all(good)
            || !tld.bytes().all(|b| b.is_ascii_alphabetic())
            || matches!(*tld, "local" | "localhost" | "internal" | "lan" | "home" | "test")
        {
            return None;
        }
        let keep = if tld.len() == 2
            && labels.len() >= 3
            && SHARED_SECOND.contains(&labels[labels.len() - 2])
        {
            3
        } else {
            2
        };
        Some(Self(labels[labels.len() - keep..].join(".")))
    }

    /// The registrable domain of a web address, when it has one.
    pub fn of_url(url: &str) -> Option<Self> {
        let rest = url.split_once("://").filter(|(s, _)| matches!(*s, "http" | "https"))?.1;
        let authority = rest.split(['/', '?', '#']).next()?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = host.rsplit_once(':').map_or(host, |(h, port)| {
            if port.bytes().all(|b| b.is_ascii_digit()) { h } else { host }
        });
        Self::of_host(host)
    }
}

impl Prop for Domain {
    const KIND: Kind = Kind::Domain;
    fn json(&self) -> Value {
        self.0.clone().into()
    }
}

fn model_shape(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._/".contains(&b))
}

/// A model name. Build it from what an agent reported (`reported`) or what was picked (`priced`);
/// the box's price list resolves it before sending, and anything unlisted goes out as `other`.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    name: String,
    reported: bool,
}

impl Model {
    pub fn priced(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        Self { name: if model_shape(&name) { name } else { "other".into() }, reported: false }
    }
    /// A model name reported by the agent itself alongside token usage. Keeps the trimmed raw name
    /// so hand-written alias rules in the box's price list can resolve agent-specific labels before
    /// sending; `Prop::json` and the sender still enforce `model_shape` (falling back to `other`).
    pub fn reported(name: &str) -> Self {
        let trimmed = name.trim();
        let ok = !trimmed.is_empty()
            && trimmed.len() <= 128
            && !trimmed.bytes().any(|b| b.is_ascii_control());
        Self { name: if ok { trimmed.to_owned() } else { "other".into() }, reported: true }
    }
    pub fn other() -> Self {
        Self { name: "other".into(), reported: false }
    }
    pub(crate) fn raw(&self) -> &str {
        &self.name
    }
    pub(crate) fn is_reported(&self) -> bool {
        self.reported
    }
}

impl Prop for Model {
    const KIND: Kind = Kind::Model;
    fn json(&self) -> Value {
        let lower = self.name.to_ascii_lowercase();
        if model_shape(&lower) { lower } else { "other".into() }.into()
    }
}

fn version_shape(s: &str) -> bool {
    let (core, pre) = s.split_once('-').map_or((s, None), |(c, p)| (c, Some(p)));
    let parts: Vec<&str> = core.split('.').collect();
    s.len() <= 32
        && parts.len() == 3
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        })
}

macro_rules! checked_text {
    ($($(#[$meta:meta])* $name:ident $kind:ident;)*) => {$(
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name(String);
        impl $name {
            pub fn new(text: &str) -> Option<Self> {
                Kind::$kind.check(&Value::String(text.into())).then(|| Self(text.into()))
            }
        }
        impl Prop for $name {
            const KIND: Kind = Kind::$kind;
            fn json(&self) -> Value { self.0.clone().into() }
        }
    )*};
}

checked_text! {
    /// A Kuvo version.
    Version Version;
    /// The commit a Kuvo build came from.
    Commit Commit;
    /// One of Kuvo's own random IDs.
    Id Id;
    /// Kuvo's own function names, comma-joined.
    Frames Frames;
}

fn frame_shape(frame: &str) -> bool {
    frame.len() <= 120
        && frame.starts_with("kuvo")
        && frame.split("::").all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}
