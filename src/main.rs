#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accounts;
mod bedrock;
mod config;
mod fabric;
mod fonts;
mod hash;
mod icon_art;
mod instance;
mod java;
mod json;
mod launch;
mod modrinth;
mod mods;
mod mojang;
mod mrpack;
mod nbt;
mod net;
mod packs;
mod paths;
mod prism;
#[cfg(windows)]
mod registry;
mod servers;
mod shortcut;
mod skin;
mod soft;
mod sysdialog;
mod ui;
mod util;
mod validate;
mod window;
mod zipread;

use anyhow::{Context, Result};

/// DLLs that Windows loads by name from here on come from System32 only, never from the exe's
/// own folder, where a planted one would run inside the launcher. The DLLs the exe imports are
/// covered by the linker flag in build.rs.
#[cfg(windows)]
fn load_system_dlls_only() {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};

    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        let e = std::io::Error::last_os_error();
        sysdialog::error_box(paths::APP_NAME, &format!("Windows refused to limit where DLLs are loaded from:\n\n{e}"));
        std::process::exit(1);
    }
}

fn main() {
    #[cfg(windows)]
    load_system_dlls_only();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--launch") {
        let name = args.get(pos + 1).cloned().unwrap_or_default();
        let account = args
            .iter()
            .position(|a| a == "--account")
            .and_then(|i| args.get(i + 1))
            .cloned();
        if let Err(e) = launch_headless(&name, account.as_deref()) {
            let e = net::describe(&e);
            eprintln!("{e}");
            sysdialog::error_box(
                paths::APP_NAME,
                &format!("Could not launch \"{name}\":\n\n{e}"),
            );
            std::process::exit(1);
        }
        return;
    }

    let options = window::Options {
        title: paths::APP_NAME,
        size: [1000.0, 650.0],
        min_size: [700.0, 420.0],
        placement: config::Config::saved_window(),
        // The grass block as the window/taskbar icon.
        icon: icon_art::resize(
            &icon_art::Rgba {
                width: 16,
                height: 16,
                pixels: icon_art::builtin_rgba("grass"),
            },
            64,
        ),
    };
    if let Err(e) = window::run(options) {
        let e = format!("{e:#}");
        eprintln!("{e}");
        sysdialog::error_box(
            paths::APP_NAME,
            &format!("The launcher window could not open:\n\n{e}"),
        );
        std::process::exit(1);
    }
}

/// `--launch <instance> [--account <name>]`: prepare and start the game without opening the window.
fn launch_headless(name: &str, account_name: Option<&str>) -> Result<()> {
    let inst = instance::Instance::find(name).with_context(|| {
        format!("No instance named \"{name}\". Check the name in the launcher.")
    })?;
    let cfg = config::Config::load();
    let mut store = accounts::AccountStore::load();
    let mut account = match account_name {
        Some(n) => store
            .accounts
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(n))
            .cloned()
            .with_context(|| {
                format!("No account named \"{n}\". Add it in the launcher's Accounts settings.")
            })?,
        None => store
            .selected()
            .cloned()
            .context("No account. Add one in the launcher's Accounts settings first.")?,
    };
    let prism = prism::accounts_file(&cfg);
    store.take_newer_logins(prism.as_deref())?;
    if let Some(newer) = store.accounts.iter().find(|a| a.uuid == account.uuid) {
        account = newer.clone();
    }
    if account.needs_refresh() {
        account = accounts::refresh(&cfg.msa_client_id, &account)?;
        let selected = store.selected.clone();
        store.upsert(account.clone());
        store.selected = selected;
        store.save()?;
        if let Some(prism) = &prism {
            prism::share(prism, std::slice::from_ref(&account))?;
        }
    }
    let progress = net::Progress::default();
    let log_path = inst.launch_log(&account.name);
    // The launcher's own lines first, then the game's output is added to the same file.
    let log = launch::LogBuffer::with_file(&log_path);
    log.launcher(format!(
        "Launching {} ({} {}) as {}",
        inst.cfg.name,
        inst.cfg.game_version,
        inst.cfg.loader.label(),
        account.name
    ));
    let prepared = launch::prepare(&inst, &account, &cfg, &progress, &log, false)?;
    log.launcher(prepared.command_line());
    drop(log);
    let mut child = launch::spawn_detached(prepared, &log_path)?;
    // Stay around briefly so an immediate failure (bad JVM argument, wrong Java) is reported
    // instead of the shortcut silently doing nothing.
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            let text = std::fs::read_to_string(&log_path).unwrap_or_default();
            let lines: Vec<String> = text.lines().map(String::from).collect();
            let reason = validate::diagnose(&lines).unwrap_or_else(|| {
                let last: Vec<&str> = text
                    .lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!(
                    "The game exited with code {}.\n\n{}",
                    status.code().unwrap_or(-1),
                    last.join("\n")
                )
            });
            anyhow::bail!(reason);
        }
    }
    Ok(())
}
