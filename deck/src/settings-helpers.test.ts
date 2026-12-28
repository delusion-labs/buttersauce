import { describe, expect, it } from "vitest";
import {
  MODEL_ROLES,
  PROVIDER_PRESETS,
  formatDoctorStatusLabel,
  formatProtocolModeLabel,
  formatStorageBackendLabel,
  formatToolPolicyLabel,
  getProviderPreset,
  shouldAutoShowWizard,
  validateConnectorUrlClient,
} from "./settings-helpers";

describe("settings-helpers", () => {
  it("provides all 7 provider presets and 5 model roles with human labels", () => {
    expect(PROVIDER_PRESETS.length).toBe(7);
    expect(MODEL_ROLES.length).toBe(5);
    expect(getProviderPreset("anthropic").defaultBaseUrl).toBe("https://api.anthropic.com");
    expect(getProviderPreset("gemini").requiresKey).toBe(true);
    expect(getProviderPreset("ollama").isLocal).toBe(true);
  });

  it("formats storage, protocol, tool policy, and doctor labels without snake_case", () => {
    expect(formatStorageBackendLabel("secret_service")).toBe("Linux Secret Service");
    expect(formatStorageBackendLabel("file_0600_fallback")).toBe("Local 0600 File Fallback");
    expect(formatProtocolModeLabel("mcp_2026_07_28_stateless")).toBe("MCP 2026-07-28 Stateless");
    expect(formatProtocolModeLabel("mcp_legacy_initialize")).toBe("MCP Legacy Initialize");
    expect(formatToolPolicyLabel("read_only")).toBe("Read-Only");
    expect(formatToolPolicyLabel("ask_before_write")).toBe("Ask Before Write");
    expect(formatDoctorStatusLabel("ok")).toBe("Healthy");
    expect(formatDoctorStatusLabel("warn")).toBe("Warning");
    expect(formatDoctorStatusLabel("info")).toBe("Optional");
    expect(formatDoctorStatusLabel("fail")).toBe("Failed");
  });

  it("enforces client-side SSRF, scheme, and HTTPS rules", () => {
    expect(validateConnectorUrlClient("file:///etc/passwd", false).valid).toBe(false);
    expect(validateConnectorUrlClient("javascript:alert(1)", false).valid).toBe(false);
    expect(validateConnectorUrlClient("http://169.254.169.254/latest", true).valid).toBe(false);
    expect(validateConnectorUrlClient("http://192.168.1.20:8080/mcp", false).valid).toBe(false);
    const lanOk = validateConnectorUrlClient("http://192.168.1.20:8080/mcp", true);
    expect(lanOk.valid).toBe(true);
    expect(lanOk.warning).toContain("Unencrypted HTTP");
    expect(validateConnectorUrlClient("http://127.0.0.1:9001/mcp", false).valid).toBe(true);
    expect(validateConnectorUrlClient("https://mcp.example.com/rpc", false).valid).toBe(true);
  });

  it("auto-shows First-Run Wizard only when unconfigured and not completed", () => {
    expect(shouldAutoShowWizard(0, 0, false)).toBe(true);
    expect(shouldAutoShowWizard(1, 0, false)).toBe(false);
    expect(shouldAutoShowWizard(0, 1, false)).toBe(false);
    expect(shouldAutoShowWizard(0, 0, true)).toBe(false);
  });
});

