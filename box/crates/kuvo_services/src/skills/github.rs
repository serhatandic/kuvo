//! Asking GitHub for a skill: with the computer's own GitHub sign-in where it has one, without it
//! where that's turned down, and what GitHub says of its limit and when that ends.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use http::{HeaderMap, StatusCode, header};
use zeroize::Zeroizing;

use super::{library::limited_bytes, store::{SkillFailure, SkillFailureReason}};
use crate::github_cli;

pub(super) const API: &str = "https://api.github.com";
pub(super) const RAW: &str = "https://raw.githubusercontent.com";

/// How long a sign-in read from GitHub CLI is used before it's read again.
const KEPT: Duration = Duration::from_secs(60);
/// The wait where GitHub gives no time, as its documentation asks for.
const UNSAID: i64 = 60_000;
/// (GitHub's longest limit is an hour; a time further off than this isn't one.)
const LONGEST: i64 = 24 * 60 * 60 * 1000;

type Token = Zeroizing<String>;

/// The GitHub sign-in sent along. It has no `Debug`, so it can't be printed.
pub(super) enum SignIn {
    /// None: somewhere else than GitHub is asked (a test's stand-in).
    Without,
    /// GitHub CLI's on this computer, and when it was read.
    Computer(Mutex<Option<(Option<Token>, Instant)>>),
    #[cfg(test)]
    Fixed(Mutex<Option<Token>>),
}

impl SignIn {
    /// The computer's sign-in, only where it's GitHub itself that's asked.
    pub fn for_endpoints(api: &str, raw: &str) -> Self {
        if api == API && raw == RAW { Self::Computer(Mutex::default()) } else { Self::Without }
    }

    #[cfg(test)]
    pub fn fixed(token: &str) -> Self {
        Self::Fixed(Mutex::new(Some(Zeroizing::new(token.to_owned()))))
    }

    async fn held(&self) -> Option<Token> {
        match self {
            Self::Without => None,
            Self::Computer(kept) => {
                let known = kept.lock().ok().and_then(|kept| kept.as_ref().filter(|(_, at)| at.elapsed() < KEPT).map(|(token, _)| token.clone()));
                if let Some(token) = known { return token; }
                let token = github_cli::token().await;
                if let Ok(mut kept) = kept.lock() { *kept = Some((token.clone(), Instant::now())); }
                token
            }
            #[cfg(test)]
            Self::Fixed(token) => token.lock().unwrap().clone(),
        }
    }

    /// GitHub doesn't know it (any more): not sent again until it's read again.
    fn turned_down(&self) {
        match self {
            Self::Without => {}
            Self::Computer(kept) => if let Ok(mut kept) = kept.lock() { *kept = Some((None, Instant::now())); },
            #[cfg(test)]
            Self::Fixed(token) => *token.lock().unwrap() = None,
        }
    }
}

enum Said {
    Answered(reqwest::Response),
    /// A 403 that isn't its limit: this repository isn't for who asked.
    Forbidden,
}

/// Which of GitHub's two places is asked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asking { Api, File }

pub(super) async fn get(client: &reqwest::Client, sign_in: &SignIn, url: &str, asking: Asking) -> Result<reqwest::Response, SkillFailure> {
    super::look::check_link(url).await?;
    if let Some(token) = sign_in.held().await {
        match ask(client, url, asking, Some(&token)).await? {
            Said::Answered(answer) if answer.status() == StatusCode::UNAUTHORIZED => sign_in.turned_down(),
            // (A file's 404 is also what a sign-in GitHub doesn't take gets.)
            Said::Answered(answer) if asking == Asking::File && answer.status() == StatusCode::NOT_FOUND => {}
            Said::Answered(answer) => return Ok(answer),
            Said::Forbidden => {}
        }
    }
    match ask(client, url, asking, None).await? {
        Said::Answered(answer) => Ok(answer),
        Said::Forbidden => Err(SkillFailure::new(422, "GitHub doesn’t let Kuvo read that repository.")),
    }
}

async fn ask(client: &reqwest::Client, url: &str, asking: Asking, token: Option<&Token>) -> Result<Said, SkillFailure> {
    let mut request = client.get(url).header(header::USER_AGENT, "Kuvo Code");
    if asking == Asking::Api { request = request.header(header::ACCEPT, "application/vnd.github+json"); }
    // (`bearer_auth` marks it sensitive, and it's dropped where a redirect leaves this host.)
    if let Some(token) = token { request = request.bearer_auth(token.as_str()); }
    let answer = request.send().await.map_err(unreached)?;
    let status = answer.status();
    if status != StatusCode::FORBIDDEN && status != StatusCode::TOO_MANY_REQUESTS { return Ok(Said::Answered(answer)); }
    let now = kuvo_store::now_ms();
    let told = limit_ends(answer.headers(), now);
    let limited = status == StatusCode::TOO_MANY_REQUESTS || told.is_some() || {
        let words = limited_bytes(answer, 16 * 1024).await.unwrap_or_default();
        String::from_utf8_lossy(&words).to_ascii_lowercase().contains("rate limit")
    };
    if limited { Err(limit(told.unwrap_or(now + UNSAID), now)) } else { Ok(Said::Forbidden) }
}

/// GitHub not answering at all, apart from it answering badly.
fn unreached(_: reqwest::Error) -> SkillFailure {
    SkillFailure::new(502, "Kuvo couldn’t reach GitHub. Check this computer’s connection, then try again.").because(SkillFailureReason::GitHubUnreached)
}

/// When GitHub says its limit ends, in milliseconds; `None` where it says nothing of one.
fn limit_ends(headers: &HeaderMap, now: i64) -> Option<i64> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<i64>().ok();
    let after = number("retry-after").map(|secs| now.saturating_add(secs.saturating_mul(1000)));
    let used_up = number("x-ratelimit-remaining") == Some(0);
    let reset = || used_up.then(|| number("x-ratelimit-reset").map_or(now + UNSAID, |secs| secs.saturating_mul(1000)));
    // (A time gone by, or far off, is this computer's clock being wrong.)
    after.or_else(reset).map(|at| if at > now && at - now <= LONGEST { at } else { now + UNSAID })
}

fn limit(until: i64, now: i64) -> SkillFailure {
    // (In minutes, for an app that doesn't read the time: the time itself is in the person's own
    // clock, which only the app knows.)
    let minutes = (until - now).div_euclid(60_000) + i64::from((until - now).rem_euclid(60_000) > 0);
    let wait = if minutes <= 1 { "in a minute".to_owned() } else { format!("in {minutes} minutes") };
    SkillFailure::new(503, format!("GitHub isn’t taking more requests from this computer right now. Try again {wait}."))
        .because(SkillFailureReason::GitHubLimit { until })
}
