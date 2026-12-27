import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  CheckCircle2,
  Download,
  Edit3,
  FolderSearch,
  Mic,
  Play,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Square,
  Trash2,
  Upload,
  Volume2,
  Wand2,
} from "lucide-react";
import { WizardShell } from "../components/WizardShell";
import {
  encodePcm16WavBase64,
  formatSkillRecipePreview,
  formatSkillRunStats,
  formatVoiceQualityLabel,
  validateSkillDraft,
} from "../studio-helpers";

interface SkillRecord {
  name: string;
  recipe: string;
  verified?: boolean;
  success_count?: number;
  failure_count?: number;
  last_used?: string | null;
}

interface VoiceProfile {
  name: string;
  samples: number;
  role: "owner" | "additional" | "guest";
}

interface VoiceFolderSummary {
  id: string;
  path: string;
  wav_count: number;
  bytes: number;
}

interface VoiceStatus {
  model: string;
  dim: number;
  cosine_threshold: number;
  profile_count: number;
  profiles: VoiceProfile[];
  folders: VoiceFolderSummary[];
  operator_wav_count: number;
  operator_wav_bytes: number;
  last_speaker_embedding_ready: boolean;
  cuda_available: boolean;
}

interface ScannedClip {
  filename: string;
  duration_s?: number;
  peak?: number;
  vad_speech_pct?: number;
  quality: string;
}

interface CalibrationPrompt {
  id: string;
  lang: string;
  text: string;
  split: string;
  recorded: boolean;
}

interface TurnSummary {
  turn_id: string;
  user_text?: string;
  prompt?: string;
}

export function StudioPane() {
  const [tab, setTab] = useState<"skills" | "voice">("skills");
  const [loading, setLoading] = useState(true);
  const [skills, setSkills] = useState<SkillRecord[]>([]);
  const [skillQuery, setSkillQuery] = useState("");
  const [confirmDeleteSkill, setConfirmDeleteSkill] = useState<string | null>(null);
  const [recentTurns, setRecentTurns] = useState<TurnSummary[]>([]);

  // Skill Run / Test Now state
  const [runSkillName, setRunSkillName] = useState<string | null>(null);
  const [runInput, setRunInput] = useState("");
  const [runBusy, setRunBusy] = useState(false);
  const [runResult, setRunResult] = useState<{
    name: string;
    reply: string;
    elapsed_ms: number;
    turn_id?: string | null;
  } | null>(null);

  // Voice & Biometrics state
  const [voiceStatus, setVoiceStatus] = useState<VoiceStatus | null>(null);
  const [thresholdVal, setThresholdVal] = useState(0.42);
  const [scannedClips, setScannedClips] = useState<ScannedClip[]>([]);
  const [scanSummary, setScanSummary] = useState<{ good: number; outliers: number; folder: string } | null>(null);
  const [scanningFolder, setScanningFolder] = useState(false);

  // In-app mic recorder + Live Test My Voice state
  const [recording, setRecording] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [testVerifyBusy, setTestVerifyBusy] = useState(false);
  const [testVerifyResult, setTestVerifyResult] = useState<{
    matched_speaker: string;
    threshold: number;
    vad_passed: boolean;
    provider: string;
    latency_ms: number;
    duration_s: number;
    quality: string;
  } | null>(null);
  const audioChunksRef = useRef<Float32Array[]>([]);
  const audioCtxRef = useRef<AudioContext | null>(null);
  const mediaStreamRef = useRef<MediaStream | null>(null);

  const [calPrompts, setCalPrompts] = useState<CalibrationPrompt[]>([]);
  const [calDistance, setCalDistance] = useState<"desk" | "2m">("desk");
  const [calTv, setCalTv] = useState<"off" | "on">("off");
  const [banner, setBanner] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  // Skill Builder / Edit / Distill Wizard state
  const [skillWizardOpen, setSkillWizardOpen] = useState(false);
  const [skillWizardMode, setSkillWizardMode] = useState<"create" | "edit" | "distill">("create");
  const [skillStep, setSkillStep] = useState(0);
  const [newSkillName, setNewSkillName] = useState("");
  const [newSkillRecipe, setNewSkillRecipe] = useState("");
  const [newSkillVerified, setNewSkillVerified] = useState(true);
  const [savingSkill, setSavingSkill] = useState(false);

  // Voice Calibration Wizard state
  const [voiceWizardOpen, setVoiceWizardOpen] = useState(false);
  const [voiceStep, setVoiceStep] = useState(0);
  const [calMuted, setCalMuted] = useState(false);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [skRes, vRes, pRes, tRes] = await Promise.all([
        invoke<Record<string, unknown>>("hive_skills_list").catch(() => null),
        invoke<Record<string, unknown>>("hive_voice_status").catch(() => null),
        invoke<Record<string, unknown>>("hive_calibration_prompts", {
          distance: calDistance,
          tv: calTv,
        }).catch(() => null),
        invoke<Record<string, unknown>>("hive_turn_log", { limit: 10 }).catch(() => null),
      ]);
      if (skRes && Array.isArray(skRes.skills)) {
        setSkills(skRes.skills as SkillRecord[]);
      }
      if (vRes && vRes.ok) {
        const th = Number(vRes.cosine_threshold ?? 0.42);
        setThresholdVal(th);
        setVoiceStatus({
          model: String(vRes.model ?? "speechbrain/spkrec-ecapa-voxceleb"),
          dim: Number(vRes.dim ?? 192),
          cosine_threshold: th,
          profile_count: Number(vRes.profile_count ?? 0),
          profiles: Array.isArray(vRes.profiles) ? (vRes.profiles as VoiceProfile[]) : [],
          folders: Array.isArray(vRes.folders) ? (vRes.folders as VoiceFolderSummary[]) : [],
          operator_wav_count: Number(vRes.operator_wav_count ?? 0),
          operator_wav_bytes: Number(vRes.operator_wav_bytes ?? 0),
          last_speaker_embedding_ready: Boolean(vRes.last_speaker_embedding_ready),
          cuda_available: Boolean(vRes.cuda_available),
        });
      }
      if (pRes && Array.isArray(pRes.prompts)) {
        setCalPrompts(pRes.prompts as CalibrationPrompt[]);
      }
      if (tRes && Array.isArray(tRes.turns)) {
        setRecentTurns(tRes.turns as TurnSummary[]);
      }
    } finally {
      setLoading(false);
    }
  }, [calDistance, calTv]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const filteredSkills = useMemo(() => {
    const q = skillQuery.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter(
      (s) => s.name.toLowerCase().includes(q) || s.recipe.toLowerCase().includes(q)
    );
  }, [skills, skillQuery]);

  const draftCheck = useMemo(
    () => validateSkillDraft(newSkillName, newSkillRecipe),
    [newSkillName, newSkillRecipe]
  );

  const handleSaveSkill = async () => {
    setSavingSkill(true);
    setBanner(null);
    try {
      await invoke("hive_skills_upsert", {
        payload: {
          name: newSkillName.trim(),
          recipe: newSkillRecipe.trim(),
          verified: newSkillVerified,
        },
      });
      setSkillWizardOpen(false);
      setSkillStep(0);
      setBanner({
        kind: "ok",
        text: `Saved skill "${newSkillName.trim()}" to local semantic database.`,
      });
      setNewSkillName("");
      setNewSkillRecipe("");
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setSavingSkill(false);
    }
  };

  const handleRunSkill = async () => {
    if (!runSkillName || !runInput.trim()) return;
    setRunBusy(true);
    setBanner(null);
    setRunResult(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_skills_run", {
        name: runSkillName,
        input: runInput.trim(),
      });
      setRunResult({
        name: runSkillName,
        reply: String(res?.reply ?? ""),
        elapsed_ms: Number(res?.elapsed_ms ?? 0),
        turn_id: typeof res?.turn_id === "string" ? res.turn_id : null,
      });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setRunBusy(false);
    }
  };

  const handleDistillTurn = async (turnId: string) => {
    setBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_skills_distill", { turnId });
      setSkillWizardMode("distill");
      setNewSkillName(String(res?.name ?? ""));
      setNewSkillRecipe(String(res?.recipe ?? ""));
      setNewSkillVerified(false);
      setSkillStep(0);
      setSkillWizardOpen(true);
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleExportSkills = async () => {
    try {
      const res = await invoke<Record<string, unknown>>("hive_skills_export");
      const jsonText = JSON.stringify(res, null, 2);
      await invoke("hud_clipboard_text", { text: jsonText }).catch(() => null);
      setBanner({
        kind: "ok",
        text: `Copied scrubbed skills pack (${Number(res?.count ?? 0)} skills) to clipboard.`,
      });
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleImportSkillsFile = async (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    if (!file) return;
    try {
      const raw = await file.text();
      const parsed = JSON.parse(raw);
      const res = await invoke<Record<string, unknown>>("hive_skills_import", {
        payload: parsed,
      });
      setBanner({
        kind: "ok",
        text: `Imported ${Number(res?.imported ?? 0)} scrubbed skill(s) from ${file.name}.`,
      });
      ev.target.value = "";
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleDeleteSkill = async (name: string) => {
    try {
      await invoke("hive_skills_delete", { name });
      setConfirmDeleteSkill(null);
      setBanner({ kind: "ok", text: `Deleted skill "${name}".` });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleSaveVoiceSettings = async (
    nextThreshold = thresholdVal,
    rolePatch?: Record<string, string>
  ) => {
    try {
      await invoke("hive_voice_settings_post", {
        payload: {
          cosine_threshold: nextThreshold,
          speaker_roles: rolePatch,
        },
      });
      setBanner({
        kind: "ok",
        text: `Voice verification settings saved (threshold ${nextThreshold.toFixed(2)}).`,
      });
      await loadAll();
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const handleScanFolder = async (folderPath: string) => {
    setScanningFolder(true);
    setBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_voice_scan_folder", {
        folder: folderPath,
      });
      setScannedClips(Array.isArray(res?.clips) ? (res.clips as ScannedClip[]) : []);
      setScanSummary({
        good: Number(res?.good_count ?? 0),
        outliers: Number(res?.outlier_count ?? 0),
        folder: folderPath,
      });
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setScanningFolder(false);
    }
  };

  const startMicCapture = async () => {
    setBanner(null);
    setTestVerifyResult(null);
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: false,
          noiseSuppression: false,
          autoGainControl: false,
        },
      });
      mediaStreamRef.current = stream;
      const ctx = new AudioContext({ sampleRate: 16000 });
      audioCtxRef.current = ctx;
      const src = ctx.createMediaStreamSource(stream);
      const proc = ctx.createScriptProcessor(2048, 1, 1);
      audioChunksRef.current = [];
      proc.onaudioprocess = (ev) => {
        const ch = ev.inputBuffer.getChannelData(0);
        audioChunksRef.current.push(new Float32Array(ch));
        let peak = 0;
        for (let i = 0; i < ch.length; i += 1) {
          const v = Math.abs(ch[i]);
          if (v > peak) peak = v;
        }
        setMicLevel(Math.min(100, Math.round(peak * 140)));
      };
      src.connect(proc);
      proc.connect(ctx.destination);
      setRecording(true);
    } catch (e) {
      setBanner({
        kind: "err",
        text: `Mic capture unavailable in webview (${e instanceof Error ? e.message : String(e)}).`,
      });
    }
  };

  const stopMicAndVerify = async () => {
    setRecording(false);
    setMicLevel(0);
    mediaStreamRef.current?.getTracks().forEach((t) => t.stop());
    const sr = audioCtxRef.current?.sampleRate ?? 16000;
    await audioCtxRef.current?.close().catch(() => null);
    const totalLen = audioChunksRef.current.reduce((a, b) => a + b.length, 0);
    const merged = new Float32Array(totalLen);
    let offset = 0;
    for (const c of audioChunksRef.current) {
      merged.set(c, offset);
      offset += c.length;
    }
    const wavB64 = encodePcm16WavBase64(merged, sr);
    setTestVerifyBusy(true);
    try {
      const res = await invoke<Record<string, unknown>>("hive_voice_test_verify", { wavB64 });
      setTestVerifyResult({
        matched_speaker: res.matched_speaker ? String(res.matched_speaker) : "Unverified (ECAPA RPC unavailable)",
        threshold: Number(res.threshold ?? thresholdVal),
        vad_passed: Boolean(res.vad_passed),
        provider: String(res.provider ?? "CPU"),
        latency_ms: Number(res.latency_ms ?? 0),
        duration_s: Number(res.duration_s ?? 0),
        quality: String(res.quality ?? "unknown"),
      });
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    } finally {
      setTestVerifyBusy(false);
    }
  };

  const handleToggleCalMute = async (muted: boolean) => {
    try {
      await invoke("hive_calibration_mute", { muted });
      setCalMuted(muted);
    } catch (e) {
      setBanner({ kind: "err", text: e instanceof Error ? e.message : String(e) });
    }
  };

  const recordedCount = useMemo(
    () => calPrompts.filter((p) => p.recorded).length,
    [calPrompts]
  );

  return (
    <div className="settings-root" data-testid="studio-pane">
      <div className="settings-header">
        <div>
          <h1 className="settings-title">Skills & Voice Studio</h1>
          <div className="settings-subtitle">
            Distilled Procedural Skills, Speaker Biometrics, and In-App Audio Calibration
          </div>
        </div>
        <div className="settings-header-actions">
          <button
            type="button"
            className="hud-btn primary"
            data-testid="studio-new-skill-wizard-btn"
            onClick={() => {
              setSkillWizardMode("create");
              setNewSkillName("");
              setNewSkillRecipe("");
              setNewSkillVerified(true);
              setSkillStep(0);
              setSkillWizardOpen(true);
            }}
          >
            <Plus size={13} /> New Skill Wizard
          </button>
          <button
            type="button"
            className="hud-btn"
            data-testid="studio-voice-wizard-btn"
            onClick={() => {
              setVoiceStep(0);
              setVoiceWizardOpen(true);
            }}
          >
            <Mic size={13} /> Voice Calibration Wizard
          </button>
          <button
            type="button"
            className="hud-btn"
            onClick={() => void loadAll()}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "spin" : ""} /> Refresh
          </button>
        </div>
      </div>

      <div className="settings-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={tab === "skills"}
          data-testid="studio-tab-skills"
          className={`settings-tab${tab === "skills" ? " active" : ""}`}
          onClick={() => setTab("skills")}
        >
          <Sparkles size={14} /> Procedural Skills ({skills.length})
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "voice"}
          data-testid="studio-tab-voice"
          className={`settings-tab${tab === "voice" ? " active" : ""}`}
          onClick={() => setTab("voice")}
        >
          <Volume2 size={14} /> Voice & Biometrics ({voiceStatus?.profile_count ?? 0})
        </button>
      </div>

      {banner ? (
        <div className={`settings-banner ${banner.kind}`} data-testid="studio-banner">
          {banner.text}
        </div>
      ) : null}

      <div className="settings-content hud-scroll">
        {tab === "skills" ? (
          <div className="settings-stack">
            <section className="settings-card" data-testid="studio-skills-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Verified Procedural Skills</h2>
                  <p className="settings-card-desc">
                    Edit, run live tests, distill from recent Activity turns, or export/import scrubbed JSON packs.
                  </p>
                </div>
                <div className="settings-inline-row" style={{ gap: 8 }}>
                  <div className="studio-search-box">
                    <Search size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                    <input
                      data-testid="studio-skill-search"
                      value={skillQuery}
                      onChange={(e) => setSkillQuery(e.target.value)}
                      placeholder="Filter skills…"
                    />
                  </div>
                  <button
                    type="button"
                    className="hud-btn"
                    data-testid="studio-skills-export-btn"
                    onClick={() => void handleExportSkills()}
                  >
                    <Download size={12} /> Export JSON
                  </button>
                  <label className="hud-btn" style={{ cursor: "pointer" }} data-testid="studio-skills-import-label">
                    <Upload size={12} /> Import JSON
                    <input
                      type="file"
                      accept=".json,application/json"
                      style={{ display: "none" }}
                      onChange={(e) => void handleImportSkillsFile(e)}
                    />
                  </label>
                </div>
              </div>

              {recentTurns.length > 0 ? (
                <div className="settings-inline-row" style={{ marginBottom: 10, flexWrap: "wrap" }}>
                  <span className="settings-doctor-detail">
                    <Wand2 size={12} style={{ verticalAlign: "-2px", marginRight: 4 }} />
                    Distill from recent Activity turn:
                  </span>
                  {recentTurns.slice(0, 3).map((t) => (
                    <button
                      key={t.turn_id}
                      type="button"
                      className="hud-btn"
                      data-testid={`studio-distill-${t.turn_id}`}
                      onClick={() => void handleDistillTurn(t.turn_id)}
                    >
                      {(t.user_text || t.prompt || t.turn_id).slice(0, 28)}…
                    </button>
                  ))}
                </div>
              ) : null}

              {runSkillName ? (
                <div className="settings-card" style={{ marginBottom: 12 }} data-testid="skill-run-drawer">
                  <div className="settings-card-head">
                    <div className="settings-doctor-name mono">Test Skill: {runSkillName}</div>
                    <button type="button" className="hud-btn" onClick={() => setRunSkillName(null)}>
                      Close
                    </button>
                  </div>
                  <div className="settings-inline-row" style={{ gap: 8, marginTop: 6 }}>
                    <input
                      className="settings-input"
                      data-testid="skill-run-input"
                      value={runInput}
                      onChange={(e) => setRunInput(e.target.value)}
                      placeholder="Enter test input for this skill…"
                    />
                    <button
                      type="button"
                      className="hud-btn primary"
                      data-testid="skill-run-exec-btn"
                      disabled={runBusy || !runInput.trim()}
                      onClick={() => void handleRunSkill()}
                    >
                      <Play size={12} /> {runBusy ? "Running…" : "Run Now"}
                    </button>
                  </div>
                  {runResult ? (
                    <div className="settings-banner ok" style={{ marginTop: 8 }} data-testid="skill-run-result">
                      <div className="mono" style={{ fontSize: 11, marginBottom: 4 }}>
                        {runResult.name} · {runResult.elapsed_ms} ms
                        {runResult.turn_id ? ` · turn ${runResult.turn_id.slice(0, 8)}` : ""}
                      </div>
                      <div>{runResult.reply || "(empty reply)"}</div>
                    </div>
                  ) : null}
                </div>
              ) : null}

              {filteredSkills.length === 0 ? (
                <div className="settings-doctor-detail" data-testid="studio-skills-empty">
                  No matching skills. Click New Skill Wizard to author a reusable procedure.
                </div>
              ) : (
                <div className="settings-stack" data-testid="studio-skills-list">
                  {filteredSkills.map((sk) => (
                    <div key={sk.name} className="settings-doctor-row" data-testid={`skill-row-${sk.name}`}>
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div className="settings-doctor-name mono">
                          {sk.name}{" "}
                          {sk.verified ? (
                            <span className="settings-status-pill ok" style={{ marginLeft: 6 }}>
                              Verified
                            </span>
                          ) : null}
                        </div>
                        <div className="settings-doctor-detail studio-recipe-clamp" style={{ marginTop: 3 }}>
                          {formatSkillRecipePreview(sk.recipe)}
                        </div>
                        <div className="settings-doctor-detail mono" style={{ marginTop: 2, opacity: 0.78 }}>
                          {formatSkillRunStats(sk.success_count, sk.failure_count, sk.last_used)}
                        </div>
                      </div>
                      <div className="settings-inline-row">
                        <button
                          type="button"
                          className="hud-btn"
                          data-testid={`skill-run-btn-${sk.name}`}
                          onClick={() => {
                            setRunSkillName(sk.name);
                            setRunResult(null);
                          }}
                        >
                          <Play size={12} /> Run
                        </button>
                        <button
                          type="button"
                          className="hud-btn"
                          data-testid={`skill-edit-btn-${sk.name}`}
                          onClick={() => {
                            setSkillWizardMode("edit");
                            setNewSkillName(sk.name);
                            setNewSkillRecipe(sk.recipe);
                            setNewSkillVerified(Boolean(sk.verified));
                            setSkillStep(0);
                            setSkillWizardOpen(true);
                          }}
                        >
                          <Edit3 size={12} /> Edit
                        </button>
                        {confirmDeleteSkill === sk.name ? (
                          <>
                            <button
                              type="button"
                              className="hud-btn primary"
                              data-testid={`skill-confirm-delete-${sk.name}`}
                              onClick={() => void handleDeleteSkill(sk.name)}
                            >
                              Confirm
                            </button>
                            <button
                              type="button"
                              className="hud-btn"
                              onClick={() => setConfirmDeleteSkill(null)}
                            >
                              Cancel
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            className="hud-btn"
                            data-testid={`skill-delete-${sk.name}`}
                            onClick={() => setConfirmDeleteSkill(sk.name)}
                          >
                            <Trash2 size={12} />
                          </button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        ) : (
          <div className="settings-grid" data-testid="studio-voice-panel">
            {/* Enrolled Speaker Profiles + Roles + Empirical Threshold */}
            <section className="settings-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Speaker Biometrics & Threshold</h2>
                  <p className="settings-card-desc">
                    {voiceStatus
                      ? `${voiceStatus.model} (${voiceStatus.dim}-dim) · ${voiceStatus.cuda_available ? "CUDA GPU Ready" : "CPU Mode"}`
                      : "Local ECAPA speaker profiles"}
                  </p>
                </div>
                <span className={`settings-status-pill ${voiceStatus?.cuda_available ? "ok" : "warn"}`}>
                  {voiceStatus?.cuda_available ? "CUDA" : "CPU"}
                </span>
              </div>

              <div className="settings-form-row" style={{ marginTop: 8 }}>
                <label className="settings-label">
                  Empirical Cosine Match Threshold: <strong className="mono">{thresholdVal.toFixed(2)}</strong>
                </label>
                <div className="settings-inline-row" style={{ gap: 10 }}>
                  <input
                    type="range"
                    min="0.20"
                    max="0.80"
                    step="0.01"
                    data-testid="voice-threshold-slider"
                    value={thresholdVal}
                    onChange={(e) => setThresholdVal(Number(e.target.value))}
                    style={{ flex: 1 }}
                  />
                  <button
                    type="button"
                    className="hud-btn"
                    data-testid="voice-threshold-save"
                    onClick={() => void handleSaveVoiceSettings(thresholdVal)}
                  >
                    Save Threshold
                  </button>
                </div>
              </div>

              <div className="settings-stack" style={{ marginTop: 10 }}>
                {voiceStatus && voiceStatus.profiles.length > 0 ? (
                  voiceStatus.profiles.map((p) => (
                    <div key={p.name} className="settings-doctor-row" data-testid={`voice-profile-${p.name}`}>
                      <div>
                        <div className="settings-doctor-name">{p.name}</div>
                        <div className="settings-doctor-detail mono">
                          {p.samples} ECAPA sample(s)
                        </div>
                      </div>
                      <select
                        className="settings-input"
                        style={{ maxWidth: 130 }}
                        data-testid={`voice-role-${p.name}`}
                        value={p.role}
                        onChange={(e) =>
                          void handleSaveVoiceSettings(thresholdVal, { [p.name]: e.target.value })
                        }
                      >
                        <option value="owner">Owner</option>
                        <option value="additional">Additional</option>
                        <option value="guest">Guest</option>
                      </select>
                    </div>
                  ))
                ) : (
                  <div className="settings-doctor-detail">
                    No speaker voiceprints found in voiceprints.json yet.
                  </div>
                )}
              </div>
            </section>

            {/* In-App Test My Voice + Non-Destructive Folder Scan & Outlier Review */}
            <section className="settings-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Test My Voice & Corpus Audit</h2>
                  <p className="settings-card-desc">
                    Record in-app with live level meter, or scan preserved WAV folders for duration, clipping, and VAD quality (read-only).
                  </p>
                </div>
              </div>

              <div className="settings-inline-row" style={{ gap: 8, marginTop: 8 }}>
                {!recording ? (
                  <button
                    type="button"
                    className="hud-btn primary"
                    data-testid="voice-record-start"
                    disabled={testVerifyBusy}
                    onClick={() => void startMicCapture()}
                  >
                    <Mic size={13} /> Test My Voice (Record)
                  </button>
                ) : (
                  <button
                    type="button"
                    className="hud-btn primary"
                    data-testid="voice-record-stop"
                    onClick={() => void stopMicAndVerify()}
                  >
                    <Square size={12} /> Stop & Verify
                  </button>
                )}
                <div
                  style={{
                    flex: 1,
                    height: 8,
                    borderRadius: 999,
                    background: "var(--bg-canvas)",
                    border: "1px solid var(--border-subtle)",
                    overflow: "hidden",
                  }}
                  aria-label="Live microphone level"
                >
                  <div
                    style={{
                      width: `${micLevel}%`,
                      height: "100%",
                      background: micLevel > 90 ? "var(--status-err)" : "var(--accent)",
                      transition: "width 80ms linear",
                    }}
                  />
                </div>
              </div>

              {testVerifyResult ? (
                <div className="settings-banner ok" style={{ marginTop: 8 }} data-testid="voice-verify-result">
                  <div className="mono" style={{ fontSize: 11 }}>
                    Matched: {testVerifyResult.matched_speaker} · Threshold {testVerifyResult.threshold.toFixed(2)} ·{" "}
                    {testVerifyResult.provider} · {testVerifyResult.latency_ms} ms
                  </div>
                  <div style={{ fontSize: 11, marginTop: 2 }}>
                    Duration {testVerifyResult.duration_s}s · Quality: {formatVoiceQualityLabel(testVerifyResult.quality)}
                  </div>
                </div>
              ) : null}

              <div className="settings-stack" style={{ marginTop: 12 }}>
                {(voiceStatus?.folders ?? []).map((f) => (
                  <div key={f.id} className="settings-doctor-row" data-testid={`voice-folder-${f.id}`}>
                    <div>
                      <div className="settings-doctor-name mono">{f.id}</div>
                      <div className="settings-doctor-detail mono">
                        {f.wav_count} WAVs · {(f.bytes / (1024 * 1024)).toFixed(2)} MB
                      </div>
                    </div>
                    <button
                      type="button"
                      className="hud-btn"
                      data-testid={`voice-scan-${f.id}`}
                      disabled={scanningFolder || f.wav_count === 0}
                      onClick={() => void handleScanFolder(f.path)}
                    >
                      <FolderSearch size={12} /> {scanningFolder ? "Scanning…" : "Inspect Quality"}
                    </button>
                  </div>
                ))}
              </div>

              {scanSummary ? (
                <div style={{ marginTop: 10 }} data-testid="voice-scan-results">
                  <div className="settings-doctor-detail mono" style={{ marginBottom: 6 }}>
                    Scanned: {scanSummary.good} good · {scanSummary.outliers} outlier(s) (read-only)
                  </div>
                  <div className="settings-stack" style={{ maxHeight: 150, overflowY: "auto" }}>
                    {scannedClips.slice(0, 12).map((c) => (
                      <div key={c.filename} className="settings-doctor-row">
                        <span className="mono" style={{ fontSize: 11 }}>
                          {c.filename} · {c.duration_s ?? 0}s · VAD {c.vad_speech_pct ?? 0}%
                        </span>
                        <span className={`settings-status-pill ${c.quality === "good" ? "ok" : "warn"}`}>
                          {formatVoiceQualityLabel(c.quality)}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}
            </section>
          </div>
        )}
      </div>

      {/* Reusable Guided Wizard 1: New / Edit / Distill Procedural Skill */}
      {skillWizardOpen ? (
        <WizardShell
          testId="skill-wizard"
          title={
            skillWizardMode === "edit"
              ? "Edit Procedural Skill"
              : skillWizardMode === "distill"
                ? "Distill Skill from Activity Turn"
                : "New Procedural Skill"
          }
          subtitle="Create or refine a reusable, verified workflow stored in your local semantic database."
          steps={[
            { id: "identity", label: "Name" },
            { id: "recipe", label: "Procedure" },
            { id: "review", label: "Review & Save" },
          ]}
          activeStep={skillStep}
          onStepChange={setSkillStep}
          onClose={() => setSkillWizardOpen(false)}
          onFinish={() => void handleSaveSkill()}
          busy={savingSkill}
          finishLabel="Save Skill"
          canProceed={
            skillStep === 0
              ? draftCheck.nameValid
              : skillStep === 1
                ? draftCheck.recipeValid
                : draftCheck.valid
          }
        >
          {skillStep === 0 ? (
            <div className="settings-form-row">
              <label className="settings-label">Skill Name (kebab-case recommended)</label>
              <input
                className="settings-input mono"
                data-testid="skill-wiz-name"
                value={newSkillName}
                onChange={(e) => setNewSkillName(e.target.value)}
                placeholder="e.g. rust-clippy-fix-loop"
              />
            </div>
          ) : skillStep === 1 ? (
            <div className="settings-form-row">
              <label className="settings-label">When to use & exact steps</label>
              <textarea
                className="settings-input"
                rows={5}
                data-testid="skill-wiz-recipe"
                value={newSkillRecipe}
                onChange={(e) => setNewSkillRecipe(e.target.value)}
                placeholder="Describe when BUTTERSAUCE should apply this skill and the exact verified steps…"
              />
            </div>
          ) : (
            <div className="settings-stack">
              <div className="settings-doctor-row">
                <div>
                  <div className="settings-doctor-name mono">{newSkillName.trim()}</div>
                  <div className="settings-doctor-detail">{newSkillRecipe.trim()}</div>
                </div>
              </div>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12 }}>
                <input
                  type="checkbox"
                  checked={newSkillVerified}
                  onChange={(e) => setNewSkillVerified(e.target.checked)}
                />
                Mark as Verified immediately
              </label>
            </div>
          )}
        </WizardShell>
      ) : null}

      {/* Reusable Guided Wizard 2: Voice & Audio Calibration */}
      {voiceWizardOpen ? (
        <WizardShell
          testId="voice-wizard"
          title="Voice & Biometrics Calibration"
          subtitle="Non-destructively verify your enrolled profiles, condition tags, and calibration prompts."
          steps={[
            { id: "inventory", label: "Existing Assets" },
            { id: "conditions", label: "Acoustic Setup" },
            { id: "prompts", label: "Prompts & Mute" },
          ]}
          activeStep={voiceStep}
          onStepChange={setVoiceStep}
          onClose={() => {
            if (calMuted) void handleToggleCalMute(false);
            setVoiceWizardOpen(false);
          }}
          onFinish={() => {
            if (calMuted) void handleToggleCalMute(false);
            setVoiceWizardOpen(false);
            setBanner({ kind: "ok", text: "Voice calibration session closed cleanly." });
          }}
          finishLabel="Done"
        >
          {voiceStep === 0 ? (
            <div className="settings-stack">
              <div className="settings-doctor-row">
                <div>
                  <div className="settings-doctor-name">Enrolled Voiceprints</div>
                  <div className="settings-doctor-detail mono">
                    {voiceStatus?.profile_count ?? 0} speaker profile(s) preserved
                  </div>
                </div>
                <CheckCircle2 size={16} style={{ color: "var(--status-ok)" }} />
              </div>
              <div className="settings-doctor-row">
                <div>
                  <div className="settings-doctor-name">Existing Operator WAV Recordings</div>
                  <div className="settings-doctor-detail mono">
                    {voiceStatus?.operator_wav_count ?? 0} clips intact across {voiceStatus?.folders.length ?? 0} folder(s)
                  </div>
                </div>
                <span className="settings-status-pill ok">Protected</span>
              </div>
            </div>
          ) : voiceStep === 1 ? (
            <div className="settings-stack">
              <div className="settings-form-row">
                <label className="settings-label">Microphone Distance</label>
                <select
                  className="settings-input"
                  value={calDistance}
                  onChange={(e) => setCalDistance(e.target.value as "desk" | "2m")}
                >
                  <option value="desk">Desk (near-field)</option>
                  <option value="2m">2 Meters (far-field)</option>
                </select>
              </div>
              <div className="settings-form-row">
                <label className="settings-label">Background TV / Room Noise</label>
                <select
                  className="settings-input"
                  value={calTv}
                  onChange={(e) => setCalTv(e.target.value as "off" | "on")}
                >
                  <option value="off">Quiet / TV Off</option>
                  <option value="on">TV / Ambient Speech On</option>
                </select>
              </div>
            </div>
          ) : (
            <div className="settings-stack">
              <div className="settings-inline-row" style={{ justifyContent: "space-between" }}>
                <span className="settings-doctor-detail">
                  Mute live ASR during calibration so prompts don&apos;t trigger assistant turns:
                </span>
                <button
                  type="button"
                  className={`hud-btn${calMuted ? " primary" : ""}`}
                  data-testid="voice-wiz-mute-btn"
                  onClick={() => void handleToggleCalMute(!calMuted)}
                >
                  {calMuted ? "Unmute ASR" : "Mute ASR (30s TTL)"}
                </button>
              </div>
              <div className="settings-doctor-detail mono">
                Loaded {calPrompts.length} prompts ({recordedCount} already recorded).
              </div>
              {calPrompts.slice(0, 4).map((p) => (
                <div key={p.id} className="settings-doctor-row">
                  <div>
                    <div className="settings-doctor-name">{p.text}</div>
                    <div className="settings-doctor-detail mono">
                      {p.id} · {p.lang.toUpperCase()} · {p.split}
                    </div>
                  </div>
                  <span className={`settings-status-pill ${p.recorded ? "ok" : "warn"}`}>
                    {p.recorded ? "Recorded" : "Pending"}
                  </span>
                </div>
              ))}
            </div>
          )}
        </WizardShell>
      ) : null}
    </div>
  );
}
