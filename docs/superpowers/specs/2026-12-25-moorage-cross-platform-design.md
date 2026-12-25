# Moorage: cross-platform design (approved in chat, 2026-12-25)

**Intent:** one lightweight Docker manager for macOS, Linux and Windows, no longer tied to Colima.
Renamed from "Tiny Colima Manager" to **Moorage**.

## Engines per OS
| OS | Engines listed | Start/stop | Installer |
|---|---|---|---|
| macOS | Colima profiles; Docker Desktop / OrbStack if running | Colima only | `.dmg` |
| Linux | system `dockerd`; rootless; Docker Desktop if present | `systemctl` (system one asks for the password via polkit) | `.deb`, `.tar.gz` |
| Windows | Docker Engine inside each WSL 2 distro (no Docker Desktop needed); Docker Desktop pipe if present | `service docker start|stop` inside the distro | portable `.zip`, setup `.exe` via Inno Setup |

Engines the app did not create (Docker Desktop, OrbStack) are connect-only.

## Approaches considered (Windows transport)
1. **`wsl.exe --exec docker system dial-stdio` behind a private named pipe** — chosen: no network port, no extra installs.
2. `dockerd` on `tcp://127.0.0.1:2375` — simple, but any local process gets root in the distro. Rejected.
3. `npiperelay` — third-party install. Rejected.

## Constraints
- Releases are built by GitHub Actions on a `v*` tag (added by the user after approval). The user tests Linux and Windows on their own machines.
- Built and checked from an x86_64 Mac: Linux in a container; Windows is compile-checked only and cannot be run here.
- Unchanged: zero telemetry, no external network calls, destructive actions behind confirmation.

## Non-goals
AppImage (needs a tool from GitHub), code signing, remote Docker hosts, Kubernetes.
