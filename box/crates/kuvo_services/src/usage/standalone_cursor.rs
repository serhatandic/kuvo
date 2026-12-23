//! Cursor's plan, read with the account's own sign-in.
use super::*;

impl Readers {
    pub(super) async fn cursor_call(
        &self,
        method: &str,
        access: &str,
        at: u64,
    ) -> Result<(u16, Value, Option<u64>), Problem> {
        let official = format!("https://api2.cursor.sh/aiserver.v1.DashboardService/{method}");
        let fixture = format!("cursor/{method}");
        self.send(
            self.client
                .post(self.endpoint(&fixture, &official))
                .bearer_auth(access)
                .header("Connect-Protocol-Version", "1")
                .json(&json!({})),
            if method == "GetCurrentPeriodUsage" {
                "Grok Build's usage reader"
            } else {
                "Grok Build's plan details"
            },
            at,
        )
        .await
    }
    pub(super) fn cursor_hold(state: &mut CursorSignIn, retry: Option<u64>, at: u64) -> Problem {
        state.held = state
            .held
            .max(retry.unwrap_or(at + super::super::readings::REFRESH_INTERVAL_MS));
        Problem {
            kind: ProblemKind::RateLimited,
            reason: None,
            message: "Grok Build is turning reads away for now.".into(),
            until: retry.map(|_| state.held),
            unknown: false,
        }
    }
    pub(super) async fn cursor_access(
        &self,
        state: &mut CursorSignIn,
        key: &str,
        at: u64,
        fresh: bool,
    ) -> Result<String, Problem> {
        if state.refused {
            return Err(problem(
                ProblemKind::Expired,
                "Grok Build turned its sign-in away: sign in to Grok Build again in Settings › Accounts.",
            ));
        }
        if state.held > at {
            return Err(Self::cursor_hold(state, Some(state.held), at));
        }
        if !fresh
            && state.until > at
            && let Some(token) = &state.access
        {
            return Ok(token.clone());
        }
        let (status, body, retry) = self
            .send(
                self.client
                    .post(self.endpoint(
                        "cursor/exchange",
                        "https://api2.cursor.sh/auth/exchange_user_api_key",
                    ))
                    .bearer_auth(key)
                    .json(&json!({})),
                "Grok Build's sign-in exchange",
                at,
            )
            .await?;
        if matches!(status, 400 | 401 | 403) {
            state.refused = true;
            return Err(problem(
                ProblemKind::Expired,
                "Grok Build turned its sign-in away: sign in to Grok Build again in Settings › Accounts.",
            ));
        }
        if status == 429 {
            return Err(Self::cursor_hold(state, retry, at));
        }
        if !(200..300).contains(&status) {
            return Err(Problem::refused("Grok Build's sign-in exchange", status));
        }
        let access = str_at(&body["accessToken"])
            .ok_or_else(|| Problem::changed("Grok Build's sign-in exchange"))?
            .to_owned();
        state.until = claims(Some(&access))
            .and_then(|v| number(&v["exp"]))
            .map(|n| (n * 1000.0) as u64)
            .unwrap_or(0)
            .saturating_sub(5 * MINUTE);
        state.access = Some(access.clone());
        Ok(access)
    }
    /// One of the calls a reading can do without: `None` when it wasn't answered, which never
    /// means that what it would have said is gone.
    pub(super) async fn cursor_optional(
        &self,
        state: &mut CursorSignIn,
        method: &str,
        access: &str,
        at: u64,
    ) -> Option<Value> {
        if state.held > at {
            return None;
        }
        match self.cursor_call(method, access, at).await {
            Ok((429, _, retry)) => {
                Self::cursor_hold(state, retry, at);
                None
            }
            Ok((status, body, _)) if (200..300).contains(&status) => Some(body),
            _ => None,
        }
    }
    /// The same from Cursor's website.
    pub(super) async fn cursor_website(
        &self,
        state: &mut CursorSignIn,
        path: &str,
        user: &str,
        access: &str,
        at: u64,
        query: bool,
    ) -> Option<Value> {
        let official = format!("https://cursor.com{path}");
        let fixture = format!("cursor{}", path.strip_prefix("/api").unwrap_or(path));
        let mut request = self.client.get(self.endpoint(&fixture, &official)).header(
            "Cookie",
            format!("WorkosCursorSessionToken={user}%3A%3A{access}"),
        );
        if query {
            request = request.query(&[("user", user)]);
        }
        if state.held > at {
            return None;
        }
        match self.send(request, "Grok Build's web usage reader", at).await {
            Ok((429, _, retry)) => {
                Self::cursor_hold(state, retry, at);
                None
            }
            Ok((status, body, _)) if (200..300).contains(&status) => Some(body),
            _ => None,
        }
    }
    pub(super) async fn cursor_read(
        &self,
        account: &Account,
        key: &str,
        at: u64,
        explicit: bool,
    ) -> Result<Plan, Problem> {
        let sign = self.cursor_sign_in_state(account).await;
        let gate = sign.lock().await.read_gate.clone();
        let _reading = gate.lock().await;
        let mut state = sign.lock().await;
        if state.mark != account.sign_in {
            return Err(Problem::changed("Grok Build's sign-in"));
        }
        let mut access = self.cursor_access(&mut state, key, at, false).await?;
        let (mut status, mut usage, mut retry) = self
            .cursor_call("GetCurrentPeriodUsage", &access, at)
            .await?;
        if matches!(status, 401 | 403) {
            access = self.cursor_access(&mut state, key, at, true).await?;
            (status, usage, retry) = self
                .cursor_call("GetCurrentPeriodUsage", &access, at)
                .await?;
            if matches!(status, 401 | 403) {
                return Err(problem(
                    ProblemKind::Expired,
                    "Grok Build turned its sign-in away: sign in to Grok Build again in Settings › Accounts.",
                ));
            }
        }
        if status == 429 {
            return Err(Self::cursor_hold(&mut state, retry, at));
        }
        if !(200..300).contains(&status) {
            return Err(Problem::refused("Grok Build's usage reader", status));
        }
        if !usage.is_object()
            || (!usage.as_object().is_some_and(|obj| obj.is_empty())
                && !usage["enabled"].is_boolean()
                && !usage["planUsage"].is_object())
        {
            return Err(Problem::changed("Grok Build's usage reader"));
        }
        let user = jwt_subject(&access).map(|s| s.split('|').nth(1).unwrap_or(&s).to_owned());
        let who = user.as_deref().map(|s| identity("cursor", s));
        // A paid-to-paid plan change may leave usage and the credential unchanged.
        // Read the name with the meter, honoring the reader's ordinary rate-limit hold.
        let info = self.cursor_optional(&mut state, "GetPlanInfo", &access, at).await;
        let info_unread = info.as_ref().is_none_or(|value| !value.is_object());
        let info = info.unwrap_or_default();
        let name = str_at(&info["planInfo"]["planName"]);
        // The dashboard can omit GetPlanInfo while still reporting percentage placeholders.
        // In that case use its membership answer before treating percentages as allowance.
        let summary = if explicit && name.is_none() && usage["enabled"] != false {
            if let Some(user) = user.as_deref() {
                self.cursor_website(&mut state, "/api/usage-summary", user, &access, at, false)
                    .await
            } else {
                None
            }
        } else {
            None
        };
        let membership = summary.as_ref().and_then(|s| str_at(&s["membershipType"]));
        let mut facts = Facts {
            plan: cursor_plan_label(name, membership),
            cursor_merged: (!info_unread).then_some(info["isMerged"] == true),
            ..Default::default()
        };
        if free_plan(facts.plan.as_deref()) {
            facts.no_allowance = Some(true);
            return Ok((vec![], facts, who));
        }
        if usage["enabled"] == false {
            return Ok((
                vec![],
                Facts {
                    no_allowance: facts.plan.is_none().then_some(true),
                    plan: facts.plan,
                    problem: Some(problem(
                        ProblemKind::Ended,
                        "Its Grok Build plan isn't active now.",
                    )),
                    ..Default::default()
                },
                who,
            ));
        }
        let p = &usage["planUsage"];
        let limit = number(&p["limit"]);
        // An explicitly zero cap with no named plan or positive model usage is not a plan.
        if facts.plan.is_none()
            && limit == Some(0.)
            && positive(&usage["spendLimitUsage"]["individualLimit"]).is_none()
            && positive(&usage["spendLimitUsage"]["pooledLimit"]).is_none()
            && ["totalPercentUsed", "autoPercentUsed", "apiPercentUsed"]
                .iter()
                .all(|key| number(&p[*key]).unwrap_or(0.) == 0.)
        {
            facts.no_allowance = Some(true);
            return Ok((vec![], facts, who));
        }
        let total = number(&p["totalPercentUsed"]);
        let auto = number(&p["autoPercentUsed"]);
        let api = number(&p["apiPercentUsed"]);
        let spent = number(&p["totalSpend"]).unwrap_or(
            limit.unwrap_or(0.0) - number(&p["remaining"]).unwrap_or(limit.unwrap_or(0.0)),
        );
        let pools = auto
            .zip(api)
            .is_some_and(|(a, b)| a >= 0.0 && b >= 0.0 && (a > 0.0 || b > 0.0 || spent == 0.0));
        let extra = &usage["spendLimitUsage"];
        let team_by_shape = extra["limitType"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("team"))
            || positive(&extra["pooledLimit"]).is_some();
        let team = name.is_some_and(|s| s.eq_ignore_ascii_case("team")) || team_by_shape;
        let (minutes, reset) = cycle(
            number(&usage["billingCycleStart"]).map(|n| n as u64),
            number(&usage["billingCycleEnd"]).map(|n| n as u64),
            30 * 1440,
        );
        let mut windows = vec![];
        // A call that may hold a limit this reading lacks wasn't answered: the limit isn't
        // gone, it's unread, so the reading is partial.
        let mut unread;
        let missing_usage = !p.is_object() || (limit.is_none() && total.is_none() && !pools);
        // A team-shaped answer without a limit or model pools cannot be interpreted
        // as a percentage of a personal plan, even if it contains a total percent.
        let request_based_team = team_by_shape && p.is_object() && limit.is_none() && !pools;
        if missing_usage || request_based_team {
            let unavailable = cursor_request_words(name, missing_usage);
            if explicit && let Some(user) = user.as_deref() {
                let summary = if name.is_none() {
                    summary
                } else {
                    self.cursor_website(&mut state, "/api/usage-summary", user, &access, at, false)
                        .await
                };
                let requests = self
                    .cursor_website(&mut state, "/api/usage", user, &access, at, true)
                    .await;
                unread = summary.is_none() || info_unread;
                let requests_unread = requests.is_none();
                let (summary, requests) =
                    (summary.unwrap_or_default(), requests.unwrap_or_default());
                windows = match cursor_summary(&summary, &requests, at, &mut facts, unavailable) {
                    Err(_) if state.held > at => {
                        return Err({
                            let until = state.held;
                            Self::cursor_hold(&mut state, Some(until), at)
                        });
                    }
                    result => result?,
                };
                unread |= requests_unread && !windows.iter().any(|w| w.id == "total");
            } else {
                return Err(Problem::failed(ProblemReason::InvalidResponse, unavailable));
            }
        } else {
            if team && pools {
                if let Some(used) = total {
                    windows.push(percent("total", "Total usage", used, minutes, reset, at));
                }
            } else if team && let Some(cap) = limit.filter(|n| *n > 0.0) {
                windows.push(meter(
                    "total",
                    "Total usage",
                    usd(spent),
                    usd(cap),
                    Unit::Usd,
                    minutes,
                    reset,
                    at,
                ));
            } else if let Some(used) =
                total.or_else(|| limit.filter(|n| *n > 0.0).map(|cap| spent / cap * 100.0))
            {
                // (Only what Cursor said: with no total and no allowance, none is made up.)
                windows.push(percent("total", "Total usage", used, minutes, reset, at));
            }
            if facts.cursor_merged == Some(true) {
                // Unified Cursor/X/Grok billing has one included allowance and
                // separate prepaid credits. Do not display its legacy model pools.
                if !explicit {
                    facts.partial = true;
                    if windows.is_empty() {
                        return Err(Problem::changed("Grok Build's usage reader"));
                    }
                    return Ok((windows, facts, who));
                }
                let credits = self
                    .cursor_optional(&mut state, "GetComplatCreditBalance", &access, at)
                    .await
                    .unwrap_or_default();
                if credits.is_object() {
                    facts.balance = Some(Balance {
                        left: usd(number(&credits["usdRemainingCents"])
                            .unwrap_or(0.0)
                            .max(0.0)),
                        limit: None,
                        unit: Unit::Usd,
                    });
                }
                if let Some(user) = user.as_deref() {
                    let status = self
                        .cursor_website(
                            &mut state,
                            "/api/dashboard/v2/usage-status?scope=user",
                            user,
                            &access,
                            at,
                            false,
                        )
                        .await;
                    facts.partial = status.is_none();
                    let status = status.unwrap_or_default();
                    let monthly = &status["monthlyUsage"];
                    if status["availability"]
                        .as_str()
                        .is_none_or(|s| s == "available")
                        && monthly.is_object()
                        && monthly["additionalUsageOff"] != true
                        && number(&monthly["limitCents"]) != Some(0.0)
                    {
                        let used = usd(number(&monthly["usedCents"]).unwrap_or(0.0).max(0.0));
                        let (period, reset) = cycle(
                            iso(&monthly["periodStart"]),
                            iso(&monthly["resetsAt"]),
                            30 * 1440,
                        );
                        if let Some(limit) = positive(&monthly["limitCents"]) {
                            windows.push(meter(
                                "on_demand",
                                "On-demand",
                                used,
                                usd(limit),
                                Unit::Usd,
                                period,
                                reset,
                                at,
                            ));
                        } else {
                            facts.extras.push(Extra::Spent {
                                id: "on_demand".into(),
                                name: "On-demand".into(),
                                amount: used,
                                unit: Unit::Usd,
                                resets_at: reset,
                            });
                        }
                    }
                }
                if state.held > at {
                    facts.hold_until = Some(state.held);
                    facts.partial = true;
                }
                return Ok((windows, facts, who));
            }
            if facts.cursor_merged == Some(false) {
                cursor_model_pools(p, &mut windows, minutes, reset, at);
            }
            let (cap, fields, remaining): (f64, &[&str], Option<f64>) =
                if let Some(cap) = number(&extra["individualLimit"]) {
                    let team_spend = team_by_shape || positive(&extra["pooledUsed"]).is_some();
                    (
                        cap,
                        if team_spend {
                            &["individualUsed"]
                        } else {
                            &["individualUsed", "totalSpend"]
                        },
                        number(&extra["individualRemaining"]),
                    )
                } else if let Some(cap) = positive(&extra["pooledLimit"]) {
                    (cap, &["pooledUsed"], number(&extra["pooledRemaining"]))
                } else {
                    (0.0, &["individualUsed", "pooledUsed", "totalSpend"], None)
                };
            let spent = fields
                .iter()
                .filter_map(|field| number(&extra[*field]))
                .find(|n| *n > 0.0)
                .or_else(|| remaining.map(|left| (cap - left).max(0.0)))
                .or_else(|| fields.iter().find_map(|field| number(&extra[*field])));
            if let Some(spent) = spent
                && extra.is_object()
                && cap > 0.0
            {
                windows.push(meter(
                    "on_demand",
                    "On-demand",
                    usd(spent),
                    usd(cap),
                    Unit::Usd,
                    minutes,
                    reset,
                    at,
                ));
            } else if let Some(spent) = spent.filter(|n| *n > 0.0) {
                facts.extras.push(Extra::Spent {
                    id: "on_demand".into(),
                    name: "On-demand".into(),
                    amount: usd(spent),
                    unit: Unit::Usd,
                    resets_at: reset,
                });
            }
            if !explicit {
                facts.partial = true;
                if windows.is_empty() && facts.extras.is_empty() {
                    return Err(Problem::changed("Grok Build's usage reader"));
                }
                return Ok((windows, facts, who));
            }
            let grants = self
                .cursor_optional(&mut state, "GetCreditGrantsBalance", &access, at)
                .await
                .unwrap_or_default();
            let mut credit = if grants["hasCreditGrants"] == true {
                positive(&grants["totalCents"])
                    .zip(number(&grants["usedCents"]).filter(|n| *n >= 0.0))
                    .map_or(0.0, |(t, u)| (t - u).max(0.0))
            } else {
                0.0
            };
            // (Without the plan's details, a merged plan's on-demand limit isn't known of.)
            unread = info_unread;
            if let Some(user) = user.as_deref() {
                let stripe = self
                    .cursor_website(&mut state, "/api/auth/stripe", user, &access, at, false)
                    .await
                    .unwrap_or_default();
                credit += number(&stripe["customerBalance"])
                    .filter(|n| *n < 0.0)
                    .map_or(0.0, f64::abs);
                if team_by_shape {
                    let summary = self
                        .cursor_website(&mut state, "/api/usage-summary", user, &access, at, false)
                        .await;
                    unread |= summary.is_none();
                    let summary = summary.unwrap_or_default();
                    if !windows.iter().any(|w| w.id == "on_demand") && facts.extras.is_empty() {
                        let start = iso(&summary["billingCycleStart"]);
                        let end = iso(&summary["billingCycleEnd"]);
                        let (period, until) = if start.zip(end).is_some_and(|(s, e)| e > s) {
                            cycle(start, end, 30 * 1440)
                        } else {
                            (minutes, reset)
                        };
                        summary_on_demand(&summary, &mut windows, &mut facts, period, until, at);
                    }
                    facts.plan = cursor_plan_label(name, str_at(&summary["membershipType"]));
                }
            }
            unread &= !windows.iter().any(|w| w.id == "on_demand") && facts.extras.is_empty();
            if credit > 0.0 {
                facts.balance = Some(Balance {
                    left: usd(credit),
                    limit: None,
                    unit: Unit::Usd,
                });
            }
        }
        if free_plan(facts.plan.as_deref()) {
            return Ok((
                vec![],
                Facts {
                    plan: facts.plan,
                    no_allowance: Some(true),
                    ..Default::default()
                },
                who,
            ));
        }
        // This is Cursor's own dashboard pool, not a SuperGrok
        // plan's reading, which is xAI's own.
        if !explicit {
            facts.partial = true;
            if windows.is_empty() && facts.extras.is_empty() {
                return Err(Problem::changed("Grok Build's usage reader"));
            }
            return Ok((windows, facts, who));
        }
        let bot = self
            .cursor_optional(&mut state, "GetSandUsageStatus", &access, at)
            .await;
        unread |= bot.is_none();
        let bot = bot.unwrap_or_default();
        if bot["usesPooledEnterpriseAllowance"] != true
            && bot["hasNonZeroIncludedLimit"] != false
            && bot["includedLimitZero"] != true
            && let Some(pct) = number(&bot["usagePercent"]).filter(|n| *n >= 0.0)
        {
            let (minutes, reset) = cycle(
                iso(&bot["currentPeriodStart"]),
                iso(&bot["nextResetTimestampUtc"]),
                10080,
            );
            windows.push(percent(
                "grok_bot",
                "Grok Bot usage",
                pct,
                minutes,
                reset,
                at,
            ));
        }
        if windows.is_empty() && facts.extras.is_empty() && facts.balance.is_none() {
            if state.held > at {
                return Err({
                    let until = state.held;
                    Self::cursor_hold(&mut state, Some(until), at)
                });
            }
            return Err(Problem::changed("Grok Build's usage reader"));
        }
        facts.partial = unread || info_unread && (auto.is_some() || api.is_some());
        if state.held > at {
            facts.hold_until = Some(state.held);
            facts.partial = true;
        }
        Ok((windows, facts, who))
    }
}

pub(super) fn cursor_request_words(name: Option<&str>, missing: bool) -> &'static str {
    match name.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("enterprise") if missing => "Enterprise usage data unavailable. Try again later.",
        Some("team") if missing => "Team request-based usage data unavailable. Try again later.",
        _ => "Grok Build request-based usage data unavailable. Try again later.",
    }
}
pub(super) fn cursor_plan_label(info: Option<&str>, membership: Option<&str>) -> Option<String> {
    let info = info.map(str::trim).filter(|s| !s.is_empty());
    let membership = membership
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let member = membership.as_deref();
    let generic =
        info.is_none_or(|s| s.eq_ignore_ascii_case("pro") || s.eq_ignore_ascii_case("pro plan"));
    let label = if generic && matches!(member, Some("enterprise" | "team")) {
        member
    } else {
        info.or(member)
    };
    label.and_then(|s| title(&json!(s)))
}
pub(super) fn cursor_summary(
    summary: &Value,
    requests: &Value,
    at: u64,
    facts: &mut Facts,
    unavailable: &'static str,
) -> Result<Vec<Window>, Problem> {
    let start = iso(&summary["billingCycleStart"]);
    let end = iso(&summary["billingCycleEnd"]);
    let fallback = iso(&requests["startOfMonth"]);
    let (minutes, reset) = if start.zip(end).is_some_and(|(s, e)| e > s) {
        cycle(start, end, 30 * 1440)
    } else {
        cycle(fallback, fallback.map(|s| s + 30 * DAY), 30 * 1440)
    };
    let mut windows = vec![];
    let p = &summary["individualUsage"]["plan"];
    if let Some(limit) = positive(&requests["gpt-4"]["maxRequestUsage"]) {
        let used = number(&requests["gpt-4"]["numRequests"])
            .or_else(|| number(&requests["gpt-4"]["numRequestsTotal"]))
            .unwrap_or(0.0)
            .max(0.0);
        windows.push(meter(
            "total",
            "Total usage",
            used,
            limit,
            Unit::Requests,
            minutes,
            reset,
            at,
        ));
    } else {
        let pooled = dollar_meter(&summary["teamUsage"]["pooled"]);
        let overall = dollar_meter(&summary["individualUsage"]["overall"]);
        if summary["limitType"] == "team"
            && let Some((u, l)) = pooled
        {
            windows.push(meter(
                "total",
                "Total usage",
                u,
                l,
                Unit::Usd,
                minutes,
                reset,
                at,
            ));
        } else if let Some(u) = number(&p["totalPercentUsed"]) {
            windows.push(percent("total", "Total usage", u, minutes, reset, at));
        } else if let Some((u, l)) = overall.or(pooled) {
            windows.push(meter(
                "total",
                "Total usage",
                u,
                l,
                Unit::Usd,
                minutes,
                reset,
                at,
            ));
        }
    }
    if facts.cursor_merged == Some(false) {
        cursor_model_pools(p, &mut windows, minutes, reset, at);
    }
    summary_on_demand(summary, &mut windows, facts, minutes, reset, at);
    facts.plan = cursor_plan_label(facts.plan.as_deref(), str_at(&summary["membershipType"]));
    if free_plan(facts.plan.as_deref()) {
        return Ok(vec![]);
    }
    if windows.is_empty() && facts.extras.is_empty() {
        return Err(Problem::failed(ProblemReason::InvalidResponse, unavailable));
    }
    Ok(windows)
}

fn cursor_model_pools(
    p: &Value,
    windows: &mut Vec<Window>,
    minutes: Option<u32>,
    reset: Option<u64>,
    at: u64,
) {
    for (key, id, name) in [
        ("autoPercentUsed", "auto", "Grok Build Models"),
        ("apiPercentUsed", "api", "Other Models"),
    ] {
        if let Some(n) = number(&p[key]) {
            windows.push(percent(id, name, n, minutes, reset, at));
        }
    }
}
