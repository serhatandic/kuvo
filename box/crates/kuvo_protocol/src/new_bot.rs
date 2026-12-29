//! What New Bot works out before a bot exists: what one is called until it names itself, and
//! another face for it. A box and an app work both out here, so a bot made on an older computer is
//! called and drawn by the same rule.

/// What a bot is called when nothing it was told gives a name.
pub const UNNAMED: &str = "New Bot";

const MOST_WORDS: usize = 5;
const MOST_CHARS: usize = 32;

/// Words a name doesn't end on, where the sentence went on after them.
const NOT_LAST: &[&str] = &[
    "a", "about", "all", "an", "and", "any", "at", "by", "each", "every", "for", "from", "if", "in", "into", "me", "my", "of", "on", "or", "our", "that", "the", "their", "this", "to", "us", "when",
    "whether", "which", "with", "your",
];

/// What a bot made without a name is called until it names itself: the start of what it was told to
/// do ("Every Monday at 9, tell me…" is "Every Monday at 9").
pub fn name_from(words: &str) -> String {
    let line = words.lines().map(|line| line.trim_start_matches(|ch: char| ch.is_whitespace() || "#-*>•".contains(ch))).find(|line| line.chars().any(char::is_alphanumeric)).unwrap_or_default();
    let mut name: Vec<&str> = Vec::new();
    let mut length = 0;
    let mut cut = false;
    for word in line.split_whitespace().filter(|word| !word.contains("://")) {
        let bare = word.trim_matches(|ch: char| !ch.is_alphanumeric() && !"@+%".contains(ch));
        if bare.is_empty() {
            continue;
        }
        let chars = bare.chars().count();
        if name.len() == MOST_WORDS || (!name.is_empty() && length + 1 + chars > MOST_CHARS) {
            cut = true;
            break;
        }
        length += chars + usize::from(!name.is_empty());
        name.push(bare);
        // (A clause ends the name, unless it's a single word: "Hey, watch the build".)
        if name.len() > 1 && word.ends_with([',', '.', ';', ':', '!', '?', '，', '。', '、', '；', '：', '！', '？']) {
            break;
        }
    }
    while cut && name.len() > 1 && name.last().is_some_and(|last| NOT_LAST.contains(&last.to_lowercase().as_str())) {
        name.pop();
    }
    // (Languages written without spaces are one long word.)
    let name: String = name.join(" ").chars().take(MOST_CHARS).collect();
    let mut chars = name.trim_end().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => UNNAMED.to_owned(),
    }
}

/// `name`, with a number where one of `taken` has it already.
pub fn free_name<'a>(name: &str, taken: impl IntoIterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<String> = taken.into_iter().map(str::to_lowercase).collect();
    std::iter::once(name.to_owned()).chain((2..).map(|at| format!("{name} {at}"))).find(|each| !taken.contains(&each.to_lowercase())).expect("numbers don't run out")
}

/// Another color and shape: neither is `now`'s, and none of `taken` has the two together (while
/// there are any left), and a color that's only ever picked is none. `seed` picks among them. None: there's nothing else to have.
pub fn another_look(colors: &[String], shapes: &[String], taken: &[(String, String)], now: Option<(&str, &str)>, seed: u64) -> Option<(String, String)> {
    let all: Vec<(String, String)> = colors
        .iter()
        .filter(|color| crate::bot_look::given_by_itself(color))
        .flat_map(|color| shapes.iter().map(move |shape| (color.clone(), shape.clone())))
        .filter(|(color, shape)| now.is_none_or(|now| color != now.0 && shape != now.1))
        .collect();
    let free: Vec<_> = all.iter().filter(|look| !taken.contains(look)).cloned().collect();
    let from = if free.is_empty() { all } else { free };
    let at = usize::try_from(seed % u64::try_from(from.len().max(1)).ok()?).ok()?;
    from.into_iter().nth(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_called_after_the_start_of_what_it_was_told() {
        for (words, name) in [
            ("Every Monday at 9, tell me what changed in our repositories", "Every Monday at 9"),
            ("Watch new bug reports in the website project", "Watch new bug reports"),
            ("watch the build.", "Watch the build"),
            ("Hey, watch the build", "Hey watch the build"),
            ("\n\n## Daily digest\nSend it at 7.", "Daily digest"),
            ("https://example.com/feed check this", "Check this"),
            ("Jeden Montag um neun sagst du mir was neu ist", "Jeden Montag um neun sagst"),
            ("每周一早上九点告诉我我们的代码库里发生了什么变化以及哪些问题需要我来处理谢谢你了", "每周一早上九点告诉我我们的代码库里发生了什么变化以及哪些问题需要"),
            ("Internationalization-and-localization-of-everything now", "Internationalization-and-localiz"),
            ("…", UNNAMED),
            ("", UNNAMED),
        ] {
            assert_eq!(name_from(words), name, "{words}");
        }
    }

    #[test]
    fn a_name_another_bot_has_gets_a_number() {
        assert_eq!(free_name("Digest", ["Mira"]), "Digest");
        assert_eq!(free_name("Digest", ["digest", "Digest 2"]), "Digest 3");
    }

    #[test]
    fn another_look_is_never_the_one_shown_nor_one_a_bot_has() {
        let list = |all: &[&str]| all.iter().map(|each| (*each).to_owned()).collect::<Vec<_>>();
        let (colors, shapes) = (list(&["mint", "sky", "pink", "black", "white"]), list(&["round", "gem", "bloom"]));
        let taken = vec![("sky".to_owned(), "gem".to_owned())];
        for seed in 0..40 {
            let (color, shape) = another_look(&colors, &shapes, &taken, Some(("mint", "round")), seed).expect("one");
            assert!(color != "black" && color != "white" && color != "mint" && shape != "round" && (color.as_str(), shape.as_str()) != ("sky", "gem"), "{color} {shape}");
        }
        // Every pair is a bot's already: still another one.
        let every: Vec<_> = colors.iter().flat_map(|color| shapes.iter().map(move |shape| (color.clone(), shape.clone()))).collect();
        assert!(another_look(&colors, &shapes, &every, Some(("mint", "round")), 3).is_some());
        assert_eq!(another_look(&[], &shapes, &[], None, 3), None);
    }
}
