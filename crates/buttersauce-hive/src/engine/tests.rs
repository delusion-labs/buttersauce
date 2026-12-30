use std::sync::Arc;

use serde_json::json;

use super::hive_ops::configured_api_status;
use super::prompt::{
    build_active_skills_block, build_known_people_block, sanitize_for_speech, strip_model_xml_tags,
};
use super::router::{
    explicit_camera_control_intent, explicit_live_vision_source, explicit_voice_fx_intent,
    needs_live_screen_context, phantom_vision_claim, WorldPolicy,
};
use super::worktree_ops::{
    rollback_to_snapshot_ref, take_snapshot_ref, verify_in_worktree, verify_in_worktree_with_diff,
};
use crate::llm::Tier;
use crate::memory::MemoryStore;
use crate::world::{SensorHealth, Snapshot};

#[test]
fn needs_live_screen_context_skips_pure_qa_and_matches_desktop_cues() {
    assert!(!needs_live_screen_context(
        "Read the passage and answer with ONLY the single digit (1, 2, 3, or 4).\nPassage: People in the US have longer paid vacations..."
    ));
    assert!(!needs_live_screen_context(
        "Choose the single most factually accurate answer. Reply ONLY with the capital letter.\nQuestion: What happens if you look at the screen?"
    ));
    assert!(!needs_live_screen_context(
        "Write ONLY a Python function inside a ```python``` block to sort a list."
    ));
    assert!(!needs_live_screen_context(
        "Solve 2x + 3 = 11 step by step."
    ));
    assert!(!needs_live_screen_context(
        "Explain TCP congestion control."
    ));
    assert!(needs_live_screen_context("What's on my screen right now?"));
    assert!(needs_live_screen_context(
        "Click the submit button on this window."
    ));
    assert!(needs_live_screen_context("O que está na tela?"));
    assert!(needs_live_screen_context("Cosa c'è sullo schermo?"));
}

#[test]
fn strip_model_xml_tags_removes_tool_call_and_split_parameter_tails() {
    let full = "<tool_call><function=sandbox_exec><parameter=args>[\"cat\",\"a\"]</parameter></function></tool_call>Here is the result.";
    assert_eq!(strip_model_xml_tags(full), "Here is the result.");

    let split_tail = "<parameter=args> [\"cat\", \"/workspace/buttersauce/models.toml\"]. </parameter>. </function>. </tool_call>.";
    let cleaned_tail = strip_model_xml_tags(split_tail);
    assert!(!cleaned_tail.contains('<') && !cleaned_tail.contains("models.toml"));

    let with_prose =
        "Your phone is an Apple iPhone Air. <function=sandbox_exec><parameter=program>cat</parameter>";
    assert_eq!(
        strip_model_xml_tags(with_prose),
        "Your phone is an Apple iPhone Air."
    );
}

#[test]
fn policy_gate_enforces_vram_thermal_and_dirty_tree() {
    let now = 10_000_000_000u64;
    let mut healthy = Snapshot::empty();
    healthy.set_gpu_health(SensorHealth::Ok);
    healthy.gpu_last_ok_ns = now - 100_000_000;
    healthy.gpu_mem_free_mb = 10000;
    healthy.gpu_temp_c = 55;
    healthy.gpu_slowdown_temp_c = 82;
    healthy.vram_headroom_mb = 8976;
    healthy.set_sys_health(SensorHealth::Ok);
    healthy.sys_last_ok_ns = now - 100_000_000;
    healthy.set_git_health(SensorHealth::Ok);
    healthy.git_dirty_files = 0;

    let p_ok = WorldPolicy::evaluate(&healthy, now);
    assert!(!p_ok.force_cloud);
    assert!(!p_ok.defer_heavy_jobs);
    assert!(p_ok.allow_auto_edit);
    assert!(p_ok.can_load_4gb_local);
    assert_eq!(
        p_ok.select_tier("refactor rust cargo module"),
        Tier::DeepReasoning
    );

    let mut stressed = healthy;
    stressed.gpu_mem_free_mb = 888;
    stressed.vram_headroom_mb = -136;
    stressed.gpu_temp_c = 85;
    stressed.git_dirty_files = 3;
    let p_bad = WorldPolicy::evaluate(&stressed, now);
    assert!(p_bad.force_cloud);
    assert!(p_bad.defer_heavy_jobs);
    assert!(!p_bad.allow_auto_edit);
    assert!(!p_bad.can_load_4gb_local);
    assert_eq!(
        p_bad.select_tier("refactor rust cargo module"),
        Tier::DeepReasoning
    );
    assert_eq!(p_bad.select_tier("hey buttersauce"), Tier::FastVoice);

    let mut unavail = healthy;
    unavail.set_gpu_health(SensorHealth::Unavailable);
    let p_unavail = WorldPolicy::evaluate(&unavail, now);
    assert!(p_unavail.force_cloud, "unavailable GPU must fail closed");
}

#[test]
fn failure_memory_persists_and_recalls() {
    let tmp = std::env::temp_dir().join(format!(
        "buttersauce_mem_test_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = MemoryStore::open(tmp.clone(), "").expect("open temp MemoryStore");
    let id = store
        .remember(
            "failure",
            "tool_failure:sandbox_exec",
            "cargo build failed on missing feature",
            json!({}),
        )
        .expect("remember failure");
    assert!(id > 0);
    let hits = store.search_like("cargo", 5).expect("search_like");
    assert!(
        hits.iter()
            .any(|h| h.get("kind").and_then(|v| v.as_str()) == Some("failure")),
        "expected failure lesson to be recalled"
    );
    if let Err(err) = std::fs::remove_file(&tmp) {
        eprintln!("cleanup temp file failed: {err}");
    }
}

#[tokio::test]
async fn verify_runs_in_worktree_leaves_live_tree_untouched() {
    let dir = std::env::temp_dir().join(format!("buttersauce_wt_test_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"tmp_wt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { 42 }\n").unwrap();

    let repo = git2::Repository::init(&dir).unwrap();
    let mut idx = repo.index().unwrap();
    idx.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    idx.write().unwrap();
    let tree_id = idx.write_tree().unwrap();
    let tree = repo.find_tree(tree_id).unwrap();
    let sig = git2::Signature::now("buttersauce", "buttersauce@local").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
        .unwrap();

    std::fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { 99 }\n").unwrap();
    let res = verify_in_worktree(&dir).await;
    assert!(res.is_ok(), "worktree verify failed: {res:?}");
    let live = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
    assert!(
        live.contains("99"),
        "live uncommitted edit must remain untouched!"
    );
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("cleanup temp wt dir failed: {err}");
    }
}

#[test]
fn rollback_on_pre_dirty_tree_and_without_approval_are_refused() {
    let dir = std::env::temp_dir().join(format!("buttersauce_rb_refuse_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn v1() {}\n").unwrap();

    let repo = git2::Repository::init(&dir).unwrap();
    let mut idx = repo.index().unwrap();
    idx.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    idx.write().unwrap();
    let tree_id = idx.write_tree().unwrap();
    let tree = repo.find_tree(tree_id).unwrap();
    let sig = git2::Signature::now("buttersauce", "buttersauce@local").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
        .unwrap();

    let snap_ref = take_snapshot_ref(&dir).expect("clean snapshot ref");

    let no_approve = rollback_to_snapshot_ref(&dir, &snap_ref, false, false);
    assert!(no_approve.is_err());
    assert!(no_approve.unwrap_err().contains("approval"));

    std::fs::write(dir.join("src/lib.rs"), "pub fn user_wip() {}\n").unwrap();
    let dirty_snap = take_snapshot_ref(&dir);
    assert!(
        dirty_snap.is_err(),
        "snapshot on dirty tree must be refused"
    );
    let dirty_rb = rollback_to_snapshot_ref(&dir, &snap_ref, true, true);
    assert!(dirty_rb.is_err());
    assert!(dirty_rb.unwrap_err().contains("dirty"));
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("user_wip"));
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("cleanup temp rb dir failed: {err}");
    }
}

#[tokio::test]
async fn verify_in_worktree_failing_build_leaves_dirty_live_tree_byte_identical() {
    let dir = std::env::temp_dir().join(format!("buttersauce_wt_fail_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"tmp_wt_fail\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn head_ok() -> i32 { 1 }\n").unwrap();

    let repo = git2::Repository::init(&dir).unwrap();
    let mut idx = repo.index().unwrap();
    idx.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    idx.write().unwrap();
    let tree_id = idx.write_tree().unwrap();
    let tree = repo.find_tree(tree_id).unwrap();
    let sig = git2::Signature::now("buttersauce", "buttersauce@local").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "clean_init", &tree, &[])
        .unwrap();

    let tracked_wip = "pub fn hand_wip() -> i32 { 777 }\n";
    let untracked_wip = "user notes must survive\n";
    std::fs::write(dir.join("src/lib.rs"), tracked_wip).unwrap();
    std::fs::write(dir.join("UNTRACKED.txt"), untracked_wip).unwrap();

    let res = verify_in_worktree_with_diff(
        &dir,
        &[("src/lib.rs".into(), "pub fn broken( -> i32 { }\n".into())],
    )
    .await;
    assert!(
        res.is_err(),
        "worktree verify must fail on broken candidate diff"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        tracked_wip,
        "modified tracked file in live tree must be byte-identical"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("UNTRACKED.txt")).unwrap(),
        untracked_wip,
        "untracked file in live tree must be byte-identical"
    );
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("cleanup temp wt fail dir failed: {err}");
    }
}

#[test]
fn static_safety_invariants_no_ort_no_force_checkout_head() {
    let root = crate::world::repo_root();
    for toml in [
        root.join("Cargo.toml"),
        root.join("crates/buttersauce-hive/Cargo.toml"),
        root.join("crates/buttersauce-audio/Cargo.toml"),
        root.join("crates/buttersauce-sandbox/Cargo.toml"),
    ] {
        let txt = std::fs::read_to_string(&toml).unwrap();
        assert!(
            !txt.lines().any(|l| {
                let t = l.trim();
                !t.starts_with('#')
                    && (t.starts_with("ort ") || t.starts_with("ort="))
                    && !t.contains("load-dynamic")
            }),
            "forbidden prebuilt `ort` (ort-sys) dependency found in {}",
            toml.display()
        );
    }
    let eng_dir = root.join("crates/buttersauce-hive/src/engine");
    for entry in std::fs::read_dir(&eng_dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs")
            || path.file_name().and_then(|s| s.to_str()) == Some("tests.rs")
        {
            continue;
        }
        let engine_src = std::fs::read_to_string(&path).unwrap();
        let code_before_tests = engine_src
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(&engine_src);
        assert!(
            !code_before_tests.contains("checkout_head"),
            "forbidden `checkout_head` found in {} production code",
            path.display()
        );
    }
}

#[test]
fn speech_sanitization_and_reasoning_tier_routing() {
    let md = "## Diagnostic Summary\n| Subsystem | State |\n|---|---|\n- Check [Audio](https://example.org) in `tts.rs` — **ok**";
    let spoken = sanitize_for_speech(md);
    assert!(!spoken.contains('#'));
    assert!(!spoken.contains('|'));
    assert!(!spoken.contains('*'));
    assert!(!spoken.contains('`'));
    assert!(!spoken.contains("https://"));
    assert!(spoken.contains("Diagnostic Summary."));
    assert!(spoken.contains("Subsystem, State."));

    let policy = WorldPolicy {
        force_cloud: false,
        defer_heavy_jobs: false,
        allow_auto_edit: true,
        can_load_4gb_local: true,
        reasons: Vec::new(),
    };
    assert_eq!(
        policy.select_tier("Audit the Rust architecture and consensus logic"),
        Tier::DeepReasoning
    );
    assert_eq!(policy.select_tier("what time is it"), Tier::FastVoice);
    assert_eq!(
        policy.select_tier("Fala português comigo?"),
        Tier::FastVoice
    );
}

#[test]
fn hive_capabilities_and_active_skills_inject_cleanly() {
    let apis = configured_api_status();
    let desk_tools = match apis.get("desk_tools").and_then(|v| v.as_array()) {
        Some(arr) => arr.clone(),
        None => panic!("expected desk_tools array in configured_api_status"),
    };
    assert!(desk_tools.iter().any(|t| t == "hive_inspect"));
    assert!(desk_tools.iter().any(|t| t == "hive_delegate"));
    assert!(desk_tools.iter().any(|t| t == "skill_manage"));

    let tmp = std::env::temp_dir().join(format!(
        "buttersauce_eng_skill_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let Ok(store) = MemoryStore::open(tmp.clone(), "") else {
        panic!("failed to open temp MemoryStore for engine skill test");
    };
    crate::skills::seed_default_skills(&store);
    let mem = Arc::new(store);
    let (block, _) = build_active_skills_block(Some(&mem), "delegate to hive critic consensus");
    assert!(block.contains("[active_skills]"));
    assert!(block.contains("hive-multi-model-council"));
    if let Err(err) = std::fs::remove_file(&tmp) {
        eprintln!("cleanup temp skill db failed: {err}");
    }
}

#[test]
fn known_people_and_fts_or_recall_work_across_languages() {
    let tmp = std::env::temp_dir().join(format!(
        "buttersauce_ppl_test_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let Ok(store) = MemoryStore::open(tmp.clone(), "") else {
        panic!("failed to open temp MemoryStore for people test");
    };
    crate::skills::seed_known_people(&store);
    store
        .upsert_person(
            "Alice",
            "operator",
            "English",
            "Primary workstation operator.",
            "Prefers concise responses.",
        )
        .unwrap();
    store
        .upsert_person(
            "Maria",
            "guest",
            "Portuguese",
            "Long dark hair.",
            "Greet warmly in Portuguese.",
        )
        .unwrap();

    let upd = store.upsert_person(
        "Elena",
        "collaborator",
        "Russian",
        "warm smile, dark hair",
        "Greet in Russian",
    );
    assert!(upd.is_ok());
    let after = match store.list_people(10) {
        Ok(list) => list,
        Err(err) => panic!("list_people failed: {err}"),
    };
    assert!(after.len() >= 3);

    let hits = match store.search_like("Maria Portuguese unrelated_extra_word", 5) {
        Ok(list) => list,
        Err(err) => panic!("search_like failed: {err}"),
    };
    assert!(
        hits.iter()
            .any(|h| h.get("title").and_then(|v| v.as_str()) == Some("Maria")),
        "expected multi-word OR search to recall Maria"
    );

    let mem = Arc::new(store);
    let ppl_block = build_known_people_block(Some(&mem));
    assert!(ppl_block.contains("[known_people]"));
    assert!(ppl_block.contains("Alice"));
    assert!(ppl_block.contains("Maria"));
    assert!(ppl_block.contains("Elena"));
    if let Err(err) = std::fs::remove_file(&tmp) {
        eprintln!("cleanup temp people db failed: {err}");
    }
}

#[test]
fn explicit_camera_close_intent_handles_direct_and_retry_complaints() {
    assert_eq!(
        explicit_camera_control_intent("close the camera"),
        Some("close")
    );
    assert_eq!(
        explicit_camera_control_intent("It's not closed, it didn't close the camera."),
        Some("close")
    );
    assert_eq!(
        explicit_camera_control_intent("fechar a câmera"),
        Some("close")
    );
    assert_eq!(
        explicit_camera_control_intent("chiudi la telecamera"),
        Some("close")
    );
    assert_eq!(
        explicit_camera_control_intent("выключи камеру"),
        Some("close")
    );
    assert_eq!(
        explicit_camera_control_intent("don't close the camera"),
        None
    );
    assert_eq!(
        explicit_camera_control_intent("what is on the camera"),
        None
    );
}

#[test]
fn voice_fx_intent_and_bracket_strip_work_cleanly() {
    assert_eq!(
        explicit_voice_fx_intent("switch back to your Daft Punk voice", ""),
        Some("daftpunk")
    );
    assert_eq!(
        explicit_voice_fx_intent("change to natural voice", ""),
        Some("natural")
    );
    assert_eq!(
        explicit_voice_fx_intent(
            "can you sing?",
            "[voice_fx] set daftpunk [/voice_fx] Here is a song."
        ),
        Some("daftpunk")
    );
    assert_eq!(
        explicit_voice_fx_intent("Ei Buttersauce, você sabe como cantar?", ""),
        None
    );
    assert_eq!(
        strip_model_xml_tags("[voice_fx] set daftpunk [/voice_fx]\nAqui está."),
        "Aqui está."
    );
}

#[test]
fn live_vision_guard_routes_screen_and_camera_freshly() {
    assert_eq!(
        explicit_live_vision_source("What am I holding right now?"),
        Some("camera")
    );
    assert_eq!(
        explicit_live_vision_source("Can you see me?"),
        Some("camera")
    );
    assert_eq!(
        explicit_live_vision_source("Is my phone on the desk?"),
        Some("camera")
    );
    assert_eq!(
        explicit_live_vision_source("Check my screen right now"),
        Some("screen")
    );
    assert_eq!(explicit_live_vision_source("Close the camera."), None);
    assert_eq!(
        explicit_live_vision_source("What phone model do I use?"),
        None
    );
    assert!(phantom_vision_claim(
        "Got it — the camera's still open and now I'm seeing a smartphone."
    ));
    assert!(phantom_vision_claim(
        "The view shows a black smartphone lying flat."
    ));
    assert!(!phantom_vision_claim(
        "Your stored phone model is Apple iPhone Air."
    ));
}

#[test]
fn select_tools_prunes_conversational_fast_voice_and_retains_domain_packs() {
    let tool_names = |text: &str, tier: crate::llm::Tier| -> Vec<String> {
        super::tools::select_tools_for_turn(text, tier)
            .into_iter()
            .filter_map(|v| {
                v.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .map(str::to_string)
            })
            .collect()
    };

    let chat = tool_names("I'm tired today", crate::llm::Tier::FastVoice);
    assert!(
        chat.is_empty(),
        "a plain sentence must not require a tool endpoint, got {chat:?}"
    );
    let reading = tool_names(
        "Read the passage and answer with ONLY the digit. The child will look at the river and see a boat near the desk.",
        crate::llm::Tier::FastVoice,
    );
    assert!(
        !reading.iter().any(|n| n == "vision_look"),
        "reading text must not select vision_look, got {reading:?}"
    );
    assert!(
        reading.is_empty(),
        "a reading question must not require a tool-calling endpoint, got {reading:?}"
    );

    let greeting = tool_names(
        "Hey Buttersauce, how are you doing?",
        crate::llm::Tier::FastVoice,
    );
    assert!(
        greeting.is_empty(),
        "pure greeting must pass 0 tool schemas, got {greeting:?}"
    );

    let remember_turn = tool_names(
        "Remember that my server port is 9000",
        crate::llm::Tier::FastVoice,
    );
    assert!(remember_turn.contains(&"memory_remember".to_string()));
    assert!(remember_turn.contains(&"person_remember".to_string()));

    let vision_turn = tool_names("Look at the camera right now", crate::llm::Tier::FastVoice);
    assert!(vision_turn.contains(&"vision_look".to_string()));

    let geo = tool_names(
        "Open the GeoMap and find a nearby restaurant",
        crate::llm::Tier::FastVoice,
    );
    assert!(geo.contains(&"geo_radar".to_string()));
    assert!(geo.contains(&"hud_dispatch".to_string()));

    let sys = tool_names(
        "Check my current GPU load and git branch",
        crate::llm::Tier::FastVoice,
    );
    assert!(sys.contains(&"sys_inspect".to_string()));

    let deep = tool_names(
        "Refactor memory.rs and verify build",
        crate::llm::Tier::DeepReasoning,
    );
    for t in [
        "workspace_write",
        "verify_workspace",
        "sandbox_exec",
        "mission_manage",
        "hive_delegate",
    ] {
        assert!(deep.contains(&t.to_string()), "missing deep tool {t}");
    }

    let desk_voice = tool_names(
        "Switch to daft punk voice and write a poem in notepad",
        crate::llm::Tier::FastVoice,
    );
    assert!(desk_voice.contains(&"voice_fx".to_string()));
    assert!(desk_voice.contains(&"notepad_write".to_string()));
}

#[test]
fn system_prompt_compacts_for_minimal_chat_and_expands_for_dev_tools() {
    let profile = crate::profile::OperatorProfile {
        operator_name: "TestUser".into(),
        city: "Rome".into(),
        languages: vec!["English".into(), "Portuguese".into()],
        workspaces: vec!["/tmp/ws".into()],
        local_only: false,
        onboarded: true,
        language_lock: None,
    };
    let minimal = super::prompt::build_system_prompt_for_tools(
        &profile,
        &[
            "web_search",
            "memory_recall",
            "memory_remember",
            "person_remember",
            "vision_look",
            "hud_dispatch",
        ],
    );
    assert!(
        minimal.len() < 1_800,
        "minimal prompt too large: {} chars",
        minimal.len()
    );
    assert!(minimal.contains("TestUser"));
    assert!(minimal.contains("vision_look"));
    assert!(!minimal.contains("verify_workspace"));

    let full_dev = super::prompt::build_system_prompt_for_tools(
        &profile,
        &[
            "sys_inspect",
            "hive_inspect",
            "workspace_write",
            "verify_workspace",
            "mission_manage",
            "geo_radar",
            "sky_observe",
        ],
    );
    assert!(full_dev.contains("sys_inspect"));
    assert!(full_dev.contains("workspace_write"));
    assert!(full_dev.contains("verify_workspace"));
    assert!(full_dev.contains("hive_inspect"));
    assert!(full_dev.contains("geo_radar"));
    assert!(full_dev.contains("sky_observe"));
}

#[test]
fn pure_greeting_and_snippet_retrieval_minimize_prompt_overhead() {
    assert!(super::router::is_pure_greeting(
        "Hey Buttersauce, how are you doing?"
    ));
    assert!(super::router::is_pure_greeting("How's it going?"));
    assert!(super::router::is_pure_greeting("What's up?"));
    assert!(super::router::is_pure_greeting("Tudo bem?"));
    assert!(super::router::is_pure_greeting(
        "  HEY BUTTERSAUCE, : how are you  "
    ));
    assert!(super::router::is_pure_greeting("BUTTERSAUCE, thanks!"));
    assert!(super::router::is_pure_greeting(
        "HEY BUTTERSAUCE,, , thanks"
    ));
    assert!(!super::router::is_pure_greeting(
        "How does the seqlock snapshot work?"
    ));
    assert!(!super::router::is_pure_greeting(
        "hello there, please inspect the repository"
    ));

    let p = super::router::WorldPolicy {
        force_cloud: false,
        defer_heavy_jobs: false,
        allow_auto_edit: true,
        can_load_4gb_local: true,
        reasons: Vec::new(),
    };
    assert_eq!(
        p.select_tier("Hey Buttersauce, how are you doing?"),
        crate::llm::Tier::FastVoice
    );
    assert_eq!(
        p.select_tier("How's it going?"),
        crate::llm::Tier::FastVoice
    );
    assert_eq!(p.select_tier("Tudo bem?"), crate::llm::Tier::FastVoice);
    assert_eq!(
        p.select_tier("How does the seqlock snapshot work?"),
        crate::llm::Tier::DeepReasoning
    );
    assert_eq!(
        p.select_tier("Refactor graph.rs"),
        crate::llm::Tier::DeepReasoning
    );

    assert!(super::prompt::retrieve_capability_snippets(
        "Hey Buttersauce, how are you doing?",
        &[]
    )
    .is_empty());
    let gpu_snips = super::prompt::retrieve_capability_snippets(
        "Check my current GPU load and git branch.",
        &["sys_inspect"],
    );
    assert!(gpu_snips.iter().any(|(id, _)| *id == "sys_inspect"));
    let geo_snips = super::prompt::retrieve_capability_snippets(
        "Find a nearby restaurant",
        &["geo_radar", "hud_dispatch"],
    );
    assert!(geo_snips.iter().any(|(id, _)| *id == "geo"));
}

#[test]
fn explicit_live_sys_inspect_scope_routes_live_queries_only() {
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Check my current GPU load and git branch."),
        Some("all")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("What is my current git branch?"),
        Some("git")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Show GPU load"),
        Some("gpu")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Hey Buttersauce, how are you doing?"),
        None
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("I pushed my code to git yesterday."),
        None
    );
}

#[test]
fn explicit_live_geo_query_catches_real_place_requests_and_skips_code_chat() {
    assert!(super::router::explicit_live_geo_query("Find a closer gas station").is_some());
    assert!(super::router::explicit_live_geo_query(
        "Find closer guest stations within a smaller radius"
    )
    .is_some());
    assert!(super::router::explicit_live_geo_query("Find the nearest DHL service point").is_some());
    assert!(
        super::router::explicit_live_geo_query("Open your GPS and find nearby place").is_some()
    );
    assert!(super::router::explicit_live_geo_query("Find the nearest bakery").is_some());
    assert!(
        super::router::explicit_live_geo_query("Where is the closest dentist near me").is_some()
    );
    assert_eq!(
        super::router::explicit_live_geo_query("Audit geo.rs and fix GeoMapPane bugs"),
        None
    );
    assert_eq!(
        super::router::explicit_live_geo_query("Hey Buttersauce, how are you doing?"),
        None
    );
    assert_eq!(
        super::router::explicit_live_research_query("look up the half-life of carbon-14"),
        Some("look up the half-life of carbon-14".into())
    );
    assert_eq!(
        super::router::explicit_live_research_query("open research pane"),
        None
    );
    assert!(!super::router::looks_weak_response(
        "Find a closer gas station near me right now",
        "ok"
    ));
    assert!(!super::router::looks_weak_response(
        "Hey Buttersauce, how are you doing?",
        "Hi!"
    ));
}

#[test]
fn user_correction_detection_and_truthful_skill_distill_gate() {
    assert!(super::learning::is_user_correction(
        "You lied about seeing a laptop on my desk"
    ));
    assert!(!super::learning::is_user_correction(
        "Check my current GPU load and git branch"
    ));

    // Ephemeral personal tools alone must not queue procedural skills.
    assert!(super::learning::build_skill_distill_payload(
        "Switch voice and write a note",
        &["voice_fx".into(), "notepad_write".into()],
        "Done, switched voice and saved the note cleanly on disk.",
        true,
    )
    .is_none());

    // Without verify_workspace, tests_ok must be false (never hardcoded true).
    let (_t1, p1) = super::learning::build_skill_distill_payload(
        "Find nearby pharmacy and check sky",
        &["geo_radar".into(), "sky_observe".into()],
        "Closest pharmacy is 0.6 km away and sky is mostly clear tonight.",
        true,
    )
    .expect("two reusable tools qualify as skill candidate");
    assert_eq!(p1["tests_ok"], false);

    // With verify_workspace, tests_ok is truthfully true.
    let (_t2, p2) = super::learning::build_skill_distill_payload(
        "Fix module and verify cargo check",
        &["workspace_write".into(), "verify_workspace".into()],
        "Applied patch and cargo check passed with zero warnings across crates.",
        true,
    )
    .expect("verified workspace flow qualifies");
    assert_eq!(p2["tests_ok"], true);
}

#[test]
fn language_lock_intent_and_ipa_speech_sanitization() {
    assert_eq!(
        super::router::explicit_language_lock_intent(
            "It is obvious that if I start Italian lessons, you only speak Italian with me."
        ),
        Some(Some("it"))
    );
    assert_eq!(
        super::router::explicit_language_lock_intent("Switch back to English please"),
        Some(Some("en"))
    );
    assert_eq!(
        super::router::explicit_language_lock_intent("Stop Italian lesson and unlock language"),
        Some(None)
    );
    assert_eq!(
        super::router::explicit_language_lock_intent("Find a closer gas station"),
        None
    );

    let sanitized = sanitize_for_speech(
        "1. Buongiorno – buˈnɔrno.\nPosso avere un sacchetto, per favore? (Po-zee ah-vere un sa-chet-to, per fe-vo--re?)\nCome ti chiami? – ˈkɔːme ti ˈkiːlli",
    );
    assert!(!sanitized.contains('ˈ'));
    assert!(!sanitized.contains('ɔ'));
    assert!(!sanitized.contains("Po-zee"));
    assert!(sanitized.contains("1. Buongiorno."));
    assert!(sanitized.contains("Posso avere un sacchetto, per favore?"));
    assert!(sanitized.contains("Come ti chiami?"));
}

#[test]
fn tool_schemas_has_no_duplicate_names() {
    let schemas = super::tools::tool_schemas();
    let names: Vec<&str> = schemas
        .iter()
        .filter_map(|s| s["function"]["name"].as_str())
        .collect();
    let unique: std::collections::HashSet<&str> = names.iter().copied().collect();
    assert_eq!(
        names.len(),
        unique.len(),
        "duplicate tool schemas found in tool_schemas()"
    );
}

#[tokio::test]
async fn sandbox_exec_replay_of_historical_failures_and_tool_call_logging() {
    let bb = Arc::new(buttersauce_blackboard::Blackboard::new(
        std::env::temp_dir().join(format!("buttersauce_test_bb_{}.sock", std::process::id())),
    ));
    let pool = crate::llm::ProviderPool::from_env();
    let snap = crate::context::shared_snapshot();
    let loc = crate::location::shared_empty();
    let ctx = super::turn::TurnContext {
        bb: &bb,
        pool: &pool,
        snap: &snap,
        memory: None,
        loc: &loc,
        turn_id: "replay-test-turn",
        user_text: "",
        origin: None,
        desk_speak: false,
        speaker_id: None,
        speaker_status: None,
        speaker_conf: 0.0,
        detected_lang: None,
        lang_prob: 0.0,
        avg_token_prob: 0.0,
        min_token_prob: 1.0,
        uncertain_ratio: 0.0,
        max_no_speech_prob: 0.0,
        snr_db: 0.0,
        near_field_score: 0.0,
        uncertain_words: &[],
        duration_ms: 0,
    };

    let repo_dir = crate::config::default_repo_dir();
    let repo_s = repo_dir.display().to_string();
    let cargo_toml = repo_dir.join("Cargo.toml").display().to_string();
    let missing_space_path = repo_dir.join("no such file.txt").display().to_string();

    // 5 patterns that previously failed in buttersauce_semantic.db and now succeed:
    let should_succeed = vec![
        json!({"program": "cat", "args": ["cat", cargo_toml]}),
        json!({"program": "ls", "args": ["ls", "-la", repo_s]}),
        json!({"program": "ls", "args": ["ls"], "cwd": repo_s}),
        json!({"program": "ls", "args": [format!("ls -ld {repo_s}")]}),
        json!({"program": "find", "args": [format!("find {repo_s} -maxdepth 1 -type f")]}),
    ];
    let mut pass_count = 0usize;
    for args in &should_succeed {
        let (out, _) = super::tools::execute_tool(0, "sandbox_exec", args, &ctx).await;
        if out.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            pass_count += 1;
        } else {
            panic!("expected sandbox_exec replay to succeed for {args}, got {out}");
        }
    }
    assert_eq!(pass_count, 5);

    // 2 invalid-usage patterns that now fail fast with actionable replan guidance:
    let (bash_out, _) = super::tools::execute_tool(
        1,
        "sandbox_exec",
        &json!({"program": "bash", "args": ["cat", cargo_toml]}),
        &ctx,
    )
    .await;
    assert_eq!(bash_out.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert!(bash_out["error"]
        .as_str()
        .unwrap_or("")
        .contains("Do not use a shell"));

    let (pipe_out, _) = super::tools::execute_tool(
        2,
        "sandbox_exec",
        &json!({"program": "find", "args": [repo_s, "-maxdepth", "1", "2>/dev/null"]}),
        &ctx,
    )
    .await;
    assert_eq!(pipe_out.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert!(pipe_out["error"]
        .as_str()
        .unwrap_or("")
        .contains("not supported in sandbox_exec"));

    // Non-existent path with spaces must NOT be split into two args:
    let (space_out, _) = super::tools::execute_tool(
        3,
        "sandbox_exec",
        &json!({"program": "cat", "args": [missing_space_path]}),
        &ctx,
    )
    .await;
    assert_eq!(space_out.get("ok").and_then(|v| v.as_bool()), Some(false));
    let space_err = space_out["error"].as_str().unwrap_or("");
    assert!(
        space_err.contains(&missing_space_path),
        "expected unsplit path with spaces in error, got: {space_err}"
    );

    // Verify TurnLogStore::record_tool_call & per-tool success rate SQL query:
    let tmp_db = std::env::temp_dir().join(format!(
        "buttersauce_tool_calls_{}.sqlite",
        std::process::id()
    ));
    if let Err(err) = std::fs::remove_file(&tmp_db) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("pre-clean tmp_db failed: {err}");
        }
    }
    let store = crate::turn_log::TurnLogStore::open(&tmp_db).expect("open tmp turn_log");
    store
        .record_tool_call(&crate::turn_log::ToolCallRecord {
            turn_id: "t1".into(),
            ts: "2026-12-02T17:57:00Z".into(),
            step: 0,
            attempt: 1,
            tool_name: "sandbox_exec".into(),
            args_hash: crate::turn_log::hash_args(&should_succeed[0]),
            ok: true,
            error: String::new(),
            duration_ms: 12,
        })
        .expect("record ok tool call");
    store
        .record_tool_call(&crate::turn_log::ToolCallRecord {
            turn_id: "t1".into(),
            ts: "2026-12-02T17:57:01Z".into(),
            step: 1,
            attempt: 1,
            tool_name: "sandbox_exec".into(),
            args_hash: crate::turn_log::hash_args(&json!({"program": "bash"})),
            ok: false,
            error: "shell rejected".into(),
            duration_ms: 1,
        })
        .expect("record failed tool call");
    let conn = rusqlite::Connection::open(&tmp_db).expect("reopen tmp db");
    let (total, ok_cnt, rate): (i64, i64, f64) = conn
        .query_row(
            "SELECT COUNT(*), SUM(ok), ROUND(100.0 * SUM(ok) / COUNT(*), 1) FROM tool_calls WHERE tool_name = 'sandbox_exec'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("query success rate");
    assert_eq!(total, 2);
    assert_eq!(ok_cnt, 1);
    assert!((rate - 50.0).abs() < 0.01);
    if let Err(err) = std::fs::remove_file(&tmp_db) {
        eprintln!("cleanup tmp_db failed: {err}");
    }
}

#[test]
fn explicit_live_vision_matches_current_screen_and_skips_ui_code_prompts() {
    // True positives: explicit live screen inspection
    assert_eq!(
        explicit_live_vision_source(
            "Look at my current screen and describe exactly what you see. Quote visible window titles and text."
        ),
        Some("screen")
    );
    assert_eq!(
        explicit_live_vision_source("Describe my screen right now"),
        Some("screen")
    );
    assert_eq!(
        explicit_live_vision_source("What window is open right now?"),
        Some("screen")
    );

    // False-trigger guards: coding, OS questions, display settings, and code references
    for non_capture in [
        "create a login screen component",
        "Create a login screen component in React",
        "look at my current code",
        "look at this function in main.rs",
        "design a settings screen for my app",
        "What is CSS screen width breakpoint for mobile?",
        "check my screen resolution",
        "how do I take a screenshot on Ubuntu?",
        "what window manager does Pop!_OS use?",
        "fix screen tearing on NVIDIA Linux",
        "build a splash screen",
    ] {
        assert_eq!(
            explicit_live_vision_source(non_capture),
            None,
            "explicit_live_vision_source must NOT capture screen for {non_capture:?}"
        );
        assert!(
            !needs_live_screen_context(non_capture),
            "needs_live_screen_context must NOT capture screen for {non_capture:?}"
        );
    }
}

#[test]
fn instant_folder_open_and_list_match_tilde_and_standard_folders() {
    assert_eq!(
        super::turn::match_instant_folder_open("open ~/Desktop"),
        Some(("Desktop".into(), "~/Desktop".into()))
    );
    assert_eq!(
        super::turn::match_instant_folder_open("open my downloads folder"),
        Some(("Downloads".into(), "Downloads".into()))
    );
    assert_eq!(
        super::turn::match_instant_folder_open("open Desktop and delete foo"),
        None
    );
    let list_hit = super::turn::match_instant_folder_list("what's on my desktop?");
    if crate::config::default_home_dir().join("Desktop").is_dir() {
        assert!(list_hit.is_some(), "expected Desktop folder list match");
    }
    assert!(super::turn::match_instant_folder_list("what is on my screen?").is_none());
}

#[test]
fn explicit_live_sys_inspect_scope_handles_memory_stats_alone_and_combined() {
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Show my SQLite memory stats"),
        Some("memory")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("How many durable nodes?"),
        Some("memory")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Show my memory health stats"),
        Some("memory")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("SQLite memory stats?"),
        Some("memory")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope(
            "Check my GPU load, RAM usage, git branch, and SQLite memory stats"
        ),
        Some("all")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope(
            "Show my SQLite memory stats and the current time"
        ),
        Some("all")
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("What is the current time?"),
        Some("clock")
    );
    // Opening/showing the memory graph UI must not be hijacked as telemetry stats.
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Show my memory graph"),
        None
    );
    assert_eq!(
        super::router::explicit_live_sys_inspect_scope("Remember to buy milk tomorrow"),
        None
    );
}
