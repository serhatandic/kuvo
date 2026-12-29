//! The bots asleep on a rented computer whose plan ended, as its page names them.

/// The most bots a page is given: what a client can have room for in one row.
pub const FACES: usize = 5;
/// How many a title names where it doesn't name them all.
const NAMED: usize = 3;
/// About how wide a title may be (in letters, a wide one counts two): two lines of a narrow window.
const WIDTH: usize = 60;
/// A name is never cut shorter than this.
const SHORTEST: usize = 6;

/// "Juno is asleep", "Juno, Wren and Otto are asleep", "Juno, Wren, Scout and 97 more are asleep":
/// of `count` in all, the first named by `names`. Never "and 1 more", where the name itself fits in
/// its place. Long names are cut, so how many there are is always said.
pub fn title(names: &[&str], count: usize) -> String {
    let count = count.max(names.len());
    let named = &names[..if count <= NAMED + 1 { names.len() } else { names.len().min(NAMED) }];
    let more = count - named.len();
    let words = |names: &[String]| match (names, more) {
        ([], more) => format!("{more} bots are asleep"),
        ([one], 0) => format!("{one} is asleep"),
        ([first @ .., last], 0) => format!("{} and {last} are asleep", first.join(", ")),
        (all, more) => format!("{} and {more} more are asleep", all.join(", ")),
    };
    let bare = width(&words(&vec![String::new(); named.len()]));
    words(&fitted(named, WIDTH.saturating_sub(bare)))
}

/// `names` cut with "…" until they take no more than `room` together, the longest ones first.
fn fitted(names: &[&str], room: usize) -> Vec<String> {
    let widths: Vec<usize> = names.iter().map(|name| width(name)).collect();
    let longest = widths.iter().copied().max().unwrap_or(0);
    let most = (SHORTEST..=longest).rev().find(|most| widths.iter().map(|width| width.min(most)).sum::<usize>() <= room).unwrap_or(SHORTEST);
    names.iter().map(|name| apart(&cut(name, most))).collect()
}

/// `name` in at most `most` letters, its last "…" where it's longer. What's drawn as one letter (an
/// emoji of several, a letter with its accent) is never cut apart.
fn cut(name: &str, most: usize) -> String {
    if width(name) <= most {
        return name.to_owned();
    }
    let (mut kept, mut taken, mut before) = (0, 0, None);
    for (at, letter) in name.char_indices() {
        if !before.is_some_and(|before| joins(before, letter)) {
            if taken > most.saturating_sub(1) {
                break;
            }
            kept = at;
            taken += wide(letter);
        }
        before = Some(letter);
    }
    format!("{}…", name[..kept].trim_end())
}

fn width(words: &str) -> usize {
    let mut before = None;
    words.chars().map(|letter| {
        let joined = before.replace(letter).is_some_and(|before| joins(before, letter));
        if joined { 0 } else { wide(letter) }
    }).sum()
}

fn wide(letter: char) -> usize {
    if matches!(letter, '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ff60}' | '\u{1f000}'..='\u{1faff}' | '\u{20000}'..='\u{3ffff}') { 2 } else { 1 }
}

/// Whether `next` is drawn as part of the letter `before` is in.
fn joins(before: char, next: char) -> bool {
    let flag = |letter| matches!(letter, '\u{1f1e6}'..='\u{1f1ff}');
    before == '\u{200d}' || flag(before) && flag(next)
        || matches!(next, '\u{200d}' | '\u{20e3}' | '\u{300}'..='\u{36f}' | '\u{591}'..='\u{5c7}' | '\u{64b}'..='\u{65f}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}')
}

/// A name written from right to left set apart, so the words around it keep their order.
fn apart(name: &str) -> String {
    if name.chars().any(|letter| matches!(letter, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')) {
        format!("\u{2068}{name}\u{2069}")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_names_up_to_four_and_counts_the_rest_whole() {
        let bots = ["Juno", "Wren", "Scout", "Otto", "Ada"];
        let said = |count: usize| title(&bots[..count.min(FACES)], count);
        assert_eq!(said(1), "Juno is asleep");
        assert_eq!(said(2), "Juno and Wren are asleep");
        assert_eq!(said(3), "Juno, Wren and Scout are asleep");
        assert_eq!(said(4), "Juno, Wren, Scout and Otto are asleep");
        assert_eq!(said(5), "Juno, Wren, Scout and 2 more are asleep");
        assert_eq!(said(6), "Juno, Wren, Scout and 3 more are asleep");
        assert_eq!(said(100), "Juno, Wren, Scout and 97 more are asleep");
        assert_eq!(title(&["Juno", "Juno"], 2), "Juno and Juno are asleep");
    }

    #[test]
    fn long_names_are_cut_and_the_count_is_kept() {
        let long = "Quarterly_Release_Notes_And_Changelog_Keeper_For_The_Whole_Team";
        let said = title(&[long, "Juno", long], 100);
        assert_eq!(said, "Quarterly_Rel…, Juno, Quarterly_Rel… and 97 more are asleep");
        assert!(width(&said) <= WIDTH);
        assert!(width(&title(&[long], 1)) <= WIDTH);
        // An emoji of several is kept whole or left out.
        let family = "👩‍👩‍👧";
        for most in 2..12 {
            let cut = cut(&format!("{family}{family}{family}{family}"), most);
            assert!(cut.trim_end_matches('…').replace(family, "").is_empty(), "{most}: {cut:?}");
        }
        assert_eq!(cut(&format!("{family} Family of the night"), 10), format!("{family} Family…"), "an emoji of several is as wide as one");
        assert_eq!(title(&["שלום", "Juno"], 2), "\u{2068}שלום\u{2069} and Juno are asleep");
    }
}
