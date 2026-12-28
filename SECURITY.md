# Security Policy

## Architectural Security Boundaries

BUTTERSAUCE is designed as a **local-first, fail-closed** Linux desktop agent:

- **Subprocess & Sandbox Containment (`crates/buttersauce-sandbox`):** All production subprocess execution is routed through `crates/buttersauce-sandbox`, which enforces binary allowlists, rejects inline shell invocations (`-c` / `-lc`), and runs untrusted/MCP/workspace tools inside Bubblewrap (`bwrap`) with unprivileged user namespace isolation. Default tool runs also pass `--unshare-net`. Challenge `#7` requires host **`bubblewrap >= 0.12.0`** (`CVE-2026-87766`). `buttersauce-ctl doctor` warns when the host package is older.
- **Canonicalized Workspace Boundaries:** File tools and `CodeDiff` worktree actions canonicalize target paths against allowed workspace roots before invoking `git` or mutating files (returning HTTP `400` on out-of-root escapes).
- **Local-Only Fail-Closed Mode (`BUTTERSAUCE_LOCAL_ONLY=1`):** Blocks outbound cloud LLM calls, external map tile fetches, and external research requests at the Rust backend/IPC layer.
- **Authenticated Local IPC:** Unix blackboard (`run/buttersauce.sock`) and HTTP/SSE gateway (`127.0.0.1:7855`) enforce constant-time Bearer token comparison (`BUTTERSAUCE_BUS_SECRET`). Isolated README runs may bind `127.0.0.1:17855` instead.
- **`SKILL.md` network manifest:** Import accepts only `network: none` or `network: loopback`. `none` matches the default `--unshare-net` tool path. `loopback` is stored with the skill recipe; sandbox `allow_net=true` keeps the **host** network namespace rather than a loopback-only jail, so host `127.0.0.1` services remain reachable. Hive API routes still require `BUTTERSAUCE_BUS_SECRET`.
- **Vision Privacy Firewall (`frame_firewall.rs`):** Camera and screen frames are gated behind explicit source allowlists (`camera` | `screen`) and opt-in cloud vision controls.

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities.
Report vulnerabilities privately via **GitHub Private Vulnerability Reporting** on this repository (`Security` -> `Advisories` -> `Report a vulnerability`, using the structured submission form).

Include:
- Affected crate/binary and commit hash
- Reproduction steps or proof-of-concept
- Expected vs. actual boundary behavior

We will acknowledge reports within 72 hours and coordinate a fix prior to public disclosure.

