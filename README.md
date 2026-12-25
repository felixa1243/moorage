# Tiny Colima Manager

A small native macOS app (executable `colimabar`) to manage [Colima](https://github.com/abiosoft/colima) and its Docker
containers. Written in Rust with GPUI. No telemetry; it talks to Docker only over the Colima profile's Unix socket.

## Features

- Find Colima profiles; start, stop and restart the virtual machine.
- List, search, start, stop, restart, pause and remove containers. Open published ports in the browser.
- Live logs with text or regex filter, timestamps, follow, clear and copy.
- Inspect environment variables, mounts, networks, command and labels.
- Group containers by Compose project; start or stop a whole project.
- Open a container shell in Terminal, iTerm2 or Ghostty.
- See images, volumes and disk usage; prune stopped containers, dangling images, unused volumes and the build cache.
- Say which host port is taken when a container cannot start.

## Install

Needs macOS 12 or later, Intel or Apple Silicon, with `colima` and `docker` installed by Homebrew or MacPorts.

1. Open `TinyColimaManager-<version>-universal.dmg` and drag `Tiny Colima Manager` onto `Applications`.
   The DMG's `Read Me First.txt` repeats the steps below.
2. Open it. The app is ad-hoc signed and **not notarized**, so a downloaded copy is blocked the first time:
   - macOS 15 and later: try to open it once, then go to System Settings → Privacy & Security → **Open Anyway**.
     Right-click → Open no longer works there.
   - macOS 12 to 14: right-click the app → Open.
   - Any version, in a terminal: `xattr -dr com.apple.quarantine "/Applications/Tiny Colima Manager.app"`

The first container shell makes macOS ask whether the app may control Terminal or iTerm2. If you refused, allow it in
System Settings → Privacy & Security → Automation. A new build can make macOS ask again, because the ad-hoc signature
changes.

## Build

Needs Rust 1.101 or later and Xcode or its command line tools. The Metal Toolchain is not needed.

```sh
cargo run -p colimabar                # run a debug build
cargo test --workspace                # tests; none touch a real Colima
cargo test -p infrastructure --test live -- --ignored   # read-only, needs the default profile running

rustup target add x86_64-apple-darwin aarch64-apple-darwin
./scripts/bundle.sh                   # target/release/Tiny Colima Manager.app, universal
./scripts/dmg.sh                      # the same, plus a verified DMG in dist/
```

`COLIMABAR_TRACE=1` prints the time from `main` to the first presented frame on stderr.

## Measurements

Version 0.1.0, release build, on a MacBook Pro 16" 2019 (Intel Core i9, macOS 26.7.3) with Colima **stopped**.
Memory with containers listed and logs open was not measured.

| Measure | PRD target | Measured | Result |
|---|---|---|---|
| Binary, x86_64 | < 20 MB | 13.4 MB | met |
| Binary, arm64 | < 20 MB | 12.8 MB | met |
| Binary, universal (what the DMG ships) | < 20 MB | 26.2 MB | **missed** |
| Idle memory, `footprint` | < 40 MB | 35 to 46 MB (42 to 46 MB when opened like from Finder) | **missed** |
| Idle memory, RSS | < 40 MB | 53 to 56 MB | **missed** |
| First frame, after the first launch | < 300 ms | 431 to 558 ms | **missed** |
| First frame, first launch of a new build | < 300 ms | 1,510 ms | **missed** |

The universal binary holds both architectures; a Mac runs one of them. The DMG is 13.3 MB.

## Known limits

- After a port clash, Docker (seen on 29.5.2) can start the same container later with no published port and no error. The app shows a message; recreate the container to get the port back.

- `COLIMA_HOME` or `XDG_CONFIG_HOME` set only in a shell profile is not seen when the app is opened from Finder.
  Workaround: `launchctl setenv COLIMA_HOME /your/path` (or `XDG_CONFIG_HOME`), then reopen the app.
- A host port held by a macOS process may not be reported as a conflict, and the `localhost` link would then open
  that other process.
- The Apple Silicon half is built and signed, but was never run on such a Mac.
- Never run on a macOS older than 26, nor against a real running Docker, including opening a shell in Terminal.
- iTerm2 and Ghostty are untested. Ghostty must be 1.2 or later.
- A prune that takes longer than 120 seconds shows a timeout error, while Docker may still be deleting. Press Refresh
  later to see the result.
