//! A returned project can have far more changes than the original copy. Validate the
//! manifest before touching Git and keep the changes in a temporary file beside it.
//! Only one path and its entry have to fit in memory at a time.

use super::pack::{self, Entry, Manifest};
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::{
    cell::Cell,
    fmt,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    iter::Peekable,
    path::Path,
};

type Change = (String, Entry);
type Changes = Peekable<serde_json::StreamDeserializer<'static, serde_json::de::IoRead<BufReader<File>>, Change>>;

pub(super) fn read(folder: &Path) -> io::Result<(Manifest, Changes)> {
    let file = File::open(folder.join("manifest.json"))?;
    let mut changes = BufWriter::new(tempfile::tempfile_in(folder)?);
    let left = Cell::new(PER_ENTRY);
    let input = Limited { input: BufReader::new(file), left: &left };
    let mut json = serde_json::Deserializer::from_reader(input);
    let manifest = json.deserialize_map(Header { changes: &mut changes, left: &left })?;
    json.end()?;
    changes.rewind()?;
    let reader = BufReader::new(changes.into_inner()?);
    Ok((manifest, serde_json::Deserializer::from_reader(reader).into_iter().peekable()))
}

// Enough for an escaped path, its digest and flags. Reset between rows, so even a
// single malformed field is bounded while serde is still reading it.
const PER_ENTRY: usize = 256 * 1024;
struct Limited<'a> {
    input: BufReader<File>,
    left: &'a Cell<usize>,
}

impl Read for Limited<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.left.get().min(out.len());
        if n == 0 && !out.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "A project file description is too long."));
        }
        let read = self.input.read(&mut out[..n])?;
        self.left.set(self.left.get() - read);
        Ok(read)
    }
}

struct Header<'a> {
    changes: &'a mut BufWriter<File>,
    left: &'a Cell<usize>,
}

impl<'de> Visitor<'de> for Header<'_> {
    type Value = Manifest;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("a project manifest") }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Manifest, A::Error> {
        let mut header = Map::new();
        while let Some(name) = map.next_key::<String>()? {
            if name == "files" {
                if header.contains_key(&name) { return Err(A::Error::duplicate_field("files")); }
                map.next_value_seed(Files { changes: self.changes, left: self.left })?;
                header.insert(name, Value::Object(Map::new()));
            } else {
                header.insert(name, map.next_value()?);
            }
        }
        let manifest: Manifest = serde_json::from_value(Value::Object(header)).map_err(A::Error::custom)?;
        if manifest.format_version != 1 {
            return Err(A::Error::custom("The project archive is damaged or came from a newer version of Kuvo."));
        }
        Ok(manifest)
    }
}

struct Files<'a> {
    changes: &'a mut BufWriter<File>,
    left: &'a Cell<usize>,
}

impl<'de> DeserializeSeed<'de> for Files<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        input.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Files<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("project files") }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        self.left.set(PER_ENTRY);
        while let Some((path, entry)) = map.next_entry::<String, Entry>()? {
            if !pack::safe_path(&path) { return Err(A::Error::custom("Invalid project path.")); }
            if !entry.env {
                serde_json::to_writer(&mut *self.changes, &(path, entry)).map_err(A::Error::custom)?;
                self.changes.write_all(b"\n").map_err(A::Error::custom)?;
            }
            self.left.set(PER_ENTRY);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_streams_but_a_single_oversize_entry_does_not() {
        let staging = tempfile::tempdir().unwrap();
        let file = staging.path().join("manifest.json");
        let mut manifest = Manifest { format_version: 1, ..Default::default() };
        for n in 0..4000 {
            manifest.files.insert(format!("file-{n}"), Entry {
                digest: "a".repeat(64), exec: false, env: n == 0, sent: true,
            });
        }
        std::fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(file.metadata().unwrap().len() > PER_ENTRY as u64);
        let (header, changes) = read(staging.path()).unwrap();
        assert!(header.files.is_empty());
        assert_eq!(changes.map(Result::unwrap).count(), 3999);
        manifest.files.get_mut("file-1").unwrap().digest = "x".repeat(PER_ENTRY + 1);
        std::fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(read(staging.path()).is_err());
    }
}
