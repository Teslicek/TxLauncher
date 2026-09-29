//! Native "open file" pickers and error boxes. Windows uses the system common dialogs directly;
//! Linux asks zenity or kdialog, which desktop environments ship.

use std::path::PathBuf;

/// File type filter, e.g. `("Mod", &["jar"])`.
pub type Filter<'a> = (&'a str, &'a [&'a str]);

pub fn pick_file(title: &str, filter: Option<Filter>) -> Option<PathBuf> {
    imp::pick(title, filter, false).into_iter().next()
}

pub fn pick_files(title: &str, filter: Option<Filter>) -> Vec<PathBuf> {
    imp::pick(title, filter, true)
}

pub fn error_box(title: &str, text: &str) {
    imp::error_box(title, text);
}

#[cfg(windows)]
mod imp {
    use super::Filter;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn pick(title: &str, filter: Option<Filter>, multiple: bool) -> Vec<PathBuf> {
        // Filter string: pairs of "label\0pattern\0", ended by an extra \0.
        let mut filter_text = String::new();
        if let Some((name, exts)) = filter {
            let pattern = exts
                .iter()
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(";");
            filter_text.push_str(&format!("{name} ({pattern})\0{pattern}\0"));
        }
        filter_text.push_str("All files (*.*)\0*.*\0\0");
        let filter_w: Vec<u16> = filter_text.encode_utf16().collect();
        let title_w = wide(title);
        let mut buf = vec![0u16; 64 * 1024];

        let mut flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if multiple {
            flags |= OFN_ALLOWMULTISELECT;
        }
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            // Owned by the launcher window so the dialog stays on top of it.
            hwndOwner: unsafe { GetActiveWindow() },
            lpstrFilter: filter_w.as_ptr(),
            nFilterIndex: 1,
            lpstrFile: buf.as_mut_ptr(),
            nMaxFile: buf.len() as u32,
            lpstrTitle: title_w.as_ptr(),
            Flags: flags,
            ..Default::default()
        };
        if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
            return Vec::new(); // cancelled (or the buffer was too small for the selection)
        }
        // One file: "C:\dir\file\0\0". Several: "C:\dir\0a.jar\0b.jar\0\0".
        let parts: Vec<PathBuf> = buf
            .split(|&c| c == 0)
            .take_while(|p| !p.is_empty())
            .map(|p| PathBuf::from(OsString::from_wide(p)))
            .collect();
        match parts.as_slice() {
            [] => Vec::new(),
            [single] => vec![single.clone()],
            [dir, names @ ..] => names.iter().map(|n| dir.join(n)).collect(),
        }
    }

    pub fn error_box(title: &str, text: &str) {
        let (title, text) = (wide(title), wide(text));
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Filter;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    fn run(cmd: &mut Command) -> Option<String> {
        let out = cmd
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then(|| {
            String::from_utf8_lossy(&out.stdout)
                .trim_end_matches('\n')
                .to_string()
        })
    }

    pub fn pick(title: &str, filter: Option<Filter>, multiple: bool) -> Vec<PathBuf> {
        let mut zenity = Command::new("zenity");
        zenity.args(["--file-selection", "--title", title, "--separator", "\n"]);
        if multiple {
            zenity.arg("--multiple");
        }
        if let Some((name, exts)) = filter {
            let patterns = exts
                .iter()
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(" ");
            zenity.arg(format!("--file-filter={name} | {patterns}"));
        }
        let output = run(&mut zenity).or_else(|| {
            let mut kdialog = Command::new("kdialog");
            kdialog.args(["--title", title, "--getopenfilename", "."]);
            if let Some((name, exts)) = filter {
                let patterns = exts
                    .iter()
                    .map(|e| format!("*.{e}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                kdialog.arg(format!("{patterns}|{name}"));
            }
            if multiple {
                kdialog.args(["--multiple", "--separate-output"]);
            }
            run(&mut kdialog)
        });
        output
            .map(|o| {
                o.lines()
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn error_box(title: &str, text: &str) {
        let shown = run(Command::new("zenity").args(["--error", "--title", title, "--text", text]))
            .is_some()
            || run(Command::new("kdialog").args(["--title", title, "--error", text])).is_some();
        if !shown {
            eprintln!("{title}: {text}");
        }
    }
}
