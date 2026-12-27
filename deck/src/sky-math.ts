/**
 * Equatorial, sidereal, topocentric orbital, NOAA Kp calibration, and collision-free label
 * placement helpers for SkyHubPane (`U-01.2`). Pure functions — fully unit-tested.
 *
 * Projection convention (explicit and consistent everywhere):
 *   Equidistant zenith-centered polar projection, LOOKING UP AT THE SKY:
 *   - Zenith (`alt = 90°`) at `(cx, cy)`
 *   - Horizon (`alt = 0°`) at radius `domeRadius`
 *   - North (`az = 0°`) at TOP (`x = cx, y = cy - R`)
 *   - East (`az = 90°`) at LEFT (`x = cx - R, y = cy`)
 *   - South (`az = 180°`) at BOTTOM (`x = cx, y = cy + R`)
 *   - West (`az = 270°`) at RIGHT (`x = cx + R, y = cy`)
 */

export type RaDec = { ra: number; dec: number; target: string };

export const SKY_ORIENTATION_LABEL = "Looking up · N↑ E← S↓ W→";

const DEG2RAD = Math.PI / 180;
const RAD2DEG = 180 / Math.PI;
const EARTH_RADIUS_KM = 6371.0;

export function julianDate(d: Date): number {
  return d.getTime() / 86400000 + 2440587.5;
}

/** Greenwich Mean Sidereal Time in degrees (IAU approximate). */
export function gmstDegrees(d: Date): number {
  const jd = julianDate(d);
  const t = (jd - 2451545.0) / 36525.0;
  let gmst =
    280.46061837 +
    360.98564736629 * (jd - 2451545.0) +
    0.000387933 * t * t -
    (t * t * t) / 38710000.0;
  gmst = ((gmst % 360) + 360) % 360;
  return gmst;
}

/** Local Sidereal Time (degrees) = GMST + geographic longitude. */
export function localSiderealTime(d: Date, lonDeg: number): number {
  return (((gmstDegrees(d) + lonDeg) % 360) + 360) % 360;
}

/** Format Local Sidereal Time degrees as `HHh MMm`. */
export function formatLst(lstDeg: number): string {
  if (!Number.isFinite(lstDeg)) return "—";
  const hours = (((lstDeg % 360) + 360) % 360) / 15;
  const h = Math.floor(hours);
  const m = Math.floor((hours - h) * 60);
  return `${String(h).padStart(2, "0")}h ${String(m).padStart(2, "0")}m`;
}

/** Format latitude/longitude with exact hemisphere designator (never `-33.8°N`). */
export function formatLatLon(lat: number, lon: number, decimals = 4): string {
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return "—";
  const ns = lat >= 0 ? "N" : "S";
  const ew = lon >= 0 ? "E" : "W";
  return `${Math.abs(lat).toFixed(decimals)}°${ns}, ${Math.abs(lon).toFixed(decimals)}°${ew}`;
}

/** Convert wind/bearing degrees (0–360) to 8-point compass direction. */
export function formatCompassDir(deg: number | null | undefined): string {
  if (deg === null || deg === undefined || !Number.isFinite(deg)) return "—";
  const dirs = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
  const idx = Math.round((((deg % 360) + 360) % 360) / 45) % 8;
  return dirs[idx];
}

/** Equatorial pointing for the local zenith. RA = LST(lon); Dec ≈ lat. */
export function radecNearZenith(
  lat: number,
  lon: number,
  when: Date = new Date()
): RaDec {
  const ra = localSiderealTime(when, lon);
  const dec = lat;
  return { ra, dec, target: `${ra.toFixed(3)} ${dec.toFixed(3)}` };
}

/** ISS sub-point as equatorial coords (zenith at ISS ground track). */
export function issEquatorial(
  iss: { lat?: number; lon?: number } | null | undefined,
  when: Date = new Date()
): { ra: number; dec: number } | null {
  const lat = Number(iss?.lat);
  const lon = Number(iss?.lon);
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null;
  return { ra: localSiderealTime(when, lon), dec: lat };
}

export interface AltAz {
  altDeg: number;
  azDeg: number;
}

export interface OrbitalLookAngles extends AltAz {
  aboveHorizon: boolean;
  slantRangeKm: number;
}

/** Convert J2000 RA/Dec (deg) to local Horizon Altitude/Azimuth (deg, N=0 E=90). */
export function raDecToAltAz(
  raDeg: number,
  decDeg: number,
  latDeg: number,
  lonDeg: number,
  when: Date = new Date()
): AltAz {
  const lst = localSiderealTime(when, lonDeg);
  const ha = (lst - raDeg) * DEG2RAD;
  const dec = decDeg * DEG2RAD;
  const lat = latDeg * DEG2RAD;

  const sinAlt = Math.sin(dec) * Math.sin(lat) + Math.cos(dec) * Math.cos(lat) * Math.cos(ha);
  const clampedSin = Math.max(-1, Math.min(1, sinAlt));
  const alt = Math.asin(clampedSin);
  const cosAlt = Math.cos(alt);
  if (Math.abs(cosAlt) < 1e-9) {
    return { altDeg: alt * RAD2DEG, azDeg: 0 };
  }
  const cosAz = (Math.sin(dec) - Math.sin(alt) * Math.sin(lat)) / (cosAlt * Math.cos(lat));
  const sinAz = (-Math.cos(dec) * Math.sin(ha)) / cosAlt;
  const az = ((Math.atan2(sinAz, Math.max(-1, Math.min(1, cosAz))) * RAD2DEG) % 360 + 360) % 360;
  return { altDeg: alt * RAD2DEG, azDeg: az };
}

export interface SkyPoint {
  x: number;
  y: number;
}

/**
 * Equidistant zenith-centered polar projection (looking up at the sky:
 * N=0° top, E=90° left, S=180° bottom, W=270° right).
 */
export function projectAltAz(
  altDeg: number,
  azDeg: number,
  cx: number,
  cy: number,
  radius: number
): SkyPoint {
  const safeAlt = Number.isFinite(altDeg) ? Math.max(-5, Math.min(90, altDeg)) : 0;
  const safeAz = Number.isFinite(azDeg) ? azDeg : 0;
  const safeRadius = Number.isFinite(radius) && radius > 0 ? radius : 1;
  const zdRad = ((90 - safeAlt) / 90) * safeRadius;
  const azRad = safeAz * DEG2RAD;
  return {
    x: cx - Math.sin(azRad) * zdRad,
    y: cy - Math.cos(azRad) * zdRad,
  };
}

/**
 * True topocentric look angles (elevation, azimuth, slant range) from an Earth observer
 * to an orbital vehicle (e.g. ISS) using spherical-Earth ECEF -> ENU geometry.
 * Returns honest negative `altDeg` and `aboveHorizon: false` when below the geometric horizon.
 */
export function orbitalAltAz(
  obsLatDeg: number,
  obsLonDeg: number,
  targetLatDeg: number,
  targetLonDeg: number,
  satAltKm = 420.0,
  obsElevM = 0.0
): OrbitalLookAngles | null {
  if (
    !Number.isFinite(obsLatDeg) ||
    !Number.isFinite(obsLonDeg) ||
    !Number.isFinite(targetLatDeg) ||
    !Number.isFinite(targetLonDeg)
  ) {
    return null;
  }
  const safeSatAlt = Number.isFinite(satAltKm) && satAltKm > 10 ? satAltKm : 420.0;
  const safeObsElevKm = Number.isFinite(obsElevM) ? obsElevM / 1000.0 : 0.0;

  const lat1 = obsLatDeg * DEG2RAD;
  const lon1 = obsLonDeg * DEG2RAD;
  const lat2 = targetLatDeg * DEG2RAD;
  const lon2 = targetLonDeg * DEG2RAD;

  const rObs = EARTH_RADIUS_KM + safeObsElevKm;
  const rSat = EARTH_RADIUS_KM + safeSatAlt;

  const ox = rObs * Math.cos(lat1) * Math.cos(lon1);
  const oy = rObs * Math.cos(lat1) * Math.sin(lon1);
  const oz = rObs * Math.sin(lat1);

  const sx = rSat * Math.cos(lat2) * Math.cos(lon2);
  const sy = rSat * Math.cos(lat2) * Math.sin(lon2);
  const sz = rSat * Math.sin(lat2);

  const dx = sx - ox;
  const dy = sy - oy;
  const dz = sz - oz;
  const slantRangeKm = Math.hypot(dx, dy, dz);
  if (slantRangeKm < 1e-6) {
    return { altDeg: 90, azDeg: 0, aboveHorizon: true, slantRangeKm: 0 };
  }

  // Local ENU unit basis at observer
  const east = -Math.sin(lon1) * dx + Math.cos(lon1) * dy;
  const north =
    -Math.sin(lat1) * Math.cos(lon1) * dx -
    Math.sin(lat1) * Math.sin(lon1) * dy +
    Math.cos(lat1) * dz;
  const up =
    Math.cos(lat1) * Math.cos(lon1) * dx +
    Math.cos(lat1) * Math.sin(lon1) * dy +
    Math.sin(lat1) * dz;

  const altDeg = Math.asin(Math.max(-1, Math.min(1, up / slantRangeKm))) * RAD2DEG;
  const azDeg =
    Math.hypot(east, north) < 1e-6
      ? 0
      : (((Math.atan2(east, north) * RAD2DEG) % 360) + 360) % 360;

  return {
    altDeg,
    azDeg,
    aboveHorizon: altDeg >= 0,
    slantRangeKm,
  };
}

export interface NoaaKpScale {
  gScale: "G0" | "G1" | "G2" | "G3" | "G4" | "G5";
  label: string;
  severity: "quiet" | "unsettled" | "storm" | "severe";
  color: string;
}

/** Calibrated NOAA SWPC Geomagnetic Storm Scale (G0 through G5). */
export function noaaKpScale(kpIndex: number): NoaaKpScale {
  const k = Number.isFinite(kpIndex) ? Math.max(0, Math.min(9, kpIndex)) : 0;
  if (k >= 9) return { gScale: "G5", label: "Extreme Storm", severity: "severe", color: "#dc2626" };
  if (k >= 8) return { gScale: "G4", label: "Severe Storm", severity: "severe", color: "#ef4444" };
  if (k >= 7) return { gScale: "G3", label: "Strong Storm", severity: "storm", color: "#f97316" };
  if (k >= 6) return { gScale: "G2", label: "Moderate Storm", severity: "storm", color: "#fb923c" };
  if (k >= 5) return { gScale: "G1", label: "Minor Storm", severity: "storm", color: "#f59e0b" };
  if (k >= 4) return { gScale: "G0", label: "Unsettled", severity: "unsettled", color: "#eab308" };
  return { gScale: "G0", label: "Quiet", severity: "quiet", color: "#10b981" };
}

export interface KpMeterSegment {
  level: number;
  gLabel: string;
  filled: boolean;
  color: string;
}

/**
 * Calibrated 10-step NOAA Kp meter (`0` through `9`).
 * Storm segments `5 (G1)`..`9 (G5)` light strictly when `kpIndex >= level`
 * so e.g. Kp 4.5 never falsely illuminates G1, and Kp 5.5 never illuminates G2.
 */
export function buildKpMeterSegments(kpIndex: number): KpMeterSegment[] {
  const k = Number.isFinite(kpIndex) ? Math.max(0, Math.min(9, kpIndex)) : 0;
  return Array.from({ length: 10 }, (_, level) => {
    const filled = level === 0 ? true : k >= level;
    const color =
      level >= 9
        ? "#dc2626"
        : level >= 8
          ? "#ef4444"
          : level >= 7
            ? "#f97316"
            : level >= 6
              ? "#fb923c"
              : level >= 5
                ? "#f59e0b"
                : level >= 4
                  ? "#eab308"
                  : "#10b981";
    return {
      level,
      gLabel: level >= 5 ? `G${level - 4}` : "",
      filled,
      color,
    };
  });
}

export interface DataAgeInfo {
  ageSecs: number | null;
  label: string;
  isStale: boolean;
}

/** Compute human-readable age and staleness flag from Unix seconds or ISO/NOAA timestamp string. */
export function computeDataAge(
  ts: number | string | null | undefined,
  nowMs: number = Date.now(),
  staleThresholdSecs = 300
): DataAgeInfo {
  if (ts === null || ts === undefined || ts === "") {
    return { ageSecs: null, label: "—", isStale: false };
  }
  let epochMs: number | null = null;
  if (typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
    epochMs = ts > 1e12 ? ts : ts * 1000;
  } else if (typeof ts === "string") {
    const trimmed = ts.trim();
    if (/^\d+$/.test(trimmed)) {
      const n = Number(trimmed);
      epochMs = n > 1e12 ? n : n * 1000;
    } else {
      // NOAA SWPC uses "YYYY-MM-DD HH:MM:SS.000" (UTC without Z)
      const normalized = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(trimmed)
        ? `${trimmed.replace(" ", "T")}Z`
        : trimmed;
      const parsed = Date.parse(normalized);
      if (Number.isFinite(parsed)) {
        epochMs = parsed;
      }
    }
  }
  if (epochMs === null) {
    return { ageSecs: null, label: "—", isStale: false };
  }
  const ageSecs = Math.max(0, Math.floor((nowMs - epochMs) / 1000));
  const isStale = ageSecs > staleThresholdSecs;
  let label: string;
  if (ageSecs < 60) {
    label = `${ageSecs}s ago`;
  } else if (ageSecs < 3600) {
    label = `${Math.floor(ageSecs / 60)}m ago`;
  } else if (ageSecs < 86400) {
    const h = Math.floor(ageSecs / 3600);
    const m = Math.floor((ageSecs % 3600) / 60);
    label = m > 0 ? `${h}h ${m}m ago` : `${h}h ago`;
  } else {
    label = `${Math.floor(ageSecs / 86400)}d ago`;
  }
  return { ageSecs, label, isStale };
}

export interface LabelCandidate {
  id: string;
  anchorX: number;
  anchorY: number;
  text: string;
  priority: number;
  radius?: number;
}

export interface ProtectedObstacle {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

export interface MarkerObstacle {
  id: string;
  x: number;
  y: number;
  r: number;
}

export interface PlacedLabel {
  id: string;
  x: number;
  y: number;
  boxX: number;
  boxY: number;
  boxW: number;
  boxH: number;
  textAnchor: "start" | "end";
}

/**
 * Greedy collision-free label placement bounded strictly inside the sky dome circle.
 * Avoids overlapping other labels, any plotted object markers, AND protected radial tick boxes.
 */
export function placeSkyLabels(
  candidates: LabelCandidate[],
  cx: number,
  cy: number,
  domeRadius: number,
  markers: MarkerObstacle[] = [],
  protectedBoxes: ProtectedObstacle[] = []
): Map<string, PlacedLabel> {
  const sorted = [...candidates].sort((a, b) => b.priority - a.priority || a.text.localeCompare(b.text));
  const occupied: Array<{ x1: number; y1: number; x2: number; y2: number }> = [
    ...protectedBoxes,
  ];
  const placed = new Map<string, PlacedLabel>();
  const charW = 6.35;
  const boxH = 14;
  const padX = 5;

  const offsets: Array<{ dx: number; dy: number; anchor: "start" | "end" }> = [
    { dx: 11, dy: 3.5, anchor: "start" },
    { dx: -11, dy: 3.5, anchor: "end" },
    { dx: 10, dy: -10, anchor: "start" },
    { dx: -10, dy: -10, anchor: "end" },
    { dx: 10, dy: 15, anchor: "start" },
    { dx: -10, dy: 15, anchor: "end" },
    { dx: 16, dy: -4, anchor: "start" },
    { dx: -16, dy: -4, anchor: "end" },
  ];

  for (const c of sorted) {
    const textW = Math.max(20, c.text.length * charW);
    const boxW = textW + padX * 2;
    const anchorR = c.radius ?? 4;
    for (const off of offsets) {
      const signX = off.dx >= 0 ? 1 : -1;
      const lx = c.anchorX + off.dx + signX * Math.max(0, anchorR - 3);
      const ly = c.anchorY + off.dy;
      const boxX = off.anchor === "start" ? lx - padX : lx - textW - padX;
      const boxY = ly - boxH + 3;
      const x1 = boxX;
      const x2 = boxX + boxW;
      const y1 = boxY;
      const y2 = boxY + boxH;

      // Keep all four box corners strictly inside the horizon ring with margin
      const maxR = domeRadius - 6;
      const corners = [
        [x1, y1],
        [x2, y1],
        [x1, y2],
        [x2, y2],
      ];
      if (corners.some(([px, py]) => Math.hypot(px - cx, py - cy) > maxR)) {
        continue;
      }

      // Avoid any already-placed label or protected tick label
      const hitsBox = occupied.some(
        (b) => !(x2 + 4 < b.x1 || x1 - 4 > b.x2 || y2 + 3 < b.y1 || y1 - 3 > b.y2)
      );
      if (hitsBox) continue;

      // Avoid covering ANY plotted star/DSO/ISS marker dot
      const hitsMarker = markers.some((m) => {
        const nearestX = Math.max(x1, Math.min(m.x, x2));
        const nearestY = Math.max(y1, Math.min(m.y, y2));
        const clearance = m.id === c.id ? m.r + 1.5 : m.r + 4;
        return Math.hypot(m.x - nearestX, m.y - nearestY) < clearance;
      });
      if (hitsMarker) continue;

      occupied.push({ x1, y1, x2, y2 });
      placed.set(c.id, {
        id: c.id,
        x: lx,
        y: ly,
        boxX,
        boxY,
        boxW,
        boxH,
        textAnchor: off.anchor,
      });
      break;
    }
  }
  return placed;
}
