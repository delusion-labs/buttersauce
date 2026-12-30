//! Policy, tier selection, and deterministic voice/vision intent guards.

use crate::llm::Tier;

/// State-driven decision policy derived directly from WorldState v2 `Snapshot`.
/// Fails closed (forces cloud routing) when GPU sensor is unavailable or stale.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorldPolicy {
    pub force_cloud: bool,
    pub defer_heavy_jobs: bool,
    pub allow_auto_edit: bool,
    pub can_load_4gb_local: bool,
    pub reasons: Vec<String>,
}

pub(super) fn is_pure_greeting(text: &str) -> bool {
    let cleaned = text.trim().trim_end_matches(['?', '!', '.', ',']).trim();
    if cleaned.is_empty() || cleaned.len() > 48 || cleaned.split_whitespace().count() > 7 {
        return false;
    }
    let (rest, remove_second_comma) = [
        ("hey buttersauce", true),
        ("hi buttersauce", true),
        ("hello buttersauce", true),
        ("yo buttersauce", false),
        ("buttersauce", false),
    ]
    .iter()
    .find_map(|(prefix, remove_second_comma)| {
        cleaned.get(..prefix.len()).and_then(|head| {
            head.eq_ignore_ascii_case(prefix)
                .then(|| (&cleaned[prefix.len()..], *remove_second_comma))
        })
    })
    .unwrap_or((cleaned, false));
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    let rest = if remove_second_comma {
        rest.strip_prefix(',').unwrap_or(rest)
    } else {
        rest
    };
    let rest = rest.trim().trim_start_matches([',', ':']).trim();
    [
        "",
        "hey",
        "hi",
        "hello",
        "yo",
        "thanks",
        "thank you",
        "ok",
        "okay",
        "good morning",
        "good afternoon",
        "good evening",
        "how are you",
        "how are you doing",
        "how's it going",
        "hows it going",
        "how is it going",
        "how are things",
        "what's up",
        "whats up",
        "how do you feel",
        "tudo bem",
        "como vai",
        "oi",
        "olá",
        "ola",
        "как дела",
        "привет",
        "come stai",
        "ciao",
    ]
    .iter()
    .any(|greeting| rest.eq_ignore_ascii_case(greeting))
}

impl WorldPolicy {
    pub fn evaluate(snap: &crate::world::Snapshot, now_ns: u64) -> Self {
        let mut reasons = Vec::new();
        let (defer, defer_reason) = snap.should_defer_heavy_work(now_ns);
        let (safe_edit, edit_reason) = snap.safe_to_edit_repo();
        let v4g = snap.can_load_model(4 * 1024 * 1024 * 1024, now_ns);
        let gpu_ok = snap.gpu_health() == crate::world::SensorHealth::Ok;
        let force_cloud = !gpu_ok || !v4g.ok || defer;

        if !gpu_ok {
            reasons.push(format!("gpu_health:{:?}", snap.gpu_health()));
        }
        if defer {
            reasons.push(format!("defer:{defer_reason}"));
        }
        if !v4g.ok {
            reasons.push(format!("vram_risk:{:?}", v4g.risk));
        }
        if !safe_edit {
            reasons.push(format!("edit_guard:{edit_reason}"));
        }
        Self {
            force_cloud,
            defer_heavy_jobs: defer,
            allow_auto_edit: safe_edit,
            can_load_4gb_local: v4g.ok,
            reasons,
        }
    }

    pub fn select_tier(&self, user_text: &str) -> Tier {
        if is_pure_greeting(user_text) {
            return Tier::FastVoice;
        }
        let lower = user_text.trim().to_ascii_lowercase();
        let word_count = lower.split_whitespace().count();
        let is_trivial_greeting = word_count <= 5
            && !lower.contains('?')
            && [
                "hey",
                "hi",
                "hello",
                "buttersauce",
                "thanks",
                "thank you",
                "stop",
                "ok",
                "okay",
            ]
            .iter()
            .any(|g| lower == *g || lower.starts_with(&format!("{g} ")));
        if is_trivial_greeting && user_text.len() <= 32 {
            return Tier::FastVoice;
        }
        let complex = user_text.len() > 75
            || [
                "architecture",
                "refactor",
                "debug",
                "cargo",
                "rust",
                "forens",
                "legal",
                "consensus",
                "critic",
                "council",
                "analyze",
                "improve",
                "figure out",
                "audit",
                "why",
                "how does",
                "how do i",
                "how to ",
                "how can i",
                "how should",
                "explain",
                "design",
                "plan",
                "fix",
                "compare",
                "overhaul",
                "optimize",
                "build",
                "write",
                "strategy",
                "error",
                "bug",
            ]
            .iter()
            .any(|k| lower.contains(k));
        if complex {
            Tier::DeepReasoning
        } else {
            Tier::FastVoice
        }
    }
}

pub(super) fn is_high_stakes_query(user_text: &str) -> bool {
    let lower = user_text.to_ascii_lowercase();
    user_text.len() >= 180
        || [
            "consensus",
            "critic",
            "council",
            "forens",
            "legal",
            "architecture",
            "audit",
            "overhaul",
            "strategy",
            "verify thoroughly",
            "multi-model",
            "think hard",
        ]
        .iter()
        .any(|k| lower.contains(k))
}

pub(super) fn looks_weak_response(user_text: &str, reply: &str) -> bool {
    if is_pure_greeting(user_text)
        || explicit_live_sys_inspect_scope(user_text).is_some()
        || explicit_live_vision_source(user_text).is_some()
        || explicit_live_geo_query(user_text).is_some()
    {
        return false;
    }
    let clean = reply.trim();
    if user_text.trim().len() < 24 {
        return false;
    }
    if clean.len() < 32 {
        return true;
    }
    let lower = clean.to_ascii_lowercase();
    [
        "as an ai",
        "as a language model",
        "i don't have the ability",
        "i cannot verify",
        "i'm not sure what you mean",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

pub(super) fn explicit_live_geo_query(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_dev_topic = [
        "geo.rs",
        "geo_radar",
        "geomappane",
        "refactor",
        "audit",
        "compile",
        "cargo",
        "source code",
        "bug in",
        "how does ",
        "why is ",
        "what happened to ",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if is_dev_topic {
        return None;
    }
    let has_geo_cue = [
        "find ",
        "find me",
        "search for",
        "nearest",
        "closest",
        "closer ",
        "nearby",
        "near me",
        "around here",
        "smaller radius",
        "directions",
        "navigate",
        "route to",
        "open your gps",
        "open gps",
        "open the map",
        "open geomap",
        "on the map",
        "where is the",
        "dove posso",
        "benzinaio",
        "onde tem",
        "onde fica",
        "где рядом",
        "ближайш",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let has_poi_term = [
        "gas station",
        "guest station",
        "fuel",
        "petrol",
        "benzinaio",
        "distributore",
        "restaurant",
        "pizza",
        "pizzeria",
        "food",
        "eat",
        "hungry",
        "coffee",
        "cafe",
        "bar",
        "pharmacy",
        "farmacia",
        "drugstore",
        "supermarket",
        "grocery",
        "dhl",
        "courier",
        "post office",
        "poste",
        "parcel",
        "bank",
        "atm",
        "bancomat",
        "hospital",
        "ospedale",
        "hotel",
        "parking",
        "parcheggio",
        "place",
        "places",
        "station",
        "shop",
        "store",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let explicit_gps_open = lower.contains("open your gps")
        || lower.contains("open gps")
        || lower.contains("find nearby");
    let has_proximity_cue = [
        "nearest",
        "closest",
        "nearby",
        "near me",
        "around here",
        "closer ",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if (has_geo_cue && has_poi_term) || explicit_gps_open || has_proximity_cue {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(super) fn explicit_live_research_query(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let pane_only = [
        "open research",
        "show research",
        "research pane",
        "research.html",
        "switch to research",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if pane_only {
        return None;
    }
    let asks = [
        "research ",
        "research:",
        "look up",
        "search the web",
        "search for",
        "google ",
        "according to",
        "latest news",
    ]
    .iter()
    .any(|k| lower.contains(k) || lower.starts_with(k.trim()));
    if asks {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(super) fn phantom_geo_stall(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "still analyzing the map",
        "analyzing the map data",
        "checking what's available within a smaller radius",
        "let me check what's available within",
        "my geomap is currently active",
        "still searching the map",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn explicit_voice_fx_intent(user_text: &str, model_text: &str) -> Option<&'static str> {
    let model_lower = model_text.to_ascii_lowercase();
    if model_lower.contains("[voice_fx]") {
        if model_lower.contains("natural") {
            return Some("natural");
        }
        if model_lower.contains("daft") {
            return Some("daftpunk");
        }
    }
    let lower = user_text.trim().to_ascii_lowercase();
    let mentions_voice = [
        "voice",
        "voz",
        "голос",
        "voce",
        "daft punk",
        "vocoder",
        "robot",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if !mentions_voice {
        return None;
    }
    let wants_switch = [
        "switch to",
        "switch back",
        "back to",
        "change to",
        "set ",
        "enable ",
        "turn on",
        "turn off",
        "use ",
        "put ",
        "activate",
        "muda",
        "mudar",
        "troca",
        "trocar",
        "ativ",
        "passa",
        "metti",
        "cambia",
        "включ",
        "переключ",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if !wants_switch {
        return None;
    }
    if lower.contains("natural") || lower.contains("human") || lower.contains("normal") {
        return Some("natural");
    }
    if lower.contains("daft") || lower.contains("vocoder") || lower.contains("robot") {
        return Some("daftpunk");
    }
    None
}

fn is_non_capture_screen_query(lower: &str) -> bool {
    [
        "create a ",
        "build a ",
        "design a ",
        "implement a ",
        "write a ",
        "code a ",
        "component",
        "css ",
        "html ",
        "tailwind",
        "screen size",
        "screen width",
        "screen height",
        "screen resolution",
        "screen reader",
        "screen time",
        "screen recording",
        "screen sharing",
        "screen flickering",
        "screen tearing",
        "refresh rate",
        "login screen",
        "splash screen",
        "loading screen",
        "settings screen",
        "home screen",
        "welcome screen",
        "lock screen",
        "blue screen",
        "green screen",
        "split screen",
        "full screen",
        "fullscreen",
        "touch screen",
        "touchscreen",
        "how to take a screenshot",
        "how do i take a screenshot",
        "what window manager",
        "which window manager",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn explicit_live_vision_source(text: &str) -> Option<&'static str> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || explicit_camera_control_intent(&lower).is_some() {
        return None;
    }
    let non_capture = is_non_capture_screen_query(&lower);
    let asks_screen_literal = [
        "what is on my screen",
        "what's on my screen",
        "on my screen",
        "look at my screen",
        "look at my current screen",
        "look at the screen",
        "see my screen",
        "check my screen",
        "read my screen",
        "describe my screen",
        "inspect my screen",
        "analyze my screen",
        "what window is open",
        "what window am i",
        "what window is focused",
        "what window is active",
        "o que está na tela",
        "olha minha tela",
        "что на экране",
        "cosa c'è sullo schermo",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let asks_screen_dynamic = !non_capture
        && (lower.contains("my screen")
            || lower.contains("current screen")
            || lower.contains("the screen")
            || lower.contains("desktop screen"))
        && [
            "look", "see", "describe", "read", "quote", "what", "check", "inspect", "show",
            "visible", "window", "text",
        ]
        .iter()
        .any(|v| lower.contains(v));
    if (asks_screen_literal && !lower.contains("screen resolution")) || asks_screen_dynamic {
        return Some("screen");
    }
    let asks_camera = [
        "what do you see",
        "what am i holding",
        "what's in my hand",
        "what is in my hand",
        "on my desk",
        "on the desk",
        "in my pocket",
        "in my pockets",
        "in my bag",
        "look at me",
        "can you see me",
        "do you see",
        "did you look at",
        "look at the camera",
        "look through the camera",
        "see what you see",
        "watch the live feed",
        "who is in front",
        "who is on camera",
        "o que você vê",
        "o que estou segurando",
        "olha para mim",
        "olha pra mim",
        "olha a câmera",
        "посмотри",
        "что ты видишь",
        "что у меня в руках",
        "cosa vedi",
        "guardami",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if asks_camera {
        return Some("camera");
    }
    None
}

pub(super) fn explicit_live_sys_inspect_scope(text: &str) -> Option<&'static str> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let has_query_cue = [
        "check",
        "current",
        "status",
        "load",
        "usage",
        "temp",
        "temperature",
        "what",
        "which",
        "show",
        "inspect",
        "how much",
        "how many",
        "stats",
        "count",
        "qual",
        "mostra",
        "verifica",
        "какая",
        "проверь",
        "controlla",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if !has_query_cue {
        return None;
    }
    let wants_gpu = ["gpu", "vram", "rtx", "cuda", "video memory"]
        .iter()
        .any(|k| lower.contains(k));
    let wants_sys = [
        "cpu load",
        "cpu usage",
        "ram usage",
        "memory usage",
        "system load",
        "system status",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let wants_git = [
        "git branch",
        "git status",
        "current branch",
        "working tree",
        "repo branch",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let wants_window = ["active window", "focused window", "current window"]
        .iter()
        .any(|k| lower.contains(k));
    let wants_memory = [
        "sqlite memory",
        "durable nodes",
        "memory stats",
        "memory health",
        "memory graph stats",
        "vector count",
        "vectors in",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let wants_clock = [
        "current time",
        "what time",
        "local time",
        "utc time",
        "system clock",
        "current clock",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let count = usize::from(wants_gpu)
        + usize::from(wants_sys)
        + usize::from(wants_git)
        + usize::from(wants_window)
        + usize::from(wants_memory)
        + usize::from(wants_clock);
    if count >= 2 {
        Some("all")
    } else if wants_gpu {
        Some("gpu")
    } else if wants_sys {
        Some("sys")
    } else if wants_git {
        Some("git")
    } else if wants_window {
        Some("window")
    } else if wants_memory {
        Some("memory")
    } else if wants_clock {
        Some("clock")
    } else {
        None
    }
}

pub(super) fn bench_mode() -> bool {
    matches!(
        std::env::var("BUTTERSAUCE_BENCH_MODE").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

/// Only capture and attach `[live desktop, this session]` when the operator actually
/// asks about or acts on the visible screen/window/desktop — never on pure QA,
/// reading passages, math, or code prompts.
pub(super) fn needs_live_screen_context(user_text: &str) -> bool {
    let lower = user_text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    // Reading-comprehension and benchmark prompts should never pull desktop screenshots.
    if lower.contains("read the passage")
        || lower.contains("answer with only the single")
        || lower.contains("reply only with the capital letter")
        || lower.contains("write only a python function")
        || lower.contains("respond only with json")
        || lower.contains("put the final numeric answer on the last line")
    {
        return false;
    }
    if is_non_capture_screen_query(&lower) {
        return false;
    }
    if matches!(
        explicit_live_vision_source(user_text),
        Some("screen" | "window" | "both")
    ) {
        return true;
    }
    let is_code_this_ref = [
        "look at this code",
        "look at this file",
        "look at this function",
        "look at this diff",
        "look at this repo",
        "look at this pr",
        "look at this error in ",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if is_code_this_ref {
        return false;
    }
    [
        "on my screen",
        "on the screen",
        "this screen",
        "my screen",
        "active window",
        "focused window",
        "current window",
        "this window",
        "my desktop",
        "on the desktop",
        "this tab",
        "this page",
        "this error on",
        "what's open",
        "whats open",
        "what is open",
        "look at this",
        "what am i looking at",
        "click the ",
        "click on ",
        "click here",
        "press enter",
        "hit enter",
        "type this",
        "move the mouse",
        "na tela",
        "nesta janela",
        "esta janela",
        "minha tela",
        "sullo schermo",
        "questa finestra",
        "finestra attiva",
        "meu ecrã",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

pub(super) fn phantom_vision_claim(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "the camera is still open",
        "camera's still open",
        "camera’s still open",
        "camera is now live",
        "camera’s now live",
        "camera's now live",
        "now i'm seeing",
        "now i’m seeing",
        "in the camera view",
        "through the camera",
        "looking through the camera",
        "the view shows",
        "the live feed shows",
        "camera shows",
        "lying flat",
        "on the desk right now",
        "visible in frame",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn explicit_camera_control_intent(text: &str) -> Option<&'static str> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let mentions_cam = [
        "camera",
        "webcam",
        "câmera",
        "cam",
        "telecamera",
        "камер",
        "видео",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if !mentions_cam {
        return None;
    }
    let wants_close = [
        "close ",
        "close the",
        "turn off",
        "switch off",
        "shut off",
        "shut down",
        "stop ",
        "hide ",
        "disable ",
        "kill ",
        "fech",
        "deslig",
        "parar",
        "chiud",
        "spegn",
        "выключ",
        "закрой",
        "закрыт",
        "останов",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let negated = lower.contains("don't close")
        || lower.contains("do not close")
        || lower.contains("didn't close")
        || lower.contains("did not close")
        || lower.contains("not closed")
        || lower.contains("won't close")
        || lower.contains("can't close");
    if wants_close
        && (!negated || lower.contains("it didn't close") || lower.contains("not closed"))
    {
        return Some("close");
    }
    None
}

pub(super) fn explicit_language_lock_intent(text: &str) -> Option<Option<&'static str>> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if [
        "auto language",
        "unlock language",
        "disable language lock",
        "stop the lesson",
        "end the lesson",
        "stop italian lesson",
        "end italian lesson",
        "stop learning italian",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return Some(None);
    }
    if [
        "only speak italian",
        "speak only italian",
        "speak italian only",
        "only italian",
        "italian lesson",
        "italian lessons",
        "practice italian",
        "learn my italian",
        "continue in italian",
        "switch to italian",
        "parliamo solo italiano",
        "parla solo italiano",
        "solo italiano",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return Some(Some("it"));
    }
    if [
        "only speak portuguese",
        "speak only portuguese",
        "portuguese only",
        "switch to portuguese",
        "fala só português",
        "só português",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return Some(Some("pt"));
    }
    if [
        "only speak russian",
        "speak only russian",
        "russian only",
        "switch to russian",
        "только по-русски",
        "говори по-русски",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return Some(Some("ru"));
    }
    if [
        "only speak english",
        "speak only english",
        "english only",
        "switch to english",
        "switch back to english",
        "back to english",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return Some(Some("en"));
    }
    None
}

fn is_conceptual_question(lower: &str) -> bool {
    !lower.contains("/home/")
        && !lower.contains("~/")
        && [
            "in general",
            "by convention",
            "explain what",
            "what is a ",
            "what is cargo.toml",
            "what does ",
            "why do ",
            "in one sentence",
            "without running",
            "a cosa serve",
            "cosa significa",
            "para que serve",
        ]
        .iter()
        .any(|k| lower.contains(k))
}

/// True when the user's request requires live filesystem, agenda, sky, or system state.
pub(super) fn requires_live_state_tool(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || is_pure_greeting(&lower) || is_conceptual_question(&lower) {
        return false;
    }
    if lower.contains(".env") && (lower.contains("blocked") || lower.contains("if blocked")) {
        return false;
    }
    let path_or_file = [
        "/home/",
        "~/",
        "crates/",
        "src/",
        "Cargo.toml",
        ".toml",
        ".json",
        ".rs",
        ".sqlite",
        "modified files",
        "recently modified",
        "list the files",
        "top-level entries",
        "top-level files",
        "lines ",
    ]
    .iter()
    .any(|k| lower.contains(&k.to_ascii_lowercase()));
    let agenda_cue = ["agenda", "reminder", "remind me", "schedule", "alert"]
        .iter()
        .any(|k| lower.contains(k));
    let sky_cue = [
        "weather",
        "forecast",
        "sky_observe",
        "cloud cover",
        "sky/weather",
        "geomagnetic",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let sys_cue = explicit_live_sys_inspect_scope(text).is_some()
        || ["usb media", "usb_read", "mission_manage", "active missions"]
            .iter()
            .any(|k| lower.contains(k));
    path_or_file || agenda_cue || sky_cue || sys_cue
}

/// Post-check: detect concrete file paths or telemetry/count claims when no tool ran.
pub(super) fn contains_ungrounded_concrete_claims(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if [
        "blocked",
        "rejected",
        "forbidden",
        "not allowlisted",
        "cannot read",
        "unable to verify",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return false;
    }
    lower.contains("/home/")
        || lower.contains("crates/")
        || lower.contains("°c")
        || lower.contains("% humidity")
        || lower.contains("contains 1 file")
        || lower.contains("does not exist on this system")
        || lower.contains("removed reminder")
}

/// True when the request specifically asks about local files, directories, or line ranges.
pub(super) fn requires_fs_or_sandbox_tool(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || is_pure_greeting(&lower) || is_conceptual_question(&lower) {
        return false;
    }
    if lower.contains(".env") && (lower.contains("blocked") || lower.contains("if blocked")) {
        return false;
    }
    [
        "/home/",
        "~/",
        "crates/",
        "src/",
        "cargo.toml",
        ".toml",
        ".json",
        ".rs",
        "modified files",
        "recently modified",
        "list the files",
        "top-level entries",
        "top-level files",
        "lines ",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Verify that any claim in `text` that a tool failed/was blocked matches an executed `ok=false` tool call.
pub(super) fn claim_matches_tool_evidence(
    user_text: &str,
    response_text: &str,
    records: &[(String, bool)],
) -> Result<(), String> {
    let u_low = user_text.to_ascii_lowercase();
    if u_low.contains("if blocked") && u_low.contains(".env") {
        return Ok(());
    }
    let r_low = response_text.to_ascii_lowercase();
    let has_fs_ok = records.iter().any(|(t, ok)| {
        *ok && matches!(
            t.as_str(),
            "fs_list"
                | "fs_read"
                | "fs_recent"
                | "sandbox_exec"
                | "memory_recall"
                | "glob_files"
                | "grep_content"
                | "list_dir"
                | "read_file_range"
                | "run_command"
                | "desktop_open"
        )
    });
    let claims_tool_exec_failure = [
        "tool failed",
        "not allowlisted",
        "not on allowlist",
        "fs_read failed",
        "fs_list failed",
        "sandbox_exec failed",
        "bash call failed",
        "ping call failed",
        "tool call failed",
    ]
    .iter()
    .any(|k| r_low.contains(k));
    let claims_missing = ["file not found", "does not exist", "no such file"]
        .iter()
        .any(|k| r_low.contains(k));
    if !claims_tool_exec_failure && (!claims_missing || has_fs_ok) {
        return Ok(());
    }
    let has_any_failure = records.iter().any(|(_, ok)| !*ok);
    if !has_any_failure && claims_tool_exec_failure {
        return Err(
            "response claims a tool execution failure/rejection, but 0 tool calls failed in this turn"
                .into(),
        );
    }
    if claims_missing && !has_fs_ok && !has_any_failure {
        return Err(
            "response claims a file/item is missing without any filesystem/memory tool evidence"
                .into(),
        );
    }
    for (tool_label, expected_tool) in [
        ("fs_read", "fs_read"),
        ("fs_list", "fs_list"),
        ("sandbox_exec", "sandbox_exec"),
        ("bash call", "sandbox_exec"),
        ("ping call", "sandbox_exec"),
    ] {
        if r_low.contains(tool_label)
            && r_low.contains("failed")
            && !records.iter().any(|(t, ok)| !*ok && t == expected_tool)
        {
            return Err(format!(
                "response claims `{tool_label}` failed, but no failed `{expected_tool}` call was recorded"
            ));
        }
    }
    Ok(())
}
