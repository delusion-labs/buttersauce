## Summary
- What changed and why?

## Verification Checklist (Required)
- [ ] `BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh` passed
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passed
- [ ] `cargo test --workspace` passed
- [ ] No new `Command::new` outside `crates/buttersauce-sandbox`
- [ ] No `#[allow(dead_code)]`, stubs, or swallowed errors
- [ ] If UI changed: `cd deck && npm run build && npm test` passed

