//! Fonts: text uses the fonts already on the PC (Segoe UI and Consolas on Windows), and only the
//! few icon glyphs the UI draws are built into the exe.
//!
//! System fonts are memory-mapped, not read: a font file is paged in only where glyphs are
//! actually used, so the large emoji and CJK fallback fonts cost almost nothing until needed.

use egui::{FontData, FontDefinitions, FontFamily, FontTweak};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Icon glyphs cut from egui's default fonts by tools/subset-icons.py. Their scales match
/// egui's defaults so icons look as they did with the full fonts.
const ICONS: &[(&str, &[u8], f32)] = &[
    (
        "icons-noto",
        include_bytes!("../assets/fonts/icons-noto.ttf"),
        0.81,
    ),
    (
        "icons-ui",
        include_bytes!("../assets/fonts/icons-ui.ttf"),
        0.90,
    ),
];

/// (file name, index in a .ttc collection)
type Candidate = (&'static str, u32);

#[cfg(windows)]
mod list {
    use super::Candidate;
    /// The first one found is used.
    pub const TEXT: &[Candidate] = &[("segoeui.ttf", 0), ("tahoma.ttf", 0), ("arial.ttf", 0)];
    pub const MONO: &[Candidate] = &[("consola.ttf", 0), ("lucon.ttf", 0), ("cour.ttf", 0)];
    /// All that exist are used, in order, for characters the text font lacks: symbols, emoji
    /// (black and white; egui can't draw colour glyphs), Chinese, Japanese, Korean.
    pub const FALLBACK: &[Candidate] = &[
        ("seguisym.ttf", 0),
        ("seguiemj.ttf", 0),
        ("msyh.ttc", 0),
        ("YuGothM.ttc", 0),
        ("malgun.ttf", 0),
        ("Nirmala.ttf", 0),
    ];
}

/// Linux is only the development build; these are the usual distribution fonts.
#[cfg(not(windows))]
mod list {
    use super::Candidate;
    pub const TEXT: &[Candidate] = &[
        ("truetype/dejavu/DejaVuSans.ttf", 0),
        ("TTF/DejaVuSans.ttf", 0),
        ("truetype/liberation/LiberationSans-Regular.ttf", 0),
    ];
    pub const MONO: &[Candidate] = &[
        ("truetype/dejavu/DejaVuSansMono.ttf", 0),
        ("TTF/DejaVuSansMono.ttf", 0),
        ("truetype/liberation/LiberationMono-Regular.ttf", 0),
    ];
    pub const FALLBACK: &[Candidate] = &[
        ("truetype/noto/NotoSansSymbols2-Regular.ttf", 0),
        ("opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ];
}

fn font_dir() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        root.join("Fonts")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/share/fonts")
    }
}

/// The whole file as a slice that lives for the rest of the program.
#[cfg(windows)]
fn map(path: &Path) -> Option<&'static [u8]> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, GetFileSizeEx, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let file = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut size = 0i64;
        let mapping = if GetFileSizeEx(file, &mut size) != 0 && size > 0 {
            CreateFileMappingW(
                file,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        } else {
            std::ptr::null_mut()
        };
        CloseHandle(file);
        if mapping.is_null() {
            return None;
        }
        // The view keeps the mapping alive after its handle is closed. It's never unmapped:
        // egui holds on to fonts until the program exits.
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(mapping);
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(
            view.Value as *const u8,
            size as usize,
        ))
    }
}

#[cfg(not(windows))]
fn map(path: &Path) -> Option<&'static [u8]> {
    std::fs::read(path)
        .ok()
        .map(|b| &*Box::leak(b.into_boxed_slice()))
}

fn load(dir: &Path, (name, index): Candidate) -> Option<FontData> {
    let bytes = map(&dir.join(name))?;
    // Reject files that aren't fonts (or a collection without that index) before egui sees them.
    let face = &bytes.get(..4)?;
    let known = [b"\0\x01\0\0", b"OTTO", b"true", b"ttcf"];
    if !known.iter().any(|m| m == face) {
        return None;
    }
    let mut data = FontData::from_static(bytes);
    data.index = index;
    Some(data)
}

/// Font definitions for the UI. Fails only when the PC has none of the text fonts at all.
pub fn definitions() -> Result<FontDefinitions, String> {
    let dir = font_dir();
    let mut defs = FontDefinitions::empty();
    let add = |defs: &mut FontDefinitions, key: &str, data: FontData| {
        defs.font_data.insert(key.to_string(), Arc::new(data));
        key.to_string()
    };

    // Icons first: the subsets hold nothing but icon glyphs, so they never replace text, and
    // icons look the same whatever fonts the PC has.
    let icons: Vec<String> = ICONS
        .iter()
        .map(|(key, bytes, scale)| {
            let data = FontData::from_static(bytes).tweak(FontTweak {
                scale: *scale,
                ..Default::default()
            });
            add(&mut defs, key, data)
        })
        .collect();

    let text = list::TEXT
        .iter()
        .find_map(|c| load(&dir, *c).map(|d| (c.0, d)))
        .ok_or_else(|| format!("no usable font found in {}", dir.display()))?;
    let text = add(&mut defs, text.0, text.1);
    let mono = list::MONO
        .iter()
        .find_map(|c| load(&dir, *c).map(|d| (c.0, d)))
        .map(|(name, d)| add(&mut defs, name, d));
    let fallback: Vec<String> = list::FALLBACK
        .iter()
        .filter_map(|c| load(&dir, *c).map(|d| add(&mut defs, c.0, d)))
        .collect();

    let proportional = icons
        .iter()
        .chain([&text])
        .chain(&fallback)
        .cloned()
        .collect();
    // Monospace falls back to the text font, then the same fallbacks.
    let monospace = icons
        .iter()
        .chain(mono.as_ref())
        .chain([&text])
        .chain(&fallback)
        .cloned()
        .collect();
    defs.families.insert(FontFamily::Proportional, proportional);
    defs.families.insert(FontFamily::Monospace, monospace);
    Ok(defs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every icon in the UI must be in the embedded subsets; otherwise it would depend on
    /// the PC's fonts. Rerun tools/subset-icons.py after adding one.
    #[test]
    fn icon_subsets_cover_the_ui() {
        let faces: Vec<skrifa::FontRef> = ICONS
            .iter()
            .map(|(_, b, _)| skrifa::FontRef::new(b).unwrap())
            .collect();
        use skrifa::MetadataProvider;
        let covered = |c: char| faces.iter().any(|f| f.charmap().map(c).is_some());
        let mut missing = Vec::new();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    missing.extend(text.chars().filter(|&c| c >= '\u{2190}' && !covered(c)));
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "not in the icon fonts: {missing:?}");
    }

    #[test]
    fn finds_system_fonts() {
        let defs = definitions().unwrap();
        assert!(defs.families[&FontFamily::Proportional].len() >= 3);
    }
}
