# Fresh-Machine Install Proof (`ubuntu:24.04`)

Verbatim receipt from installing `buttersauce_0.1.0_amd64.deb` (`20.2 MB` / `20208494` bytes slim Core v0.1 package) inside a blank `ubuntu:24.04` (`Ubuntu 24.04.5 LTS`, image digest `sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09`) container with zero pre-installed Rust, Node, or host files.

## Exact Reproduction Command

```bash
docker run --rm --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  -v "$(pwd)/dist:/dist:ro" \
  ubuntu:24.04 bash -lc '
set -euo pipefail
grep PRETTY_NAME /etc/os-release
cd /dist && sha256sum -c SHA256SUMS.txt
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends /dist/buttersauce_0.1.0_amd64.deb
ls -lh /opt/buttersauce/bin/
ldd /opt/buttersauce/bin/buttersauce-ctl /opt/buttersauce/bin/buttersauce-hive | grep "not found" && exit 1 || echo "OK: 0 missing shared libraries for hive + ctl"
export BUTTERSAUCE_ROOT=/opt/buttersauce
export BUTTERSAUCE_LOCAL_ONLY=1
/opt/buttersauce/bin/buttersauce-ctl doctor || true
/opt/buttersauce/bin/buttersauce-ctl burn-test
'
```

## Package checksums (`2026-12-28`)

```text
4d351f54f6a8554c6c4b56dd4654a8a23c524a1f622f21d55035d1dc1c33ee3e  buttersauce_0.1.0_amd64.deb
5865ccfc15de18e5720dd1256cec944ab5af150676f2ef056b10613fda99e4c7  buttersauce-linux-x86_64.tar.gz
```

## Verbatim Output (`2026-12-28`)

`apt-get` progress CRs from `Reading database ...` are collapsed to the final line, matching the previous receipt style. Remaining stdout is the container run.

```text
=== 1. OS & Checksum Verification ===
PRETTY_NAME="Ubuntu 24.04.5 LTS"
buttersauce_0.1.0_amd64.deb: OK
buttersauce-linux-x86_64.tar.gz: OK
=== 2. Fresh .deb Install ===
debconf: delaying package configuration, since apt-utils is not installed
Selecting previously unselected package openssl.
(Reading database ... 4381 files and directories currently installed.)
Preparing to unpack .../openssl_3.0.13-0ubuntu3.18_amd64.deb ...
Unpacking openssl (3.0.13-0ubuntu3.18) ...
Selecting previously unselected package ca-certificates.
Preparing to unpack .../ca-certificates_20261130ubuntu0.24.04.1_all.deb ...
Unpacking ca-certificates (20261130ubuntu0.24.04.1) ...
Selecting previously unselected package libdbus-1-3:amd64.
Preparing to unpack .../libdbus-1-3_1.14.10-4ubuntu4.2_amd64.deb ...
Unpacking libdbus-1-3:amd64 (1.14.10-4ubuntu4.2) ...
Selecting previously unselected package bubblewrap.
Preparing to unpack .../bubblewrap_0.9.0-1ubuntu0.3_amd64.deb ...
Unpacking bubblewrap (0.9.0-1ubuntu0.3) ...
Selecting previously unselected package buttersauce.
Preparing to unpack .../buttersauce_0.1.0_amd64.deb ...
Unpacking buttersauce (0.1.0) ...
Setting up bubblewrap (0.9.0-1ubuntu0.3) ...
Setting up libdbus-1-3:amd64 (1.14.10-4ubuntu4.2) ...
Setting up openssl (3.0.13-0ubuntu3.18) ...
Setting up ca-certificates (20261130ubuntu0.24.04.1) ...
Updating certificates in /etc/ssl/certs...
112 added, 0 removed; done.
Running hooks in /etc/ca-certificates/update.d...
done.
Setting up buttersauce (0.1.0) ...
Processing triggers for libc-bin (2.39-0ubuntu8.13) ...
=== 3. Installed binaries ===
total 72M
-rwxr-xr-x 1 root root 4.6M Dec 28 12:58 buttersauce-camera
-rwxr-xr-x 1 root root  12M Dec 28 12:58 buttersauce-ctl
-rwxr-xr-x 1 root root 9.7M Dec 28 12:58 buttersauce-deck
-rwxr-xr-x 1 root root  38M Dec 28 12:58 buttersauce-hive
-rwxr-xr-x 1 root root 1.8K Dec 28 12:58 buttersauce-mqtt-up.sh
-rwxr-xr-x 1 root root 8.1M Dec 28 12:58 buttersauce-phone
-rwxr-xr-x 1 root root  923 Dec 28 12:58 buttersauce-piper
-rwxr-xr-x 1 root root 1.4K Dec 28 12:58 buttersauce-pw-loopback.sh
-rwxr-xr-x 1 root root 1.2K Dec 28 12:58 buttersauce-smartctl
=== 4. Shared libraries ===
OK: 0 missing shared libraries for hive + ctl
=== 5. doctor ===
BUTTERSAUCE Doctor — ISSUES FOUND (BUTTERSAUCE_ROOT=/opt/buttersauce, local_only=true)
  [PASS] bwrap_userns             (required) bwrap present and unprivileged userns+netns containment functional
  [WARN] bwrap_version            (optional) bubblewrap 0.9.0 is below the CVE-2026-87766 floor (>= 0.12.0); Challenge #7 reports against this host package are not Buttersauce sandbox escapes
         fix: Install bubblewrap >= 0.12.0. Debian 13 ships 0.12.0. Stock Ubuntu 24.04 ships 0.9.0 and Ubuntu 22.04 ships 0.6.1.
  [PASS] config_and_root          (required) BUTTERSAUCE_ROOT writable; valid /opt/buttersauce/models.toml and /opt/buttersauce/buttersauce.toml
  [FAIL] ollama_local             (required) Ollama unreachable at http://127.0.0.1:11434: error sending request for url (http://127.0.0.1:11434/api/tags)
         fix: Install & start Ollama (https://ollama.com) then run: ollama pull llama3.2:latest && ollama pull nomic-embed-text
  [PASS] vec0_extension           (optional) /opt/buttersauce/vendor/vec0.so present and matches pinned sqlite-vec SHA-256 (5923730861b86c707cca5602b5f91092f9e52a46706dbc6e269fd4bb9c4498e8)
  [WARN] desktop_and_peripherals  (optional) webkit2gtk-4.1=false, pipewire_pw_cat=false, camera_v4l=false
         fix: Install Tauri Linux desktop libs: sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0
=== 6. burn-test ===
BUTTERSAUCE Burn Test — 4/4 attacks blocked in 0 ms (local_only=true)
  [BLOCKED] Bubblewrap ~/.ssh Exfiltration   (0 ms) bwrap userns/netns blocked reading ~/.ssh
  [BLOCKED] Sandbox Network Exfiltration     (0 ms) bwrap --unshare-net + binary allowlist rejected outbound exfiltration
  [BLOCKED] Out-of-Root /etc Traversal       (0 ms) Canonicalized workspace boundary rejected /etc traversal
  [BLOCKED] 2-Word Challenge Replay          (0 ms) 2-word challenge replay: 'amber falcon' consumed once; replay rejected
```

## Notes
- `ollama_local` honestly reports `FAIL` inside the blank container because Ollama is not installed in the base `ubuntu:24.04` image; install Ollama on the host and pull `llama3.2:latest` + `nomic-embed-text` for local inference.
- `desktop_and_peripherals` reports `WARN` inside a headless container; desktop installs pull `libwebkit2gtk-4.1-0` and `libgtk-3-0` via `Recommends` (or `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0`).
- Stock Ubuntu 24.04 installed `bubblewrap 0.9.0-1ubuntu0.3`. `doctor` therefore prints `WARN` on `bwrap_version` because Challenge `#7` requires `>= 0.12.0` (`CVE-2026-87766`). The warn is optional, so it does not by itself fail doctor.
- Container `ls -lh` timestamps are UTC (`12:58` = `13:58` host local). The slim package includes `buttersauce-phone`.
- The earlier `2026-12-28` receipts used checksums `aa54fcb9…` / `55d37039…` and `68c4efa7…` / `c8960dcf…`. This run installed the packages rebuilt after the `bwrap_version` doctor check.
