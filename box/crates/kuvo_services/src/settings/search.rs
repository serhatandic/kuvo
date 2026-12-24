//! What a search finds in this computer's settings (`GET kuvo/settings?q=…`): its sections by
//! their words, and the rows and list items on their pages, read as any client reads them. Every
//! client asks each computer, so each finds the same, and none keeps an index of its own.
use super::*;
use futures_util::future::join_all;

/// How long one page may take to be read for a search; one slower is left out.
const READING: Duration = Duration::from_secs(4);
/// The most a search answers.
const MOST: usize = 60;

/// The query's words, lowercase; none for a query of only spaces.
pub(super) fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether every word is in `text` (lowercase).
fn has_all(text: &str, words: &[String]) -> bool {
    words.iter().all(|word| text.contains(word.as_str()))
}

fn text_of(parts: &[&Value]) -> String {
    parts.iter().filter_map(|part| part.as_str()).collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A row found where all the words are in its own title, line and what else it's found by, or in them with its card's
/// title and its page's (at least one in its own: a page's name alone finds the page, not each row).
/// Grok Build is found by its earlier name, Cursor, too.
fn row_found(row: &Value, around: &str, words: &[String]) -> bool {
    let earlier = if row["title"] == "Grok Build" { json!("Cursor") } else { Value::Null };
    let own = text_of(&[&row["title"], &row["line"], &earlier].into_iter().chain(row["keywords"].as_array().into_iter().flatten()).collect::<Vec<_>>());
    !own.trim().is_empty() && words.iter().any(|word| own.contains(word.as_str())) && has_all(&format!("{own} {around}"), words)
}

fn found_row(section: Section, named: &Value, group: &Value, row: &Value) -> Value {
    // (A row with no title of its own, written full width under its card, is named by its card,
    // or its page.)
    let title = [&row["title"], &group["title"], named].into_iter().filter_map(Value::as_str).find(|title| !title.is_empty()).unwrap_or(section.id());
    let mut found = json!({"section":section.id(),"row":row["id"],"title":title});
    if let Some(line) = row["line"].as_str().filter(|line| !line.is_empty()) {
        found["line"] = json!(line);
    }
    if let Some(title) = group["title"].as_str().filter(|title| !title.is_empty()) {
        found["group"] = json!(title);
    }
    found
}

/// What `query` finds on this computer's pages, each section's in its order, then its rows in
/// theirs (a list's items after it). `listed`: the sections as `kuvo/settings` lists them.
pub(super) async fn found(ctx: &Context, listed: &Value, query: &str) -> Vec<Value> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    // (Archived sessions are found by the sessions list's own search; skills and servers aren't
    // listed here.)
    let sections: Vec<Section> = Section::ALL.into_iter()
        .filter(|section| !matches!(section, Section::Archived | Section::Skills | Section::Mcp | Section::Away) && !(ctx.for_agent && *section == Section::Vault)).collect();
    let mut reading = ctx.clone();
    reading.searching = true;
    let reading = &reading;
    let pages = join_all(sections.iter().map(|section| async move { tokio::time::timeout(READING, reading.read(*section)).await.ok() })).await;
    let mut found = Vec::new();
    for (section, page) in sections.into_iter().zip(pages) {
        let described = listed["sections"].as_array().into_iter().flatten().find(|each| each["id"] == section.id());
        let named = described.map_or(&Value::Null, |each| &each["title"]);
        let title = text_of(&[named]);
        // Its own words (its name, its line, what it's found by): the section itself, first.
        if let Some(described) = described {
            let keywords = described["keywords"].as_array().into_iter().flatten().collect::<Vec<_>>();
            let mut parts = vec![&described["title"], &described["line"]];
            parts.extend(keywords);
            if has_all(&text_of(&parts), &words) {
                found.push(json!({"section":section.id(),"title":described["title"],"line":described["line"]}));
            }
        }
        let Some(page) = page else { continue };
        for group in page["groups"].as_array().into_iter().flatten() {
            let around = format!("{title} {}", text_of(&[&group["title"]]));
            for row in group["rows"].as_array().into_iter().flatten() {
                if row_found(row, &around, &words) {
                    found.push(found_row(section, named, group, row));
                }
                let list = format!("{around} {}", text_of(&[&row["title"]]));
                for item in row["items"].as_array().into_iter().flatten() {
                    if row_found(item, &list, &words) {
                        found.push(found_row(section, named, group, item));
                    }
                }
            }
        }
    }
    found.truncate(MOST);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_found_by_its_own_words_its_card_and_page_only_with_them() {
        let row = json!({"id":"keep-awake","title":"Keep this Mac awake","line":"While agents work, also on battery."});
        assert!(row_found(&row, "this computer power", &words("awake")));
        assert!(row_found(&row, "this computer power", &words("power battery")), "a word of its card's with one of its own");
        assert!(!row_found(&row, "this computer power", &words("power")), "its card's word alone finds the card, not each row");
        assert!(!row_found(&row, "", &words("awake sleep")), "every word");
        assert!(!row_found(&json!({"id":"x","title":""}), "awake", &words("awake")), "nothing of its own to show");
        assert!(row_found(&json!({"id":"keep-awake","title":"Keep awake while agents work","keywords":["sleep"]}), "", &words("sleep")), "by a word it doesn't show");
        assert!(words("   ").is_empty());
    }

    #[test]
    fn grok_build_is_found_by_its_earlier_name() {
        let row = json!({"id":"program-cursor","title":"Grok Build","line":""});
        assert!(row_found(&row, "accounts", &words("cursor")) && row_found(&row, "accounts", &words("grok build")));
        assert!(!row_found(&json!({"id":"program-codex-cli","title":"Codex"}), "accounts", &words("cursor")));
    }

    #[test]
    fn a_row_with_no_title_is_named_by_its_card() {
        let group = json!({"id":"every","title":"For Every Session","rows":[]});
        let found = found_row(Section::Instructions, &json!("Instructions"), &group, &json!({"id":"text","title":"","line":"Told to each…"}));
        assert_eq!(found, json!({"section":"instructions","row":"text","title":"For Every Session","line":"Told to each…","group":"For Every Session"}));
        let untitled = found_row(Section::Instructions, &json!("Instructions"), &json!({"id":"x","rows":[]}), &json!({"id":"y","title":"","line":"Words"}));
        assert_eq!(untitled["title"], "Instructions", "its page's name, where its card has none");
    }
}
