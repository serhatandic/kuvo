//! Walk physical tar records, exposing logical files to both selection passes.
//! tar::Archive expands old GNU S entries, but leaves PAX sparse entries under
//! their placeholder names. Reading headers here also lets us bound metadata
//! before allocating it and require both end blocks before accepting omissions.
use super::{BUFFER, LIMIT, invalid, relative};
use std::{
    fs::File,
    io::{self, Read},
    ops::Range,
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;

const BLOCK: usize = 512;
const MAX_METADATA: usize = 4 * 1024 * 1024;
const MAX_EXTENTS: usize = 65_536;

fn decimal(s: &[u8]) -> Option<u64> {
    if s.is_empty() || s.len() > 20 || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

#[derive(Default)]
struct Map {
    ranges: Vec<Range<u64>>,
    stored: u64,
}

impl Map {
    fn push(&mut self, offset: u64, length: u64) -> Option<()> {
        let end = offset.checked_add(length)?;
        if self.ranges.len() >= MAX_EXTENTS
            || end > LIMIT
            || self.ranges.last().is_some_and(|last| last.end > offset)
        {
            return None;
        }
        self.stored = self.stored.checked_add(length)?;
        self.ranges.push(offset..end);
        Some(())
    }

    fn valid(&self, real: u64, stored: u64) -> bool {
        real <= LIMIT && self.stored == stored && self.ranges.last().is_none_or(|r| r.end <= real)
    }

    // Version 1.0 has decimal lines inside the entry. Stop at the first
    // complete map block, including zero padding but no file bytes.
    fn read(input: &mut io::Take<&mut impl Read>) -> io::Result<Option<Self>> {
        let mut bytes = Vec::new();
        let mut start = 0;
        let mut count = None;
        let mut offset = None;
        let mut map = Self::default();
        while bytes.len() < MAX_METADATA && input.limit() >= BLOCK as u64 {
            let old = bytes.len();
            bytes.resize(old + BLOCK, 0);
            input.read_exact(&mut bytes[old..])?;
            for i in old..bytes.len() {
                if bytes[i] != b'\n' {
                    continue;
                }
                let Some(number) = decimal(&bytes[start..i]) else {
                    return Ok(None);
                };
                start = i + 1;
                if count.is_none() {
                    if number > MAX_EXTENTS as u64 {
                        return Ok(None);
                    }
                    count = Some(number as usize);
                } else if let Some(begin) = offset.take() {
                    if map.push(begin, number).is_none() {
                        return Ok(None);
                    }
                } else {
                    offset = Some(number);
                }
                if count == Some(map.ranges.len()) {
                    return Ok(bytes[start..].iter().all(|&b| b == 0).then_some(map));
                }
            }
            if bytes.len() - start > 20 {
                break;
            }
        }
        Ok(None)
    }

    // Old GNU extension blocks precede the stored bytes and do not count
    // towards the entry size. Follow even an invalid map to its boundary.
    fn old(gnu: &tar::GnuHeader, input: &mut impl Read) -> io::Result<Option<Self>> {
        let mut map = Some(Self::default());
        let mut add = |blocks: &[tar::GnuSparseHeader]| {
            for b in blocks.iter().filter(|b| !b.is_empty()) {
                map = map.take().and_then(|mut m| {
                    m.push(b.offset().ok()?, b.length().ok()?)?;
                    Some(m)
                });
            }
        };
        add(&gnu.sparse);
        let mut more = gnu.is_extended();
        let mut bytes = 0;
        while more {
            bytes += BLOCK;
            if bytes > MAX_METADATA {
                return Err(invalid());
            }
            let mut ext = tar::GnuExtSparseHeader::new();
            input.read_exact(ext.as_mut_bytes())?;
            add(&ext.sparse);
            more = ext.is_extended();
        }
        Ok(map)
    }
}

// PAX 0.0 repeats offset/numbytes, 0.1 uses a comma-separated map.
// Preserve the order and reject mixed encodings and incomplete pairs.
#[derive(Default)]
struct Sparse {
    major: Option<u64>,
    minor: Option<u64>,
    real: Option<u64>,
    blocks: Option<u64>,
    offset: Option<u64>,
    comma: bool,
    map: Map,
}

impl Sparse {
    fn field(&mut self, key: &[u8], value: &[u8]) -> Option<()> {
        let number = || decimal(value);
        match key {
            b"major" if self.major.is_none() => self.major = Some(number()?),
            b"minor" if self.minor.is_none() => self.minor = Some(number()?),
            b"size" | b"realsize" if self.real.is_none() => self.real = Some(number()?),
            b"numblocks" if self.blocks.is_none() => self.blocks = Some(number()?),
            b"offset" if !self.comma && self.offset.is_none() => self.offset = Some(number()?),
            b"numbytes" if !self.comma => self.map.push(self.offset.take()?, number()?)?,
            b"map" if !self.comma && self.map.ranges.is_empty() && self.offset.is_none() => {
                self.comma = true;
                if !value.is_empty() {
                    let mut parts = value.split(|&b| b == b',');
                    while let Some(start) = parts.next() {
                        self.map.push(decimal(start)?, decimal(parts.next()?)?)?;
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn extents(self, input: &mut io::Take<&mut impl Read>) -> io::Result<Option<Map>> {
        match (self.major, self.minor) {
            (Some(1), Some(0))
                if self.blocks.is_none()
                    && self.offset.is_none()
                    && self.map.ranges.is_empty()
                    && !self.comma =>
            {
                Map::read(input)
            }
            (None, None) | (Some(0), Some(0 | 1))
                if self.offset.is_none() && self.blocks == Some(self.map.ranges.len() as u64) =>
            {
                Ok(Some(self.map))
            }
            _ => Ok(None),
        }
    }
}

#[derive(Default)]
struct Extensions {
    path: Option<PathBuf>,
    link: Option<PathBuf>,
    size: Option<u64>,
    sparse_name: Option<PathBuf>,
    sparse: Option<Sparse>,
    malformed: bool,
    bytes: usize,
}

fn name(value: &[u8]) -> Option<PathBuf> {
    let value = value.strip_suffix(&[0]).unwrap_or(value);
    if value.len() > 16384 || value.contains(&0) {
        return None;
    }
    Some(PathBuf::from(std::str::from_utf8(value).ok()?))
}

impl Extensions {
    // PAX lengths include the length field itself. A name can contain newlines.
    fn pax(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let space = bytes.iter().position(|&b| b == b' ').ok_or_else(invalid)?;
            let n = decimal(&bytes[..space])
                .filter(|&n| n <= bytes.len() as u64)
                .ok_or_else(invalid)? as usize;
            let pair = bytes
                .get(space + 1..n)
                .and_then(|s| s.strip_suffix(b"\n"))
                .ok_or_else(invalid)?;
            let eq = pair.iter().position(|&b| b == b'=').ok_or_else(invalid)?;
            let (key, value) = (&pair[..eq], &pair[eq + 1..]);
            match key {
                b"size" if self.size.is_none() => {
                    self.size = Some(decimal(value).ok_or_else(invalid)?)
                }
                b"size" => return Err(invalid()),
                b"path" => self.path = name(value),
                b"linkpath" => self.link = name(value),
                b"GNU.sparse.name" => {
                    self.sparse_name = name(value);
                    self.sparse.get_or_insert_default();
                }
                _ => {
                    if let Some(field) = key.strip_prefix(b"GNU.sparse.") {
                        self.malformed |= self
                            .sparse
                            .get_or_insert_default()
                            .field(field, value)
                            .is_none();
                    }
                }
            }
            self.malformed |= match key {
                b"path" => self.path.is_none(),
                b"linkpath" => self.link.is_none(),
                b"GNU.sparse.name" => self.sparse_name.is_none(),
                _ => false,
            };
            bytes = &bytes[n..];
        }
        Ok(())
    }
}

/// Only selected entries are expanded. Holes cost one caller buffer regardless
/// of logical size. Never consume the following physical extent as padding.
struct Expanded<'a> {
    body: &'a mut dyn Read,
    ranges: &'a [Range<u64>],
    pos: u64,
    size: u64,
    cancel: &'a CancellationToken,
}

impl Read for Expanded<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(invalid());
        }
        while self.ranges.first().is_some_and(|r| r.end <= self.pos) {
            self.ranges = &self.ranges[1..];
        }
        let (end, data) = match self.ranges.first() {
            Some(r) if r.start <= self.pos => (r.end, true),
            Some(r) => (r.start, false),
            None => (self.size, false),
        };
        let n = (end - self.pos).min(dst.len() as u64) as usize;
        if data {
            self.body.read_exact(&mut dst[..n])?;
        } else {
            dst[..n].fill(0);
        }
        self.pos += n as u64;
        Ok(n)
    }
}

pub(super) struct Member<'a> {
    pub link: Option<PathBuf>,
    pub header: tar::Header,
    pub contents: &'a mut dyn Read,
}

/// Keep the path even if the entry is unusable. The caller must detect two
/// versions of the same file even when only one has a valid extent map.
pub(super) fn walk(
    input: &File,
    cancel: &CancellationToken,
    mut visit: impl FnMut(PathBuf, Option<Member<'_>>) -> io::Result<()>,
) -> io::Result<()> {
    let mut decoder = zstd::stream::read::Decoder::new(input)?;
    decoder.window_log_max(27)?;
    let mut input = io::BufReader::with_capacity(BUFFER, decoder).take(LIMIT + 1);
    let mut ext = Extensions::default();
    loop {
        if cancel.is_cancelled() {
            return Err(invalid());
        }
        let mut header = tar::Header::new_old();
        input.read_exact(header.as_mut_bytes())?;
        if header.as_bytes().iter().all(|&b| b == 0) {
            let mut buf = [0; 8192];
            let mut tail = 0;
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                if buf[..n].iter().any(|&b| b != 0) {
                    return Err(invalid());
                }
                tail += n;
            }
            if ext.bytes != 0 || tail < BLOCK || tail % BLOCK != 0 || input.limit() == 0 {
                return Err(invalid());
            }
            return Ok(());
        }
        let sum = header.cksum()?;
        header.set_cksum();
        if sum != header.cksum()? {
            return Err(invalid());
        }
        let kind = header.entry_type();
        let physical = header.entry_size()?;
        if kind.is_pax_local_extensions()
            || kind.is_pax_global_extensions()
            || kind.is_gnu_longname()
            || kind.is_gnu_longlink()
        {
            if physical > MAX_METADATA as u64 {
                return Err(invalid());
            }
            let len = super::super::padded(physical) as usize;
            ext.bytes += len + BLOCK;
            if ext.bytes > MAX_METADATA {
                return Err(invalid());
            }
            let mut data = vec![0; len];
            input.read_exact(&mut data)?;
            let bytes = &data[..physical as usize];
            if kind.is_pax_local_extensions() {
                ext.pax(bytes)?;
            } else if kind.is_gnu_longname() {
                ext.path = name(bytes);
                ext.malformed |= ext.path.is_none();
            } else if kind.is_gnu_longlink() {
                ext.link = name(bytes);
                ext.malformed |= ext.link.is_none();
            }
            continue;
        }
        let mut meta = std::mem::take(&mut ext);
        let physical = meta.size.unwrap_or(physical);
        if physical > LIMIT {
            return Err(invalid());
        }
        let mut size = physical;
        let mut map = None;
        if kind.is_gnu_sparse() {
            let gnu = header.as_gnu().ok_or_else(invalid)?;
            size = gnu.real_size().unwrap_or(u64::MAX);
            map = Map::old(gnu, &mut input)?;
            meta.malformed |= map.is_none() || meta.sparse.is_some();
        }
        let mut body = input.by_ref().take(physical);
        if let Some(sparse) = meta.sparse {
            size = sparse.real.unwrap_or(u64::MAX);
            map = sparse.extents(&mut body)?;
            meta.malformed |= !kind.is_file() || map.is_none();
        }
        if let Some(m) = &map {
            meta.malformed |= !m.valid(size, body.limit());
            header.set_entry_type(tar::EntryType::Regular);
        }
        let path = meta
            .sparse_name
            .or(meta.path)
            .or_else(|| header.path().ok().map(|p| p.into_owned()));
        if let Some(path) = path
            && let Some(path) = relative(&path)?
        {
            if meta.malformed {
                visit(path, None)?;
            } else {
                header.set_size(size);
                let link = meta
                    .link
                    .or_else(|| header.link_name().ok().flatten().map(|n| n.into_owned()));
                let mut expanded;
                let contents: &mut dyn Read = if let Some(m) = &map {
                    expanded = Expanded {
                        body: &mut body,
                        ranges: &m.ranges,
                        pos: 0,
                        size,
                        cancel,
                    };
                    &mut expanded
                } else {
                    &mut body
                };
                visit(
                    path,
                    Some(Member {
                        link,
                        header,
                        contents,
                    }),
                )?;
            }
        }
        // Draining a skipped member still has to prove its bytes were present.
        io::copy(&mut body, &mut io::sink())?;
        if body.limit() != 0 {
            return Err(invalid());
        }
        let padding = super::super::padded(physical) - physical;
        input.read_exact(&mut [0; BLOCK][..padding as usize])?;
    }
}
