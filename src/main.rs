#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accounts;
mod config;
mod fabric;
mod instance;
mod java;
mod launch;
mod modrinth;
mod mods;
mod mojang;
mod net;
mod paths;
mod ui;
mod util;

use anyhow::{Context, Result};

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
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
            eprintln!("{e:#}");
            rfd::MessageDialog::new()
                .set_title(paths::APP_NAME)
                .set_description(format!("Could not launch \"{name}\":\n\n{e:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
        return;
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(paths::APP_NAME)
            .with_inner_size([1000.0, 650.0])
            .with_min_inner_size([700.0, 420.0]),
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

/// `--launch <instance> [--account <name>]`: prepare and start the game without opening the window.
async fn launch_headless(name: &str, account_name: Option<&str>) -> Result<()> {
    let inst =
        instance::Instance::find(name).with_context(|| format!("no instance named \"{name}\""))?;
    let cfg = config::Config::load();
    let mut store = accounts::AccountStore::load();
    let mut account = match account_name {
        Some(n) => store
            .accounts
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(n))
            .cloned()
            .with_context(|| format!("no account named \"{n}\""))?,
        None => store
            .selected()
            .cloned()
            .context("no account; add one in the launcher first")?,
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
    launch::spawn_detached(prepared, &inst.launch_log(&account.name))
}
