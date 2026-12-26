# How to contribute

Bug reports, test results from real machines and pull requests are all welcome. Please follow the
[code of conduct](CODE_OF_CONDUCT.md).

**The most useful thing right now** is to run Moorage on Windows, on a Linux desktop or on an Apple Silicon Mac and
[report what happens](https://github.com/felixa1243/moorage/issues), good or bad. Use the checklists below.

## Report a bug

Open an issue with your system and its version, your Docker engine and its version, what you did, what you expected and
what happened. Remove secrets from logs and environment variables before you paste them.

## Send a change

1. For anything bigger than a small fix, open an issue first, so the work is not wasted.
2. Fork, make a branch, and keep the change to one thing.
3. Add a test for new behaviour.
4. Run these, and make sure they pass:

   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets
   cargo test --workspace
   ```

5. Open a pull request that says what changed and why, and on which systems you tried it.

By contributing, you agree that your work is released under the project's licence,
[GPL-3.0-or-later](LICENSE).

## How the code is laid out

`app` (the GPUI window) → `services` (logic) → `domain` (types and traits) ← `infrastructure` (Docker, Colima,
systemd, WSL). `domain` knows nothing about Docker or the interface. Code for one system sits behind `#[cfg]` in
`infrastructure`.

The tests use mocks and do not touch your Docker. Never test a prune or a remove against data you care about.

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
cargo run -p moorage                                    # a debug build
cargo test -p infrastructure --test live -- --ignored   # read-only, needs a running engine
```

`MOORAGE_TRACE=1` prints the time from `main` to the first frame on stderr.

## Publish a release

For maintainers. Set `version` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and commit both. Then
push a tag with the same version, for example:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

GitHub Actions (`.github/workflows/release.yml`) tests and builds on all three systems, then publishes a release with the
`.dmg`, `.deb`, `.tar.gz`, setup `.exe`, `.zip` and `SHA256SUMS`. If the tag and the version differ, or if any system
fails, nothing is published.

## Test checklists

### Linux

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

### Windows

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

## Known limits

Good places to help.

All systems:

- After a port clash, Docker (seen on 29.5.2) can start the same container later with no published port and no error.
  Moorage shows a warning; recreating the container gets the port back.

macOS:

- iTerm2 and Ghostty are untested. Ghostty must be 1.2 or later.

Linux:

- Without systemd, Moorage only connects; it cannot start or stop Docker.
- Stopping the system engine may ask for the password twice.
- The window can stay blank on X11 with an old software Vulkan driver (seen with Mesa 22.3 on Debian 12, without a
  GPU). Workaround: `VK_ICD_FILENAMES=/none moorage`.

Windows:

- 64-bit Intel/AMD only. WSL 1 distros are not listed, and rootless Docker inside a distro is not reached.
- While Moorage is open, a running distro does not shut down when idle, even with Docker stopped.

Performance targets not yet met, measured on the macOS-only version 0.1.0 (Intel Core i9, macOS 26.7.3):

| Measure | Target | Measured |
|---|---|---|
| Universal binary | < 20 MB | 26.2 MB (13 MB per architecture) |
| Idle memory, `footprint` | < 40 MB | 35 to 46 MB |
| First frame | < 300 ms | 431 to 558 ms |
