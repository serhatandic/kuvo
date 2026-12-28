//! The agent's own reason on each kind of card that asks for a yes: a usual one, a long and a short
//! one, in Turkish and in Arabic, and none, in a wide and a narrow window.
use super::*;
use kuvo::stand_in::proposals::{Proposal, ask};
use serde_json::{Value, json};

const CHAT: &str = "ses_dark";

const fn wide(slug: &'static str) -> Screen {
    Screen { slug, width: 1280., height: 820., session: Some(CHAT), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None }
}

const fn narrow(slug: &'static str) -> Screen {
    Screen { width: 560., ..wide(slug) }
}

pub(super) static SCREENS: &[Screen] = &[
    wide("reason-project"), wide("reason-reset"), wide("reason-move"), wide("reason-setting"), wide("reason-job"), wide("reason-bot"),
    wide("reason-team"), wide("reason-delete"), wide("reason-skill"), wide("reason-service"), wide("reason-report"),
    wide("reason-project-none"), wide("reason-move-none"), wide("reason-setting-none"), wide("reason-job-none"),
    wide("reason-project-long"), wide("reason-move-short"), wide("reason-move-turkish"), wide("reason-move-arabic"),
    narrow("reason-project-long-narrow"), narrow("reason-reset-long-narrow"), narrow("reason-move-long-narrow"), narrow("reason-setting-long-narrow"),
    narrow("reason-job-long-narrow"), narrow("reason-bot-long-narrow"), narrow("reason-team-long-narrow"), narrow("reason-delete-long-narrow"),
    narrow("reason-skill-long-narrow"), narrow("reason-service-long-narrow"), narrow("reason-report-long-narrow"),
    narrow("reason-move-short-narrow"), narrow("reason-move-turkish-narrow"), narrow("reason-move-arabic-narrow"), narrow("reason-move-none-narrow"),
];

/// Longer than two lines anywhere, as long as a box keeps.
const LONG: &str = "The checkout tests need a clean copy of the shop, because the one you work in has changes that make two of them fail, and I can’t tell those apart from the failures you asked me to look for since Friday.";

pub(super) fn stage(stand_in: &StandIn, slug: &str) {
    let mut parts = slug.trim_start_matches("reason-").trim_end_matches("-narrow").split('-');
    let (kind, which) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let proposal = |which: Proposal| {
        stand_in.proposing(CHAT, which, NOW);
        ask(which, CHAT)
    };
    let (mut card, usual) = match kind {
        "project" => (kuvo::stand_in::project_ask(false), "To try the sync without touching your own copy."),
        "reset" => (reset(), "The release tests stop halfway without it."),
        "move" => (proposal(Proposal::Move), "The full test run takes about an hour, and studio-mini stays on."),
        "setting" => (proposal(Proposal::Setting), "You asked to stop being asked about every edit."),
        "job" => (proposal(Proposal::BotJob), "You missed three failed tests in its posts this week."),
        "bot" => (proposal(Proposal::Bot), "None of your bots reads what was merged."),
        "team" => (proposal(Proposal::BotTeam), "One bot for all three would mix up its notes."),
        "delete" => (proposal(Proposal::BotDelete), "Digest has done its work since November."),
        "skill" => (proposal(Proposal::SkillFrom), "You asked for release notes in the same form each time."),
        "service" => (proposal(Proposal::ServiceCommand), "To read the orders table without a copy of it."),
        _ => (proposal(Proposal::Report), "It came back after both updates."),
    };
    card["session"] = json!(CHAT);
    let why = match which {
        "none" => None,
        "long" => Some(LONG),
        "short" => Some("It stays on."),
        "turkish" => Some("Ödeme testleri yaklaşık bir saat sürüyor; İzmir’deki bilgisayar gece de açık kalıyor."),
        "arabic" => Some("تستغرق اختبارات الدفع نحو ساعة، ويبقى studio-mini قيد التشغيل طوال الليل."),
        _ => Some(usual),
    };
    if !card["shown"].is_object() { card["shown"] = json!({}); }
    if card["proposal"].is_object() { card["proposal"].as_object_mut().expect("a proposal").remove("reason"); }
    if let Some(why) = why { card["shown"]["why"] = json!(why); }
    stand_in.set_asks(CHAT, vec![card]);
}

fn reset() -> Value {
    let mut card = kuvo::stand_in::project_ask(false);
    card["title"] = json!("Scout asks to use a reset");
    card["message"] = json!("Use 1 of Codex's 2 available rate-limit resets.");
    card["shown"] = json!({ "about": "reset" });
    card["choices"].as_array_mut().expect("its answers").remove(1);
    card["choices"][0]["title"] = json!("Use Reset");
    card
}
