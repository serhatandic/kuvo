//! Version-one backup envelope. One GCM message covers the entire stream.
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use aes::{
    Aes256,
    cipher::{Block, BlockEncrypt, KeyInit},
};
use ghash::{GHash, universal_hash::UniversalHash};
use kuvo_store::declarations::BACKUP_ARCHIVE_VERSION;
use subtle::ConstantTimeEq;

use super::{Error, RecoveryKey, Result};

const BLOCK: usize = 256 * 1024;
const MAX_PAYLOAD: u64 = (1 << 36) - 32;

fn magic() -> String {
    format!("KUVO backup {BACKUP_ARCHIVE_VERSION}\n")
}

pub(super) fn regular(path: &Path) -> Result<File> {
    let mut options = File::options();
    kuvo_os::files::not_through_link(options.read(true));
    let file = options.open(path)?;
    if !file.metadata()?.is_file() || !fs::symlink_metadata(path)?.is_file() {
        return Err(Error::Message("Backup needs regular files."));
    }
    Ok(file)
}

// The RustCrypto one-shot AEAD would require buffering the whole archive.
// Feed its GHASH incrementally. Only the last ciphertext block is padded.
// The AAD and length block follow SP 800-38D.
struct Gcm {
    hash: GHash,
    mask: Block<Aes256>,
    tail: [u8; 16],
    tail_len: usize,
    aad_len: u64,
    len: u64,
}

impl Gcm {
    fn new(key: &RecoveryKey, header: &[u8], context: &[u8]) -> Self {
        let aes = Aes256::new((&key.0).into());
        let mut h = Block::<Aes256>::default();
        aes.encrypt_block(&mut h);
        let mut hash = GHash::new(&h);
        let mut aad = header.to_vec();
        aad.extend_from_slice(context);
        hash.update_padded(&aad);
        let mut counter = Block::<Aes256>::default();
        counter[..12].copy_from_slice(&header[header.len() - 12..]);
        counter[15] = 1;
        let mut mask = counter;
        aes.encrypt_block(&mut mask);
        Self {
            hash,
            mask,
            tail: [0; 16],
            tail_len: 0,
            aad_len: aad.len() as u64,
            len: 0,
        }
    }

    fn ciphertext(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len() as u64;
        if self.tail_len != 0 {
            let take = bytes.len().min(16 - self.tail_len);
            self.tail[self.tail_len..self.tail_len + take].copy_from_slice(&bytes[..take]);
            self.tail_len += take;
            if self.tail_len < 16 {
                return;
            }
            self.hash.update(&[self.tail.into()]);
            bytes = &bytes[take..];
        }
        let whole = bytes.len() / 16 * 16;
        self.hash.update_padded(&bytes[..whole]);
        let tail = &bytes[whole..];
        self.tail[..tail.len()].copy_from_slice(tail);
        self.tail_len = tail.len();
    }

    fn tag(mut self) -> [u8; 16] {
        self.hash.update_padded(&self.tail[..self.tail_len]);
        let mut lengths = [0; 16];
        lengths[..8].copy_from_slice(&(self.aad_len * 8).to_be_bytes());
        lengths[8..].copy_from_slice(&(self.len * 8).to_be_bytes());
        self.hash.update(&[lengths.into()]);
        let mut tag = self.hash.finalize();
        for (byte, mask) in tag.iter_mut().zip(self.mask) {
            *byte ^= mask;
        }
        tag.into()
    }
}

/// Whether a saved archive is whole and was made with this key, for this point.
pub(super) fn authenticate(file: &Path, key: &RecoveryKey, context: &[u8]) -> Result<()> {
    let mut input = regular(file)?;
    let magic = magic();
    let mut header = vec![0; magic.len() + 12];
    let len = input
        .metadata()?
        .len()
        .checked_sub((header.len() + 16) as u64)
        .filter(|len| (1..=MAX_PAYLOAD).contains(len))
        .ok_or(Error::Message("Incomplete backup."))?;
    input.read_exact(&mut header)?;
    if !header.starts_with(magic.as_bytes()) {
        return Err(Error::Message("Unsupported backup archive format."));
    }
    let mut stream = Gcm::new(key, &header, context);
    let mut block = vec![0; BLOCK];
    let mut left = len;
    while left != 0 {
        let size = left.min(BLOCK as u64) as usize;
        let piece = &mut block[..size];
        input.read_exact(piece)?;
        stream.ciphertext(piece);
        left -= size as u64;
    }
    let mut tag = [0; 16];
    input.read_exact(&mut tag)?;
    if !bool::from(stream.tag().ct_eq(&tag)) {
        return Err(Error::Message(
            "Backup verification failed. Check the recovery key and archive.",
        ));
    }
    Ok(())
}

/// An archive around bytes already encrypted: what `authenticate` reads.
#[cfg(test)]
pub(super) fn sealed(key: &RecoveryKey, context: &[u8], ciphertext: &[u8]) -> Vec<u8> {
    let mut archive = magic().into_bytes();
    archive.extend([7; 12]);
    let mut stream = Gcm::new(key, &archive, context);
    stream.ciphertext(ciphertext);
    archive.extend(ciphertext);
    archive.extend(stream.tag());
    archive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_backup_envelope_authenticates_and_a_changed_one_does_not() {
        let golden = tempfile::tempdir().unwrap();
        let archive = include_bytes!("../../../../../protocol/conformance/compat/fixtures/golden-home.tar.gz");
        tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()))
            .unpack(golden.path())
            .unwrap();
        let owner = "K9OVBGEgLiQvK66DwHcRnVukrjAFg9frt5I7Im2FM0M";
        let file = golden.path().join("machine/fixture-deposit").join(owner).join("point.kuvo");
        let context = format!("backup\0{owner}\0point");
        let key = RecoveryKey([35; 32]);
        authenticate(&file, &key, context.as_bytes()).expect("the golden envelope authenticates");
        assert!(authenticate(&file, &RecoveryKey([36; 32]), context.as_bytes()).is_err());
        assert!(authenticate(&file, &key, b"backup\0another\0point").is_err());
        let mut bytes = fs::read(&file).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        let changed = golden.path().join("changed.kuvo");
        fs::write(&changed, &bytes).unwrap();
        assert!(authenticate(&changed, &key, context.as_bytes()).is_err());
        fs::write(&changed, &bytes[..middle]).unwrap();
        assert!(authenticate(&changed, &key, context.as_bytes()).is_err());
    }
}
