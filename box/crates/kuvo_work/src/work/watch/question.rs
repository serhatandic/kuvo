//! A question a session asks, read once from its form (any agent's question tool): each part with
//! its words, its choices and whether one or several are picked. Its lead is told it whole, and
//! answers it part by part (answer_ask).

use serde_json::{Map, Value, json};

/// What kind of ask a form is, as its agent marks it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// A question tool's.
    Question,
    /// OpenCode's own forms (a notice says only that it needs an answer).
    Form,
    /// An MCP server's request for input.
    Elicitation,
    Other,
}

/// How a part is answered.
#[derive(Clone, Debug, PartialEq)]
enum Pick {
    /// One of its choices (or, where it takes them, its own words).
    One,
    /// One or more of its choices.
    Several,
    YesNo,
    /// Only on a page the user opens.
    Link,
}

#[derive(Clone, Debug, PartialEq)]
struct Choice {
    value: String,
    label: String,
    description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    key: String,
    header: Option<String>,
    text: Option<String>,
    choices: Vec<Choice>,
    pick: Pick,
    /// Its own words are taken too, besides its choices.
    other: bool,
    required: bool,
}

/// A session's question, as its form says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    kind: Kind,
    title: Option<String>,
    message: Option<String>,
    parts: Vec<Part>,
}

fn words(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Part {
    fn of(field: &Value) -> Option<Self> {
        let pick = match field["type"].as_str()? {
            "string" => Pick::One,
            "multiselect" => Pick::Several,
            "boolean" => Pick::YesNo,
            "external" => Pick::Link,
            _ => return None,
        };
        let choices = field["options"].as_array().into_iter().flatten();
        let choices = choices
            .filter_map(|option| {
                let value = words(&option["value"])?;
                let label = words(&option["label"]).unwrap_or_else(|| value.clone());
                Some(Choice {
                    value,
                    label,
                    description: words(&option["description"]),
                })
            })
            .collect::<Vec<_>>();
        // (A field of words with no choices takes any.)
        let other = field["custom"] == true || (pick == Pick::One && choices.is_empty());
        Some(Self {
            // (One without a key is said, though it can't be answered here.)
            key: words(&field["key"]).unwrap_or_default(),
            header: words(&field["title"]),
            text: words(&field["description"]),
            choices,
            pick,
            other,
            required: field["required"] != false,
        })
    }

    /// What it asks, in a line: its words, else its header.
    fn asks(&self) -> String {
        self.text
            .clone()
            .or_else(|| self.header.clone())
            .unwrap_or_else(|| "a question".into())
    }

    /// How it's answered, in words.
    fn how(&self) -> &'static str {
        match (&self.pick, self.choices.is_empty(), self.other) {
            (Pick::YesNo, ..) => "yes or no",
            (Pick::Link, ..) => "only the user can answer it, on a page they open",
            (Pick::One, true, _) => "your own words",
            (Pick::One, false, true) => "pick one, or your own words",
            (Pick::One, false, false) => "pick one",
            (Pick::Several, _, true) => "pick one or more, or your own words",
            (Pick::Several, _, false) => "pick one or more",
        }
    }

    /// It whole: what it asks, how it's answered, and its choices, a line each.
    fn whole(&self, number: Option<usize>) -> String {
        let header = self
            .header
            .as_ref()
            .filter(|header| self.text.is_some() && Some(*header) != self.text.as_ref())
            .map(|header| format!("{header}: "))
            .unwrap_or_default();
        let number = number.map(|at| format!("{at}. ")).unwrap_or_default();
        let indent = if number.is_empty() { "" } else { "   " };
        let mut lines = vec![format!("{number}{header}{} ({})", self.asks(), self.how())];
        for choice in &self.choices {
            let about = choice
                .description
                .as_ref()
                .map(|about| format!(": {about}"))
                .unwrap_or_default();
            lines.push(format!("{indent}- {}{about}", choice.label));
        }
        lines.join("\n")
    }

    /// One answer given for it, as its agent takes it: a choice's value, or the words as given.
    fn one(&self, given: &str, number: usize) -> Result<Value, String> {
        let given = given.trim();
        if given.is_empty() {
            return Err(format!("Part {number} has no answer."));
        }
        if let Some(choice) = self
            .choices
            .iter()
            .find(|choice| same(&choice.label, given) || same(&choice.value, given))
        {
            return Ok(json!(choice.value));
        }
        if self.other {
            return Ok(json!(given));
        }
        let labels: Vec<&str> = self
            .choices
            .iter()
            .map(|choice| choice.label.as_str())
            .collect();
        Err(format!(
            "Part {number} ({}) takes one of: {}.",
            self.asks(),
            labels.join(", ")
        ))
    }

    /// The answer its agent took, in words: a choice by its label.
    fn said(&self, answer: &Value) -> String {
        let label = |value: &Value| {
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            let choice = self.choices.iter().find(|choice| choice.value == text);
            choice.map_or(text, |choice| choice.label.clone())
        };
        match answer {
            Value::Array(items) => items.iter().map(label).collect::<Vec<_>>().join(", "),
            Value::Bool(yes) => (if *yes { "yes" } else { "no" }).to_owned(),
            value => label(value),
        }
    }

    /// Its answer from what was given for it.
    fn answer(&self, given: &Value, number: usize) -> Result<Value, String> {
        let texts: Vec<&str> = match given {
            Value::String(text) => vec![text.as_str()],
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            Value::Bool(yes) if self.pick == Pick::YesNo => return Ok(json!(yes)),
            _ => Vec::new(),
        };
        match self.pick {
            Pick::Link => Err(format!(
                "Part {number} ({}) is the user's to answer: tell them in a line.",
                self.asks()
            )),
            Pick::YesNo => match texts.as_slice() {
                [text] if ["yes", "true"].iter().any(|word| same(word, text)) => Ok(json!(true)),
                [text] if ["no", "false"].iter().any(|word| same(word, text)) => Ok(json!(false)),
                _ => Err(format!("Part {number} ({}) takes yes or no.", self.asks())),
            },
            Pick::One => match texts.as_slice() {
                [text] => self.one(text, number),
                _ => Err(format!("Part {number} ({}) takes one answer.", self.asks())),
            },
            Pick::Several if texts.is_empty() => Err(format!("Part {number} has no answer.")),
            Pick::Several => texts
                .iter()
                .map(|text| self.one(text, number))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
        }
    }
}

/// The JSON an answer was given as: by part, or several choices. None for words.
fn parsed(given: &Value) -> Option<Value> {
    let given = match given {
        Value::String(text) => serde_json::from_str(text.trim()).ok()?,
        given => given.clone(),
    };
    (given.is_object() || given.is_array()).then_some(given)
}

impl Question {
    /// The question a form asks (a client's card for it).
    pub fn of(form: &Value) -> Self {
        let kind = match form["metadata"]["kind"].as_str() {
            Some("question") => Kind::Question,
            Some("form") => Kind::Form,
            Some("mcp-elicitation") => Kind::Elicitation,
            _ => Kind::Other,
        };
        let shown = |field: &&Value| {
            field["hidden"] != true && field["when"].as_array().is_none_or(Vec::is_empty)
        };
        let fields = form["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(shown);
        Self {
            kind,
            title: words(&form["title"]),
            message: words(&form["metadata"]["message"]),
            parts: fields.filter_map(Part::of).collect(),
        }
    }

    /// It in a line, as a notice says it.
    pub fn summary(&self) -> String {
        match (self.kind, self.parts.as_slice()) {
            (Kind::Elicitation, parts) => self
                .message
                .clone()
                .or_else(|| parts.first().and_then(|part| part.text.clone()))
                .or_else(|| parts.first().and_then(|part| part.header.clone()))
                .unwrap_or_else(|| "Needs your answer.".into()),
            (Kind::Question, [part]) if part.pick == Pick::One => part
                .text
                .clone()
                .or_else(|| part.header.clone())
                .or_else(|| self.title.clone())
                .unwrap_or_else(|| "Has a question for you.".into()),
            (Kind::Question, _) => "Has a question for you.".into(),
            (Kind::Form | Kind::Other, _) => "Needs your answer.".into(),
        }
    }

    /// It whole, for its lead to answer: each part with how it's answered and its choices.
    pub fn whole(&self) -> String {
        match self.parts.as_slice() {
            [] => self
                .message
                .clone()
                .or_else(|| self.title.clone())
                .unwrap_or_else(|| "a question".into()),
            [part] => part.whole(None),
            parts => {
                let each: Vec<String> = parts
                    .iter()
                    .enumerate()
                    .map(|(at, part)| part.whole(Some(at + 1)))
                    .collect();
                format!("{} questions:\n{}", parts.len(), each.join("\n"))
            }
        }
    }

    /// How its lead answers it with answer_ask, in words.
    pub fn how_to_answer(&self) -> String {
        match self.parts.as_slice() {
            [part] if part.pick == Pick::Several => {
                return "Answer with answer_ask (answer: a choice's label, or several as JSON: [\"<label>\", …])".into();
            }
            [_] | [] => {
                return "Answer with answer_ask (answer: a choice's label, or your own words)"
                    .into();
            }
            _ => {}
        }
        let each: Vec<String> = self
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| match part.pick {
                Pick::Several => format!("\"{}\": [\"<label>\", …]", at + 1),
                _ => format!("\"{}\": \"<label or words>\"", at + 1),
            })
            .collect();
        format!(
            "Answer every part at once with answer_ask, answer as JSON by part number: {{{}}}",
            each.join(", ")
        )
    }

    /// An answer its agent took, in words: each part's choices by their labels.
    pub fn said(&self, answer: &Map<String, Value>) -> String {
        let each: Vec<String> = self
            .parts
            .iter()
            .filter_map(|part| {
                let words = part.said(answer.get(&part.key)?);
                Some(match (&part.header, self.parts.len()) {
                    (Some(header), 2..) => format!("{header}: {words}"),
                    _ => words,
                })
            })
            .collect();
        each.join("; ")
    }

    /// An answer its lead gave as JSON (`given`), as people read it; none for plain words, which
    /// stay as they were written.
    pub fn answer_words(&self, given: &Value, answer: &Map<String, Value>) -> Option<kuvo_engine::AnswerWords> {
        parsed(given)?;
        let line = self.said(answer);
        let words = match self.parts.as_slice() {
            [_, _, ..] => {
                let each = self.parts.iter().filter_map(|part| {
                    let asks = part.asks().split_whitespace().collect::<Vec<_>>().join(" ");
                    Some(format!("**{asks}**\n\n{}", part.said(answer.get(&part.key)?)))
                });
                each.collect::<Vec<_>>().join("\n\n")
            }
            _ => line.clone(),
        };
        Some(kuvo_engine::AnswerWords { line, words })
    }

    /// The answer its agent takes (by each part's key), from what its lead gave: words for a
    /// question of one part, else a JSON object by part number (or header). Why not, in words.
    pub fn answer(&self, given: &Value) -> Result<Map<String, Value>, String> {
        let given = parsed(given).unwrap_or_else(|| given.clone());
        let by_part: Vec<(usize, &Part, Option<&Value>)> = match (&given, self.parts.as_slice()) {
            (Value::Object(given), parts) => {
                let mut by_part = Vec::new();
                for (at, part) in parts.iter().enumerate() {
                    let named = given.iter().find(|(name, _)| {
                        name.trim() == (at + 1).to_string()
                            || same(name, &part.key)
                            || part
                                .header
                                .as_deref()
                                .is_some_and(|header| same(name, header))
                    });
                    by_part.push((at + 1, part, named.map(|(_, value)| value)));
                }
                by_part
            }
            (_, [part]) => vec![(1, part, Some(&given))],
            (_, []) => return Err("It asks nothing that can be answered here.".into()),
            (_, parts) => {
                return Err(format!(
                    "It asks {} questions: {}.",
                    parts.len(),
                    self.how_to_answer()
                ));
            }
        };
        let mut answer = Map::new();
        let mut wrong = Vec::new();
        if by_part.iter().any(|(_, part, _)| part.key.is_empty()) {
            return Err("It can't be answered here: tell the user in a line.".into());
        }
        for (number, part, value) in by_part {
            match value.filter(|value| !value.is_null()) {
                Some(value) => match part.answer(value, number) {
                    Ok(value) => {
                        answer.insert(part.key.clone(), value);
                    }
                    Err(why) => wrong.push(why),
                },
                None if part.required => wrong.push(format!("Part {number} has no answer.")),
                None => {}
            }
        }
        if !wrong.is_empty() {
            return Err(wrong.join(" "));
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Value {
        json!({"id": "que_1", "title": "Questions", "metadata": {"kind": "question"}, "fields": [
            {"key": "q0", "type": "string", "required": true, "title": "Database", "description": "Which database?",
             "options": [{"value": "Postgres", "label": "Postgres"}, {"value": "SQLite", "label": "SQLite", "description": "One file"}], "custom": true},
            {"key": "q1", "type": "multiselect", "required": true, "title": "Features", "description": "Which features?",
             "options": [{"value": "Auth", "label": "Auth"}, {"value": "Billing", "label": "Billing"}]},
            {"key": "q2", "type": "boolean", "required": false, "title": "Docs", "description": "Write docs?"},
        ]})
    }

    #[test]
    fn every_part_is_said_with_its_choices_and_how_its_picked() {
        let whole = Question::of(&form()).whole();
        assert_eq!(
            whole,
            "3 questions:\n1. Database: Which database? (pick one, or your own words)\n   - Postgres\n   - SQLite: One file\n2. Features: Which features? (pick one or more)\n   - Auth\n   - Billing\n3. Docs: Write docs? (yes or no)"
        );
    }

    #[test]
    fn each_part_is_answered_by_label_by_number_or_header() {
        let question = Question::of(&form());
        let answer = question
            .answer(&json!(
                r#"{"1": "sqlite", "Features": ["Auth", "billing"], "3": "yes"}"#
            ))
            .unwrap();
        assert_eq!(
            question.said(&answer),
            "Database: SQLite; Features: Auth, Billing; Docs: yes"
        );
        assert_eq!(
            Value::Object(answer),
            json!({"q0": "SQLite", "q1": ["Auth", "Billing"], "q2": true})
        );
        // Its own words where a part takes them, as "Other".
        let answer = question
            .answer(&json!({"1": "MySQL", "2": "Auth"}))
            .unwrap();
        assert_eq!(
            Value::Object(answer),
            json!({"q0": "MySQL", "q1": ["Auth"]})
        );
    }

    #[test]
    fn an_answer_given_as_json_is_said_in_words_and_words_stay_as_they_are() {
        let shown = |question: &Question, given: Value| question.answer_words(&given, &question.answer(&given).unwrap());
        let several = Question::of(&form());
        let words = shown(&several, json!(r#"{"3": true, "2": ["Auth", "billing"], "1": "sqlite"}"#)).unwrap();
        assert_eq!(words.line, "Database: SQLite; Features: Auth, Billing; Docs: yes");
        assert_eq!(words.words, "**Which database?**\n\nSQLite\n\n**Which features?**\n\nAuth, Billing\n\n**Write docs?**\n\nyes");

        let mut one = form();
        one["fields"].as_array_mut().unwrap().truncate(1);
        assert_eq!(shown(&Question::of(&one), json!("MySQL {8}")), None);
        assert_eq!(shown(&Question::of(&one), json!("[MySQL], as before")), None);
        let mut picks = form();
        picks["fields"] = json!([picks["fields"][1]]);
        let words = shown(&Question::of(&picks), json!(r#"["Auth", "Billing"]"#)).unwrap();
        assert_eq!((words.line.as_str(), words.words.as_str()), ("Auth, Billing", "Auth, Billing"));
    }

    #[test]
    fn a_wrong_or_missing_part_is_refused_with_why() {
        let question = Question::of(&form());
        let why = question
            .answer(&json!({"1": "Postgres", "2": ["Payments"]}))
            .unwrap_err();
        assert_eq!(why, "Part 2 (Which features?) takes one of: Auth, Billing.");
        let why = question.answer(&json!({"2": ["Auth"]})).unwrap_err();
        assert_eq!(why, "Part 1 has no answer.");
        let why = question.answer(&json!("Postgres")).unwrap_err();
        assert!(
            why.starts_with("It asks 3 questions: Answer every part at once"),
            "{why}"
        );
    }

    #[test]
    fn a_question_of_one_part_takes_words() {
        let one = json!({"metadata": {"kind": "question"}, "fields": [{"key": "answer", "type": "string", "title": "Which?"}]});
        let question = Question::of(&one);
        assert_eq!(question.summary(), "Which?");
        assert_eq!(question.whole(), "Which? (your own words)");
        assert_eq!(
            Value::Object(question.answer(&json!("The red one")).unwrap()),
            json!({"answer": "The red one"})
        );
    }
}
