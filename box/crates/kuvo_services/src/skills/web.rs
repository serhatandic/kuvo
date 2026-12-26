//! Pages and files from the web, for a link someone pasted. They're untrusted: read with a limit
//! on size and time, never run, and never from the person's own network.

use std::{net::{IpAddr, Ipv4Addr, SocketAddr}, sync::LazyLock, time::Duration};

use regex::Regex;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::Value;
use url::{Host, Url};

use super::{library::limited_bytes, store::SkillFailure};

const HOPS: usize = 5;
pub(super) const PAGE_BYTES: usize = 3 * 1024 * 1024;

/// An address anyone can reach: not this computer, its network, or a private one laid over it.
pub(crate) fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_documentation()
                || a == 0 || a >= 240 || (a == 100 && (64..128).contains(&b)) || (a == 192 && b == 0 && ip.octets()[2] == 0))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let inner = ip.to_ipv4_mapped().or_else(|| (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]).then(|| {
                Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]))
            }));
            if let Some(v4) = inner { return public(IpAddr::V4(v4)); }
            !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || s[..6] == [0; 6])
        }
    }
}

/// Only a web address on the public internet, by its name.
pub(crate) fn allowed(url: &Url) -> bool {
    // (A fixture box's stand-in services, whose certificate it trusts: `Connections`.)
    #[cfg(feature = "agent-runtime-fixture")]
    if url.scheme() == "https" && url.host_str() == Some("localhost") && std::env::var("KUVO_TEST_MARKETPLACE_TLS").as_deref() == Ok("1") { return true; }
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.port().is_none()
        && match url.host() {
            Some(Host::Domain(name)) => name.contains('.') && ![".local", ".localhost", ".internal", ".home.arpa", ".lan"].iter().any(|end| name.trim_end_matches('.').ends_with(end)),
            Some(Host::Ipv4(ip)) => public(ip.into()),
            Some(Host::Ipv6(ip)) => public(ip.into()),
            None => false,
        }
}

/// A public name can still point into the person's network: its addresses are checked where the
/// connection is made, so they can't change in between.
struct PublicOnly;

pub(crate) async fn public_addresses(name: &str) -> Result<Vec<SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    let found: Vec<_> = tokio::net::lookup_host((name, 0)).await?.collect();
    if found.is_empty() || !found.iter().all(|addr| public(addr.ip())) {
        return Err("not a public address".into());
    }
    Ok(found)
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = public_addresses(name.as_str()).await?;
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

pub(super) struct Web {
    client: reqwest::Client,
    /// A test's stand-in for every site: `<base>/<host>/<path>`.
    stand_in: Option<String>,
}

pub(super) struct Fetched {
    /// Where it was in the end.
    pub url: Url,
    pub status: u16,
    pub kind: String,
    pub bytes: Vec<u8>,
}

impl Web {
    pub fn new(stand_in: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(std::sync::Arc::new(PublicOnly))
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self { client, stand_in }
    }

    pub async fn get(&self, url: &Url, limit: usize) -> Result<Fetched, SkillFailure> {
        let mut at = url.clone();
        for _ in 0..=HOPS {
            if !allowed(&at) { return Err(SkillFailure::new(422, "That link leads to an address Kuvo doesn’t open.")); }
            super::look::check_link(at.as_str()).await?;
            let host = at.host_str().unwrap_or_default().to_owned();
            let asked = match &self.stand_in {
                Some(base) => format!("{base}/{host}{}{}", at.path(), at.query().map(|q| format!("?{q}")).unwrap_or_default()),
                None => at.to_string(),
            };
            let reply = self.client.get(asked)
                .header("user-agent", "Mozilla/5.0 (compatible; Kuvo)")
                .header("accept", "text/html, text/markdown, text/plain, */*;q=0.5")
                .send().await
                .map_err(|_| SkillFailure::new(502, format!("Kuvo couldn’t open {host}. Check the link and this computer’s connection.")))?;
            if reply.status().is_redirection()
                && let Some(next) = reply.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|to| at.join(to).ok())
            {
                at = next;
                continue;
            }
            let kind = reply.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
            return Ok(Fetched { status: reply.status().as_u16(), kind, bytes: limited_bytes(reply, limit).await?, url: at });
        }
        Err(SkillFailure::new(422, "That link only leads from one address to the next."))
    }
}

/// What a page says that can lead to a skill: its text by lines, and its links in order.
#[derive(Debug, Default)]
pub(super) struct Page { pub text: String, pub links: Vec<String> }

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<!--.*?-->|<(script|style|svg|noscript|template)\b.*?</(?:script|style|svg|noscript|template)\s*>|<(/?)([a-z][a-z0-9-]*)((?:[^<>"']|"[^"]*"|'[^']*')*)>"#).unwrap());
static SITE_DATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<script\b[^>]*\bapplication/ld\+json\b[^>]*>(.*?)</script\s*>"#).unwrap());
static HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap());
static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s<>"'`)\]]+"#).unwrap());

fn entities(text: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#x?[0-9a-fA-F]{1,6}|[a-zA-Z]{2,6});").unwrap());
    ENTITY.replace_all(text, |found: &regex::Captures| {
        let name = &found[1];
        let code = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")).and_then(|n| u32::from_str_radix(n, 16).ok())
            .or_else(|| name.strip_prefix('#').and_then(|n| n.parse().ok()));
        match name {
            "amp" => "&".into(), "lt" => "<".into(), "gt" => ">".into(), "quot" => "\"".into(), "apos" => "'".into(), "nbsp" => " ".into(),
            _ => code.and_then(char::from_u32).map_or_else(|| found[0].to_owned(), String::from),
        }
    }).into_owned()
}

impl Page {
    pub fn html(html: &str) -> Self {
        // (Inside a line: a command shown in colours is many of these.)
        const INLINE: &[&str] = &["span", "b", "i", "em", "strong", "mark", "wbr", "font", "small", "u"];
        let (mut text, mut links, mut from) = (String::new(), Vec::new(), 0);
        for tag in TAG.captures_iter(html) {
            let whole = tag.get(0).unwrap();
            text.push_str(&html[from..whole.start()]);
            from = whole.end();
            let Some(name) = tag.get(3) else { continue };
            if !INLINE.contains(&name.as_str().to_ascii_lowercase().as_str()) { text.push('\n'); }
            if tag[2].is_empty() && name.as_str().eq_ignore_ascii_case("a")
                && let Some(href) = HREF.captures(&tag[4]).and_then(|h| h.get(1).or(h.get(2)).or(h.get(3)))
            {
                links.push(entities(href.as_str()).trim().to_owned());
            }
        }
        text.push_str(&html[from..]);
        // Where the site says it's also at, for search engines: some name their GitHub only there.
        for data in SITE_DATA.captures_iter(html) {
            if let Ok(data) = serde_json::from_str(&data[1]) { also_at(&data, false, &mut links); }
        }
        Self { text: entities(&text), links }
    }

    /// Markdown or plain text.
    pub fn plain(text: &str) -> Self {
        let links = BARE.find_iter(text).map(|m| m.as_str().trim_end_matches(['.', ',', ';', ':', '!']).to_owned()).collect();
        Self { text: text.to_owned(), links }
    }
}

/// The addresses a page's own data gives for the site or its maker, and for its code.
fn also_at(data: &Value, named: bool, links: &mut Vec<String>) {
    match data {
        Value::String(link) if named => links.push(link.trim().to_owned()),
        Value::Array(all) => all.iter().for_each(|one| also_at(one, named, links)),
        Value::Object(all) => all.iter().for_each(|(key, one)| also_at(one, matches!(key.as_str(), "sameAs" | "codeRepository"), links)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_on_the_public_internet_are_opened() {
        for (link, open) in [
            ("https://example.com/post", true), ("https://93.184.216.34/", true), ("http://example.com/", false),
            ("https://localhost/", false), ("https://printer.local/", false), ("https://router/", false),
            ("https://127.0.0.1/", false), ("https://10.0.0.8/", false), ("https://192.168.1.1/", false), ("https://169.254.169.254/latest", false),
            ("https://100.100.1.2/", false), ("https://0.0.0.0/", false), ("https://[::1]/", false), ("https://[fd00::1]/", false),
            ("https://[fe80::1]/", false), ("https://[::ffff:192.168.1.1]/", false), ("https://[64:ff9b::a00:1]/", false),
            ("https://example.com:8443/", false), ("https://me:secret@example.com/", false),
        ] {
            assert_eq!(allowed(&Url::parse(link).unwrap()), open, "{link}");
        }
    }

    #[tokio::test]
    async fn a_public_name_for_this_computer_isnt_opened() {
        let asked = PublicOnly.resolve("localhost".parse().unwrap()).await;
        assert!(asked.is_err());
    }

    #[test]
    fn a_page_is_read_as_the_lines_and_links_someone_sees() {
        let page = Page::html(r#"<head><script>var a = "npx skills add nope/nope";</script></head><!-- <a href="https://github.com/no/no"> -->
            <p>Install it:</p><pre><code><span class="x">npx</span> skills <b>add</b> acme/notes&nbsp;--skill &quot;notes&quot;</code></pre><button>Copy</button>
            <a class="b" href='https://github.com/acme/notes?a=1&amp;b=2'>GitHub</a>"#);
        assert!(page.text.lines().any(|l| l.trim() == r#"npx skills add acme/notes --skill "notes""#), "{}", page.text);
        assert!(!page.text.contains("nope"));
        assert_eq!(page.links, ["https://github.com/acme/notes?a=1&b=2"]);
        let page = Page::html(r#"<script type="application/ld+json">{"@graph":[{"url":"https://github.com/no/no","sameAs":["https://github.com/acme","https://social.example/acme"]}]}</script><a href="https://github.com/acme/notes">Notes</a>"#);
        assert_eq!(page.links, ["https://github.com/acme/notes", "https://github.com/acme", "https://social.example/acme"]);
        assert_eq!(Page::plain("See [it](https://github.com/acme/notes).").links, ["https://github.com/acme/notes"]);
    }
}
