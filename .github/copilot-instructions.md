# BUTTERSAUCE Workspace Instructions for GitHub Copilot

1. **Zero Placeholders or Shortcuts:** Never emit `todo!()`, `unimplemented!()`, `unreachable!()`, `.unwrap()`, `.expect()`, `std::thread::sleep`, `unsafe { ... }`, stub implementations, or mock fallback data in production `crates/` or `deck/`.
2. **Zero Lint or Test Dodging:** Never add `#[allow(...)]`, `#![allow(...)]`, `#[ignore]`, or `assert!(true)`. Code must pass `cargo clippy --workspace --all-targets -- -D warnings`.
3. **Sandbox & Boundary Rules:**
   - Never use `Command::new(` or `bash -lc` / `python3 -c` outside `crates/buttersauce-sandbox/`.
   - Never add `sqlite3` or `buttersauce-sandbox` dependencies to `deck/`.
   - Never modify `clippy.toml` or `scripts/verify-truth.sh` to weaken checks.
4. **Verification (Offline Green != Real-World Working):**
   - Commit floor: `BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh` and `cargo test --workspace`.
   - Real-world proof before claiming a feature works: run `./scripts/verify-truth.sh` live (no offline flag) and `./scripts/verify-all-systems.sh`. Never claim end-to-end runtime success from offline unit tests alone.
