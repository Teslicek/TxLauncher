//! Minecraft: Bedrock Edition from the Microsoft Store: whether it's installed, starting it, and
//! the worlds and packs in %APPDATA%\Minecraft Bedrock, with .mcworld, .mcpack and .mcaddon
//! files unpacked into them.

use anyhow::{Context, Result, bail};
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::json::{self, FromJson, Value};
use crate::mods::{ICON_SIZE, Icon};
use crate::nbt::{self, Tag};
use crate::packs::{Entry, LevelInfo};
use crate::zipread::Zip;

/// The release game's Store package; its package family is `{PACKAGE}_{PUBLISHER}`.
const PACKAGE: &str = "Microsoft.MinecraftUWP";
const PUBLISHER: &str = "8wekyb3d8bbwe";

/// Every GDK release and preview with Microsoft's download links, kept up to date from the Xbox
/// servers by the MinecraftBedrockArchiver project.
const VERSIONS_URL: &str = "https://raw.githubusercontent.com/MinecraftBedrockArchiver/GdkLinks/master/urls.min.json";

/// Largest pack or world read into memory from an .mcaddon.
const NESTED_LIMIT: u64 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Worlds,
    ResourcePacks,
    BehaviorPacks,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Worlds, Kind::ResourcePacks, Kind::BehaviorPacks];

    fn folder(self) -> &'static str {
        match self {
            Kind::Worlds => "minecraftWorlds",
            Kind::ResourcePacks => "resource_packs",
            Kind::BehaviorPacks => "behavior_packs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Worlds => "Worlds",
            Kind::ResourcePacks => "Resource packs",
            Kind::BehaviorPacks => "Behavior packs",
        }
    }
}

/// The installed game's package version ("1.26.6301.0"); None when it isn't installed.
pub fn installed_version() -> Option<String> {
    installed().map(|(version, _)| version)
}

/// The installed game's package version and folder.
#[cfg(windows)]
fn installed() -> Option<(String, PathBuf)> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    let packages = crate::registry::open(
        HKEY_CURRENT_USER,
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",
        0,
    )?;
    let (version, full_name) = packages
        .subkeys()
        .into_iter()
        .filter_map(|name| package_version(&name).map(|v| (v, name)))
        .max_by(|a, b| crate::util::natural_cmp(&a.0, &b.0))?;
    let folder = packages.open_child(&full_name)?.string_value("PackageRootFolder")?;
    Some((version, PathBuf::from(folder)))
}

#[cfg(not(windows))]
fn installed() -> Option<(String, PathBuf)> {
    None
}

/// The version in a package's full name, `Microsoft.MinecraftUWP_1.26.6301.0_x64__8wekyb3d8bbwe`
/// (download links spell the name in capitals).
fn package_version(full_name: &str) -> Option<String> {
    let (name, rest) = full_name.split_at_checked(PACKAGE.len())?;
    if !name.eq_ignore_ascii_case(PACKAGE) {
        return None;
    }
    let (version, rest) = rest.strip_prefix('_')?.split_once('_')?;
    rest.ends_with(&format!("__{PUBLISHER}")).then(|| version.to_string())
}

/// The version as the game shows it: package 1.26.6301.0 is 1.26.63.1.
pub fn display_version(package: &str) -> String {
    let parts: Vec<&str> = package.split('.').collect();
    match (parts.as_slice(), parts.get(2).and_then(|b| b.parse::<u32>().ok())) {
        ([major, minor, _, "0"], Some(build)) => format!("{major}.{minor}.{}.{}", build / 100, build % 100),
        _ => package.to_string(),
    }
}

/// Whether package version `a` is newer than `b`.
pub fn is_newer(a: &str, b: &str) -> bool {
    crate::util::natural_cmp(a, b).is_gt()
}

struct VersionList {
    release: std::collections::HashMap<String, Vec<String>>,
}

impl FromJson for VersionList {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { release: value.object()?.field("release")? })
    }
}

/// The newest release's package version, read from the file names of its download links. Network.
pub fn latest_release() -> Result<String> {
    let list: VersionList = crate::net::get_json(VERSIONS_URL)?;
    list.release
        .values()
        .filter_map(|links| link_version(links.first()?))
        .max_by(|a, b| crate::util::natural_cmp(a, b))
        .context("the version list has no release of Minecraft for Windows")
}

/// `.../MICROSOFT.MINECRAFTUWP_1.26.6301.0_x64__8wekyb3d8bbwe.msixvc` is 1.26.6301.0.
fn link_version(link: &str) -> Option<String> {
    package_version(link.rsplit('/').next()?.strip_suffix(".msixvc")?)
}

/// Starts the game inside its package, skipping the bootstrapper. Its Start menu entry runs
/// GameLaunchHelper.exe first, which takes about 2 seconds checking for updates before it starts
/// Minecraft.Windows.exe; the Store still updates the game in the background.
pub fn launch() -> Result<()> {
    let (_, folder) = installed().context("Minecraft Bedrock isn't installed")?;
    activator::run_in_package(&format!("{PACKAGE}_{PUBLISHER}!Game"), &folder.join("Minecraft.Windows.exe"))
}

/// Windows' desktop app activator (TwinUI.dll), as PowerShell's Invoke-CommandInDesktopPackage
/// uses it: starts an exe inside an installed package, as one of the package's own processes.
#[cfg(windows)]
mod activator {
    use anyhow::{Result, bail};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE};
    use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows_sys::core::{GUID, HRESULT, PCWSTR};

    const CLSID_DESKTOP_APPX_ACTIVATOR: GUID = GUID::from_u128(0x168eb462_775f_42ae_9111_d714b2306c2e);
    const IID_DESKTOP_APPX_ACTIVATOR: GUID = GUID::from_u128(0x72e3a5b0_8fea_485c_9f8b_822b16dba17f);
    /// DAXAO_NONPACKAGED_EXE | DAXAO_CHECK_FOR_APPINSTALLER_UPDATES | DAXAO_CENTENNIAL_PROCESS: what
    /// Invoke-CommandInDesktopPackage passes.
    const OPTIONS: u32 = 2 | 16 | 32;

    /// IDesktopAppXActivator's methods, in vtable order after IUnknown.
    #[repr(C)]
    struct Vtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut Activator) -> u32,
        activate: usize,
        activate_with_options: unsafe extern "system" fn(*mut Activator, PCWSTR, PCWSTR, PCWSTR, u32, u32, *mut HANDLE) -> HRESULT,
    }

    #[repr(C)]
    struct Activator {
        vtbl: *const Vtbl,
    }

    fn check(hr: HRESULT, what: &str) -> Result<()> {
        if hr < 0 {
            bail!("{what} failed (HRESULT {:#010x})", hr as u32);
        }
        Ok(())
    }

    pub fn run_in_package(app_id: &str, exe: &Path) -> Result<()> {
        let app_id: Vec<u16> = app_id.encode_utf16().chain(Some(0)).collect();
        let exe: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        // COM on this thread for the call; a thread already set up for COM works as it is.
        let init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
        if init != RPC_E_CHANGED_MODE {
            check(init, "starting COM")?;
        }
        let result = (|| unsafe {
            let mut activator: *mut Activator = std::ptr::null_mut();
            check(
                CoCreateInstance(
                    &CLSID_DESKTOP_APPX_ACTIVATOR,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_DESKTOP_APPX_ACTIVATOR,
                    (&raw mut activator).cast::<*mut c_void>(),
                ),
                "creating Windows' app activator",
            )?;
            let mut process: HANDLE = std::ptr::null_mut();
            let vtbl = &*(*activator).vtbl;
            let hr = (vtbl.activate_with_options)(activator, app_id.as_ptr(), exe.as_ptr(), std::ptr::null(), OPTIONS, 0, &mut process);
            (vtbl.release)(activator);
            check(hr, "starting the game in its package")?;
            if !process.is_null() {
                CloseHandle(process);
            }
            Ok(())
        })();
        if init >= 0 {
            unsafe { CoUninitialize() };
        }
        result
    }
}

#[cfg(not(windows))]
mod activator {
    pub fn run_in_package(_app_id: &str, _exe: &std::path::Path) -> anyhow::Result<()> {
        anyhow::bail!("Minecraft Bedrock runs only on Windows")
    }
}

/// Whether a file is one of Bedrock's own: these always go to Bedrock, whatever page they land on.
pub fn is_bedrock_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| ["mcworld", "mcpack", "mcaddon"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Every world or pack of `kind`, from every player's folder and Shared. Blocking.
pub fn list(kind: Kind) -> Result<Vec<Entry>> {
    list_in(&users_dir()?, kind)
}

/// Where new items of `kind` go.
pub fn target(kind: Kind) -> Result<PathBuf> {
    target_in(&users_dir()?, kind)
}

/// Unpacks a .mcworld, .mcpack or .mcaddon (or a .zip of a world or pack) into the game's
/// folders. Returns what was added.
pub fn import(file: &Path) -> Result<Vec<(Kind, String)>> {
    import_in(&users_dir()?, file)
}

/// %APPDATA%\Minecraft Bedrock\Users: a folder per Xbox player who played on this PC, and Shared.
fn users_dir() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA").context("the APPDATA environment variable isn't set")?;
    Ok(PathBuf::from(appdata).join("Minecraft Bedrock").join("Users"))
}

fn com_mojang(user: &Path) -> PathBuf {
    user.join("games").join("com.mojang")
}

/// The players' folders and Shared; none before the game first ran.
fn user_dirs(users: &Path) -> Result<Vec<PathBuf>> {
    let rd = match std::fs::read_dir(users) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", users.display())),
    };
    let mut dirs = Vec::new();
    for e in rd {
        let path = e.with_context(|| format!("reading {}", users.display()))?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn list_in(users: &Path, kind: Kind) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for user in user_dirs(users)? {
        let dir = com_mojang(&user).join(kind.folder());
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
        };
        for e in rd {
            let path = e.with_context(|| format!("reading {}", dir.display()))?.path();
            if !path.is_dir() {
                continue;
            }
            match kind {
                Kind::Worlds => out.extend(world(&path)),
                _ => out.push(pack(&path)),
            }
        }
    }
    match kind {
        Kind::Worlds => out.sort_by(|a, b| b.last_played.cmp(&a.last_played)),
        _ => out.sort_by(|a, b| crate::util::natural_cmp(&a.name, &b.name)),
    }
    Ok(out)
}

/// Packs go into Shared, which every player sees; worlds into the folder of the player who
/// played last.
fn target_in(users: &Path, kind: Kind) -> Result<PathBuf> {
    if kind != Kind::Worlds {
        return Ok(com_mojang(&users.join("Shared")).join(kind.folder()));
    }
    let players: Vec<PathBuf> = user_dirs(users)?
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != "Shared"))
        .collect();
    let last = players
        .iter()
        .max_by_key(|p| options_saved(p))
        .context("Bedrock has no player folder yet. Start Bedrock once and sign in, then add the world again.")?;
    Ok(com_mojang(last).join(kind.folder()))
}

/// When the player's options were last written: the game saves them as it closes.
fn options_saved(player: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(com_mojang(player).join("minecraftpe").join("options.txt"))
        .and_then(|m| m.modified())
        .ok()
}

fn world(path: &Path) -> Option<Entry> {
    let level = path.join("level.dat");
    let bytes = std::fs::read(&level).ok()?;
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let info = level_info(&bytes).unwrap_or_default();
    let name = std::fs::read_to_string(path.join("levelname.txt"))
        .ok()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or(info.name.filter(|n| !n.trim().is_empty()))
        .map_or_else(|| file_name.clone(), |n| crate::packs::strip_formatting(&n));
    let modified = std::fs::metadata(&level)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    Some(Entry {
        path: path.to_path_buf(),
        name,
        file_name,
        enabled: true,
        description: String::new(),
        // The game's world_icon.jpeg; the launcher reads no JPEG.
        icon: None,
        last_played: info.last_played.or(modified),
        mode: mode(info.game_type, info.hardcore),
    })
}

/// LevelName, LastPlayed (seconds, turned into milliseconds), GameType and IsHardcore from a
/// Bedrock level.dat: an 8-byte header (format version, length) and little-endian NBT.
fn level_info(bytes: &[u8]) -> Option<LevelInfo> {
    let root = nbt::read_le(bytes.get(8..)?).ok()?;
    let mut info = LevelInfo::default();
    for (name, tag) in &root {
        match (name.as_str(), tag) {
            ("LevelName", Tag::String(s)) => info.name = Some(s.clone()),
            ("LastPlayed", Tag::Long(v)) => info.last_played = v.checked_mul(1000),
            ("GameType", Tag::Int(v)) => info.game_type = Some(*v),
            ("IsHardcore", Tag::Byte(v)) => info.hardcore = *v != 0,
            _ => {}
        }
    }
    Some(info)
}

fn mode(game_type: Option<i32>, hardcore: bool) -> String {
    let mode = match game_type {
        Some(0) => "Survival",
        Some(1) => "Creative",
        Some(2) => "Adventure",
        Some(6) => "Spectator",
        _ => "",
    };
    match hardcore {
        true => format!("{mode} (Hardcore)").trim().to_string(),
        false => mode.to_string(),
    }
}

struct Manifest {
    header: Header,
    modules: Vec<Module>,
}

impl FromJson for Manifest {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            header: o.field("header")?,
            modules: o.or_default("modules")?,
        })
    }
}

struct Header {
    name: String,
    description: String,
    uuid: String,
}

impl FromJson for Header {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            name: o.field("name")?,
            description: o.or_default("description")?,
            uuid: o.field("uuid")?,
        })
    }
}

struct Module {
    /// "type" in the file: resources, data, script...
    kind: String,
}

impl FromJson for Module {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { kind: value.object()?.field("type")? })
    }
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Result<Manifest> {
        let text = String::from_utf8_lossy(bytes);
        json::from_str(text.trim_start_matches('\u{feff}')).context("manifest.json isn't valid")
    }

    /// Resource packs have a "resources" module; behavior packs "data" or "script" modules.
    fn kind(&self) -> Result<Kind> {
        let types: Vec<&str> = self.modules.iter().map(|m| m.kind.as_str()).collect();
        if types.contains(&"resources") {
            return Ok(Kind::ResourcePacks);
        }
        if types.iter().any(|t| ["data", "script", "javascript", "client_data"].contains(t)) {
            return Ok(Kind::BehaviorPacks);
        }
        bail!(
            "\"{}\" is a {} pack; the launcher adds worlds, resource packs and behavior packs",
            self.header.name,
            match types.as_slice() {
                [] => "module-less".to_string(),
                _ => types.join(" / "),
            }
        )
    }
}

/// A pack's name or description: often a key ("pack.name") looked up in texts/en_US.lang.
fn translate(text: &str, lang: Option<&str>) -> String {
    let value = lang.and_then(|lang| {
        lang.lines().find_map(|line| {
            let line = line.split("\t#").next()?;
            let (key, value) = line.split_once('=')?;
            (key.trim_start_matches('\u{feff}').trim() == text).then(|| value.trim().to_string())
        })
    });
    crate::packs::strip_formatting(&value.unwrap_or_else(|| text.to_string()))
}

fn pack(path: &Path) -> Entry {
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let manifest = std::fs::read(path.join("manifest.json")).map_err(anyhow::Error::from).and_then(|b| Manifest::parse(&b));
    let lang = std::fs::read(path.join("texts").join("en_US.lang")).ok();
    let lang = lang.as_deref().map(String::from_utf8_lossy);
    let (name, description) = match &manifest {
        Ok(m) => (translate(&m.header.name, lang.as_deref()), translate(&m.header.description, lang.as_deref())),
        Err(e) => (file_name.clone(), format!("{e:#}")),
    };
    let icon = std::fs::read(path.join("pack_icon.png"))
        .ok()
        .and_then(|b| Icon::decode(&b, ICON_SIZE))
        .map(Arc::new);
    Entry {
        path: path.to_path_buf(),
        file_name,
        name,
        enabled: true,
        description,
        icon,
        last_played: None,
        mode: String::new(),
    }
}

fn import_in(users: &Path, file: &Path) -> Result<Vec<(Kind, String)>> {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .context("the file has no name")?;
    import_zip(users, &mut Zip::open(file)?, &stem, true)
}

/// `outer` is the dropped file itself: only it may hold more archives (an .mcaddon of .mcpack
/// and .mcworld files).
fn import_zip<R: Read + Seek>(users: &Path, zip: &mut Zip<R>, stem: &str, outer: bool) -> Result<Vec<(Kind, String)>> {
    let mut added = Vec::new();
    let nested: Vec<(usize, String)> = match outer {
        true => zip
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_dir() && is_bedrock_file(Path::new(&e.name)))
            .map(|(i, e)| (i, e.name.clone()))
            .collect(),
        false => Vec::new(),
    };
    for (i, name) in nested {
        let mut bytes = Vec::new();
        zip.extract(i, &mut bytes, NESTED_LIMIT)?;
        let inner_stem = Path::new(&name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .with_context(|| format!("{name} has no name"))?;
        let mut inner = Zip::new(Cursor::new(bytes)).with_context(|| format!("{name} isn't a valid archive"))?;
        added.extend(import_zip(users, &mut inner, &inner_stem, false).with_context(|| name.clone())?);
    }
    for (prefix, is_world) in roots(zip) {
        added.push(match is_world {
            true => (Kind::Worlds, add_world(users, zip, &prefix, stem)?),
            false => add_pack(users, zip, &prefix)?,
        });
    }
    if added.is_empty() {
        bail!("there's no world or pack in it");
    }
    Ok(added)
}

/// The folders in an archive that hold a world (level.dat) or a pack (manifest.json), as zip
/// prefixes ("" for the archive's top). Packs inside a world (its behavior_packs) are the world's.
fn roots<R>(zip: &Zip<R>) -> Vec<(String, bool)> {
    let mut found: Vec<(String, bool)> = zip
        .entries
        .iter()
        .filter_map(|e| {
            let (prefix, file) = match e.name.rsplit_once('/') {
                Some((dir, file)) => (format!("{dir}/"), file),
                None => (String::new(), e.name.as_str()),
            };
            match file {
                "level.dat" => Some((prefix, true)),
                "manifest.json" => Some((prefix, false)),
                _ => None,
            }
        })
        .collect();
    // Outermost first, and a world before a pack in the same folder (a world template has both).
    found.sort_by_key(|(prefix, is_world)| (prefix.len(), !is_world));
    let mut roots: Vec<(String, bool)> = Vec::new();
    for (prefix, is_world) in found {
        if !roots.iter().any(|(r, _)| prefix.starts_with(r.as_str())) {
            roots.push((prefix, is_world));
        }
    }
    roots
}

/// Unpacks the folder at `prefix` into `dest`, which must not exist yet; nothing is left behind
/// when it fails.
fn unpack<R: Read + Seek>(zip: &mut Zip<R>, prefix: &str, dest: &Path) -> Result<()> {
    if let Err(e) = zip.extract_dir(prefix, dest) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e.context(format!("unpacking into {}", dest.display())));
    }
    Ok(())
}

fn add_world<R: Read + Seek>(users: &Path, zip: &mut Zip<R>, prefix: &str, stem: &str) -> Result<String> {
    let name = zip
        .read(&format!("{prefix}levelname.txt"), 1 << 20)?
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| stem.to_string());
    let dir = target_in(users, Kind::Worlds)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    unpack(zip, prefix, &crate::packs::unique(&dir, &crate::util::sanitize_name(&name)))?;
    Ok(name)
}

/// A pack already there with the same uuid is replaced: the game can't tell two copies apart.
fn add_pack<R: Read + Seek>(users: &Path, zip: &mut Zip<R>, prefix: &str) -> Result<(Kind, String)> {
    let manifest = zip
        .read(&format!("{prefix}manifest.json"), 1 << 20)?
        .context("manifest.json is missing")?;
    let manifest = Manifest::parse(&manifest)?;
    let kind = manifest.kind()?;
    let lang = zip.read(&format!("{prefix}texts/en_US.lang"), 1 << 20)?;
    let lang = lang.as_deref().map(String::from_utf8_lossy);
    let name = translate(&manifest.header.name, lang.as_deref());
    let dir = target_in(users, kind)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let old = same_pack(&dir, &manifest.header.uuid)?;
    let dest = match &old {
        Some(old) => old.clone(),
        None => crate::packs::unique(&dir, &crate::util::sanitize_name(&name)),
    };
    let folder = dest.file_name().context("pack folder has no name")?.to_string_lossy().into_owned();
    let part = dir.join(format!(".{folder}.part"));
    if part.exists() {
        std::fs::remove_dir_all(&part).with_context(|| format!("removing {}", part.display()))?;
    }
    unpack(zip, prefix, &part)?;
    if let Some(old) = &old
        && let Err(e) = std::fs::remove_dir_all(old)
    {
        let _ = std::fs::remove_dir_all(&part);
        return Err(e).with_context(|| format!("replacing {} (is the game using it?)", old.display()));
    }
    std::fs::rename(&part, &dest).with_context(|| format!("moving the pack to {}", dest.display()))?;
    Ok((kind, name))
}

/// The pack folder in `dir` whose manifest has this uuid.
fn same_pack(dir: &Path, uuid: &str) -> Result<Option<PathBuf>> {
    for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = e.with_context(|| format!("reading {}", dir.display()))?.path();
        let Ok(bytes) = std::fs::read(path.join("manifest.json")) else {
            continue;
        };
        if Manifest::parse(&bytes).is_ok_and(|m| m.header.uuid.eq_ignore_ascii_case(uuid)) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zipread::stored_zip;

    #[test]
    fn package_versions() {
        assert_eq!(
            package_version("Microsoft.MinecraftUWP_1.26.6301.0_x64__8wekyb3d8bbwe").as_deref(),
            Some("1.26.6301.0")
        );
        assert_eq!(package_version("Microsoft.MinecraftWindowsBeta_1.26.70.0_x64__8wekyb3d8bbwe"), None);
        assert_eq!(package_version("Microsoft.MinecraftUWP_1.0.0.0_x64__someoneelse"), None);
    }

    /// Links and versions as they appear in the GdkLinks list.
    #[test]
    fn versions_from_links() {
        let link = "http://assets1.xboxlive.com/1/7d219e7c/7792d9ce/1.21.12004.0.0ed99274/MICROSOFT.MINECRAFTUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
        assert_eq!(link_version(link).as_deref(), Some("1.21.12004.0"));
        let preview = "http://assets1.xboxlive.com/9/f7e7600e/98bd2335/1.26.7023.0.821075aa/Microsoft.MinecraftWindowsBeta_1.26.7023.0_x64__8wekyb3d8bbwe.msixvc";
        assert_eq!(link_version(preview), None);
        assert_eq!(display_version("1.21.12004.0"), "1.21.120.4");
        assert_eq!(display_version("1.26.6301.0"), "1.26.63.1");
        assert_eq!(display_version("1.26.7023.0"), "1.26.70.23");
        assert!(is_newer("1.26.7001.0", "1.26.6301.0"));
        assert!(is_newer("1.27.101.0", "1.26.6301.0"));
        assert!(!is_newer("1.26.6301.0", "1.26.6301.0"));
    }

    #[test]
    fn translates_pack_names() {
        let lang = "\u{feff}pack.name=§aCool Pack\t#comment\npack.description=Makes things cool";
        assert_eq!(translate("pack.name", Some(lang)), "Cool Pack");
        assert_eq!(translate("pack.description", Some(lang)), "Makes things cool");
        assert_eq!(translate("Plain Name", Some(lang)), "Plain Name");
        assert_eq!(translate("pack.name", None), "pack.name");
    }

    fn manifest(name: &str, uuid: &str, module: &str) -> Vec<u8> {
        format!(r#"{{"format_version":2,"header":{{"name":"{name}","description":"d","uuid":"{uuid}","version":[1,0,0]}},"modules":[{{"type":"{module}","uuid":"m","version":[1,0,0]}}]}}"#).into_bytes()
    }

    /// level.dat as Bedrock writes it: version and length, then little-endian NBT.
    fn level_dat(name: &str, last_played: i64, game_type: i32) -> Vec<u8> {
        let mut n = vec![10, 0, 0];
        n.extend([8, 9, 0]);
        n.extend(b"LevelName");
        n.extend((name.len() as u16).to_le_bytes());
        n.extend(name.as_bytes());
        n.extend([4, 10, 0]);
        n.extend(b"LastPlayed");
        n.extend(last_played.to_le_bytes());
        n.extend([3, 8, 0]);
        n.extend(b"GameType");
        n.extend(game_type.to_le_bytes());
        n.push(0);
        let mut out = 10i32.to_le_bytes().to_vec();
        out.extend((n.len() as i32).to_le_bytes());
        out.extend(n);
        out
    }

    #[test]
    fn imports_lists_and_replaces() {
        let root = std::env::temp_dir().join(format!("tx-bedrock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let users = root.join("Users");
        let incoming = root.join("in");
        std::fs::create_dir_all(&incoming).unwrap();
        for (player, age) in [("111", 0), ("222", 1)] {
            let options = com_mojang(&users.join(player)).join("minecraftpe");
            std::fs::create_dir_all(&options).unwrap();
            std::fs::write(options.join("options.txt"), b"x").unwrap();
            if age == 1 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                std::fs::write(options.join("options.txt"), b"y").unwrap();
            }
        }

        // A world before any player folder exists has nowhere to go.
        let level = level_dat("Survival Island", 1_700_000_000, 0);
        let world_bp = manifest("World BP", "w", "data");
        let mcworld = stored_zip(&[
            ("level.dat", &level),
            ("levelname.txt", b"Survival Island\n"),
            ("behavior_packs/bp/manifest.json", &world_bp),
        ]);
        assert!(import_in(&root.join("nobody"), &write(&incoming, "w.mcworld", &mcworld)).is_err());

        let rp = manifest("pack.name", "rp-uuid", "resources");
        let mcpack = stored_zip(&[("Cool/manifest.json", &rp), ("Cool/texts/en_US.lang", b"pack.name=Cool Pack")]);
        let bp = manifest("Mobs", "bp-uuid", "data");
        let addon = stored_zip(&[
            ("cool.mcpack", &mcpack),
            ("world.mcworld", &mcworld),
            ("Mobs BP/manifest.json", &bp),
        ]);
        let mut added = import_in(&users, &write(&incoming, "stuff.mcaddon", &addon)).unwrap();
        added.sort_by_key(|(k, _)| format!("{k:?}"));
        assert_eq!(
            added,
            vec![
                (Kind::BehaviorPacks, "Mobs".to_string()),
                (Kind::ResourcePacks, "Cool Pack".to_string()),
                (Kind::Worlds, "Survival Island".to_string()),
            ]
        );
        // The world goes to the player who played last, with its own packs inside it.
        let world_dir = com_mojang(&users.join("222")).join("minecraftWorlds").join("Survival Island");
        assert!(world_dir.join("behavior_packs/bp/manifest.json").is_file());
        assert!(com_mojang(&users.join("Shared")).join("resource_packs/Cool Pack/manifest.json").is_file());

        let worlds = list_in(&users, Kind::Worlds).unwrap();
        assert_eq!(worlds.len(), 1);
        assert_eq!(worlds[0].name, "Survival Island");
        assert_eq!(worlds[0].mode, "Survival");
        assert_eq!(worlds[0].last_played, Some(1_700_000_000_000));
        let packs = list_in(&users, Kind::ResourcePacks).unwrap();
        assert_eq!((packs[0].name.as_str(), packs[0].description.as_str()), ("Cool Pack", "d"));

        // The same pack again replaces the old copy; the same world again gets a second folder.
        import_in(&users, &write(&incoming, "again.mcpack", &mcpack)).unwrap();
        assert_eq!(list_in(&users, Kind::ResourcePacks).unwrap().len(), 1);
        import_in(&users, &write(&incoming, "again.mcworld", &mcworld)).unwrap();
        assert_eq!(list_in(&users, Kind::Worlds).unwrap().len(), 2);

        let skin = stored_zip(&[("manifest.json", &manifest("Skins", "s", "skin_pack"))]);
        let err = import_in(&users, &write(&incoming, "skins.mcpack", &skin)).unwrap_err();
        assert!(format!("{err:#}").contains("skin_pack"), "{err:#}");
        let empty = stored_zip(&[("readme.txt", b"x")]);
        assert!(import_in(&users, &write(&incoming, "empty.mcpack", &empty)).is_err());
        // A folder name that climbs out is only a zip prefix: the pack lands in its own folder.
        let escape = stored_zip(&[(r"..\..\out/manifest.json", &bp), (r"..\..\out/x.txt", b"x")]);
        import_in(&users, &write(&incoming, "escape.mcpack", &escape)).unwrap();
        assert!(!root.join("out").exists() && !users.join("out").exists());
        assert!(com_mojang(&users.join("Shared")).join("behavior_packs/Mobs/x.txt").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Starts the real game (close it first) and times it until its process runs, checking the
    /// bootstrapper is skipped: `cargo test --release launches_bedrock -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn launches_bedrock() {
        let running = |image: &str| {
            let out = std::process::Command::new("tasklist")
                .args(["/NH", "/FI", &format!("IMAGENAME eq {image}")])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains(image)
        };
        assert!(!running("Minecraft.Windows.exe"), "close Minecraft Bedrock first");
        let start = std::time::Instant::now();
        launch().unwrap();
        println!("launch() returned after {:?}", start.elapsed());
        while !running("Minecraft.Windows.exe") {
            assert!(start.elapsed().as_secs() < 30, "the game didn't start");
        }
        println!("Minecraft.Windows.exe running after {:?}", start.elapsed());
        assert!(!running("GameLaunchHelper.exe"), "the bootstrapper ran");
    }

    /// Lists this PC's Bedrock worlds and packs: `cargo test --release real_bedrock -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_bedrock() {
        println!("installed: {:?}", installed_version());
        println!("latest release: {:?}", latest_release().map(|v| display_version(&v)));
        for kind in Kind::ALL {
            for e in list(kind).unwrap() {
                println!("{kind:?}: {} | {} | {:?} | {}", e.name, e.mode, e.last_played, e.path.display());
            }
        }
    }
}
