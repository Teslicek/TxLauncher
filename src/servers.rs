//! The instance's multiplayer server list, `.minecraft/servers.dat`, kept as the game writes it:
//! tags the launcher doesn't know about survive an edit.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::sync::Arc;

use crate::mods::{ICON_SIZE, Icon};
use crate::nbt::{self, Compound, Tag};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResourcePacks {
    Prompt,
    Enabled,
    Disabled,
}

impl ResourcePacks {
    pub const ALL: [ResourcePacks; 3] = [Self::Prompt, Self::Enabled, Self::Disabled];

    /// The game's own wording.
    pub fn label(self) -> &'static str {
        match self {
            Self::Prompt => "Prompt",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Server {
    tags: Compound,
    /// The icon the game saved from the server's last ping.
    pub icon: Option<Arc<Icon>>,
}

impl Server {
    pub fn new(name: &str, address: &str) -> Self {
        Self {
            tags: vec![
                ("name".into(), Tag::String(name.into())),
                ("ip".into(), Tag::String(address.into())),
            ],
            icon: None,
        }
    }

    fn from_tags(tags: Compound) -> Self {
        let icon = match nbt::get(&tags, "icon") {
            Some(Tag::String(b64)) => crate::util::base64_decode(b64)
                .and_then(|png| Icon::decode(&png, ICON_SIZE))
                .map(Arc::new),
            _ => None,
        };
        Self { tags, icon }
    }

    fn string(&self, key: &str) -> &str {
        match nbt::get(&self.tags, key) {
            Some(Tag::String(s)) => s,
            _ => "",
        }
    }

    fn set(&mut self, key: &str, value: Option<Tag>) {
        let at = self.tags.iter().position(|(n, _)| n == key);
        match (at, value) {
            (Some(i), Some(v)) => self.tags[i].1 = v,
            (None, Some(v)) => self.tags.push((key.into(), v)),
            (Some(i), None) => drop(self.tags.remove(i)),
            (None, None) => {}
        }
    }

    pub fn name(&self) -> &str {
        self.string("name")
    }

    pub fn set_name(&mut self, name: &str) {
        self.set("name", Some(Tag::String(name.into())));
    }

    pub fn address(&self) -> &str {
        self.string("ip")
    }

    pub fn set_address(&mut self, address: &str) {
        self.set("ip", Some(Tag::String(address.into())));
    }

    /// The game leaves acceptTextures out until the player answers the prompt.
    pub fn resource_packs(&self) -> ResourcePacks {
        match nbt::get(&self.tags, "acceptTextures") {
            Some(Tag::Byte(0)) => ResourcePacks::Disabled,
            Some(Tag::Byte(_)) => ResourcePacks::Enabled,
            _ => ResourcePacks::Prompt,
        }
    }

    pub fn set_resource_packs(&mut self, packs: ResourcePacks) {
        let value = match packs {
            ResourcePacks::Prompt => None,
            ResourcePacks::Enabled => Some(Tag::Byte(1)),
            ResourcePacks::Disabled => Some(Tag::Byte(0)),
        };
        self.set("acceptTextures", value);
    }

    /// Servers the game joined through Quick Play without listing them.
    fn hidden(&self) -> bool {
        matches!(nbt::get(&self.tags, "hidden"), Some(Tag::Byte(b)) if *b != 0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ServerList {
    /// What the game's multiplayer screen lists, in its order.
    pub servers: Vec<Server>,
    /// Quick Play servers, written back after the listed ones like the game does.
    hidden: Vec<Server>,
    /// Anything else in the file besides the list.
    other: Compound,
}

/// Reads servers.dat; a missing file is an empty list.
pub fn load(path: &Path) -> Result<ServerList> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ServerList::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let root = nbt::read(&bytes).with_context(|| format!("{} is damaged", path.display()))?;
    let mut list = ServerList::default();
    for (name, tag) in root {
        match (name.as_str(), tag) {
            ("servers", Tag::List(_, items)) => {
                for item in items {
                    let Tag::Compound(tags) = item else {
                        bail!("{} lists something that isn't a server", path.display());
                    };
                    let server = Server::from_tags(tags);
                    if server.hidden() {
                        list.hidden.push(server);
                    } else {
                        list.servers.push(server);
                    }
                }
            }
            (_, tag) => list.other.push((name, tag)),
        }
    }
    Ok(list)
}

/// Writes servers.dat, keeping the previous file as servers.dat_old like the game does.
pub fn save(path: &Path, list: &ServerList) -> Result<()> {
    let servers = list
        .servers
        .iter()
        .chain(&list.hidden)
        .map(|s| Tag::Compound(s.tags.clone()))
        .collect();
    let mut root = list.other.clone();
    root.insert(0, ("servers".into(), Tag::List(10, servers)));
    if path.exists() {
        std::fs::copy(path, path.with_file_name("servers.dat_old"))
            .with_context(|| format!("backing up {}", path.display()))?;
    }
    crate::util::write_atomic(path, &nbt::write(&root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_unknown_tags() {
        let dir = std::env::temp_dir().join(format!("tx-servers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("servers.dat");
        assert!(load(&path).unwrap().servers.is_empty());

        let listed: Compound = vec![
            ("ip".into(), Tag::String("play.example.net".into())),
            ("name".into(), Tag::String("Example".into())),
            ("acceptTextures".into(), Tag::Byte(0)),
            ("preventsChatReports".into(), Tag::Byte(1)),
        ];
        let hidden: Compound = vec![
            ("ip".into(), Tag::String("quick.example.net".into())),
            ("name".into(), Tag::String("Quick".into())),
            ("hidden".into(), Tag::Byte(1)),
        ];
        let root: Compound = vec![(
            "servers".into(),
            Tag::List(10, vec![Tag::Compound(hidden.clone()), Tag::Compound(listed)]),
        )];
        std::fs::write(&path, nbt::write(&root)).unwrap();

        let mut list = load(&path).unwrap();
        assert_eq!(list.servers.len(), 1);
        assert_eq!(list.servers[0].name(), "Example");
        assert_eq!(list.servers[0].resource_packs(), ResourcePacks::Disabled);
        list.servers[0].set_address("mc.example.net:25570");
        list.servers[0].set_resource_packs(ResourcePacks::Prompt);
        list.servers.push(Server::new("New", "localhost"));
        save(&path, &list).unwrap();
        assert!(dir.join("servers.dat_old").is_file());

        let again = load(&path).unwrap();
        let names: Vec<&str> = again.servers.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["Example", "New"]);
        assert_eq!(again.servers[0].address(), "mc.example.net:25570");
        assert_eq!(again.servers[0].resource_packs(), ResourcePacks::Prompt);
        assert_eq!(
            nbt::get(&again.servers[0].tags, "preventsChatReports"),
            Some(&Tag::Byte(1))
        );
        assert_eq!(again.hidden.len(), 1);
        assert_eq!(again.hidden[0].tags, hidden);

        std::fs::write(&path, b"junk").unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
