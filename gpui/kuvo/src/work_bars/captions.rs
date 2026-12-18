use super::*;

pub(super) const CAPTION_LIMIT: usize = 15;

pub(super) fn is_caption_sep(ch: char) -> bool {
    matches!(ch, '-' | '_' | ' ' | '.' | '/')
}

pub(super) fn strip_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 5
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    }
}

pub(super) fn shared_prefix_bytes(stems: &[&str]) -> usize {
    if stems.len() < 2 {
        return 0;
    }
    let first = stems[0];
    let mut raw_bytes = 0usize;
    let mut raw_chars = 0usize;
    let mut sep_bytes = 0usize;
    let mut iters: Vec<_> = stems[1..].iter().map(|s| s.chars()).collect();
    for ch in first.chars() {
        if iters.iter_mut().all(|it| it.next() == Some(ch)) {
            raw_bytes += ch.len_utf8();
            raw_chars += 1;
            if is_caption_sep(ch) {
                sep_bytes = raw_bytes;
            }
        } else {
            break;
        }
    }
    if sep_bytes > 0 && stems.iter().all(|s| s.len() > sep_bytes) {
        return sep_bytes;
    }
    if raw_chars >= 6 && stems.iter().all(|s| s.len() > raw_bytes) {
        // Keep at least a couple of characters of context if stripping leaves 1-char tails.
        let min_tail = stems.iter().map(|s| s[raw_bytes..].chars().count()).min().unwrap_or(0);
        if min_tail >= 2 {
            return raw_bytes;
        }
        let back = 2 - min_tail;
        let keep_chars = raw_chars.saturating_sub(back);
        if keep_chars >= 4 {
            let cut = first.char_indices().nth(keep_chars).map_or(0, |(idx, _)| idx);
            if stems.iter().all(|s| s.len() > cut) {
                return cut;
            }
        }
    }
    0
}

pub(super) fn shared_suffix_bytes(stems: &[&str]) -> usize {
    if stems.len() < 2 {
        return 0;
    }
    let first = stems[0];
    let mut raw_bytes = 0usize;
    let mut sep_bytes = 0usize;
    let mut iters: Vec<_> = stems[1..].iter().map(|s| s.chars().rev()).collect();
    for ch in first.chars().rev() {
        if iters.iter_mut().all(|it| it.next() == Some(ch)) {
            raw_bytes += ch.len_utf8();
            if is_caption_sep(ch) {
                sep_bytes = raw_bytes;
            }
        } else {
            break;
        }
    }
    if sep_bytes > 0 && stems.iter().all(|s| s.len() > sep_bytes) {
        sep_bytes
    } else {
        0
    }
}

pub(super) fn take_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub(super) fn join_pair(first: &str, last: &str, limit: usize) -> String {
    let first_len = first.chars().count();
    let last_len = last.chars().count();
    if first_len + 1 + last_len <= limit {
        return format!("{first}-{last}");
    }
    let tail_budget = last_len.min((limit / 2).max(4));
    let head_budget = limit.saturating_sub(tail_budget + 1);
    if head_budget >= 3 {
        let head = take_chars(first, head_budget);
        let tail = if last_len <= tail_budget {
            last.to_owned()
        } else {
            take_chars(last, tail_budget)
        };
        format!("{head}-{tail}")
    } else {
        take_chars(first, limit.saturating_sub(1)) + "…"
    }
}

pub(super) fn compact_stem(stem: &str, limit: usize) -> String {
    if stem.chars().count() <= limit {
        return stem.to_owned();
    }
    let tokens: Vec<&str> = stem.split(|c| matches!(c, '-' | '_' | ' ')).filter(|t| !t.is_empty()).collect();
    match tokens.as_slice() {
        [first, .., last] if tokens.len() >= 2 => join_pair(first, last, limit),
        _ => kuvo_ui::middle_cut(stem, limit),
    }
}

/// Builds readable, distinct captions for the visible thumbnail strip: drops extensions and any
/// prefix (or suffix, when needed) shared across visible names, then keeps distinguishing tokens
/// within the tile's width. Full filenames remain on hover.
pub(super) fn strip_captions(names: &[&str]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let raw_stems: Vec<&str> = names.iter().map(|name| strip_extension(name)).collect();
    let prefix = shared_prefix_bytes(&raw_stems);
    let mut trimmed: Vec<&str> = raw_stems
        .iter()
        .map(|s| s[prefix..].trim_start_matches(is_caption_sep))
        .collect();
    if trimmed.iter().any(|s| s.is_empty()) {
        trimmed = raw_stems.clone();
    }
    if trimmed.len() >= 2 && trimmed.iter().any(|s| s.chars().count() > CAPTION_LIMIT) {
        let suffix = shared_suffix_bytes(&trimmed);
        if suffix > 0 {
            let shortened: Vec<&str> = trimmed
                .iter()
                .map(|s| s[..s.len() - suffix].trim_end_matches(is_caption_sep))
                .collect();
            if shortened.iter().all(|s| !s.is_empty()) {
                trimmed = shortened;
            }
        }
    }

    let mut captions: Vec<String> = trimmed.iter().map(|s| compact_stem(s, CAPTION_LIMIT)).collect();

    // If shortening made two visible tiles collide, switch each colliding tile to its first
    // differing token (paired with its trailing token when it fits), or fall back to extensions.
    let mut seen: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, cap) in captions.iter().enumerate() {
        seen.entry(cap.clone()).or_default().push(idx);
    }
    for group in seen.into_values().filter(|g| g.len() > 1) {
        let tokenized: Vec<Vec<&str>> = group
            .iter()
            .map(|&i| trimmed[i].split(|c| matches!(c, '-' | '_' | ' ')).filter(|t| !t.is_empty()).collect())
            .collect();
        let max_tokens = tokenized.iter().map(Vec::len).max().unwrap_or(0);
        let diff_at = (0..max_tokens).find(|&pos| {
            let first = tokenized[0].get(pos).copied();
            tokenized[1..].iter().any(|toks| toks.get(pos).copied() != first)
        });
        let mut resolved = Vec::with_capacity(group.len());
        if let Some(pos) = diff_at {
            for toks in &tokenized {
                let candidate = match (toks.get(pos).copied(), toks.last().copied()) {
                    (Some(diff), Some(last)) if pos + 1 < toks.len() && diff != last => {
                        join_pair(diff, last, CAPTION_LIMIT)
                    }
                    (Some(diff), _) => {
                        if diff.chars().count() <= CAPTION_LIMIT {
                            diff.to_owned()
                        } else {
                            kuvo_ui::middle_cut(diff, CAPTION_LIMIT)
                        }
                    }
                    _ => String::new(),
                };
                resolved.push(candidate);
            }
        }
        let unique = resolved.len() == group.len()
            && resolved.iter().all(|s| !s.is_empty())
            && resolved.iter().collect::<HashSet<_>>().len() == group.len();
        if unique {
            for (idx, cap) in group.into_iter().zip(resolved) {
                captions[idx] = cap;
            }
        } else {
            for idx in group {
                let name = names[idx];
                captions[idx] = if name.chars().count() <= CAPTION_LIMIT {
                    name.to_owned()
                } else {
                    kuvo_ui::middle_cut(name, CAPTION_LIMIT)
                };
            }
        }
    }
    captions
}
