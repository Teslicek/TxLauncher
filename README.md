# TxLauncher

A small Minecraft: Java Edition launcher written in Rust with an egui interface. It covers accounts, instances (vanilla and Fabric), Modrinth mods, logs and Java.

## Features

- Accounts: Microsoft login (device code) and offline accounts
- Instances: vanilla or Fabric, collapsible groups, per-instance Java, memory, JVM args, window size and a server to join on launch
- Launch as: run one instance several times at once, each copy with a different account (handy for testing with alts)
- Mods: installed list with enable/disable/delete, Modrinth search with required dependencies, one-click update check
- Logs: live game output coloured by level, filter, and a viewer for older `logs/*.log(.gz)` files
- Java: uses the runtime Mojang lists for each version (downloaded on demand), scans for installed Javas, per-instance override
- Shortcuts: right-click an instance > Create Shortcut puts a shortcut with the instance's icon on the Desktop and/or in the Start menu, optionally for a specific account. Pin it to the taskbar from the Start menu (right-click > Pin to taskbar). Shortcuts run `txlauncher.exe --launch "<instance>" [--account "<name>"]`, which starts the game without opening the launcher window and shows a message if it fails to start
- Error handling: memory, JVM arguments, the Java override, the join-server address, the Microsoft client ID and names are checked as you type and again before launching. When the game exits early, the launcher reads its output and explains the cause (unknown JVM option, Java too old, not enough memory, missing game files, Fabric mod conflicts, crash report path). Damaged settings files are backed up instead of silently overwritten

The access token is never on the game's command line, so it never ends up in Java crash files (`hs_err_pid*.log`), profiler recordings or the process list. The command line holds a placeholder, the game starts through a small `txlauncher.TokenHandoff` class (source in `java/`, built with `javac --release 8` and packed into `assets/TokenHandoff.jar`), and the launcher sends the token to it through standard input.

Repeat launches don't touch the network (apart from refreshing an expired Microsoft token): version JSONs are reused from disk and existing files are checked by size. "Repair and play" re-hashes everything.

## Download

Get `txlauncher.exe` from [Releases](https://github.com/Teslicek/TxLauncher/releases) and put it in a folder of its own. The launcher is portable: instances, Java, accounts and caches are all kept in the folder the exe is in, so moving or deleting that folder moves or removes everything.

## Building

```
cargo build --release
```

The exe ends up in `target/release/txlauncher.exe`.

## Microsoft login

Microsoft login needs an Azure app client ID that Mojang has approved for the Minecraft API. Register an app in the Azure portal (personal Microsoft accounts, public client flows enabled), request approval at https://aka.ms/mce-reviewappid, then paste the client ID into Settings. Offline accounts work without it.
