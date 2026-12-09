//! Minecraft's NBT format, read into a tree and written back unchanged apart from edits:
//! level.dat (gzipped) and servers.dat (plain). Bedrock's little-endian NBT is only read.

use anyhow::{Context, Result, bail};

/// A compound's entries in file order, so a file written back keeps its layout.
pub type Compound = Vec<(String, Tag)>;

#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    /// Element tag id (kept for empty lists) and the elements.
    List(u8, Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// Nesting limit from the NBT spec; deeper files are damaged or hostile.
const MAX_DEPTH: usize = 512;

impl Tag {
    fn id(&self) -> u8 {
        match self {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(..) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }
}

/// The value named `name` in a compound.
pub fn get<'a>(compound: &'a Compound, name: &str) -> Option<&'a Tag> {
    compound.iter().find(|(n, _)| n == name).map(|(_, t)| t)
}

/// Reads an uncompressed file: one named root compound.
pub fn read(bytes: &[u8]) -> Result<Compound> {
    read_root(bytes, false)
}

/// Reads Bedrock's little-endian NBT, as in its level.dat after the 8-byte header.
pub fn read_le(bytes: &[u8]) -> Result<Compound> {
    read_root(bytes, true)
}

fn read_root(bytes: &[u8], le: bool) -> Result<Compound> {
    let mut r = Reader { b: bytes, pos: 0, le };
    if r.u8()? != 10 {
        bail!("the file doesn't start with a compound");
    }
    r.string()?;
    let root = r.compound(0)?;
    if r.pos != bytes.len() {
        bail!("{} unexpected bytes after the data", bytes.len() - r.pos);
    }
    Ok(root)
}

/// Writes `root` as an uncompressed file with an unnamed root compound.
pub fn write(root: &Compound) -> Vec<u8> {
    let mut out = vec![10];
    put_string(&mut out, "");
    put_compound(&mut out, root);
    out
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
    /// Bedrock's byte order.
    le: bool,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(n).context("length overflow")?;
        let s = self.b.get(self.pos..end).context("the file ends early")?;
        self.pos = end;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("take returns N bytes"))
    }
    /// A number in the file's byte order.
    fn num<const N: usize, T>(&mut self, be: fn([u8; N]) -> T, le: fn([u8; N]) -> T) -> Result<T> {
        let bytes = self.array()?;
        Ok(if self.le { le(bytes) } else { be(bytes) })
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn len(&mut self) -> Result<usize> {
        let n = self.num(i32::from_be_bytes, i32::from_le_bytes)?;
        usize::try_from(n).with_context(|| format!("negative length {n}"))
    }
    fn string(&mut self) -> Result<String> {
        let len = self.num(u16::from_be_bytes, u16::from_le_bytes)? as usize;
        Ok(from_java_utf8(self.take(len)?))
    }
    fn compound(&mut self, depth: usize) -> Result<Compound> {
        let mut out = Vec::new();
        loop {
            let id = self.u8()?;
            if id == 0 {
                return Ok(out);
            }
            let name = self.string()?;
            out.push((name, self.payload(id, depth + 1)?));
        }
    }
    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag> {
        if depth > MAX_DEPTH {
            bail!("nested deeper than {MAX_DEPTH} levels");
        }
        Ok(match id {
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.num(i16::from_be_bytes, i16::from_le_bytes)?),
            3 => Tag::Int(self.num(i32::from_be_bytes, i32::from_le_bytes)?),
            4 => Tag::Long(self.num(i64::from_be_bytes, i64::from_le_bytes)?),
            5 => Tag::Float(self.num(f32::from_be_bytes, f32::from_le_bytes)?),
            6 => Tag::Double(self.num(f64::from_be_bytes, f64::from_le_bytes)?),
            7 => {
                let n = self.len()?;
                Tag::ByteArray(self.take(n)?.iter().map(|&b| b as i8).collect())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let inner = self.u8()?;
                let n = self.len()?;
                // Each element takes at least a byte, so a count past the end is damage.
                if n > self.b.len() - self.pos {
                    bail!("a list claims {n} elements");
                }
                let items = (0..n)
                    .map(|_| self.payload(inner, depth + 1))
                    .collect::<Result<_>>()?;
                Tag::List(inner, items)
            }
            10 => Tag::Compound(self.compound(depth)?),
            11 => {
                let n = self.len()?;
                if n > (self.b.len() - self.pos) / 4 {
                    bail!("an int array claims {n} values");
                }
                Tag::IntArray((0..n).map(|_| self.num(i32::from_be_bytes, i32::from_le_bytes)).collect::<Result<_>>()?)
            }
            12 => {
                let n = self.len()?;
                if n > (self.b.len() - self.pos) / 8 {
                    bail!("a long array claims {n} values");
                }
                Tag::LongArray((0..n).map(|_| self.num(i64::from_be_bytes, i64::from_le_bytes)).collect::<Result<_>>()?)
            }
            _ => bail!("unknown tag type {id}"),
        })
    }
}

/// NBT strings are Java's modified UTF-8: NUL is C0 80, and a character outside the BMP (an
/// emoji in a server's name) is its two UTF-16 surrogates, three bytes each. Text that is
/// already plain UTF-8 is taken as it is; anything damaged becomes U+FFFD.
fn from_java_utf8(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_owned();
    }
    let cont = |i: usize| b.get(i).filter(|&&c| c & 0xC0 == 0x80).map(|&c| u16::from(c & 0x3F));
    let mut units = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = u16::from(b[i]);
        let (unit, n) = match (b[i], cont(i + 1), cont(i + 2)) {
            (0x00..=0x7F, ..) => (c, 1),
            (0xC0..=0xDF, Some(c1), _) => (((c & 0x1F) << 6) | c1, 2),
            (0xE0..=0xEF, Some(c1), Some(c2)) => (((c & 0x0F) << 12) | (c1 << 6) | c2, 3),
            _ => (0xFFFD, 1),
        };
        units.push(unit);
        i += n;
    }
    String::from_utf16_lossy(&units)
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    let mut bytes = Vec::with_capacity(s.len());
    for u in s.encode_utf16() {
        match u {
            0x01..=0x7F => bytes.push(u as u8),
            0x00 | 0x80..=0x7FF => bytes.extend([0xC0 | (u >> 6) as u8, 0x80 | (u & 0x3F) as u8]),
            _ => bytes.extend([0xE0 | (u >> 12) as u8, 0x80 | ((u >> 6) & 0x3F) as u8, 0x80 | (u & 0x3F) as u8]),
        }
    }
    // Longer strings don't fit the format; Minecraft never writes them. Cut before a character.
    if bytes.len() > u16::MAX as usize {
        let end = (0..=u16::MAX as usize).rev().find(|&i| bytes[i] & 0xC0 != 0x80).unwrap_or(0);
        bytes.truncate(end);
    }
    out.extend((bytes.len() as u16).to_be_bytes());
    out.extend(bytes);
}

fn put_compound(out: &mut Vec<u8>, c: &Compound) {
    for (name, tag) in c {
        out.push(tag.id());
        put_string(out, name);
        put_payload(out, tag);
    }
    out.push(0);
}

fn put_payload(out: &mut Vec<u8>, tag: &Tag) {
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend(v.to_be_bytes()),
        Tag::Int(v) => out.extend(v.to_be_bytes()),
        Tag::Long(v) => out.extend(v.to_be_bytes()),
        Tag::Float(v) => out.extend(v.to_be_bytes()),
        Tag::Double(v) => out.extend(v.to_be_bytes()),
        Tag::ByteArray(v) => {
            out.extend((v.len() as i32).to_be_bytes());
            out.extend(v.iter().map(|&b| b as u8));
        }
        Tag::String(s) => put_string(out, s),
        Tag::List(inner, items) => {
            out.push(*inner);
            out.extend((items.len() as i32).to_be_bytes());
            items.iter().for_each(|t| put_payload(out, t));
        }
        Tag::Compound(c) => put_compound(out, c),
        Tag::IntArray(v) => {
            out.extend((v.len() as i32).to_be_bytes());
            v.iter().for_each(|x| out.extend(x.to_be_bytes()));
        }
        Tag::LongArray(v) => {
            out.extend((v.len() as i32).to_be_bytes());
            v.iter().for_each(|x| out.extend(x.to_be_bytes()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let root: Compound = vec![
            ("b".into(), Tag::Byte(-1)),
            ("s".into(), Tag::Short(300)),
            ("i".into(), Tag::Int(-70000)),
            ("l".into(), Tag::Long(1 << 40)),
            ("f".into(), Tag::Float(1.5)),
            ("d".into(), Tag::Double(-2.25)),
            ("ba".into(), Tag::ByteArray(vec![1, -2])),
            ("str".into(), Tag::String("héllo".into())),
            ("empty".into(), Tag::List(0, vec![])),
            ("list".into(), Tag::List(10, vec![Tag::Compound(vec![("x".into(), Tag::Int(1))])])),
            ("ia".into(), Tag::IntArray(vec![1, -1])),
            ("la".into(), Tag::LongArray(vec![i64::MIN])),
        ];
        let bytes = write(&root);
        assert_eq!(read(&bytes).unwrap(), root);
        assert_eq!(get(&root, "i"), Some(&Tag::Int(-70000)));
    }

    /// Strings as Java writes them: an emoji is two 3-byte surrogates, NUL is C0 80.
    #[test]
    fn java_strings() {
        let java = [0xED, 0xA0, 0xBD, 0xED, 0xB4, 0xA5, b' ', b'S', 0xC0, 0x80, 0xC3, 0xA9];
        let mut bytes = vec![10, 0, 0, 8, 0, 4, b'n', b'a', b'm', b'e', 0, java.len() as u8];
        bytes.extend(java);
        bytes.push(0);
        let root = read(&bytes).unwrap();
        assert_eq!(get(&root, "name"), Some(&Tag::String("\u{1F525} S\0é".into())));
        assert_eq!(write(&root), bytes, "written back byte for byte");
        // Plain UTF-8 from other tools reads as it is.
        assert_eq!(from_java_utf8("\u{1F525}".as_bytes()), "\u{1F525}");
        assert_eq!(from_java_utf8(&[b'a', 0xE0, b'b']), "a\u{FFFD}b");
    }

    /// Bedrock writes the same tags little-endian, with plain UTF-8 strings.
    #[test]
    fn reads_little_endian() {
        let mut bytes = vec![10, 0, 0];
        bytes.extend([4, 10, 0]);
        bytes.extend(b"LastPlayed");
        bytes.extend(1_700_000_000i64.to_le_bytes());
        bytes.extend([8, 9, 0]);
        bytes.extend(b"LevelName");
        bytes.extend(5u16.to_le_bytes());
        bytes.extend("Wörl".as_bytes());
        bytes.extend([11, 1, 0, b'a']);
        bytes.extend(2i32.to_le_bytes());
        bytes.extend(7i32.to_le_bytes());
        bytes.extend((-1i32).to_le_bytes());
        bytes.push(0);
        let root = read_le(&bytes).unwrap();
        assert_eq!(get(&root, "LastPlayed"), Some(&Tag::Long(1_700_000_000)));
        assert_eq!(get(&root, "LevelName"), Some(&Tag::String("Wörl".into())));
        assert_eq!(get(&root, "a"), Some(&Tag::IntArray(vec![7, -1])));
        assert!(read(&bytes).is_err(), "not big-endian NBT");
    }

    #[test]
    fn rejects_damage() {
        let bytes = write(&vec![("list".into(), Tag::List(8, vec![Tag::String("a".into())]))]);
        for cut in 0..bytes.len() {
            assert!(read(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut long = bytes.clone();
        long.push(0);
        assert!(read(&long).is_err());
        // A list claiming two billion elements fails at once instead of allocating.
        let mut huge = vec![10, 0, 0, 9, 0, 1, b'l', 1];
        huge.extend(i32::MAX.to_be_bytes());
        assert!(read(&huge).is_err());
        let mut deep = vec![10, 0, 0];
        for _ in 0..600 {
            deep.extend([10, 0, 0]);
        }
        assert!(read(&deep).is_err());
    }
}
