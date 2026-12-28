export type ProviderKind =
  | "ollama"
  | "lmstudio"
  | "openai"
  | "anthropic"
  | "gemini"
  | "openrouter"
  | "custom";

export interface ProviderPreset {
  id: ProviderKind;
  label: string;
  defaultBaseUrl: string;
  requiresKey: boolean;
  isLocal: boolean;
  hint: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "ollama",
    label: "Ollama (Local)",
    defaultBaseUrl: "http://127.0.0.1:11434",
    requiresKey: false,
    isLocal: true,
    hint: "Uses /api/tags, /api/show capabilities, and /api/ps VRAM telemetry",
  },
  {
    id: "lmstudio",
    label: "LM Studio / llama.cpp / vLLM",
    defaultBaseUrl: "http://127.0.0.1:1234",
    requiresKey: false,
    isLocal: true,
    hint: "OpenAI-compatible local server (/v1/models)",
  },
  {
    id: "openai",
    label: "OpenAI",
    defaultBaseUrl: "https://api.openai.com",
    requiresKey: true,
    isLocal: false,
    hint: "Bearer key via Key Vault (/v1/models)",
  },
  {
    id: "anthropic",
    label: "Anthropic",
    defaultBaseUrl: "https://api.anthropic.com",
    requiresKey: true,
    isLocal: false,
    hint: "Bearer key + anthropic-version: 2026-10-21 (/v1/models)",
  },
  {
    id: "gemini",
    label: "Google Gemini",
    defaultBaseUrl: "https://generativelanguage.googleapis.com",
    requiresKey: true,
    isLocal: false,
    hint: "x-goog-api-key header only (never URL query param; Google retired legacy Gemini API keys in Sep 2026 — use a service-account-bound auth key)",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    defaultBaseUrl: "https://openrouter.ai/api",
    requiresKey: true,
    isLocal: false,
    hint: "Multi-provider gateway (/v1/models)",
  },
  {
    id: "custom",
    label: "Custom OpenAI-Compatible",
    defaultBaseUrl: "http://127.0.0.1:8000",
    requiresKey: false,
    isLocal: false,
    hint: "Any OpenAI-compatible /v1/models endpoint",
  },
];

export interface RoleMeta {
  id: "worker" | "planner" | "fast_voice" | "vision" | "embeddings";
  label: string;
  description: string;
}

export const MODEL_ROLES: RoleMeta[] = [
  {
    id: "worker",
    label: "Worker",
    description: "Primary coding, tool execution, and general tasks",
  },
  {
    id: "planner",
    label: "Planner / Critic",
    description: "Multi-step planning, review, and verification",
  },
  {
    id: "fast_voice",
    label: "Fast Voice / Triage",
    description: "Low-latency voice turn-taking and Ask-First triage",
  },
  {
    id: "vision",
    label: "Vision / VLM",
    description: "Camera and screen frame inspection",
  },
  {
    id: "embeddings",
    label: "Embeddings",
    description: "Semantic memory indexing and recall",
  },
];

export function getProviderPreset(kind: string): ProviderPreset {
  return (
    PROVIDER_PRESETS.find((p) => p.id === kind) ??
    PROVIDER_PRESETS[PROVIDER_PRESETS.length - 1]
  );
}

export function formatStorageBackendLabel(backend?: string | null): string {
  if (!backend) return "Unknown";
  if (backend === "secret_service") return "Linux Secret Service";
  if (backend === "file_0600_fallback") return "Local 0600 File Fallback";
  return backend.replace(/_/g, " ");
}

export function formatProtocolModeLabel(mode?: string | null): string {
  if (!mode) return "Unknown";
  if (mode === "mcp_2026_07_28_stateless") return "MCP 2026-07-28 Stateless";
  if (mode === "mcp_legacy_initialize") return "MCP Legacy Initialize";
  if (mode === "stdio_bwrap") return "Stdio (Bubblewrap)";
  return mode.replace(/_/g, " ");
}

export function formatToolPolicyLabel(policy?: string | null): string {
  if (policy === "read_only") return "Read-Only";
  return "Ask Before Write";
}

export function formatDoctorStatusLabel(status?: string | null): string {
  if (status === "ok") return "Healthy";
  if (status === "warn") return "Warning";
  if (status === "info") return "Optional";
  if (status === "fail") return "Failed";
  return "Unknown";
}

export function validateConnectorUrlClient(
  rawUrl: string,
  allowLanHttp: boolean
): { valid: boolean; error: string | null; warning: string | null } {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { valid: false, error: "Endpoint URL is required.", warning: null };
  }
  const lower = trimmed.toLowerCase();
  if (
    lower.startsWith("file://") ||
    lower.startsWith("javascript:") ||
    lower.startsWith("data:")
  ) {
    return {
      valid: false,
      error: "Blocked URL scheme. Only http:// and https:// are permitted.",
      warning: null,
    };
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { valid: false, error: "Enter a valid URL (e.g. https://mcp.example.com).", warning: null };
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { valid: false, error: "Only http:// and https:// URLs are supported.", warning: null };
  }
  const host = parsed.hostname.toLowerCase();
  if (
    host === "169.254.169.254" ||
    host === "metadata.google.internal" ||
    host === "100.100.100.200"
  ) {
    return {
      valid: false,
      error: "Blocked cloud metadata address (SSRF guard).",
      warning: null,
    };
  }
  const isLoopback = host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]";
  if (parsed.protocol === "http:" && !isLoopback) {
    if (!allowLanHttp) {
      return {
        valid: false,
        error: "Remote MCP connectors require HTTPS unless Allow LAN HTTP is checked.",
        warning: null,
      };
    }
    return {
      valid: true,
      error: null,
      warning: "Unencrypted HTTP to non-loopback host — credentials traverse the network in plaintext.",
    };
  }
  return { valid: true, error: null, warning: null };
}

export function shouldAutoShowWizard(
  providerCount: number,
  keyCount: number,
  completedFlag: boolean
): boolean {
  return !completedFlag && providerCount === 0 && keyCount === 0;
}

