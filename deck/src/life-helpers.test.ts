import { describe, expect, it } from "vitest";
import {
  computeLifeKpis,
  formatLifeLabel,
  formatLifeTimestamp,
  formatTelemetryValue,
  isInventoryLowStock,
  isTelemetryStale,
  normalizeSeverity,
  parseAgendaItems,
  parseLifeSnapshot,
  sanitizeLifeError,
  validateAddRecord,
} from "./life-helpers";

describe("life-helpers", () => {
  it("parses real life.sqlite snapshot and agenda items without inventing fields", () => {
    const now = Date.parse("2026-12-22T20:00:00Z");
    const snap = parseLifeSnapshot({
      alerts: [
        {
          id: "alert-disk.nvme0",
          domain: "home",
          severity: "critical",
          title: "NVMe Spare Low",
          body: "Spare blocks below threshold",
          pushed: false,
          created_at: "2026-12-22T19:50:00Z",
        },
        {
          id: "alert-hvac.filter",
          domain: "home",
          severity: "warning",
          title: "HVAC Filter Due",
          body: "Due in 5 days",
          pushed: true,
          created_at: "2026-12-22T18:00:00Z",
        },
      ],
      assets: [
        {
          id: "asset-nvme0",
          domain: "home",
          name: "Samsung 990 Pro",
          kind: "storage",
          location: "Workstation",
          updated_at: "2026-12-22T19:00:00Z",
        },
      ],
      inventory: [
        {
          id: "inv-1",
          domain: "home",
          name: "HEPA Filter",
          qty: 1,
          unit: "ea",
          meta: { min_qty: 2 },
          updated_at: "2026-12-22T19:00:00Z",
        },
        {
          id: "inv-2",
          domain: "lab",
          name: "M3 Screws",
          qty: 50,
          unit: "pcs",
          meta: {},
          updated_at: "2026-12-22T19:00:00Z",
        },
      ],
      telemetry: [
        {
          id: 1,
          domain: "home",
          source: "nvme0",
          metric: "smart_temp_c",
          value: 42.3,
          unit: "C",
          at: "2026-12-22T19:20:00Z",
        },
      ],
      documents: [],
    });

    const agenda = parseAgendaItems({
      items: [
        {
          id: "ag-1",
          kind: "reminder",
          title: "Rotate backup drive",
          status: "active",
          created_at: "2026-12-22T10:00:00Z",
        },
        {
          id: "ag-2",
          kind: "task",
          title: "Check brake fluid",
          status: "completed",
          created_at: "2026-12-21T10:00:00Z",
        },
      ],
    });

    expect(isInventoryLowStock(snap.inventory[0])).toBe(true);
    expect(isInventoryLowStock(snap.inventory[1])).toBe(false);

    const kpis = computeLifeKpis(snap, agenda, now);
    expect(kpis.alertsTotal).toBe(2);
    expect(kpis.alertsCritical).toBe(1);
    expect(kpis.alertsWarning).toBe(1);
    expect(kpis.alertsUnacked).toBe(1);
    expect(kpis.assetsTotal).toBe(1);
    expect(kpis.inventoryTotal).toBe(2);
    expect(kpis.inventoryLowStock).toBe(1);
    expect(kpis.inventoryHasThresholds).toBe(true);
    expect(kpis.telemetryStale).toBe(true); // 40m > 15m
    expect(kpis.documentsTotal).toBe(0);
    expect(kpis.agendaActive).toBe(1);
    expect(kpis.agendaCompleted).toBe(1);
  });

  it("humanizes snake_case labels and formats telemetry values cleanly", () => {
    expect(normalizeSeverity("crit")).toBe("critical");
    expect(normalizeSeverity("warn")).toBe("warning");
    expect(normalizeSeverity("notice")).toBe("info");
    expect(formatLifeLabel("smart_temp_c")).toBe("SMART Temp");
    expect(formatLifeLabel("alert-disk.nvme0")).toBe("Disk Nvme0");
    expect(formatLifeLabel("wear_pct")).toBe("Wear Level");
    expect(formatTelemetryValue(41.5, "C")).toBe("41.5 °C");
    expect(formatTelemetryValue(8, "%")).toBe("8%");
    expect(formatTelemetryValue(null, "W")).toBe("—");
  });

  it("detects stale telemetry and formats relative timestamps honestly", () => {
    const now = Date.parse("2026-12-22T20:00:00Z");
    expect(isTelemetryStale("2026-12-22T19:55:00Z", now)).toBe(false);
    expect(isTelemetryStale("2026-12-22T19:30:00Z", now)).toBe(true);
    expect(formatLifeTimestamp("2026-12-22T19:50:00Z", now).age).toBe("10m ago");
    expect(formatLifeTimestamp(null, now).short).toBe("—");
  });

  it("validates add form inputs strictly and sanitizes backend errors", () => {
    expect(validateAddRecord("agenda", { title: "   " })).toBe("Title is required.");
    expect(validateAddRecord("inventory", { title: "Filter", qty: "-2" })).toBe(
      "Quantity must be a non-negative number."
    );
    expect(validateAddRecord("asset", { title: "UPS", intervalDays: "0" })).toBe(
      "Service interval must be a positive whole number of days."
    );
    expect(validateAddRecord("inventory", { title: "Filter", qty: "3", minQty: "1" })).toBeNull();

    const err = sanitizeLifeError("HTTP 503: agenda store unavailable (503)");
    expect(err.summary).toBe("Agenda store unavailable (HTTP 503)");
  });
});

