//! This Mac's identity stays in Kuvo Helper. Prove the helper at its rendezvous
//! before presenting its password, and keep the keys only in resident memory.

use std::{env, net::IpAddr, time::Duration};

use hmac::{Hmac, Mac};
use reqwest::{Client, Response, Url};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;

use crate::{Error, model::Link, random, storage::Files};

const VERSION_HEADER: &str = "x-kuvo-host-version";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Host {
    #[serde(default)]
    format_version: u8,
    url: String,
    password: String,
}

#[derive(Deserialize)]
struct Configuration {
    phones: bool,
    relay: String,
    name: Option<String>,
    #[serde(default)]
    own: bool,
}

#[derive(Deserialize)]
pub(crate) struct Keys {
    key: String,
    sign: String,
    secret: String,
}

pub(crate) struct Overlay {
    keys: Keys,
    relay: Option<String>,
    name: String,
    devices_disabled: bool,
}

impl Overlay {
    pub fn apply(&self, link: &mut Link) {
        link.key = Some(self.keys.key.clone());
        link.sign = Some(self.keys.sign.clone());
        link.secret = Some(self.keys.secret.clone());
        link.relay.clone_from(&self.relay);
        link.name = Some(self.name.clone());
        link.devices_disabled = self.devices_disabled;
    }
}

fn version(response: Response) -> Result<Response, Error> {
    if response
        .headers()
        .get(VERSION_HEADER)
        .is_some_and(|version| version != "1")
    {
        return Err(Error::Version("Mac helper response"));
    }
    Ok(response)
}

/// Move an old saved default relay in this Mac's link settings to the current default.
pub(crate) fn migrate_saved_relay(files: &Files) -> Result<(), Error> {
    let Some(mut config) = files.read::<serde_json::Value>("run/mac-link.json")? else {
        return Ok(());
    };
    let Some(relay) = config.get("relay").and_then(serde_json::Value::as_str) else {
        return Ok(());
    };
    let next = crate::migrate_relay(relay);
    if next == relay {
        return Ok(());
    }
    let next = next.to_owned();
    if let Some(fields) = config.as_object_mut() {
        fields.insert("relay".into(), json!(next));
        files.write("run/mac-link.json", &config)?;
    }
    Ok(())
}

fn publish_selection(files: &Files) -> Result<(), Error> {
    let _lock = files.lock_link()?;
    kuvo_store::link::repair(files.root()).map_err(|source| Error::File {
        action: "recover", path: files.path(kuvo_store::link::FILE), source,
    })
}

/// The helper keeps both sets of keys until the link atomically selects
/// the new public key. Older helpers require an `attempt` for
/// immediate replacement, so they reject this form without writing.
pub(crate) async fn stage(files: &Files, link: &mut Link, previous: &str) -> Result<(), Error> {
    let host = Session::connect(files).await?.ok_or(Error::Conflict)?;
    publish_selection(files)?;
    let attempt = kuvo_wire::keys::encode(&random::<32>()?);
    let keys: Keys = host.ask("/link/rotate", json!({"stage":attempt,"previous":previous})).await?;
    link.key = Some(keys.key);
    link.sign = Some(keys.sign);
    link.secret = Some(keys.secret);
    Ok(())
}

pub(crate) async fn read(
    files: &Files,
    name: &str,
    relay: Option<String>,
) -> Result<Option<Overlay>, Error> {
    migrate_saved_relay(files)?;
    identity(files, name, relay, "/link/identity", None).await
}

/// Ask the local Helper for the identity, without changing what's on disk.
pub(crate) async fn inspect(
    files: &Files,
    name: &str,
    relay: Option<String>,
    committed: Option<&str>,
) -> Result<Option<Overlay>, Error> {
    identity(files, name, relay, "/link/inspect", committed).await
}

async fn identity(
    files: &Files,
    name: &str,
    relay: Option<String>,
    route: &str,
    committed: Option<&str>,
) -> Result<Option<Overlay>, Error> {
    let Some(host) = Session::connect(files).await? else {
        return Ok(None);
    };
    // A cut after committing a key rotation can leave the Helper's
    // selection file one change behind the owner.
    if route == "/link/identity" {
        publish_selection(files)?;
    }
    let config = files.read::<Configuration>("run/mac-link.json")?;
    let device_on = config
        .as_ref()
        .is_none_or(|configuration| configuration.phones);
    let configured = config.as_ref().filter(|configuration| !configuration.own);
    let relay = configured
        .map(|configuration| crate::migrate_relay(&configuration.relay).to_owned())
        .or(relay);
    let name = configured
        .and_then(|configuration| configuration.name.clone())
        .unwrap_or_else(|| name.into());
    // Inspection cannot repair the selection file before admission. Use
    // the public key read with the membership from the same commit.
    let request = committed.map_or_else(|| json!({}), |key| json!({"keyNow":key}));
    let keys: Keys = host.ask(route, request).await?;
    Ok(Some(Overlay {
        keys,
        relay,
        name,
        devices_disabled: !device_on,
    }))
}

#[cfg(target_os = "macos")]
pub(crate) async fn clear_integration_keys(files: &Files) -> Result<(), Error> {
    let host = Session::connect(files)
        .await?
        .ok_or(Error::Invalid("Mac helper rendezvous"))?;
    #[derive(Deserialize)]
    struct KeysToClear {
        names: std::collections::BTreeSet<String>,
    }
    let first: KeysToClear = host.ask("/keys/names", json!({})).await?;
    if first.names.iter().any(|name| {
        !name.strip_prefix("KUVO_KEY_").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|part| part.is_ascii_uppercase() || part.is_ascii_digit() || part == b'_')
        })
    }) {
        return Err(Error::Invalid("Mac helper key names"));
    }
    for name in first.names {
        let _: serde_json::Value = host.ask("/keys/delete", json!({"name": name})).await?;
    }
    let remaining: KeysToClear = host.ask("/keys/names", json!({})).await?;
    if !remaining.names.is_empty() {
        return Err(Error::Installer(
            "The host still holds Kuvo integration keys.".into(),
        ));
    }
    Ok(())
}

struct Session {
    client: Client,
    url: Url,
    password: String,
}

impl Session {
    async fn connect(files: &Files) -> Result<Option<Self>, Error> {
        let host = files.read::<Host>("run/host.json")?.or_else(|| {
            Some(Host {
                format_version: 0,
                url: env::var("KUVO_HOST_URL").ok()?,
                password: env::var("KUVO_HOST_PASSWORD").ok()?,
            })
        });
        let Some(host) = host else { return Ok(None) };
        if host.format_version > 1 {
            return Err(Error::Version("Mac helper rendezvous"));
        }
        let mut url = Url::parse(&host.url).map_err(|_| Error::Invalid("Mac helper address"))?;
        let address = url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok());
        if url.scheme() != "http"
            || !address.is_some_and(|ip| ip.is_loopback())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_none()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || host.password.is_empty()
        {
            return Err(Error::Invalid("Mac helper rendezvous"));
        }

        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        let nonce = hex::encode(random::<32>()?);
        let target = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
        url.set_path("/hello");
        let hello = client
            .post(url.clone())
            .header(VERSION_HEADER, "1")
            .json(&json!({"nonce": nonce}))
            .send()
            .await
            .map_err(unreachable("/hello"))?;
        #[derive(Deserialize)]
        struct Hello {
            proof: String,
        }
        let hello: Hello = answered("/hello", hello).await?;
        let proof = hex::decode(hello.proof).map_err(|_| Error::Invalid("Mac helper proof"))?;
        let mut want = Hmac::<Sha256>::new_from_slice(host.password.as_bytes())
            .expect("HMAC accepts any key length");
        want.update(format!("kuvo-host-hello\0{nonce}\0{target}").as_bytes());
        want.verify_slice(&proof)
            .map_err(|_| Error::Invalid("Mac helper proof"))?;

        Ok(Some(Self {
            client,
            url,
            password: host.password,
        }))
    }

    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        input: serde_json::Value,
    ) -> Result<T, Error> {
        let mut url = self.url.clone();
        url.set_path(path);
        let answer = self
            .client
            .post(url)
            .timeout(Duration::from_secs(120))
            .header(VERSION_HEADER, "1")
            .bearer_auth(&self.password)
            .json(&input)
            .send()
            .await
            .map_err(unreachable(path))?;
        answered(path, answer).await
    }
}

/// An error in reaching the Helper. Its address is a port that means nothing later, so it's left out.
fn unreachable(path: &str) -> impl FnOnce(reqwest::Error) -> Error {
    let path = path.to_owned();
    move |source| Error::HelperUnreachable {
        path,
        source: source.without_url(),
    }
}

/// What the Helper answered, or why it didn't do what it was asked, in its own words.
async fn answered<T: serde::de::DeserializeOwned>(
    path: &str,
    answer: Response,
) -> Result<T, Error> {
    let answer = version(answer)?;
    let http = answer.status();
    if !http.is_success() {
        return Err(Error::Helper {
            path: path.into(),
            http: http.as_u16(),
            said: answer.json().await.unwrap_or_default(),
        });
    }
    answer.json().await.map_err(unreachable(path))
}

#[tokio::test]
async fn staging_a_rotation_first_publishes_the_previous_committed_key() {
    use kuvo_store::link;
    use std::io::{BufRead, BufReader, Read, Write};
    let root = tempfile::tempdir().unwrap();
    let files = Files::new(root.path().to_owned());
    let path = root.path().join(link::PATH);
    link::write(&path, &json!({"formatVersion":1,"keyNow":"old"})).unwrap();
    link::prepare(root.path()).unwrap();
    let stale = std::fs::read(&path).unwrap();
    link::write(
        &path,
        &json!({"formatVersion":1,"keyNow":"current","departedKey":"current"}),
    )
    .unwrap();
    std::fs::write(&path, stale).unwrap();

    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = host.local_addr().unwrap();
    files
        .write(
            "run/host.json",
            &json!({"url":format!("http://{address}"),"password":"fixture"}),
        )
        .unwrap();
    let helper = std::thread::spawn(move || {
        for route in ["/hello", "/link/rotate"] {
            let (mut stream, _) = host.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut lines = reader.by_ref().lines().map(Result::unwrap);
            assert!(lines.next().unwrap().starts_with(&format!("POST {route} ")));
            let headers = lines
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase();
            let size = headers
                .lines()
                .find_map(|h| h.strip_prefix("content-length: "))
                .unwrap();
            let mut bytes = vec![0; size.parse().unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let (status, answer) = if route == "/hello" {
                let mut proof = Hmac::<Sha256>::new_from_slice(b"fixture").unwrap();
                let nonce = request["nonce"].as_str().unwrap();
                proof.update(format!("kuvo-host-hello\0{nonce}\0{address}").as_bytes());
                (
                    "200 OK",
                    json!({"proof":hex::encode(proof.finalize().into_bytes())}),
                )
            } else {
                let selected: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                if selected["keyNow"] != request["previous"]
                    || selected["departedKey"] != request["previous"]
                {
                    ("409 Conflict", json!({}))
                } else {
                    (
                        "200 OK",
                        json!({"key":"next","sign":"fixture","secret":"fixture"}),
                    )
                }
            };
            write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nx-kuvo-host-version: 1\r\nContent-Length: {}\r\n\r\n{answer}",answer.to_string().len()).unwrap();
        }
    });
    let mut link = Link::default();
    stage(&files, &mut link, "current").await.unwrap();
    helper.join().unwrap();
    assert_eq!(link.key.as_deref(), Some("next"));
}
