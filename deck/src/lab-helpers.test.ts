import { describe, expect, it } from "vitest";
import {
  classifyLabError,
  computeLabKpis,
  filterLabFrames,
  formatHexPayload,
  formatLabLabel,
  formatLabTimestamp,
  formatPortBasename,
  parseLabScanPayload,
  scalePlotPoints,
} from "./lab-helpers";

describe("lab-helpers formatting, hex encoding, and EACCES error classification", () => {
  it("formats port basenames, human labels, hex dumps, and staleness", () => {
    expect(formatPortBasename("/dev/ttyUSB0")).toBe("ttyUSB0");
    expect(formatPortBasename("")).toBe("—");
    expect(formatLabLabel("coolant_temp_c")).toBe("Coolant Temp");
    expect(formatLabLabel("obd_ii")).toBe("OBD-II CAN");
    expect(formatLabLabel("custom_probe_rate")).toBe("Custom Probe Rate");
    expect(formatHexPayload("ATI")).toBe("41 54 49  |ATI|");

    const now = Date.parse("2026-12-25T18:30:00Z");
    const fresh = formatLabTimestamp("2026-12-25T18:25:00Z", now);
    expect(fresh.age).toBe("5m ago");
    expect(fresh.stale).toBe(false);

    const stale = formatLabTimestamp("2026-12-25T18:00:00Z", now);
    expect(stale.age).toBe("30m ago");
    expect(stale.stale).toBe(true);
  });

  it("classifies EACCES, EBUSY, offline, and partial errors honestly", () => {
    const perm = classifyLabError("open /dev/ttyUSB0 failed: Permission denied (os error 13)");
    expect(perm.kind).toBe("permission_denied");
    expect(perm.summary).toContain("dialout");

    expect(classifyLabError("Device or resource busy (os error 16)").kind).toBe("busy");
    expect(classifyLabError("Connection refused (os error 111)").kind).toBe("offline");
    expect(classifyLabError("serial timeout waiting for response").kind).toBe("partial");
  });
});

describe("lab-helpers scan parsing, plot scaling, filtering & KPIs", () => {
  it("parses scan payload, filters frames, and produces zero-NaN plot geometry", () => {
    const snap = parseLabScanPayload({
      ok: true,
      serial_ports: ["/dev/ttyUSB0", "/dev/ttyACM0"],
      usb_devices: ["Bus 001 Device 004: ID 10c4:ea60 Silicon Labs CP210x UART"],
      protocol: "uart_serial",
      readings: [
        { channel: "vbus_mv", value: 5012, unit: "mV", ts: "2026-12-25T18:28:00Z" },
        { channel: "mcu_temp_c", value: 42.3, unit: "°C", ts: "2026-12-25T18:28:00Z" },
      ],
      samples: [
        { ts_ms: 1000, value: 5000 },
        { ts_ms: 2000, value: 5012 },
      ],
      frames: [
        { id: "f1", ts: "2026-12-25T18:27:55Z", dir: "TX", port: "/dev/ttyUSB0", payload: "ATI" },
        { id: "f2", ts: "2026-12-25T18:27:56Z", dir: "RX", port: "/dev/ttyUSB0", payload: "ELM327 v1.5" },
        { id: "f3", ts: "2026-12-25T18:27:59Z", dir: "ERR", port: "/dev/ttyUSB0", payload: "NO DATA" },
      ],
    });

    expect(snap.serialPorts).toHaveLength(2);
    expect(snap.readings[0].label).toBe("USB Bus Voltage");
    expect(snap.frames).toHaveLength(3);

    const rxOnly = filterLabFrames(snap.frames, "", "RX");
    expect(rxOnly).toHaveLength(1);
    expect(filterLabFrames(snap.frames, "elm327", "all")).toHaveLength(1);

    const kpis = computeLabKpis(
      snap.serialPorts,
      snap.usbDevices,
      snap.frames,
      rxOnly,
      snap.latestTs,
      Date.parse("2026-12-25T18:30:00Z")
    );
    expect(kpis.totalFrames).toBe(3);
    expect(kpis.visibleFrames).toBe(1);
    expect(kpis.rxCount).toBe(1);
    expect(kpis.txCount).toBe(1);
    expect(kpis.errCount).toBe(1);
    expect(kpis.stale).toBe(false);

    const plot = scalePlotPoints(snap.samples, 300, 100, 12);
    expect(plot).not.toBeNull();
    expect(plot!.polyline).not.toContain("NaN");
    expect(plot!.latest).toBe(5012);

    // Single-point & flat-line zero-NaN safety
    const flat = scalePlotPoints([{ tsMs: 1000, value: 42 }, { tsMs: 2000, value: 42 }], 300, 100, 12);
    expect(flat?.polyline).not.toContain("NaN");
    expect(scalePlotPoints([], 300, 100, 12)).toBeNull();
  });
});
