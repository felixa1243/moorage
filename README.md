# Moorage

A small native app to manage the Docker containers on your own computer. Written in Rust with GPUI.
No telemetry, and no network connections of its own: it talks to Docker over local sockets and pipes only.

| | Docker engines it finds | Start and stop the engine |
|---|---|---|
| macOS 12+ | [Colima](https://github.com/abiosoft/colima) profiles; Docker Desktop and OrbStack while they run | Colima only |
| Linux | the system `dockerd`, rootless Docker, Docker Desktop | yes, through systemd |
| Windows 10 2004+ and 11 | Docker Engine inside each WSL 2 distro; Docker Desktop while it runs | WSL distros only |

**How far each one is tested**

- **macOS**: used on one Intel Mac with macOS 26. The Apple Silicon half was never run.
- **Linux**: tested only in a container, including the window. Never run on a real desktop, or with a real systemd or
  password prompt.
- **Windows**: **never run at all.** The code was only compiled, on another OS. Expect problems, and please go through
  the [checklist](#windows-checklist).

## Features

- Start, stop and restart the Docker engine, where the table above says so.
- List, search, start, stop, restart, pause and remove containers. Open published ports in the browser.
- Live logs with text or regex filter, timestamps, follow, clear and copy.
- Inspect environment variables, mounts, networks, command and labels.
- Group containers by Compose project; start or stop a whole project.
- Open a container shell in a terminal.
- See images, volumes and disk usage; prune stopped containers, dangling images, unused volumes and the build cache.
- Say which host port is taken when a container cannot start.

## Install

Take the file for your system from the repository's Releases page, or [build it](#build-from-source). To check a
download, compare its SHA-256 with the line in `SHA256SUMS`. Nothing is signed by a known publisher, so macOS and
Windows warn the first time.

### macOS

You need Colima with the `docker` command (`brew install colima docker`), Docker Desktop or OrbStack.

1. Open `Moorage-<version>-universal.dmg` and drag `Moorage` onto `Applications`.
2. Open it. macOS blocks it the first time, because it is not notarized:
   - macOS 15 and later: System Settings → Privacy & Security → **Open Anyway**.
   - macOS 12 to 14: right-click the app → Open.
   - Any version, in a terminal: `xattr -dr com.apple.quarantine /Applications/Moorage.app`

The first container shell makes macOS ask whether Moorage may control Terminal or iTerm2. If you refused, allow it in
System Settings → Privacy & Security → Automation. A new version can make macOS ask again.

### Linux

For 64-bit Intel/AMD, Ubuntu 22.04, Debian 12 or newer. You need
[Docker Engine](https://docs.docker.com/engine/install/) or Docker Desktop.

```sh
sudo apt install ./moorage_<version>_amd64.deb
```

Then open Moorage from the applications menu, or run `moorage`.

On another distribution, unpack `moorage_<version>_amd64.tar.gz` and run `usr/bin/moorage` in it. It needs glibc 2.35 or
newer, libxcb, libxkbcommon (with its X11 part), the Wayland client and EGL libraries, and an OpenGL or Vulkan driver.

If Moorage says that your user is not allowed to use Docker, run this, then log out and in again. Members of the
`docker` group effectively have root rights.

```sh
sudo usermod -aG docker $USER
```

### Windows

You need WSL 2 with a distro (`wsl --install`), and Docker Engine **inside that distro**. Docker Desktop is not needed,
but works too.

1. Open the distro's terminal and install Docker Engine there, as in Docker's guide for
   [Ubuntu](https://docs.docker.com/engine/install/ubuntu/) or [Debian](https://docs.docker.com/engine/install/debian/).
2. Still there, run `sudo usermod -aG docker $USER`. Then run `wsl --shutdown` in PowerShell, which stops **all**
   running distros.
3. Run `Moorage-<version>-windows-setup.exe`; it needs no administrator. Or unpack `Moorage-<version>-windows.zip` and
   open `moorage.exe`. If SmartScreen warns: More info → Run anyway.
4. Pick the distro in Moorage and press Start.

If you also use Docker Desktop, do not enable its WSL integration for a distro that has its own Docker Engine. Moorage
then shows that distro as stopped, because its Docker socket leads to Docker Desktop.

**Start Docker from Moorage if containers must keep running after you quit it.** WSL shuts down a distro that looks
idle, even with containers in it. Moorage keeps a distro awake only when Moorage itself started Docker there. If Docker
was started another way, for example by systemd, the containers stop soon after you quit Moorage and close the distro's
terminals. To hand it over to Moorage, press Restart there; that restarts Docker and interrupts its containers.

## Build from source

You need [Rust](https://rustup.rs) 1.95 or later. The packages land in `dist/`.

**macOS**: Xcode or its command line tools. The Metal Toolchain is not needed.

```sh
rustup target add x86_64-apple-darwin aarch64-apple-darwin
./scripts/dmg.sh
```

**Linux** (Debian or Ubuntu). A package works on the release it was built on and newer ones.

```sh
sudo apt install build-essential dpkg-dev pkg-config libfontconfig-dev libfreetype-dev \
    libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
./scripts/package-linux.sh
```

**Windows**: the Visual Studio C++ Build Tools with a Windows SDK. The setup `.exe` also needs
[Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 or newer; without it you get only the `.zip`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

**While developing**, on any of them:

```sh
cargo run -p moorage                  # a debug build
cargo test --workspace                # does not touch your Docker
cargo test -p infrastructure --test live -- --ignored   # read-only, needs a running engine
```

`MOORAGE_TRACE=1` prints the time from `main` to the first frame on stderr.

## Publish a release

Set `version` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and commit both. Then push a tag with the
same version:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

GitHub Actions (`.github/workflows/release.yml`) tests and builds on all three systems, then publishes a release with the
`.dmg`, `.deb`, `.tar.gz`, setup `.exe`, `.zip` and `SHA256SUMS`. If the tag and the version differ, or if any system
fails, nothing is published. The workflow itself has not run yet.

## Known limits

All systems:

- After a port clash, Docker (seen on 29.5.2) can start the same container later with no published port and no error.
  Moorage shows a message; recreate the container to get the port back.
- A prune that takes longer than 120 seconds shows a timeout error, while Docker may still be deleting. Press Refresh
  later to see the result.
- Starting a Compose project starts all its containers at once, ignoring `depends_on`.

macOS:

- `COLIMA_HOME` or `XDG_CONFIG_HOME` set only in a shell profile is not seen when the app is opened from Finder.
  Workaround: `launchctl setenv COLIMA_HOME /your/path`, then reopen the app.
- A host port held by a macOS process may not be reported as a conflict, and the `localhost` link would then open that
  other process.
- iTerm2 and Ghostty are untested. Ghostty must be 1.2 or later.

Linux:

- Without systemd, Moorage only connects; it cannot start or stop Docker.
- Stopping the system engine may ask for the password twice.
- The window can stay blank on X11 with an old software Vulkan driver (seen with Mesa 22.3 on Debian 12, without a
  GPU). Workaround: `VK_ICD_FILENAMES=/none moorage`.

Windows:

- 64-bit Intel/AMD only. WSL 1 distros are not listed, and rootless Docker inside a distro is not reached.
- While Moorage is open, a running distro does not shut down when idle, even with Docker stopped.

## Test checklists

### Linux checklist

Use a real desktop, best with containers you can afford to stop.

1. Install the `.deb`. Moorage appears in the applications menu with its icon, and its window can be moved, resized and
   closed.
2. As a user outside the `docker` group: the message about `usermod` appears. Dismiss it and press Refresh: it comes
   back.
3. As a user in the group: your containers are listed. Start, stop and restart one, and open its log.
4. Press Stop for the engine: the password prompt appears, and `systemctl is-active docker.service docker.socket` says
   `inactive` twice. Wait 30 s: still inactive. Press Start: the containers come back.
5. With a log open, run `sudo systemctl stop docker.socket docker.service` in a terminal: Docker stays stopped.
6. Open a container shell in each terminal you have installed.
7. System page: sizes load.
8. If you have them: rootless Docker and Docker Desktop are listed and work.

### Windows checklist

1. In the source folder, run `cargo test --workspace`, then the packaging command above.
2. Start `moorage.exe` from Explorer: no console window appears, now or later.
3. Every WSL 2 distro is listed. With Docker Desktop open, `docker-desktop` is too, with Start and Stop disabled.
4. Run `wsl --shutdown`, open Moorage, wait 30 s: `wsl -l -v` still says Stopped.
5. Press Start for a distro with Docker Engine: its containers appear. Close all WSL terminals, wait 2 min: they still
   run.
6. Quit Moorage, wait 2 min: the containers still run. Open it again, press Stop, quit: after about 1 min `wsl -l -v`
   says Stopped.
7. Press Start for a distro without Docker: the message says to install Docker Engine.
8. Open and close a log 10 times: the number of `wsl.exe` in Task Manager goes back down.
9. While connected, run `wsl --terminate <distro>`: Moorage does not start it again.
10. Open a container shell, in a WSL distro and in Docker Desktop.
11. System page: sizes load.

## Measurements

**Measured before the change to Moorage and not repeated since**: the macOS-only version 0.1.0, release build, on a
MacBook Pro 16" 2019 (Intel Core i9, macOS 26.7.3) with Colima stopped. Memory with containers listed and logs open was
not measured, and nothing was measured on Linux or Windows.

| Measure | Target | Measured | Result |
|---|---|---|---|
| Binary, x86_64 | < 20 MB | 13.4 MB | met |
| Binary, arm64 | < 20 MB | 12.8 MB | met |
| Binary, universal (what the DMG ships) | < 20 MB | 26.2 MB | **missed** |
| Idle memory, `footprint` | < 40 MB | 35 to 46 MB (42 to 46 MB when opened like from Finder) | **missed** |
| Idle memory, RSS | < 40 MB | 53 to 56 MB | **missed** |
| First frame, after the first launch | < 300 ms | 431 to 558 ms | **missed** |
| First frame, first launch of a new build | < 300 ms | 1,510 ms | **missed** |
