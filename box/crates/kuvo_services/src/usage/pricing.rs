//! Model price resolution against the shipped catalogs and the last fetched copies.
//! Unknown models stay unknown, never zero-cost estimates.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

fn one() -> f64 {
    1.0
}
fn yes() -> bool {
    true
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rates {
    #[serde(rename = "i")]
    pub input: f64,
    #[serde(rename = "o")]
    pub output: f64,
    #[serde(rename = "cw")]
    pub cache_write: f64,
    #[serde(rename = "cr")]
    pub cache_read: f64,
    #[serde(rename = "ia")]
    pub input_above: Option<f64>,
    #[serde(rename = "oa")]
    pub output_above: Option<f64>,
    #[serde(rename = "cwa")]
    pub cache_write_above: Option<f64>,
    #[serde(rename = "cra")]
    pub cache_read_above: Option<f64>,
    #[serde(rename = "cre", default = "yes")]
    pub cache_read_explicit: bool,
    #[serde(default = "one")]
    pub fast: f64,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub cache_read: u64,
    #[serde(default)]
    pub fast: bool,
}
impl Rates {
    pub fn cost(&self, tokens: &Tokens, long_context: bool) -> f64 {
        let prompt = tokens
            .input
            .saturating_add(tokens.cache_write_5m)
            .saturating_add(tokens.cache_write_1h)
            .saturating_add(tokens.cache_read);
        let above = long_context && prompt > 200_000;
        let pick = |base: f64, tier: Option<f64>| if above { tier.unwrap_or(base) } else { base };
        let input = pick(self.input, self.input_above);
        // Wire costs use the bridge's IEEE-754 operation order: price each
        // bucket in dollars, add left to right, then apply the fast multiplier.
        let total = (tokens.input as f64 * input) / 1_000_000.0
            + (tokens.output as f64 * pick(self.output, self.output_above)) / 1_000_000.0
            + (tokens.cache_write_5m as f64 * pick(self.cache_write, self.cache_write_above))
                / 1_000_000.0
            + (tokens.cache_write_1h as f64 * input * 2.0) / 1_000_000.0
            + (tokens.cache_read as f64 * pick(self.cache_read, self.cache_read_above))
                / 1_000_000.0;
        total * if tokens.fast { self.fast } else { 1.0 }
    }
    fn scaled(mut self, factor: f64) -> Self {
        self.input *= factor;
        self.output *= factor;
        self.cache_write *= factor;
        self.cache_read *= factor;
        for value in [
            &mut self.input_above,
            &mut self.output_above,
            &mut self.cache_write_above,
            &mut self.cache_read_above,
        ]
        .into_iter()
        .flatten()
        {
            *value *= factor;
        }
        self.fast = 1.0;
        self
    }
}
#[derive(Deserialize)]
struct Compact {
    models: BTreeMap<String, Rates>,
}
#[derive(Deserialize)]
struct OwnRates {
    input_per_million: f64,
    output_per_million: f64,
    cache_write_per_million: Option<f64>,
    cache_read_per_million: Option<f64>,
}
#[derive(Deserialize)]
struct Alias {
    pattern: String,
    canonical: String,
}
#[derive(Deserialize)]
struct SupplementFile {
    pricing: BTreeMap<String, OwnRates>,
    alias_rules: Vec<Alias>,
    #[serde(default)]
    fast_multipliers: BTreeMap<String, f64>,
    #[serde(default)]
    fallback_models: BTreeMap<String, Vec<String>>,
    updated_at: Option<String>,
}
pub(super) fn validate_supplement(value: &serde_json::Value) -> Result<(), String> {
    let supplement: SupplementFile =
        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    let valid = |n: f64| n.is_finite() && n >= 0.;
    if !supplement.pricing.values().all(|r| {
        valid(r.input_per_million)
            && valid(r.output_per_million)
            && r.cache_read_per_million.is_none_or(valid)
            && r.cache_write_per_million.is_none_or(valid)
    }) || !supplement.fast_multipliers.values().copied().all(valid)
    {
        return Err("Invalid price supplement rates".into());
    }
    Ok(())
}
pub struct Pricing {
    own: BTreeMap<String, Rates>,
    primary: BTreeMap<String, Rates>,
    secondary: BTreeMap<String, Rates>,
    aliases: Vec<(regex::Regex, String)>,
    fallback: BTreeMap<String, Vec<String>>,
    multipliers: BTreeMap<String, f64>,
    resolved: std::sync::Mutex<BTreeMap<String, Option<Rates>>>,
}
const LITELLM: &str = include_str!("../../../../resources/usage/pricing/pricing_litellm_snapshot.json");
const MODELS: &str = include_str!("../../../../resources/usage/pricing/pricing_models_dev_snapshot.json");
const SUPPLEMENT: &str = include_str!("../../../../resources/usage/pricing/pricing_supplement.json");

/// Which lists this release comes with.
pub(super) fn shipped() -> &'static str {
    static SHIPPED: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        use sha2::Digest;
        let lists = [LITELLM, MODELS, SUPPLEMENT];
        hex::encode(lists.iter().fold(sha2::Sha256::new(), |all, list| all.chain_update(list)).finalize())
    });
    &SHIPPED
}

fn cached<T: serde::de::DeserializeOwned>(folder: Option<&Path>, name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(folder?.join(name)).ok()?).ok()
}
impl Pricing {
    pub fn load(folder: Option<&Path>) -> Result<Self, serde_json::Error> {
        let mut primary: Compact = serde_json::from_str(LITELLM)?;
        let mut secondary: Compact = serde_json::from_str(MODELS)?;
        if let Some(other) = cached::<Compact>(folder, "litellm.json") {
            primary.models.extend(other.models);
        }
        if let Some(other) = cached::<Compact>(folder, "models_dev.json") {
            secondary.models.extend(other.models);
        }
        let bundled: SupplementFile = serde_json::from_str(SUPPLEMENT)?;
        let supplement = cached::<SupplementFile>(folder, "supplement.json")
            .filter(|other| other.updated_at >= bundled.updated_at);
        let mut fallback = bundled.fallback_models.clone();
        let supplement = supplement.unwrap_or(bundled);
        fallback.extend(supplement.fallback_models);
        let own = supplement
            .pricing
            .into_iter()
            .map(|(model, r)| {
                let input = r.input_per_million;
                let rates = Rates {
                    input,
                    output: r.output_per_million,
                    cache_write: r.cache_write_per_million.unwrap_or(input),
                    cache_read: r.cache_read_per_million.unwrap_or(input * 0.1),
                    input_above: None,
                    output_above: None,
                    cache_write_above: None,
                    cache_read_above: None,
                    cache_read_explicit: r.cache_read_per_million.is_some(),
                    fast: supplement
                        .fast_multipliers
                        .get(&model)
                        .copied()
                        .unwrap_or(1.0),
                };
                (model, rates)
            })
            .collect();
        let aliases = supplement
            .alias_rules
            .into_iter()
            .filter_map(|a| Some((regex::Regex::new(&a.pattern).ok()?, a.canonical)))
            .collect();
        Ok(Self {
            own,
            primary: primary.models,
            secondary: secondary.models,
            aliases,
            fallback,
            multipliers: supplement.fast_multipliers,
            resolved: Default::default(),
        })
    }
    fn exact(&self, name: &str) -> Option<&Rates> {
        self.own
            .get(name)
            .or_else(|| self.primary.get(name))
            .or_else(|| self.secondary.get(name))
    }
    /// Exact lookup on the price list, with no alias rules or fuzzy matching.
    /// Returns the lowercased listed model name and its rates.
    /// Generic non-model words (`default`, `auto`) never match.
    pub fn exact_listed(&self, model: &str) -> Option<(String, Rates)> {
        let model = model.trim();
        if model.is_empty() || is_non_model_word(model) {
            return None;
        }
        if let Some(rates) = self.exact(model) {
            return Some((model.to_ascii_lowercase(), rates.clone()));
        }
        let lower = model.to_ascii_lowercase();
        if lower != model
            && let Some(rates) = self.exact(&lower)
        {
            return Some((lower, rates.clone()));
        }
        for table in [&self.own, &self.primary, &self.secondary] {
            if let Some((key, rates)) = table.iter().find(|(k, _)| k.eq_ignore_ascii_case(&lower)) {
                return Some((key.to_ascii_lowercase(), rates.clone()));
            }
        }
        None
    }
    fn exact_or_dated(&self, model: &str) -> Option<(String, Rates)> {
        self.exact_listed(model)
            .or_else(|| strip_date_suffix(model).and_then(|base| self.exact_listed(base)))
    }
    /// Price-list lookup for telemetry.
    /// - For a name the agent itself reported (`reported == true`): exact match (or after dropping
    ///   a trailing `-YYYYMMDD` date), then hand-written `alias_rules` to an exact-listed name
    ///   (again allowing a trailing date). Never fuzzy-matches.
    /// - For a picked id (`reported == false`): exact match (or after dropping a trailing date)
    ///   only; never alias rules or fuzzy matching.
    /// - Generic words that name no model (`default`, `auto`) always return `None`.
    pub fn telemetry_listed(&self, model: &str, reported: bool) -> Option<(String, Rates)> {
        let model = model.trim();
        if model.is_empty() || is_non_model_word(model) {
            return None;
        }
        if let Some(hit) = self.exact_or_dated(model) {
            return Some(hit);
        }
        if !reported {
            return None;
        }
        let alias = self
            .aliases
            .iter()
            .find(|(pattern, _)| pattern.is_match(model))
            .or_else(|| {
                let lower = model.to_ascii_lowercase();
                (lower != model)
                    .then(|| self.aliases.iter().find(|(pattern, _)| pattern.is_match(&lower)))
                    .flatten()
            })
            .map(|(_, canonical)| canonical.as_str())?;
        if is_non_model_word(alias) {
            return None;
        }
        self.exact_or_dated(alias)
    }
    pub(crate) fn fallback_choices(&self, provider: &str) -> Vec<String> {
        self.fallback
            .get(provider)
            .into_iter()
            .flatten()
            .filter(|name| self.fallback_rates(name, provider).is_some())
            .cloned()
            .collect()
    }
    pub fn fallback_rates(&self, model: &str, provider: &str) -> Option<&Rates> {
        if !self.fallback.get(provider)?.iter().any(|m| m == model) {
            return None;
        }
        self.exact(model).filter(|r| {
            r.input > 0.0
                && r.output > 0.0
                && r.cache_read >= 0.0
                && r.input.is_finite()
                && r.output.is_finite()
                && r.cache_read.is_finite()
        })
    }
    pub fn canonical_name<'a>(&'a self, model: &'a str) -> &'a str {
        self.aliases
            .iter()
            .find(|(pattern, _)| pattern.is_match(model))
            .map_or(model, |(_, canonical)| canonical.as_str())
    }
    pub fn resolve(&self, model: &str) -> Option<Rates> {
        let mut resolved = self.resolved.lock().expect("resolved model prices");
        if let Some(known) = resolved.get(model) {
            return known.clone();
        }
        let rates = self
            .lookup(self.canonical_name(model))
            .or_else(|| self.lookup(model));
        if resolved.len() >= 4096 {
            resolved.clear();
        }
        resolved.insert(model.to_owned(), rates.clone());
        rates
    }
    fn fuzzy(&self, model: &str) -> Option<(&str, &Rates)> {
        self.primary
            .iter()
            .filter(|(key, _)| matches_key(key, model))
            .max_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then(b.cmp(a)))
            .map(|(k, v)| (k.as_str(), v))
    }
    fn multiplier(&self, model: &str) -> Option<f64> {
        self.multipliers.get(model).copied().or_else(|| {
            let model = normalize(model);
            for part in model.split(['/', ':']) {
                for (base, multiplier) in &self.multipliers {
                    let key = normalize(base);
                    if let Some(at) = part.rfind(&key) {
                        let rest = &part[at + key.len()..];
                        if rest.is_empty() || rest.starts_with('-') {
                            return Some(*multiplier);
                        }
                    }
                }
            }
            None
        })
    }
    fn lookup(&self, name: &str) -> Option<Rates> {
        if let Some(rate) = self.own.get(name).or_else(|| self.primary.get(name)) {
            return Some(rate.clone());
        }
        if let Some(base) = name.strip_suffix("-fast") {
            if let Some((key, rate)) = self
                .own
                .get(base)
                .or_else(|| self.primary.get(base))
                .map(|r| (base, r))
                .or_else(|| self.fuzzy(base))
                .or_else(|| self.secondary.get(base).map(|r| (base, r)))
            {
                let mult = if rate.fast != 1.0 {
                    Some(rate.fast)
                } else {
                    self.multiplier(key).or_else(|| self.multiplier(base))
                };
                if let Some(mult) = mult {
                    return Some(rate.clone().scaled(mult));
                }
            }
        } else if let Some((_, rate)) = self.fuzzy(name) {
            return Some(rate.clone());
        }
        self.secondary.get(name).cloned()
    }
}
fn normalize(model: &str) -> String {
    model.replace(['.', '@'], "-")
}
fn contains_key(string: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    string.match_indices(key).any(|(start, _)| {
        if start > 0 && string.as_bytes()[start - 1].is_ascii_alphanumeric() {
            return false;
        }
        let suffix = &string.as_bytes()[start + key.len()..];
        let Some(first) = suffix.first() else {
            return true;
        };
        if first.is_ascii_alphanumeric() {
            return false;
        }
        if !key.as_bytes().last().is_some_and(u8::is_ascii_digit) || !matches!(first, b'-' | b'.') {
            return true;
        }
        let digits = suffix[1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        digits == 0
            || digits == 8
                && suffix
                    .get(1 + digits)
                    .is_none_or(|b| !b.is_ascii_alphanumeric())
    })
}
fn matches_key(a: &str, b: &str) -> bool {
    contains_key(a, b)
        || contains_key(b, a)
        || contains_key(&normalize(a), &normalize(b))
        || contains_key(&normalize(b), &normalize(a))
}

fn is_non_model_word(model: &str) -> bool {
    model.eq_ignore_ascii_case("default") || model.eq_ignore_ascii_case("auto")
}

fn strip_date_suffix(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    if bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        Some(&name[..bytes.len() - 9])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_listed_accepts_price_list_names_and_rejects_aliases() {
        let pricing = Pricing::load(None).unwrap();
        for alias in ["opus", "sonnet", "haiku", "default", "auto", "gemini-4-neon"] {
            assert!(
                pricing.exact_listed(alias).is_none(),
                "{alias} must not match loosely or through alias rules"
            );
        }
        let (name, opus_5_5) = pricing.exact_listed("Claude-Opus-5-5").unwrap();
        assert_eq!(name, "claude-opus-5-5");
        assert_eq!((opus_5_5.input, opus_5_5.output), (4.0, 20.0));
        assert_eq!(
            pricing.exact_listed("claude-opus-4-6").map(|(n, _)| n),
            Some("claude-opus-4-6".into())
        );
        assert_eq!(
            pricing.exact_listed("gpt-5.4").map(|(n, _)| n),
            Some("gpt-5.4".into())
        );
    }

    #[test]
    fn telemetry_listed_applies_alias_rules_only_to_reported_models_and_strips_dates() {
        let pricing = Pricing::load(None).unwrap();

        // Cursor-reported names go through hand-written alias rules to an exact-listed entry.
        let (name, rates) = pricing.telemetry_listed("cursor-grok-4.7-high", true).unwrap();
        assert_eq!(name, "grok-4.7");
        assert_eq!(rates.input, 2.0);

        let (name, _) = pricing.telemetry_listed("Opus 5.5 (Auto Balanced)", true).unwrap();
        assert_eq!(name, "claude-opus-5-5");

        // The same Cursor alias when only picked (agent silent) does NOT use alias rules.
        assert!(pricing.telemetry_listed("cursor-grok-4.7-high", false).is_none());

        // Dated name where only the undated name is on the price list: drop trailing 8-digit date.
        assert!(pricing.exact_listed("claude-sonnet-5-5-20261201").is_none());
        let (name, rates) = pricing.telemetry_listed("claude-sonnet-5-5-20261201", true).unwrap();
        assert_eq!(name, "claude-sonnet-5-5");
        assert_eq!(rates.input, 2.0);
        let (name, _) = pricing.telemetry_listed("claude-sonnet-5-5-20261201", false).unwrap();
        assert_eq!(name, "claude-sonnet-5-5");

        // Picked alias `opus` (and even reported `opus`) never fuzzy-matches.
        assert!(pricing.telemetry_listed("opus", false).is_none());
        assert!(pricing.telemetry_listed("opus", true).is_none());

        // Generic non-model words stay `None` even when reported.
        assert!(pricing.telemetry_listed("default", true).is_none());
        assert!(pricing.telemetry_listed("auto", true).is_none());
        assert!(pricing.telemetry_listed("default", false).is_none());
        assert!(pricing.telemetry_listed("auto", false).is_none());
    }
}
