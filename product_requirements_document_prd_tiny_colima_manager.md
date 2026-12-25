# Product Requirements Document (PRD): Tiny Colima Manager

| Field | Detail |
|---|---|
| **Product Name** | Tiny Colima Manager (Working Title: `colimabar` / `colimactl-ui`) |
| **Platform** | macOS (Intel & Apple Silicon) |
| **Tech Stack** | Rust, GPUI, `bollard` (Docker Engine API), `tokio` |
| **Architecture** | Clean Architecture + Service Pattern |
| **Status** | Draft — v1.0 |

---

## 1. Product Vision & Goals

Developers using **Colima** instead of Docker Desktop often lose the convenience of a lightweight GUI for checking container states, tailing logs, and managing disk usage. Heavy Electron alternatives defeat the purpose of running Colima.

**Goal:** Build a fast, native, GPU-accelerated macOS desktop app with a tiny memory footprint that makes daily Colima and Docker container management effortless—strictly separated into Clean Architecture layers so business logic remains testable and decoupled from GPUI.

### Success Metrics
* **Idle Memory Usage:** < 40 MB RAM (excluding Docker daemon/VM).
* **Cold Startup Time:** < 300 ms to first rendered frame.
* **Binary Size:** < 20 MB (release build, stripped).
* **Zero UI Blocking:** 100% of Docker API and CLI operations run off the GPUI render thread.

---

## 2. Target User & Problem Statement

**Target User:** Software developers on macOS running Colima as their local container runtime.

**Pain Points:**
1. Repeatedly running `docker ps`, `docker logs -f`, and `colima status` across terminal tabs.
2. Forgetting which local ports are bound by running containers.
3. Cluttered disk usage from dangling images and stopped containers.
4. Needing to quickly jump into a container shell without memorizing container IDs.

---

## 3. Architecture & Technical Constraints

The app enforces **Clean Architecture** with inward-pointing dependencies:
`ui/` → `services/` → `domain/` ← `infrastructure/`

1. **`domain/` (Pure Rust):**
   * Entities: `ContainerSummary`, `ContainerDetail`, `ImageSummary`, `VolumeSummary`, `ColimaProfile`, `LogEntry`.
   * Traits (Ports): `DockerRepository`, `ColimaRepository`.
   * Errors: `DomainError` enum.
   * *Constraint:* Zero imports from `gpui`, `bollard`, or `tokio`.
2. **`infrastructure/` (Adapters):**
   * `DockerClient`: Implements `DockerRepository` using `bollard` over Unix socket.
   * `ColimaCli`: Implements `ColimaRepository` via `std::process::Command` (`colima`).
   * `SocketResolver`: Resolves `~/.colima/<profile>/docker.sock`.
3. **`services/` (Application Layer):**
   * `ContainerService`, `VmService`, `SystemService`.
   * Orchestrates repositories, manages ring-buffered log streams, and emits state updates via bounded channels.
4. **`ui/` (Presentation Layer):**
   * GPUI views and reusable components.
   * Strictly consumes immutable snapshots from `AppState` and dispatches commands to services.

---

## 4. Functional Requirements

### 4.1 Phase 1 — MVP (Core Management)

| ID | Feature | Description | Acceptance Criteria |
|---|---|---|---|
| **FR-01** | **Colima Profile & Socket Discovery** | Auto-detect Colima profiles and their Unix sockets in `~/.colima/<profile>/docker.sock`. | App connects automatically on launch; shows a clear "Colima Stopped / Not Found" state if socket is missing. |
| **FR-02** | **Colima VM Controls** | Topbar status indicator (`Running`, `Stopped`, `Starting`) with `Start`, `Stop`, and `Restart` actions. | Clicking `Start` runs `colima start <profile>` asynchronously and refreshes container list once the socket becomes reachable. |
| **FR-03** | **Container List View** | Displays all containers (running & stopped) with Name, Image, Status Badge, Ports, and Created Time. | Updates on manual refresh, action completion, or periodic background poll/event stream. Supports search/filter by name or image. |
| **FR-04** | **Container Lifecycle Actions** | Per-container actions: `Start`, `Stop`, `Restart`, `Pause`/`Unpause`, and `Remove` (with confirmation for running containers). | Actions execute via `ContainerService` without freezing the UI; errors surface as non-intrusive toast/banner alerts. |
| **FR-05** | **Clickable Port Links** | Format exposed host ports (e.g., `8080:80` → clickable `localhost:8080`). | Clicking opens the URL in the default macOS browser. |

### 4.2 Phase 2 — Logs & Inspection

| ID | Feature | Description | Acceptance Criteria |
|---|---|---|---|
| **FR-06** | **Live Log Viewer** | Stream `stdout` and `stderr` logs for a selected container using `bollard`. | Uses a capped ring buffer (default: 5,000 lines/container) to keep memory flat. Supports Auto-Follow toggle, Clear, and Copy All. |
| **FR-07** | **Log Filtering & Timestamps** | Filter streamed logs by substring or regex, and toggle RFC3339 timestamps. | Filtering operates instantaneously on the in-memory ring buffer without restarting the stream. |
| **FR-08** | **Container Inspector** | Tabbed or side-panel view showing Environment Variables, Volume Mounts, Network/IPs, Command, and Labels. | Individual env var values can be copied with one click. |

### 4.3 Phase 3 — Developer Helpers

| ID | Feature | Description | Acceptance Criteria |
|---|---|---|---|
| **FR-09** | **Compose Stack Grouping** | Group containers by the `com.docker.compose.project` label. | Users can collapse/expand stacks and start/stop all containers in a project with one click. |
| **FR-10** | **Quick Terminal Exec** | Open a container shell in the user's configured macOS terminal (Terminal.app, iTerm2, Ghostty). | Spawns `docker exec -it <id> /bin/sh` (falling back to `/bin/bash` if preferred). |
| **FR-11** | **Images & Disk Cleanup** | View local images/volumes and total disk usage with one-click prune buttons. | Confirmation dialog before pruning stopped containers, dangling images, or unused volumes. |
| **FR-12** | **Port Conflict Hint** | Detect bind-address errors when starting a container. | Displays a clear message indicating which host port is already in use. |

---

## 5. Non-Functional Requirements

* **NFR-01 — Concurrency Safety:** `bollard` runs on a single dedicated Tokio runtime thread; GPUI receives state snapshots via bounded channels (`async-channel` or `tokio::sync::watch`).
* **NFR-02 — Graceful Failure:** If Colima crashes or stops while the app is open, active log streams cancel cleanly and the UI transitions to the "VM Stopped" state without panicking.
* **NFR-03 — Security & Privacy:** Zero telemetry, zero external network calls (other than opening clicked `localhost` ports in the browser).
* **NFR-04 — Testability:** Core `services/` must be unit-testable using mock implementations of `DockerRepository` and `ColimaRepository`.

---

## 6. Out of Scope (v1.0)

* Embedded full terminal/PTY emulator (delegated to native macOS terminal apps).
* Full Kubernetes / Helm cluster management.
* Remote Docker host management over SSH/TLS.
* Image building / Dockerfile editor.

---

## 7. Milestones

1. **M1 — Domain & Infrastructure:** Cargo workspace setup, `domain/` models/traits, `socket_resolver`, and `colima_cli`.
2. **M2 — Docker Client & Services:** `bollard` integration, `ContainerService`, `VmService`, unit tests with mocks.
3. **M3 — GPUI Shell & MVP UI:** Main window, sidebar, topbar VM status, Container List, lifecycle actions, clickable ports.
4. **M4 — Logs & Inspector:** Ring-buffered log streaming, search/filter, inspector panel.
5. **M5 — Helpers & Polish:** Compose grouping, terminal exec helper, image/volume prune view, release packaging.