//! Antigravity plan and quota from the account's own profile or sign-in.
use super::*;

impl Readers {
    pub(super) async fn google_call(
        &self,
        base: &str,
        path: &str,
        access: &str,
        body: Value,
        at: u64,
    ) -> Result<(u16, Value, Option<u64>), Problem> {
        let official = format!("{base}/{path}");
        let fixture = format!(
            "antigravity/{}/{}",
            if base.contains("daily-") {
                "daily"
            } else {
                "main"
            },
            path
        );
        self.send(
            self.client
                .post(self.endpoint(&fixture, &official))
                .bearer_auth(access)
                .header("Accept", "application/json")
                .header(
                    "User-Agent",
                    format!(
                        "antigravity/hub/2.24.0 (aidev_client; os_type={}; arch={})",
                        if cfg!(target_os = "macos") {
                            "darwin"
                        } else {
                            std::env::consts::OS
                        },
                        if cfg!(target_arch = "aarch64") {
                            "arm64"
                        } else {
                            "amd64"
                        }
                    ),
                )
                .json(&body),
            "Antigravity",
            at,
        )
        .await
    }
    pub(super) async fn google_held_call(
        &self,
        state: &mut GoogleSignIn,
        base: &str,
        path: &str,
        access: &str,
        body: Value,
        at: u64,
    ) -> Result<(u16, Value, Option<u64>), Problem> {
        let url = format!("{base}/{path}");
        if let Some(until) = state.waiting(&url, at) {
            return Ok((429, Value::Null, Some(until)));
        }
        let result = self.google_call(base, path, access, body, at).await?;
        if result.0 == 429 {
            state.hold(&url, result.2.unwrap_or(at + 60 * MINUTE));
        }
        Ok(result)
    }
    pub(super) async fn google_access(
        &self,
        state: &mut GoogleSignIn,
        credential: &Google,
        account: &str,
        at: u64,
        fresh: bool,
    ) -> Result<String, Problem> {
        if !fresh
            && state.until > at + MINUTE
            && let Some(token) = &state.access
            && !state.refusals.denied(RefusalKind::Access, token)
        {
            return Ok(token.clone());
        }
        if !fresh
            && credential.expires.is_none_or(|a| a > at + MINUTE)
            && let Some(access) = &credential.access
            && !state.refusals.denied(RefusalKind::Access, access)
        {
            return Ok(access.clone());
        }
        let Some(refresh) = &credential.refresh else {
            return Err(problem(
                ProblemKind::Expired,
                "Antigravity's sign-in has lapsed. Sign in again.",
            ));
        };
        if state.refusals.denied(RefusalKind::Refresh, refresh) {
            return Err(problem(
                ProblemKind::Expired,
                "Antigravity already refused this refresh token. Sign in again.",
            ));
        }
        // Consumer client defaults published by the maker, matching the reference reader.
        let id = credential
            .client_id
            .as_deref()
            .unwrap_or("1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com");
        let secret = credential
            .client_secret
            .as_deref()
            .unwrap_or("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");
        if let Some(until) = state.waiting("oauth", at) {
            return Err(Problem {
                kind: ProblemKind::RateLimited,
                reason: None,
                message: "Antigravity asked this computer to wait.".into(),
                until: Some(until),
                unknown: false,
            });
        }
        let (status, value, retry) = self
            .send(
                self.client
                    .post(self.endpoint("antigravity/token", "https://oauth2.googleapis.com/token"))
                    .form(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh.as_str()),
                        ("client_id", id),
                        ("client_secret", secret),
                    ]),
                "Antigravity",
                at,
            )
            .await?;
        if status == 429 {
            let until = retry.unwrap_or(at + 60 * MINUTE);
            state.hold("oauth", until);
            return Err(Problem {
                kind: ProblemKind::RateLimited,
                reason: None,
                message: "Antigravity asked this computer to wait.".into(),
                until: Some(until),
                unknown: false,
            });
        }
        if !(200..300).contains(&status) {
            let denied = matches!(status, 400 | 401 | 403);
            if denied {
                state
                    .refusals
                    .refuse(&self.root, account, RefusalKind::Refresh, refresh)?;
            }
            return Err(problem(
                if denied {
                    ProblemKind::Expired
                } else {
                    ProblemKind::Failed
                },
                "Antigravity couldn't renew its sign-in.",
            ));
        }
        let access = str_at(&value["access_token"])
            .ok_or_else(|| {
                problem(
                    ProblemKind::Failed,
                    "Antigravity token refresh returned no access token.",
                )
            })?
            .to_owned();
        if state.refusals.denied(RefusalKind::Access, &access) {
            return Err(problem(
                ProblemKind::Expired,
                "Antigravity returned its refused access token; no credential was sent again.",
            ));
        }
        state.until =
            at.saturating_add((positive(&value["expires_in"]).unwrap_or(3600.0) * 1000.0) as u64);
        state.access = Some(access.clone());
        Ok(access)
    }
    pub(super) async fn google_local_call(
        &self,
        state: &mut GoogleSignIn,
        client: &reqwest::Client,
        endpoint: &kuvo_os::usage_server::Endpoint,
        method: &str,
        at: u64,
    ) -> Result<(u16, Value, Option<u64>), Problem> {
        // The certificate exception belongs solely to this literal local URL;
        // this client is never used for the cloud and never follows a redirect.
        let scheme = if endpoint.tls { "https" } else { "http" };
        let url = format!(
            "{scheme}://127.0.0.1:{}/exa.language_server_pb.LanguageServerService/{method}",
            endpoint.port
        );
        if let Some(until) = state.waiting(&url, at) {
            return Ok((429, Value::Null, Some(until)));
        }
        let result=self.send(client.post(&url).header("Connect-Protocol-Version","1").header("x-codeium-csrf-token",&endpoint.csrf).timeout(std::time::Duration::from_secs(3)).json(&json!({"metadata":{"ideName":"antigravity","extensionName":"antigravity","ideVersion":"unknown","locale":"en"}})),"Antigravity",at).await?;
        if result.0 == 429 {
            state.hold(&url, result.2.unwrap_or(at + 60 * MINUTE));
        }
        Ok(result)
    }
    pub(super) async fn google_local(
        &self,
        state: &mut GoogleSignIn,
        profile: &Path,
        account: &str,
        who: Option<String>,
        at: u64,
    ) -> Result<Option<Plan>, Problem> {
        let fixture = if self.isolated {
            let fixture_key = if kuvo_os::platform::ON_WINDOWS {
                "KUVO_TEST_AG_WINDOWS_ROOT"
            } else {
                "KUVO_TEST_AG_PROC_ROOT"
            };
            let Some(root) = self
                .env
                .get(OsStr::new(fixture_key))
                .map(PathBuf::from)
                .and_then(|p| p.canonicalize().ok())
            else {
                return Ok(None);
            };
            if !self
                .personal
                .canonicalize()
                .is_ok_and(|home| root.starts_with(home))
            {
                return Ok(None);
            }
            Some(root)
        } else {
            None
        };
        let endpoints = kuvo_os::usage_server::discover(profile.to_owned(), fixture).await;
        if endpoints.is_empty() {
            return Ok(None);
        }
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(2))
            .build()
            .map_err(|_| {
                problem(
                    ProblemKind::Failed,
                    "Could not open Antigravity's local quota reader.",
                )
            })?;
        let hold = |until: Option<u64>| Problem {
            kind: ProblemKind::RateLimited,
            reason: None,
            message: "Antigravity asked this computer to wait.".into(),
            until: until.or(Some(at + 60 * MINUTE)),
            unknown: false,
        };
        for endpoint in endpoints {
            if !endpoint.csrf.is_empty() && state.refusals.denied(RefusalKind::Csrf, &endpoint.csrf)
            {
                continue;
            }
            let summary = self
                .google_local_call(state, &client, &endpoint, "RetrieveUserQuotaSummary", at)
                .await;
            let summary = match summary {
                Ok((429, _, until)) => return Err(hold(until)),
                Ok((401 | 403, _, _)) => {
                    if !endpoint.csrf.is_empty() {
                        state.refusals.refuse(
                            &self.root,
                            account,
                            RefusalKind::Csrf,
                            &endpoint.csrf,
                        )?;
                    }
                    continue;
                }
                Ok((status, body, _)) if (200..300).contains(&status) => body,
                _ => continue,
            };
            if let Some(windows) = antigravity_summary(std::slice::from_ref(&summary), at) {
                if windows.is_empty() {
                    return Err(problem(
                        ProblemKind::Failed,
                        "Antigravity's quota summary has no readable buckets.",
                    ));
                }
                let (plan, waiting, pool_models) = match self
                    .google_local_call(state, &client, &endpoint, "GetUserStatus", at)
                    .await
                {
                    Ok((status, body, _)) if (200..300).contains(&status) => (
                        local_google_plan(&body),
                        false,
                        antigravity_pools(std::slice::from_ref(&summary), &body),
                    ),
                    Ok((429, _, _)) => (None, true, BTreeMap::new()),
                    _ => (None, false, BTreeMap::new()),
                };
                let partial =
                    waiting || windows.iter().filter(|w| w.id != "argon-weekly").count() < 4;
                return Ok(Some((
                    windows,
                    Facts {
                        plan,
                        partial,
                        pool_models,
                        ..Default::default()
                    },
                    who,
                )));
            }
            let status = self
                .google_local_call(state, &client, &endpoint, "GetUserStatus", at)
                .await;
            let status = match status {
                Ok((status, body, _)) if (200..300).contains(&status) => body,
                Ok((401 | 403, _, _)) => {
                    if !endpoint.csrf.is_empty() {
                        state.refusals.refuse(
                            &self.root,
                            account,
                            RefusalKind::Csrf,
                            &endpoint.csrf,
                        )?;
                    }
                    continue;
                }
                _ => continue,
            };
            let mut windows = antigravity_legacy(
                status["userStatus"]["cascadeModelConfigData"]["clientModelConfigs"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                at,
            );
            if windows.is_empty()
                && let Ok((code, body, _)) = self
                    .google_local_call(state, &client, &endpoint, "GetCommandModelConfigs", at)
                    .await
                && (200..300).contains(&code)
            {
                windows = antigravity_legacy(
                    body["clientModelConfigs"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    at,
                );
            }
            if !windows.is_empty() {
                return Ok(Some((
                    windows,
                    Facts {
                        plan: local_google_plan(&status),
                        partial: true,
                        ..Default::default()
                    },
                    who,
                )));
            }
        }
        Ok(None)
    }
    pub(super) async fn google_read(
        &self,
        account: &Account,
        credential: Option<&Google>,
        profile: &Path,
        at: u64,
    ) -> Result<Plan, Problem> {
        let slot = {
            let mut slots = self.antigravity.lock().await;
            slots
                .entry(account.provider.clone())
                .or_insert_with(|| Arc::new(Mutex::new(GoogleSignIn::default())))
                .clone()
        };
        let mut guard = slot.lock().await;
        let state = &mut *guard;
        if state.mark != account.sign_in {
            state.mark = account.sign_in.clone();
            state.access = None;
            state.until = 0;
            state.plan_body = None;
            state.plan_at = 0;
            state.held.clear();
        }
        let id = account.account.as_deref().unwrap_or("default");
        state.refusals.prepare(&self.root, id)?;
        if state
            .refusals
            .denied_hash(RefusalKind::Generation, &account.sign_in)
        {
            return Err(problem(
                ProblemKind::Expired,
                "Antigravity already refused this sign-in. Sign in again.",
            ));
        }
        if let Some(plan) = self
            .google_local(
                state,
                profile,
                id,
                credential.and_then(|c| c.identity.clone()),
                at,
            )
            .await?
        {
            return Ok(plan);
        }
        let Some(credential) = credential else {
            return Err(Problem::failed(
                ProblemReason::NoSource,
                "Antigravity's usage is read only while it runs.",
            ));
        };
        let mut access = self.google_access(state, credential, id, at, false).await?;
        let main = "https://cloudcode-pa.googleapis.com";
        let daily = "https://daily-cloudcode-pa.googleapis.com";
        let path = "v1internal:retrieveUserQuotaSummary";
        let mut bodies = vec![];
        let mut held: Option<u64> = None;
        for attempt in 0..2 {
            // Plan/project can be read less often than the quota.
            if state.plan_body.is_none() || at.saturating_sub(state.plan_at) >= 60 * MINUTE {
                for base in [main, daily] {
                    if let Ok((status, value, _)) = self.google_held_call(
                        state, base, "v1internal:loadCodeAssist", &access,
                        json!({"metadata":{"ideType":"ANTIGRAVITY","platform":"PLATFORM_UNSPECIFIED","pluginType":"GEMINI"}}), at,
                    ).await && (200..300).contains(&status) {
                        state.plan_body = Some(value);
                        state.plan_at = at;
                        break;
                    }
                }
            }
            let project = state
                .plan_body
                .as_ref()
                .and_then(|body| str_at(&body["cloudaicompanionProject"]));
            let payload = project.map_or_else(|| json!({}), |project| json!({"project":project}));
            let mut refused = false;
            let mut forbidden = false;
            let mut no_subscription = false;
            let mut last_problem = None;
            for base in [daily, main] {
                match self
                    .google_held_call(state, base, path, &access, payload.clone(), at)
                    .await
                {
                    Ok((status, body, _)) if (200..300).contains(&status) => bodies.push(body),
                    Ok((401, _, _)) => refused = true,
                    Ok((403, body, _)) => {
                        no_subscription |= body["error"]["details"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|detail| detail["reason"] == "SUBSCRIPTION_REQUIRED");
                        forbidden = true;
                    }
                    Ok((429, _, retry)) => {
                        let until = retry.unwrap_or(at + 60 * MINUTE);
                        held = Some(held.map_or(until, |old| old.min(until)));
                    }
                    Ok((404 | 501, _, _)) => {}
                    Ok((status, _, _)) => {
                        last_problem = Some(Problem::refused("Antigravity's quota reader", status))
                    }
                    Err(problem) => last_problem = Some(problem),
                }
                if antigravity_summary(&bodies, at)
                    .is_some_and(|w| w.iter().filter(|w| w.id != "argon-weekly").count() == 4)
                {
                    break;
                }
            }
            if !bodies.is_empty() {
                break;
            }
            if refused {
                state
                    .refusals
                    .refuse(&self.root, id, RefusalKind::Access, &access)?;
                if attempt == 0 {
                    access = self.google_access(state, credential, id, at, true).await?;
                    state.plan_at = 0;
                    continue;
                }
                state.refusals.refuse_hash(
                    &self.root,
                    id,
                    RefusalKind::Generation,
                    &account.sign_in,
                )?;
                return Err(problem(
                    ProblemKind::Expired,
                    "Antigravity turned its sign-in away. Sign in again.",
                ));
            }
            if no_subscription {
                return Err(Problem::failed(
                    ProblemReason::RequestRefused,
                    "Antigravity reports no quota subscription for this account's project.",
                ));
            }
            if forbidden {
                state
                    .refusals
                    .refuse(&self.root, id, RefusalKind::Access, &access)?;
                state.refusals.refuse_hash(
                    &self.root,
                    id,
                    RefusalKind::Generation,
                    &account.sign_in,
                )?;
                return Err(problem(
                    ProblemKind::Expired,
                    "Antigravity turned its sign-in away. Sign in again.",
                ));
            }
            if let Some(until) = held {
                return Err(Problem {
                    kind: ProblemKind::RateLimited,
                    reason: None,
                    message: "Antigravity asked this computer to wait.".into(),
                    until: Some(until),
                    unknown: false,
                });
            }
            // Earlier Antigravity agents used a different quota endpoint.
            if let Some(problem) = last_problem {
                return Err(problem);
            }
            break;
        }
        let mut windows = antigravity_summary(&bodies, at);
        if windows.is_none() {
            let mut configurations = vec![];
            for base in [main, daily] {
                if let Ok((status, value, _)) = self
                    .google_held_call(
                        state,
                        base,
                        "v1internal:fetchAvailableModels",
                        &access,
                        json!({}),
                        at,
                    )
                    .await
                    && (200..300).contains(&status)
                {
                    if let Some(models) = value["models"].as_object() {
                        for (id, v) in models {
                            let mut v = v.clone();
                            if v.is_object() {
                                v["modelID"] = json!(v["model"].as_str().unwrap_or(id));
                                configurations.push(v);
                            }
                        }
                    }
                    break;
                }
            }
            windows = Some(antigravity_legacy(&configurations, at));
            if windows.as_ref().is_none_or(Vec::is_empty)
                && let Ok((status, value, _)) = self
                    .google_held_call(
                        state,
                        main,
                        "v1internal:retrieveUserQuota",
                        &access,
                        json!({}),
                        at,
                    )
                    .await
                && (200..300).contains(&status)
            {
                let configs = value["buckets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| {
                        str_at(&v["modelId"])
                            .map(|id| json!({"label":id,"modelID":id,"quotaInfo":v}))
                    })
                    .collect::<Vec<_>>();
                windows = Some(antigravity_legacy(&configs, at));
            }
        }
        let windows = windows
            .filter(|w| !w.is_empty())
            .ok_or_else(|| Problem::changed("Antigravity's quota reader"))?;
        let plan =
            state
                .plan_body
                .as_ref()
                .and_then(|value| match value["paidTier"]["id"].as_str() {
                    Some("g1-pro-tier") => Some("Pro".into()),
                    Some("g1-ultra-tier") => Some("Ultra".into()),
                    Some("g1-ultra-lite-tier") => Some("Ultra Lite".into()),
                    _ => str_at(&value["paidTier"]["name"])
                        .or_else(|| str_at(&value["currentTier"]["name"]))
                        .map(google_plan),
                });
        let partial =
            held.is_some() || windows.iter().filter(|w| w.id != "argon-weekly").count() < 4;
        Ok((
            windows,
            Facts {
                plan,
                partial,
                ..Default::default()
            },
            credential.identity.clone(),
        ))
    }
}

pub(super) fn local_google_plan(body: &Value) -> Option<String> {
    str_at(&body["userStatus"]["userTier"]["name"])
        .or_else(|| str_at(&body["userStatus"]["planStatus"]["planInfo"]["planName"]))
        .map(google_plan)
}

pub(super) const BUCKETS: [(&str, &str, u32); 4] = [
    ("gemini-5h", "Gemini · 5-hour", 300),
    ("gemini-weekly", "Gemini · Weekly", 10080),
    ("3p-5h", "Claude and GPT · 5-hour", 300),
    ("3p-weekly", "Claude and GPT · Weekly", 10080),
];
pub(super) fn quota_window(
    id: &str,
    name: &str,
    minutes: u32,
    b: &Value,
    at: u64,
) -> Option<Window> {
    let raw = 1.0 - b["remainingFraction"].as_f64()?.clamp(0.0, 1.0);
    let rounded = (raw * 100.0).round() / 100.0;
    let used = if (raw - rounded).abs() < 1e-12 {
        rounded
    } else {
        raw
    };
    Some(window(
        id,
        used,
        Some(minutes),
        iso(&b["resetTime"]),
        Some(name),
        None,
        None,
        at,
    ))
}
pub(crate) fn antigravity_summary(bodies: &[Value], at: u64) -> Option<Vec<Window>> {
    let lists = bodies
        .iter()
        .filter_map(|b| {
            b["response"]["groups"]
                .as_array()
                .or_else(|| b["groups"].as_array())
        })
        .collect::<Vec<_>>();
    if lists.is_empty() {
        return None;
    }
    let mut windows = vec![];
    for (id, name, minutes) in BUCKETS {
        let found = lists
            .iter()
            .flat_map(|g| g.iter())
            .filter(|g| g["displayName"] != "Gemini 4 Argon")
            .flat_map(|g| g["buckets"].as_array().into_iter().flatten())
            .find(|b| b["bucketId"] == id && b["remainingFraction"].is_number());
        if let Some(w) = found.and_then(|b| quota_window(id, name, minutes, b, at)) {
            windows.push(w);
        }
    }
    for groups in lists {
        let weekly = groups
            .iter()
            .filter(|g| g["displayName"] == "Gemini 4 Argon")
            .flat_map(|g| g["buckets"].as_array().into_iter().flatten())
            .filter(|b| b["window"] == "weekly")
            .collect::<Vec<_>>();
        let Some(b) = weekly.first().filter(|_| weekly.len() == 1) else {
            continue;
        };
        let Some(id) = str_at(&b["bucketId"]) else {
            continue;
        };
        if BUCKETS.iter().any(|(known, _, _)| *known == id)
            || b["disabled"] == true
            || (!b["disabled"].is_null() && !b["disabled"].is_boolean())
        {
            continue;
        }
        if let Some(w) = quota_window("argon-weekly", "Gemini 4 Argon · Weekly", 10080, b, at) {
            let i = windows
                .iter()
                .position(|w| w.id.starts_with("3p"))
                .unwrap_or(windows.len());
            windows.insert(i, w);
            break;
        }
    }
    Some(windows)
}
/// Which of agy's models each quota window counts, as agy itself says: a group's description
/// names its models ("Models within this group: Gemini 4 Neon, Orchestrator (Neon)"), and its
/// status lists each model's label and ID ("Gemini 4 Neon (High)", `gemini-4-neon-high`, as a
/// conversation names its model). By window ID; a group agy doesn't name, or a model it doesn't
/// list, counts none.
pub(crate) fn antigravity_pools(summaries: &[Value], status: &Value) -> BTreeMap<String, Vec<String>> {
    let models = status["userStatus"]["cascadeModelConfigData"]["clientModelConfigs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((str_at(&c["label"])?, str_at(&c["modelId"])?)))
        .collect::<Vec<_>>();
    let mut pools = BTreeMap::<String, Vec<String>>::new();
    let groups = summaries.iter().flat_map(|b| {
        b["response"]["groups"]
            .as_array()
            .or_else(|| b["groups"].as_array())
            .into_iter()
            .flatten()
    });
    for group in groups {
        let Some((_, list)) = group["description"]
            .as_str()
            .and_then(|words| words.split_once("Models within this group:"))
        else {
            continue;
        };
        let names = list
            .trim()
            .trim_end_matches('.')
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>();
        // (A model's label is its name, or its name and its thinking level: "Gemini 4 Neon (High)".)
        let counted = models
            .iter()
            .filter(|(label, _)| {
                names.iter().any(|name| {
                    label == name || label.strip_prefix(name).is_some_and(|rest| rest.starts_with(" ("))
                })
            })
            .map(|(_, id)| (*id).to_owned())
            .collect::<BTreeSet<_>>();
        if counted.is_empty() {
            continue;
        }
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let Some(id) = str_at(&bucket["bucketId"]) else {
                continue;
            };
            let window = if group["displayName"] == "Gemini 4 Argon" && bucket["window"] == "weekly" {
                "argon-weekly"
            } else {
                id
            };
            let pool = pools.entry(window.to_owned()).or_default();
            pool.extend(counted.iter().cloned());
            pool.sort();
            pool.dedup();
        }
    }
    pools
}
pub(crate) fn antigravity_legacy(configurations: &[Value], at: u64) -> Vec<Window> {
    let mut pools: BTreeMap<&str, (f64, Value)> = BTreeMap::new();
    let blocked = [
        "MODEL_CHAT_20706",
        "MODEL_CHAT_23310",
        "MODEL_GOOGLE_GEMINI_2_5_FLASH",
        "MODEL_GOOGLE_GEMINI_2_5_FLASH_THINKING",
        "MODEL_GOOGLE_GEMINI_2_5_FLASH_LITE",
        "MODEL_GOOGLE_GEMINI_2_5_PRO",
        "MODEL_PLACEHOLDER_M19",
        "MODEL_PLACEHOLDER_M9",
        "MODEL_PLACEHOLDER_M12",
        "MODEL_PLACEHOLDER_M421",
    ];
    for c in configurations {
        let Some(label) = str_at(&c["label"]).or_else(|| str_at(&c["displayName"])) else {
            continue;
        };
        let id = str_at(&c["modelOrAlias"]["model"])
            .or_else(|| str_at(&c["model"]))
            .or_else(|| str_at(&c["modelID"]))
            .unwrap_or("");
        if c["isInternal"] == true
            || blocked.contains(&id)
            || [label, id].iter().any(|v| {
                v.to_ascii_lowercase()
                    .replace(' ', "-")
                    .starts_with("gemini-4-argon")
            })
        {
            continue;
        }
        let pool = if label.to_ascii_lowercase().contains("gemini") {
            "gemini-5h"
        } else {
            "3p-5h"
        };
        let mut b = c["quotaInfo"].clone();
        if !b.is_object() {
            b = json!({});
        }
        let fraction = b["remainingFraction"].as_f64().unwrap_or(0.0);
        b["remainingFraction"] = json!(fraction);
        if pools.get(pool).is_none_or(|(old, _)| fraction < *old) {
            pools.insert(pool, (fraction, b));
        }
    }
    BUCKETS
        .into_iter()
        .filter_map(|(id, name, minutes)| {
            pools
                .get(id)
                .and_then(|(_, b)| quota_window(id, name, minutes, b, at))
        })
        .collect()
}
pub(super) fn google_plan(raw: &str) -> String {
    if let Some(name) = raw.strip_prefix("Google AI ") {
        return title(&json!(name)).unwrap_or_else(|| name.into());
    }
    for name in ["Ultra Lite", "Ultra", "Pro", "Free"] {
        if raw
            .to_ascii_lowercase()
            .contains(&name.to_ascii_lowercase())
        {
            return name.into();
        }
    }
    title(&json!(raw)).unwrap_or_else(|| raw.into())
}
