import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  Cpu,
  KeyRound,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  PROVIDER_PRESETS,
  formatDoctorStatusLabel,
  getProviderPreset,
  type ProviderKind,
} from "../settings-helpers";

interface DoctorCheckItem {
  id: string;
  name: string;
  status: string;
  detail: string;
  fix?: string | null;
}

interface FirstRunWizardProps {
  open: boolean;
  onClose: () => void;
  onCompleted: () => void;
}

export function FirstRunWizard({ open, onClose, onCompleted }: FirstRunWizardProps) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [mode, setMode] = useState<"ollama" | "api_key">("ollama");
  const [providerKind, setProviderKind] = useState<ProviderKind>("openai");
  const [baseUrl, setBaseUrl] = useState("http://127.0.0.1:11434");
  const [apiKey, setApiKey] = useState("");
  const [discoveredModels, setDiscoveredModels] = useState<string[]>([]);
  const [workerModel, setWorkerModel] = useState("");
  const [fastVoiceModel, setFastVoiceModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [infoMsg, setInfoMsg] = useState<string | null>(null);
  const [doctorChecks, setDoctorChecks] = useState<DoctorCheckItem[]>([]);
  const [localOnly, setLocalOnly] = useState(true);

  useEffect(() => {
    if (!open) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, onClose]);

  const effectiveKind: ProviderKind = mode === "ollama" ? "ollama" : providerKind;

  useEffect(() => {
    const preset = getProviderPreset(effectiveKind);
    setBaseUrl(preset.defaultBaseUrl);
  }, [effectiveKind]);

  const runDoctor = useCallback(async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await invoke<{ checks?: DoctorCheckItem[] }>("hive_doctor_get");
      setDoctorChecks(Array.isArray(res?.checks) ? res.checks : []);
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }, []);

  const handleStep1Next = async () => {
    setBusy(true);
    setErrorMsg(null);
    setInfoMsg(null);
    try {
      if (mode === "api_key" && apiKey.trim()) {
        await invoke("hive_settings_keys_post", {
          payload: { action: "set", provider: effectiveKind, api_key: apiKey.trim() },
        });
        setApiKey("");
      }
      await invoke("hive_settings_models_post", {
        payload: {
          action: "upsert_provider",
          provider: {
            id: effectiveKind,
            name: getProviderPreset(effectiveKind).label,
            kind: effectiveKind,
            base_url: baseUrl.trim(),
            enabled: true,
          },
        },
      });
      // Attempt live model discovery (non-fatal if offline or local-only blocked)
      try {
        const disc = await invoke<{
          ok?: boolean;
          models?: Array<{ id?: string }>;
          error?: string;
        }>("hive_settings_models_discover", {
          payload: {
            provider_id: effectiveKind,
            kind: effectiveKind,
            base_url: baseUrl.trim(),
          },
        });
        if (disc?.ok && Array.isArray(disc.models)) {
          const ids = disc.models
            .map((m) => (typeof m.id === "string" ? m.id : ""))
            .filter(Boolean);
          setDiscoveredModels(ids);
          if (ids.length > 0) {
            setWorkerModel((prev) => prev || ids[0]);
            setFastVoiceModel((prev) => prev || ids[Math.min(1, ids.length - 1)]);
          }
          setInfoMsg(`Discovered ${ids.length} model${ids.length === 1 ? "" : "s"}.`);
        } else if (disc?.error) {
          setInfoMsg(disc.error);
        }
      } catch (discErr) {
        setInfoMsg(discErr instanceof Error ? discErr.message : String(discErr));
      }
      setStep(2);
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStep2Next = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const roles: Record<string, { provider_id: string; model: string }> = {};
      if (workerModel.trim()) {
        roles.worker = { provider_id: effectiveKind, model: workerModel.trim() };
      }
      if (fastVoiceModel.trim()) {
        roles.fast_voice = { provider_id: effectiveKind, model: fastVoiceModel.trim() };
      }
      if (Object.keys(roles).length > 0) {
        await invoke("hive_settings_models_post", {
          payload: { action: "set_roles", roles },
        });
      }
      setStep(3);
      await runDoctor();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  const handleFinish = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      await invoke("hive_pane_action", {
        action: "profile_save",
        args: { local_only: localOnly },
      });
      window.localStorage.setItem("buttersauce.wizard.completed", "1");
      onCompleted();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;

  return (
    <div
      className="cmdk-backdrop"
      data-testid="first-run-wizard"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="cmdk-modal settings-wizard-modal"
        role="dialog"
        aria-modal="true"
        aria-label="BUTTERSAUCE First-Run Setup Wizard"
      >
        <div className="settings-wizard-head">
          <div>
            <div className="settings-wizard-title">Buttersauce First-Run Setup</div>
            <div className="settings-wizard-sub">
              Step {step} of 3 ·{" "}
              {step === 1
                ? "Choose Inference Provider"
                : step === 2
                  ? "Assign Role Models"
                  : "Verify Environment"}
            </div>
          </div>
          <button
            type="button"
            className="ws-icon-btn"
            data-testid="wizard-close-btn"
            onClick={onClose}
            aria-label="Close setup wizard"
          >
            <X size={14} />
          </button>
        </div>

        <div className="settings-wizard-steps" aria-hidden="true">
          <span className={`settings-step-pill${step >= 1 ? " active" : ""}`}>1. Provider</span>
          <span className={`settings-step-pill${step >= 2 ? " active" : ""}`}>2. Role Models</span>
          <span className={`settings-step-pill${step >= 3 ? " active" : ""}`}>3. Doctor Check</span>
        </div>

        {errorMsg ? (
          <div className="settings-banner error" data-testid="wizard-error">
            <AlertTriangle size={14} />
            <span>{errorMsg}</span>
          </div>
        ) : null}

        {infoMsg && step === 2 ? (
          <div className="settings-banner info" data-testid="wizard-info">
            <ShieldCheck size={14} />
            <span>{infoMsg}</span>
          </div>
        ) : null}

        <div className="settings-wizard-body">
          {step === 1 ? (
            <div className="settings-stack">
              <div className="settings-choice-grid">
                <button
                  type="button"
                  data-testid="wizard-choice-ollama"
                  className={`settings-choice-card${mode === "ollama" ? " active" : ""}`}
                  onClick={() => setMode("ollama")}
                >
                  <Cpu size={16} />
                  <div className="settings-choice-title">Local Ollama</div>
                  <div className="settings-choice-desc">
                    100% private local inference. No cloud keys required.
                  </div>
                </button>
                <button
                  type="button"
                  data-testid="wizard-choice-apikey"
                  className={`settings-choice-card${mode === "api_key" ? " active" : ""}`}
                  onClick={() => setMode("api_key")}
                >
                  <KeyRound size={16} />
                  <div className="settings-choice-title">Bring Your Own API Key</div>
                  <div className="settings-choice-desc">
                    Connect OpenAI, Anthropic, Gemini, OpenRouter, or custom endpoint.
                  </div>
                </button>
              </div>

              {mode === "api_key" ? (
                <div className="settings-form-grid">
                  <label className="settings-field">
                    <span>Provider</span>
                    <select
                      className="settings-select"
                      data-testid="wizard-provider-select"
                      value={providerKind}
                      onChange={(e) => setProviderKind(e.target.value as ProviderKind)}
                    >
                      {PROVIDER_PRESETS.filter((p) => p.id !== "ollama").map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.label}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="settings-field">
                    <span>API Key (stored in Key Vault)</span>
                    <input
                      type="password"
                      className="settings-input mono"
                      data-testid="wizard-apikey-input"
                      value={apiKey}
                      onChange={(e) => setApiKey(e.target.value)}
                      placeholder="sk-..."
                      autoComplete="off"
                    />
                  </label>
                </div>
              ) : null}

              <label className="settings-field">
                <span>Endpoint Base URL</span>
                <input
                  type="text"
                  className="settings-input mono"
                  data-testid="wizard-baseurl-input"
                  value={baseUrl}
                  onChange={(e) => setBaseUrl(e.target.value)}
                />
              </label>
              <label className="settings-field" style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
                <input
                  type="checkbox"
                  data-testid="wizard-local-only"
                  checked={localOnly}
                  onChange={(e) => setLocalOnly(e.target.checked)}
                  style={{ marginTop: 3 }}
                />
                <span>
                  Keep this machine Local Only. Cloud discovery, remote MCP, and outbound research fail closed.
                </span>
              </label>
            </div>
          ) : null}

          {step === 2 ? (
            <div className="settings-stack">
              <div className="settings-help-text">
                Assign models discovered from <code>{getProviderPreset(effectiveKind).label}</code>{" "}
                or type a model ID directly.
              </div>
              <label className="settings-field">
                <span>Worker Model (Primary coding & tools)</span>
                <input
                  type="text"
                  list="wizard-discovered-models"
                  className="settings-input mono"
                  data-testid="wizard-worker-model"
                  value={workerModel}
                  onChange={(e) => setWorkerModel(e.target.value)}
                  placeholder="e.g. llama3.2:latest or claude-sonnet-5-5"
                />
              </label>
              <label className="settings-field">
                <span>Fast Voice / Triage Model (Low latency)</span>
                <input
                  type="text"
                  list="wizard-discovered-models"
                  className="settings-input mono"
                  data-testid="wizard-fast-model"
                  value={fastVoiceModel}
                  onChange={(e) => setFastVoiceModel(e.target.value)}
                  placeholder="e.g. llama3.2:1b or claude-haiku-5-5"
                />
              </label>
              <datalist id="wizard-discovered-models">
                {discoveredModels.map((id) => (
                  <option key={id} value={id} />
                ))}
              </datalist>
            </div>
          ) : null}

          {step === 3 ? (
            <div className="settings-stack" data-testid="wizard-doctor-list">
              <div className="settings-help-text">
                After setup, Assistant can look at this screen, open the local camera, prove Bubblewrap + Local Only, and hold code edits for Apply/Reject.
              </div>
              {doctorChecks.length === 0 ? (
                <div className="settings-help-text">Running environment diagnostics…</div>
              ) : (
                doctorChecks.map((chk) => (
                  <div key={chk.id} className="settings-doctor-row">
                    <div className="settings-doctor-left">
                      <CheckCircle2
                        size={14}
                        style={{
                          color:
                            chk.status === "ok"
                              ? "var(--status-ok)"
                              : chk.status === "warn"
                                ? "var(--status-warn)"
                                : "var(--status-err)",
                          flexShrink: 0,
                        }}
                      />
                      <div>
                        <div className="settings-doctor-name">{chk.name}</div>
                        <div className="settings-doctor-detail">{chk.detail}</div>
                      </div>
                    </div>
                    <span className={`settings-status-pill ${chk.status}`}>
                      {formatDoctorStatusLabel(chk.status)}
                    </span>
                  </div>
                ))
              )}
            </div>
          ) : null}
        </div>

        <div className="settings-wizard-footer">
          {step > 1 ? (
            <button
              type="button"
              className="hud-btn"
              onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
              disabled={busy}
            >
              <ArrowLeft size={13} /> Back
            </button>
          ) : (
            <button type="button" className="hud-btn" onClick={onClose} disabled={busy}>
              Skip for now
            </button>
          )}

          {step === 1 ? (
            <button
              type="button"
              className="hud-btn primary"
              data-testid="wizard-next-1"
              onClick={() => void handleStep1Next()}
              disabled={busy}
            >
              {busy ? <RefreshCw size={13} className="spin" /> : null}
              Save & Discover <ArrowRight size={13} />
            </button>
          ) : step === 2 ? (
            <button
              type="button"
              className="hud-btn primary"
              data-testid="wizard-next-2"
              onClick={() => void handleStep2Next()}
              disabled={busy}
            >
              Save Roles & Run Doctor <ArrowRight size={13} />
            </button>
          ) : (
            <button
              type="button"
              className="hud-btn primary"
              data-testid="wizard-finish"
              onClick={() => void handleFinish()}
              disabled={busy}
            >
              <Check size={13} /> Finish · Try screen, camera, and local proof
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

