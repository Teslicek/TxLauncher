#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accounts;
mod config;
mod fabric;
mod icon_art;
mod instance;
mod java;
mod launch;
mod modrinth;
mod mods;
mod mojang;
mod net;
mod paths;
mod shortcut;
mod skin;
mod sysdialog;
mod ui;
mod util;
mod validate;

use anyhow::{Context, Result};

fn main() {
    // Two async workers are plenty: network, disk and hashing run on the blocking pool, which
    // grows on demand and shrinks again after 10 s idle.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--launch") {
        let name = args.get(pos + 1).cloned().unwrap_or_default();
        let account = args
            .iter()
            .position(|a| a == "--account")
            .and_then(|i| args.get(i + 1))
            .cloned();
        if let Err(e) = runtime.block_on(launch_headless(&name, account.as_deref())) {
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

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(paths::APP_NAME)
            .with_inner_size([1000.0, 650.0])
            .with_min_inner_size([700.0, 420.0])
            // Our own icon as raw pixels; without one eframe decodes its default PNG icon.
            .with_icon(std::sync::Arc::new(window_icon())),
        ..Default::default()
    };
    let handle = runtime.handle().clone();
    if let Err(e) = eframe::run_native(
        paths::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, handle)))),
    ) {
        eprintln!("{e}");
    }
}

/// The grass block as the window/taskbar icon.
fn window_icon() -> eframe::egui::IconData {
    let img = icon_art::resize(
        &icon_art::Rgba {
            width: 16,
            height: 16,
            pixels: icon_art::builtin_rgba("grass"),
        },
        64,
    );
    eframe::egui::IconData {
        rgba: img.pixels,
        width: img.width,
        height: img.height,
    }
}

/// `--launch <instance> [--account <name>]`: prepare and start the game without opening the window.
async fn launch_headless(name: &str, account_name: Option<&str>) -> Result<()> {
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
    if account.needs_refresh() {
        account = accounts::refresh(&cfg.msa_client_id, &account).await?;
        let selected = store.selected.clone();
        store.upsert(account.clone());
        store.selected = selected;
        store.save()?;
    }
    let progress = net::Progress::default();
    let log = launch::LogBuffer::default();
    let prepared = launch::prepare(&inst, &account, &cfg, &progress, &log, false).await?;
    let log_path = inst.launch_log(&account.name);
    let mut child = launch::spawn_detached(prepared, &log_path)?;
    // Stay around briefly so an immediate failure (bad JVM argument, wrong Java) is reported
    // instead of the shortcut silently doing nothing.
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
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
