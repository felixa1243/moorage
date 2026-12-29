<p align="center">
  <img src="assets/icon.svg" width="112" alt="">
</p>

<h1 align="center">Moorage</h1>

<p align="center">
  <b>Your local Docker, in one small native window.</b><br>
  For macOS, Linux and Windows. Free and open source.
</p>

<p align="center">
  <a href="https://github.com/felixa1243/moorage/releases"><b>Download</b></a> ·
  <a href="#install">Install</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

---

Stop switching between terminal tabs for `docker ps`, `docker logs -f` and `colima status`. Moorage shows your
containers, their logs and their ports in one place, and lets you act on them with one click.

- **Native and light.** Written in Rust with [GPUI](https://www.gpui.rs). No Electron, no web view. Downloads are
  under 14 MB.
- **Private.** No telemetry, no account, and no network connections of its own: it talks to Docker over local sockets
  and pipes only.
- **Uses the Docker you already have.** Colima, Docker Desktop, OrbStack, `dockerd` on Linux, or Docker Engine inside
  WSL 2.

## What you can do

**Containers**
- List and search; start, stop, restart, pause and remove.
- Group by Compose project, and start or stop a whole project. Services start after what they `depend_on`.
- Click a published port to open it in the browser. Moorage tells you when a port is already taken.
- Open a shell in your own terminal.
- Rebuild a Compose service: a new image and a new container, with the build shown in Moorage.
- Right-click a container, or use its ⋯ button, for its actions.

**Logs and details**
- Follow logs live, filter by text or regex, show timestamps, copy.
- Inspect environment variables, mounts, networks, command and labels.

**Disk space**
- See what images, containers, volumes and the build cache take.
- Prune stopped containers, dangling images, unused volumes and the build cache, after you confirm.

**The engine itself**
- Start, stop and restart it, without remembering the command.

| | Docker engines it finds | Start and stop the engine |
|---|---|---|
| macOS 12+ | [Colima](https://github.com/abiosoft/colima) profiles; Docker Desktop and OrbStack while they run | Colima only |
| Linux | the system `dockerd`, rootless Docker, Docker Desktop | yes, through systemd |
| Windows 10 2004+ and 11 | Docker Engine inside each WSL 2 distro; Docker Desktop while it runs | WSL distros only |

## Install

Take the file for your system from the [Releases page](https://github.com/felixa1243/moorage/releases). To check a
download, compare its SHA-256 with the line in `SHA256SUMS`. Moorage is not signed by a known publisher, so macOS and
Windows warn you the first time.

### macOS

You need Colima with the `docker` command (`brew install colima docker`), Docker Desktop or OrbStack.

1. Open `Moorage-<version>-universal.dmg` and drag `Moorage` onto `Applications`.
2. Open it. macOS blocks it the first time, because it is not notarized:
   - macOS 15 and later: System Settings → Privacy & Security → **Open Anyway**.
   - macOS 12 to 14: right-click the app → Open.
   - Any version, in a terminal: `xattr -dr com.apple.quarantine /Applications/Moorage.app`

The first container shell makes macOS ask whether Moorage may control Terminal or iTerm2. If you refused, allow it in
System Settings → Privacy & Security → Automation.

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
idle, even with containers in it. Moorage keeps a distro awake only when Moorage itself started Docker there. To hand a
running Docker over to Moorage, press Restart there; that interrupts its containers.

Shell and Rebuild use the `docker` command; Rebuild also needs its Compose plugin.

## Status

Moorage is young. It has been used on an Intel Mac with macOS 26. On Linux it has only run in a container, and it has
**not yet been tried on a real Windows machine or an Apple Silicon Mac**. If you try it there,
[tell us how it went](https://github.com/felixa1243/moorage/issues). See also the
[known limits](CONTRIBUTING.md#known-limits).

## Contribute

Bug reports, test results and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), and please
follow the [code of conduct](CODE_OF_CONDUCT.md).

## Licence

Copyright © 2026 felixa1243.

Moorage is free software under the [GNU General Public License v3.0 or later](LICENSE). It comes with no warranty.
