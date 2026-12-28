# Companion Integration: `buttersauce-vault` (`bsv` / `buttersauce-vaultd`)

Buttersauce includes a built-in Credential Key Vault (Linux Secret Service with `0600` headless fallback) for BYOM API keys. For stronger credential isolation where sandboxed agent subprocesses **never hold real secrets in memory or environment variables**, Buttersauce integrates directly with the companion **`buttersauce-vault`** phantom-token broker (`bsv` CLI + `buttersauce-vaultd` daemon).

## How the Integration Works

1. **Strict sandbox allowlist (`crates/buttersauce-sandbox`):**
   - `bsv` is resolved strictly from pinned binary directories (`/usr/bin/bsv`, `/usr/local/bin/bsv`, `/opt/buttersauce-vault/bin/bsv`, `~/.local/bin/bsv`, or sibling `~/buttersauce-vault/target/release/bsv`).
   - Zero raw `Command::new` calls outside `buttersauce-sandbox`.
2. **Zero-secret status probing (`GET /api/hive/settings/vault-broker` & `buttersauce-ctl doctor`):**
   - Calls `bsv status --json` and parses only operational posture (`daemon`, `version`, `status`, `initialized`, `unlocked`, `bubblewrap.version`, `bubblewrap.meets_floor`, `audit.rows`, `audit.tip_prefix`, `license_tier`, `siem_enabled`).
   - Raw secrets, passphrases, and private keys never cross into `buttersauce-hive` or `buttersauce-deck`.
3. **Offline Containment Drill (`POST /api/hive/settings/vault-broker/drill` & Settings UI):**
   - Runs `bsv drill` offline (built-in `drill.bsv.test` / `evil.bsv.test` hosts — zero public DNS) from **Settings → Models & Keys → Phantom-Token Broker**, proving phantom-token swap + tripwire socket unlink + PID-tree kill live.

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
