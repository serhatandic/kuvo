//! Display order only. Picking a default still uses the agent's own priority.
use std::{cmp::Reverse, collections::HashMap};

pub(crate) struct Model<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub released: Option<i64>,
    pub family: Option<&'a str>,
    pub kind: Option<&'a str>,
}

fn specialty(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "healthcare"
                    | "medical"
                    | "cyber"
                    | "cybersecurity"
                    | "safety"
                    | "guard"
                    | "moderation"
                    | "translate"
                    | "translation"
                    | "embedding"
                    | "rerank"
            )
        })
}

fn base_and_speed(name: &str) -> (&str, u8) {
    let trimmed = name.trim_end_matches([')', ']']);
    let Some((base, suffix)) = trimmed.rsplit_once([' ', '-', '_', '(', '[']) else {
        return (name, 0);
    };
    let speed = match suffix {
        "fast" => 1,
        "flex" => 2,
        "ultrafast" => 3,
        _ => return (name, 0),
    };
    (base.trim_end(), speed)
}

// Undated lists (notably coding agents) have no common timeline across
// families. Compare versions within a series and keep the agent's series order.
fn version(name: &str) -> (&str, Vec<u32>) {
    let at = name
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(name.len());
    let number = name[at..]
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()
        .unwrap_or_default();
    (
        &name[..at],
        number
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect(),
    )
}

pub(crate) fn ordered<'a, T>(
    models: impl Iterator<Item = &'a T>,
    describe: impl Fn(&'a T) -> Model<'a>,
) -> Vec<&'a T> {
    struct Group<'a, T> {
        provider: usize,
        special: bool,
        released: Option<i64>,
        series: usize,
        version: Vec<u32>,
        position: usize,
        rows: Vec<(u8, &'a T)>,
    }

    let mut providers = HashMap::new();
    let mut series = HashMap::new();
    let mut groups = HashMap::new();
    for (at, model) in models.enumerate() {
        let info = describe(model);
        let provider = *providers.entry(info.provider).or_insert(at);
        let name = info.name.to_ascii_lowercase();
        let (base, speed) = base_and_speed(&name);
        let group = groups
            .entry((provider, base.to_owned()))
            .or_insert_with(|| {
                let (prefix, version) = version(base);
                Group {
                    provider,
                    special: false,
                    released: info.released,
                    series: *series.entry((provider, prefix.to_owned())).or_insert(at),
                    version,
                    position: at,
                    rows: Vec::new(),
                }
            });
        group.special |= [info.kind, info.family, Some(info.name), Some(info.id)]
            .into_iter()
            .flatten()
            .any(specialty);
        // A speed may arrive first. Use the base model's date and position.
        if speed == 0 {
            group.released = info.released;
            group.position = at;
        }
        group.rows.push((speed, model));
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by_cached_key(|g| {
        (
            g.provider,
            g.special,
            Reverse(g.released),
            g.series,
            Reverse(g.version.clone()),
            g.position,
        )
    });
    groups
        .into_iter()
        .flat_map(|mut group| {
            group.rows.sort_by_key(|(speed, _)| *speed);
            group.rows.into_iter().map(|(_, model)| model)
        })
        .collect()
}
