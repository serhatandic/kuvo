//! What Kuvo's browser takes from the computer it runs on: the languages its pages are asked for
//! in, and the paper they're saved on. Chrome has a home of its own, so it can't see them itself.
use kuvo_os::locale::{Facts, Paper};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageLocale {
    languages: Vec<String>,
    paper: Paper,
}

impl PageLocale {
    pub fn current() -> Self {
        Self::of(
            kuvo_os::locale::current(),
            std::env::var("KUVO_PAPER").ok().as_deref(),
        )
    }

    /// `paper` is `KUVO_PAPER`, which comes before the computer's own.
    pub fn of(facts: Facts, paper: Option<&str>) -> Self {
        let mut languages: Vec<String> = Vec::new();
        for tag in facts.languages {
            // Each with its plain language after it: a site with no `pt-BR` may have `pt`.
            let plain = tag.split('-').next().unwrap_or_default().to_owned();
            for one in [tag, plain] {
                if !languages.contains(&one) {
                    languages.push(one);
                }
            }
        }
        languages.truncate(6);
        let paper = match paper {
            Some("letter") => Paper::Letter,
            Some("a4") => Paper::A4,
            _ => facts.paper.unwrap_or_default(),
        };
        Self { languages, paper }
    }

    /// The languages in order, as Chrome takes them; `None` leaves Chrome's own.
    pub fn accept_language(&self) -> Option<String> {
        (!self.languages.is_empty()).then(|| self.languages.join(","))
    }

    /// For every request and worker, from the first one.
    pub fn launch_arguments(&self) -> Vec<String> {
        match (self.languages.first(), self.accept_language()) {
            (Some(first), Some(all)) => {
                vec![format!("--lang={first}"), format!("--accept-lang={all}")]
            }
            _ => Vec::new(),
        }
    }

    /// `Page.printToPDF`'s settings. A page that sets its own size in CSS keeps it.
    pub fn print_settings(&self) -> Value {
        let (width, height) = match self.paper {
            Paper::Letter => (8.5, 11.0),
            Paper::A4 => (8.27, 11.69),
        };
        json!({"printBackground":true,"preferCSSPageSize":true,"marginTop":0.5,"marginBottom":0.5,"marginLeft":0.5,"marginRight":0.5,"paperWidth":width,"paperHeight":height})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(languages: &[&str], paper: Option<Paper>, set: Option<&str>) -> PageLocale {
        let languages = languages.iter().map(|tag| (*tag).to_owned()).collect();
        PageLocale::of(Facts { languages, paper }, set)
    }

    #[test]
    fn each_language_is_followed_by_its_plain_one_in_the_persons_order() {
        let accept = |tags: &[&str]| locale(tags, None, None).accept_language();
        assert_eq!(
            accept(&["tr-TR", "en-US", "tr"]).unwrap(),
            "tr-TR,tr,en-US,en"
        );
        assert_eq!(accept(&["en-US", "en-GB"]).unwrap(), "en-US,en,en-GB");
        assert_eq!(
            accept(&["de-DE", "fr-FR", "it-IT", "es-ES"]).unwrap(),
            "de-DE,de,fr-FR,fr,it-IT,it"
        );
        assert_eq!(accept(&[]), None);
    }

    #[test]
    fn paper_set_for_the_box_comes_before_the_computers() {
        let width = |paper, set| locale(&[], paper, set).print_settings()["paperWidth"].as_f64();
        assert_eq!(width(Some(Paper::A4), Some("letter")), Some(8.5));
        assert_eq!(width(Some(Paper::Letter), Some("a4")), Some(8.27));
        for unreadable in [None, Some(""), Some("foolscap")] {
            assert_eq!(width(Some(Paper::Letter), unreadable), Some(8.5));
            assert_eq!(width(None, unreadable), Some(8.27));
        }
    }
}
