# Moorage Cross-Platform Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development.

**Goal:** Rename the app to Moorage and run it on macOS (as today), Linux and Windows.

**Architecture:** Keep the four crates. The domain speaks of *engines*, not Colima. `infrastructure` picks one `EngineRepository`, one connector and one `TerminalLauncher` per OS with `#[cfg]`; `services` and `ui` stay OS-neutral.

**Spec:** `docs/superpowers/specs/2026-12-25-moorage-cross-platform-design.md`

## Global Constraints

- Run cargo after `export PATH="$HOME/.cargo/bin:$PATH"`.
- `crates/domain`: no `gpui`, `bollard`, `tokio`. `services` never depends on `infrastructure`.
- macOS behaviour must not regress: all existing tests keep passing.
- Never start/stop the real Colima VM or change real containers, images, volumes. Never run a prune.
- GitHub is used only for tag releases (Task 5); nothing is pushed until the user confirms the repository. Downloads allowed only for: Rust std targets and one Linux build image plus apt packages inside it.
- No Docker port on TCP, ever. External commands get argv arrays; never build a shell string from a name or path (the existing macOS terminal quoting stays).
- Keep tests pure or with fake scripts, so they run on any OS where the code compiles.
- Commit on branch `feat/moorage`.

## Review Focus

1. Linux user not in the `docker` group: a message saying so, not "Docker is not responding". (Task 2)
2. Linux status checks must not socket-activate a stopped `dockerd` again. (Task 2)
3. WSL distro names with spaces or non-ASCII, and `wsl.exe` UTF-16 output. (Task 3)
4. A connect-only engine must never offer or accept Start/Stop/Restart. (Task 1)
5. WSL distro shutting down by itself right after `docker` starts (no keep-alive). (Task 3)

---

### Task 1: Rename to Moorage and make the core engine-neutral

**Files:** `crates/{domain,services,app,infrastructure}`, `scripts/{bundle,dmg}.sh`, `Cargo.toml`s, `assets`.

**Interfaces — Produces:**
```rust
pub enum Endpoint { Unix(PathBuf), Pipe(String), Wsl(String /* distro */) }   // domain
pub struct Engine { pub name: String, pub status: VmStatus, pub endpoint: Endpoint, pub controllable: bool }  // replaces ColimaProfile
pub trait EngineRepository { fn list_engines(&self) -> Result<Vec<Engine>>; fn run(&self, name: &str, action: VmAction) -> Result<()>; } // replaces ColimaRepository
pub trait DockerConnector { fn connect(&self, endpoint: &Endpoint) -> Result<Arc<dyn DockerRepository>>; }
pub trait TerminalLauncher { /* open_shell(terminal, endpoint: &Endpoint, container_id) */ }
pub enum Terminal { TerminalApp, ITerm2, Ghostty, GnomeTerminal, Konsole, XfceTerminal, Kitty, Alacritty, XTerminal, Console }
DomainError::ColimaNotFound -> DomainError::EngineNotFound
// infrastructure
pub fn platform() -> Platform;  pub struct Platform { pub engines: Arc<dyn EngineRepository>, pub docker: Arc<dyn DockerConnector>, pub terminal: Arc<dyn TerminalLauncher> }
```
- Rename: crate/binary `colimabar` → `moorage`, app "Moorage", bundle id `dev.moorage.app`, `Moorage-<version>-universal.dmg`, `MOORAGE_TRACE`, settings dir `moorage`.
- macOS engines: Colima profiles (controllable) plus `docker-desktop` (`~/.docker/run/docker.sock`) and `orbstack` (`~/.orbstack/run/docker.sock`) when the socket exists (connect-only, status Running). Colima missing and none of those → `EngineNotFound`; Colima missing but one exists → list it.
- Selection: keep the current rule (`default` first); if absent, the first Running engine.
- Connect-only: backend ignores `Vm` commands; UI disables the buttons.
- UI wording: "Engines" instead of "Colima"; per-OS not-found hint.
- Keybindings `secondary-q`/`secondary-w`.
- Keep OS-specific code in clearly named modules under `#[cfg]` (e.g. `infrastructure/src/macos/`), with `paths` compiling on unix and windows.
- [ ] Tests: `connect_only_engine_ignores_vm_commands`, `lists_running_external_engines`, `selects_running_engine_without_default`. `cargo test --workspace`, clippy `-D warnings`, commit.

---

### Task 2: Linux

**Files:** `crates/infrastructure/src/linux/*`, target deps in `Cargo.toml`s, `scripts/package-linux.sh`, `scripts/Dockerfile.linux`.

- Engines: `system` (`/var/run/docker.sock`), `rootless` (`$XDG_RUNTIME_DIR/docker.sock`), `docker-desktop` (`~/.docker/desktop/docker.sock`); list only those installed.
- Status from `systemctl is-active docker.service` (`--user` for rootless, unit `docker-desktop` for desktop), never by connecting. No systemd: socket exists → Running, connect-only.
- Actions: system `systemctl start docker.service` / `stop docker.socket docker.service` / `restart docker.service` (polkit prompts; no `sudo`); user units with `--user`.
- Permission denied on the socket → `DomainError::Docker` telling the user: `sudo usermod -aG docker $USER`, then log in again.
- Terminals: whichever are on `PATH`, argv form, no shell string: `gnome-terminal --`, `konsole -e`, `xfce4-terminal -x`, `kitty`, `alacritty -e`, `ghostty -e`, `x-terminal-emulator -e`.
- `package-linux.sh`: release build → `dist/moorage_<version>_<arch>.deb` (`dpkg-deb`, desktop file, icon, `Depends`) and `.tar.gz`. Runs natively on a Linux machine.
- `Dockerfile.linux`: build dependencies only. Verify here: `cargo test --workspace` and `package-linux.sh` inside the container (`docker -H unix://$HOME/.colima/default/docker.sock`, source mounted read-only or copied, target dir in a volume named `moorage-build`). A read-only live test (ping + list) may mount `/var/run/docker.sock`. Remove your containers afterwards.
- [ ] Tests: unit-status parsing with a fake `systemctl`, action argv, permission-denied mapping, terminal argv. Commit.

---

### Task 3: Windows

**Files:** `crates/infrastructure/src/windows/*`, `scripts/package-windows.ps1`, `scripts/moorage.iss`.

- Engines: every `wsl.exe -l -v` distro except `docker-desktop*` (controllable), plus `docker-desktop` when `\\.\pipe\docker_engine` exists (connect-only). Run `wsl.exe` with `WSL_UTF8=1` and also accept UTF-16LE.
- Status: distro `Running` and `wsl -d <d> --exec pidof dockerd` succeeds. Never run anything in a stopped distro while listing.
- Start: `wsl -d <d> -u root --exec service docker start`, then a hidden keep-alive `wsl -d <d> --exec sleep infinity`. Stop: `service docker stop`, end the keep-alive. Never `--terminate`/`--shutdown`. Docker missing in the distro → message saying to install Docker Engine there.
- Transport: named pipe `\\.\pipe\moorage-<pid>-<n>` (first instance, remote clients rejected); each connection pipes to a `wsl -d <d> --exec docker system dial-stdio` child; `bollard` connects with `connect_with_named_pipe`. The legacy `df` path uses the same pipe.
- Every child process: `CREATE_NO_WINDOW`. Binary: `windows_subsystem = "windows"`.
- Shell: spawn with `CREATE_NEW_CONSOLE`, argv only: `wsl.exe -d <d> --exec docker exec -it <id> /bin/sh -c <SHELL>`; Desktop: `docker.exe -H npipe:////./pipe/docker_engine exec ...`. Container ids validated as today.
- Packaging (run on Windows): `package-windows.ps1` → `dist/Moorage-<version>-windows.zip`; if `iscc` is present also a setup `.exe` from `moorage.iss`.
- Keep parsing and argv building in OS-neutral functions so they are tested on this Mac. Compile-check: `rustup target add x86_64-pc-windows-msvc` then `cargo check --target x86_64-pc-windows-msvc -p infrastructure --all-targets`; try the app crate with `x86_64-pc-windows-gnu` + mingw inside the Linux build image and report honestly if it cannot be checked.
- [ ] Tests: `parses_wsl_list` (UTF-16, spaces, default `*`, header), start/stop argv, shell argv. Commit.

---

### Task 4: README and DMG

- README for Moorage: what it does, features, per-OS install, per-OS build from source (exact commands and packages from Tasks 2-3), Windows prerequisite (Docker Engine installed inside the WSL distro), what is untested, known limits, measured macOS numbers.
- `./scripts/dmg.sh` builds `Moorage-0.1.0-universal.dmg`; remove old-name artifacts from `dist/`. Also copy source and the Linux `.deb` into `dist/` for the other machine: `dist/moorage-source.tar.gz` (`git archive`).
- [ ] Verify DMG, commit.

---

### Task 5: Tag releases on GitHub

**Files:** `.github/workflows/release.yml`.

- Trigger: push of a tag `v*`. The tag must equal `v<workspace version>`, else fail.
- Jobs: `linux` (ubuntu-22.04: apt build deps from Task 2, `cargo test --workspace`, `scripts/package-linux.sh`), `windows` (windows-latest: `cargo test --workspace`, `scripts/package-windows.ps1`, install Inno Setup if `iscc` is missing; the setup `.exe` is required), `macos` (macos-14: add both Apple targets, `cargo test --workspace`, `scripts/dmg.sh`).
- `release` job (needs all three, `permissions: contents: write`, others read-only): `gh release create "$GITHUB_REF_NAME"` with the `.exe`, `.zip`, `.deb`, `.tar.gz`, `.dmg` and a `SHA256SUMS` file. No third-party actions: only `actions/*` and `gh`.
- [ ] Verify: YAML parses; every referenced script and path exists. Commit.
