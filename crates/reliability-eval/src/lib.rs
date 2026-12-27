use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClaimEvidence {
    Measured {
        sample_count: EvidenceAssertion,
        artifacts: Vec<String>,
        assertions: Vec<EvidenceAssertion>,
    },
    Guess {
        basis: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssertionOperator {
    Equals,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceAssertion {
    pub artifact: String,
    pub pointer: String,
    pub operator: AssertionOperator,
    pub expected: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub statement: String,
    pub evidence: ClaimEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunManifest {
    pub schema_version: u32,
    pub run_id: String,
    pub source_revision: Option<String>,
    pub artifacts: Vec<Artifact>,
    pub claims: Vec<Claim>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedManifest {
    pub manifest: RunManifest,
    pub manifest_sha256: String,
    pub verified_artifacts: HashSet<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("manifest SHA-256 must contain exactly 64 hexadecimal characters")]
    InvalidDigest,
    #[error("manifest SHA-256 does not match the supplied trusted digest")]
    ManifestHashMismatch,
    #[error("manifest JSON is invalid: {0}")]
    InvalidManifest(#[from] serde_json::Error),
    #[error("artifact referenced by an assertion is not valid JSON: {path}: {source}")]
    AssertionArtifactInvalidJson {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("unsupported manifest schema version {0}")]
    UnsupportedSchema(u32),
    #[error("manifest run_id must not be empty")]
    EmptyRunId,
    #[error("artifact path is empty or not a safe relative path: {0}")]
    UnsafeArtifactPath(String),
    #[error("artifact path is duplicated in the manifest: {0}")]
    DuplicateArtifactPath(String),
    #[error("artifact is missing or unreadable: {path}: {source}")]
    ArtifactRead {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("artifact resolves outside the evidence root: {0}")]
    ArtifactOutsideRoot(String),
    #[error("artifact SHA-256 must contain exactly 64 hexadecimal characters: {0}")]
    InvalidArtifactDigest(String),
    #[error("artifact content hash does not match manifest: {0}")]
    ArtifactHashMismatch(String),
    #[error(transparent)]
    Claims(#[from] ClaimError),
    #[error("could not resolve evidence root: {0}")]
    EvidenceRoot(#[source] std::io::Error),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClaimError {
    #[error("claim id and statement must not be empty")]
    EmptyClaim,
    #[error("claim id is duplicated: {0}")]
    DuplicateId(String),
    #[error("measured claim sample-count assertion must be a positive integer: {0}")]
    MeasuredWithoutSamples(String),
    #[error("measured claim must cite at least one verified artifact: {0}")]
    MeasuredWithoutEvidence(String),
    #[error("claim cites an artifact that is not verified: {claim_id}: {path}")]
    UnverifiedArtifact { claim_id: String, path: String },
    #[error("guess claim must state its basis: {0}")]
    GuessWithoutBasis(String),
    #[error("measured claim must include at least one evidence assertion: {0}")]
    MeasuredWithoutAssertions(String),
    #[error("assertion artifact is not cited by its measured claim: {claim_id}: {path}")]
    AssertionArtifactNotCited { claim_id: String, path: String },
    #[error("assertion JSON pointer does not resolve to a value: {claim_id}: {path}{pointer}")]
    AssertionPointerNotFound {
        claim_id: String,
        path: String,
        pointer: String,
    },
    #[error("numeric assertion requires JSON numbers: {claim_id}: {path}{pointer}")]
    AssertionRequiresNumbers {
        claim_id: String,
        path: String,
        pointer: String,
    },
    #[error("evidence assertion failed: {claim_id}: {path}{pointer} expected {expected}, found {actual}")]
    AssertionFailed {
        claim_id: String,
        path: String,
        pointer: String,
        expected: String,
        actual: String,
    },
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

pub fn verify_manifest(
    bytes: &[u8],
    expected_sha256: &str,
    evidence_root: &Path,
) -> Result<VerifiedManifest, VerifyError> {
    if !valid_digest(expected_sha256) {
        return Err(VerifyError::InvalidDigest);
    }
    let manifest_sha256 = sha256_hex(bytes);
    if !manifest_sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(VerifyError::ManifestHashMismatch);
    }

    let manifest: RunManifest = serde_json::from_slice(bytes)?;
    if manifest.schema_version != 2 {
        return Err(VerifyError::UnsupportedSchema(manifest.schema_version));
    }
    if manifest.run_id.trim().is_empty() {
        return Err(VerifyError::EmptyRunId);
    }

    let root = evidence_root
        .canonicalize()
        .map_err(VerifyError::EvidenceRoot)?;
    let mut assertion_artifacts = HashSet::new();
    for claim in &manifest.claims {
        if let ClaimEvidence::Measured {
            sample_count,
            assertions,
            ..
        } = &claim.evidence
        {
            assertion_artifacts.insert(sample_count.artifact.as_str());
            assertion_artifacts.extend(
                assertions
                    .iter()
                    .map(|assertion| assertion.artifact.as_str()),
            );
        }
    }
    let mut verified_artifacts = HashSet::with_capacity(manifest.artifacts.len());
    let mut assertion_documents = HashMap::new();
    for artifact in &manifest.artifacts {
        validate_relative_path(&artifact.path)?;
        if !verified_artifacts.insert(artifact.path.clone()) {
            return Err(VerifyError::DuplicateArtifactPath(artifact.path.clone()));
        }
        if !valid_digest(&artifact.sha256) {
            return Err(VerifyError::InvalidArtifactDigest(artifact.path.clone()));
        }

        let path = root.join(&artifact.path);
        let canonical_path = path
            .canonicalize()
            .map_err(|source| VerifyError::ArtifactRead {
                path: artifact.path.clone(),
                source,
            })?;
        if !canonical_path.starts_with(&root) {
            return Err(VerifyError::ArtifactOutsideRoot(artifact.path.clone()));
        }
        let content = fs::read(&canonical_path).map_err(|source| VerifyError::ArtifactRead {
            path: artifact.path.clone(),
            source,
        })?;
        if !sha256_hex(&content).eq_ignore_ascii_case(&artifact.sha256) {
            return Err(VerifyError::ArtifactHashMismatch(artifact.path.clone()));
        }
        if assertion_artifacts.contains(artifact.path.as_str()) {
            let document = serde_json::from_slice(&content).map_err(|source| {
                VerifyError::AssertionArtifactInvalidJson {
                    path: artifact.path.clone(),
                    source,
                }
            })?;
            assertion_documents.insert(artifact.path.clone(), document);
        }
    }

    validate_claims(&manifest.claims, &verified_artifacts)?;
    validate_claim_assertions(&manifest.claims, &assertion_documents)?;
    Ok(VerifiedManifest {
        manifest,
        manifest_sha256,
        verified_artifacts,
    })
}

pub fn validate_claims(
    claims: &[Claim],
    verified_artifacts: &HashSet<String>,
) -> Result<(), ClaimError> {
    let mut ids = HashSet::with_capacity(claims.len());
    for claim in claims {
        if claim.id.trim().is_empty() || claim.statement.trim().is_empty() {
            return Err(ClaimError::EmptyClaim);
        }
        if !ids.insert(claim.id.as_str()) {
            return Err(ClaimError::DuplicateId(claim.id.clone()));
        }
        match &claim.evidence {
            ClaimEvidence::Measured {
                sample_count,
                artifacts,
                assertions,
            } => {
                if sample_count.operator != AssertionOperator::Equals
                    || !matches!(sample_count.expected.as_u64(), Some(1..))
                {
                    return Err(ClaimError::MeasuredWithoutSamples(claim.id.clone()));
                }
                if artifacts.is_empty() {
                    return Err(ClaimError::MeasuredWithoutEvidence(claim.id.clone()));
                }
                if assertions.is_empty() {
                    return Err(ClaimError::MeasuredWithoutAssertions(claim.id.clone()));
                }
                for path in artifacts {
                    if !verified_artifacts.contains(path) {
                        return Err(ClaimError::UnverifiedArtifact {
                            claim_id: claim.id.clone(),
                            path: path.clone(),
                        });
                    }
                }
                for assertion in assertions {
                    if !artifacts.contains(&assertion.artifact) {
                        return Err(ClaimError::AssertionArtifactNotCited {
                            claim_id: claim.id.clone(),
                            path: assertion.artifact.clone(),
                        });
                    }
                }
                if !artifacts.contains(&sample_count.artifact) {
                    return Err(ClaimError::AssertionArtifactNotCited {
                        claim_id: claim.id.clone(),
                        path: sample_count.artifact.clone(),
                    });
                }
            }
            ClaimEvidence::Guess { basis } if basis.trim().is_empty() => {
                return Err(ClaimError::GuessWithoutBasis(claim.id.clone()));
            }
            ClaimEvidence::Guess { .. } => {}
        }
    }
    Ok(())
}

fn validate_claim_assertions(
    claims: &[Claim],
    documents: &HashMap<String, serde_json::Value>,
) -> Result<(), ClaimError> {
    for claim in claims {
        let ClaimEvidence::Measured {
            sample_count,
            assertions,
            ..
        } = &claim.evidence
        else {
            continue;
        };
        validate_assertion(claim, sample_count, documents)?;
        for assertion in assertions {
            validate_assertion(claim, assertion, documents)?;
        }
    }
    Ok(())
}

fn validate_assertion(
    claim: &Claim,
    assertion: &EvidenceAssertion,
    documents: &HashMap<String, serde_json::Value>,
) -> Result<(), ClaimError> {
    let document =
        documents
            .get(&assertion.artifact)
            .ok_or_else(|| ClaimError::UnverifiedArtifact {
                claim_id: claim.id.clone(),
                path: assertion.artifact.clone(),
            })?;
    let actual = document.pointer(&assertion.pointer).ok_or_else(|| {
        ClaimError::AssertionPointerNotFound {
            claim_id: claim.id.clone(),
            path: assertion.artifact.clone(),
            pointer: assertion.pointer.clone(),
        }
    })?;
    let matches = match assertion.operator {
        AssertionOperator::Equals => actual == &assertion.expected,
        AssertionOperator::LessThan
        | AssertionOperator::LessThanOrEqual
        | AssertionOperator::GreaterThan
        | AssertionOperator::GreaterThanOrEqual => {
            let (Some(actual), Some(expected)) = (actual.as_f64(), assertion.expected.as_f64())
            else {
                return Err(ClaimError::AssertionRequiresNumbers {
                    claim_id: claim.id.clone(),
                    path: assertion.artifact.clone(),
                    pointer: assertion.pointer.clone(),
                });
            };
            match assertion.operator {
                AssertionOperator::LessThan => actual < expected,
                AssertionOperator::LessThanOrEqual => actual <= expected,
                AssertionOperator::GreaterThan => actual > expected,
                AssertionOperator::GreaterThanOrEqual => actual >= expected,
                AssertionOperator::Equals => false,
            }
        }
    };
    if matches {
        return Ok(());
    }
    Err(ClaimError::AssertionFailed {
        claim_id: claim.id.clone(),
        path: assertion.artifact.clone(),
        pointer: assertion.pointer.clone(),
        expected: format!("{:?} {}", assertion.operator, assertion.expected),
        actual: actual.to_string(),
    })
}

fn validate_relative_path(path: &str) -> Result<(), VerifyError> {
    let candidate = Path::new(path);
    if path.trim().is_empty()
        || candidate.is_absolute()
        || candidate.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(VerifyError::UnsafeArtifactPath(path.to_owned()));
    }
    Ok(())
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FaultInjection {
    FailBeforeEffect,
    FailAfterEffect,
    DropResponse,
    CorruptResponse,
    RestartBetweenOperations,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scenario {
    pub id: String,
    pub seed: u64,
    pub input: Vec<u8>,
    pub fault: Option<FaultInjection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayComparison {
    pub scenario_id: String,
    pub input_sha256: String,
    pub first_output_sha256: String,
    pub replay_output_sha256: String,
    pub deterministic: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError<E: Display + std::fmt::Debug> {
    #[error("scenario reset failed before initial execution: {0}")]
    InitialReset(E),
    #[error("scenario execution failed on initial run: {0}")]
    Initial(E),
    #[error("scenario reset failed before replay: {0}")]
    ReplayReset(E),
    #[error("scenario execution failed during replay: {0}")]
    Replay(E),
    #[error("scenario id must not be empty")]
    EmptyScenarioId,
}

pub trait ScenarioExecutor {
    type Error: Display + std::fmt::Debug;

    fn reset(&mut self, scenario: &Scenario) -> Result<(), Self::Error>;

    fn execute(&mut self, scenario: &Scenario) -> Result<Vec<u8>, Self::Error>;
}

pub fn replay_twice<E: ScenarioExecutor>(
    executor: &mut E,
    scenario: &Scenario,
) -> Result<ReplayComparison, ReplayError<E::Error>> {
    if scenario.id.trim().is_empty() {
        return Err(ReplayError::EmptyScenarioId);
    }
    executor
        .reset(scenario)
        .map_err(ReplayError::InitialReset)?;
    let first = executor.execute(scenario).map_err(ReplayError::Initial)?;
    executor.reset(scenario).map_err(ReplayError::ReplayReset)?;
    let replay = executor.execute(scenario).map_err(ReplayError::Replay)?;
    let first_output_sha256 = sha256_hex(&first);
    let replay_output_sha256 = sha256_hex(&replay);
    Ok(ReplayComparison {
        scenario_id: scenario.id.clone(),
        input_sha256: sha256_hex(&scenario.input),
        deterministic: first_output_sha256 == replay_output_sha256,
        first_output_sha256,
        replay_output_sha256,
    })
}

pub fn read_manifest(path: &Path) -> Result<Vec<u8>, std::io::Error> {
    fs::read(path)
}

pub fn manifest_evidence_root(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempEvidenceRoot(PathBuf);

    impl TempEvidenceRoot {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let path = std::env::temp_dir()
                .join(format!("reliability-eval-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap_or_else(|error| {
                panic!("could not create test evidence directory: {error}")
            });
            Self(path)
        }
    }

    impl Drop for TempEvidenceRoot {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("could not remove test evidence directory: {error}");
            }
        }
    }

    struct RepeatedExecutor {
        outputs: Vec<Vec<u8>>,
        calls: usize,
    }

    impl ScenarioExecutor for RepeatedExecutor {
        type Error = std::io::Error;

        fn reset(&mut self, _scenario: &Scenario) -> Result<(), Self::Error> {
            Ok(())
        }

        fn execute(&mut self, _scenario: &Scenario) -> Result<Vec<u8>, Self::Error> {
            let output = self.outputs.get(self.calls).cloned().ok_or_else(|| {
                std::io::Error::other("test executor received an unexpected invocation")
            })?;
            self.calls += 1;
            Ok(output)
        }
    }

    fn sample_manifest() -> RunManifest {
        let artifact = br#"{"sample_count":100,"median_ns":12.5,"label":"latency"}"#;
        RunManifest {
            schema_version: 2,
            run_id: "run-001".to_owned(),
            source_revision: Some("abc123".to_owned()),
            artifacts: vec![Artifact {
                path: "round.json".to_owned(),
                sha256: sha256_hex(artifact),
            }],
            claims: vec![Claim {
                id: "latency".to_owned(),
                statement: "Median latency was measured.".to_owned(),
                evidence: ClaimEvidence::Measured {
                    sample_count: EvidenceAssertion {
                        artifact: "round.json".to_owned(),
                        pointer: "/sample_count".to_owned(),
                        operator: AssertionOperator::Equals,
                        expected: serde_json::json!(100),
                    },
                    artifacts: vec!["round.json".to_owned()],
                    assertions: vec![EvidenceAssertion {
                        artifact: "round.json".to_owned(),
                        pointer: "/median_ns".to_owned(),
                        operator: AssertionOperator::LessThan,
                        expected: serde_json::json!(15.0),
                    }],
                },
            }],
        }
    }

    fn sample_artifact() -> &'static [u8] {
        br#"{"sample_count":100,"median_ns":12.5,"label":"latency"}"#
    }

    #[test]
    fn verifies_manifest_digest_artifact_and_measured_claim() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let bytes = serde_json::to_vec(&sample_manifest())
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        let verified = verify_manifest(&bytes, &sha256_hex(&bytes), &root.0)
            .unwrap_or_else(|error| panic!("valid evidence rejected: {error}"));
        assert_eq!(verified.verified_artifacts.len(), 1);
        assert_eq!(verified.manifest.run_id, "run-001");
    }

    #[test]
    fn rejects_changed_artifact_even_when_manifest_digest_is_valid() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), b"changed")
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let bytes = serde_json::to_vec(&sample_manifest())
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::ArtifactHashMismatch(path)) if path == "round.json"
        ));
    }

    #[test]
    fn rejects_numeric_assertion_against_non_numeric_json_value() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let mut manifest = sample_manifest();
        let ClaimEvidence::Measured { assertions, .. } = &mut manifest.claims[0].evidence else {
            panic!("sample claim should be measured");
        };
        assertions[0].pointer = "/label".to_owned();
        assertions[0].expected = serde_json::json!(15);
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::Claims(
                ClaimError::AssertionRequiresNumbers {
                    claim_id,
                    pointer,
                    ..
                }
            )) if claim_id == "latency" && pointer == "/label"
        ));
    }

    #[test]
    fn rejects_artifact_paths_that_escape_the_evidence_root() {
        let root = TempEvidenceRoot::new();
        let mut manifest = sample_manifest();
        manifest.artifacts[0].path = "../outside.json".to_owned();
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::UnsafeArtifactPath(path)) if path == "../outside.json"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_that_escape_the_evidence_root() {
        let root = TempEvidenceRoot::new();
        let outside = TempEvidenceRoot::new();
        fs::write(outside.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        std::os::unix::fs::symlink(outside.0.join("round.json"), root.0.join("linked.json"))
            .unwrap_or_else(|error| panic!("could not create test symlink: {error}"));
        let mut manifest = sample_manifest();
        manifest.artifacts[0].path = "linked.json".to_owned();
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::ArtifactOutsideRoot(path)) if path == "linked.json"
        ));
    }

    #[test]
    fn rejects_duplicate_artifact_paths() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let mut manifest = sample_manifest();
        manifest.artifacts.push(manifest.artifacts[0].clone());
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::DuplicateArtifactPath(path)) if path == "round.json"
        ));
    }

    #[test]
    fn rejects_measured_claim_when_artifact_value_does_not_meet_assertion() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let mut manifest = sample_manifest();
        let ClaimEvidence::Measured { assertions, .. } = &mut manifest.claims[0].evidence else {
            panic!("sample claim should be measured");
        };
        assertions[0].expected = serde_json::json!(10.0);
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::Claims(ClaimError::AssertionFailed {
                claim_id,
                path,
                pointer,
                ..
            })) if claim_id == "latency" && path == "round.json" && pointer == "/median_ns"
        ));
    }

    #[test]
    fn rejects_sample_count_that_disagrees_with_its_evidence() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let mut manifest = sample_manifest();
        let ClaimEvidence::Measured { sample_count, .. } = &mut manifest.claims[0].evidence else {
            panic!("sample claim should be measured");
        };
        sample_count.expected = serde_json::json!(99);
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::Claims(ClaimError::AssertionFailed {
                claim_id,
                pointer,
                ..
            })) if claim_id == "latency" && pointer == "/sample_count"
        ));
    }

    #[test]
    fn rejects_measured_claim_with_missing_json_pointer() {
        let root = TempEvidenceRoot::new();
        fs::write(root.0.join("round.json"), sample_artifact())
            .unwrap_or_else(|error| panic!("could not write test evidence: {error}"));
        let mut manifest = sample_manifest();
        let ClaimEvidence::Measured { assertions, .. } = &mut manifest.claims[0].evidence else {
            panic!("sample claim should be measured");
        };
        assertions[0].pointer = "/missing".to_owned();
        let bytes = serde_json::to_vec(&manifest)
            .unwrap_or_else(|error| panic!("could not serialize test manifest: {error}"));
        assert!(matches!(
            verify_manifest(&bytes, &sha256_hex(&bytes), &root.0),
            Err(VerifyError::Claims(ClaimError::AssertionPointerNotFound {
                claim_id,
                pointer,
                ..
            })) if claim_id == "latency" && pointer == "/missing"
        ));
    }

    #[test]
    fn rejects_measured_claim_without_verified_artifacts() {
        let claims = sample_manifest().claims;
        assert_eq!(
            validate_claims(&claims, &HashSet::new()),
            Err(ClaimError::UnverifiedArtifact {
                claim_id: "latency".to_owned(),
                path: "round.json".to_owned()
            })
        );
    }

    #[test]
    fn rejects_measured_claim_without_assertions() {
        let mut claims = sample_manifest().claims;
        let ClaimEvidence::Measured { assertions, .. } = &mut claims[0].evidence else {
            panic!("sample claim should be measured");
        };
        assertions.clear();
        let verified_artifacts = HashSet::from(["round.json".to_owned()]);
        assert_eq!(
            validate_claims(&claims, &verified_artifacts),
            Err(ClaimError::MeasuredWithoutAssertions("latency".to_owned()))
        );
    }

    #[test]
    fn permits_guess_claim_without_treating_it_as_measured() {
        let claims = vec![Claim {
            id: "expected-throughput".to_owned(),
            statement: "The implementation may improve throughput.".to_owned(),
            evidence: ClaimEvidence::Guess {
                basis: "Hypothesis pending comparative runs.".to_owned(),
            },
        }];
        assert_eq!(validate_claims(&claims, &HashSet::new()), Ok(()));
    }

    #[test]
    fn replay_records_deterministic_and_nondeterministic_outputs() {
        let scenario = Scenario {
            id: "fault-case-1".to_owned(),
            seed: 7,
            input: b"request".to_vec(),
            fault: Some(FaultInjection::DropResponse),
        };
        let mut executor = RepeatedExecutor {
            outputs: vec![b"same".to_vec(), b"same".to_vec()],
            calls: 0,
        };
        let replay = replay_twice(&mut executor, &scenario)
            .unwrap_or_else(|error| panic!("replay failed: {error}"));
        assert!(replay.deterministic);

        let mut executor = RepeatedExecutor {
            outputs: vec![b"first".to_vec(), b"second".to_vec()],
            calls: 0,
        };
        let replay = replay_twice(&mut executor, &scenario)
            .unwrap_or_else(|error| panic!("replay failed: {error}"));
        assert!(!replay.deterministic);
    }
}
