# Tiny Colima Manager Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task.

**Goal:** Native macOS GPUI app (`colimabar`) covering FR-01 to FR-12 of the PRD.

**Architecture:** Cargo workspace with one crate per layer, so the dependency rule is enforced by `Cargo.toml`: `app (ui) → services → domain ← infrastructure`. `app` also depends on `infrastructure`, only in `main.rs`, to wire adapters. Services run on one dedicated Tokio thread, receive `Command`s over a bounded channel and publish immutable snapshots over `tokio::sync::watch`.

**Tech Stack:** Rust (edition 2024, toolchain 1.101), `gpui =0.3.0`, `gpui_platform =0.3.0` (features `font-kit`, `runtime_shaders`: the Metal Toolchain is not installed), `gpui-component =1.1.0`, `bollard 0.22`, `tokio 1`, `async-trait`, `futures-core`/`futures-util`, `serde`/`serde_json`, `regex`.

**Spec:** `product_requirements_document_prd_tiny_colima_manager.md`

## Global Constraints

- Run cargo as `export PATH="$HOME/.cargo/bin:$PATH"` first: `/opt/local/bin/rustc` is older and has no matching cargo.
- `crates/domain`: zero imports from `gpui`, `bollard`, `tokio`.
- Idle RAM < 40 MB, cold start < 300 ms, stripped release binary < 20 MB (measure and report; do not fake).
- 100% of Docker API and CLI work runs off the GPUI render thread.
- `bollard` runs on a single dedicated Tokio runtime thread; blocking `std::process::Command` calls go through `tokio::task::spawn_blocking`, never directly on that thread.
- All channels to/from the UI are bounded (`mpsc::channel(64)`, `watch`).
- Log ring buffer default: 5,000 lines per container.
- Zero telemetry, zero external network calls. Docker is reached only over the profile's Unix socket.
- `services/` is unit-testable with mock `DockerRepository` and `ColimaRepository`.
- Host machine: macOS x86_64, colima/docker/limactl installed by MacPorts in `/opt/local/bin`, `colima` profile `default` currently Stopped. **Tests must not start, stop or modify the real VM or containers.**
- Out of scope: embedded terminal/PTY, Kubernetes, remote Docker hosts, image building.
- Commit after each task on branch `feat/v1`. Never push.

## Review Focus

1. App launched from Finder (minimal `PATH`): `colima`, `docker`, `limactl` still found; if truly absent, a "Colima Not Found" state, not a crash. (Task 2)
2. VM stops while the app is open with a log stream: stream is cancelled, state becomes Stopped, no panic. (Task 4)
3. Log lines that are non-UTF-8, contain ANSI escapes, or are enormous: lossy decode, escapes stripped, line cut at 10,000 chars. (Task 3)
4. Docker reports the same published port for `0.0.0.0` and `::`: shown once. (Task 3)
5. User clicks an action twice or while it is slow: duplicate ignored while the id is busy. (Task 4)

---

## File Structure

```
Cargo.toml                      workspace, shared deps, release profile
crates/domain/src/{lib,entities,errors,ports}.rs
crates/infrastructure/src/{lib,paths,colima_cli,docker,mapping,terminal}.rs
crates/services/src/{lib,containers,vm,system,logs,compose,backend,state,testing}.rs
crates/app/src/{main,theme,format}.rs
crates/app/src/ui/{mod,root,containers,logs,inspector,system}.rs
scripts/bundle.sh, README.md
```
Crate names: `domain`, `infrastructure`, `services`, `colimabar` (binary).

---

### Task 1: Workspace and domain layer

**Files:** Create `Cargo.toml`, `.gitignore` (`/target`, `.superpowers/`), `crates/domain/{Cargo.toml,src/lib.rs,entities.rs,errors.rs,ports.rs}`.

**Interfaces — Produces** (all `pub`, all entities `Debug + Clone + PartialEq`; `lib.rs` re-exports everything at crate root):

```rust
pub enum ContainerStatus { Created, Running, Paused, Restarting, Removing, Exited, Dead, Unknown }
pub struct PortMapping { pub host_ip: String, pub host_port: Option<u16>, pub container_port: u16, pub protocol: String }
pub struct ContainerSummary { pub id: String, pub name: String, pub image: String, pub status: ContainerStatus,
    pub status_text: String, pub ports: Vec<PortMapping>, pub created: i64 /* unix secs */, pub compose_project: Option<String> }
pub struct Mount { pub source: String, pub destination: String, pub kind: String, pub read_only: bool }
pub struct Network { pub name: String, pub ip: String }
pub struct ContainerDetail { pub id: String, pub name: String, pub env: Vec<(String, String)>, pub mounts: Vec<Mount>,
    pub networks: Vec<Network>, pub command: Vec<String>, pub labels: std::collections::BTreeMap<String, String> }
pub struct ImageSummary { pub id: String, pub tags: Vec<String>, pub size: u64, pub created: i64, pub dangling: bool }
pub struct VolumeSummary { pub name: String, pub driver: String, pub size: Option<u64>, pub in_use: bool }
pub struct DiskUsage { pub images: u64, pub containers: u64, pub volumes: u64 }  // bytes; fn total(&self) -> u64
pub enum VmStatus { NotFound, Stopped, Starting, Stopping, Running }
pub struct ColimaProfile { pub name: String, pub status: VmStatus, pub socket_path: std::path::PathBuf }
pub enum LogSource { Stdout, Stderr }
pub struct LogEntry { pub source: LogSource, pub timestamp: Option<String> /* RFC3339 */, pub message: String }
pub enum VmAction { Start, Stop, Restart }
pub enum ContainerAction { Start, Stop, Restart, Pause, Unpause, Remove { force: bool } }
pub enum PruneKind { Containers, Images, Volumes }
pub enum Terminal { TerminalApp, ITerm2, Ghostty }

pub enum DomainError { ColimaNotFound, VmUnreachable(String), PortConflict { port: u16 }, NotFound(String), Docker(String), Command(String) }
// impl Display + std::error::Error. PortConflict displays exactly "Host port {port} is already in use."
pub type Result<T> = std::result::Result<T, DomainError>;

pub type LogStream = std::pin::Pin<Box<dyn futures_core::Stream<Item = Result<LogEntry>> + Send>>;

#[async_trait::async_trait]
pub trait DockerRepository: Send + Sync {
    async fn ping(&self) -> Result<()>;
    async fn list_containers(&self) -> Result<Vec<ContainerSummary>>;
    async fn inspect_container(&self, id: &str) -> Result<ContainerDetail>;
    async fn container_action(&self, id: &str, action: ContainerAction) -> Result<()>;
    fn logs(&self, id: &str, tail: usize) -> LogStream;   // follows; timestamps always populated
    async fn list_images(&self) -> Result<Vec<ImageSummary>>;
    async fn list_volumes(&self) -> Result<Vec<VolumeSummary>>;
    async fn disk_usage(&self) -> Result<DiskUsage>;
    async fn prune(&self, kind: PruneKind) -> Result<u64>; // bytes reclaimed
}
pub trait DockerConnector: Send + Sync {
    fn connect(&self, socket: &std::path::Path) -> Result<std::sync::Arc<dyn DockerRepository>>;
}
pub trait ColimaRepository: Send + Sync {                  // blocking; callers use spawn_blocking
    fn list_profiles(&self) -> Result<Vec<ColimaProfile>>;
    fn run(&self, profile: &str, action: VmAction) -> Result<()>;
}
pub trait TerminalLauncher: Send + Sync {                  // blocking
    fn available(&self) -> Vec<Terminal>;
    fn open_shell(&self, terminal: Terminal, socket: &std::path::Path, container_id: &str) -> Result<()>;
}
```

Domain dependencies: only `async-trait` and `futures-core`.

- [ ] Test: `port_conflict_message` asserts `DomainError::PortConflict{port:8080}.to_string() == "Host port 8080 is already in use."`; `disk_usage_total` asserts `{1,2,3}.total() == 6`.
- [ ] Implement; `cargo test -p domain` passes; `cargo tree -p domain` shows no gpui/bollard/tokio.
- [ ] `git init` is already done. Commit.

---

### Task 2: Infrastructure — paths and Colima CLI (FR-01, FR-02)

**Files:** Create `crates/infrastructure/{Cargo.toml,src/lib.rs,paths.rs,colima_cli.rs}`.

**Interfaces — Consumes:** Task 1 domain. **Produces:**

```rust
// paths.rs
pub fn search_dirs(path_env: Option<&str>) -> Vec<PathBuf>;      // PATH entries, then /opt/homebrew/bin, /usr/local/bin, /opt/local/bin, /usr/bin, /bin; deduped
pub fn find_binary(name: &str, dirs: &[PathBuf]) -> Option<PathBuf>;
pub fn colima_home(colima_home_env: Option<&str>, xdg_env: Option<&str>, user_home: &Path) -> PathBuf;
    // $COLIMA_HOME, else ~/.colima if it exists, else $XDG_CONFIG_HOME/colima if set and non-empty, else ~/.colima
pub fn socket_path(colima_home: &Path, profile: &str) -> PathBuf; // <home>/<profile>/docker.sock
// colima_cli.rs
pub struct ColimaCli { .. }
impl ColimaCli { pub fn from_env() -> Self; pub fn new(binary: Option<PathBuf>, home: PathBuf, dirs: Vec<PathBuf>) -> Self; }
impl ColimaRepository for ColimaCli
pub fn parse_profiles(json_lines: &str, home: &Path) -> Vec<ColimaProfile>;
```

- `colima list --json` prints one object per line, real sample: `{"name":"default","status":"Stopped","arch":"x86_64","cpus":8,"memory":12884901888,"disk":161061273600,"runtime":"docker"}`. Statuses `Running`/`Stopped`; anything else → Stopped. Skip lines that are not JSON and profiles whose `runtime` is not `docker` (empty runtime is kept).
- Child processes get `PATH` = `search_dirs` joined, because `colima start` shells out to `limactl`/`docker`.
- `run`: `colima start|stop|restart <profile>`. Reject profile names not matching `[A-Za-z0-9._-]+` or starting with `-`. Non-zero exit → `DomainError::Command(last non-empty stderr line)`.
- No binary → `Err(ColimaNotFound)`.

- [ ] Tests (tempdirs, no real colima): `finds_binary_outside_path` (dir with executable `colima`, PATH empty); `missing_binary_is_not_found`; `non_executable_is_ignored`; `colima_home_precedence` (env wins; `~/.colima` wins over XDG when it exists; XDG otherwise); `parses_profiles_and_skips_noise` (sample line above plus a `time=... level=warn` line → one profile, Stopped, socket `<home>/default/docker.sock`); `run_reports_stderr` (fake shell script exiting 1 → `Command` with its last stderr line); `rejects_flag_like_profile`.
- [ ] Implement, `cargo test -p infrastructure`, commit.

---

### Task 3: Infrastructure — bollard Docker client (FR-03, 04, 06, 08, 11, 12)

**Files:** Create `crates/infrastructure/src/{docker.rs,mapping.rs}`; modify `lib.rs`, `Cargo.toml`.

**Interfaces — Consumes:** Task 1. **Produces:** `pub struct BollardConnector;` (`impl DockerConnector`), `pub struct DockerClient` (`impl DockerRepository`), and in `mapping.rs` pure functions `map_ports`, `parse_log_chunk(source, bytes) -> LogEntry`, `map_error(bollard::errors::Error) -> DomainError`, `parse_port_conflict(msg: &str) -> Option<u16>`.

- `connect` errors with `VmUnreachable` if the socket file is missing. Use `bollard::Docker::connect_with_unix`, then `negotiate_version` lazily on first `ping`.
- Containers: list with `all(true)`; name without leading `/`; compose project from label `com.docker.compose.project`.
- `map_ports`: sort by container port, dedupe `0.0.0.0`/`::` entries with equal (host_port, container_port, protocol).
- Logs: `follow, stdout, stderr, timestamps` all true, `tail` as given. Split the leading RFC3339 token into `timestamp`. Lossy UTF-8, strip ANSI CSI/OSC sequences and trailing `\r\n`, truncate message to 10,000 chars. A chunk holding several lines yields several entries.
- `map_error`: port-conflict text → `PortConflict`; 404 → `NotFound`; connection/IO errors → `VmUnreachable`; rest → `Docker(server message)`.
- `parse_port_conflict` must handle: `Bind for 0.0.0.0:8080 failed: port is already allocated`, `listen tcp4 0.0.0.0:5432: bind: address already in use`, `Bind for [::]:3000 failed: port is already allocated`; other text → `None`.
- Unsupported action states (e.g. start already running → HTTP 304) are success.
- `prune(Images)` = dangling only; `prune(Volumes)` = unused volumes including named ones (filter `all=true`).

- [ ] Tests (pure, no daemon): `dedupes_dual_stack_ports`, `parses_port_conflicts` (the three strings + one negative), `log_line_splits_timestamp`, `log_line_strips_ansi_and_non_utf8`, `log_line_truncates`, `connect_missing_socket_is_unreachable`.
- [ ] Implement, `cargo test -p infrastructure`, commit.

---

### Task 4: Services and backend loop (FR-01–04, NFR-01, 02, 04)

**Files:** Create `crates/services/{Cargo.toml,src/lib.rs,containers.rs,vm.rs,system.rs,state.rs,backend.rs,testing.rs}`.

**Interfaces — Consumes:** Task 1 only (never `infrastructure`). **Produces:**

```rust
pub struct ContainerService { repo: Arc<dyn DockerRepository> }  // list() sorted by name; act(id, action); inspect(id)
pub struct VmService { repo: Arc<dyn ColimaRepository> }         // async profiles(); async run(profile, action) via spawn_blocking
pub struct SystemService { repo: Arc<dyn DockerRepository> }     // images(), volumes(), disk_usage(), prune(kind)
pub struct Toast { pub id: u64, pub message: String, pub is_error: bool }
pub struct AppState {
    pub profiles: Vec<ColimaProfile>, pub selected: String /* "default" first */, pub vm: VmStatus,
    pub containers: Arc<Vec<ContainerSummary>>, pub busy: std::collections::BTreeSet<String>,
    pub detail: Option<Arc<ContainerDetail>>, pub toasts: Vec<Toast>, pub system: Option<Arc<SystemSnapshot>>,
    pub terminals: Vec<Terminal>, pub terminal: Terminal,
}
pub struct SystemSnapshot { pub images: Vec<ImageSummary>, pub volumes: Vec<VolumeSummary>, pub usage: DiskUsage }
pub enum Command { Refresh, SelectProfile(String), Vm(VmAction), Container { id: String, action: ContainerAction }, DismissToast(u64) }
    // later tasks add: Project, Inspect, OpenLogs, CloseLogs, ClearLogs, LoadSystem, Prune, OpenShell, SetTerminal
pub struct Deps { pub colima: Arc<dyn ColimaRepository>, pub docker: Arc<dyn DockerConnector>, pub terminal: Arc<dyn TerminalLauncher> }
pub struct BackendHandle { pub state: watch::Receiver<Arc<AppState>>, .. }
impl BackendHandle { pub fn send(&self, cmd: Command); /* try_send, never blocks */ }
pub fn spawn(deps: Deps) -> BackendHandle;        // one thread, current_thread tokio runtime
// pub for tests: async fn run(deps, commands: mpsc::Receiver<Command>, state: watch::Sender<Arc<AppState>>, timing: Timing)
pub struct Timing { pub poll: Duration /* 3s */, pub vm_check: Duration /* 10s */, pub ready_timeout: Duration /* 60s */ }
// testing.rs, behind `#[cfg(any(test, feature = "testing"))]`: MockDocker, MockColima, MockConnector, MockTerminal
```

Behaviour:
- On launch: list profiles; if the selected one is Running, connect, ping, list containers (auto-connect). Colima binary absent → `vm = NotFound`.
- Every `poll` while Running: list containers. On `VmUnreachable`: drop the docker client, clear containers/detail/system, cancel stream tasks, re-check profiles.
- While not Running: every `vm_check` re-check profiles (picks up `colima start` done in a terminal).
- `Vm(Start)`: set `Starting`, run, then ping until OK or `ready_timeout`, then list containers. `Stop`: set `Stopping`. A VM action while Starting/Stopping is ignored.
- Commands run as spawned tasks; a slow `colima start` must not delay other commands.
- Container action: id in `busy` while running; further actions on a busy id are ignored; then refresh. Errors append an error `Toast` (keep the newest 3; errors stay until dismissed, others auto-expire after 6 s).
- A result from a previously selected profile must not overwrite state after `SelectProfile`.

- [ ] Tests with mocks and short `Timing`: `auto_connects_when_running`; `stopped_vm_shows_no_containers`; `missing_colima_is_not_found`; `start_goes_starting_then_running_with_containers`; `slow_vm_start_does_not_block_toast_dismiss`; `busy_container_ignores_duplicate_action` (mock delays; action recorded once); `action_error_becomes_toast`; `vm_dying_clears_containers` (mock starts returning `VmUnreachable` → Stopped, empty, no panic).
- [ ] Implement, `cargo test -p services`, commit.

---

### Task 5: GPUI shell and MVP UI (FR-01–05)

**Files:** Create `crates/app/{Cargo.toml,src/main.rs,theme.rs,format.rs,ui/{mod,root,containers}.rs}`.

**Interfaces — Consumes:** `services::{spawn, Deps, BackendHandle, AppState, Command}`, `infrastructure::{ColimaCli, BollardConnector}`. Terminal launcher: a stub in `main.rs` with `available() -> vec![]` until Task 7. **Produces:** `ui::root::RootView` holding `BackendHandle` + latest `Arc<AppState>`, with `enum Section { Containers, System }`; `format::{port_url(&PortMapping) -> Option<String>, port_label(&PortMapping) -> String, age(created: i64, now: i64) -> String, bytes(u64) -> String, filter_containers(&[ContainerSummary], query: &str) -> Vec<usize>}`.

- State bridge: `cx.spawn` loop awaiting `watch::Receiver::changed()`, then update + `cx.notify()`. No polling, no blocking calls in render.
- Layout: left sidebar (sections "Containers", "Images & Volumes" (placeholder until Task 7), profile list); topbar with status dot + `Running`/`Stopped`/`Starting`/`Stopping`/`Not Found` and `Start`, `Stop`, `Restart` buttons enabled by state; manual `Refresh`; search input (name or image, case-insensitive); virtualised container list (`uniform_list`) with Name, Image, Status badge, Ports, Created; per-row actions valid for the status (Start/Stop/Restart/Pause/Unpause/Remove), disabled while busy.
- Remove of a running or paused container asks for confirmation, then `Remove{force:true}`; stopped containers remove with `force:false`.
- Ports with a TCP host port render as clickable `localhost:<port>` opening `cx.open_url("http://localhost:<port>")`.
- Empty states: VM stopped → "Colima is stopped" with Start button; NotFound → "Colima Stopped / Not Found" with install hint; no matches → "No containers".
- Toasts bottom-right, dismissible.
- Use `gpui-component` (`init`, `Root`, `Button`, `Input`, dialog/notification if they fit). Read its source and examples under `~/.cargo/registry/src/*/gpui-component-1.1.0` and `gpui-0.3.0/examples`; do not guess APIs.
- Release profile in root `Cargo.toml`: `strip = true, lto = true, codegen-units = 1, opt-level = "s", panic = "unwind"`.

- [ ] Tests: `port_url_only_for_published_tcp` (udp/unpublished → None; 8080→`http://localhost:8080`), `port_label` (`8080:80`, unpublished `80/tcp`), `age_formats` (`5s ago`, `3m ago`, `2h ago`, `4d ago`), `bytes_formats` (`0 B`, `1.5 KB`, `2.0 GB`), `filter_matches_name_and_image_case_insensitive`.
- [ ] Implement; `cargo test --workspace`, `cargo build --release`; launch the binary for ~5 s and confirm it does not crash; commit.

---

### Task 6: Logs and inspector (FR-06, 07, 08)

**Files:** Create `crates/services/src/logs.rs`, `crates/app/src/ui/{logs,inspector}.rs`; modify `backend.rs`, `state.rs`, `lib.rs`, `ui/{root,containers}.rs`.

**Interfaces — Produces:**

```rust
pub struct LogBuffer;  // new(cap), push(LogEntry), clear(), len(), snapshot() -> Vec<Arc<LogEntry>>
pub struct LogFilter;  // new(query: &str) -> Self; matches(&self, msg: &str) -> bool; is_regex_error(&self) -> bool
pub struct LogView { pub container_id: String, pub container_name: String, pub lines: Arc<Vec<Arc<LogEntry>>> }
// AppState gains: pub logs: Option<LogView>
// Command gains: OpenLogs(String), CloseLogs, ClearLogs, Inspect(Option<String>)
```
- One active log stream; opening another or closing aborts the task. Publish at most every 100 ms. Cap 5,000. Tail 1,000 on open. Stream ending (container stopped) keeps the lines.
- `LogFilter`: `/pattern/` → case-insensitive regex; otherwise case-insensitive substring. An invalid regex falls back to substring of the raw query and sets `is_regex_error`.
- Log panel: monospace virtualised list, stderr tinted, filter input, Timestamps toggle, Auto-Follow toggle, Clear, Copy All (copies the filtered lines).
- Inspector panel: tabs Env, Mounts, Network, Command, Labels; each env row has a Copy button that copies the value only.

- [ ] Tests: `buffer_drops_oldest_at_cap` (cap 3, push 5 → last 3), `filter_substring_case_insensitive`, `filter_regex`, `invalid_regex_falls_back`, `open_logs_publishes_lines`, `opening_other_logs_replaces_stream`, `vm_dying_cancels_log_stream` (`logs` becomes None).
- [ ] Implement, `cargo test --workspace`, commit.

---

### Task 7: Developer helpers (FR-09–12)

**Files:** Create `crates/services/src/compose.rs`, `crates/infrastructure/src/terminal.rs`, `crates/app/src/ui/system.rs`; modify `backend.rs`, `state.rs`, `ui/{root,containers}.rs`, `main.rs`, libs.

**Interfaces — Produces:**

```rust
pub enum Row { Project { name: String, running: usize, total: usize, collapsed: bool }, Container(usize) }
pub fn rows(containers: &[ContainerSummary], visible: &[usize], collapsed: &BTreeSet<String>) -> Vec<Row>;
// Command gains: Project { name: String, start: bool }, LoadSystem, Prune(PruneKind), OpenShell(String), SetTerminal(Terminal)
pub struct MacTerminal; // impl TerminalLauncher, ::from_env()
pub fn shell_command(docker: &Path, socket: &Path, container_id: &str) -> Result<String>;
```
- Compose: projects first (sorted), then ungrouped containers. Header has collapse toggle and Start all / Stop all (acts only on containers that need it, respects `busy`, one toast per failure).
- `shell_command`: `'<docker>' -H 'unix://<socket>' exec -it <id> /bin/sh -c 'if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi'`, every path single-quote escaped; reject ids not matching `[A-Za-z0-9][A-Za-z0-9_.-]*`.
- Terminals: `available` = TerminalApp always, iTerm2 if `/Applications/iTerm.app`, Ghostty if `/Applications/Ghostty.app`. Terminal.app and iTerm2 via `/usr/bin/osascript` passing the command as an argv item (`on run argv`), never interpolated into AppleScript source. Ghostty via `open -na Ghostty --args -e /bin/sh -c <cmd>`.
- Chosen terminal persists in `~/Library/Application Support/colimabar/terminal`; unreadable or unknown → TerminalApp.
- System view: images, volumes, total disk usage, three prune buttons, each behind a confirm dialog naming what is deleted and that it cannot be undone (volumes: data is lost). Toast reports bytes reclaimed. Refresh after prune.
- Port conflict: verify a start that fails with `PortConflict` shows exactly "Host port N is already in use."

- [ ] Tests: `groups_by_compose_project`, `collapsed_project_hides_children`, `filtered_out_project_is_omitted`, `shell_command_quotes_socket_path` (path with space and `'`), `shell_command_rejects_injection` (`abc; rm -rf /`, `-x`), `project_stop_only_stops_running`, `prune_refreshes_system`, `port_conflict_toast`.
- [ ] Implement, `cargo test --workspace`, commit.

---

### Task 8: Packaging, DMG and measurements

**Files:** Create `scripts/bundle.sh`, `scripts/dmg.sh`, `assets/` (app icon), `README.md`, `crates/infrastructure/tests/live.rs`.

- `bundle.sh`: `cargo build --release`, assemble `target/release/Tiny Colima Manager.app` (`Info.plist`: name "Tiny Colima Manager", id `dev.colimabar.app`, `NSHighResolutionCapable`, `LSMinimumSystemVersion` 12.0), ad-hoc `codesign -s -`. No downloads, nothing installed outside `target/`.
- App icon: an original simple icon, generated locally (`sips` + `iconutil`), into `Contents/Resources/AppIcon.icns`.
- Universal build (user request; `aarch64-apple-darwin` target is installed): `bundle.sh` builds `--target x86_64-apple-darwin` and `--target aarch64-apple-darwin`, merges with `lipo`, and signs the result; `lipo -archs` must list `x86_64 arm64`. Report the universal size and the per-arch size against the 20 MB target.
- `dmg.sh`: runs `bundle.sh`, stages the `.app` plus an `/Applications` symlink, `hdiutil create -format UDZO -volname "Tiny Colima Manager"` → `dist/TinyColimaManager-<version>-universal.dmg` (add `/dist` to `.gitignore`). Verify with `hdiutil verify`, mount read-only, check `codesign --verify --deep`, detach. Nothing installed into `/Applications`.
- The bundled app must start from Finder-like minimal env: `env -i HOME="$HOME" <app binary>`.
- README states: ad-hoc signed, not notarized, so another Mac needs right-click → Open (or `xattr -dr com.apple.quarantine`).
- `live.rs`: `#[ignore]` read-only test (ping + list) against the default profile socket.
- README: build, run, bundle, features, and a measured table (binary size, idle RSS via `ps -o rss=` and `footprint`, startup: time to first render printed when `COLIMABAR_TRACE=1`) against the PRD targets, stating misses plainly.

- [ ] `./scripts/dmg.sh` produces a verified DMG; `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` pass; commit.
