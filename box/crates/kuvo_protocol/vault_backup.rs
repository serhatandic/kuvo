//! Local Bitwarden export; the old backup route shapes remain here solely so
//! clients built from this protocol can still decode released computers.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let refusal = json!({
        "object": {
            "message": "string",
            "code?": "string"
        }
    });
    let item_kind = json!({
        "oneOf": [
            { "literal": "login" },
            { "literal": "key" },
            { "literal": "file" },
            { "literal": "note" }
        ]
    });
    let last_backup = json!({
        "object": {
            "at": "number",
            "path": "string",
            "items": "number",
            "size": "number"
        }
    });

    for route in [
        json!({
            "route": "POST kuvo/vault/rebuild",
            "feature": "vault.rebuild",
            "body": { "object": { "confirm": "bool" } },
            "answers": {
                "200": { "object": {"rebuilt":"bool","unavailable":"number"} },
                "403": refusal, "409": refusal, "423": refusal, "503": refusal, "507": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/export",
            "feature": "vault.export",
            "body": { "object": { "path": "string" } },
            "answers": {
                "200": { "object": {"path":"string","items":"number","excluded":{"list":{"object":{"name":"string","reason":"string"}}}} },
                "400": refusal, "403": refusal, "409": refusal, "423": refusal, "503": refusal, "507": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/backup",
            "feature": "vault.backup",
            "answers": {
                "200": {
                    "object": {
                        "path": "string",
                        "items": "number",
                        "size": "number",
                        "createdAt": "number",
                        "excluded": {
                            "list": {
                                "object": {
                                    "id": "string",
                                    "name": "string",
                                    "computer?": "string"
                                }
                            }
                        }
                    }
                },
                "400": refusal,
                "403": refusal,
                "404": refusal,
                "409": refusal,
                "423": refusal,
                "503": refusal,
                "507": refusal
            }
        }),
        json!({
            "route": "GET kuvo/vault/backup/last",
            "feature": "vault.backup",
            "answers": {
                "200": {
                    "object": {
                        "last": { "oneOf": [last_backup, "null"] }
                    }
                },
                "403": refusal,
                "503": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/backup/open",
            "feature": "vault.backup",
            "answers": {
                "200": {
                    "object": {
                        "token": "string",
                        "createdAt": "number",
                        "computer?": "string",
                        "total": "number",
                        "toAdd": "number",
                        "alreadyInVault": "number",
                        "willRename": "number",
                        "onlyHereCount": "number",
                        "byKind": {
                            "object": {
                                "signIns": "number",
                                "apiKeys": "number",
                                "sshKeys": "number",
                                "files": "number",
                                "notes": "number"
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
            "route": "POST kuvo/vault/backup/restore",
            "feature": "vault.backup",
            "body": { "object": { "token": "string" } },
            "answers": {
                "200": {
                    "object": {
                        "added": {
                            "list": {
                                "object": {
                                    "id": "string",
                                    "name": "string",
                                    "originalName?": "string",
                                    "kind": item_kind,
                                    "renamed": "bool",
                                    "onlyHere": "bool"
                                }
                            }
                        },
                        "alreadyInVault": {
                            "list": {
                                "object": {
                                    "id": "string",
                                    "name": "string",
                                    "kind": item_kind
                                }
                            }
                        },
                        "failed": {
                            "list": {
                                "object": {
                                    "name": "string",
                                    "kind": item_kind,
                                    "reason": "string"
                                }
                            }
                        }
                    }
                },
                "400": refusal,
                "403": refusal,
                "409": refusal,
                "410": refusal,
                "423": refusal,
                "503": refusal
            }
        }),
        json!({
            "route": "POST kuvo/vault/backup/forget",
            "feature": "vault.backup",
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
