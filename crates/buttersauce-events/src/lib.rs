//! Typed low-latency BUTTERSAUCE events + blackboard ops (wire schema v4).
//! WorkspaceChanged carries cursor wakeups; audio and process controls remain typed events.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SCHEMA_VERSION: u32 = 4;
pub const TOPIC_GEO_FIND: &str = "geo_find";
pub const TOPIC_GEO_FINDER_RESULT: &str = "geo_finder_result";

/// Explicit consumer contract for every typed `Publish` topic on the blackboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicConsumer {
    Service(&'static str),
    HudBroadcast,
    CliOrGauntlet,
}

/// Compile-time typed topics for `ButtersauceEvent::Publish` payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusTopic {
    AlertCritical,
    AsrMeta,
    AutoDtc,
    AutoDtcResult,
    AutoDue,
    AutoObdProbe,
    AutoParts,
    AutoPartsResult,
    AutoSetVin,
    AutoSpec,
    AutoSpecResult,
    AutoStatus,
    AutoStatusResult,
    AutoTorque,
    AutoVinSet,
    BtPhone,
    CameraMode,
    CloseExtraWindows,
    CommerceAnswer,
    CompileError,
    ConfigReloaded,
    CriticRequest,
    CriticResult,
    CriticalAlert,
    DeckPatch,
    DeskTelemetry,
    DevAuditRepo,
    DevAuditResult,
    DevDocker,
    DevDockerResult,
    DevFleetAudit,
    DevFleetScan,
    DevFleetSummary,
    DevMorning,
    ExportDiff,
    GauntletRoute,
    GeoFind,
    GeoFinderResult,
    GpuShed,
    HeavyTaskDone,
    HomeAlert,
    HudCleanup,
    HudCloseExtras,
    LiveContext,
    Look,
    MobileGatewayOnline,
    MobileHudCard,
    PlannerRoles,
    Research,
    ResearchJob,
    ResearchResult,
    SafeExec,
    SandboxExec,
    Status,
    StreamToken,
    TtfaProof,
    UiDirective,
    VisionLook,
    VoiceFx,
    WorldPolicy,
}

impl BusTopic {
    pub const ALL: &'static [BusTopic] = &[
        Self::AlertCritical,
        Self::AsrMeta,
        Self::AutoDtc,
        Self::AutoDtcResult,
        Self::AutoDue,
        Self::AutoObdProbe,
        Self::AutoParts,
        Self::AutoPartsResult,
        Self::AutoSetVin,
        Self::AutoSpec,
        Self::AutoSpecResult,
        Self::AutoStatus,
        Self::AutoStatusResult,
        Self::AutoTorque,
        Self::AutoVinSet,
        Self::BtPhone,
        Self::CameraMode,
        Self::CloseExtraWindows,
        Self::CommerceAnswer,
        Self::CompileError,
        Self::ConfigReloaded,
        Self::CriticRequest,
        Self::CriticResult,
        Self::CriticalAlert,
        Self::DeckPatch,
        Self::DeskTelemetry,
        Self::DevAuditRepo,
        Self::DevAuditResult,
        Self::DevDocker,
        Self::DevDockerResult,
        Self::DevFleetAudit,
        Self::DevFleetScan,
        Self::DevFleetSummary,
        Self::DevMorning,
        Self::ExportDiff,
        Self::GauntletRoute,
        Self::GeoFind,
        Self::GeoFinderResult,
        Self::GpuShed,
        Self::HeavyTaskDone,
        Self::HomeAlert,
        Self::HudCleanup,
        Self::HudCloseExtras,
        Self::LiveContext,
        Self::Look,
        Self::MobileGatewayOnline,
        Self::MobileHudCard,
        Self::PlannerRoles,
        Self::Research,
        Self::ResearchJob,
        Self::ResearchResult,
        Self::SafeExec,
        Self::SandboxExec,
        Self::Status,
        Self::StreamToken,
        Self::TtfaProof,
        Self::UiDirective,
        Self::VisionLook,
        Self::VoiceFx,
        Self::WorldPolicy,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlertCritical => "alert_critical",
            Self::AsrMeta => "asr_meta",
            Self::AutoDtc => "auto_dtc",
            Self::AutoDtcResult => "auto_dtc_result",
            Self::AutoDue => "auto_due",
            Self::AutoObdProbe => "auto_obd_probe",
            Self::AutoParts => "auto_parts",
            Self::AutoPartsResult => "auto_parts_result",
            Self::AutoSetVin => "auto_set_vin",
            Self::AutoSpec => "auto_spec",
            Self::AutoSpecResult => "auto_spec_result",
            Self::AutoStatus => "auto_status",
            Self::AutoStatusResult => "auto_status_result",
            Self::AutoTorque => "auto_torque",
            Self::AutoVinSet => "auto_vin_set",
            Self::BtPhone => "bt_phone",
            Self::CameraMode => "camera_mode",
            Self::CloseExtraWindows => "close_extra_windows",
            Self::CommerceAnswer => "commerce_answer",
            Self::CompileError => "compile_error",
            Self::ConfigReloaded => "config_reloaded",
            Self::CriticRequest => "critic_request",
            Self::CriticResult => "critic_result",
            Self::CriticalAlert => "critical_alert",
            Self::DeckPatch => "deck_patch",
            Self::DeskTelemetry => "desk_telemetry",
            Self::DevAuditRepo => "dev_audit_repo",
            Self::DevAuditResult => "dev_audit_result",
            Self::DevDocker => "dev_docker",
            Self::DevDockerResult => "dev_docker_result",
            Self::DevFleetAudit => "dev_fleet_audit",
            Self::DevFleetScan => "dev_fleet_scan",
            Self::DevFleetSummary => "dev_fleet_summary",
            Self::DevMorning => "dev_morning",
            Self::ExportDiff => "export_diff",
            Self::GauntletRoute => "gauntlet_route",
            Self::GeoFind => "geo_find",
            Self::GeoFinderResult => "geo_finder_result",
            Self::GpuShed => "gpu_shed",
            Self::HeavyTaskDone => "heavy_task_done",
            Self::HomeAlert => "home_alert",
            Self::HudCleanup => "hud_cleanup",
            Self::HudCloseExtras => "hud_close_extras",
            Self::LiveContext => "live_context",
            Self::Look => "look",
            Self::MobileGatewayOnline => "mobile_gateway_online",
            Self::MobileHudCard => "mobile_hud_card",
            Self::PlannerRoles => "planner_roles",
            Self::Research => "research",
            Self::ResearchJob => "research_job",
            Self::ResearchResult => "research_result",
            Self::SafeExec => "safe_exec",
            Self::SandboxExec => "sandbox_exec",
            Self::Status => "status",
            Self::StreamToken => "stream_token",
            Self::TtfaProof => "ttfa_proof",
            Self::UiDirective => "ui_directive",
            Self::VisionLook => "vision_look",
            Self::VoiceFx => "voice_fx",
            Self::WorldPolicy => "world_policy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "alert_critical" => Some(Self::AlertCritical),
            "asr_meta" => Some(Self::AsrMeta),
            "auto_dtc" => Some(Self::AutoDtc),
            "auto_dtc_result" => Some(Self::AutoDtcResult),
            "auto_due" => Some(Self::AutoDue),
            "auto_obd_probe" => Some(Self::AutoObdProbe),
            "auto_parts" => Some(Self::AutoParts),
            "auto_parts_result" => Some(Self::AutoPartsResult),
            "auto_set_vin" => Some(Self::AutoSetVin),
            "auto_spec" => Some(Self::AutoSpec),
            "auto_spec_result" => Some(Self::AutoSpecResult),
            "auto_status" => Some(Self::AutoStatus),
            "auto_status_result" => Some(Self::AutoStatusResult),
            "auto_torque" => Some(Self::AutoTorque),
            "auto_vin_set" => Some(Self::AutoVinSet),
            "bt_phone" => Some(Self::BtPhone),
            "camera_mode" => Some(Self::CameraMode),
            "close_extra_windows" => Some(Self::CloseExtraWindows),
            "commerce_answer" => Some(Self::CommerceAnswer),
            "compile_error" => Some(Self::CompileError),
            "config_reloaded" => Some(Self::ConfigReloaded),
            "critic_request" => Some(Self::CriticRequest),
            "critic_result" => Some(Self::CriticResult),
            "critical_alert" => Some(Self::CriticalAlert),
            "deck_patch" => Some(Self::DeckPatch),
            "desk_telemetry" => Some(Self::DeskTelemetry),
            "dev_audit_repo" => Some(Self::DevAuditRepo),
            "dev_audit_result" => Some(Self::DevAuditResult),
            "dev_docker" => Some(Self::DevDocker),
            "dev_docker_result" => Some(Self::DevDockerResult),
            "dev_fleet_audit" => Some(Self::DevFleetAudit),
            "dev_fleet_scan" => Some(Self::DevFleetScan),
            "dev_fleet_summary" => Some(Self::DevFleetSummary),
            "dev_morning" => Some(Self::DevMorning),
            "export_diff" => Some(Self::ExportDiff),
            "gauntlet_route" => Some(Self::GauntletRoute),
            "geo_find" => Some(Self::GeoFind),
            "geo_finder_result" => Some(Self::GeoFinderResult),
            "gpu_shed" => Some(Self::GpuShed),
            "heavy_task_done" => Some(Self::HeavyTaskDone),
            "home_alert" => Some(Self::HomeAlert),
            "hud_cleanup" => Some(Self::HudCleanup),
            "hud_close_extras" => Some(Self::HudCloseExtras),
            "live_context" => Some(Self::LiveContext),
            "look" => Some(Self::Look),
            "mobile_gateway_online" => Some(Self::MobileGatewayOnline),
            "mobile_hud_card" => Some(Self::MobileHudCard),
            "planner_roles" => Some(Self::PlannerRoles),
            "research" => Some(Self::Research),
            "research_job" => Some(Self::ResearchJob),
            "research_result" => Some(Self::ResearchResult),
            "safe_exec" => Some(Self::SafeExec),
            "sandbox_exec" => Some(Self::SandboxExec),
            "status" => Some(Self::Status),
            "stream_token" => Some(Self::StreamToken),
            "ttfa_proof" => Some(Self::TtfaProof),
            "ui_directive" => Some(Self::UiDirective),
            "vision_look" => Some(Self::VisionLook),
            "voice_fx" => Some(Self::VoiceFx),
            "world_policy" => Some(Self::WorldPolicy),
            _ => None,
        }
    }

    pub const fn consumer_contract(self) -> TopicConsumer {
        match self {
            Self::AsrMeta => TopicConsumer::Service("buttersauce-hive::brain"),
            Self::VoiceFx => TopicConsumer::Service("buttersauce-audio"),
            Self::TtfaProof | Self::GauntletRoute => TopicConsumer::CliOrGauntlet,
            Self::AutoDtc
            | Self::AutoObdProbe
            | Self::AutoParts
            | Self::AutoSetVin
            | Self::AutoSpec
            | Self::AutoStatus
            | Self::AutoTorque => TopicConsumer::Service("buttersauce-hive::auto_obd"),
            Self::AutoDtcResult
            | Self::AutoDue
            | Self::AutoPartsResult
            | Self::AutoSpecResult
            | Self::AutoStatusResult
            | Self::AutoVinSet => TopicConsumer::HudBroadcast,
            Self::DevAuditRepo | Self::DevDocker | Self::DevFleetScan | Self::DevMorning => {
                TopicConsumer::Service("buttersauce-hive::dev_fleet")
            }
            Self::DevAuditResult
            | Self::DevDockerResult
            | Self::DevFleetAudit
            | Self::DevFleetSummary => TopicConsumer::HudBroadcast,
            Self::GeoFind => TopicConsumer::Service("buttersauce-hive::geo"),
            Self::GeoFinderResult | Self::CommerceAnswer | Self::MobileHudCard => {
                TopicConsumer::Service("buttersauce-hive::mobile::push")
            }
            Self::CompileError | Self::HeavyTaskDone => {
                TopicConsumer::Service("buttersauce-hive::context")
            }
            Self::CriticRequest => TopicConsumer::Service("buttersauce-hive::critic"),
            Self::CriticResult => TopicConsumer::Service("buttersauce-hive::context"),
            Self::DeckPatch => TopicConsumer::HudBroadcast,
            Self::PlannerRoles | Self::ResearchResult | Self::StreamToken | Self::WorldPolicy => {
                TopicConsumer::HudBroadcast
            }
            Self::Research | Self::ResearchJob => TopicConsumer::Service("buttersauce-hive::researcher"),
            Self::SafeExec | Self::SandboxExec => TopicConsumer::Service("buttersauce-hive::sandbox"),
            Self::Look | Self::VisionLook => TopicConsumer::Service("buttersauce-hive::vision"),
            Self::AlertCritical | Self::CriticalAlert | Self::GpuShed | Self::HomeAlert => {
                TopicConsumer::Service("buttersauce-hive::mobile::push")
            }
            Self::CloseExtraWindows
            | Self::HudCleanup
            | Self::HudCloseExtras
            | Self::UiDirective => TopicConsumer::Service("buttersauce-deck::hud_manager"),
            Self::BtPhone
            | Self::CameraMode
            | Self::ConfigReloaded
            | Self::DeskTelemetry
            | Self::ExportDiff
            | Self::LiveContext
            | Self::MobileGatewayOnline
            | Self::Status => TopicConsumer::HudBroadcast,
        }
    }
}

/// Floor / mic ownership for barge-in.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FloorOwner {
    Idle,
    Listening,
    Thinking,
    Speaking,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum AudioCommand {
    Speak {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        via: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chunk_index: Option<u32>,
    },
    InjectBarge,
    Cancel {
        #[serde(default)]
        reason: String,
    },
    SpeakClause {
        text: String,
    },
    PinDevices {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sink: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    SimulateUtterance {
        text: String,
    },
    SetCalibrationMute {
        muted: bool,
    },
    /// Persistent ear. `on: false` is the default session: drop mic turns and speech.
    SetSession {
        on: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProcessCommand {
    CancelTask {
        task_id: String,
    },
    StartAgyTask {
        task_id: String,
        prompt: String,
        worktree: bool,
    },
    RunWorktree {
        task_id: String,
        command: String,
    },
    ApproveWorktree,
    RejectWorktree,
}

/// Typed product events published onto the blackboard.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "PascalCase")]
pub enum ButtersauceEvent {
    BlackboardOnline {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        sock: String,
        schema: u32,
    },
    AudioCommand {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        command: AudioCommand,
    },
    ProcessCommand {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        command: ProcessCommand,
    },
    LlmCancel {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        reason: String,
    },
    LlmToken {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        request_id: String,
        token: String,
    },
    BargeProof {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        latency_ms: u64,
        ok: bool,
        llm_cancelled: bool,
    },
    Publish {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        kind: String,
        #[serde(default)]
        payload: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feed: Option<String>,
    },
    AgentTimeline {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        kind: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job_id: Option<String>,
    },
    TurnBegin {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        turn_id: String,
        source: String,
    },
    PartialTranscript {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        turn_id: String,
        text: String,
    },
    FinalTranscript {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        turn_id: String,
        text: String,
    },
    Interrupted {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        turn_id: String,
        reason: String,
    },
    FloorChanged {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        owner: FloorOwner,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    ReadyToMerge {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        task_id: String,
        path: String,
        branch: String,
        #[serde(default)]
        tests_ok: bool,
    },
    SceneObservation {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        source: String,
        #[serde(default)]
        detail: serde_json::Value,
    },
    MemoryHit {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        query: String,
        #[serde(default)]
        hits: serde_json::Value,
    },
    OsTrigger {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        kind: String,
        path: String,
        #[serde(default)]
        detail: serde_json::Value,
    },
    Job {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        job_id: String,
        role: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<serde_json::Value>,
    },
    Heartbeat {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        agent: String,
        #[serde(default)]
        ok: bool,
    },
    Lease {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        resource: String,
        holder: String,
        lease_id: String,
        action: LeaseAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_ms: Option<u64>,
    },
    Health {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        agent: String,
        ok: bool,
        #[serde(default)]
        detail: serde_json::Value,
    },
    Budget {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        name: String,
        used: u64,
        limit: u64,
        #[serde(default)]
        ok: bool,
    },
    ClientJoined {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        peer_id: String,
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<i32>,
    },
    ClientLeft {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        peer_id: String,
        role: String,
    },
    /// Deck choreography — buttersauce-deck `hud_manager` executes these.
    UiDirective {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        directive: UiDirective,
    },
    /// Real-time cognitive & action telemetry stream for the Live HUD Console.
    CognitiveTrace {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        turn_id: String,
        trace: TraceEvent,
    },
    WorkspaceChanged {
        #[serde(default = "Timestamp::now")]
        ts: Timestamp,
        cursor: i64,
    },
}

/// Typed phase event for real-time perception, reasoning, and tool execution telemetry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraceEvent {
    Vad {
        state: String,
        rms_db: f32,
    },
    Transcribing {
        samples: usize,
        duration_ms: u64,
    },
    AsrEmpty {
        reason: String,
    },
    Sentinel {
        severity: String,
        title: String,
        detail: String,
    },
    Heard {
        source: String,
        text: String,
        asr_ms: u64,
    },
    ContextInjected {
        active_window: String,
        repo: String,
        branch: String,
        gpu_util: u8,
        vram_mib: u32,
        open_panes: Vec<String>,
    },
    Thought {
        step: u8,
        phase: String,
        reasoning: String,
        model: String,
        elapsed_ms: u64,
    },
    ToolCall {
        step: u8,
        call_id: String,
        tool: String,
        args: serde_json::Value,
    },
    ToolResult {
        step: u8,
        call_id: String,
        tool: String,
        ok: bool,
        summary: String,
        output_preview: String,
        duration_ms: u64,
    },
    Speak {
        text: String,
        ttfa_ms: u64,
        total_turn_ms: u64,
    },
}

impl ButtersauceEvent {
    pub fn audio(command: AudioCommand) -> Self {
        Self::AudioCommand {
            ts: Timestamp::now(),
            command,
        }
    }

    pub fn process(command: ProcessCommand) -> Self {
        Self::ProcessCommand {
            ts: Timestamp::now(),
            command,
        }
    }

    /// Construct a timestamped `CognitiveTrace` event for a turn.
    pub fn trace(turn_id: impl Into<String>, trace: TraceEvent) -> Self {
        Self::CognitiveTrace {
            ts: Timestamp::now(),
            turn_id: turn_id.into(),
            trace,
        }
    }
}

/// Spatial HUD slots for multi-window placement (Pop!_OS / multi-monitor).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "PascalCase")]
pub enum HudSlot {
    #[default]
    CenterMap,
    TopRightTelemetry,
    BottomDiffDrawer,
    LeftResearch,
    FullBleed,
}

/// Typed window choreography over `buttersauce.sock` / SSE.
/// War-room freeze (contract): OpenModule | UpdateModule | CloseModule |
/// CloseAllTransient | DockTelemetry — no ad-hoc ops.
/// `window_id` is the stable role key (GeoMap/CommandDock/…); HUD may also read `role`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "PascalCase")]
pub enum UiDirective {
    OpenModule {
        /// Role key (hud-map / GeoMap / main…). Serde alias `role` for contract.
        #[serde(alias = "role")]
        window_id: String,
        #[serde(default)]
        route: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        monitor_slot: HudSlot,
        #[serde(default)]
        payload: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always_on_top: Option<bool>,
        /// TTL milliseconds (legacy). Prefer `ttl_secs` in new emitters.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dismiss_ms: Option<u64>,
        /// Contract TTL seconds — deck may prefer this over dismiss_ms.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_initiated: Option<bool>,
    },
    UpdateModule {
        #[serde(alias = "role")]
        window_id: String,
        payload: serde_json::Value,
    },
    CloseModule {
        #[serde(alias = "role")]
        window_id: String,
    },
    /// Close every transient pane; keep CommandDock / primary.
    CloseAllTransient,
    /// Live dock strip telemetry (GPU/mic/floor/bus).
    DockTelemetry {
        #[serde(default)]
        payload: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LeaseAction {
    Acquired,
    Released,
    Renewed,
    Denied,
    Expired,
}

impl ButtersauceEvent {
    pub fn blackboard_online(sock: impl Into<String>) -> Self {
        Self::BlackboardOnline {
            ts: Timestamp::now(),
            sock: sock.into(),
            schema: SCHEMA_VERSION,
        }
    }

    pub fn publish(
        kind: impl Into<String>,
        payload: serde_json::Value,
        feed: Option<String>,
    ) -> Self {
        Self::Publish {
            ts: Timestamp::now(),
            kind: kind.into(),
            payload,
            feed,
        }
    }

    pub fn publish_topic(
        topic: BusTopic,
        payload: serde_json::Value,
        feed: Option<String>,
    ) -> Self {
        Self::Publish {
            ts: Timestamp::now(),
            kind: topic.as_str().to_string(),
            payload,
            feed,
        }
    }

    pub fn topic(&self) -> Option<BusTopic> {
        match self {
            Self::Publish { kind, .. } => BusTopic::parse(kind),
            _ => None,
        }
    }

    pub fn new_turn(source: impl Into<String>) -> Self {
        Self::TurnBegin {
            ts: Timestamp::now(),
            turn_id: Uuid::new_v4().to_string(),
            source: source.into(),
        }
    }

    pub fn partial(turn_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::PartialTranscript {
            ts: Timestamp::now(),
            turn_id: turn_id.into(),
            text: text.into(),
        }
    }

    pub fn final_transcript(turn_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::FinalTranscript {
            ts: Timestamp::now(),
            turn_id: turn_id.into(),
            text: text.into(),
        }
    }

    pub fn interrupted(turn_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Interrupted {
            ts: Timestamp::now(),
            turn_id: turn_id.into(),
            reason: reason.into(),
        }
    }

    pub fn floor(owner: FloorOwner, turn_id: Option<String>, detail: Option<String>) -> Self {
        Self::FloorChanged {
            ts: Timestamp::now(),
            owner,
            turn_id,
            detail,
        }
    }

    pub fn ready_to_merge(
        task_id: impl Into<String>,
        path: impl Into<String>,
        branch: impl Into<String>,
        tests_ok: bool,
    ) -> Self {
        Self::ReadyToMerge {
            ts: Timestamp::now(),
            task_id: task_id.into(),
            path: path.into(),
            branch: branch.into(),
            tests_ok,
        }
    }

    pub fn heartbeat(agent: impl Into<String>, ok: bool) -> Self {
        Self::Heartbeat {
            ts: Timestamp::now(),
            agent: agent.into(),
            ok,
        }
    }

    pub fn health(agent: impl Into<String>, ok: bool, detail: serde_json::Value) -> Self {
        Self::Health {
            ts: Timestamp::now(),
            agent: agent.into(),
            ok,
            detail,
        }
    }

    pub fn budget(name: impl Into<String>, used: u64, limit: u64) -> Self {
        Self::Budget {
            ts: Timestamp::now(),
            name: name.into(),
            used,
            limit,
            ok: used <= limit,
        }
    }

    pub fn lease(
        resource: impl Into<String>,
        holder: impl Into<String>,
        lease_id: impl Into<String>,
        action: LeaseAction,
        ttl_ms: Option<u64>,
    ) -> Self {
        Self::Lease {
            ts: Timestamp::now(),
            resource: resource.into(),
            holder: holder.into(),
            lease_id: lease_id.into(),
            action,
            ttl_ms,
        }
    }

    pub fn job(
        job_id: impl Into<String>,
        role: impl Into<String>,
        status: impl Into<String>,
        detail: Option<serde_json::Value>,
    ) -> Self {
        Self::Job {
            ts: Timestamp::now(),
            job_id: job_id.into(),
            role: role.into(),
            status: status.into(),
            detail,
        }
    }

    pub fn os_trigger(
        kind: impl Into<String>,
        path: impl Into<String>,
        detail: serde_json::Value,
    ) -> Self {
        Self::OsTrigger {
            ts: Timestamp::now(),
            kind: kind.into(),
            path: path.into(),
            detail,
        }
    }

    pub fn ui(directive: UiDirective) -> Self {
        Self::UiDirective {
            ts: Timestamp::now(),
            directive,
        }
    }

    pub fn workspace_changed(cursor: i64) -> Self {
        Self::WorkspaceChanged {
            ts: Timestamp::now(),
            cursor,
        }
    }

    pub fn llm_token(request_id: impl Into<String>, token: impl Into<String>) -> Self {
        Self::LlmToken {
            ts: Timestamp::now(),
            request_id: request_id.into(),
            token: token.into(),
        }
    }
}

/// Control-plane frames (one JSON object per line).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusOp {
    Hello {
        sock: String,
        v: u32,
        ts: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_id: Option<String>,
        /// SO_PEERCRED from the connecting process (Linux).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_uid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_gid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_pid: Option<i32>,
        /// True when BUTTERSAUCE_BUS_SECRET is configured and client must Auth.
        #[serde(default)]
        auth_required: bool,
    },
    /// Shared-secret auth beyond socket mode 0600.
    Auth {
        secret: String,
    },
    AuthOk {
        peer_id: String,
    },
    AuthDenied {
        message: String,
    },
    Ping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ts: Option<f64>,
    },
    Pong {
        ts: f64,
    },
    Pub {
        event: ButtersauceEvent,
    },
    Sub {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    Subscribed {
        ts: f64,
        peer_id: String,
    },
    Event {
        event: ButtersauceEvent,
    },
    Recent {
        #[serde(default = "default_recent_limit")]
        limit: usize,
    },
    RecentReply {
        events: Vec<ButtersauceEvent>,
    },
    LeaseAcquire {
        resource: String,
        holder: String,
        #[serde(default = "default_lease_ttl")]
        ttl_ms: u64,
    },
    LeaseRenew {
        lease_id: String,
        #[serde(default = "default_lease_ttl")]
        ttl_ms: u64,
    },
    LeaseRelease {
        lease_id: String,
    },
    LeaseReply {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        holder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Health,
    Status,
    StatusReply {
        ok: bool,
        schema: u32,
        sock: String,
        peers: usize,
        ring: usize,
        leases: usize,
        budgets: serde_json::Value,
        uptime_ms: u64,
        #[serde(default)]
        auth_required: bool,
        #[serde(default)]
        features: Vec<String>,
    },
    Error {
        message: String,
    },
}

fn default_recent_limit() -> usize {
    50
}

fn default_lease_ttl() -> u64 {
    30_000
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BudgetSpec {
    pub name: String,
    pub limit: u64,
    pub used: u64,
}

impl BudgetSpec {
    pub fn new(name: impl Into<String>, limit: u64) -> Self {
        Self {
            name: name.into(),
            limit,
            used: 0,
        }
    }

    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    pub fn try_consume(&mut self, n: u64) -> bool {
        if self.used + n > self.limit {
            return false;
        }
        self.used += n;
        true
    }

    pub fn reset(&mut self) {
        self.used = 0;
    }

    pub fn ok(&self) -> bool {
        self.used <= self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_publish() {
        let e = ButtersauceEvent::publish(
            "status",
            serde_json::json!({"mode": "idle"}),
            Some("boot".into()),
        );
        let s = serde_json::to_string(&e).unwrap();
        let back: ButtersauceEvent = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, ButtersauceEvent::Publish { .. }));
    }

    #[test]
    fn roundtrip_phase_b_events() {
        let e = ButtersauceEvent::partial("t1", "hel");
        let s = serde_json::to_string(&e).unwrap();
        let back: ButtersauceEvent = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, ButtersauceEvent::PartialTranscript { .. }));
        let f = ButtersauceEvent::floor(FloorOwner::Speaking, Some("t1".into()), None);
        let s = serde_json::to_string(&f).unwrap();
        assert!(s.contains("Speaking") || s.contains("speaking"));
    }

    #[test]
    fn roundtrip_workspace_wake() {
        let event = ButtersauceEvent::workspace_changed(41);
        let serialized = serde_json::to_string(&event).unwrap();
        let decoded: ButtersauceEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn roundtrip_llm_token_event() {
        let event = ButtersauceEvent::llm_token("request-1", "hello");
        let serialized = serde_json::to_string(&event).unwrap();
        let decoded: ButtersauceEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn roundtrip_typed_audio_control_events() {
        let event = ButtersauceEvent::audio(AudioCommand::Speak {
            text: "hello".into(),
            turn_id: Some("turn-1".into()),
            via: None,
            chunk_index: None,
        });
        let serialized = serde_json::to_string(&event).unwrap();
        let decoded: ButtersauceEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, event);

        let proof = ButtersauceEvent::BargeProof {
            ts: Timestamp::now(),
            latency_ms: 12,
            ok: true,
            llm_cancelled: true,
        };
        let serialized = serde_json::to_string(&proof).unwrap();
        let decoded: ButtersauceEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, proof);
    }

    #[test]
    fn roundtrip_typed_process_control_events() {
        let event = ButtersauceEvent::process(ProcessCommand::StartAgyTask {
            task_id: "task-1".into(),
            prompt: "inspect".into(),
            worktree: true,
        });
        let serialized = serde_json::to_string(&event).unwrap();
        let decoded: ButtersauceEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn roundtrip_bus_ops() {
        let ops = vec![
            BusOp::Ping { ts: Some(1.0) },
            BusOp::Pong { ts: 1.0 },
            BusOp::Sub {
                role: Some("deck".into()),
            },
            BusOp::Auth { secret: "x".into() },
            BusOp::LeaseAcquire {
                resource: "mic".into(),
                holder: "audio".into(),
                ttl_ms: 5000,
            },
            BusOp::Health,
            BusOp::Status,
        ];
        for op in ops {
            let s = serde_json::to_string(&op).unwrap();
            let back: BusOp = serde_json::from_str(&s).unwrap();
            assert_eq!(op, back);
        }
    }

    #[test]
    fn budget_consume() {
        let mut b = BudgetSpec::new("jobs", 3);
        assert!(b.try_consume(2));
        assert!(!b.try_consume(2));
        assert_eq!(b.remaining(), 1);
        b.reset();
        assert!(b.try_consume(3));
    }

    #[test]
    fn roundtrip_ui_directive() {
        let d = UiDirective::OpenModule {
            window_id: "geo-radar".into(),
            route: "/hud/map.html".into(),
            title: "BUTTERSAUCE · Geo".into(),
            monitor_slot: HudSlot::CenterMap,
            payload: serde_json::json!({"lat": 41.13}),
            always_on_top: Some(true),
            dismiss_ms: Some(120_000),
            ttl_secs: Some(120),
            user_initiated: Some(true),
        };
        let e = ButtersauceEvent::ui(d.clone());
        let s = serde_json::to_string(&e).unwrap();
        let back: ButtersauceEvent = serde_json::from_str(&s).unwrap();
        match back {
            ButtersauceEvent::UiDirective { directive, .. } => assert_eq!(directive, d),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn bus_topic_registry_roundtrips_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for &topic in BusTopic::ALL {
            let wire = topic.as_str();
            assert!(seen.insert(wire), "duplicate BusTopic wire name: {wire}");
            assert_eq!(BusTopic::parse(wire), Some(topic));
            let json = serde_json::to_string(&topic).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: BusTopic = serde_json::from_str(&json).unwrap();
            assert_eq!(back, topic);
            let _contract = topic.consumer_contract();
            let ev = ButtersauceEvent::publish_topic(topic, serde_json::json!({}), None);
            assert_eq!(ev.topic(), Some(topic));
        }
    }
}
