//! Puts assets/txlauncher.ico into the Windows exe as its icon, so Explorer, the taskbar and
//! Alt+Tab show it. The icon is written as a compiled resource file (.res) here, which the MSVC
//! linker takes directly, so no resource compiler is needed.

use std::path::Path;

/// Resource types and the ids used for them.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// Windows shows the group with the lowest id as the exe's icon.
const GROUP_ID: u16 = 1;

fn main() {
    let ico_path = Path::new("assets/txlauncher.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    let windows = std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc";
    if !windows {
        return;
    }
    if !msvc {
        panic!("the exe icon is only set up for the MSVC toolchain (it passes a .res file to link.exe)");
    }
    // LOAD_LIBRARY_SEARCH_SYSTEM32 for the DLLs the exe imports: Windows otherwise looks for
    // uxtheme.dll, dwmapi.dll, winhttp.dll and bcryptprimitives.dll in the exe's own folder first,
    // and a file planted there (the Downloads folder, a repacked zip) would run inside the launcher.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    let ico = std::fs::read(ico_path).expect("reading assets/txlauncher.ico");
    let res = Path::new(&std::env::var("OUT_DIR").unwrap()).join("icon.res");
    std::fs::write(&res, resource_file(&ico)).expect("writing icon.res");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// A .res file: an empty entry (the format starts with one), each image of the .ico as an icon
/// resource, and the group that lists them.
fn resource_file(ico: &[u8]) -> Vec<u8> {
    assert_eq!(&ico[..4], &[0, 0, 1, 0], "assets/txlauncher.ico isn't an .ico file");
    let count = u16_at(ico, 4) as usize;
    let mut out = Vec::new();
    push_resource(&mut out, 0, 0, &[]);
    let mut group = vec![0, 0, 1, 0];
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for i in 0..count {
        let entry = &ico[6 + 16 * i..6 + 16 * (i + 1)];
        let (len, at) = (u32_at(entry, 8) as usize, u32_at(entry, 12) as usize);
        let id = i as u16 + 1;
        push_resource(&mut out, RT_ICON, id, &ico[at..at + len]);
        // The group entry is the .ico entry with the file offset replaced by the resource id.
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, GROUP_ID, &group);
    out
}

/// One resource: a 32-byte header naming its type and id by number, then the data, padded to
/// four bytes.
fn push_resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    // Memory flags (moveable, discardable; the empty first entry has none), language neutral.
    let flags: u16 = if kind == 0 { 0 } else { 0x1010 };
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
