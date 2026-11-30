//! A model's name in words from its id ("claude-haiku-5-5" is "Haiku 5.5"), as usage and a
//! subagent's model say it.

pub fn capital(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().chain(chars).collect()
}
fn digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}
fn version(s: &str) -> bool {
    digits(s, 1, 2)
}
fn words(parts: &[&str]) -> Vec<String> {
    let mut out = vec![];
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        if version(part) {
            let mut next = i + 1;
            while next < parts.len() && version(parts[next]) {
                next += 1;
            }
            out.push(parts[i..next].join("."));
            i = next;
            continue;
        }
        let name = if part.as_bytes().first() == Some(&b'o')
            && part.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
        {
            part.into()
        } else if matches!(part, "gpt" | "glm" | "oss") {
            part.to_ascii_uppercase()
        } else {
            capital(part)
        };
        out.push(name);
        i += 1;
    }
    out
}
/// A model id's key and its name in words.
pub fn model_name(id: Option<&str>) -> (String, String) {
    let lower = id.unwrap_or("").trim().to_lowercase();
    let raw = lower.rsplit('/').next().unwrap_or("");
    let raw = if raw.ends_with(']') {
        raw.rsplit_once('[').map_or(raw, |(head, _)| head)
    } else {
        raw
    };
    let raw = raw.split('@').next().unwrap_or("");
    let mut parts = raw
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | ':'))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    while parts.len() > 1
        && parts
            .last()
            .is_some_and(|s| digits(s, 6, 8) || *s == "latest")
    {
        parts.pop();
    }
    if parts.len() > 3 {
        let n = parts.len();
        if digits(parts[n - 3], 4, 4) && digits(parts[n - 2], 2, 2) && digits(parts[n - 1], 2, 2) {
            parts.truncate(n - 3);
        }
    }
    if parts.is_empty() {
        return ("unknown".into(), "Unknown model".into());
    }
    let name = if let Some(family) = parts
        .iter()
        .find(|s| matches!(**s, "opus" | "sonnet" | "haiku" | "fable"))
    {
        let numbers = parts
            .iter()
            .copied()
            .filter(|s| version(s))
            .collect::<Vec<_>>()
            .join(".");
        let rest = parts
            .iter()
            .copied()
            .filter(|s| *s != "claude" && *s != *family && !version(s))
            .collect::<Vec<_>>();
        let mut out = vec![capital(family)];
        if !numbers.is_empty() {
            out.push(numbers);
        }
        out.extend(words(&rest));
        out.join(" ")
    } else if parts[0] == "gpt" {
        let after = &parts[1..];
        let mut n = 0;
        while n < after.len()
            && (version(after[n])
                || n == 0
                    && after[n]
                        .as_bytes()
                        .last()
                        .is_some_and(u8::is_ascii_lowercase)
                    && digits(&after[n][..after[n].len() - 1], 1, usize::MAX))
        {
            n += 1;
        }
        let mut out = vec![if n > 0 {
            format!("GPT-{}", after[..n].join("."))
        } else {
            "GPT".into()
        }];
        out.extend(words(&after[n..]));
        out.join(" ")
    } else {
        words(&parts).join(" ")
    };
    let mut key = String::new();
    let mut separator = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            if separator {
                key.push('-');
                separator = false;
            }
            key.push(c);
        } else {
            separator = true;
        }
    }
    if separator {
        key.push('-');
    }
    (key, name)
}
