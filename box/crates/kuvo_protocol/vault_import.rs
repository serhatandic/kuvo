//! Rust-only vault export import routes (read, add, forget).
//! See docs/architecture/vault-08.md.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let refusal = json!({
        "object": {
            "message": "string",
            "code?": "string",
            "source?": "string",
            "sourceName?": "string",
            "help?": { "object": { "title": "string", "line": "string" } }
        }
    });
    let who = json!({
        "object": {
            "bot?": "string",
            "project?": "string",
            "everyone?": "bool",
            "bots?": "bool"
        }
    });
    let source = json!({
        "oneOf": [
            { "literal": "bitwarden" },
            { "literal": "1password" },
            { "literal": "proton-pass" }
        ]
    });
    let format = json!({
        "oneOf": [
            { "literal": "json" },
            { "literal": "csv" },
            { "literal": "1pux" },
            { "literal": "zip" }
        ]
    });

    for route in [
        json!({
            "route": "POST kuvo/vault/import/read",
            "feature": "vault.import",
            "body": { "object": { "path": "string" } },
            "answers": {
                "200": {
                    "object": {
                        "token": "string",
                        "source": source,
                        "sourceName": "string",
                        "format": format,
                        "items": {
                            "list": {
                                "object": {
                                    "id": "string",
                                    "name": "string",
                                    "kind?": {"oneOf":[{"literal":"login"},{"literal":"key"},{"literal":"note"},{"literal":"file"}]},
                                    "sourceKind?":"string",
                                    "signInOnly?":"bool",
                                    "readable?":"bool",
                                    "site?": "string",
                                    "sites": { "list": "string" },
                                    "username?": "string",
                                    "alreadyInVault": "bool",
                                    "nameConflict?":"bool",
                                    "credentialConflict?":"bool",
                                    "duplicateInFile": "bool"
                                }
                            }
                        },
                        "skipped": {
                            "object": {
                                "cards": "number",
                                "identities": "number",
                                "notes": "number",
                                "other": "number",
                                "archivedOrTrashed": "number",
                                "total": "number"
                            }
                        },
                        "leftOutFields": {
                            "object": {
                                "totp": "number",
                                "notes": "number",
                                "customFields": "number",
                                "other?":"number"
                            }
                        }
                    }
                },
                "400": refusal,
                "403": refusal,
                "404": refusal,
                "409": refusal,
                "413": refusal,
                "423": refusal,
                "503": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/import/add",
            "feature": "vault.import",
            "body": {
                "object": {
                    "token": "string",
                    "ids": { "list": "string" },
                    "who?": { "list": who },
                    "askFirst?": "bool",
                    "onlyHere?": "bool"
                }
            },
            "answers": {
                "200": {
                    "object": {
                        "added": {
                            "list": {
                                "object": {
                                    "sourceId": "string",
                                    "id": "string",
                                    "name": "string",
                                    "site": "string",
                                    "username?": "string"
                                }
                            }
                        },
                        "failed": {
                            "list": {
                                "object": {
                                    "sourceId": "string",
                                    "name": "string",
                                    "reason": "string"
                                }
                            }
                        }
                    }
                },
                "400": refusal,
                "403": refusal,
                "410": refusal,
                "423": refusal,
                "503": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/import/forget",
            "feature": "vault.import",
            "body": { "object": { "token": "string" } },
            "answers": {
                "200": { "object": {} },
                "400": refusal,
                "403": refusal,
                "503": refusal
            }
        }),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
