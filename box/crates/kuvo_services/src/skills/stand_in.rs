//! GitHub and the web as a look sees them, on this computer: made-up repositories, people and pages.

use std::{collections::HashMap, io::Write, sync::{Arc, Mutex}};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{library::SkillLibrary, store::{SkillStore, sha256_hex}};

type Answer = (u16, String, Vec<u8>);

#[derive(Default)]
pub(crate) struct Sites { answers: HashMap<String, Answer> }

pub(crate) struct StandIn { pub origin: String, asked: Arc<Mutex<Vec<String>>>, server: tokio::task::JoinHandle<()> }

impl Drop for StandIn { fn drop(&mut self) { self.server.abort(); } }

pub(crate) fn skill(name: &str, about: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: {about}\n---\n\n# {name}\n\nDo it well.\n").into_bytes()
}

pub(crate) fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
        out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// The commit a made-up repository is at.
pub(crate) fn commit(id: &str) -> String { sha256_hex(id.as_bytes())[..40].to_owned() }

impl Sites {
    pub fn repository(self, id: &str, files: &[(&str, Vec<u8>)]) -> Self {
        self.sized(id, &files.iter().map(|(path, bytes)| (*path, bytes.len(), bytes.clone())).collect::<Vec<_>>())
    }

    /// Files with the size GitHub's list gives them; one given what it holds has that size.
    pub fn sized(mut self, id: &str, files: &[(&str, usize, Vec<u8>)]) -> Self {
        let at = commit(id);
        let tree: Vec<Value> = files.iter().map(|(path, size, bytes)| json!({ "type": "blob", "mode": "100644", "path": path, "size": if bytes.is_empty() { *size } else { bytes.len() } })).collect();
        self.answers.insert(format!("/repos/{id}/git/trees/{at}?recursive=1"), (200, "application/json".into(), json!({ "tree": tree, "truncated": false }).to_string().into_bytes()));
        let line = |text: String| format!("{:04x}{text}\n", text.len() + 5);
        let refs = format!("{}{}{}0000", line(format!("{at} HEAD symref-target:refs/heads/main")), line(format!("{at} refs/heads/main")), line(format!("{at} refs/heads/fix/wide")));
        self.answers.insert(format!("/{id}/git-upload-pack"), (200, "application/x-git-upload-pack-result".into(), refs.into_bytes()));
        for (path, _, bytes) in files { self.answers.insert(format!("/{id}/{at}/{path}"), (200, "text/plain".into(), bytes.clone())); }
        self
    }

    pub fn person(mut self, name: &str, repositories: Value) -> Self {
        self.answers.insert(format!("/users/{name}/repos?per_page=100&sort=pushed"), (200, "application/json".into(), repositories.to_string().into_bytes()));
        self
    }

    /// `address`: without its `https://`.
    pub fn page(self, address: &str, html: &str) -> Self { self.at(address, 200, "text/html; charset=utf-8", html.as_bytes().to_vec()) }

    /// With `status` 302, `kind` is where it leads.
    pub fn at(mut self, address: &str, status: u16, kind: &str, bytes: Vec<u8>) -> Self {
        self.answers.insert(format!("/web/{address}"), (status, kind.into(), bytes));
        self
    }

    /// GitHub's API takes no more requests; everything else still answers.
    pub fn limited(mut self) -> Self {
        for (path, answer) in &mut self.answers { if path.starts_with("/repos/") || path.starts_with("/users/") { *answer = (429, "application/json".into(), vec![]); } }
        self
    }

    pub async fn open(self) -> StandIn {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (asked, answers) = (Arc::new(Mutex::new(Vec::new())), Arc::new(self.answers));
        let seen = asked.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let (seen, answers) = (seen.clone(), answers.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let head = loop {
                        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") { break end + 4; }
                        if socket.read_buf(&mut request).await.unwrap_or(0) == 0 { return; }
                    };
                    let words = String::from_utf8_lossy(&request[..head]).into_owned();
                    let length: usize = words.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap())).unwrap_or(0);
                    while request.len() < head + length { if socket.read_buf(&mut request).await.unwrap_or(0) == 0 { return; } }
                    let path = words.split(' ').nth(1).unwrap_or_default().to_owned();
                    let missing = (404, "text/plain".to_owned(), b"Not Found".to_vec());
                    let (status, kind, body) = answers.get(&path).unwrap_or(&missing);
                    seen.lock().unwrap().push(path);
                    let place = if *status == 302 { format!("Location: {kind}") } else { format!("Content-Type: {kind}") };
                    let head = format!("HTTP/1.1 {status} OK\r\nConnection: close\r\n{place}\r\nContent-Length: {}\r\n\r\n", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                });
            }
        });
        StandIn { origin, asked, server }
    }
}

impl StandIn {
    pub fn library(&self, store: &SkillStore) -> SkillLibrary { SkillLibrary::with_endpoints(store, self.origin.clone(), self.origin.clone()) }

    /// How many requests counted against GitHub's hourly allowance.
    pub fn api_requests(&self) -> usize { self.asked.lock().unwrap().iter().filter(|p| p.starts_with("/repos/") || p.starts_with("/users/")).count() }

    pub fn asked(&self, path: &str) -> bool { self.asked.lock().unwrap().iter().any(|p| p == path) }
}
