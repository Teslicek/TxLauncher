//! Checks for everything a user can type, and plain-language explanations of Java/game failures.
//! The UI shows these next to the fields; `launch::prepare` runs them again before starting.

use std::path::PathBuf;

/// Splits an argument string like a shell would: whitespace separates, quotes group.
pub fn split_args(s: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                in_token = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_token {
                    args.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_token = true;
            }
        }
    }
    if let Some(q) = quote {
        return Err(format!("A {q} quote is never closed."));
    }
    if in_token {
        args.push(cur);
    }
    Ok(args)
}

/// JVM options that take their value as the next argument.
const TWO_PART: &[&str] = &[
    "--add-opens",
    "--add-exports",
    "--add-modules",
    "--add-reads",
    "--patch-module",
    "--limit-modules",
    "--enable-native-access",
];

/// Validates extra JVM arguments and returns them split.
pub fn jvm_args(s: &str) -> Result<Vec<String>, String> {
    let args = split_args(s)?;
    let mut expect_value = false;
    for a in &args {
        if expect_value {
            expect_value = false;
            continue;
        }
        let lower = a.to_ascii_lowercase();
        if !a.starts_with('-') {
            return Err(format!(
                "\"{a}\" is not a JVM option. Options start with - (for example -XX:+UseG1GC)."
            ));
        }
        if lower.starts_with("-xmx") || lower.starts_with("-xms") {
            return Err(format!(
                "Remove \"{a}\" and set memory with the memory fields instead."
            ));
        }
        if matches!(
            lower.as_str(),
            "-cp" | "-classpath" | "--class-path" | "-jar"
        ) {
            return Err(format!(
                "\"{a}\" is set by the launcher and can't be used here."
            ));
        }
        if a == "-" || a == "--" || a.starts_with("-D=") {
            return Err(format!("\"{a}\" is not a complete option."));
        }
        if TWO_PART.contains(&a.as_str()) {
            expect_value = true;
        }
    }
    if expect_value {
        return Err(format!(
            "\"{}\" needs a value after it.",
            args.last().unwrap()
        ));
    }
    Ok(args)
}

/// Physical RAM of this PC in MiB.
pub fn total_memory_mb() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return Some(status.ullTotalPhys / (1024 * 1024));
        }
        None
    }
    #[cfg(not(windows))]
    {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = meminfo
            .lines()
            .find(|l| l.starts_with("MemTotal:"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        Some(kb / 1024)
    }
}

pub const MIN_MEMORY_MB: u32 = 256;
pub const MIN_MAX_MEMORY_MB: u32 = 512;

/// Checks a min/max memory pair. `Ok(Some(..))` is a warning that doesn't block launching.
pub fn memory(min: u32, max: u32, total_mb: Option<u64>) -> Result<Option<String>, String> {
    if min < MIN_MEMORY_MB {
        return Err(format!(
            "Minimum memory must be at least {MIN_MEMORY_MB} MiB."
        ));
    }
    if max < MIN_MAX_MEMORY_MB {
        return Err(format!(
            "Maximum memory must be at least {MIN_MAX_MEMORY_MB} MiB; Minecraft won't start with less."
        ));
    }
    if min > max {
        return Err(format!(
            "Minimum memory ({min} MiB) is higher than maximum ({max} MiB)."
        ));
    }
    if let Some(total) = total_mb {
        if max as u64 > total {
            return Err(format!(
                "Maximum memory is {max} MiB but this PC only has {total} MiB of RAM."
            ));
        }
        if max as u64 > total.saturating_sub(1024) {
            return Ok(Some(format!(
                "{max} MiB leaves less than 1 GiB for Windows and other programs ({total} MiB total); the PC may slow down."
            )));
        }
    }
    Ok(None)
}

/// Splits `host`, `host:port` or `[ipv6]:port` into host and port text (port may be empty).
pub fn split_server(s: &str) -> (&str, &str) {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let (h, after) = rest.split_once(']').unwrap_or((rest, ""));
        return (h, after.strip_prefix(':').unwrap_or(""));
    }
    match s.matches(':').count() {
        1 => s.split_once(':').unwrap(),
        _ => (s, ""),
    }
}

/// Checks `host`, `host:port` or `[ipv6]:port`.
pub fn server_address(s: &str) -> Result<(), String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(());
    }
    if s.contains(char::is_whitespace) {
        return Err("The server address can't contain spaces.".into());
    }
    if s.starts_with('[') && !s.contains(']') {
        return Err("The IPv6 address is missing its closing ].".into());
    }
    let (host, port) = split_server(s);
    if host.is_empty() {
        return Err("The server address has no host name.".into());
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._:".contains(c))
    {
        return Err(format!("\"{host}\" isn't a valid host name."));
    }
    let has_port = if s.starts_with('[') {
        s.contains("]:")
    } else {
        s.matches(':').count() == 1
    };
    if has_port {
        match port.parse::<u32>() {
            Ok(n) if (1..=65535).contains(&n) => {}
            _ => return Err(format!("\"{port}\" isn't a valid port (1-65535).")),
        }
    }
    Ok(())
}

/// Azure client IDs are GUIDs: 8-4-4-4-12 hex digits.
pub fn client_id(s: &str) -> Result<(), String> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    let ok = parts.len() == 5
        && parts
            .iter()
            .zip(lens)
            .all(|(p, l)| p.len() == l && p.chars().all(|c| c.is_ascii_hexdigit()));
    if ok {
        Ok(())
    } else {
        Err("A client ID looks like 00000000-0000-0000-0000-000000000000.".into())
    }
}

pub fn instance_name(s: &str) -> Result<(), String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("The name can't be empty.".into());
    }
    if s.chars().count() > 64 {
        return Err("The name can be at most 64 characters.".into());
    }
    Ok(())
}

/// Explains why the game stopped, from its last output lines. None when nothing is recognised.
pub fn diagnose(lines: &[String]) -> Option<String> {
    let find = |needle: &str| lines.iter().find(|l| l.contains(needle));
    if let Some(l) = find("Unrecognized option:") {
        let opt = l.split("Unrecognized option:").nth(1).unwrap_or("").trim();
        return Some(format!(
            "Java doesn't recognise the JVM argument \"{opt}\". Fix the JVM arguments in the instance or global settings."
        ));
    }
    if let Some(l) = find("Unrecognized VM option") {
        let opt = l.split('\'').nth(1).unwrap_or("").to_string();
        return Some(format!(
            "Java doesn't recognise the -XX option \"{opt}\". Fix the JVM arguments in the instance or global settings."
        ));
    }
    if find("Invalid maximum heap size").is_some() || find("Invalid initial heap size").is_some() {
        return Some(
            "Java rejected the memory setting. Check the minimum and maximum memory.".into(),
        );
    }
    if find("Initial heap size set to a larger value than the maximum heap size").is_some() {
        return Some("Minimum memory is higher than maximum memory.".into());
    }
    if find("Could not reserve enough space").is_some()
        || find("insufficient memory for the Java Runtime").is_some()
    {
        return Some(
            "Java couldn't get the memory it was given. Lower the maximum memory, close other programs, or use a 64-bit Java.".into(),
        );
    }
    if find("UnsupportedClassVersionError").is_some()
        || find("compiled by a more recent version of the Java Runtime").is_some()
    {
        return Some("This Java is too old for this Minecraft version. Set Java to Automatic in the instance settings.".into());
    }
    if find("Could not find or load main class").is_some()
        || find("ClassNotFoundException: net.minecraft").is_some()
    {
        return Some(
            "Game files are missing or damaged. Use \"Repair and Launch\" on the Version page."
                .into(),
        );
    }
    if let Some(l) = find("Incompatible mods found") {
        return Some(format!(
            "Fabric found incompatible mods: {}. See the log for details.",
            l.trim()
        ));
    }
    if find("net.fabricmc.loader.impl.FormattedException").is_some()
        || find("Mod resolution failed").is_some()
    {
        return Some("Fabric couldn't load the mods (missing dependency or wrong version). See the log for details.".into());
    }
    if let Some(p) = crash_report(lines) {
        return Some(format!("The game crashed. Crash report: {}", p.display()));
    }
    if find("Error: Could not create the Java Virtual Machine").is_some() {
        return Some(
            "Java refused to start with these settings. Check the JVM arguments and memory.".into(),
        );
    }
    None
}

/// Path of the crash report Minecraft printed, if any.
pub fn crash_report(lines: &[String]) -> Option<PathBuf> {
    lines.iter().rev().find_map(|l| {
        let (_, rest) = l.split_once("Crash report saved to:")?;
        let path = rest.trim().trim_start_matches("#@!@#").trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting() {
        assert_eq!(split_args("  -a  -b ").unwrap(), ["-a", "-b"]);
        assert_eq!(
            split_args(r#"-Dx="a b" '-Dy=c d'"#).unwrap(),
            ["-Dx=a b", "-Dy=c d"]
        );
        assert!(split_args("-Dx=\"open").is_err());
        assert_eq!(split_args("").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn jvm() {
        assert!(jvm_args("-XX:+UseG1GC -Dfoo=bar").is_ok());
        assert!(jvm_args("--add-opens java.base/java.lang=ALL-UNNAMED").is_ok());
        assert!(jvm_args("--add-opens").is_err());
        assert!(jvm_args("UseG1GC").is_err());
        assert!(jvm_args("-Xmx8G").is_err());
        assert!(jvm_args("-cp foo.jar").is_err());
        assert!(jvm_args("-XX:+UseG1GC -").is_err());
        assert!(jvm_args("\"-Dunterminated").is_err());
    }

    #[test]
    fn mem() {
        assert!(memory(512, 4096, Some(16384)).unwrap().is_none());
        assert!(memory(4096, 2048, None).is_err());
        assert!(memory(512, 256, None).is_err());
        assert!(memory(100, 1024, None).is_err());
        assert!(memory(512, 20000, Some(16384)).is_err());
        assert!(memory(512, 16000, Some(16384)).unwrap().is_some());
    }

    #[test]
    fn servers() {
        for ok in [
            "",
            "mc.example.com",
            "play.example.net:25566",
            "127.0.0.1:25565",
            "[::1]:25565",
            "localhost",
        ] {
            assert!(server_address(ok).is_ok(), "{ok}");
        }
        for bad in [
            "a b",
            "host:0",
            "host:70000",
            "host:abc",
            ":25565",
            "[::1",
            "bad/host",
        ] {
            assert!(server_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn server_split() {
        assert_eq!(split_server("a.b:25570"), ("a.b", "25570"));
        assert_eq!(split_server("a.b"), ("a.b", ""));
        assert_eq!(split_server("[::1]:25565"), ("::1", "25565"));
        assert_eq!(split_server("[::1]"), ("::1", ""));
    }

    #[test]
    fn ids_and_names() {
        assert!(client_id("c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb").is_ok());
        assert!(client_id("not-a-guid").is_err());
        assert!(instance_name("  ").is_err());
        assert!(instance_name(&"x".repeat(65)).is_err());
        assert!(instance_name("Survival").is_ok());
    }

    #[test]
    fn diagnosis() {
        let l = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(
            diagnose(&l(&[
                "Unrecognized option: -XX+Foo",
                "Error: Could not create the Java Virtual Machine."
            ]))
            .unwrap()
            .contains("-XX+Foo")
        );
        assert!(
            diagnose(&l(&["Invalid maximum heap size: -Xmx99Q"]))
                .unwrap()
                .contains("memory")
        );
        assert!(
            diagnose(&l(&[
                "java.lang.UnsupportedClassVersionError: net/minecraft/client/main/Main"
            ]))
            .unwrap()
            .contains("too old")
        );
        let crash = l(&[
            "#@!@# Game crashed! Crash report saved to: #@!@# C:\\mc\\crash-reports\\crash-1.txt",
        ]);
        assert_eq!(
            crash_report(&crash).unwrap(),
            PathBuf::from("C:\\mc\\crash-reports\\crash-1.txt")
        );
        assert!(diagnose(&l(&["[main/INFO]: all good"])).is_none());
    }
}
