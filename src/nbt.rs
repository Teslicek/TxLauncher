//! Minecraft's NBT format, read into a tree and written back unchanged apart from edits:
//! level.dat (gzipped) and servers.dat (plain).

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
    let mut r = Reader { b: bytes, pos: 0 };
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
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn len(&mut self) -> Result<usize> {
        let n = i32::from_be_bytes(self.array()?);
        usize::try_from(n).with_context(|| format!("negative length {n}"))
    }
    fn string(&mut self) -> Result<String> {
        let len = u16::from_be_bytes(self.array()?) as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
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
            2 => Tag::Short(i16::from_be_bytes(self.array()?)),
            3 => Tag::Int(i32::from_be_bytes(self.array()?)),
            4 => Tag::Long(i64::from_be_bytes(self.array()?)),
            5 => Tag::Float(f32::from_be_bytes(self.array()?)),
            6 => Tag::Double(f64::from_be_bytes(self.array()?)),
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
                let bytes = self.take(n.checked_mul(4).context("length overflow")?)?;
                Tag::IntArray(bytes.chunks_exact(4).map(|c| i32::from_be_bytes(c.try_into().unwrap())).collect())
            }
            12 => {
                let n = self.len()?;
                let bytes = self.take(n.checked_mul(8).context("length overflow")?)?;
                Tag::LongArray(bytes.chunks_exact(8).map(|c| i64::from_be_bytes(c.try_into().unwrap())).collect())
            }
            _ => bail!("unknown tag type {id}"),
        })
    }
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    // Longer strings don't fit the format; Minecraft never writes them.
    let bytes = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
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
