//! What a repository's names point at, asked the way git itself asks: GitHub's hourly allowance
//! for its API isn't spent on it, so looking at links and the daily check leave it for the rest.

use std::time::Duration;

use super::{library::limited_bytes, store::is_commit_id};

/// A repository's default branch, and what was asked for in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refs {
    pub branch: String,
    head: String,
    /// Branches before tags, by name.
    named: Vec<(String, String)>,
}

impl Refs {
    /// The commit `parts` start with (a branch or tag can have slashes in its name), its name, and
    /// how many of the parts that took. With no parts, the default branch.
    pub fn starting(&self, parts: &[String]) -> Option<(String, Option<String>, usize)> {
        let Some(first) = parts.first() else { return Some((self.head.clone(), None, 0)) };
        let longest = (1..=parts.len()).rev().find_map(|n| {
            let name = parts[..n].join("/");
            self.named.iter().find(|(known, _)| *known == name).map(|(_, commit)| (commit.clone(), Some(name.clone()), n))
        });
        longest.or_else(|| (first == "HEAD").then(|| (self.head.clone(), None, 1)))
    }
}

fn line(text: &str) -> String { format!("{:04x}{text}\n", text.len() + 5) }

/// The question: where HEAD is, and every branch and tag that starts with `first`.
fn question(first: Option<&str>) -> String {
    let mut body = format!("{}0001{}{}{}", line("command=ls-refs"), line("symrefs"), line("peel"), line("ref-prefix HEAD"));
    if let Some(first) = first {
        for kind in ["heads", "tags"] { body.push_str(&line(&format!("ref-prefix refs/{kind}/{first}"))); }
    }
    body + "0000"
}

fn answer(bytes: &[u8]) -> Option<Refs> {
    let (mut head, mut branch, mut heads, mut tags) = (None, None, Vec::new(), Vec::new());
    let mut rest = bytes;
    while rest.len() >= 4 {
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..4]).ok()?, 16).ok()?;
        if size < 4 { rest = &rest[4..]; continue; }
        let row = std::str::from_utf8(rest.get(4..size)?).ok()?.trim_end();
        rest = &rest[size..];
        let mut words = row.split(' ');
        let (commit, name) = (words.next()?, words.next()?);
        if !is_commit_id(commit) { return None; }
        // (A tag with a message of its own points at that first.)
        let mut at = commit.to_owned();
        for extra in words {
            if let Some(target) = extra.strip_prefix("symref-target:refs/heads/") { if name == "HEAD" { branch = Some(target.to_owned()); } }
            else if let Some(peeled) = extra.strip_prefix("peeled:").filter(|c| is_commit_id(c)) { at = peeled.to_owned(); }
        }
        if name == "HEAD" { head = Some(at); }
        else if let Some(name) = name.strip_prefix("refs/heads/") { heads.push((name.to_owned(), at)); }
        else if let Some(name) = name.strip_prefix("refs/tags/") { tags.push((name.to_owned(), at)); }
    }
    heads.extend(tags);
    Some(Refs { branch: branch?, head: head?, named: heads })
}

/// None where git's way doesn't answer (a private repository, none at all, a stand-in without
/// it): the API then says which.
pub(super) async fn read(client: &reqwest::Client, git: &str, repository: &str, first: Option<&str>) -> Option<Refs> {
    let first = first.filter(|name| name.len() <= 240 && !name.chars().any(|c| c.is_control() || c == ' '));
    let reply = client
        .post(format!("{git}/{repository}/git-upload-pack"))
        .header("user-agent", "git/2 Kuvo")
        .header("git-protocol", "version=2")
        .header("content-type", "application/x-git-upload-pack-request")
        .timeout(Duration::from_secs(10))
        .body(question(first))
        .send()
        .await
        .ok()?;
    if !reply.status().is_success() { return None; }
    answer(&limited_bytes(reply, 1024 * 1024).await.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_and_its_answer_as_git_writes_them() {
        assert_eq!(question(Some("v2")), "0014command=ls-refs\n0001000csymrefs\n0009peel\n0014ref-prefix HEAD\n001dref-prefix refs/heads/v2\n001cref-prefix refs/tags/v2\n0000");
        let (a, b, c, d) = ("a".repeat(40), "b".repeat(40), "c".repeat(40), "d".repeat(40));
        let said = format!("{}{}{}{}0000",
            line(&format!("{a} HEAD symref-target:refs/heads/main")),
            line(&format!("{b} refs/heads/fix/wide")),
            line(&format!("{c} refs/heads/fix")),
            line(&format!("{b} refs/tags/v2 peeled:{d}")));
        let refs = answer(said.as_bytes()).unwrap();
        assert_eq!(refs.branch, "main");
        let parts = |path: &str| path.split('/').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(refs.starting(&[]), Some((a, None, 0)));
        assert_eq!(refs.starting(&parts("fix/wide/skills/notes")), Some((b, Some("fix/wide".into()), 2)));
        assert_eq!(refs.starting(&parts("v2/skills")), Some((d, Some("v2".into()), 1)));
        assert_eq!(refs.starting(&parts("gone")), None);
    }
}
