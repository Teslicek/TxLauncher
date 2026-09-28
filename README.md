# TxLauncher

A small Minecraft: Java Edition launcher written in Rust with an egui interface. It covers accounts, instances (vanilla and Fabric), Modrinth mods, logs and Java.

## Features

- Accounts: Microsoft login (device code) and offline accounts
- Instances: vanilla or Fabric, collapsible groups, per-instance Java, memory, JVM args, window size and a server to join on launch
- Launch as: run one instance several times at once, each copy with a different account (handy for testing with alts)
- Mods: installed list with enable/disable/delete, Modrinth search with required dependencies, one-click update check
- Logs: live game output coloured by level, filter, and a viewer for older `logs/*.log(.gz)` files
- Java: uses the runtime Mojang lists for each version (downloaded on demand), scans for installed Javas, per-instance override
- `txlauncher.exe --launch "<instance>" [--account "<name>"]` starts an instance without opening the window; the right-click menu can create a desktop shortcut for it

Repeat launches don't touch the network (apart from refreshing an expired Microsoft token): version JSONs are reused from disk and existing files are checked by size. "Repair and play" re-hashes everything.

## Building

```
cargo build --release
```

The exe ends up in `target/release/txlauncher.exe`. Data goes to `%APPDATA%\TxLauncher`, or next to the exe if a `portable.txt` file is there, or to `LAUNCHER_HOME` if that variable is set.

## Microsoft login

Microsoft login needs an Azure app client ID that Mojang has approved for the Minecraft API. Register an app in the Azure portal (personal Microsoft accounts, public client flows enabled), request approval at https://aka.ms/mce-reviewappid, then paste the client ID into Settings. Offline accounts work without it.
