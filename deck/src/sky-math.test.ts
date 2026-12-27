import { describe, expect, it } from "vitest";
import {
  SKY_ORIENTATION_LABEL,
  buildKpMeterSegments,
  computeDataAge,
  formatCompassDir,
  formatLatLon,
  formatLst,
  gmstDegrees,
  issEquatorial,
  julianDate,
  localSiderealTime,
  noaaKpScale,
  orbitalAltAz,
  placeSkyLabels,
  projectAltAz,
  raDecToAltAz,
  radecNearZenith,
  type LabelCandidate,
  type MarkerObstacle,
} from "./sky-math";
import { buildMemoryGraph, layoutMemoryGraph } from "./memory-graph-layout";

describe("sky-math (U-01.2)", () => {
  const j2000 = new Date(Date.UTC(2000, 0, 1, 12, 0, 0));

  it("julianDate of J2000 noon is 2451545.0", () => {
    expect(julianDate(j2000)).toBeCloseTo(2451545.0, 5);
  });

  it("LST is GMST + longitude, wrapped 0–360 and formatted cleanly", () => {
    const gmst = gmstDegrees(j2000);
    const lst = localSiderealTime(j2000, 10);
    expect(lst).toBeGreaterThanOrEqual(0);
    expect(lst).toBeLessThan(360);
    expect((lst - gmst - 10 + 720) % 360).toBeCloseTo(0, 6);
    expect(formatLst(97.5)).toBe("06h 30m");
    expect(formatLst(Number.NaN)).toBe("—");
  });

  it("formats coordinates with exact N/S and E/W hemispheres and compass directions", () => {
    expect(formatLatLon(41.9028, 12.4964, 3)).toBe("41.903°N, 12.496°E");
    expect(formatLatLon(-33.8688, -70.6693, 3)).toBe("33.869°S, 70.669°W");
    expect(formatLatLon(Number.NaN, 10)).toBe("—");
    expect(formatCompassDir(0)).toBe("N");
    expect(formatCompassDir(90)).toBe("E");
    expect(formatCompassDir(315)).toBe("NW");
    expect(formatCompassDir(null)).toBe("—");
  });

  it("zenith Dec equals latitude; RA follows LST", () => {
    const p = radecNearZenith(45, 10, j2000);
    expect(p.dec).toBe(45);
    expect(p.ra).toBeCloseTo(localSiderealTime(j2000, 10), 8);
    expect(p.target).toMatch(/^\d+\.\d{3} \d+\.\d{3}$/);
  });

  it("issEquatorial uses ISS lon for RA and lat for Dec and rejects missing coords", () => {
    const eq = issEquatorial({ lat: -12.5, lon: 40 }, j2000);
    expect(eq).not.toBeNull();
    expect(eq!.dec).toBe(-12.5);
    expect(eq!.ra).toBeCloseTo(localSiderealTime(j2000, 40), 8);
    expect(issEquatorial({})).toBeNull();
    expect(issEquatorial(null)).toBeNull();
  });

  it("raDecToAltAz places zenith RA/Dec near 90 deg altitude", () => {
    const zen = radecNearZenith(41.13, 14.78, j2000);
    const aa = raDecToAltAz(zen.ra, zen.dec, 41.13, 14.78, j2000);
    expect(aa.altDeg).toBeCloseTo(90, 4);
  });

  it("projectAltAz matches Looking-Up orientation (N↑, E←, S↓, W→) consistently", () => {
    expect(SKY_ORIENTATION_LABEL).toContain("N↑");
    expect(SKY_ORIENTATION_LABEL).toContain("E←");
    expect(SKY_ORIENTATION_LABEL).toContain("S↓");
    expect(SKY_ORIENTATION_LABEL).toContain("W→");

    const zen = projectAltAz(90, 123, 320, 320, 250);
    expect(zen.x).toBeCloseTo(320, 6);
    expect(zen.y).toBeCloseTo(320, 6);

    const north = projectAltAz(0, 0, 320, 320, 250);
    expect(north.x).toBeCloseTo(320, 6);
    expect(north.y).toBeCloseTo(70, 6);

    const east = projectAltAz(0, 90, 320, 320, 250);
    expect(east.x).toBeCloseTo(70, 6);
    expect(east.y).toBeCloseTo(320, 6);

    const south = projectAltAz(0, 180, 320, 320, 250);
    expect(south.x).toBeCloseTo(320, 6);
    expect(south.y).toBeCloseTo(570, 6);

    const west = projectAltAz(0, 270, 320, 320, 250);
    expect(west.x).toBeCloseTo(570, 6);
    expect(west.y).toBeCloseTo(320, 6);

    const bad = projectAltAz(Number.NaN, Number.NaN, 320, 320, 250);
    expect(Number.isFinite(bad.x)).toBe(true);
    expect(Number.isFinite(bad.y)).toBe(true);
  });

  it("orbitalAltAz computes true topocentric elevation (overhead ~90°, mid-pass ~45°, far side <0°)", () => {
    const overhead = orbitalAltAz(41.9, 12.5, 41.9, 12.5, 420);
    expect(overhead).not.toBeNull();
    expect(overhead!.altDeg).toBeCloseTo(90, 3);
    expect(overhead!.aboveHorizon).toBe(true);
    expect(overhead!.slantRangeKm).toBeCloseTo(420, 1);

    // ~386 km NE of Rome at 420 km altitude -> ~45 deg elevation, ~32 deg NE azimuth
    const midPass = orbitalAltAz(41.9028, 12.4964, 44.82, 15.14, 419.6, 38);
    expect(midPass).not.toBeNull();
    expect(midPass!.aboveHorizon).toBe(true);
    expect(midPass!.altDeg).toBeGreaterThan(35);
    expect(midPass!.altDeg).toBeLessThan(55);
    expect(midPass!.azDeg).toBeGreaterThan(20);
    expect(midPass!.azDeg).toBeLessThan(50);

    // Opposite hemisphere -> honestly below horizon (never clamped to +2 deg!)
    const farSide = orbitalAltAz(41.9, 12.5, -35.0, -140.0, 420);
    expect(farSide).not.toBeNull();
    expect(farSide!.aboveHorizon).toBe(false);
    expect(farSide!.altDeg).toBeLessThan(0);

    expect(orbitalAltAz(Number.NaN, 14.78, 40, 15)).toBeNull();
  });

  it("maps NOAA Kp values to exact G0–G5 storm thresholds and calibrated 0–9 meter segments", () => {
    expect(noaaKpScale(2.3).gScale).toBe("G0");
    expect(noaaKpScale(2.3).severity).toBe("quiet");
    expect(noaaKpScale(4.3).label).toBe("Unsettled");
    expect(noaaKpScale(5.0).gScale).toBe("G1");
    expect(noaaKpScale(6.3).gScale).toBe("G2");
    expect(noaaKpScale(7.0).gScale).toBe("G3");
    expect(noaaKpScale(8.2).gScale).toBe("G4");
    expect(noaaKpScale(9.0).gScale).toBe("G5");

    // 10-step 0..9 scale: Kp 4.8 must NOT light G1 (level 5); Kp 5.6 must light 0..5 only (not G2 level 6)
    const seg48 = buildKpMeterSegments(4.8);
    expect(seg48).toHaveLength(10);
    expect(seg48[0].level).toBe(0);
    expect(seg48[0].filled).toBe(true);
    expect(seg48[4].filled).toBe(true);
    expect(seg48[5].filled).toBe(false);
    expect(seg48[5].gLabel).toBe("G1");

    const seg56 = buildKpMeterSegments(5.6);
    expect(seg56[5].filled).toBe(true);
    expect(seg56[6].filled).toBe(false);
    expect(seg56[9].gLabel).toBe("G5");
  });

  it("computes data age and staleness honestly for Unix and NOAA UTC strings", () => {
    const now = Date.UTC(2026, 11, 22, 22, 15, 0);
    const fresh = computeDataAge(Math.floor(now / 1000) - 25, now, 180);
    expect(fresh.label).toBe("25s ago");
    expect(fresh.isStale).toBe(false);

    const staleFix = computeDataAge(Math.floor(now / 1000) - 620, now, 180);
    expect(staleFix.label).toBe("10m ago");
    expect(staleFix.isStale).toBe(true);

    const noaaFresh = computeDataAge("2026-12-22 21:00:00.000", now, 4 * 3600);
    expect(noaaFresh.label).toBe("1h 15m ago");
    expect(noaaFresh.isStale).toBe(false);

    const noaaStale = computeDataAge("2026-12-22 12:00:00.000", now, 4 * 3600);
    expect(noaaStale.isStale).toBe(true);
  });

  it("placeSkyLabels avoids overlapping labels, marker dots, and protected ticks on dense near-horizon clusters", () => {
    const cx = 320;
    const cy = 320;
    const domeR = 250;
    const candidates: LabelCandidate[] = [];
    const markers: MarkerObstacle[] = [];
    // Dense 24-object near-horizon + central cluster
    for (let i = 0; i < 24; i++) {
      const alt = i < 14 ? 4 + (i % 4) * 5 : 25 + (i - 14) * 6;
      const az = (i * 15) % 360;
      const pt = projectAltAz(alt, az, cx, cy, domeR);
      const id = `obj-${i}`;
      candidates.push({ id, anchorX: pt.x, anchorY: pt.y, text: `Star-${i}`, priority: 50 - i, radius: 4 });
      markers.push({ id, x: pt.x, y: pt.y, r: 4 });
    }
    const protectedTicks = [
      { x1: cx + 2, y1: cy - domeR * (2 / 3) - 10, x2: cx + 30, y2: cy - domeR * (2 / 3) + 12 },
      { x1: cx + 2, y1: cy - domeR * (1 / 3) - 10, x2: cx + 30, y2: cy - domeR * (1 / 3) + 12 },
    ];
    const placed = placeSkyLabels(candidates, cx, cy, domeR, markers, protectedTicks);
    expect(placed.size).toBeGreaterThanOrEqual(12);

    const list = Array.from(placed.values());
    // 0 label-to-label overlaps
    for (let i = 0; i < list.length; i++) {
      for (let j = i + 1; j < list.length; j++) {
        const a = list[i];
        const b = list[j];
        const ov =
          a.boxX < b.boxX + b.boxW &&
          a.boxX + a.boxW > b.boxX &&
          a.boxY < b.boxY + b.boxH &&
          a.boxY + a.boxH > b.boxY;
        expect(ov).toBe(false);
      }
    }
    // 0 label-to-marker overlaps & strictly inside dome
    for (const lbl of list) {
      const corners = [
        [lbl.boxX, lbl.boxY],
        [lbl.boxX + lbl.boxW, lbl.boxY],
        [lbl.boxX, lbl.boxY + lbl.boxH],
        [lbl.boxX + lbl.boxW, lbl.boxY + lbl.boxH],
      ];
      for (const [px, py] of corners) {
        expect(Math.hypot(px - cx, py - cy)).toBeLessThanOrEqual(domeR);
      }
      for (const m of markers) {
        const nx = Math.max(lbl.boxX, Math.min(m.x, lbl.boxX + lbl.boxW));
        const ny = Math.max(lbl.boxY, Math.min(m.y, lbl.boxY + lbl.boxH));
        expect(Math.hypot(m.x - nx, m.y - ny)).toBeGreaterThan(m.r);
      }
    }
  });
});

describe("memory-graph-layout", () => {
  it("buildMemoryGraph ingests hits + triples and filters by kind", () => {
    const g = buildMemoryGraph(
      [
        { id: 1, kind: "person", title: "Operator", body: "Primary user" },
        { id: 2, kind: "skill", title: "cargo_clippy", body: "Lint check" },
      ],
      [
        {
          subject: "Operator",
          predicate: "operates",
          object: "BUTTERSAUCE",
          subject_kind: "person",
          object_kind: "core",
        },
      ],
      "all"
    );
    expect(g.nodes.map((n) => n.title)).toEqual(["Operator", "cargo_clippy", "BUTTERSAUCE"]);
    expect(g.edges).toHaveLength(1);
  });

  it("layoutMemoryGraph produces finite bounded non-overlapping coordinates", () => {
    const g = buildMemoryGraph(
      [
        { kind: "person", title: "Alice" },
        { kind: "fact", title: "Rust Workspace" },
        { kind: "skill", title: "Verify Truth" },
        { kind: "failure", title: "Timeout Error" },
      ],
      [
        { subject: "Alice", predicate: "owns", object: "Rust Workspace" },
        { subject: "Alice", predicate: "runs", object: "Verify Truth" },
      ],
      "all"
    );
    const laid = layoutMemoryGraph(g.nodes, g.edges, 720, 520);
    expect(laid).toHaveLength(4);
    for (const n of laid) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
      expect(n.x).toBeGreaterThan(0);
      expect(n.x).toBeLessThan(720);
      expect(n.y).toBeGreaterThan(0);
      expect(n.y).toBeLessThan(520);
    }
    for (let i = 0; i < laid.length; i++) {
      for (let j = i + 1; j < laid.length; j++) {
        const d = Math.hypot(laid[i].x - laid[j].x, laid[i].y - laid[j].y);
        expect(d).toBeGreaterThan(20);
      }
    }
  });
});
