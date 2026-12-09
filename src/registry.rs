//! Reading the Windows registry: Java installs and the Bedrock package are recorded there.

use windows_sys::Win32::System::Registry::{
    HKEY, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// Opens `path` below `root` for reading; `view` picks the 32- or 64-bit view (0 for the default).
pub fn open(root: HKEY, path: &str, view: u32) -> Option<Key> {
    let mut key: HKEY = std::ptr::null_mut();
    let path = wide(path);
    let ok = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ | view, &mut key) } == 0;
    ok.then_some(Key(key))
}

impl Key {
    pub fn open_child(&self, name: &str) -> Option<Key> {
        open(self.0, name, 0)
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != 0 {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }

    pub fn string_value(&self, value: &str) -> Option<String> {
        let name = wide(value);
        let mut buf = [0u16; 1024];
        let mut size = std::mem::size_of_val(&buf) as u32;
        let status = unsafe {
            RegGetValueW(
                self.0,
                std::ptr::null(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 {
            return None;
        }
        let chars = (size as usize / 2).saturating_sub(1); // size includes the trailing NUL
        Some(String::from_utf16_lossy(&buf[..chars]))
    }
}
