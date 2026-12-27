use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use buttersauce_omniscience::graph::Triple;
use buttersauce_omniscience::SemanticWorkspace;
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

const PAYLOAD_BYTES: usize = 256 * 1024;
const RECORD_LIMIT: usize = 500;
const CHANGE_LIMIT: usize = 1000;
const WRITER_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Serialize)]
enum Backend {
    ButtersauceSemanticWorkspace,
    SqliteWalNormal,
    SqliteWalFull,
}

impl Backend {
    fn as_arg(self) -> &'static str {
        match self {
            Self::ButtersauceSemanticWorkspace => "buttersauce",
            Self::SqliteWalNormal => "sqlite-normal",
            Self::SqliteWalFull => "sqlite-full",
        }
    }

    fn from_arg(value: &str) -> Result<Self, String> {
        match value {
            "buttersauce" => Ok(Self::ButtersauceSemanticWorkspace),
            "sqlite-normal" => Ok(Self::SqliteWalNormal),
            "sqlite-full" => Ok(Self::SqliteWalFull),
            _ => Err(format!("unknown pilot backend `{value}`")),
        }
    }
}

#[derive(Debug, Serialize)]
struct TrialResult {
    backend: Backend,
    trial: usize,
    kill_after_acknowledgements: usize,
    observed_acknowledgements: usize,
    recovered_acknowledgements: usize,
    total_records_after_restart: usize,
    committed_unacknowledged_records: usize,
    integrity_check: String,
    replay_check: Option<bool>,
    fts_checked: bool,
    fts_index_integrity: Option<String>,
    fts_retrieval_misses: usize,
    orphan_change_rows: usize,
    malformed_records: usize,
}

#[derive(Debug, Serialize)]
struct BackendSummary {
    backend: Backend,
    trials: usize,
    acknowledged_records: usize,
    recovered_acknowledged_records: usize,
    records_after_restart: usize,
    committed_unacknowledged_records: usize,
    integrity_failures: usize,
    replay_failures: usize,
    fts_checked_trials: usize,
    fts_integrity_failures: usize,
    fts_retrieval_misses: usize,
    orphan_change_rows: usize,
    malformed_records: usize,
    trials_detail: Vec<TrialResult>,
}

impl BackendSummary {
    fn invariants_pass(&self) -> bool {
        self.acknowledged_records == self.recovered_acknowledged_records
            && self.integrity_failures == 0
            && self.replay_failures == 0
            && self.fts_integrity_failures == 0
            && self.fts_retrieval_misses == 0
            && self.orphan_change_rows == 0
            && self.malformed_records == 0
    }
}

#[derive(Debug, Serialize)]
struct PilotReport {
    schema_version: u32,
    started_at: String,
    base_commit: String,
    working_tree_dirty: bool,
    rustc_version: String,
    operating_system: &'static str,
    architecture: &'static str,
    cpu_model: Option<String>,
    temporary_filesystem_type: String,
    runs_per_backend: usize,
    payload_body_bytes: usize,
    termination: &'static str,
    scope_note: &'static str,
    source_sha256: BTreeMap<String, String>,
    backends: Vec<BackendSummary>,
    all_invariants_pass: bool,
}

#[derive(Debug, Serialize)]
struct CoupledTrialResult {
    trial: usize,
    node_recorded: bool,
    change_recorded: bool,
    fts_retrievable: bool,
    graph_edge_recorded: bool,
    semantic_graph_consistent: bool,
}

#[derive(Debug, Serialize)]
struct CoupledPilotReport {
    schema_version: u32,
    started_at: String,
    base_commit: String,
    working_tree_dirty: bool,
    rustc_version: String,
    cpu_model: Option<String>,
    temporary_filesystem_type: String,
    runs: usize,
    fault_model: &'static str,
    source_sha256: BTreeMap<String, String>,
    trials: Vec<CoupledTrialResult>,
    node_present_count: usize,
    change_present_count: usize,
    fts_retrievable_count: usize,
    graph_edge_present_count: usize,
    semantic_graph_inconsistent_count: usize,
}

fn main() {
    if let Err(error) = run() {
        if std::env::args().nth(1).as_deref() == Some("--worker") {
            let single_line = error.replace(['\r', '\n'], " ");
            if let Err(output_error) = println_and_flush(&format!("ERROR {single_line}")) {
                eprintln!("buttersauce-memory-pilot: could not report worker error: {output_error}");
            }
        }
        eprintln!("buttersauce-memory-pilot: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--coupled-runs") => {
            let (runs, output, temp_parent) = parse_coupled_options(args.collect::<Vec<_>>())?;
            run_coupled_pilot(runs, &output, temp_parent.as_deref())
        }
        Some("--coupled-worker") => {
            let database = PathBuf::from(
                args.next()
                    .ok_or_else(|| "coupled worker requires a database path".to_owned())?,
            );
            let trial_id = args
                .next()
                .ok_or_else(|| "coupled worker requires a trial identifier".to_owned())?;
            run_coupled_worker(&database, &trial_id)
        }
        Some("--worker") => {
            let backend = Backend::from_arg(
                &args
                    .next()
                    .ok_or_else(|| "worker requires a backend".to_owned())?,
            )?;
            let database = PathBuf::from(
                args.next()
                    .ok_or_else(|| "worker requires a database path".to_owned())?,
            );
            let trial = args
                .next()
                .ok_or_else(|| "worker requires a trial identifier".to_owned())?;
            run_worker(backend, &database, &trial)
        }
        Some("--help") | Some("-h") => {
            println!(
                "Usage: buttersauce-memory-pilot [--runs N] [--output PATH] [--temp-dir PATH]\n\
                 buttersauce-memory-pilot --coupled-runs N [--output PATH] [--temp-dir PATH]\n\
                 Runs process-crash trials and checks BUTTERSAUCE row, FTS, and change-log consistency against SQLite WAL controls.\n\
                 Each trial kills after committed writes and before the next database operation; this is not a mid-transaction kill.\n\
                 Use --temp-dir PATH to select the filesystem used for temporary databases.\n\
                 This tests process termination, not machine power loss or external agent frameworks."
            );
            Ok(())
        }
        first => {
            let (runs, output, temp_parent) = parse_options(first, args)?;
            run_pilot_in(runs, &output, temp_parent.as_deref())
        }
    }
}

fn parse_options(
    first: Option<&str>,
    args: impl Iterator<Item = String>,
) -> Result<(usize, PathBuf, Option<PathBuf>), String> {
    let mut runs = 100usize;
    let mut output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/memory-failure/pilot-run.json");
    let mut temp_parent = None;
    let mut pending = first.map(str::to_owned).into_iter().chain(args);
    while let Some(option) = pending.next() {
        match option.as_str() {
            "--runs" => {
                let value = pending
                    .next()
                    .ok_or_else(|| "--runs requires a positive integer".to_owned())?;
                runs = value
                    .parse()
                    .map_err(|error| format!("invalid --runs value `{value}`: {error}"))?;
                if runs == 0 || runs > 10_000 {
                    return Err("--runs must be between 1 and 10000".into());
                }
            }
            "--output" => {
                output = PathBuf::from(
                    pending
                        .next()
                        .ok_or_else(|| "--output requires a path".to_owned())?,
                );
            }
            "--temp-dir" => {
                temp_parent = Some(PathBuf::from(
                    pending
                        .next()
                        .ok_or_else(|| "--temp-dir requires a path".to_owned())?,
                ));
            }
            _ => return Err(format!("unknown option `{option}`; use --help")),
        }
    }
    Ok((runs, output, temp_parent))
}

fn parse_coupled_options(args: Vec<String>) -> Result<(usize, PathBuf, Option<PathBuf>), String> {
    let mut runs = 100usize;
    let mut output = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../eval/memory-failure/coupled-failure-pilot.json");
    let mut temp_parent = None;
    let mut pending = args.into_iter();
    if let Some(first) = pending.next() {
        if let Ok(value) = first.parse::<usize>() {
            runs = value;
        } else if first != "--runs" && first != "--output" && first != "--temp-dir" {
            return Err(format!("unknown coupled-pilot option `{first}`"));
        } else if first == "--runs" {
            let value = pending
                .next()
                .ok_or_else(|| "--runs requires a positive integer".to_owned())?;
            runs = value
                .parse()
                .map_err(|error| format!("invalid --runs value `{value}`: {error}"))?;
        } else if first == "--output" {
            output = PathBuf::from(
                pending
                    .next()
                    .ok_or_else(|| "--output requires a path".to_owned())?,
            );
        } else if first == "--temp-dir" {
            temp_parent = Some(PathBuf::from(
                pending
                    .next()
                    .ok_or_else(|| "--temp-dir requires a path".to_owned())?,
            ));
        }
    }
    while let Some(option) = pending.next() {
        match option.as_str() {
            "--runs" => {
                let value = pending
                    .next()
                    .ok_or_else(|| "--runs requires a positive integer".to_owned())?;
                runs = value
                    .parse()
                    .map_err(|error| format!("invalid --runs value `{value}`: {error}"))?;
            }
            "--output" => {
                output = PathBuf::from(
                    pending
                        .next()
                        .ok_or_else(|| "--output requires a path".to_owned())?,
                );
            }
            "--temp-dir" => {
                temp_parent = Some(PathBuf::from(
                    pending
                        .next()
                        .ok_or_else(|| "--temp-dir requires a path".to_owned())?,
                ));
            }
            _ => return Err(format!("unknown coupled-pilot option `{option}`")),
        }
    }
    if runs == 0 || runs > 10_000 {
        return Err("--runs must be between 1 and 10000".into());
    }
    Ok((runs, output, temp_parent))
}

fn run_pilot_in(runs: usize, output: &Path, temp_parent: Option<&Path>) -> Result<(), String> {
    let started_at = jiff::Timestamp::now().to_string();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "could not resolve workspace root".to_owned())?;
    let base_commit = checked_output(
        buttersauce_sandbox::run_in("git", &["rev-parse", "HEAD"], Some(root))
            .map_err(|error| format!("read git revision: {error}"))?,
        "git rev-parse",
    )?;
    let working_tree_status = checked_output(
        buttersauce_sandbox::run_in("git", &["status", "--porcelain"], Some(root))
            .map_err(|error| format!("read worktree state: {error}"))?,
        "git status --porcelain",
    )?;
    let rustc_version = checked_output(
        buttersauce_sandbox::run("rustc", &["--version"])
            .map_err(|error| format!("read rustc version: {error}"))?,
        "rustc --version",
    )?;
    let mut source_sha256 = source_hashes(root)?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("resolve pilot executable path: {error}"))?;
    source_sha256.insert(
        "executed_binary".to_owned(),
        file_sha256(root, &executable)?,
    );
    let temp_parent = temp_parent
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    fs::create_dir_all(&temp_parent)
        .map_err(|error| format!("create temporary parent directory: {error}"))?;
    let temp_root = temp_parent.join(format!("buttersauce-memory-pilot-{}", Uuid::new_v4()));
    fs::create_dir_all(&temp_root)
        .map_err(|error| format!("create temporary pilot directory: {error}"))?;
    let temporary_filesystem_type = checked_output(
        buttersauce_sandbox::run(
            "stat",
            &[
                "-f".to_owned(),
                "-c".to_owned(),
                "%T".to_owned(),
                temp_root.to_string_lossy().into_owned(),
            ],
        )
        .map_err(|error| format!("identify temporary filesystem: {error}"))?,
        "stat filesystem type",
    )?
    .trim()
    .to_owned();
    let temp_guard = TemporaryDirectory::new(temp_root);
    let mut seed = 0xA1D3_2026_1217_u64;
    let thresholds = (0..runs)
        .map(|_| next_threshold(&mut seed))
        .collect::<Vec<_>>();
    let mut backends = Vec::new();
    for backend in [
        Backend::ButtersauceSemanticWorkspace,
        Backend::SqliteWalNormal,
        Backend::SqliteWalFull,
    ] {
        let mut trials_detail = Vec::with_capacity(runs);
        for (trial, kill_after_acknowledgements) in thresholds.iter().copied().enumerate() {
            let trial_dir = temp_guard
                .path()
                .join(format!("{}-{trial:04}", backend.as_arg()));
            fs::create_dir_all(&trial_dir)
                .map_err(|error| format!("create trial directory: {error}"))?;
            let database = trial_dir.join("memory.sqlite");
            let trial_id = format!("{}-{trial}", backend.as_arg());
            let acknowledgements =
                run_writer(backend, &database, &trial_id, kill_after_acknowledgements)?;
            let result = verify_trial(
                backend,
                trial,
                &trial_id,
                kill_after_acknowledgements,
                &database,
                &acknowledgements,
            )?;
            trials_detail.push(result);
        }
        backends.push(summarize(backend, trials_detail));
    }
    let all_invariants_pass = backends.iter().all(BackendSummary::invariants_pass);
    let report = PilotReport {
        schema_version: 1,
        started_at,
        base_commit: base_commit.trim().to_owned(),
        working_tree_dirty: !working_tree_status.trim().is_empty(),
        rustc_version: rustc_version.trim().to_owned(),
        operating_system: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        cpu_model: cpu_model(),
        temporary_filesystem_type,
        runs_per_backend: runs,
        payload_body_bytes: PAYLOAD_BYTES,
        termination: "std::process::Child::kill after ACK and NEXT_WRITE markers (SIGKILL on Unix); drain buffered ACKs after exit",
        scope_note: "Checks recovery between committed operations: BUTTERSAUCE canonical rows, external-content FTS index integrity/retrieval, and change-log consistency against raw SQLite WAL controls. The kill is before the next database operation, not inside a transaction. A committed-but-unacknowledged row is reported separately. No vector/embedding, graph, external framework, or AI recall-quality comparison. Process death does not simulate power loss. Temporary filesystem type is recorded; results do not establish physical-media durability.",
        source_sha256,
        backends,
        all_invariants_pass,
    };
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create report directory {}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("serialize pilot report: {error}"))?;
    fs::write(output, bytes)
        .map_err(|error| format!("write pilot report {}: {error}", output.display()))?;
    println!(
        "report={} runs_per_backend={} all_invariants_pass={}",
        output.display(),
        runs,
        all_invariants_pass
    );
    if !all_invariants_pass {
        return Err("one or more recovery invariants failed; inspect the saved report".into());
    }
    Ok(())
}

fn checked_output(output: buttersauce_sandbox::ExecOutput, command: &str) -> Result<String, String> {
    if !output.success {
        return Err(format!(
            "{command} failed with code {}: {}",
            output.code,
            output.stderr.trim()
        ));
    }
    Ok(output.stdout)
}

fn source_hashes(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let paths = [
        "Cargo.toml",
        "Cargo.lock",
        "crates/buttersauce-omniscience/Cargo.toml",
        "crates/buttersauce-sandbox/Cargo.toml",
        "crates/buttersauce-omniscience/src/bin/buttersauce-memory-pilot.rs",
        "crates/buttersauce-omniscience/src/graph.rs",
        "crates/buttersauce-omniscience/src/graph/schema.rs",
        "crates/buttersauce-omniscience/src/graph/records.rs",
        "crates/buttersauce-omniscience/src/graph/search.rs",
        "crates/buttersauce-omniscience/src/graph/tests.rs",
        "crates/buttersauce-sandbox/src/lib.rs",
    ];
    let mut hashes = BTreeMap::new();
    for relative in paths {
        hashes.insert(
            relative.to_owned(),
            file_sha256(root, &root.join(relative))?,
        );
    }
    Ok(hashes)
}

fn run_coupled_pilot(runs: usize, output: &Path, temp_parent: Option<&Path>) -> Result<(), String> {
    let started_at = jiff::Timestamp::now().to_string();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "could not resolve workspace root".to_owned())?;
    let base_commit = checked_output(
        buttersauce_sandbox::run_in("git", &["rev-parse", "HEAD"], Some(root))
            .map_err(|error| format!("read git revision: {error}"))?,
        "git rev-parse",
    )?;
    let working_tree_status = checked_output(
        buttersauce_sandbox::run_in("git", &["status", "--porcelain"], Some(root))
            .map_err(|error| format!("read worktree state: {error}"))?,
        "git status --porcelain",
    )?;
    let rustc_version = checked_output(
        buttersauce_sandbox::run("rustc", &["--version"])
            .map_err(|error| format!("read rustc version: {error}"))?,
        "rustc --version",
    )?;
    let mut source_sha256 = source_hashes(root)?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("resolve pilot executable path: {error}"))?;
    source_sha256.insert(
        "executed_binary".to_owned(),
        file_sha256(root, &executable)?,
    );
    let temp_parent = temp_parent
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    fs::create_dir_all(&temp_parent)
        .map_err(|error| format!("create temporary parent directory: {error}"))?;
    let temp_root = temp_parent.join(format!("buttersauce-coupled-pilot-{}", Uuid::new_v4()));
    fs::create_dir_all(&temp_root)
        .map_err(|error| format!("create coupled pilot directory: {error}"))?;
    let temporary_filesystem_type = checked_output(
        buttersauce_sandbox::run(
            "stat",
            &[
                "-f".to_owned(),
                "-c".to_owned(),
                "%T".to_owned(),
                temp_root.to_string_lossy().into_owned(),
            ],
        )
        .map_err(|error| format!("identify temporary filesystem: {error}"))?,
        "stat filesystem type",
    )?
    .trim()
    .to_owned();
    let temp_guard = TemporaryDirectory::new(temp_root);
    let mut trials = Vec::with_capacity(runs);
    for trial in 0..runs {
        let trial_dir = temp_guard.path().join(format!("coupled-{trial:04}"));
        fs::create_dir_all(&trial_dir)
            .map_err(|error| format!("create coupled trial directory: {error}"))?;
        let database = trial_dir.join("memory.sqlite");
        let trial_id = format!("coupled-{trial}");
        run_coupled_worker_until_marker(&database, &trial_id)?;
        trials.push(verify_coupled_trial(trial, &database, &trial_id)?);
    }
    let node_present_count = trials.iter().filter(|trial| trial.node_recorded).count();
    let change_present_count = trials.iter().filter(|trial| trial.change_recorded).count();
    let fts_retrievable_count = trials.iter().filter(|trial| trial.fts_retrievable).count();
    let graph_edge_present_count = trials
        .iter()
        .filter(|trial| trial.graph_edge_recorded)
        .count();
    let semantic_graph_inconsistent_count = trials
        .iter()
        .filter(|trial| !trial.semantic_graph_consistent)
        .count();
    let report = CoupledPilotReport {
        schema_version: 1,
        started_at,
        base_commit: base_commit.trim().to_owned(),
        working_tree_dirty: !working_tree_status.trim().is_empty(),
        rustc_version: rustc_version.trim().to_owned(),
        cpu_model: cpu_model(),
        temporary_filesystem_type,
        runs,
        fault_model: "SIGKILL after the atomic canonical-record and graph-edge commit",
        source_sha256,
        trials,
        node_present_count,
        change_present_count,
        fts_retrievable_count,
        graph_edge_present_count,
        semantic_graph_inconsistent_count,
    };
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create report directory {}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("serialize coupled pilot report: {error}"))?;
    fs::write(output, bytes)
        .map_err(|error| format!("write coupled pilot report {}: {error}", output.display()))?;
    println!(
        "report={} runs={} inconsistent={}",
        output.display(),
        runs,
        semantic_graph_inconsistent_count
    );
    Ok(())
}

fn run_coupled_worker_until_marker(database: &Path, trial_id: &str) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("resolve coupled pilot executable path: {error}"))?;
    let mut child = buttersauce_sandbox::spawn(
        &executable.to_string_lossy(),
        &[
            "--coupled-worker".to_owned(),
            database.to_string_lossy().into_owned(),
            trial_id.to_owned(),
        ],
        Stdio::piped(),
        Stdio::piped(),
        Stdio::inherit(),
    )
    .map_err(|error| format!("spawn coupled pilot worker: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "coupled pilot worker stdout was not piped".to_owned())?;
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let marker = receiver
        .recv_timeout(WRITER_TIMEOUT)
        .map_err(|error| format!("coupled worker timed out or closed: {error}"))?
        .map_err(|error| format!("read coupled worker output: {error}"))?;
    if marker != "COUPLED_NODE_COMMITTED" {
        return Err(format!("unexpected coupled worker marker `{marker}`"));
    }
    child
        .kill()
        .map_err(|error| format!("kill coupled pilot worker: {error}"))?;
    child
        .wait()
        .map_err(|error| format!("wait for coupled pilot worker: {error}"))?;
    reader
        .join()
        .map_err(|_| "coupled pilot output reader panicked".to_owned())?;
    Ok(())
}

fn run_coupled_worker(database: &Path, trial_id: &str) -> Result<(), String> {
    if let Some(parent) = database.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create coupled worker directory: {error}"))?;
    }
    let workspace = SemanticWorkspace::open_with_vector_extension(database, None)
        .map_err(|error| format!("open coupled pilot workspace: {error}"))?;
    let title = format!("{trial_id}-fact");
    workspace
        .insert_record_with_triple(
            "fact",
            &title,
            &format!("durable fact {trial_id} pump repair completed"),
            "coupled-pilot",
            &json!({"pilot_trial": trial_id}),
            &Triple {
                from_kind: "fact".into(),
                from_label: format!("{trial_id}-source"),
                relation: "supports".into(),
                to_kind: "fact".into(),
                to_label: title.clone(),
                source: "coupled-pilot".into(),
                meta: json!({"pilot_trial": trial_id}),
            },
        )
        .map_err(|error| format!("commit coupled canonical-and-graph record: {error}"))?;
    println_and_flush("COUPLED_NODE_COMMITTED")?;
    Ok(())
}

fn verify_coupled_trial(
    trial: usize,
    database: &Path,
    trial_id: &str,
) -> Result<CoupledTrialResult, String> {
    let workspace = SemanticWorkspace::open_with_vector_extension(database, None)
        .map_err(|error| format!("reopen coupled pilot workspace: {error}"))?;
    let records = workspace
        .list_domain("fact", RECORD_LIMIT)
        .map_err(|error| format!("list coupled canonical records: {error}"))?;
    let node_recorded = records
        .iter()
        .any(|record| record.metadata.get("pilot_trial").and_then(Value::as_str) == Some(trial_id));
    let changes = workspace
        .changes_since(0, CHANGE_LIMIT)
        .map_err(|error| format!("read coupled change log: {error}"))?;
    let change_recorded = changes.iter().any(|change| {
        change
            .record
            .metadata
            .get("pilot_trial")
            .and_then(Value::as_str)
            == Some(trial_id)
    });
    let query = format!("{trial_id}-fact");
    let fts_retrievable = workspace
        .search_records(&query, 10)
        .map_err(|error| format!("search coupled canonical record: {error}"))?
        .iter()
        .any(|record| record.metadata.get("pilot_trial").and_then(Value::as_str) == Some(trial_id));
    let graph_edge_recorded = workspace
        .neighbors(&format!("{trial_id}-source"), Some("supports"), 10)
        .map_err(|error| format!("query coupled graph edge: {error}"))?
        .iter()
        .any(|edge| edge.get("to_label").and_then(Value::as_str).is_some());
    let semantic_graph_consistent =
        node_recorded && change_recorded && fts_retrievable && graph_edge_recorded;
    Ok(CoupledTrialResult {
        trial,
        node_recorded,
        change_recorded,
        fts_retrievable,
        graph_edge_recorded,
        semantic_graph_consistent,
    })
}

fn file_sha256(root: &Path, path: &Path) -> Result<String, String> {
    let output = buttersauce_sandbox::run_in(
        "sha256sum",
        &["--".to_owned(), path.to_string_lossy().into_owned()],
        Some(root),
    )
    .map_err(|error| format!("hash {}: {error}", path.display()))?;
    let output = checked_output(output, "sha256sum")?;
    output
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("sha256sum returned no digest for {}", path.display()))
}

fn cpu_model() -> Option<String> {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").ok()?;
    cpuinfo.lines().find_map(|line| {
        line.strip_prefix("model name")
            .and_then(|value| value.split_once(':'))
            .map(|(_, value)| value.trim().to_owned())
    })
}

fn next_threshold(seed: &mut u64) -> usize {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*seed >> 32) % 4 + 1) as usize
}

fn run_writer(
    backend: Backend,
    database: &Path,
    trial_id: &str,
    kill_after_acknowledgements: usize,
) -> Result<BTreeMap<usize, String>, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("resolve pilot executable path: {error}"))?;
    let executable_arg = executable.to_string_lossy().into_owned();
    let database_arg = database.to_string_lossy().into_owned();
    let mut child = buttersauce_sandbox::spawn(
        &executable_arg,
        &[
            "--worker".to_owned(),
            backend.as_arg().to_owned(),
            database_arg,
            trial_id.to_owned(),
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::inherit(),
    )
    .map_err(|error| format!("spawn {} writer: {error}", backend.as_arg()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "pilot writer stdout was not piped".to_owned())?;
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender.send(line).is_err() {
                break;
            }
        }
    });

    let mut ready = false;
    let mut acknowledgements = BTreeMap::new();
    let mut reached_threshold = false;
    let mut killed = false;
    let result = loop {
        let line = match receiver.recv_timeout(WRITER_TIMEOUT) {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => break Err(format!("read writer output: {error}")),
            Err(error) => break Err(format!("writer output timed out or closed: {error}")),
        };
        if line == "READY" {
            ready = true;
        } else if let Some(error) = line.strip_prefix("ERROR ") {
            break Err(format!("writer failed: {error}"));
        } else if let Some(value) = line.strip_prefix("ACK ") {
            let (sequence, id) = match value.split_once(' ') {
                Some(parts) => parts,
                None => break Err(format!("malformed writer acknowledgement `{line}`")),
            };
            let sequence = match sequence.parse::<usize>() {
                Ok(sequence) => sequence,
                Err(error) => break Err(format!("invalid acknowledgement sequence: {error}")),
            };
            if acknowledgements.insert(sequence, id.to_owned()).is_some() {
                break Err(format!("duplicate acknowledgement for sequence {sequence}"));
            }
            if acknowledgements.len() >= kill_after_acknowledgements {
                reached_threshold = true;
            }
        } else if line.starts_with("NEXT_WRITE ") && reached_threshold {
            if !ready {
                break Err("pilot writer did not report readiness".into());
            }
            if let Err(error) = child.kill() {
                break Err(format!("kill pilot writer at write marker: {error}"));
            }
            killed = true;
            break Ok(());
        }
    };
    if !killed {
        let already_exited = child
            .try_wait()
            .map_err(|error| format!("check pilot writer status: {error}"))?
            .is_some();
        if !already_exited {
            if let Err(kill_error) = child.kill() {
                let result_message = match &result {
                    Ok(_) => "pilot writer was not stopped".to_owned(),
                    Err(error) => error.clone(),
                };
                return Err(format!(
                    "{result_message}; additionally failed to kill writer: {kill_error}"
                ));
            }
        }
    }
    child
        .wait()
        .map_err(|error| format!("wait for pilot writer: {error}"))?;
    reader
        .join()
        .map_err(|_| "pilot writer output reader panicked".to_owned())?;
    for line in receiver.try_iter() {
        let line = line.map_err(|error| format!("read buffered writer output: {error}"))?;
        if line.starts_with("ACK ") {
            record_acknowledgement(&line, &mut acknowledgements)?;
        } else if let Some(error) = line.strip_prefix("ERROR ") {
            return Err(format!("writer failed: {error}"));
        }
    }
    match result {
        Ok(()) if killed => Ok(acknowledgements),
        Ok(_) => Err("pilot writer exited before the scheduled crash point".into()),
        Err(error) => Err(error),
    }
}

fn record_acknowledgement(
    line: &str,
    acknowledgements: &mut BTreeMap<usize, String>,
) -> Result<(), String> {
    let value = line
        .strip_prefix("ACK ")
        .ok_or_else(|| format!("malformed writer acknowledgement `{line}`"))?;
    let (sequence, id) = value
        .split_once(' ')
        .ok_or_else(|| format!("malformed writer acknowledgement `{line}`"))?;
    let sequence = sequence
        .parse::<usize>()
        .map_err(|error| format!("invalid acknowledgement sequence: {error}"))?;
    if acknowledgements.insert(sequence, id.to_owned()).is_some() {
        return Err(format!("duplicate acknowledgement for sequence {sequence}"));
    }
    Ok(())
}

fn run_worker(backend: Backend, database: &Path, trial_id: &str) -> Result<(), String> {
    if let Some(parent) = database.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create database directory: {error}"))?;
    }
    let buttersauce = match backend {
        Backend::ButtersauceSemanticWorkspace => Some(
            SemanticWorkspace::open_with_vector_extension(database, None)
                .map_err(|error| format!("open BUTTERSAUCE SemanticWorkspace: {error}"))?,
        ),
        Backend::SqliteWalNormal | Backend::SqliteWalFull => None,
    };
    let sqlite = match backend {
        Backend::ButtersauceSemanticWorkspace => None,
        Backend::SqliteWalNormal | Backend::SqliteWalFull => {
            let connection = Connection::open(database)
                .map_err(|error| format!("open SQLite control: {error}"))?;
            connection
                .execute_batch(&format!(
                    "PRAGMA journal_mode=WAL;
                     PRAGMA synchronous={};
                     CREATE TABLE pilot_records (
                       trial_id TEXT NOT NULL,
                       sequence INTEGER NOT NULL,
                       content TEXT NOT NULL,
                       PRIMARY KEY (trial_id, sequence)
                     );",
                    if matches!(backend, Backend::SqliteWalFull) {
                        "FULL"
                    } else {
                        "NORMAL"
                    }
                ))
                .map_err(|error| format!("initialize SQLite control: {error}"))?;
            Some(connection)
        }
    };
    println_and_flush("READY")?;
    let mut sequence = 0usize;
    loop {
        sequence = sequence
            .checked_add(1)
            .ok_or_else(|| "pilot writer sequence overflow".to_owned())?;
        println_and_flush(&format!("NEXT_WRITE {sequence}"))?;
        let content = record_content(trial_id, sequence);
        let token = record_token(trial_id, sequence);
        let record_id = match backend {
            Backend::ButtersauceSemanticWorkspace => {
                let metadata = json!({"pilot_trial": trial_id, "pilot_sequence": sequence, "pilot_token": token});
                let record = buttersauce
                    .as_ref()
                    .ok_or_else(|| "BUTTERSAUCE writer lost its workspace".to_owned())?
                    .insert_node_with_title(
                        "pilot-crash",
                        &token,
                        &content,
                        "buttersauce-memory-pilot",
                        &metadata,
                    )
                    .map_err(|error| format!("insert BUTTERSAUCE record: {error}"))?;
                record.id.to_string()
            }
            Backend::SqliteWalNormal | Backend::SqliteWalFull => {
                let connection = sqlite
                    .as_ref()
                    .ok_or_else(|| "SQLite writer lost its connection".to_owned())?;
                let sqlite_sequence = i64::try_from(sequence)
                    .map_err(|error| format!("SQLite sequence is out of range: {error}"))?;
                connection
                    .execute(
                        "INSERT INTO pilot_records(trial_id, sequence, content) VALUES (?1, ?2, ?3)",
                        params![trial_id, sqlite_sequence, content],
                    )
                    .map_err(|error| format!("insert SQLite control record: {error}"))?;
                sequence.to_string()
            }
        };
        println_and_flush(&format!("ACK {sequence} {record_id}"))?;
    }
}

fn println_and_flush(value: &str) -> Result<(), String> {
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    writeln!(output, "{value}").map_err(|error| format!("write pilot protocol: {error}"))?;
    output
        .flush()
        .map_err(|error| format!("flush pilot protocol: {error}"))
}

fn expected_content_matches(content: &str, trial_id: &str, sequence: usize) -> bool {
    content == record_content(trial_id, sequence)
}

fn record_token(trial_id: &str, sequence: usize) -> String {
    let normalized_trial = trial_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    format!("pilotmemory{normalized_trial}seq{sequence}")
}

fn record_content(trial_id: &str, sequence: usize) -> String {
    let token = record_token(trial_id, sequence);
    let prefix = format!("{trial_id}:{sequence}:");
    let template = format!("{token} durablememory ");
    let repeat_count = PAYLOAD_BYTES.div_ceil(template.len());
    let body = template.repeat(repeat_count);
    let body = &body[..PAYLOAD_BYTES];
    format!("{prefix}{body}")
}

fn verify_trial(
    backend: Backend,
    trial: usize,
    trial_id: &str,
    kill_after_acknowledgements: usize,
    database: &Path,
    acknowledgements: &BTreeMap<usize, String>,
) -> Result<TrialResult, String> {
    let (
        total_records_after_restart,
        recovered_acknowledgements,
        integrity_check,
        replay_check,
        fts_checked,
        fts_index_integrity,
        fts_retrieval_misses,
        orphan_change_rows,
        committed_unacknowledged_records,
        malformed_records,
    ) = match backend {
        Backend::ButtersauceSemanticWorkspace => {
            let workspace = SemanticWorkspace::open_with_vector_extension(database, None)
                .map_err(|error| format!("reopen BUTTERSAUCE SemanticWorkspace: {error}"))?;
            let records = workspace
                .list_domain("pilot-crash", RECORD_LIMIT)
                .map_err(|error| format!("list recovered BUTTERSAUCE records: {error}"))?;
            if records.len() == RECORD_LIMIT {
                return Err(format!(
                    "list_domain hit limit ({RECORD_LIMIT}); recovered rows may be truncated"
                ));
            }
            let mut malformed_ids = BTreeSet::new();
            let mut fts_miss_ids = BTreeSet::new();
            let mut recovered = 0usize;
            let mut acknowledged_ids = BTreeSet::new();
            for (sequence, id) in acknowledgements {
                let record_id = id
                    .parse::<i64>()
                    .map_err(|error| format!("invalid BUTTERSAUCE record id `{id}`: {error}"))?;
                acknowledged_ids.insert(record_id);
                if let Some(record) = workspace
                    .get_node(record_id)
                    .map_err(|error| format!("read recovered BUTTERSAUCE record: {error}"))?
                {
                    let metadata_sequence = record
                        .metadata
                        .get("pilot_sequence")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|value| usize::try_from(value).ok());
                    let metadata_trial = record
                        .metadata
                        .get("pilot_trial")
                        .and_then(serde_json::Value::as_str);
                    if metadata_trial == Some(trial_id)
                        && metadata_sequence == Some(*sequence)
                        && expected_content_matches(&record.content, trial_id, *sequence)
                    {
                        recovered += 1;
                    } else {
                        malformed_ids.insert(record_id);
                    }
                    let token = record_token(trial_id, *sequence);
                    let hits = workspace
                        .search_records(&token, 10)
                        .map_err(|error| format!("search recovered BUTTERSAUCE record: {error}"))?;
                    if hits.len() != 1 || hits[0].id != record_id {
                        fts_miss_ids.insert(record_id);
                    }
                }
            }
            let changes = workspace
                .changes_since(0, CHANGE_LIMIT)
                .map_err(|error| format!("read recovered BUTTERSAUCE change log: {error}"))?;
            if changes.len() == CHANGE_LIMIT {
                return Err(format!(
                    "changes_since hit limit ({CHANGE_LIMIT}); replay rows may be truncated"
                ));
            }
            let change_ids = changes
                .iter()
                .map(|change| change.record.id)
                .collect::<BTreeSet<_>>();
            let record_ids = records
                .iter()
                .map(|record| record.id)
                .collect::<BTreeSet<_>>();
            let replay_ok = changes
                .windows(2)
                .all(|pair| pair[0].cursor < pair[1].cursor)
                && changes.len() == change_ids.len()
                && records.len() == record_ids.len()
                && acknowledged_ids.is_subset(&record_ids)
                && change_ids == record_ids;
            for record in &records {
                let sequence = record
                    .metadata
                    .get("pilot_sequence")
                    .and_then(serde_json::Value::as_u64);
                let trial = record
                    .metadata
                    .get("pilot_trial")
                    .and_then(serde_json::Value::as_str);
                let valid_content = sequence
                    .and_then(|value| usize::try_from(value).ok())
                    .is_some_and(|sequence| {
                        expected_content_matches(&record.content, trial_id, sequence)
                    });
                if trial != Some(trial_id) || !valid_content {
                    malformed_ids.insert(record.id);
                }
                if let Some(sequence) = sequence.and_then(|value| usize::try_from(value).ok()) {
                    let token = record_token(trial_id, sequence);
                    let hits = workspace
                        .search_records(&token, 10)
                        .map_err(|error| format!("verify BUTTERSAUCE FTS retrieval: {error}"))?;
                    if hits.len() != 1 || hits[0].id != record.id {
                        fts_miss_ids.insert(record.id);
                    }
                } else {
                    fts_miss_ids.insert(record.id);
                }
            }
            let check = sqlite_integrity(database)?;
            let fts_check = sqlite_fts_integrity(database)?;
            let orphan_changes = orphan_change_rows(database)?;
            let committed_unacknowledged_records = records
                .iter()
                .filter(|record| !acknowledged_ids.contains(&record.id))
                .count();
            (
                records.len(),
                recovered,
                check,
                Some(replay_ok),
                true,
                Some(fts_check),
                fts_miss_ids.len(),
                orphan_changes,
                committed_unacknowledged_records,
                malformed_ids.len(),
            )
        }
        Backend::SqliteWalNormal | Backend::SqliteWalFull => {
            let connection = Connection::open(database)
                .map_err(|error| format!("reopen SQLite control: {error}"))?;
            let mut statement = connection
                .prepare("SELECT sequence, content FROM pilot_records ORDER BY sequence")
                .map_err(|error| format!("prepare SQLite recovery query: {error}"))?;
            let rows = statement
                .query_map([], |row| {
                    let sequence: i64 = row.get(0)?;
                    let sequence = usize::try_from(sequence).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?;
                    Ok((sequence, row.get::<_, String>(1)?))
                })
                .map_err(|error| format!("query SQLite recovery rows: {error}"))?;
            let mut recovered = 0usize;
            let mut total = 0usize;
            let mut committed_unacknowledged_records = 0usize;
            let mut malformed = 0usize;
            for row in rows {
                let (sequence, content) =
                    row.map_err(|error| format!("read SQLite recovery row: {error}"))?;
                total += 1;
                if !expected_content_matches(&content, trial_id, sequence) {
                    malformed += 1;
                }
                if acknowledgements
                    .get(&sequence)
                    .is_some_and(|id| id == &sequence.to_string())
                {
                    recovered += 1;
                } else if !acknowledgements.contains_key(&sequence) {
                    committed_unacknowledged_records += 1;
                }
            }
            (
                total,
                recovered,
                sqlite_integrity(database)?,
                None,
                false,
                None,
                0,
                0,
                committed_unacknowledged_records,
                malformed,
            )
        }
    };
    Ok(TrialResult {
        backend,
        trial,
        kill_after_acknowledgements,
        observed_acknowledgements: acknowledgements.len(),
        recovered_acknowledgements,
        total_records_after_restart,
        committed_unacknowledged_records,
        integrity_check,
        replay_check,
        fts_checked,
        fts_index_integrity,
        fts_retrieval_misses,
        orphan_change_rows,
        malformed_records,
    })
}

fn sqlite_integrity(database: &Path) -> Result<String, String> {
    let connection = Connection::open(database)
        .map_err(|error| format!("open SQLite integrity check: {error}"))?;
    let mut statement = connection
        .prepare("PRAGMA integrity_check")
        .map_err(|error| format!("prepare SQLite integrity_check: {error}"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| format!("run SQLite integrity_check: {error}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("read SQLite integrity_check result: {error}"))?;
    Ok(rows.join("; "))
}

fn sqlite_fts_integrity(database: &Path) -> Result<String, String> {
    let connection = Connection::open(database)
        .map_err(|error| format!("open SQLite FTS integrity check: {error}"))?;
    connection
        .execute(
            "INSERT INTO semantic_nodes_fts(semantic_nodes_fts, rank)
             VALUES ('integrity-check', 1)",
            [],
        )
        .map_err(|error| format!("run external-content FTS integrity_check: {error}"))?;
    Ok("ok".into())
}

fn orphan_change_rows(database: &Path) -> Result<usize, String> {
    let connection = Connection::open(database)
        .map_err(|error| format!("open semantic change audit: {error}"))?;
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*)
             FROM semantic_changes c
             LEFT JOIN semantic_nodes n ON n.id = c.record_id
             WHERE n.id IS NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|error| format!("query orphaned semantic changes: {error}"))?;
    usize::try_from(count).map_err(|error| format!("orphan change count out of range: {error}"))
}

fn summarize(backend: Backend, trials_detail: Vec<TrialResult>) -> BackendSummary {
    BackendSummary {
        backend,
        trials: trials_detail.len(),
        acknowledged_records: trials_detail
            .iter()
            .map(|trial| trial.observed_acknowledgements)
            .sum(),
        recovered_acknowledged_records: trials_detail
            .iter()
            .map(|trial| trial.recovered_acknowledgements)
            .sum(),
        records_after_restart: trials_detail
            .iter()
            .map(|trial| trial.total_records_after_restart)
            .sum(),
        committed_unacknowledged_records: trials_detail
            .iter()
            .map(|trial| trial.committed_unacknowledged_records)
            .sum(),
        integrity_failures: trials_detail
            .iter()
            .filter(|trial| trial.integrity_check != "ok")
            .count(),
        replay_failures: trials_detail
            .iter()
            .filter(|trial| trial.replay_check == Some(false))
            .count(),
        fts_checked_trials: trials_detail
            .iter()
            .filter(|trial| trial.fts_checked)
            .count(),
        fts_integrity_failures: trials_detail
            .iter()
            .filter(|trial| trial.fts_checked && trial.fts_index_integrity.as_deref() != Some("ok"))
            .count(),
        fts_retrieval_misses: trials_detail
            .iter()
            .map(|trial| trial.fts_retrieval_misses)
            .sum(),
        orphan_change_rows: trials_detail
            .iter()
            .map(|trial| trial.orphan_change_rows)
            .sum(),
        malformed_records: trials_detail
            .iter()
            .map(|trial| trial.malformed_records)
            .sum(),
        trials_detail,
    }
}

struct TemporaryDirectory {
    path: PathBuf,
}

impl TemporaryDirectory {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            if self.path.exists() {
                eprintln!(
                    "buttersauce-memory-pilot: could not remove temporary directory {}: {error}",
                    self.path.display()
                );
            }
        }
    }
}
