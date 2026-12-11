//! The native credential API, prepared for the cutover but deliberately not
//! connected to the existing Accounts routes or private conversation runtime.
//! Both programs use OpenCode's own transactional credential service. Kuvo
//! does not edit, mirror, or lock OpenCode's database from the outside.

use std::{io, path::Path, time::Duration};

use kuvo_os::platform::Environment;
use reqwest::Method;
use serde_json::Value;

use super::{
    OpenCodeProgram, Server,
    server::{Failure, Use},
};
use crate::program_updates::store::Staged;

#[derive(Clone)]
pub struct NativeSignIns(Server);

/// Keep this lease for an entire sign-in attempt, including the time spent
/// waiting for a browser return. The service never starts a conversation.
pub struct NativeSignInSession(Use);

/// COMPAT(2027-03-11): Keep legacy and native rows distinct until migration verifies provider
/// identity and credential IDs. The terminal's active credential wins.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub struct ProviderStores {
    pub native: Vec<Value>,
    pub private: Vec<Value>,
}

impl NativeSignIns {
    /// `staged` is the checked, leased terminal program from maintenance;
    /// `env` is the prepared native environment (kuvo_engine).
    pub fn new(home: &Path, staged: Staged, env: Environment) -> io::Result<Self> {
        let root = crate::program_updates::store::program_root(home, "opencode");
        if !staged.version_dir.as_ref().is_some_and(|dir| {
                dir.parent() == Some(root.as_path()) && staged.executable.starts_with(dir)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Native OpenCode sign-ins aren't available.",
            ));
        }
        let program = OpenCodeProgram {
            executable: staged.executable.clone(),
            env,
        };
        Server::native_sign_ins(home, program, staged).map(Self)
    }

    pub async fn open(&self) -> io::Result<NativeSignInSession> {
        self.0.use_it().await.map(NativeSignInSession)
    }

    pub async fn read_stores(&self, private: &Server) -> Result<ProviderStores, Failure> {
        let native = self.open().await.map_err(Failure::from_io)?;
        let private = private.use_it().await.map_err(Failure::from_io)?;
        let (native, private) = tokio::try_join!(
            ready_accounts(|| native.call(
                Method::GET,
                "api/integration",
                None,
                Duration::from_secs(10)
            )),
            ready_accounts(|| async {
                private
                    .call(Method::GET, "api/integration", None, None)
                    .await
                    .map_err(|error| Failure {
                        status: error.status,
                        message: "OpenCode's private account list couldn't be read.".into(),
                    })
            }),
        )?;
        Ok(ProviderStores { native, private })
    }

    /// Stop just the process we started; never the terminal's OpenCode.
    pub async fn stop(&self) {
        self.0.stop().await;
    }
}

fn rows(mut answer: Value) -> Result<Vec<Value>, Failure> {
    match answer.get_mut("data").map(Value::take) {
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(Failure {
            status: None,
            message: "OpenCode's account list couldn't be read.".into(),
        }),
    }
}

/// An HTTP listener can be ready before OpenCode's provider plugins. An empty
/// early list is not evidence that there are no credentials to migrate.
async fn ready_accounts<F, Fut>(mut read: F) -> Result<Vec<Value>, Failure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Value, Failure>>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let listed = rows(read().await?)?;
        if !listed.is_empty() {
            return Ok(listed);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Failure {
                status: None,
                message: "OpenCode's providers haven't loaded yet.".into(),
            });
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

impl NativeSignInSession {
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<Value, Failure> {
        if !credential_route(&method, path) {
            return Err(Failure {
                status: Some(403),
                message: "Only OpenCode sign-ins are served here.".into(),
            });
        }
        // Never propagate a native error body containing credentials.
        let answer = self
            .0
            .call_for(method, path, body, None, wait)
            .await
            .map_err(|error| Failure {
                status: error.status,
                message: "OpenCode couldn't complete the sign-in request.".into(),
            })?;
        // Both supported versions include the actual secret in credential
        // responses. Ordinary Accounts callers only need metadata.
        if path == "api/credential" {
            let data = match answer.get("data") {
                Some(Value::Array(rows)) => Value::Array(
                    rows.iter()
                        .map(credential_metadata)
                        .collect::<Result<_, _>>()?,
                ),
                Some(row @ Value::Object(_)) => credential_metadata(row)?,
                _ => return Err(unreadable_credentials()),
            };
            return Ok(serde_json::json!({"data": data}));
        }
        if path.starts_with("api/credential/") || path.ends_with("/connect/key") {
            // Removing or adding a key is an acknowledgement; none of its
            // upstream response body is useful to Accounts.
            return Ok(Value::Null);
        }
        Ok(answer)
    }
}

fn credential_route(method: &Method, path: &str) -> bool {
    // Segments supplied by callers are encoded; disallow URL traversal and
    // query/fragment syntax before concatenation with the loopback address.
    let parts = path.split('/').collect::<Vec<_>>();
    if parts.iter().any(|part| {
        part.is_empty()
            || part.contains(['?', '#', '\\'])
            || matches!(
                part.to_ascii_lowercase().as_str(),
                "." | ".." | "%2e" | "%2e%2e" | ".%2e" | "%2e."
            )
    }) {
        return false;
    }
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["api", "integration" | "credential"]) => true,
        ("POST", ["api", "credential"]) => true,
        ("DELETE", ["api", "credential", _]) => true,
        (
            "POST",
            [
                "api",
                "integration",
                _,
                "connect",
                "key" | "oauth" | "external",
            ],
        ) => true,
        ("GET" | "POST" | "DELETE", ["api", "integration", _, "connect", "oauth", _]) => true,
        ("POST", ["api", "integration", _, "connect", "oauth", _, "complete"]) => true,
        _ => false,
    }
}

fn unreadable_credentials() -> Failure {
    Failure {
        status: None,
        message: "OpenCode's credential metadata couldn't be read.".into(),
    }
}

fn credential_metadata(row: &Value) -> Result<Value, Failure> {
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(unreadable_credentials)?;
    let integration = row
        .get("integrationID")
        .and_then(Value::as_str)
        .ok_or_else(unreadable_credentials)?;
    let active = row
        .get("active")
        .and_then(Value::as_bool)
        .ok_or_else(unreadable_credentials)?;
    // Do not forward any free-form/native credential objects, even from a
    // successful response in a future release with extra fields.
    Ok(serde_json::json!({"id":id,"integrationID":integration,"active":active}))
}

impl Failure {
    fn from_io(_: io::Error) -> Self {
        Self {
            status: None,
            message: "OpenCode's sign-in service didn't start.".into(),
        }
    }
}
