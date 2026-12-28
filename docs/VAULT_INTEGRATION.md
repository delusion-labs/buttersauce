# Companion Integration: `buttersauce-vault` (`bsv` / `buttersauce-vaultd`)

**Pinned `buttersauce-vault` contract commit:** `e0cd752` (`docs/AUTHZ_MODEL.md`)
**Pin enforcement status:** **Documented only (not runtime-checked)** — `bsv status --json` currently returns semantic `"version": "1.0.0"` without a git commit SHA. Once `StatusJson` emits a build commit field, `vault.rs` can enforce `PINNED_BSV_COMMIT` at runtime.

Buttersauce includes a built-in Credential Key Vault (Linux Secret Service with `0600` headless fallback) for BYOM API keys. For stronger credential isolation where sandboxed agent subprocesses **never hold real secrets in memory or environment variables**, Buttersauce integrates directly with the companion **`buttersauce-vault`** phantom-token broker (`bsv` CLI + `buttersauce-vaultd` daemon).

## Hard IDE Boundary Rules (`e0cd752`)

1. **Zero passphrase handling in the IDE:**
   - The IDE never prompts for, stores, pipes via stdin, or sends `vault_passphrase`.
   - `buttersauce-sandbox` unconditionally scrubs `BSV_PASSPHRASE`, `BSV_SSH_PASSPHRASE`, `BSV_EXPORT_PASSPHRASE`, and `BSV_IMPORT_VALUE` from every `bsv` subprocess, closes `stdin` (`Stdio::null()`), rejects `run_async_stdin("bsv", ...)`, and detaches any inherited controlling terminal (`/dev/tty`) via `setsid()` so `bsv` cannot prompt even if the IDE was launched from a terminal.
2. **Read-only status & run lifecycle only:**
   - `buttersauce-sandbox` restricts IDE invocations of `bsv` to `status`, `drill`, and `run`.
   - `init`, `unlock`, `lock`, `import`, `import-github-app`, `rm`, `vault` (export/restore), `approver`, `enroll`, `policy`, `license`, and `list` are rejected by the sandbox and must be run by the user in the `bsv` CLI outside the IDE.
3. **Strict `/usr/bin/bsv` resolution in packaged mode:**
   - Packaged mode matches `bsv-core::paths::packaged()` (`BSV_SYSTEM=1` or `BSV_HOME` unset with `/usr/bin/buttersauce-vaultd` present). In packaged mode, `buttersauce-sandbox` resolves **only** `/usr/bin/bsv` (never `PATH`, `~/.local/bin`, or developer build directories).
4. **Honest denials, zero plaintext env fallback:**
   - Every broker denial, daemon error, or drill failure is surfaced verbatim in the API response and Settings UI. The IDE never falls back to plaintext environment variables for brokered secrets.
5. **Vault-side follow-up required for race-free packaged drill:**
   - In `buttersauce-vault` `e0cd752`, `bsv drill` does not yet provide a `--no-unlock` flag (`crates/bsv/src/cli.rs` + `drill.rs`). The IDE intentionally avoids a racy `Status`-then-`drill` pre-check; env scrubbing + `setsid()` prevent any prompt or unlock today, while clean refusal semantics require adding `bsv drill --no-unlock` in `buttersauce-vault`.

## CLI & API Endpoints

```bash
# Check companion vault status alongside bwrap, Ollama, and vec0.so:
./target/release/buttersauce-ctl doctor

# Query broker posture via authenticated Hive API:
curl -H "Authorization: Bearer $BUTTERSAUCE_BUS_SECRET" \
  http://127.0.0.1:7855/api/hive/settings/vault-broker

# Trigger offline phantom-token + tripwire drill via authenticated Hive API:
curl -X POST -H "Authorization: Bearer $BUTTERSAUCE_BUS_SECRET" \
  http://127.0.0.1:7855/api/hive/settings/vault-broker/drill
```

## Security Floor

- Packaged `buttersauce-vault` (`_bsvault` privilege separation) requires **`bubblewrap >= 0.12.0`** (`CVE-2026-87766`, shipped on Debian 13+). Stock Ubuntu 24.04 (`0.9.0`) and 22.04 (`0.6.1`) report `meets_floor: false` honestly in both `doctor` and Settings.
