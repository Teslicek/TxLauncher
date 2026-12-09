//! Minimal zip reader: what the launcher needs from jars and packs (list entries, read one,
//! extract). Stored and deflate entries, zip64 sizes, CRC checked. No encryption. Writing is
//! only `stored_copy`.

use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub struct Entry {
    pub name: String,
    method: u16,
    crc: u32,
    compressed: u64,
    pub size: u64,
    local_offset: u64,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    /// The entry's path if it stays inside the folder it's extracted to.
    pub fn safe_path(&self) -> Option<PathBuf> {
        safe_relative(&self.name)
    }
}

/// `name` as a relative path, or None if it would leave the folder (absolute, `..`, drive).
pub fn safe_relative(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let mut out = PathBuf::new();
    for c in Path::new(&name).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub struct Zip<R = BufReader<File>> {
    reader: R,
    pub entries: Vec<Entry>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl Zip {
    pub fn open(path: &Path) -> Result<Zip> {
        let file = File::open(path).with_context(|| format!("can't open {}", path.display()))?;
        Zip::new(BufReader::new(file))
            .with_context(|| format!("{} is not a valid zip/jar", path.display()))
    }
}

impl<R: Read + Seek> Zip<R> {
    pub fn new(mut reader: R) -> Result<Zip<R>> {
        let len = reader.seek(SeekFrom::End(0))?;
        // End of central directory: 22 bytes plus a comment of up to 64 KiB.
        let tail_len = len.min(22 + 65535);
        reader.seek(SeekFrom::Start(len - tail_len))?;
        let mut tail = vec![0; tail_len as usize];
        reader.read_exact(&mut tail)?;
        let eocd = (0..tail.len().saturating_sub(21))
            .rev()
            .find(|&i| u32_at(&tail, i) == 0x0605_4b50)
            .context("no end of central directory")?;
        let mut count = u16_at(&tail, eocd + 10) as u64;
        let mut cd_size = u32_at(&tail, eocd + 12) as u64;
        let mut cd_offset = u32_at(&tail, eocd + 16) as u64;
        if count == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
            // Zip64: a locator right before the EOCD points at the zip64 record.
            if eocd < 20 || u32_at(&tail, eocd - 20) != 0x0706_4b50 {
                bail!("zip64 locator missing");
            }
            let rec_at = u64_at(&tail, eocd - 20 + 8);
            reader.seek(SeekFrom::Start(rec_at))?;
            let mut rec = [0u8; 56];
            reader.read_exact(&mut rec)?;
            if u32_at(&rec, 0) != 0x0606_4b50 {
                bail!("bad zip64 record");
            }
            count = u64_at(&rec, 32);
            cd_size = u64_at(&rec, 40);
            cd_offset = u64_at(&rec, 48);
        }
        if cd_offset.checked_add(cd_size).is_none_or(|end| end > len) || cd_size > 256 << 20 {
            bail!("central directory out of range");
        }
        reader.seek(SeekFrom::Start(cd_offset))?;
        let mut cd = vec![0; cd_size as usize];
        reader.read_exact(&mut cd)?;

        let mut entries = Vec::with_capacity(count.min(65536) as usize);
        let mut at = 0;
        while at + 46 <= cd.len() && u32_at(&cd, at) == 0x0201_4b50 {
            let flags = u16_at(&cd, at + 8);
            let method = u16_at(&cd, at + 10);
            let crc = u32_at(&cd, at + 16);
            let mut compressed = u32_at(&cd, at + 20) as u64;
            let mut size = u32_at(&cd, at + 24) as u64;
            let name_len = u16_at(&cd, at + 28) as usize;
            let extra_len = u16_at(&cd, at + 30) as usize;
            let comment_len = u16_at(&cd, at + 32) as usize;
            let mut local_offset = u32_at(&cd, at + 42) as u64;
            let name_end = at + 46 + name_len;
            let extra_end = name_end + extra_len;
            if extra_end + comment_len > cd.len() {
                bail!("truncated central directory");
            }
            let name = String::from_utf8_lossy(&cd[at + 46..name_end]).into_owned();
            // Zip64 extra field: 64-bit values for the fields set to 0xFFFFFFFF, in this order.
            let mut extra = &cd[name_end..extra_end];
            while extra.len() >= 4 {
                let (id, n) = (u16_at(extra, 0), u16_at(extra, 2) as usize);
                let data = &extra[4..(4 + n).min(extra.len())];
                if id == 1 {
                    let mut vals = data.chunks_exact(8).map(|c| u64_at(c, 0));
                    for field in [&mut size, &mut compressed, &mut local_offset] {
                        if *field == 0xFFFF_FFFF {
                            *field = vals.next().context("short zip64 field")?;
                        }
                    }
                }
                extra = &extra[(4 + n).min(extra.len())..];
            }
            if flags & 1 == 0 {
                entries.push(Entry {
                    name,
                    method,
                    crc,
                    compressed,
                    size,
                    local_offset,
                });
            }
            at = extra_end + comment_len;
        }
        Ok(Zip { reader, entries })
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name)
    }

    /// Streams entry `i` into `out`, checking its CRC. Fails past `limit` bytes.
    pub fn extract(&mut self, i: usize, out: &mut impl Write, limit: u64) -> Result<u64> {
        let e = &self.entries[i];
        if e.size > limit {
            bail!("{} is too large ({} bytes)", e.name, e.size);
        }
        self.reader.seek(SeekFrom::Start(e.local_offset))?;
        let mut header = [0u8; 30];
        self.reader.read_exact(&mut header)?;
        if u32_at(&header, 0) != 0x0403_4b50 {
            bail!("bad local header for {}", e.name);
        }
        let skip = u16_at(&header, 26) as i64 + u16_at(&header, 28) as i64;
        self.reader.seek(SeekFrom::Current(skip))?;
        let raw = (&mut self.reader).take(e.compressed);
        let mut reader: Box<dyn Read + '_> = match e.method {
            0 => Box::new(raw),
            8 => Box::new(flate2::read::DeflateDecoder::new(raw)),
            m => bail!("{} uses unsupported compression {m}", e.name),
        };
        let (mut crc, mut total) = (flate2::Crc::new(), 0u64);
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > limit {
                bail!("{} is larger than it claims", e.name);
            }
            crc.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        if total != e.size || crc.sum() != e.crc {
            bail!("{} is damaged (size or CRC mismatch)", e.name);
        }
        Ok(total)
    }

    /// Extracts the files under `prefix` (a folder in the zip, ending in '/') into `dest`, keeping
    /// their paths below it. A path that would leave `dest` is an error. Returns how many files.
    pub fn extract_dir(&mut self, prefix: &str, dest: &Path) -> Result<usize> {
        let mut count = 0;
        for i in 0..self.entries.len() {
            let e = &self.entries[i];
            let Some(rel) = e.name.strip_prefix(prefix) else {
                continue;
            };
            if rel.is_empty() || e.is_dir() {
                continue;
            }
            let safe = safe_relative(rel).with_context(|| format!("{} would be written outside the folder", e.name))?;
            let out = dest.join(safe);
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p).with_context(|| format!("creating {}", p.display()))?;
            }
            let mut f = std::io::BufWriter::new(File::create(&out).with_context(|| format!("creating {}", out.display()))?);
            self.extract(i, &mut f, 4 << 30)?;
            f.flush()?;
            count += 1;
        }
        Ok(count)
    }

    /// Entry contents, or None when there's no such entry.
    pub fn read(&mut self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let Some(i) = self.index_of(name) else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(self.entries[i].size.min(limit) as usize);
        self.extract(i, &mut out, limit)?;
        Ok(Some(out))
    }
}

/// Writes `src` again with every entry uncompressed, same names and order, to `dst`. Java then
/// reads classes straight from the file instead of inflating each one. `edit` sees each entry's
/// name and contents and returns what to write, or None to leave the entry out. No zip64: a jar
/// with more than 65535 entries or over 4 GiB is refused.
pub fn stored_copy(src: &Path, dst: &Path, edit: impl Fn(&str, Vec<u8>) -> Option<Vec<u8>>) -> Result<()> {
    let mut zip = Zip::open(src)?;
    if zip.entries.len() > 0xFFFF {
        bail!("{} has too many entries to copy", src.display());
    }
    let mut out = std::io::BufWriter::new(File::create(dst).with_context(|| format!("creating {}", dst.display()))?);
    let mut central = Vec::new();
    let mut offset: u64 = 0;
    let mut count: u16 = 0;
    // 1980-01-01 00:00, the earliest DOS date; the times aren't used.
    let (time, date) = (0u16, 0x21u16);
    for i in 0..zip.entries.len() {
        // The size is what the zip claims; a damaged one mustn't make this allocate gigabytes.
        let mut data = Vec::with_capacity(zip.entries[i].size.min(64 << 20) as usize);
        zip.extract(i, &mut data, u32::MAX as u64)?;
        let e = &zip.entries[i];
        let Some(data) = edit(&e.name, data) else {
            continue;
        };
        count += 1;
        let mut crc = flate2::Crc::new();
        crc.update(&data);
        let crc = crc.sum();
        let local_at = u32::try_from(offset).context("the copy would pass 4 GiB")?;
        let size = u32::try_from(data.len()).context("an entry would pass 4 GiB")?;
        let name = e.name.as_bytes();
        let fixed = |b: &mut Vec<u8>| {
            b.extend(0u16.to_le_bytes());
            b.extend(0u16.to_le_bytes());
            b.extend(time.to_le_bytes());
            b.extend(date.to_le_bytes());
            b.extend(crc.to_le_bytes());
            b.extend(size.to_le_bytes());
            b.extend(size.to_le_bytes());
            b.extend((name.len() as u16).to_le_bytes());
            b.extend(0u16.to_le_bytes());
        };
        let mut local = Vec::with_capacity(30 + name.len());
        local.extend(0x0403_4b50u32.to_le_bytes());
        local.extend(10u16.to_le_bytes());
        fixed(&mut local);
        local.extend(name);
        out.write_all(&local)?;
        out.write_all(&data)?;
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend(10u16.to_le_bytes());
        central.extend(10u16.to_le_bytes());
        fixed(&mut central);
        // Comment length, disk number, internal and external attributes.
        central.extend([0u8; 10]);
        central.extend(local_at.to_le_bytes());
        central.extend(name);
        offset += (local.len() + data.len()) as u64;
    }
    let central_at = u32::try_from(offset).context("the copy would pass 4 GiB")?;
    out.write_all(&central)?;
    out.write_all(&0x0605_4b50u32.to_le_bytes())?;
    out.write_all(&[0u8; 4])?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&(central.len() as u32).to_le_bytes())?;
    out.write_all(&central_at.to_le_bytes())?;
    out.write_all(&[0u8; 2])?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(())
}

/// A zip with these files, uncompressed; for tests that need one.
#[cfg(test)]
pub fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let offset = out.len() as u32;
        let fields = |b: &mut Vec<u8>| {
            b.extend([0u8; 6]); // flags, method (stored), time
            b.extend(0x21u16.to_le_bytes()); // date
            b.extend(crc.sum().to_le_bytes());
            b.extend((data.len() as u32).to_le_bytes());
            b.extend((data.len() as u32).to_le_bytes());
            b.extend((name.len() as u16).to_le_bytes());
            b.extend([0u8; 2]);
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend(10u16.to_le_bytes());
        fields(&mut out);
        out.extend(name.as_bytes());
        out.extend(*data);
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend([10, 0, 10, 0]);
        fields(&mut central);
        central.extend([0u8; 10]);
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let at = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0u8; 2]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a zip by hand: one stored and one deflated entry.
    fn sample() -> Vec<u8> {
        let files: [(&str, &[u8], bool); 3] = [
            ("a.txt", b"hello", false),
            ("dir/b.txt", b"deflated deflated deflated deflated", true),
            ("../evil", b"x", false),
        ];
        let (mut out, mut cd) = (Vec::new(), Vec::new());
        for (name, data, deflate) in files {
            let body = if deflate {
                let mut e =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            out.extend(0x0403_4b50u32.to_le_bytes());
            out.extend([20, 0, 0, 0]);
            out.extend(method.to_le_bytes());
            out.extend([0; 4]);
            out.extend(crc.sum().to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend([0, 0]);
            out.extend(name.as_bytes());
            out.extend(&body);
            cd.extend(0x0201_4b50u32.to_le_bytes());
            cd.extend([20, 0, 20, 0, 0, 0]);
            cd.extend(method.to_le_bytes());
            cd.extend([0; 4]);
            cd.extend(crc.sum().to_le_bytes());
            cd.extend((body.len() as u32).to_le_bytes());
            cd.extend((data.len() as u32).to_le_bytes());
            cd.extend((name.len() as u16).to_le_bytes());
            cd.extend([0; 12]);
            cd.extend(offset.to_le_bytes());
            cd.extend(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend(&cd);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0; 4]);
        out.extend(3u16.to_le_bytes());
        out.extend(3u16.to_le_bytes());
        out.extend((cd.len() as u32).to_le_bytes());
        out.extend(cd_offset.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn reads_entries() {
        let mut z = Zip::new(Cursor::new(sample())).unwrap();
        assert_eq!(z.entries.len(), 3);
        assert_eq!(z.read("a.txt", 100).unwrap().unwrap(), b"hello");
        assert_eq!(
            z.read("dir/b.txt", 100).unwrap().unwrap(),
            b"deflated deflated deflated deflated"
        );
        assert!(z.read("missing", 100).unwrap().is_none());
        assert!(z.read("dir/b.txt", 10).is_err(), "limit enforced");
        assert_eq!(z.entries[1].safe_path().unwrap(), Path::new("dir/b.txt"));
        assert!(
            z.entries[2].safe_path().is_none(),
            "path escaping the folder refused"
        );
    }

    #[test]
    fn stored_copy_keeps_every_entry() {
        let dir = std::env::temp_dir().join(format!("tx-stored-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dst) = (dir.join("in.jar"), dir.join("out.jar"));
        std::fs::write(&src, sample()).unwrap();
        stored_copy(&src, &dst, |_, data| Some(data)).unwrap();
        let mut copy = Zip::open(&dst).unwrap();
        let names: Vec<&str> = copy.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "dir/b.txt", "../evil"]);
        assert!(copy.entries.iter().all(|e| e.method == 0));
        assert_eq!(
            copy.read("dir/b.txt", 100).unwrap().unwrap(),
            b"deflated deflated deflated deflated"
        );
        // Entries can be changed (the CRC follows) or left out.
        stored_copy(&src, &dst, |name, data| match name {
            "a.txt" => Some(b"changed".to_vec()),
            "../evil" => None,
            _ => Some(data),
        })
        .unwrap();
        let mut copy = Zip::open(&dst).unwrap();
        assert_eq!(copy.entries.len(), 2);
        assert_eq!(copy.read("a.txt", 100).unwrap().unwrap(), b"changed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn detects_damage_and_garbage() {
        let mut bytes = sample();
        // Flip a byte of the stored "hello".
        let pos = bytes.windows(5).position(|w| w == b"hello").unwrap();
        bytes[pos] = b'j';
        let mut z = Zip::new(Cursor::new(bytes)).unwrap();
        assert!(z.read("a.txt", 100).is_err());
        assert!(Zip::new(Cursor::new(b"not a zip at all".to_vec())).is_err());
        assert!(Zip::new(Cursor::new(Vec::new())).is_err());
    }
}
