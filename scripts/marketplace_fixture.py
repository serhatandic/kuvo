"""A made-up Marketplace key for the release tests, pinned in a copied tree, and a list it signed.

The real one is pinned only once its owner has made it.
"""
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
SOURCE = Path("box/crates/kuvo_keeper/src/marketplace_key.rs")
PLACEHOLDER = re.search(r'TEST_MARKETPLACE_KEY: &str = "(.*)"', (ROOT / SOURCE).read_text())[1]
SIGN = r"""
const crypto = require("node:crypto");
const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
const x = publicKey.export({ format: "jwk" }).x;
const list = Buffer.from(JSON.stringify({ format: 1, revision: 1, signed: "2027-01-02T03:04:05Z", apps: [], agents: [], skills: [] }));
const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-marketplace v1\n"), list]), privateKey);
console.log(Buffer.from(x, "base64url").toString("base64"));
console.log(JSON.stringify({ list: list.toString("base64"), signature: signature.toString("base64"), key: x }));
"""


def pin(repo: Path, key: str) -> None:
    text = re.sub(r'(?m)^(pub const MARKETPLACE_KEY: &str = )".*";$', rf'\1"{key}";', (ROOT / SOURCE).read_text())
    (repo / SOURCE).parent.mkdir(parents=True, exist_ok=True)
    (repo / SOURCE).write_text(text)


def signed_list(home: Path) -> Path:
    return home / ".kuvo-code-build/marketplace/signed.json"


def sign(home: Path) -> str:
    """Has a new key sign a list where a release looks for it; the key's public half."""
    key, signed = subprocess.run(["node", "-e", SIGN], capture_output=True, text=True, check=True).stdout.splitlines()
    signed_list(home).parent.mkdir(parents=True, exist_ok=True)
    signed_list(home).write_text(signed + "\n")
    return key


def pin_marketplace_key(repo: Path, home: Path) -> str:
    key = sign(home)
    pin(repo, key)
    return key
