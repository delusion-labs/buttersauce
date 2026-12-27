import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { CheckCircle2, Mic, Settings, Shield, X } from "lucide-react";

export interface OperatorProfileData {
  operator_name: string;
  city: string;
  languages: string[];
  workspaces: string[];
  local_only: boolean;
  onboarded: boolean;
}

interface SetupWizardModalProps {
  open: boolean;
  onClose: () => void;
  onSaved?: (profile: OperatorProfileData) => void;
}

export function SetupWizardModal({ open, onClose, onSaved }: SetupWizardModalProps) {
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [enrolling, setEnrolling] = useState(false);
  const [statusMsg, setStatusMsg] = useState("");
  const [errMsg, setErrMsg] = useState("");

  const [operatorName, setOperatorName] = useState("");
  const [city, setCity] = useState("");
  const [languagesText, setLanguagesText] = useState("English");
  const [workspacesText, setWorkspacesText] = useState("");
  const [localOnly, setLocalOnly] = useState(false);
  const [enrolledSpeakers, setEnrolledSpeakers] = useState<string[]>([]);
  const [enrollName, setEnrollName] = useState("");
  const [replaceVoice, setReplaceVoice] = useState(false);

  const [nvidiaKey, setNvidiaKey] = useState("");
  const [groqKey, setGroqKey] = useState("");
  const [geminiKey, setGeminiKey] = useState("");
  const [openrouterKey, setOpenrouterKey] = useState("");

  useEffect(() => {
    if (!open) return;
    setLoading(true);
    setErrMsg("");
    setStatusMsg("");
    void invoke<any>("hive_pane_action", { action: "profile_get", args: {} })
      .then((res) => {
        const p = res?.profile || {};
        setOperatorName(String(p.operator_name || ""));
        setEnrollName(String(p.operator_name || ""));
        setCity(String(p.city || ""));
        setLanguagesText(Array.isArray(p.languages) ? p.languages.join(", ") : "English");
        setWorkspacesText(Array.isArray(p.workspaces) ? p.workspaces.join(", ") : "");
        setLocalOnly(Boolean(p.local_only));
        setEnrolledSpeakers(Array.isArray(res?.enrolled_speakers) ? res.enrolled_speakers : []);
      })
      .catch((e) => setErrMsg(String(e)))
      .finally(() => setLoading(false));
  }, [open]);

  if (!open) return null;

  async function saveAll(ev: React.FormEvent) {
    ev.preventDefault();
    setSaving(true);
    setErrMsg("");
    setStatusMsg("");
    try {
      const languages = languagesText
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const workspaces = workspacesText
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const args: Record<string, unknown> = {
        operator_name: operatorName.trim() || "Operator",
        city: city.trim() || "Local Workstation",
        languages: languages.length ? languages : ["English"],
        workspaces,
        local_only: localOnly,
        onboarded: true,
      };
      if (nvidiaKey.trim()) args.nvidia_api_key = nvidiaKey.trim();
      if (groqKey.trim()) args.groq_api_key = groqKey.trim();
      if (geminiKey.trim()) args.gemini_api_key = geminiKey.trim();
      if (openrouterKey.trim()) args.openrouter_api_key = openrouterKey.trim();

      const res = await invoke<any>("hive_pane_action", {
        action: "profile_save",
        args,
      });
      if (!res?.ok) {
        setErrMsg(String(res?.error || "Failed saving profile"));
        return;
      }
      setNvidiaKey("");
      setGroqKey("");
      setGeminiKey("");
      setOpenrouterKey("");
      setStatusMsg("Profile saved & applied live.");
      if (onSaved && res?.profile) {
        onSaved(res.profile as OperatorProfileData);
      }
    } catch (e) {
      setErrMsg(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function enrollLiveVoice() {
    const targetName = (enrollName || operatorName).trim();
    if (!targetName) {
      setErrMsg("Enter a speaker name before enrolling voice.");
      return;
    }
    setEnrolling(true);
    setErrMsg("");
    setStatusMsg("");
    try {
      const res = await invoke<any>("hive_pane_action", {
        action: "speaker_enroll_live",
        args: { name: targetName, replace: replaceVoice },
      });
      if (!res?.ok) {
        setErrMsg(String(res?.error || "Voice enrollment failed — speak for 2+ seconds first"));
        return;
      }
      setStatusMsg(
        `Enrolled ${targetName} (${res.sample_count ?? 1} ECAPA-TDNN sample${
          Number(res.sample_count ?? 1) === 1 ? "" : "s"
        })`
      );
      if (!enrolledSpeakers.includes(targetName)) {
        setEnrolledSpeakers((prev) => [...prev, targetName]);
      }
    } catch (e) {
      setErrMsg(String(e));
    } finally {
      setEnrolling(false);
    }
  }

  return (
    <div
      className="nodrag"
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 90,
        background: "rgba(3, 6, 14, 0.78)",
        backdropFilter: "blur(10px)",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        padding: 16,
      }}
    >
      <div
        className="hud-card"
        style={{
          width: "min(620px, 100%)",
          maxHeight: "90vh",
          overflowY: "auto",
          padding: 16,
          background: "rgba(11, 16, 28, 0.96)",
          border: "1px solid var(--border-glow)",
          boxShadow: "0 24px 64px rgba(0,0,0,0.85)",
          display: "flex",
          flexDirection: "column",
          gap: 12,
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Settings size={14} color="#38bdf8" />
            <span className="hud-title">BUTTERSAUCE Entity Setup & Operator Profile</span>
          </div>
          <button type="button" className="hud-icon-btn" onClick={onClose} title="Close">
            <X size={13} />
          </button>
        </div>

        {loading ? (
          <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>Loading profile…</div>
        ) : (
          <form onSubmit={(e) => void saveAll(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
              <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11 }}>
                <span style={{ color: "var(--text-secondary)" }}>Operator Name</span>
                <input
                  className="hud-input"
                  value={operatorName}
                  onChange={(e) => setOperatorName(e.target.value)}
                  placeholder="Your name"
                />
              </label>
              <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11 }}>
                <span style={{ color: "var(--text-secondary)" }}>City / Location</span>
                <input
                  className="hud-input"
                  value={city}
                  onChange={(e) => setCity(e.target.value)}
                  placeholder="City"
                />
              </label>
            </div>

            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11 }}>
              <span style={{ color: "var(--text-secondary)" }}>Preferred Languages (comma-separated)</span>
              <input
                className="hud-input"
                value={languagesText}
                onChange={(e) => setLanguagesText(e.target.value)}
                placeholder="English, Portuguese, Italian"
              />
            </label>

            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11 }}>
              <span style={{ color: "var(--text-secondary)" }}>Autonomous Workspaces (comma-separated)</span>
              <input
                className="hud-input"
                value={workspacesText}
                onChange={(e) => setWorkspacesText(e.target.value)}
                placeholder="/home/user/projects, /home/user/Documents"
              />
            </label>

            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: 8,
                padding: "8px 10px",
                borderRadius: 8,
                border: "1px solid var(--border-subtle)",
                background: localOnly ? "rgba(16, 185, 129, 0.12)" : "rgba(15, 23, 42, 0.55)",
                cursor: "pointer",
                fontSize: 11.5,
              }}
            >
              <input
                type="checkbox"
                checked={localOnly}
                onChange={(e) => setLocalOnly(e.target.checked)}
              />
              <Shield size={13} color={localOnly ? "#6ee7b7" : "#94a3b8"} />
              <span>
                <strong>Local-Only Sovereign Mode</strong> — force local Ollama (qwen2.5:14b / hermes3 / qwen2.5vl) and zero external LLM calls
              </span>
            </label>

            <div
              style={{
                padding: 10,
                borderRadius: 8,
                border: "1px solid var(--border-subtle)",
                background: "rgba(15, 23, 42, 0.55)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", fontSize: 11 }}>
                <span style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 600 }}>
                  <Mic size={12} color="#38bdf8" /> On-Device Voiceprint Enrollment (ECAPA-TDNN ONNX)
                </span>
                <span style={{ color: "var(--text-muted)" }}>
                  Enrolled: {enrolledSpeakers.length ? enrolledSpeakers.join(", ") : "none yet"}
                </span>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <input
                  className="hud-input"
                  style={{ flex: 1, fontSize: 11.5 }}
                  value={enrollName}
                  onChange={(e) => setEnrollName(e.target.value)}
                  placeholder="Speaker name to enroll"
                />
                <label style={{ display: "flex", alignItems: "center", gap: 4, fontSize: 10.5, color: "var(--text-secondary)" }}>
                  <input
                    type="checkbox"
                    checked={replaceVoice}
                    onChange={(e) => setReplaceVoice(e.target.checked)}
                  />
                  Replace
                </label>
                <button
                  type="button"
                  className="hud-btn primary"
                  disabled={enrolling}
                  onClick={() => void enrollLiveVoice()}
                >
                  {enrolling ? "Enrolling…" : "Enroll My Voice"}
                </button>
              </div>
              <div style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                Speak any 2+ second sentence near the microphone first, then click Enroll My Voice.
              </div>
            </div>

            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
              <input
                type="password"
                className="hud-input"
                value={nvidiaKey}
                onChange={(e) => setNvidiaKey(e.target.value)}
                placeholder="Optional NVIDIA_API_KEY"
              />
              <input
                type="password"
                className="hud-input"
                value={groqKey}
                onChange={(e) => setGroqKey(e.target.value)}
                placeholder="Optional GROQ_API_KEY"
              />
              <input
                type="password"
                className="hud-input"
                value={geminiKey}
                onChange={(e) => setGeminiKey(e.target.value)}
                placeholder="Optional GEMINI_API_KEY"
              />
              <input
                type="password"
                className="hud-input"
                value={openrouterKey}
                onChange={(e) => setOpenrouterKey(e.target.value)}
                placeholder="Optional OPENROUTER_API_KEY"
              />
            </div>

            {errMsg ? <div className="hud-pill err">{errMsg}</div> : null}
            {statusMsg ? (
              <div className="hud-pill ok" style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <CheckCircle2 size={12} /> {statusMsg}
              </div>
            ) : null}

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
              <button type="button" className="hud-btn" onClick={onClose}>
                Close
              </button>
              <button type="submit" className="hud-btn primary" disabled={saving}>
                {saving ? "Saving…" : "Save Profile & Apply"}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}

