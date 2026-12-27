//! The plans people pay for, as the app's first minutes list them: each once, with the agent that
//! runs it. An account keeps its own sign-in also where the plan has another name than what runs it.

use std::borrow::Cow;

/// An account of the catalog (`kuvo/accounts/catalog`), as far as this goes by it.
#[derive(Clone, Copy, Debug)]
pub struct Account<'a> {
    /// A coding agent's own, not one of OpenCode's providers.
    pub agent: bool,
    pub id: &'a str,
    pub name: &'a str,
    /// Signed in to on a page of its own, not with a key.
    pub plan: bool,
}

/// The accounts given, each by its place among them (`at`). One in none of these isn't offered.
#[derive(Debug, Default, PartialEq)]
pub struct Plans<'a> {
    /// Signed in to with an account: the agents Kuvo runs itself first, then what OpenCode runs.
    pub tiles: Vec<Tile<'a>>,
    /// The plans that come with a key, by who sells them.
    pub makers: Vec<Maker<'a>>,
    /// Every other one, by name.
    pub others: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile<'a> {
    pub at: usize,
    pub name: &'a str,
    /// What runs it, by name.
    pub runs: &'a str,
}

#[derive(Debug, PartialEq)]
pub struct Maker<'a> {
    /// One of its accounts, for its mark.
    pub id: &'a str,
    pub name: Cow<'a, str>,
    /// Where it sells more than one plan, or one in several regions, each is an account of its own.
    pub ways: Vec<Way<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Way<'a> {
    pub at: usize,
    pub kind: &'static str,
    /// None where it's sold in one alone.
    pub region: Option<&'a str>,
}

/// The program that runs OpenCode's providers, by its account.
pub const OPENCODE: &str = "opencode-agent";

const TILES: [(bool, &str, &str, &str); 9] = [
    (true, "codex-cli", "ChatGPT", "Codex"),
    (true, "claude-code", "Claude", "Claude Code"),
    (true, "cursor", "Grok", "Grok Build"),
    (true, "antigravity", "Google AI", "Antigravity"),
    (false, "github-copilot", "GitHub Copilot", "OpenCode"),
    (false, "gitlab", "GitLab Duo", "OpenCode"),
    (false, "opencode-go", "OpenCode Go", "OpenCode"),
    (false, "opencode", "OpenCode Zen", "OpenCode"),
    (false, "poe", "Poe", "OpenCode"),
];

/// The plans Kuvo names itself, for before any list is read: each one's account (and whether that's
/// an agent's own), its name and what runs it.
pub fn known() -> impl Iterator<Item = (bool, &'static str, &'static str, &'static str)> {
    TILES.into_iter()
}

/// Who answers on the account `id`, as a sentence says it: the agent whose own it is, or the plan
/// that OpenCode runs. None for one that isn't a plan's here.
pub fn agent_of(id: &str) -> Option<&'static str> {
    let id = id.split('@').next()?;
    TILES.iter().find(|(_, tile, ..)| *tile == id).map(|(agent, _, name, runs)| if *agent { *runs } else { *name })
}

/// What else the provider `id` is looked for as, where its name in the catalog doesn't say it.
pub fn known_as(id: &str) -> &'static [&'static str] {
    match id {
        "xai" => &["xai", "x.ai", "grok", "supergrok"],
        "openai" => &["chatgpt"],
        "anthropic" => &["claude"],
        "google" => &["gemini"],
        _ => &[],
    }
}

pub fn plans<'a>(accounts: &[Account<'a>]) -> Plans<'a> {
    let mut plans = Plans::default();
    let mut keyed = Vec::new();
    for (at, account) in accounts.iter().enumerate() {
        match (account.agent, account.id) {
            _ if TILES.iter().any(|(agent, id, ..)| (*agent, *id) == (account.agent, account.id)) => {}
            (true, OPENCODE) | (false, "github-work-queue") => {}
            // (A second way to a plan that its own agent runs.)
            (false, "claude-agent" | "google-ai-plan") => {}
            (false, "openai" | "anthropic") if account.plan => {}
            (true, _) => plans.tiles.push(Tile { at, name: account.name, runs: account.name }),
            // (Signed in to on a page isn't a plan yet: LiteLLM, or a SuperGrok from before Grok
            // Build ran them.)
            _ if account.plan => plans.others.push(at),
            _ => match Keyed::of(account) {
                Some(one) => keyed.push((at, account.id, one)),
                None => plans.others.push(at),
            },
        }
    }
    let known = TILES.iter().filter_map(|(agent, id, name, runs)| {
        let at = accounts.iter().position(|account| (account.agent, account.id) == (*agent, *id))?;
        Some(Tile { at, name, runs })
    });
    plans.tiles.splice(..0, known.collect::<Vec<_>>());
    plans.others.sort_by_key(|at| accounts[*at].name.to_lowercase());
    for (at, id, one) in &keyed {
        let beside = || keyed.iter().filter(|(_, _, other)| other.maker == one.maker && other.kind == one.kind);
        // (Sold in several regions, one that says none is the other of the two most have.)
        let region = one.region.or_else(|| {
            (beside().count() > 1).then(|| if beside().any(|(_, _, other)| other.region == Some(GLOBAL)) { CHINA } else { GLOBAL })
        });
        let way = Way { at: *at, kind: one.kind, region };
        match plans.makers.iter_mut().find(|maker| maker.name == one.maker) {
            Some(maker) => maker.ways.push(way),
            None => plans.makers.push(Maker { id, name: one.maker.clone(), ways: vec![way] }),
        }
    }
    for maker in &mut plans.makers {
        maker.ways.sort_by_key(|way| (way.kind, way.region != Some(GLOBAL), way.region == Some(CHINA), way.region));
    }
    plans.makers.sort_by_key(|maker| maker.name.to_lowercase());
    plans
}

/// How a plan of the list stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stand<'a> {
    SignedOut,
    SignedIn,
    /// What runs it is being installed.
    Coming,
    /// Signed in to in the browser, or about to be.
    Browser,
    /// Why it came to nothing, in a sentence.
    Stopped(&'a str),
}

/// Why what runs a plan couldn't be installed, in a few words for its place in the list: the
/// sentence it came with says what to do about it. `reason`: as the box names it, where it does.
pub fn stopped(reason: Option<&str>) -> &'static str {
    match reason {
        Some("noConnection") => "Couldn’t be downloaded",
        Some("stalled") => "Stopped moving",
        Some("noRoom") => "No room",
        Some("damaged") => "Didn’t pass its check",
        Some("installer") => "Its installer failed",
        _ => "Couldn’t install",
    }
}

/// What Chief says over the plans, and what the way on from there is called.
#[derive(Debug, PartialEq)]
pub struct Says {
    pub words: String,
    pub go: &'static str,
    /// Something answers now, or is on its way: going on isn't giving up.
    pub enough: bool,
    /// It wants something of the person: said before anything else is.
    pub wants: bool,
}

/// While the plans aren't known yet. `here`: this computer, as "this Mac".
pub fn looking(here: &str) -> String {
    format!("I’m looking at what’s on {here}.")
}

/// Each plan by its name, what runs it and how it stands; `found` of them were signed in to before.
pub fn says(plans: &[(&str, &str, Stand)], found: usize, here: &str) -> Says {
    let names = |is: Stand| plans.iter().filter(move |(.., stand)| *stand == is).map(|(name, ..)| *name).collect::<Vec<_>>();
    let ready = names(Stand::SignedIn);
    let browser = names(Stand::Browser);
    let mut coming = plans.iter().filter(|(.., stand)| *stand == Stand::Coming).map(|(_, runs, _)| *runs).collect::<Vec<_>>();
    coming.dedup();
    let stopped = plans.iter().find_map(|(.., stand)| match stand { Stand::Stopped(why) => Some(*why), _ => None });
    let (is, it, its) = if coming.len() > 1 { ("are", "them", "their way") } else { ("is", "it", "its way") };
    let words = if let Some(why) = stopped {
        let enough = if ready.is_empty() { String::new() } else { format!(" {}, so you can start without it.", are_ready(&ready)) };
        format!("{why}{enough}")
    } else if let Some(name) = browser.first() {
        format!("Sign in to {name} in your browser. I’ll see it here when you’re done.")
    } else if !coming.is_empty() {
        let comes = format!("{} {is} on {its}", all(&coming));
        if ready.is_empty() {
            let opens = if coming.len() > 1 { "each sign-in opens by itself" } else { "its sign-in opens by itself once it’s here" };
            format!("{comes}. Go on meanwhile: {opens}.")
        } else {
            format!("{}, and {comes}. You don’t have to wait for {it}.", are_ready(&ready))
        }
    } else {
        match (ready.len(), ready.len() <= found) {
            (0, _) => "Which of these do you have? Sign in to one and we can start.".to_owned(),
            (1, true) => format!("You’re signed in to one of these on {here} already. That’s enough to start."),
            (1, false) => format!("{}. That’s enough to start.", are_ready(&ready)),
            (many, true) => format!("You’re signed in to {} of these on {here} already. Add others now, or whenever you like.", number(many)),
            (_, false) => format!("{}. Add others now, or whenever you like.", are_ready(&ready)),
        }
    };
    let comes = !coming.is_empty() || !browser.is_empty();
    Says { words, go: if !ready.is_empty() { "Start" } else if comes { "Go On" } else { "Skip for Now" }, enough: comes || !ready.is_empty(), wants: stopped.is_some() || !browser.is_empty() }
}

fn are_ready(names: &[&str]) -> String {
    match names {
        [name] => format!("{name} is ready"),
        [_, _] | [_, _, _] => format!("{} are ready", all(names)),
        more => { let number = number(more.len()); format!("{}{} of these are ready", number[..1].to_uppercase(), &number[1..]) }
    }
}

fn all(names: &[&str]) -> String {
    match names {
        [before @ .., last] if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => names.concat(),
    }
}

fn number(count: usize) -> String {
    ["none", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"].get(count).map_or_else(|| count.to_string(), |word| (*word).to_owned())
}

const GLOBAL: &str = "Global";
const CHINA: &str = "China";
const REGIONS: [(&str, &str); 5] = [("-cn", CHINA), ("-global", GLOBAL), ("-intl", GLOBAL), ("-ams", "Europe"), ("-sgp", "Singapore")];
const KINDS: [(&str, &str); 4] = [("-coding-plan", "Coding Plan"), ("-token-plan", "Token Plan"), ("-step-plan", "Step Plan"), ("-code-plan", "Code Plan")];
const MAKERS: [(&str, &str); 13] = [
    ("alibaba", "Alibaba"),
    ("kimi", "Kimi"),
    ("kuae-cloud", "KUAE Cloud"),
    ("minimax", "MiniMax"),
    ("scnet", "SCNet"),
    ("stepfun", "StepFun"),
    ("stepfun-ai", "StepFun"),
    ("tencent", "Tencent"),
    ("umans-ai", "Umans"),
    ("volcengine", "Volcengine"),
    ("xiaomi", "Xiaomi"),
    ("zai", "Z.AI"),
    ("zhipuai", "Zhipu"),
];

/// A plan that comes with a key, by its id: who sells it, which plan, and where, as far as said.
struct Keyed<'a> {
    maker: Cow<'a, str>,
    kind: &'static str,
    region: Option<&'a str>,
}

impl<'a> Keyed<'a> {
    fn of(account: &Account<'a>) -> Option<Self> {
        let cut = |id: &'a str| REGIONS.iter().find_map(|(end, region)| Some((id.strip_suffix(end)?, Some(*region)))).unwrap_or((id, None));
        let (plan, region) = cut(account.id);
        let (maker, kind) = KINDS.iter().find_map(|(end, kind)| Some((plan.strip_suffix(end)?, *kind)))?;
        // (`minimax-cn-coding-plan`)
        let (maker, before) = cut(maker);
        // What's in brackets after its name is a region, or a site.
        let named = account.name.rsplit_once('(').map(|(_, end)| end.trim_end_matches(')')).filter(|word| !word.is_empty() && !word.contains('.'));
        let named = named.map(|word| if word == "International" { GLOBAL } else { word });
        let name = match MAKERS.iter().find(|(id, _)| *id == maker) {
            Some((_, name)) => Cow::Borrowed(*name),
            None => {
                let name = account.name.split(" (").next().unwrap_or(account.name);
                KINDS.iter().find_map(|(_, kind)| name.strip_suffix(kind)).map_or(name, str::trim_end).into()
            }
        };
        Some(Self { maker: name, kind, region: region.or(before).or(named) })
    }
}

// (Until the app's first run goes.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Placement {
    First(u8),
    More(u8),
    Keys,
}

pub struct Row<'a> {
    pub name: &'a str,
    pub placement: Placement,
    pub program: &'a str,
}

pub fn row<'a>(agent: bool, id: &'a str, name: &'a str, plan: bool) -> Option<Row<'a>> {
    use Placement::*;
    let (name, placement) = match (agent, id) {
        (true, "claude-code") => ("Claude", First(0)),
        (true, "codex-cli") => ("ChatGPT", First(1)),
        (true, "cursor") => ("Grok Build", First(2)),
        (false, "github-copilot") => ("GitHub Copilot", First(3)),
        (false, "gitlab") => ("GitLab Duo", More(0)),
        (false, "opencode-go") => ("OpenCode Go", More(1)),
        (false, "opencode") => ("OpenCode Zen", More(2)),
        (false, "poe") => ("Poe", More(3)),
        (false, "xai") if plan => ("SuperGrok", More(4)),
        (true, "antigravity") => ("Antigravity", More(5)),
        (true, "opencode-agent") | (false, "github-work-queue" | "claude-agent") => return None,
        (false, "openai" | "anthropic") if plan => return None,
        _ if plan => (name, More(6)),
        _ => (name, Keys),
    };
    Some(Row { name, placement, program: if agent { id } else { "opencode-agent" } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &'static str) -> Account<'static> {
        Account { agent: true, id, name: id, plan: true }
    }

    fn provider(id: &'static str, name: &'static str, plan: bool) -> Account<'static> {
        Account { agent: false, id, name, plan }
    }

    #[test]
    fn each_plan_is_there_once_with_what_runs_it() {
        let accounts = [
            provider("poe", "Poe", true),
            provider("opencode", "OpenCode", true),
            provider("github-copilot", "GitHub Copilot", true),
            provider("openai", "OpenAI", true),
            provider("anthropic", "Anthropic", true),
            provider("xai", "xAI", true),
            provider("github-work-queue", "GitHub", true),
            provider("google-ai-plan", "Google AI Ultra plan", true),
            provider("litellm", "LiteLLM", true),
            agent("newagent"),
            agent("antigravity"),
            agent("opencode-agent"),
            agent("claude-code"),
            agent("cursor"),
            agent("codex-cli"),
        ];
        let plans = plans(&accounts);
        assert_eq!(plans.tiles.iter().map(|tile| (tile.name, tile.runs, accounts[tile.at].id)).collect::<Vec<_>>(), [
            ("ChatGPT", "Codex", "codex-cli"),
            ("Claude", "Claude Code", "claude-code"),
            ("Grok", "Grok Build", "cursor"),
            ("Google AI", "Antigravity", "antigravity"),
            ("GitHub Copilot", "OpenCode", "github-copilot"),
            ("OpenCode Zen", "OpenCode", "opencode"),
            ("Poe", "OpenCode", "poe"),
            ("newagent", "newagent", "newagent"),
        ]);
        assert_eq!(["claude-code@work", "github-copilot", "openrouter"].map(agent_of), [Some("Claude Code"), Some("GitHub Copilot"), None]);
        // An older SuperGrok's own way in is there, but no second Grok beside Grok Build's; nor is a
        // provider with a page to sign in on a plan by that.
        assert_eq!(plans.others.iter().map(|at| accounts[*at].id).collect::<Vec<_>>(), ["litellm", "xai"]);
        assert!(plans.makers.is_empty());
    }

    #[test]
    fn chief_says_what_is_there_what_comes_and_what_is_enough() {
        use Stand::*;
        const PLANS: [(&str, &str); 4] = [("ChatGPT", "Codex"), ("Claude", "Claude Code"), ("Grok", "Grok Build"), ("GitHub Copilot", "OpenCode")];
        let why = "Grok Build couldn’t be downloaded. Check the connection, then try again.";
        for (stands, found, words, go) in [
            ([SignedOut; 4], 0, "Which of these do you have? Sign in to one and we can start.", "Skip for Now"),
            ([SignedIn, SignedOut, SignedOut, SignedOut], 1, "You’re signed in to one of these on this Mac already. That’s enough to start.", "Start"),
            ([SignedIn, SignedIn, SignedOut, SignedOut], 2, "You’re signed in to two of these on this Mac already. Add others now, or whenever you like.", "Start"),
            // Signed in to since.
            ([SignedOut, SignedIn, SignedOut, SignedOut], 0, "Claude is ready. That’s enough to start.", "Start"),
            ([SignedIn, SignedIn, SignedOut, SignedOut], 1, "ChatGPT and Claude are ready. Add others now, or whenever you like.", "Start"),
            ([SignedIn; 4], 1, "Four of these are ready. Add others now, or whenever you like.", "Start"),
            ([SignedIn, SignedIn, Coming, SignedOut], 2, "ChatGPT and Claude are ready, and Grok Build is on its way. You don’t have to wait for it.", "Start"),
            ([SignedIn, SignedOut, Coming, Coming], 1, "ChatGPT is ready, and Grok Build and OpenCode are on their way. You don’t have to wait for them.", "Start"),
            ([SignedOut, Coming, SignedOut, SignedOut], 0, "Claude Code is on its way. Go on meanwhile: its sign-in opens by itself once it’s here.", "Go On"),
            ([SignedOut, Coming, Coming, SignedOut], 0, "Claude Code and Grok Build are on their way. Go on meanwhile: each sign-in opens by itself.", "Go On"),
            ([SignedIn, Browser, Coming, SignedOut], 1, "Sign in to Claude in your browser. I’ll see it here when you’re done.", "Start"),
            ([SignedOut, Browser, SignedOut, SignedOut], 0, "Sign in to Claude in your browser. I’ll see it here when you’re done.", "Go On"),
            ([SignedOut, SignedOut, Stopped(why), SignedOut], 0, "Grok Build couldn’t be downloaded. Check the connection, then try again.", "Skip for Now"),
            ([SignedIn, SignedIn, Stopped(why), SignedOut], 2, "Grok Build couldn’t be downloaded. Check the connection, then try again. ChatGPT and Claude are ready, so you can start without it.", "Start"),
        ] {
            let plans: Vec<_> = PLANS.iter().zip(stands).map(|((name, runs), stand)| (*name, *runs, stand)).collect();
            let wants = stands.iter().any(|stand| matches!(stand, Browser | Stopped(_)));
            assert_eq!(says(&plans, found, "this Mac"), Says { words: words.into(), go, enough: go != "Skip for Now", wants }, "{stands:?}");
        }
    }

    #[test]
    fn a_plan_with_a_key_is_under_who_sells_it() {
        let accounts = [
            provider("zhipuai-coding-plan", "Zhipu AI Coding Plan", false),
            provider("zai", "Z.AI", false),
            provider("zai-coding-plan", "Z.AI Coding Plan", false),
            provider("alibaba-coding-plan", "Alibaba Coding Plan", false),
            provider("alibaba-coding-plan-cn", "Alibaba Coding Plan (China)", false),
            provider("alibaba-token-plan", "Alibaba Token Plan", false),
            provider("alibaba-token-plan-cn", "Alibaba Token Plan (China)", false),
            provider("kimi-code-plan-cn", "Kimi For Coding (kimi.com)", false),
            provider("kimi-code-plan-global", "Kimi For Coding (kimi.ai)", false),
            provider("minimax-cn-coding-plan", "MiniMax Token Plan (minimax.cn)", false),
            provider("minimax-coding-plan", "MiniMax Token Plan (minimax.io)", false),
            provider("stepfun-ai-step-plan", "StepFun Step Plan (Global)", false),
            provider("stepfun-step-plan", "StepFun Step Plan (China)", false),
            provider("tencent-coding-plan", "Tencent Coding Plan (China)", false),
            provider("tencent-token-plan", "Tencent Token Plan", false),
            provider("tencent-token-plan-intl", "Tencent Token Plan (International)", false),
            provider("xiaomi-token-plan-ams", "Xiaomi Token Plan (Europe)", false),
            provider("xiaomi-token-plan-cn", "Xiaomi Token Plan (China)", false),
            provider("xiaomi-token-plan-sgp", "Xiaomi Token Plan (Singapore)", false),
            provider("umans-ai-coding-plan", "Umans AI Coding Plan", false),
            provider("acme-labs-coding-plan", "Acme Labs Coding Plan", false),
            provider("openrouter", "OpenRouter", false),
            provider("anthropic", "Anthropic", false),
        ];
        let plans = plans(&accounts);
        let ways = |name: &str| {
            let maker = plans.makers.iter().find(|maker| maker.name == name).unwrap();
            maker.ways.iter().map(|way| (way.kind, way.region, accounts[way.at].id)).collect::<Vec<_>>()
        };
        assert_eq!(plans.makers.iter().map(|maker| maker.name.as_ref()).collect::<Vec<_>>(), ["Acme Labs", "Alibaba", "Kimi", "MiniMax", "StepFun", "Tencent", "Umans", "Xiaomi", "Z.AI", "Zhipu"]);
        assert_eq!(ways("Alibaba"), [
            ("Coding Plan", Some("Global"), "alibaba-coding-plan"),
            ("Coding Plan", Some("China"), "alibaba-coding-plan-cn"),
            ("Token Plan", Some("Global"), "alibaba-token-plan"),
            ("Token Plan", Some("China"), "alibaba-token-plan-cn"),
        ]);
        assert_eq!(ways("Kimi"), [("Code Plan", Some("Global"), "kimi-code-plan-global"), ("Code Plan", Some("China"), "kimi-code-plan-cn")]);
        assert_eq!(ways("MiniMax"), [("Coding Plan", Some("Global"), "minimax-coding-plan"), ("Coding Plan", Some("China"), "minimax-cn-coding-plan")]);
        assert_eq!(ways("StepFun"), [("Step Plan", Some("Global"), "stepfun-ai-step-plan"), ("Step Plan", Some("China"), "stepfun-step-plan")]);
        assert_eq!(ways("Tencent"), [
            ("Coding Plan", Some("China"), "tencent-coding-plan"),
            ("Token Plan", Some("Global"), "tencent-token-plan-intl"),
            ("Token Plan", Some("China"), "tencent-token-plan"),
        ]);
        assert_eq!(ways("Xiaomi"), [
            ("Token Plan", Some("Europe"), "xiaomi-token-plan-ams"),
            ("Token Plan", Some("Singapore"), "xiaomi-token-plan-sgp"),
            ("Token Plan", Some("China"), "xiaomi-token-plan-cn"),
        ]);
        assert_eq!(ways("Zhipu"), [("Coding Plan", None, "zhipuai-coding-plan")]);
        // A key that isn't a plan's is one of the others.
        assert_eq!(plans.others.iter().map(|at| accounts[*at].id).collect::<Vec<_>>(), ["anthropic", "openrouter", "zai"]);
        assert!(plans.tiles.is_empty());
    }
}
