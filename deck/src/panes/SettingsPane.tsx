import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  BookOpen,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  Home,
  KeyRound,
  Lock,
  Mic,
  Plug,
  Plus,
  Radio,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Wrench,
} from "lucide-react";
import {
  MODEL_ROLES,
  PROVIDER_PRESETS,
  formatDoctorStatusLabel,
  formatProtocolModeLabel,
  formatStorageBackendLabel,
  formatToolPolicyLabel,
  getProviderPreset,
  validateConnectorUrlClient,
  type ProviderKind,
} from "../settings-helpers";

type SettingsTab = "models" | "mcp" | "workstation" | "domotics" | "doctor";

const OPTIONAL_MODULES: Array<{ id: string; label: string; desc: string }> = [
  { id: "sky_hub", label: "Sky Hub", desc: "GNSS polar sky chart, ISS & geomagnetic feeds" },
  { id: "geo_map", label: "Geo Map", desc: "Local vector graticule, offline places & routing" },
  { id: "life_ops", label: "Life Ops", desc: "Assets, inventory, PDF manual vault & smart home" },
  { id: "lab_bench", label: "Lab Bench", desc: "Serial / MCU / OBD-II bench workbench" },
];

interface HaEntityItem {
  entity_id: string;
  domain: string;
  friendly_name?: string;
  name?: string;
  state: string;
  unit?: string | null;
  last_changed?: string | null;
}

interface PendingHaApproval {
  domain: string;
  service: string;
  entity_id: string;
  message: string;
}

interface VaultKeyEntry {
  provider: string;
  masked: string;
  storage: string;
  updated_at_ms?: number | null;
}

interface ProviderConfig {
  id: string;
  label?: string;
  name?: string;
  kind: string;
  base_url: string;
  anthropic_version?: string | null;
  enabled: boolean;
}

interface DiscoveredModel {
  id: string;
  display_name?: string;
  capabilities?: string[];
  supports_tools?: boolean;
}

interface McpConnector {
  name: string;
  transport: string;
  url?: string | null;
  command?: string | null;
  args?: string[];
  auth_type: string;
  auth_header_name?: string | null;
  vault_key_id?: string | null;
  allow_lan_http?: boolean;
  enabled: boolean;
  tool_policies: Record<string, string>;
}

interface McpTemplate {
  id: string;
  label?: string;
  name?: string;
  transport: string;
  command?: string;
  args?: string[];
  description?: string;
}

interface DoctorCheckItem {
  id: string;
  name: string;
  status: string;
  detail: string;
  fix?: string | null;
}

interface SettingsPaneProps {
  onLaunchWizard?: () => void;
  onOpenOperatorProfile?: () => void;
  onWorkstationChange?: (profile: "core" | "full", enabledModules: string[]) => void;
  onOpenLifeOps?: () => void;
}

export function SettingsPane({
  onLaunchWizard,
  onOpenOperatorProfile,
  onWorkstationChange,
  onOpenLifeOps,
}: SettingsPaneProps) {
  const [tab, setTab] = useState<SettingsTab>("models");
  const [loading, setLoading] = useState(false);
  const [localOnly, setLocalOnly] = useState(false);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [noticeBanner, setNoticeBanner] = useState<string | null>(null);

  // Key Vault state
  const [vaultBackend, setVaultBackend] = useState<string>("secret_service");
  const [vaultFallbackWarn, setVaultFallbackWarn] = useState(false);
  const [vaultKeys, setVaultKeys] = useState<VaultKeyEntry[]>([]);
  const [keyProvider, setKeyProvider] = useState<string>("openai");
  const [keySecretInput, setKeySecretInput] = useState("");
  const [confirmRevokeKey, setConfirmRevokeKey] = useState<string | null>(null);

  // Models & Providers state
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [roles, setRoles] = useState<Record<string, { provider_id: string; model: string }>>({});
  const [selectedKind, setSelectedKind] = useState<ProviderKind>("ollama");
  const [providerId, setProviderId] = useState("ollama");
  const [providerUrl, setProviderUrl] = useState("http://127.0.0.1:11434");
  const [anthropicVer, setAnthropicVer] = useState("2026-10-21");
  const [discoverBusy, setDiscoverBusy] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredModel[]>([]);
  const [discoverLatency, setDiscoverLatency] = useState<number | null>(null);
  const [discoverWarning, setDiscoverWarning] = useState<string | null>(null);

  // Connectors / MCP state
  const [connectors, setConnectors] = useState<McpConnector[]>([]);
  const [templates, setTemplates] = useState<McpTemplate[]>([]);
  const [mcpName, setMcpName] = useState("");
  const [mcpTransport, setMcpTransport] = useState<"http" | "stdio">("http");
  const [mcpUrl, setMcpUrl] = useState("https://");
  const [mcpCmd, setMcpCmd] = useState("");
  const [mcpArgs, setMcpArgs] = useState("");
  const [mcpAuthType, setMcpAuthType] = useState<"none" | "bearer" | "api_key_header">("none");
  const [mcpVaultKeyId, setMcpVaultKeyId] = useState("");
  const [mcpAllowLan, setMcpAllowLan] = useState(false);
  const [probeBusy, setProbeBusy] = useState(false);
  const [probeResult, setProbeResult] = useState<{
    protocol_mode?: string;
    latency_ms?: number;
    tools?: Array<{ name?: string; description?: string }>;
    warning?: string | null;
    note?: string;
  } | null>(null);
  const [confirmRemoveMcp, setConfirmRemoveMcp] = useState<string | null>(null);

  // Environment / Doctor state
  const [doctorChecks, setDoctorChecks] = useState<DoctorCheckItem[]>([]);
  const [doctorSummary, setDoctorSummary] = useState<{ ok_count: number; total: number } | null>(
    null
  );
  const [copiedId, setCopiedId] = useState<string | null>(null);

  // Workstation configurability state
  const [wsProfile, setWsProfile] = useState<"core" | "full">("core");
  const [wsModules, setWsModules] = useState<string[]>([]);
  const [wsSerialPort, setWsSerialPort] = useState("");
  const [wsSerialBaud, setWsSerialBaud] = useState(115200);
  const [wsAudioInput, setWsAudioInput] = useState("");
  const [availableSerialPorts, setAvailableSerialPorts] = useState<string[]>([]);
  const [availableAudioDevices, setAvailableAudioDevices] = useState<string[]>([]);
  const [wsSaving, setWsSaving] = useState(false);

  // Domotics (Home Assistant + Native MQTT) state
  const [haEnabled, setHaEnabled] = useState(false);
  const [haUrl, setHaUrl] = useState("http://homeassistant.local:8123");
  const [haTokenInput, setHaTokenInput] = useState("");
  const [haTokenMasked, setHaTokenMasked] = useState<string | null>(null);
  const [haAllowLan, setHaAllowLan] = useState(true);
  const [haBusy, setHaBusy] = useState(false);
  const [haEntities, setHaEntities] = useState<HaEntityItem[]>([]);
  const [haLatency, setHaLatency] = useState<number | null>(null);
  const [haPendingApproval, setHaPendingApproval] = useState<PendingHaApproval | null>(null);

  const [mqttEnabled, setMqttEnabled] = useState(false);
  const [mqttHost, setMqttHost] = useState("127.0.0.1");
  const [mqttPort, setMqttPort] = useState(1883);
  const [mqttUser, setMqttUser] = useState("");
  const [mqttPassInput, setMqttPassInput] = useState("");
  const [mqttPassMasked, setMqttPassMasked] = useState<string | null>(null);
  const [mqttTls, setMqttTls] = useState(false);
  const [mqttTopics, setMqttTopics] = useState("zigbee2mqtt/#, homeassistant/#");
  const [mqttBusy, setMqttBusy] = useState(false);
  const [mqttProbeResult, setMqttProbeResult] = useState<{
    connack?: string;
    latency_ms?: number;
    broker?: string;
    messages?: Array<{ topic: string; payload: string }>;
  } | null>(null);
  const [vaultBroker, setVaultBroker] = useState<{
    ok?: boolean;
    installed?: boolean;
    packaged_mode?: boolean;
    pinned_vault_commit?: string;
    pinned_commit_runtime_checked?: boolean;
    daemon?: string;
    status?: string;
    version?: string;
    initialized?: boolean;
    unlocked?: boolean;
    license_tier?: string;
    bubblewrap?: { version?: string; meets_floor?: boolean };
    audit?: { rows?: number; tip_prefix?: string };
    detail?: string;
    fix?: string;
  } | null>(null);
  const [brokerDrillBusy, setBrokerDrillBusy] = useState(false);
  const [brokerDrillResult, setBrokerDrillResult] = useState<{
    ok?: boolean;
    elapsed_ms?: number;
    output?: string;
    error?: string;
  } | null>(null);
  const brokerReqSeqRef = useRef(0);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setErrorBanner(null);
    const reqSeq = ++brokerReqSeqRef.current;
    try {
      const [keysRes, modelsRes, mcpRes, docRes, wsRes, domRes, portsRes, audioRes, brokerRes] =
        await Promise.all([
          invoke<Record<string, unknown>>("hive_settings_keys_get"),
          invoke<Record<string, unknown>>("hive_settings_models_get"),
          invoke<Record<string, unknown>>("hive_settings_mcp_get"),
          invoke<Record<string, unknown>>("hive_doctor_get"),
          invoke<Record<string, unknown>>("hive_settings_workstation_get").catch(() => null),
          invoke<Record<string, unknown>>("hive_domotics_config_get").catch(() => null),
          invoke<{ ports?: string[] }>("lab_list_ports").catch(() => ({ ports: [] })),
          invoke<Record<string, unknown>>("audio_devices").catch(() => null),
          invoke<Record<string, unknown>>("hive_settings_vault_broker_get").catch((err) => ({
            ok: false,
            installed: false,
            status: "error",
            detail: `Vault broker status request failed: ${String(err)}`,
          })),
        ]);

      if (brokerRes && reqSeq === brokerReqSeqRef.current) {
        setVaultBroker(brokerRes as typeof vaultBroker);
      }

      if (keysRes) {
        setVaultBackend(String(keysRes.default_storage ?? keysRes.backend ?? "secret_service"));
        setVaultFallbackWarn(
          keysRes.secret_service_available === false || Boolean(keysRes.warning)
        );
        setVaultKeys(Array.isArray(keysRes.keys) ? (keysRes.keys as VaultKeyEntry[]) : []);
      }
      if (modelsRes) {
        setLocalOnly(Boolean(modelsRes.local_only));
        setProviders(
          Array.isArray(modelsRes.providers) ? (modelsRes.providers as ProviderConfig[]) : []
        );
        const rawRoles = (modelsRes.roles as Record<string, unknown>) ?? {};
        const parsedRoles: Record<string, { provider_id: string; model: string }> = {};
        for (const [k, v] of Object.entries(rawRoles)) {
          const normKey = k === "planner_critic" ? "planner" : k;
          if (typeof v === "string") {
            const idx = v.indexOf(":");
            parsedRoles[normKey] =
              idx > 0
                ? { provider_id: v.slice(0, idx), model: v.slice(idx + 1) }
                : { provider_id: "ollama", model: v };
          } else if (v && typeof v === "object") {
            const o = v as { provider_id?: string; model?: string };
            parsedRoles[normKey] = {
              provider_id: o.provider_id ?? "ollama",
              model: o.model ?? "",
            };
          }
        }
        setRoles(parsedRoles);
      }
      if (mcpRes) {
        setConnectors(
          Array.isArray(mcpRes.connectors) ? (mcpRes.connectors as McpConnector[]) : []
        );
        setTemplates(
          Array.isArray(mcpRes.templates) ? (mcpRes.templates as McpTemplate[]) : []
        );
      }
      if (docRes) {
        setDoctorChecks(Array.isArray(docRes.checks) ? (docRes.checks as DoctorCheckItem[]) : []);
        setDoctorSummary({
          ok_count: Number(docRes.ok_count ?? 0),
          total: Number(docRes.total ?? 0),
        });
      }
      if (wsRes) {
        setWsProfile(wsRes.profile === "full" ? "full" : "core");
        setWsModules(Array.isArray(wsRes.enabled_modules) ? (wsRes.enabled_modules as string[]) : []);
        setWsSerialPort(String(wsRes.default_serial_port ?? ""));
        setWsSerialBaud(Number(wsRes.default_serial_baud ?? 115200) || 115200);
        setWsAudioInput(String(wsRes.default_audio_input ?? ""));
      }
      if (portsRes && Array.isArray(portsRes.ports)) {
        setAvailableSerialPorts(portsRes.ports);
      }
      if (audioRes) {
        const rawList = Array.isArray(audioRes.devices)
          ? audioRes.devices
          : Array.isArray(audioRes.inputs)
            ? audioRes.inputs
            : [];
        const names = rawList
          .map((d) =>
            typeof d === "string"
              ? d
              : d && typeof d === "object"
                ? String((d as Record<string, unknown>).name ?? (d as Record<string, unknown>).description ?? "")
                : ""
          )
          .filter(Boolean);
        setAvailableAudioDevices(names);
      }
      if (domRes) {
        const cfg = (domRes.config as Record<string, unknown>) ?? {};
        setHaEnabled(Boolean(cfg.ha_enabled));
        if (typeof cfg.ha_url === "string" && cfg.ha_url) setHaUrl(cfg.ha_url);
        setHaAllowLan(cfg.ha_allow_lan_http !== false);
        setHaTokenMasked(domRes.ha_has_token ? "stored in Key Vault" : null);

        setMqttEnabled(Boolean(cfg.mqtt_enabled));
        if (typeof cfg.mqtt_host === "string" && cfg.mqtt_host) setMqttHost(cfg.mqtt_host);
        if (typeof cfg.mqtt_port === "number" && cfg.mqtt_port > 0) setMqttPort(cfg.mqtt_port);
        setMqttUser(typeof cfg.mqtt_username === "string" ? cfg.mqtt_username : "");
        setMqttPassMasked(domRes.mqtt_has_password ? "stored in Key Vault" : null);
        setMqttTls(Boolean(cfg.mqtt_tls));
        if (Array.isArray(cfg.mqtt_topics) && cfg.mqtt_topics.length > 0) {
          setMqttTopics((cfg.mqtt_topics as string[]).join(", "));
        }
      }
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleSelectKind = (kind: ProviderKind) => {
    setSelectedKind(kind);
    const preset = getProviderPreset(kind);
    setProviderId(kind);
    setProviderUrl(preset.defaultBaseUrl);
    setDiscovered([]);
    setDiscoverLatency(null);
    setDiscoverWarning(null);
  };

  const handleSaveKey = async () => {
    if (!keySecretInput.trim()) {
      setErrorBanner("Enter a non-empty API key before saving.");
      return;
    }
    setErrorBanner(null);
    setNoticeBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_settings_keys_post", {
        payload: { action: "set", provider: keyProvider, api_key: keySecretInput.trim() },
      });
      setKeySecretInput("");
      setNoticeBanner(
        `Saved ${keyProvider} key (${String(res.masked ?? "••••")}) via ${formatStorageBackendLabel(String(res.storage ?? ""))}`
      );
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleRevokeKey = async (provider: string) => {
    setErrorBanner(null);
    setNoticeBanner(null);
    try {
      await invoke("hive_settings_keys_post", {
        payload: { action: "revoke", provider },
      });
      setConfirmRevokeKey(null);
      setNoticeBanner(`Revoked key for ${provider}.`);
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleDiscover = async () => {
    setDiscoverBusy(true);
    setErrorBanner(null);
    setNoticeBanner(null);
    setDiscoverWarning(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_settings_models_discover", {
        payload: {
          provider_id: providerId.trim() || selectedKind,
          kind: selectedKind,
          base_url: providerUrl.trim(),
          anthropic_version: selectedKind === "anthropic" ? anthropicVer.trim() : undefined,
        },
      });
      if (res?.ok) {
        const list = Array.isArray(res.models) ? (res.models as DiscoveredModel[]) : [];
        setDiscovered(list);
        setDiscoverLatency(typeof res.latency_ms === "number" ? res.latency_ms : null);
        setDiscoverWarning(typeof res.warning === "string" ? res.warning : null);
        setNoticeBanner(
          `Connected to ${getProviderPreset(selectedKind).label}: ${list.length} models discovered in ${String(res.latency_ms ?? 0)} ms.`
        );
      } else {
        setErrorBanner(String(res?.error ?? "Discovery failed"));
      }
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setDiscoverBusy(false);
    }
  };

  const handleSaveProvider = async () => {
    setErrorBanner(null);
    setNoticeBanner(null);
    try {
      const preset = getProviderPreset(selectedKind);
      await invoke("hive_settings_models_post", {
        payload: {
          action: "upsert_provider",
          provider: {
            id: providerId.trim() || selectedKind,
            name: preset.label,
            kind: selectedKind,
            base_url: providerUrl.trim(),
            anthropic_version: selectedKind === "anthropic" ? anthropicVer.trim() : null,
            enabled: true,
          },
        },
      });
      setNoticeBanner(`Saved provider ${preset.label}.`);
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleSaveRoles = async () => {
    setErrorBanner(null);
    setNoticeBanner(null);
    try {
      await invoke("hive_settings_models_post", {
        payload: { action: "set_roles", roles },
      });
      setNoticeBanner("Saved per-role model routing.");
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleProbeMcp = async (override?: Partial<McpConnector>) => {
    const tr = (override?.transport ?? mcpTransport) as "http" | "stdio";
    const url = override?.url ?? mcpUrl;
    const allowLan = override?.allow_lan_http ?? mcpAllowLan;

    if (tr === "http") {
      const chk = validateConnectorUrlClient(url, allowLan);
      if (!chk.valid) {
        setErrorBanner(chk.error ?? "Invalid MCP URL");
        return;
      }
    }

    setProbeBusy(true);
    setErrorBanner(null);
    setNoticeBanner(null);
    setProbeResult(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_settings_mcp_probe", {
        payload: {
          transport: tr,
          url: tr === "http" ? url.trim() : undefined,
          auth_type: override?.auth_type ?? mcpAuthType,
          vault_key_id: override?.vault_key_id ?? (mcpVaultKeyId.trim() || undefined),
          allow_lan_http: allowLan,
        },
      });
      if (res?.ok) {
        setProbeResult({
          protocol_mode: String(res.protocol_mode ?? ""),
          latency_ms: typeof res.latency_ms === "number" ? res.latency_ms : undefined,
          tools: Array.isArray(res.tools)
            ? (res.tools as Array<{ name?: string; description?: string }>)
            : [],
          warning: typeof res.warning === "string" ? res.warning : null,
          note: typeof res.note === "string" ? res.note : undefined,
        });
        setNoticeBanner(
          `MCP probe succeeded (${formatProtocolModeLabel(String(res.protocol_mode ?? ""))}).`
        );
      } else {
        setErrorBanner(String(res?.error ?? "MCP probe failed"));
      }
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setProbeBusy(false);
    }
  };

  const handleSaveConnector = async () => {
    if (!mcpName.trim()) {
      setErrorBanner("Connector name is required.");
      return;
    }
    if (mcpTransport === "http") {
      const chk = validateConnectorUrlClient(mcpUrl, mcpAllowLan);
      if (!chk.valid) {
        setErrorBanner(chk.error ?? "Invalid MCP URL");
        return;
      }
    }
    setErrorBanner(null);
    setNoticeBanner(null);
    const toolPolicies: Record<string, string> = {};
    for (const t of probeResult?.tools ?? []) {
      if (t.name) toolPolicies[t.name] = "ask_before_write";
    }
    try {
      await invoke("hive_settings_mcp_post", {
        payload: {
          action: "upsert",
          connector: {
            name: mcpName.trim(),
            transport: mcpTransport,
            url: mcpTransport === "http" ? mcpUrl.trim() : null,
            command: mcpTransport === "stdio" ? mcpCmd.trim() : null,
            args:
              mcpTransport === "stdio"
                ? mcpArgs
                    .split(/\s+/)
                    .map((s) => s.trim())
                    .filter(Boolean)
                : [],
            auth_type: mcpAuthType,
            vault_key_id: mcpVaultKeyId.trim() || null,
            allow_lan_http: mcpAllowLan,
            enabled: true,
            tool_policies: toolPolicies,
          },
        },
      });
      setNoticeBanner(`Saved MCP connector "${mcpName.trim()}".`);
      setMcpName("");
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleToggleToolPolicy = async (
    connectorName: string,
    toolName: string,
    currentPolicy: string
  ) => {
    const nextPolicy = currentPolicy === "read_only" ? "ask_before_write" : "read_only";
    try {
      await invoke("hive_settings_mcp_post", {
        payload: {
          action: "set_tool_policy",
          name: connectorName,
          tool: toolName,
          policy: nextPolicy,
        },
      });
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleRemoveConnector = async (name: string) => {
    try {
      await invoke("hive_settings_mcp_post", {
        payload: { action: "remove", name },
      });
      setConfirmRemoveMcp(null);
      setNoticeBanner(`Removed connector "${name}".`);
      await loadAll();
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleCopy = async (id: string, text: string) => {
    try {
      await invoke("hud_clipboard_text", { text });
    } catch {
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        // ignore
      }
    }
    setCopiedId(id);
    window.setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 1500);
  };

  const handleSaveWorkstation = async (
    nextProfile = wsProfile,
    nextModules = wsModules
  ) => {
    setWsSaving(true);
    setErrorBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_settings_workstation_post", {
        payload: {
          profile: nextProfile,
          enabled_modules: nextModules,
          default_serial_port: wsSerialPort,
          default_serial_baud: wsSerialBaud,
          default_audio_input: wsAudioInput,
        },
      });
      const savedProfile = res.profile === "full" ? "full" : "core";
      const savedMods = Array.isArray(res.enabled_modules)
        ? (res.enabled_modules as string[])
        : nextModules;
      setWsProfile(savedProfile);
      setWsModules(savedMods);
      onWorkstationChange?.(savedProfile, savedMods);
      if (wsAudioInput.trim()) {
        await invoke("audio_pin", { device: wsAudioInput.trim() }).catch(() => null);
      }
      setNoticeBanner(
        `Workstation saved (${savedProfile === "full" ? "Full Workbench" : "Core Profile"} · ${savedMods.length} optional modules active).`
      );
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setWsSaving(false);
    }
  };

  const handleSaveDomotics = async () => {
    setErrorBanner(null);
    setNoticeBanner(null);
    try {
      const topicsList = mqttTopics
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const res = await invoke<Record<string, unknown>>("hive_domotics_config_post", {
        payload: {
          ha_enabled: haEnabled,
          ha_url: haUrl.trim(),
          ha_allow_lan_http: haAllowLan,
          ha_token: haTokenInput.trim() || undefined,
          mqtt_enabled: mqttEnabled,
          mqtt_host: mqttHost.trim(),
          mqtt_port: mqttPort,
          mqtt_username: mqttUser.trim(),
          mqtt_password: mqttPassInput.trim() || undefined,
          mqtt_tls: mqttTls,
          mqtt_topics: topicsList,
        },
      });
      setHaTokenInput("");
      setMqttPassInput("");
      if (res.ha_has_token) setHaTokenMasked("stored in Key Vault");
      if (res.mqtt_has_password) setMqttPassMasked("stored in Key Vault");
      setNoticeBanner("Saved Domotics configuration (credentials stored in Key Vault).");
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    }
  };

  const handleDiscoverHaStates = async () => {
    setHaBusy(true);
    setErrorBanner(null);
    setHaPendingApproval(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_domotics_ha_states", {
        payload: {
          ha_url: haUrl.trim(),
          ha_token: haTokenInput.trim() || undefined,
          ha_allow_lan_http: haAllowLan,
        },
      });
      setHaEntities(Array.isArray(res.entities) ? (res.entities as HaEntityItem[]) : []);
      setHaLatency(typeof res.latency_ms === "number" ? res.latency_ms : null);
      setNoticeBanner(
        `Discovered ${Number(res.count ?? 0)} Home Assistant entities in ${Number(res.latency_ms ?? 0)} ms.`
      );
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setHaBusy(false);
    }
  };

  const handleCallHaService = async (
    domain: string,
    service: string,
    entityId: string,
    confirmed: boolean
  ) => {
    setHaBusy(true);
    setErrorBanner(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_domotics_ha_service", {
        payload: {
          domain,
          service,
          entity_id: entityId,
          confirmed,
          ha_url: haUrl.trim(),
        },
      });
      if (res.approval_required) {
        setHaPendingApproval({
          domain,
          service,
          entity_id: entityId,
          message: String(res.message ?? `Confirm ${domain}.${service} on ${entityId}`),
        });
      } else {
        setHaPendingApproval(null);
        setNoticeBanner(`Executed ${domain}.${service} on ${entityId} (${Number(res.latency_ms ?? 0)} ms).`);
      }
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setHaBusy(false);
    }
  };

  const handleProbeMqtt = async () => {
    setMqttBusy(true);
    setErrorBanner(null);
    setMqttProbeResult(null);
    try {
      const topicsList = mqttTopics
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const res = await invoke<Record<string, unknown>>("hive_domotics_mqtt_probe", {
        payload: {
          mqtt_host: mqttHost.trim(),
          mqtt_port: mqttPort,
          mqtt_username: mqttUser.trim(),
          topic: topicsList[0] ?? "zigbee2mqtt/#",
        },
      });
      setMqttProbeResult({
        connack: res.connected ? "Success" : "Failed",
        latency_ms: Number(res.latency_ms ?? 0),
        broker: String(res.broker ?? `${mqttHost}:${mqttPort}`),
        messages: Array.isArray(res.messages)
          ? (res.messages as Array<{ topic: string; payload: string }>)
          : [],
      });
      setNoticeBanner(
        `Native MQTT ConnAck OK on ${String(res.broker ?? mqttHost)} (${Number(res.latency_ms ?? 0)} ms).`
      );
    } catch (e) {
      setErrorBanner(e instanceof Error ? e.message : String(e));
    } finally {
      setMqttBusy(false);
    }
  };

  return (
    <div className="settings-root" data-testid="settings-pane">
      {/* Header Bar */}
      <div className="settings-header">
        <div>
          <h1 className="settings-title">Settings</h1>
          <div className="settings-subtitle">
            Bring Your Own Models, Credential Key Vault, MCP Connectors, and Environment Diagnostics
          </div>
        </div>
        <div className="settings-header-actions">
          <span
            className={`settings-privacy-pill${localOnly ? " local" : ""}`}
            data-testid="settings-privacy-pill"
          >
            {localOnly ? <Lock size={12} /> : <ShieldCheck size={12} />}
            {localOnly ? "Local Only" : "Cloud Allowed"}
          </span>
          {onOpenOperatorProfile ? (
            <button
              type="button"
              className="hud-btn"
              data-testid="settings-operator-profile-btn"
              onClick={onOpenOperatorProfile}
            >
              Operator Profile
            </button>
          ) : null}
          {onLaunchWizard ? (
            <button
              type="button"
              className="hud-btn"
              data-testid="settings-launch-wizard-btn"
              onClick={onLaunchWizard}
            >
              <Sparkles size={13} /> Setup Wizard
            </button>
          ) : null}
          <button
            type="button"
            className="hud-btn"
            data-testid="settings-refresh-btn"
            onClick={() => void loadAll()}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "spin" : ""} /> Refresh
          </button>
        </div>
      </div>

      {/* Tab Strip */}
      <div className="settings-tabs" role="tablist" aria-label="Settings sections">
        <button
          type="button"
          role="tab"
          aria-selected={tab === "models"}
          data-testid="settings-tab-models"
          className={`settings-tab${tab === "models" ? " active" : ""}`}
          onClick={() => {
            setTab("models");
            setNoticeBanner(null);
            setErrorBanner(null);
          }}
        >
          <Cpu size={14} /> Models & Keys
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "mcp"}
          data-testid="settings-tab-mcp"
          className={`settings-tab${tab === "mcp" ? " active" : ""}`}
          onClick={() => {
            setTab("mcp");
            setNoticeBanner(null);
            setErrorBanner(null);
          }}
        >
          <Plug size={14} /> Connectors / MCP
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "workstation"}
          data-testid="settings-tab-workstation"
          className={`settings-tab${tab === "workstation" ? " active" : ""}`}
          onClick={() => {
            setTab("workstation");
            setNoticeBanner(null);
            setErrorBanner(null);
          }}
        >
          <SlidersHorizontal size={14} /> Workstation
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "domotics"}
          data-testid="settings-tab-domotics"
          className={`settings-tab${tab === "domotics" ? " active" : ""}`}
          onClick={() => {
            setTab("domotics");
            setNoticeBanner(null);
            setErrorBanner(null);
          }}
        >
          <Home size={14} /> Domotics
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "doctor"}
          data-testid="settings-tab-doctor"
          className={`settings-tab${tab === "doctor" ? " active" : ""}`}
          onClick={() => {
            setTab("doctor");
            setNoticeBanner(null);
            setErrorBanner(null);
          }}
        >
          <Wrench size={14} /> Environment / Doctor
          {doctorSummary ? (
            <span className="settings-tab-count">
              {doctorSummary.ok_count}/{doctorSummary.total}
            </span>
          ) : null}
        </button>
      </div>

      {/* Feedback Banners */}
      {errorBanner ? (
        <div className="settings-banner error" data-testid="settings-error-banner">
          <AlertTriangle size={14} style={{ flexShrink: 0 }} />
          <span>{errorBanner}</span>
        </div>
      ) : null}
      {noticeBanner ? (
        <div className="settings-banner ok" data-testid="settings-notice-banner">
          <CheckCircle2 size={14} style={{ flexShrink: 0 }} />
          <span>{noticeBanner}</span>
        </div>
      ) : null}

      {/* Scrollable Tab Content */}
      <div className="settings-scroll">
        {tab === "models" ? (
          <div className="settings-grid-two">
            {/* Left Column: Providers & Live Model Discovery */}
            <section className="settings-card" data-testid="settings-providers-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Providers & Live Discovery</h2>
                  <p className="settings-card-desc">
                    Connect local runtimes or cloud endpoints and query live model catalogs.
                  </p>
                </div>
              </div>

              <div className="settings-form-grid">
                <label className="settings-field">
                  <span>Provider Preset</span>
                  <select
                    className="settings-select"
                    data-testid="settings-provider-kind"
                    value={selectedKind}
                    onChange={(e) => handleSelectKind(e.target.value as ProviderKind)}
                  >
                    {PROVIDER_PRESETS.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.label}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="settings-field">
                  <span>Provider ID</span>
                  <input
                    type="text"
                    className="settings-input mono"
                    data-testid="settings-provider-id"
                    value={providerId}
                    onChange={(e) => setProviderId(e.target.value)}
                  />
                </label>
              </div>

              <label className="settings-field">
                <span>Base URL</span>
                <input
                  type="text"
                  className="settings-input mono"
                  data-testid="settings-provider-url"
                  value={providerUrl}
                  onChange={(e) => setProviderUrl(e.target.value)}
                />
                <span className="settings-field-hint">
                  {getProviderPreset(selectedKind).hint}
                </span>
              </label>

              {selectedKind === "anthropic" ? (
                <label className="settings-field">
                  <span>Anthropic Version Header</span>
                  <input
                    type="text"
                    className="settings-input mono"
                    data-testid="settings-anthropic-version"
                    value={anthropicVer}
                    onChange={(e) => setAnthropicVer(e.target.value)}
                  />
                </label>
              ) : null}

              <div className="settings-action-row">
                <button
                  type="button"
                  className="hud-btn primary"
                  data-testid="settings-discover-btn"
                  onClick={() => void handleDiscover()}
                  disabled={discoverBusy}
                >
                  {discoverBusy ? <RefreshCw size={13} className="spin" /> : null}
                  Discover Models & Test Connection
                </button>
                <button
                  type="button"
                  className="hud-btn"
                  data-testid="settings-save-provider-btn"
                  onClick={() => void handleSaveProvider()}
                >
                  <Plus size={13} /> Save Provider
                </button>
              </div>

              {discoverWarning ? (
                <div className="settings-banner warn">
                  <ShieldAlert size={14} style={{ flexShrink: 0 }} />
                  <span>{discoverWarning}</span>
                </div>
              ) : null}

              {discovered.length > 0 ? (
                <div className="settings-subpanel" data-testid="settings-discovered-models">
                  <div className="settings-subpanel-head">
                    <span>Discovered Models ({discovered.length})</span>
                    {discoverLatency !== null ? (
                      <span className="mono">{discoverLatency} ms</span>
                    ) : null}
                  </div>
                  <div className="settings-model-list">
                    {discovered.slice(0, 12).map((m) => (
                      <div key={m.id} className="settings-model-row">
                        <span className="mono settings-model-id">{m.id}</span>
                        <span className="settings-model-meta">
                          {m.capabilities && m.capabilities.length > 0
                            ? m.capabilities.join(" · ")
                            : m.supports_tools
                              ? "Tools Ready"
                              : "Text"}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}

              {providers.length > 0 ? (
                <div className="settings-subpanel">
                  <div className="settings-subpanel-head">
                    <span>Saved Providers ({providers.length})</span>
                  </div>
                  <div className="settings-model-list">
                    {providers.map((p) => (
                      <div key={p.id} className="settings-model-row">
                        <span>{p.label || p.name || p.id}</span>
                        <span className="mono settings-model-meta">{p.base_url}</span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}
            </section>

            {/* Right Column: Key Vault + Per-Role Routing */}
            <div className="settings-stack">
              <section className="settings-card" data-testid="settings-vault-card">
                <div className="settings-card-head">
                  <div>
                    <h2 className="settings-card-title">Credential Key Vault</h2>
                    <p className="settings-card-desc">
                      Secrets stay strictly inside buttersauce-hive and are scrubbed from logs and prompts.
                    </p>
                  </div>
                  <span
                    className={`settings-status-pill ${vaultFallbackWarn ? "warn" : "ok"}`}
                    data-testid="settings-vault-backend"
                  >
                    <KeyRound size={11} /> {formatStorageBackendLabel(vaultBackend)}
                  </span>
                </div>

                {vaultFallbackWarn ? (
                  <div className="settings-banner warn" data-testid="settings-vault-fallback-warn">
                    <AlertTriangle size={14} style={{ flexShrink: 0 }} />
                    <span>
                      Linux Secret Service unavailable — storing keys in a mode 0600 local fallback
                      file.
                    </span>
                  </div>
                ) : null}

                <div className="settings-form-grid">
                  <label className="settings-field">
                    <span>Provider</span>
                    <select
                      className="settings-select"
                      data-testid="vault-provider-select"
                      value={keyProvider}
                      onChange={(e) => setKeyProvider(e.target.value)}
                    >
                      <option value="openai">OpenAI</option>
                      <option value="anthropic">Anthropic</option>
                      <option value="gemini">Google Gemini</option>
                      <option value="openrouter">OpenRouter</option>
                      <option value="custom">Custom / MCP Token</option>
                    </select>
                  </label>

                  <label className="settings-field">
                    <span>API Key (Add or Rotate)</span>
                    <input
                      type="password"
                      className="settings-input mono"
                      data-testid="vault-secret-input"
                      value={keySecretInput}
                      onChange={(e) => setKeySecretInput(e.target.value)}
                      placeholder="Paste key..."
                      autoComplete="off"
                    />
                  </label>
                </div>

                <div className="settings-action-row">
                  <button
                    type="button"
                    className="hud-btn primary"
                    data-testid="vault-save-btn"
                    onClick={() => void handleSaveKey()}
                  >
                    <KeyRound size={13} /> Save Key to Vault
                  </button>
                </div>

                <div className="settings-model-list" data-testid="vault-keys-list">
                  {vaultKeys.length === 0 ? (
                    <div className="settings-empty-inline">
                      No API keys stored yet. Local Ollama works with zero keys.
                    </div>
                  ) : (
                    vaultKeys.map((k) => (
                      <div key={k.provider} className="settings-model-row" data-testid={`vault-row-${k.provider}`}>
                        <div>
                          <div style={{ fontWeight: 500 }}>{getProviderPreset(k.provider).label}</div>
                          <div className="mono settings-model-meta">{k.masked}</div>
                        </div>
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                          <span className="settings-status-pill neutral">
                            {formatStorageBackendLabel(k.storage)}
                          </span>
                          {confirmRevokeKey === k.provider ? (
                            <>
                              <button
                                type="button"
                                className="hud-btn danger"
                                data-testid={`vault-confirm-revoke-${k.provider}`}
                                onClick={() => void handleRevokeKey(k.provider)}
                              >
                                Confirm Revoke
                              </button>
                              <button
                                type="button"
                                className="hud-btn"
                                onClick={() => setConfirmRevokeKey(null)}
                              >
                                Cancel
                              </button>
                            </>
                          ) : (
                            <button
                              type="button"
                              className="hud-btn"
                              data-testid={`vault-revoke-${k.provider}`}
                              onClick={() => setConfirmRevokeKey(k.provider)}
                            >
                              <Trash2 size={12} /> Revoke
                            </button>
                          )}
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </section>

              {/* Companion Phantom-Token Broker (buttersauce-vault / bsv) */}
              <section className="settings-card" data-testid="settings-vault-broker-card">
                <div className="settings-card-head">
                  <div>
                    <h2 className="settings-card-title">Phantom-Token Broker (buttersauce-vault)</h2>
                    <p className="settings-card-desc">
                      Optional companion daemon (<code>bsv</code> / <code>buttersauce-vaultd</code>) for
                      zero-secret phantom tokens and offline containment drills. Provider API keys above
                      continue using the built-in Key Vault until <code>bsv broker</code> (Slice C) ships.
                    </p>
                  </div>
                  <span
                    className={`settings-status-pill ${
                      vaultBroker?.installed
                        ? vaultBroker.ok === false
                          ? "err"
                          : vaultBroker.unlocked
                            ? "ok"
                            : "warn"
                        : vaultBroker?.ok === false
                          ? "err"
                          : "neutral"
                    }`}
                    data-testid="settings-vault-broker-status"
                  >
                    {vaultBroker?.installed
                      ? vaultBroker.ok === false
                        ? `${vaultBroker.status ?? "Denied"}`
                        : vaultBroker.unlocked
                          ? `Unlocked · v${vaultBroker.version ?? "1.0"}`
                          : `${vaultBroker.status ?? "Locked"} · v${vaultBroker.version ?? "1.0"}`
                      : vaultBroker?.ok === false
                        ? "Unavailable"
                        : "Not Installed"}
                  </span>
                </div>

                {vaultBroker?.installed ? (
                  <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    <div className="mono settings-model-meta" style={{ display: "flex", gap: 14, flexWrap: "wrap" }}>
                      <span>Daemon: {vaultBroker.daemon ?? "buttersauce-vaultd"}</span>
                      <span>
                        bwrap: {vaultBroker.bubblewrap?.version ?? "—"} (
                        {vaultBroker.bubblewrap?.meets_floor ? "floor ok" : "below 0.12.0"})
                      </span>
                      <span>Audit rows: {vaultBroker.audit?.rows ?? 0}</span>
                      <span>Tier: {vaultBroker.license_tier ?? "Free"}</span>
                      <span>
                        Pin: {vaultBroker.pinned_vault_commit ?? "e0cd752"} (
                        {vaultBroker.pinned_commit_runtime_checked ? "verified" : "documented"})
                      </span>
                    </div>
                    {vaultBroker.ok === false && vaultBroker.detail && (
                      <div
                        className="settings-inline-warn"
                        data-testid="settings-vault-broker-error"
                      >
                        {vaultBroker.detail}
                      </div>
                    )}
                    <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                      <button
                        type="button"
                        className="hud-btn primary"
                        data-testid="settings-vault-broker-drill-btn"
                        disabled={brokerDrillBusy}
                        onClick={() => {
                          setBrokerDrillBusy(true);
                          setBrokerDrillResult(null);
                          void invoke<Record<string, unknown>>("hive_settings_vault_broker_drill")
                            .then((res) => setBrokerDrillResult(res as typeof brokerDrillResult))
                            .catch((err) =>
                              setBrokerDrillResult({ ok: false, error: String(err) })
                            )
                            .finally(() => setBrokerDrillBusy(false));
                        }}
                      >
                        {brokerDrillBusy ? "Running bsv drill…" : "Run Offline bsv drill"}
                      </button>
                      <button
                        type="button"
                        className="hud-btn"
                        onClick={() => {
                          const reqSeq = ++brokerReqSeqRef.current;
                          void invoke<Record<string, unknown>>("hive_settings_vault_broker_get")
                            .then((res) => {
                              if (reqSeq === brokerReqSeqRef.current) {
                                setVaultBroker(res as typeof vaultBroker);
                              }
                            })
                            .catch((err) => {
                              if (reqSeq === brokerReqSeqRef.current) {
                                setVaultBroker({
                                  ok: false,
                                  installed: true,
                                  status: "error",
                                  detail: `Refresh failed: ${String(err)}`,
                                });
                              }
                            });
                        }}
                      >
                        Refresh Broker
                      </button>
                    </div>
                    {brokerDrillResult && (
                      <pre
                        className="mono"
                        data-testid="settings-vault-broker-drill-output"
                        style={{
                          margin: 0,
                          padding: 8,
                          borderRadius: 6,
                          fontSize: 11,
                          background: "var(--bg-canvas)",
                          border: "1px solid var(--border-subtle)",
                          whiteSpace: "pre-wrap",
                          maxHeight: 140,
                          overflowY: "auto",
                        }}
                      >
                        {brokerDrillResult.ok
                          ? `PASS (${brokerDrillResult.elapsed_ms ?? 0} ms)\n${brokerDrillResult.output ?? ""}`
                          : `FAILED: ${brokerDrillResult.error ?? brokerDrillResult.output ?? "drill error"}`}
                      </pre>
                    )}
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    {vaultBroker?.ok === false ? (
                      <div
                        className="settings-inline-warn"
                        data-testid="settings-vault-broker-error"
                      >
                        {vaultBroker.detail ?? "Companion vault broker unavailable."}
                        {vaultBroker.fix ? ` ${vaultBroker.fix}` : ""}
                      </div>
                    ) : (
                      <div className="settings-empty-inline">
                        {vaultBroker?.detail ??
                          "Optional companion (`bsv`) not detected. Built-in Credential Key Vault above remains active."}
                      </div>
                    )}
                    <div>
                      <button
                        type="button"
                        className="hud-btn"
                        onClick={() => {
                          const reqSeq = ++brokerReqSeqRef.current;
                          void invoke<Record<string, unknown>>("hive_settings_vault_broker_get")
                            .then((res) => {
                              if (reqSeq === brokerReqSeqRef.current) {
                                setVaultBroker(res as typeof vaultBroker);
                              }
                            })
                            .catch((err) => {
                              if (reqSeq === brokerReqSeqRef.current) {
                                setVaultBroker({
                                  ok: false,
                                  installed: false,
                                  status: "error",
                                  detail: `Refresh failed: ${String(err)}`,
                                });
                              }
                            });
                        }}
                      >
                        Refresh Broker
                      </button>
                    </div>
                  </div>
                )}
              </section>

              {/* Per-Role Model Routing */}
              <section className="settings-card" data-testid="settings-roles-card">
                <div className="settings-card-head">
                  <div>
                    <h2 className="settings-card-title">Per-Role Model Routing</h2>
                    <p className="settings-card-desc">
                      Pin a fast local model for voice triage while routing heavy coding to your primary worker.
                    </p>
                  </div>
                  <button
                    type="button"
                    className="hud-btn primary"
                    data-testid="settings-save-routing-btn"
                    onClick={() => void handleSaveRoles()}
                  >
                    <Check size={13} /> Save Routing
                  </button>
                </div>

                <div className="settings-stack">
                  {MODEL_ROLES.map((r) => {
                    const entry = roles[r.id] ?? { provider_id: "ollama", model: "" };
                    return (
                      <div key={r.id} className="settings-role-row">
                        <div className="settings-role-meta">
                          <div className="settings-role-name">{r.label}</div>
                          <div className="settings-role-desc">{r.description}</div>
                        </div>
                        <div className="settings-role-inputs">
                          <select
                            className="settings-select compact"
                            data-testid={`role-provider-${r.id}`}
                            value={entry.provider_id}
                            onChange={(e) =>
                              setRoles((prev) => ({
                                ...prev,
                                [r.id]: { ...entry, provider_id: e.target.value },
                              }))
                            }
                          >
                            {PROVIDER_PRESETS.map((p) => (
                              <option key={p.id} value={p.id}>
                                {p.id}
                              </option>
                            ))}
                          </select>
                          <input
                            type="text"
                            className="settings-input mono compact"
                            data-testid={`role-model-${r.id}`}
                            list="settings-discovered-datalist"
                            value={entry.model}
                            onChange={(e) =>
                              setRoles((prev) => ({
                                ...prev,
                                [r.id]: { ...entry, model: e.target.value },
                              }))
                            }
                            placeholder="Model ID"
                          />
                        </div>
                      </div>
                    );
                  })}
                  <datalist id="settings-discovered-datalist">
                    {discovered.map((m) => (
                      <option key={m.id} value={m.id} />
                    ))}
                  </datalist>
                </div>
              </section>
            </div>
          </div>
        ) : null}

        {tab === "mcp" ? (
          <div className="settings-grid-two">
            {/* Left: Add / Probe MCP Connector */}
            <section className="settings-card" data-testid="settings-mcp-form-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Add MCP Connector</h2>
                  <p className="settings-card-desc">
                    Supports MCP 2026-07-28 stateless POST (server/discover), legacy initialize fallback, and Bubblewrap stdio.
                  </p>
                </div>
              </div>

              {/* Templates */}
              {templates.length > 0 ? (
                <div className="settings-template-row">
                  {templates.map((tpl) => (
                    <button
                      key={tpl.id}
                      type="button"
                      className="settings-template-chip"
                      data-testid={`mcp-tpl-${tpl.id}`}
                      onClick={() => {
                        setMcpName(tpl.label ?? tpl.name ?? tpl.id);
                        setMcpTransport("stdio");
                        setMcpCmd(tpl.command ?? "");
                        setMcpArgs((tpl.args ?? []).join(" "));
                      }}
                    >
                      <Plus size={12} /> {tpl.label ?? tpl.name ?? tpl.id}
                    </button>
                  ))}
                </div>
              ) : null}

              <div className="settings-form-grid">
                <label className="settings-field">
                  <span>Connector Name</span>
                  <input
                    type="text"
                    className="settings-input"
                    data-testid="mcp-name-input"
                    value={mcpName}
                    onChange={(e) => setMcpName(e.target.value)}
                    placeholder="e.g. Local Docs MCP"
                  />
                </label>

                <label className="settings-field">
                  <span>Transport</span>
                  <select
                    className="settings-select"
                    data-testid="mcp-transport-select"
                    value={mcpTransport}
                    onChange={(e) => setMcpTransport(e.target.value as "http" | "stdio")}
                  >
                    <option value="http">Streamable HTTP (POST)</option>
                    <option value="stdio">Stdio (Bubblewrap)</option>
                  </select>
                </label>
              </div>

              {mcpTransport === "http" ? (
                <>
                  <label className="settings-field">
                    <span>Endpoint URL</span>
                    <input
                      type="text"
                      className="settings-input mono"
                      data-testid="mcp-url-input"
                      value={mcpUrl}
                      onChange={(e) => setMcpUrl(e.target.value)}
                      placeholder="https://mcp.example.com/rpc"
                    />
                  </label>
                  <div className="settings-form-grid">
                    <label className="settings-field">
                      <span>Authentication</span>
                      <select
                        className="settings-select"
                        data-testid="mcp-auth-select"
                        value={mcpAuthType}
                        onChange={(e) =>
                          setMcpAuthType(e.target.value as "none" | "bearer" | "api_key_header")
                        }
                      >
                        <option value="none">None</option>
                        <option value="bearer">Bearer Token (Vault)</option>
                        <option value="api_key_header">API Key Header (Vault)</option>
                      </select>
                    </label>
                    {mcpAuthType !== "none" ? (
                      <label className="settings-field">
                        <span>Vault Key ID</span>
                        <input
                          type="text"
                          className="settings-input mono"
                          value={mcpVaultKeyId}
                          onChange={(e) => setMcpVaultKeyId(e.target.value)}
                          placeholder="e.g. custom"
                        />
                      </label>
                    ) : null}
                  </div>
                  <label className="settings-checkbox-row">
                    <input
                      type="checkbox"
                      checked={mcpAllowLan}
                      onChange={(e) => setMcpAllowLan(e.target.checked)}
                    />
                    <span>Allow plaintext HTTP on non-loopback LAN hosts (unencrypted warning)</span>
                  </label>
                </>
              ) : (
                <div className="settings-form-grid">
                  <label className="settings-field">
                    <span>Command (runs inside bwrap)</span>
                    <input
                      type="text"
                      className="settings-input mono"
                      data-testid="mcp-cmd-input"
                      value={mcpCmd}
                      onChange={(e) => setMcpCmd(e.target.value)}
                      placeholder="npx"
                    />
                  </label>
                  <label className="settings-field">
                    <span>Arguments</span>
                    <input
                      type="text"
                      className="settings-input mono"
                      data-testid="mcp-args-input"
                      value={mcpArgs}
                      onChange={(e) => setMcpArgs(e.target.value)}
                      placeholder="-y @modelcontextprotocol/server-filesystem /path"
                    />
                  </label>
                </div>
              )}

              <div className="settings-action-row">
                <button
                  type="button"
                  className="hud-btn primary"
                  data-testid="mcp-probe-btn"
                  onClick={() => void handleProbeMcp()}
                  disabled={probeBusy}
                >
                  {probeBusy ? <RefreshCw size={13} className="spin" /> : null}
                  Probe Server
                </button>
                <button
                  type="button"
                  className="hud-btn"
                  data-testid="mcp-save-btn"
                  onClick={() => void handleSaveConnector()}
                >
                  <Plus size={13} /> Save Connector
                </button>
              </div>

              {probeResult ? (
                <div className="settings-subpanel" data-testid="mcp-probe-result">
                  <div className="settings-subpanel-head">
                    <span>{formatProtocolModeLabel(probeResult.protocol_mode)}</span>
                    {probeResult.latency_ms !== undefined ? (
                      <span className="mono">{probeResult.latency_ms} ms</span>
                    ) : null}
                  </div>
                  {probeResult.note ? (
                    <div className="settings-empty-inline">{probeResult.note}</div>
                  ) : null}
                  {probeResult.tools && probeResult.tools.length > 0 ? (
                    <div className="settings-model-list">
                      {probeResult.tools.map((t, idx) => (
                        <div key={t.name ?? idx} className="settings-model-row">
                          <span className="mono">{t.name}</span>
                          <span className="settings-model-meta">{t.description ?? "Tool"}</span>
                        </div>
                      ))}
                    </div>
                  ) : null}
                </div>
              ) : null}
            </section>

            {/* Right: Configured Connectors */}
            <section className="settings-card" data-testid="settings-mcp-list-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Configured Connectors ({connectors.length})</h2>
                  <p className="settings-card-desc">
                    Manage tool approval gates (Read-Only vs Ask Before Write) per connector.
                  </p>
                </div>
              </div>

              {connectors.length === 0 ? (
                <div className="settings-empty-inline">
                  No MCP connectors configured yet. Pick a template or probe an endpoint on the left.
                </div>
              ) : (
                <div className="settings-stack">
                  {connectors.map((c) => (
                    <div key={c.name} className="settings-connector-card" data-testid={`mcp-row-${c.name}`}>
                      <div className="settings-connector-head">
                        <div>
                          <div style={{ fontWeight: 600 }}>{c.name}</div>
                          <div className="mono settings-model-meta">
                            {c.transport === "http" ? c.url : `${c.command ?? ""} ${(c.args ?? []).join(" ")}`}
                          </div>
                        </div>
                        <div style={{ display: "inline-flex", gap: 6 }}>
                          {confirmRemoveMcp === c.name ? (
                            <>
                              <button
                                type="button"
                                className="hud-btn danger"
                                onClick={() => void handleRemoveConnector(c.name)}
                              >
                                Confirm Remove
                              </button>
                              <button
                                type="button"
                                className="hud-btn"
                                onClick={() => setConfirmRemoveMcp(null)}
                              >
                                Cancel
                              </button>
                            </>
                          ) : (
                            <button
                              type="button"
                              className="hud-btn"
                              onClick={() => setConfirmRemoveMcp(c.name)}
                            >
                              <Trash2 size={12} /> Remove
                            </button>
                          )}
                        </div>
                      </div>
                      {Object.keys(c.tool_policies ?? {}).length > 0 ? (
                        <div className="settings-tool-policies">
                          {Object.entries(c.tool_policies).map(([toolName, policy]) => (
                            <button
                              key={toolName}
                              type="button"
                              className={`settings-policy-chip ${policy}`}
                              data-testid={`mcp-policy-${c.name}-${toolName}`}
                              onClick={() => void handleToggleToolPolicy(c.name, toolName, policy)}
                            >
                              <span className="mono">{toolName}</span>
                              <span>· {formatToolPolicyLabel(policy)}</span>
                            </button>
                          ))}
                        </div>
                      ) : null}
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        ) : null}

        {tab === "workstation" ? (
          <div className="settings-grid" data-testid="settings-workstation-panel">
            <section className="settings-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Workspace Profile & Modules</h2>
                  <p className="settings-card-desc">
                    Switch between the focused Core workbench and Full mode, or toggle individual optional modules live without editing TOML files.
                  </p>
                </div>
                <button
                  type="button"
                  className="hud-btn primary"
                  data-testid="ws-save-btn"
                  disabled={wsSaving}
                  onClick={() => void handleSaveWorkstation()}
                >
                  {wsSaving ? "Saving…" : "Save Workstation"}
                </button>
              </div>

              <div className="settings-inline-row" style={{ marginBottom: 12 }}>
                <button
                  type="button"
                  data-testid="ws-profile-core"
                  className={`hud-btn${wsProfile === "core" ? " primary" : ""}`}
                  onClick={() => {
                    setWsProfile("core");
                    setWsModules([]);
                    void handleSaveWorkstation("core", []);
                  }}
                >
                  Core Profile (includes Vision)
                </button>
                <button
                  type="button"
                  data-testid="ws-profile-full"
                  className={`hud-btn${wsProfile === "full" ? " primary" : ""}`}
                  onClick={() => {
                    const all = OPTIONAL_MODULES.map((m) => m.id);
                    setWsProfile("full");
                    setWsModules(all);
                    void handleSaveWorkstation("full", all);
                  }}
                >
                  Full Workbench (Sky, Geo, Life, Lab)
                </button>
              </div>

              <div className="settings-stack" data-testid="ws-modules-list">
                {OPTIONAL_MODULES.map((mod) => {
                  const active = wsModules.includes(mod.id);
                  return (
                    <label
                      key={mod.id}
                      className="settings-doctor-row"
                      style={{ cursor: "pointer" }}
                      data-testid={`ws-mod-${mod.id}`}
                    >
                      <div className="settings-doctor-left">
                        <input
                          type="checkbox"
                          checked={active}
                          onChange={(e) => {
                            const next = e.target.checked
                              ? [...wsModules, mod.id]
                              : wsModules.filter((id) => id !== mod.id);
                            const nextProf = next.length === OPTIONAL_MODULES.length ? "full" : "core";
                            setWsProfile(nextProf);
                            setWsModules(next);
                            void handleSaveWorkstation(nextProf, next);
                          }}
                        />
                        <div>
                          <div className="settings-doctor-name">{mod.label}</div>
                          <div className="settings-doctor-detail">{mod.desc}</div>
                        </div>
                      </div>
                      <span className={`settings-status-pill ${active ? "ok" : "warn"}`}>
                        {active ? "Enabled" : "Hidden"}
                      </span>
                    </label>
                  );
                })}
              </div>
            </section>

            <section className="settings-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Hardware & Reference Manuals</h2>
                  <p className="settings-card-desc">
                    Bind your default microphone input, OBD-II / Lab serial port, and open your local PDF Manual Vault.
                  </p>
                </div>
              </div>

              <div className="settings-form-row">
                <label className="settings-label">
                  <Mic size={12} style={{ marginRight: 4, verticalAlign: "-2px" }} />
                  Default Microphone / Audio Input
                </label>
                <select
                  className="settings-input"
                  data-testid="ws-audio-select"
                  value={wsAudioInput}
                  onChange={(e) => setWsAudioInput(e.target.value)}
                >
                  <option value="">System Default</option>
                  {availableAudioDevices.map((dev) => (
                    <option key={dev} value={dev}>
                      {dev}
                    </option>
                  ))}
                </select>
              </div>

              <div className="settings-form-row">
                <label className="settings-label">OBD-II / Lab Serial Port</label>
                <div className="settings-inline-row">
                  <select
                    className="settings-input"
                    data-testid="ws-serial-port-select"
                    value={wsSerialPort}
                    onChange={(e) => setWsSerialPort(e.target.value)}
                  >
                    <option value="">Auto-detect (/dev/ttyUSB*, /dev/ttyACM*)</option>
                    {availableSerialPorts.map((p) => (
                      <option key={p} value={p}>
                        {p}
                      </option>
                    ))}
                  </select>
                  <select
                    className="settings-input"
                    style={{ maxWidth: 140 }}
                    data-testid="ws-serial-baud-select"
                    value={wsSerialBaud}
                    onChange={(e) => setWsSerialBaud(Number(e.target.value))}
                  >
                    {[9600, 38400, 57600, 115200, 230400, 500000].map((b) => (
                      <option key={b} value={b}>
                        {b} baud
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              <div className="settings-doctor-row" style={{ marginTop: 14 }}>
                <div className="settings-doctor-left">
                  <BookOpen size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />
                  <div>
                    <div className="settings-doctor-name">Local PDF Manual Vault</div>
                    <div className="settings-doctor-detail">
                      Import car, home, and lab workshop PDFs with page-cited FTS5 search and OCR fallback.
                    </div>
                  </div>
                </div>
                {onOpenLifeOps ? (
                  <button
                    type="button"
                    className="hud-btn"
                    data-testid="ws-open-manuals-btn"
                    onClick={onOpenLifeOps}
                  >
                    Open Life Ops
                  </button>
                ) : null}
              </div>
            </section>
          </div>
        ) : null}

        {tab === "domotics" ? (
          <div className="settings-grid" data-testid="settings-domotics-panel">
            {/* Home Assistant Card */}
            <section className="settings-card" data-testid="domotics-ha-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Home Assistant</h2>
                  <p className="settings-card-desc">
                    Long-Lived Access Token stored in OS Key Vault. Reading sensors is automatic; mutating services require Ask-First confirmation.
                  </p>
                </div>
                <label className="settings-inline-row" style={{ fontSize: 12 }}>
                  <input
                    type="checkbox"
                    checked={haEnabled}
                    onChange={(e) => setHaEnabled(e.target.checked)}
                  />
                  Enabled
                </label>
              </div>

              <div className="settings-form-row">
                <label className="settings-label">Home Assistant Base URL</label>
                <input
                  className="settings-input mono"
                  data-testid="domotics-ha-url"
                  value={haUrl}
                  onChange={(e) => setHaUrl(e.target.value)}
                  placeholder="http://homeassistant.local:8123"
                />
              </div>

              <div className="settings-form-row">
                <label className="settings-label">
                  Long-Lived Access Token {haTokenMasked ? `(${haTokenMasked})` : "(not set)"}
                </label>
                <input
                  type="password"
                  className="settings-input mono"
                  data-testid="domotics-ha-token"
                  value={haTokenInput}
                  onChange={(e) => setHaTokenInput(e.target.value)}
                  placeholder={haTokenMasked ? "Leave blank to keep stored token" : "eyJhbGciOi..."}
                />
              </div>

              <div className="settings-inline-row" style={{ marginTop: 8, marginBottom: 12 }}>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12 }}>
                  <input
                    type="checkbox"
                    checked={haAllowLan}
                    onChange={(e) => setHaAllowLan(e.target.checked)}
                  />
                  Allow LAN HTTP
                </label>
                <button
                  type="button"
                  className="hud-btn"
                  data-testid="domotics-save-btn"
                  onClick={() => void handleSaveDomotics()}
                >
                  Save Credentials
                </button>
                <button
                  type="button"
                  className="hud-btn primary"
                  data-testid="domotics-ha-discover-btn"
                  disabled={haBusy}
                  onClick={() => void handleDiscoverHaStates()}
                >
                  {haBusy ? "Discovering…" : "Discover Entities"}
                </button>
              </div>

              {haPendingApproval ? (
                <div
                  className="settings-banner warn"
                  data-testid="domotics-ha-approval-banner"
                  style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10, marginBottom: 10 }}
                >
                  <span>
                    <ShieldAlert size={14} style={{ verticalAlign: "-2px", marginRight: 6 }} />
                    {haPendingApproval.message}
                  </span>
                  <div className="settings-inline-row">
                    <button
                      type="button"
                      className="hud-btn primary"
                      data-testid="domotics-ha-confirm-btn"
                      onClick={() =>
                        void handleCallHaService(
                          haPendingApproval.domain,
                          haPendingApproval.service,
                          haPendingApproval.entity_id,
                          true
                        )
                      }
                    >
                      Confirm Action
                    </button>
                    <button
                      type="button"
                      className="hud-btn"
                      onClick={() => setHaPendingApproval(null)}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              ) : null}

              {haEntities.length > 0 ? (
                <div className="settings-stack" data-testid="domotics-ha-entities">
                  <div className="settings-doctor-detail" style={{ marginBottom: 4 }}>
                    Live Entities ({haEntities.length}
                    {haLatency !== null ? ` · ${haLatency} ms` : ""})
                  </div>
                  {haEntities.slice(0, 12).map((ent) => {
                    const isControllable = ["light", "switch", "lock", "fan", "cover"].includes(
                      ent.domain
                    );
                    const svc =
                      ent.domain === "lock"
                        ? ent.state === "locked"
                          ? "unlock"
                          : "lock"
                        : "toggle";
                    return (
                      <div
                        key={ent.entity_id}
                        className="settings-doctor-row"
                        data-testid={`ha-entity-${ent.entity_id}`}
                      >
                        <div>
                          <div className="settings-doctor-name">{ent.friendly_name ?? ent.name ?? ent.entity_id}</div>
                          <div className="settings-doctor-detail mono">
                            {ent.entity_id} · {ent.state}
                            {ent.unit ? ` ${ent.unit}` : ""}
                          </div>
                        </div>
                        {isControllable ? (
                          <button
                            type="button"
                            className="hud-btn"
                            data-testid={`ha-action-${ent.entity_id}`}
                            disabled={haBusy}
                            onClick={() =>
                              void handleCallHaService(ent.domain, svc, ent.entity_id, false)
                            }
                          >
                            {svc === "toggle" ? "Toggle" : svc === "unlock" ? "Unlock" : "Lock"}
                          </button>
                        ) : (
                          <span className="settings-status-pill ok">Sensor</span>
                        )}
                      </div>
                    );
                  })}
                </div>
              ) : null}
            </section>

            {/* Native MQTT Card */}
            <section className="settings-card" data-testid="domotics-mqtt-card">
              <div className="settings-card-head">
                <div>
                  <h2 className="settings-card-title">Native MQTT Bridge</h2>
                  <p className="settings-card-desc">
                    Direct Rust rumqttc client — zero docker exec dependency. Supports Zigbee2MQTT, Shellies, and Home Assistant discovery topics.
                  </p>
                </div>
                <label className="settings-inline-row" style={{ fontSize: 12 }}>
                  <input
                    type="checkbox"
                    checked={mqttEnabled}
                    onChange={(e) => setMqttEnabled(e.target.checked)}
                  />
                  Enabled
                </label>
              </div>

              <div className="settings-inline-row">
                <div className="settings-form-row" style={{ flex: 2 }}>
                  <label className="settings-label">Broker Host</label>
                  <input
                    className="settings-input mono"
                    data-testid="domotics-mqtt-host"
                    value={mqttHost}
                    onChange={(e) => setMqttHost(e.target.value)}
                    placeholder="127.0.0.1"
                  />
                </div>
                <div className="settings-form-row" style={{ flex: 1 }}>
                  <label className="settings-label">Port</label>
                  <input
                    type="number"
                    className="settings-input mono"
                    data-testid="domotics-mqtt-port"
                    value={mqttPort}
                    onChange={(e) => setMqttPort(Number(e.target.value) || 1883)}
                  />
                </div>
              </div>

              <div className="settings-inline-row">
                <div className="settings-form-row" style={{ flex: 1 }}>
                  <label className="settings-label">Username (optional)</label>
                  <input
                    className="settings-input mono"
                    data-testid="domotics-mqtt-user"
                    value={mqttUser}
                    onChange={(e) => setMqttUser(e.target.value)}
                  />
                </div>
                <div className="settings-form-row" style={{ flex: 1 }}>
                  <label className="settings-label">
                    Password {mqttPassMasked ? `(${mqttPassMasked})` : "(optional)"}
                  </label>
                  <input
                    type="password"
                    className="settings-input mono"
                    data-testid="domotics-mqtt-pass"
                    value={mqttPassInput}
                    onChange={(e) => setMqttPassInput(e.target.value)}
                  />
                </div>
              </div>

              <div className="settings-form-row">
                <label className="settings-label">Subscribe Topics (comma-separated)</label>
                <input
                  className="settings-input mono"
                  data-testid="domotics-mqtt-topics"
                  value={mqttTopics}
                  onChange={(e) => setMqttTopics(e.target.value)}
                />
              </div>

              <div className="settings-inline-row" style={{ marginTop: 8, marginBottom: 12 }}>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12 }}>
                  <input
                    type="checkbox"
                    checked={mqttTls}
                    onChange={(e) => setMqttTls(e.target.checked)}
                  />
                  TLS (8883)
                </label>
                <button
                  type="button"
                  className="hud-btn"
                  onClick={() => void handleSaveDomotics()}
                >
                  Save MQTT
                </button>
                <button
                  type="button"
                  className="hud-btn primary"
                  data-testid="domotics-mqtt-probe-btn"
                  disabled={mqttBusy}
                  onClick={() => void handleProbeMqtt()}
                >
                  <Radio size={13} /> {mqttBusy ? "Probing…" : "Probe Broker"}
                </button>
              </div>

              {mqttProbeResult ? (
                <div className="settings-doctor-row" data-testid="domotics-mqtt-result">
                  <div className="settings-doctor-left">
                    <CheckCircle2 size={15} style={{ color: "var(--status-ok)", flexShrink: 0 }} />
                    <div>
                      <div className="settings-doctor-name">
                        ConnAck: {mqttProbeResult.connack} · {mqttProbeResult.broker}
                      </div>
                      <div className="settings-doctor-detail mono">
                        {mqttProbeResult.latency_ms} ms · {mqttProbeResult.messages?.length ?? 0} messages received
                      </div>
                    </div>
                  </div>
                  <span className="settings-status-pill ok">Connected</span>
                </div>
              ) : null}
            </section>
          </div>
        ) : null}

        {tab === "doctor" ? (
          <section className="settings-card" data-testid="settings-doctor-card">
            <div className="settings-card-head">
              <div>
                <h2 className="settings-card-title">Environment Diagnostics</h2>
                <p className="settings-card-desc">
                  Read-only runtime verification for containment, local inference, Key Vault, and semantic storage.
                </p>
              </div>
              <button
                type="button"
                className="hud-btn primary"
                data-testid="doctor-rerun-btn"
                onClick={() => void loadAll()}
                disabled={loading}
              >
                <RefreshCw size={13} className={loading ? "spin" : ""} /> Re-run Doctor
              </button>
            </div>

            <div className="settings-stack" data-testid="settings-doctor-list">
              {doctorChecks.map((chk) => (
                <div key={chk.id} className="settings-doctor-row" data-testid={`doctor-row-${chk.id}`}>
                  <div className="settings-doctor-left">
                    <CheckCircle2
                      size={15}
                      style={{
                        color:
                          chk.status === "ok"
                            ? "var(--status-ok)"
                            : chk.status === "warn"
                              ? "var(--status-warn)"
                              : chk.status === "info"
                                ? "var(--text-muted)"
                                : "var(--status-err)",
                        flexShrink: 0,
                      }}
                    />
                    <div>
                      <div className="settings-doctor-name">{chk.name}</div>
                      <div className="settings-doctor-detail">{chk.detail}</div>
                      {chk.fix ? (
                        <div className="settings-doctor-fix">
                          <code className="mono">{chk.fix}</code>
                          <button
                            type="button"
                            className="ws-icon-btn"
                            onClick={() => void handleCopy(chk.id, chk.fix ?? "")}
                            aria-label={`Copy fix command for ${chk.name}`}
                          >
                            {copiedId === chk.id ? <Check size={12} /> : <Copy size={12} />}
                          </button>
                        </div>
                      ) : null}
                    </div>
                  </div>
                  <span className={`settings-status-pill ${chk.status}`}>
                    {formatDoctorStatusLabel(chk.status)}
                  </span>
                </div>
              ))}
            </div>
          </section>
        ) : null}
      </div>
    </div>
  );
}

