# reliability-eval

Experimental, BUTTERSAUCE-independent Rust library and CLI for checking evidence
manifests and replaying scenarios through an adapter.

## Quickstart

The checked-in example contains a synthetic evidence artifact and a manifest
that cites its SHA-256. From the BUTTERSAUCE workspace root, verify it with:

```sh
cargo run -p reliability-eval -- \
  --manifest crates/reliability-eval/examples/quickstart/manifest.json \
  --sha256 872feeacf4d48bdeaccc8a22aad8a4776f331daac94e4a20a2d853009bfe4d24
```

After extracting this directory as a standalone repository, use:

```sh
cargo run -- \
  --manifest examples/quickstart/manifest.json \
  --sha256 872feeacf4d48bdeaccc8a22aad8a4776f331daac94e4a20a2d853009bfe4d24
```

The expected manifest hash must come from a trusted source separate from the
manifest being checked. Computing a digest and immediately passing it back
does not authenticate the manifest. The CLI verifies the manifest digest,
artifact digests, measured-claim references, and declared evidence assertions.

## Library surface

- `verify_manifest` checks the externally supplied digest and ensures each
  artifact resolves beneath the evidence root, rejects duplicate artifact
  paths, and verifies each content digest.
- Schema-v2 `ClaimEvidence::Measured` requires a sample-count assertion that
  resolves to a positive integer in a cited artifact, verified artifact
  references, and machine-checkable assertions against cited JSON values.
  Assertions use JSON Pointers and support equality and numeric ordering.
  `ClaimEvidence::Guess` records a basis without claiming measurements.
- `ScenarioExecutor` provides reset and execute operations; `replay_twice`
  compares output digests. The adapter implements the scenario's declared
  fault behavior.

## Evidence status

- **MEASURED:** manifest digest, artifact digest, traversal rejection, claim
  validation, numeric evidence assertions, and deterministic/nondeterministic
  replay tests pass.
- **MEASURED:** the WorldState 30-round comparison report uses schema-v2
  assertions for its reader count, measured ratios, and confidence bounds; the
  verifier rejects a claim when a cited value fails its assertion.
- **MEASURED:** this crate does not yet execute faults itself, integrate an
  BUTTERSAUCE adapter, or compare its results with Promptfoo, Inspect AI, or Langfuse.
- **GUESS:** its value versus those tools remains unproven until a shared
  scenario corpus and fair adapter-based trial are run.
- **LIMITATION:** assertions establish that selected artifact fields satisfy
  declared predicates; they do not prove the prose claim is complete,
  causally valid, or based on an unbiased experiment. The manifest digest must
  still be obtained through a trusted channel.
