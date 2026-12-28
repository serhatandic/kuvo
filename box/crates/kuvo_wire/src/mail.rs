//! Peer mail v1. A single envelope can carry several fields, including fields from newer boxes.

use base64::{Engine as _, engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}};
use serde_json::{Map, Value, json};

use crate::frames::{Kind, MAX_RELAY_PAYLOAD, frame};
use crate::noise::{self, MAIL_PROLOGUE};

pub const MAX_FRAME: usize = MAX_RELAY_PAYLOAD - 17;
/// What a computer names that reads `Envelope::seal_bytes`.
pub const BYTES: &str = "line.mail-bytes";
/// What a computer names that reads `Envelope::seal_packed`.
pub const PACKED: &str = "line.mail-packed";
/// JSON never starts with it either: what follows is deflated.
const DEFLATED: u8 = 1;
/// JSON never starts with it, so an envelope with bytes after its JSON is told apart by it.
const WITH_BYTES: u8 = 0;
/// A text shorter than this is left as it is: saying where it was would cost what it saves.
const WORTH_IT: usize = 512;
const REMOVAL: &[u8] = b"kuvo-removal-v1\0";
const KEY_BYTES: usize = 32;
const NOISE_OVERHEAD: usize = KEY_BYTES + 16;
const FRAME_HEADER: usize = 5;
const MOST: usize = MAX_FRAME - FRAME_HEADER - NOISE_OVERHEAD;
/// How long an envelope may be. The rest is for the number it gets as it's sealed
/// (`kuvo_peers::relay`).
pub const MAX_PLAINTEXT: usize = MOST - 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope(pub Map<String, Value>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Shape,
    Version,
    Size,
    Noise,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Shape => "invalid peer mail JSON",
            Self::Version => "unsupported peer mail version",
            Self::Size => "peer mail exceeds the relay limit",
            Self::Noise => "peer mail failed authentication",
        })
    }
}

impl std::error::Error for Error {}

impl Envelope {
    pub fn encode(&self) -> Vec<u8> {
        let mut fields = self.0.clone();
        fields.insert("formatVersion".into(), 1.into());
        crate::json::ordinary(&Value::Object(fields)).into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let unpacked_whole = match bytes.strip_prefix(&[DEFLATED]) {
            // (Anyone can have written this: it's never read past what fits in mail.)
            Some(packed) => Some(inflated(packed).ok_or(Error::Shape)?),
            None => None,
        };
        let bytes = unpacked_whole.as_deref().unwrap_or(bytes);
        let mut fields: Map<String, Value> = match bytes.strip_prefix(&[WITH_BYTES]) {
            Some(rest) => unpacked(rest).ok_or(Error::Shape)?,
            None => serde_json::from_slice(bytes).map_err(|_| Error::Shape)?,
        };
        if let Some(version) = fields.shift_remove("formatVersion")
            && !matches!(version.as_f64(), Some(0.0 | 1.0))
        {
            return Err(Error::Version);
        }
        Ok(Self(fields))
    }

    /// As `encode`, with each long base64 text in it as the bytes it stands for, after the JSON: a
    /// quarter less to send of a file. `decode` gives back exactly this envelope.
    pub fn encode_bytes(&self) -> Vec<u8> {
        let mut mail = Value::Object(self.0.clone());
        let (mut taken, mut tail) = (Vec::new(), Vec::new());
        take_bytes(&mut mail, String::new(), &mut taken, &mut tail);
        if taken.is_empty() {
            return self.encode();
        }
        mail["formatVersion"] = 1.into();
        let json = crate::json::ordinary(&json!({"mail": mail, "bytes": taken})).into_bytes();
        [&[WITH_BYTES][..], &(json.len() as u32).to_be_bytes(), &json, &tail].concat()
    }

    pub fn seal(&self, local: &[u8; 32], remote: &[u8; 32]) -> Result<Vec<u8>, Error> {
        self.seal_with(self.encode(), local, remote, false, None)
    }

    /// For a computer that names `BYTES`. What fits is the same as for any other.
    pub fn seal_bytes(&self, local: &[u8; 32], remote: &[u8; 32]) -> Result<Vec<u8>, Error> {
        let plain = self.encode();
        if plain.len() > MOST {
            return Err(Error::Size);
        }
        let bytes = if plain.len() < WORTH_IT { None } else { Some(self.encode_bytes()).filter(|bytes| bytes.len() < plain.len()) };
        self.seal_with(bytes.unwrap_or(plain), local, remote, false, None)
    }

    /// For a computer that names `PACKED`: as `seal_bytes`, deflated where that's less. What fits is
    /// the same as for any other.
    pub fn seal_packed(&self, local: &[u8; 32], remote: &[u8; 32]) -> Result<Vec<u8>, Error> {
        self.seal_with(self.encode_packed()?, local, remote, false, None)
    }

    /// Bytes of the sealed frame for a peer offering PACKED, including its link header.
    pub fn packed_frame_size(&self) -> Result<usize, Error> {
        Ok(self.encode_packed()?.len() + NOISE_OVERHEAD + FRAME_HEADER)
    }

    fn encode_packed(&self) -> Result<Vec<u8>, Error> {
        let plain = self.encode();
        if plain.len() > MOST {
            return Err(Error::Size);
        }
        let bytes = if plain.len() < WORTH_IT { None } else { Some(self.encode_bytes()).filter(|bytes| bytes.len() < plain.len()) };
        let least = bytes.unwrap_or(plain);
        let mut packed = flate2::write::DeflateEncoder::new(vec![DEFLATED], flate2::Compression::best());
        let packed = std::io::Write::write_all(&mut packed, &least).and_then(|()| packed.finish());
        Ok(packed.ok().filter(|packed| packed.len() < least.len()).unwrap_or(least))
    }

    pub fn seal_removal(&self, local: &[u8; 32], remote: &[u8; 32]) -> Result<Vec<u8>, Error> {
        self.seal_with(self.encode(), local, remote, true, None)
    }

    pub fn seal_with_ephemeral(
        &self,
        local: &[u8; 32],
        remote: &[u8; 32],
        ephemeral: &[u8; 32],
        removal: bool,
    ) -> Result<Vec<u8>, Error> {
        self.seal_with(self.encode(), local, remote, removal, Some(ephemeral))
    }

    fn seal_with(
        &self,
        plaintext: Vec<u8>,
        local: &[u8; 32],
        remote: &[u8; 32],
        removal: bool,
        ephemeral: Option<&[u8; 32]>,
    ) -> Result<Vec<u8>, Error> {
        let hint = if removal {
            REMOVAL.len() + KEY_BYTES
        } else {
            0
        };
        if plaintext.len() > MOST - hint {
            return Err(Error::Size);
        }
        let (message, _) = match ephemeral {
            Some(key) => {
                noise::seal_one_way_with_ephemeral(&plaintext, local, remote, MAIL_PROLOGUE, key)
            }
            None => noise::seal_one_way(&plaintext, local, remote, MAIL_PROLOGUE),
        }
        .map_err(|_| Error::Noise)?;
        let body = if removal {
            [REMOVAL, &noise::public_of(local), &message].concat()
        } else {
            message
        };
        Ok(frame(Kind::Mail, 0, &body))
    }

    /// Opens a link frame's body with a trusted peer's key.
    pub fn open(body: &[u8], local: &[u8; 32], remote: &[u8; 32]) -> Result<Self, Error> {
        if body.len() > MAX_FRAME - FRAME_HEADER {
            return Err(Error::Size);
        }
        let (plaintext, _) =
            noise::open_one_way(body, local, remote, MAIL_PROLOGUE).map_err(|_| Error::Noise)?;
        Self::decode(&plaintext)
    }

    /// Authentication here proves only the key in the hint. The caller must validate the signed
    /// removal chain before acting on the contents. This path grants no ordinary mail access.
    pub fn open_removal(body: &[u8], local: &[u8; 32]) -> Option<([u8; 32], Self)> {
        let hinted = body.strip_prefix(REMOVAL)?;
        let (key, message) = hinted.split_at_checked(KEY_BYTES)?;
        let key = key.try_into().ok()?;
        let mail = Self::open(message, local, &key).ok()?;
        Some((key, mail))
    }
}

/// Takes the bytes of each long base64 text in `value` to `tail`, leaving it empty: `taken` says
/// where it was (a JSON pointer), in which alphabet (1: base64url) and how many bytes it is.
fn take_bytes(value: &mut Value, at: String, taken: &mut Vec<Value>, tail: &mut Vec<u8>) {
    match value {
        Value::String(text) if text.len() >= WORTH_IT => {
            let read = [&STANDARD, &URL_SAFE_NO_PAD].into_iter().enumerate()
                .find_map(|(url, engine)| engine.decode(&*text).ok().filter(|bytes| engine.encode(bytes) == *text).map(|bytes| (url, bytes)));
            if let Some((url, bytes)) = read {
                taken.push(json!([at, url, bytes.len()]));
                tail.extend(bytes);
                text.clear();
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                take_bytes(item, format!("{at}/{index}"), taken, tail);
            }
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                take_bytes(field, format!("{at}/{}", name.replace('~', "~0").replace('/', "~1")), taken, tail);
            }
        }
        _ => {}
    }
}

fn inflated(packed: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    // (What fits in mail, and where the bytes in it were.)
    const MOST: u64 = 2 * MAX_PLAINTEXT as u64;
    let mut whole = Vec::new();
    flate2::read::DeflateDecoder::new(packed).take(MOST + 1).read_to_end(&mut whole).ok()?;
    (whole.len() as u64 <= MOST && whole.first() != Some(&DEFLATED)).then_some(whole)
}

fn unpacked(rest: &[u8]) -> Option<Map<String, Value>> {
    let (length, rest) = rest.split_at_checked(4)?;
    let (json, mut tail) = rest.split_at_checked(u32::from_be_bytes(length.try_into().ok()?) as usize)?;
    // (Anyone can have written this: it's read before who sent it is judged.)
    let mut said: Map<String, Value> = serde_json::from_slice(json).ok()?;
    let mut mail = said.remove("mail")?;
    for each in said.get("bytes")?.as_array()? {
        let (bytes, after) = tail.split_at_checked(each[2].as_u64()?.try_into().ok()?)?;
        let engine = match each[1].as_u64()? {
            0 => &STANDARD,
            1 => &URL_SAFE_NO_PAD,
            _ => return None,
        };
        *mail.pointer_mut(each[0].as_str()?)? = engine.encode(bytes).into();
        tail = after;
    }
    match mail {
        Value::Object(fields) if tail.is_empty() => Some(fields),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(value: Value) -> Envelope {
        Envelope(value.as_object().unwrap().clone())
    }

    #[test]
    fn a_file_goes_as_its_bytes_and_comes_back_as_it_was() {
        let file: Vec<u8> = (0..30_000u32).map(|n| (n * n >> 3) as u8).collect();
        let mail = envelope(json!({"at": 5, "move": {"op": "part", "i": 3, "d": URL_SAFE_NO_PAD.encode(&file)},
            "a/b~c": [{"": STANDARD.encode(&file[..1000])}, "short"], "text": "Words, not base64. ".repeat(100), "same": "abcd".repeat(200)}));
        let bytes = mail.encode_bytes();
        assert!(bytes.len() < mail.encode().len() - 10_000);
        assert_eq!(Envelope::decode(&bytes).unwrap(), mail);
        let sealed = mail.seal_bytes(&[1; 32], &noise::public_of(&[2; 32])).unwrap();
        assert_eq!(Envelope::open(&sealed[FRAME_HEADER..], &[2; 32], &noise::public_of(&[1; 32])).unwrap(), mail);
    }

    #[test]
    fn nothing_to_take_is_sent_as_ever_and_nonsense_is_refused() {
        // (Texts that read as base64 and wouldn't come back the same: spare bits, and padding left out.)
        for text in ["A".repeat(597) + "AB==", "A".repeat(598), "A".repeat(599) + "\n"] {
            let mail = envelope(json!({"text": text}));
            assert_eq!(Envelope::decode(&mail.encode_bytes()).unwrap(), mail);
        }
        let plain = envelope(json!({"at": 1, "ask": "agents"}));
        assert_eq!(plain.encode_bytes(), plain.encode());
        let whole = envelope(json!({"d": STANDARD.encode([7; 900])})).encode_bytes();
        for cut in [1, 3, 5, 40, whole.len() - 1] {
            assert_eq!(Envelope::decode(&whole[..cut]), Err(Error::Shape));
        }
        assert_eq!(Envelope::decode(&[&whole[..], b"more"].concat()), Err(Error::Shape));
        // Sealed with a key nobody knows, as anyone could.
        for json in ["[]", "1", "\"x\"", "null", "{}", r#"{"mail":[],"bytes":[]}"#, r#"{"mail":{},"bytes":{}}"#, r#"{"mail":{"formatVersion":1},"bytes":[1]}"#,
            r#"{"mail":{"formatVersion":1},"bytes":[["/a",0,18446744073709551615]]}"#, r#"{"mail":{"formatVersion":1},"bytes":[["/a",0,0]]}"#] {
            let body = [&[WITH_BYTES][..], &(json.len() as u32).to_be_bytes(), json.as_bytes()].concat();
            assert_eq!(Envelope::decode(&body), Err(Error::Shape), "{json}");
            let sealed = envelope(json!({})).seal_with(body, &[3; 32], &noise::public_of(&[2; 32]), true, None).unwrap();
            assert!(Envelope::open_removal(&sealed[FRAME_HEADER..], &[2; 32]).is_none(), "{json}");
        }
    }

    #[test]
    fn mail_goes_packed_where_thats_less_and_comes_back_as_it_was() {
        let words = envelope(json!({"workQueue":{"steps":[{"items":[["wqi_a",{"status":"done","updated":{"at":1}}],["wqi_b",{"status":"done","updated":{"at":1}}]]}]}}));
        let file = envelope(json!({"d":STANDARD.encode((0..9_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<_>>())}));
        for mail in [words.clone(), file.clone(), envelope(json!({"a":1}))] {
            let packed = mail.encode_packed().unwrap();
            assert!(packed.len() <= mail.encode().len() && packed.len() <= mail.encode_bytes().len());
            assert_eq!(Envelope::decode(&packed).unwrap(), mail);
            let sealed = mail.seal_packed(&[1; 32], &noise::public_of(&[2; 32])).unwrap();
            let (_, _, body) = crate::frames::read_frame(&sealed).unwrap();
            assert_eq!(Envelope::open(body, &[2; 32], &noise::public_of(&[1; 32])).unwrap(), mail);
        }
        assert!(words.encode_packed().unwrap().len() < words.encode().len());
        assert_eq!(envelope(json!({"a":1})).encode_packed().unwrap(), envelope(json!({"a":1})).encode(), "as it is where that's less");
        // What unpacks to more than mail holds, or to something packed again, is never read.
        let pack = |bytes: &[u8]| {
            let mut to = flate2::write::DeflateEncoder::new(vec![DEFLATED], flate2::Compression::best());
            std::io::Write::write_all(&mut to, bytes).unwrap();
            to.finish().unwrap()
        };
        assert_eq!(Envelope::decode(&pack(&vec![b' '; 40_000_000])), Err(Error::Shape));
        assert_eq!(Envelope::decode(&pack(&pack(b"{}"))), Err(Error::Shape));
        assert_eq!(Envelope::decode(&[DEFLATED, 7, 7]), Err(Error::Shape));
    }

    #[test]
    fn mail_that_fits_before_numbering_still_fits_when_packed() {
        let mut mail = envelope(json!({"fill":""}));
        mail.0.insert("fill".into(), " ".repeat(MAX_PLAINTEXT - mail.encode().len()).into());
        assert_eq!(mail.encode().len(), MAX_PLAINTEXT);
        mail.0.insert("n".into(), ((1_u64 << 53) - 1).into());
        let packed = mail.encode_packed().unwrap();
        assert_eq!(Envelope::decode(&packed).unwrap(), mail);
    }

    #[test]
    fn what_just_fits_fits_as_bytes_too() {
        let long = "k".repeat(4_000);
        let mut mail = envelope(json!({long: STANDARD.encode([7; 450])}));
        let room = MAX_PLAINTEXT - mail.encode().len() - 12;
        mail.0.insert("fill".into(), " ".repeat(room).into());
        assert!(mail.encode().len() <= MAX_PLAINTEXT && mail.encode_bytes().len() > MAX_PLAINTEXT);
        mail.seal_bytes(&[1; 32], &noise::public_of(&[2; 32])).unwrap();
    }
}
