/**
 * Pure Web Mercator projection, geodesic distance/bearing, calibrated graticule,
 * metric scale bar, tile-fallback state machine, fix-age/staleness, and deterministic
 * marker de-overlap + label collision avoidance for GeoMapPane (`U-01.3`).
 */

const DEG2RAD = Math.PI / 180;
const RAD2DEG = 180 / Math.PI;
const EARTH_RADIUS_KM = 6371.0088;
export const TILE_SIZE = 256;
export const MAX_MERCATOR_LAT = 85.05112878;
export const MIN_ZOOM = 2;
export const MAX_ZOOM = 18;

export function isValidCoord(lat: unknown, lon: unknown): boolean {
  const la = Number(lat);
  const lo = Number(lon);
  return (
    Number.isFinite(la) &&
    Number.isFinite(lo) &&
    la >= -90 &&
    la <= 90 &&
    lo >= -180 &&
    lo <= 180
  );
}

/** Guards against uninitialized Null Island (0, 0) coordinate stubs. */
export function isNullIsland(lat: number, lon: number): boolean {
  return Math.abs(lat) < 1e-6 && Math.abs(lon) < 1e-6;
}

export function isUsableFixCoord(lat: unknown, lon: unknown): boolean {
  if (!isValidCoord(lat, lon)) return false;
  return !isNullIsland(Number(lat), Number(lon));
}

export function clampLat(lat: number): number {
  if (!Number.isFinite(lat)) return 0;
  return Math.max(-MAX_MERCATOR_LAT, Math.min(MAX_MERCATOR_LAT, lat));
}

export function wrapLon(lon: number): number {
  if (!Number.isFinite(lon)) return 0;
  let l = ((lon + 180) % 360 + 360) % 360 - 180;
  if (l === -180 && lon > 0) l = 180;
  return l;
}

export function clampZoom(zoom: number): number {
  if (!Number.isFinite(zoom)) return 13;
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, zoom));
}

/** Exact hemisphere coordinate formatting (`41.9028°N, 12.4964°E`, never `-33.8°N`). */
export function formatLatLon(lat: number | null | undefined, lon: number | null | undefined, decimals = 4): string {
  if (lat === null || lat === undefined || lon === null || lon === undefined) return "—";
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return "—";
  const ns = lat >= 0 ? "N" : "S";
  const ew = lon >= 0 ? "E" : "W";
  return `${Math.abs(lat).toFixed(decimals)}°${ns}, ${Math.abs(lon).toFixed(decimals)}°${ew}`;
}

export function formatLatShort(lat: number, decimals = 2): string {
  if (!Number.isFinite(lat)) return "—";
  const ns = lat >= 0 ? "N" : "S";
  return `${Math.abs(lat).toFixed(decimals)}°${ns}`;
}

export function formatLonShort(lon: number, decimals = 2): string {
  if (!Number.isFinite(lon)) return "—";
  const ew = lon >= 0 ? "E" : "W";
  return `${Math.abs(lon).toFixed(decimals)}°${ew}`;
}

/** Spherical-Earth haversine great-circle distance in kilometers. */
export function haversineKm(lat1: number, lon1: number, lat2: number, lon2: number): number {
  if (!isValidCoord(lat1, lon1) || !isValidCoord(lat2, lon2)) return NaN;
  const dLat = (lat2 - lat1) * DEG2RAD;
  const dLon = (lon2 - lon1) * DEG2RAD;
  const a =
    Math.sin(dLat / 2) ** 2 +
    Math.cos(lat1 * DEG2RAD) * Math.cos(lat2 * DEG2RAD) * Math.sin(dLon / 2) ** 2;
  return 2 * EARTH_RADIUS_KM * Math.asin(Math.min(1, Math.sqrt(a)));
}

/** Initial forward geodesic bearing in degrees `[0, 360)` (N=0°, E=90°, S=180°, W=270°). */
export function initialBearingDeg(lat1: number, lon1: number, lat2: number, lon2: number): number {
  if (!isValidCoord(lat1, lon1) || !isValidCoord(lat2, lon2)) return NaN;
  if (Math.abs(lat1 - lat2) < 1e-9 && Math.abs(lon1 - lon2) < 1e-9) return 0;
  const phi1 = lat1 * DEG2RAD;
  const phi2 = lat2 * DEG2RAD;
  const dLon = (lon2 - lon1) * DEG2RAD;
  const y = Math.sin(dLon) * Math.cos(phi2);
  const x = Math.cos(phi1) * Math.sin(phi2) - Math.sin(phi1) * Math.cos(phi2) * Math.cos(dLon);
  return ((Math.atan2(y, x) * RAD2DEG) % 360 + 360) % 360;
}

export function formatCompassDir(deg: number | null | undefined): string {
  if (deg === null || deg === undefined || !Number.isFinite(deg)) return "—";
  const dirs = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
  const idx = Math.round((((deg % 360) + 360) % 360) / 45) % 8;
  return dirs[idx];
}

export function formatBearing(deg: number | null | undefined): string {
  if (deg === null || deg === undefined || !Number.isFinite(deg)) return "—";
  const norm = Math.round((((deg % 360) + 360) % 360)) % 360;
  return `${String(norm).padStart(3, "0")}° ${formatCompassDir(norm)}`;
}

export function formatDistance(km: number | null | undefined): string {
  if (km === null || km === undefined || !Number.isFinite(km) || km < 0) return "—";
  if (km < 1) {
    return `${Math.round(km * 1000)} m`;
  }
  if (km < 10) {
    return `${km.toFixed(2)} km`;
  }
  if (km < 100) {
    return `${km.toFixed(1)} km`;
  }
  return `${Math.round(km)} km`;
}

export function formatAccuracy(accuracyM: number | null | undefined): string {
  if (accuracyM === null || accuracyM === undefined || !Number.isFinite(accuracyM) || accuracyM < 0) {
    return "—";
  }
  if (accuracyM >= 1000) {
    return `±${(accuracyM / 1000).toFixed(1)} km`;
  }
  return `±${Math.round(accuracyM)} m`;
}

export function formatAltitude(altitudeM: number | null | undefined): string {
  if (altitudeM === null || altitudeM === undefined || !Number.isFinite(altitudeM)) return "—";
  return `${Math.round(altitudeM)} m`;
}

export interface FixAgeStatus {
  ageSecs: number | null;
  stale: boolean;
  label: string;
}

export function formatDurationCompact(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs) || secs < 0) return "—";
  const s = Math.floor(secs);
  if (s < 60) return `${s}s`;
  if (s < 3600) {
    const m = Math.floor(s / 60);
    const rem = s % 60;
    return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
  }
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return m > 0 ? `${h}h ${m}m` : `${h}h`;
}

export function computeFixAgeStatus(params: {
  ageSecs?: number | null;
  tsUnix?: number | null;
  nowUnixSec: number;
  freshSecs: number;
  kind?: string | null;
}): FixAgeStatus {
  const freshWindow = Number.isFinite(params.freshSecs) && params.freshSecs > 0 ? params.freshSecs : 180;
  let age: number | null = null;
  if (typeof params.ageSecs === "number" && Number.isFinite(params.ageSecs) && params.ageSecs >= 0) {
    age = Math.floor(params.ageSecs);
  } else if (typeof params.tsUnix === "number" && Number.isFinite(params.tsUnix) && params.tsUnix > 0) {
    age = Math.max(0, Math.floor(params.nowUnixSec - params.tsUnix));
  }
  const staleByKind = params.kind === "stale";
  const staleByAge = age !== null && age > freshWindow;
  const stale = staleByKind || staleByAge;
  return {
    ageSecs: age,
    stale,
    label: age === null ? "—" : formatDurationCompact(age),
  };
}

/** Web Mercator world pixel coordinates at given zoom level (`256 * 2^zoom` world width). */
export function latLonToWorldPx(lat: number, lon: number, zoom: number): { wx: number; wy: number } {
  const safeLat = clampLat(lat);
  const safeLon = wrapLon(lon);
  const scale = TILE_SIZE * Math.pow(2, zoom);
  const wx = ((safeLon + 180) / 360) * scale;
  const sinLat = Math.sin(safeLat * DEG2RAD);
  const wy = (0.5 - Math.log((1 + sinLat) / (1 - sinLat)) / (4 * Math.PI)) * scale;
  return { wx, wy };
}

export function worldPxToLatLon(wx: number, wy: number, zoom: number): { lat: number; lon: number } {
  const scale = TILE_SIZE * Math.pow(2, zoom);
  const lon = wrapLon((wx / scale) * 360 - 180);
  const n = Math.PI - (2 * Math.PI * wy) / scale;
  const lat = clampLat(RAD2DEG * Math.atan(0.5 * (Math.exp(n) - Math.exp(-n))));
  return { lat, lon };
}

export function latLonToScreenPx(
  lat: number,
  lon: number,
  centerLat: number,
  centerLon: number,
  zoom: number,
  width: number,
  height: number
): { x: number; y: number } {
  const p = latLonToWorldPx(lat, lon, zoom);
  const c = latLonToWorldPx(centerLat, centerLon, zoom);
  const worldSize = TILE_SIZE * Math.pow(2, zoom);
  let dx = p.wx - c.wx;
  if (dx > worldSize / 2) dx -= worldSize;
  if (dx < -worldSize / 2) dx += worldSize;
  return {
    x: width / 2 + dx,
    y: height / 2 + (p.wy - c.wy),
  };
}

export function screenPxToLatLon(
  x: number,
  y: number,
  centerLat: number,
  centerLon: number,
  zoom: number,
  width: number,
  height: number
): { lat: number; lon: number } {
  const c = latLonToWorldPx(centerLat, centerLon, zoom);
  const wx = c.wx + (x - width / 2);
  const wy = c.wy + (y - height / 2);
  return worldPxToLatLon(wx, wy, zoom);
}

/** True ground resolution in meters per CSS pixel at given latitude and zoom. */
export function metersPerPixel(lat: number, zoom: number): number {
  const safeLat = clampLat(lat);
  return (156543.03392 * Math.cos(safeLat * DEG2RAD)) / Math.pow(2, zoom);
}

export function accuracyRadiusPx(
  accuracyM: number | null | undefined,
  lat: number,
  zoom: number
): number | null {
  if (accuracyM === null || accuracyM === undefined || !Number.isFinite(accuracyM) || accuracyM <= 0) {
    return null;
  }
  const mpp = metersPerPixel(lat, zoom);
  if (!Number.isFinite(mpp) || mpp <= 0) return null;
  return accuracyM / mpp;
}

export interface ScaleBarSpec {
  meters: number;
  widthPx: number;
  label: string;
}

const NICE_DISTANCES_M = [
  5, 10, 20, 50, 100, 200, 500,
  1000, 2000, 5000, 10000, 20000, 50000,
  100000, 200000, 500000, 1000000, 2000000,
];

/** Calibrated metric scale bar snapping to clean 1-2-5 intervals. */
export function computeScaleBar(centerLat: number, zoom: number, maxWidthPx = 112): ScaleBarSpec {
  const mpp = Math.max(0.05, metersPerPixel(centerLat, zoom));
  const maxMeters = mpp * maxWidthPx;
  let chosen = NICE_DISTANCES_M[0];
  for (const d of NICE_DISTANCES_M) {
    if (d <= maxMeters) {
      chosen = d;
    } else {
      break;
    }
  }
  const widthPx = Math.max(24, Math.min(maxWidthPx, chosen / mpp));
  const label = chosen >= 1000 ? `${chosen / 1000} km` : `${chosen} m`;
  return { meters: chosen, widthPx, label };
}

export interface TileSlot {
  key: string;
  z: number;
  x: number;
  y: number;
  screenX: number;
  screenY: number;
  sizePx: number;
}

/** Enumerate visible Slippy Map tiles covering the viewport with +1 edge overscan. */
export function visibleTiles(
  centerLat: number,
  centerLon: number,
  zoom: number,
  width: number,
  height: number
): TileSlot[] {
  if (width <= 0 || height <= 0) return [];
  const z = Math.max(1, Math.min(18, Math.round(zoom)));
  const scaleFactor = Math.pow(2, zoom - z);
  const tileDisplayPx = TILE_SIZE * scaleFactor;
  const maxTile = 1 << z;

  const centerWorld = latLonToWorldPx(centerLat, centerLon, z);
  const halfW = width / 2 / scaleFactor;
  const halfH = height / 2 / scaleFactor;

  const minTx = Math.floor((centerWorld.wx - halfW) / TILE_SIZE) - 1;
  const maxTx = Math.floor((centerWorld.wx + halfW) / TILE_SIZE) + 1;
  const minTy = Math.max(0, Math.floor((centerWorld.wy - halfH) / TILE_SIZE) - 1);
  const maxTy = Math.min(maxTile - 1, Math.floor((centerWorld.wy + halfH) / TILE_SIZE) + 1);

  const out: TileSlot[] = [];
  for (let ty = minTy; ty <= maxTy; ty++) {
    for (let tx = minTx; tx <= maxTx; tx++) {
      const wrappedX = ((tx % maxTile) + maxTile) % maxTile;
      const screenX = width / 2 + (tx * TILE_SIZE - centerWorld.wx) * scaleFactor;
      const screenY = height / 2 + (ty * TILE_SIZE - centerWorld.wy) * scaleFactor;
      if (
        screenX + tileDisplayPx < -2 ||
        screenX > width + 2 ||
        screenY + tileDisplayPx < -2 ||
        screenY > height + 2
      ) {
        continue;
      }
      out.push({
        key: `${z}/${wrappedX}/${ty}`,
        z,
        x: wrappedX,
        y: ty,
        screenX,
        screenY,
        sizePx: tileDisplayPx,
      });
    }
  }
  return out;
}

export interface GraticuleLine {
  value: number;
  pos: number;
  label: string;
  showLabel: boolean;
}

export interface GraticuleGrid {
  stepDeg: number;
  parallels: GraticuleLine[];
  meridians: GraticuleLine[];
}

const GRATICULE_STEPS = [
  0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 30,
];

function stepDecimals(step: number): number {
  if (step >= 1) return 0;
  if (step >= 0.1) return 1;
  if (step >= 0.01) return 2;
  return 3;
}

/** Calibrated vector lat/lon graticule parallels and meridians for the active viewport. */
export function computeGraticule(
  centerLat: number,
  centerLon: number,
  zoom: number,
  width: number,
  height: number
): GraticuleGrid {
  if (width <= 0 || height <= 0) {
    return { stepDeg: 1, parallels: [], meridians: [] };
  }
  const nw = screenPxToLatLon(0, 0, centerLat, centerLon, zoom, width, height);
  const se = screenPxToLatLon(width, height, centerLat, centerLon, zoom, width, height);
  const latSpan = Math.max(1e-4, Math.abs(nw.lat - se.lat));
  const rawLonSpan = Math.abs(se.lon - nw.lon);
  const lonSpan = rawLonSpan > 180 ? 360 - rawLonSpan : Math.max(1e-4, rawLonSpan);

  const targetSpan = Math.max(latSpan / 4.5, lonSpan / 6.5);
  let stepDeg = GRATICULE_STEPS[GRATICULE_STEPS.length - 1];
  for (const s of GRATICULE_STEPS) {
    if (s >= targetSpan) {
      stepDeg = s;
      break;
    }
  }
  const dec = stepDecimals(stepDeg);

  const minLat = Math.max(-84, Math.min(nw.lat, se.lat));
  const maxLat = Math.min(84, Math.max(nw.lat, se.lat));
  const startLat = Math.ceil(minLat / stepDeg) * stepDeg;
  const parallels: GraticuleLine[] = [];
  for (let lat = startLat; lat <= maxLat + 1e-9; lat += stepDeg) {
    const rounded = Number(lat.toFixed(6));
    const { y } = latLonToScreenPx(rounded, centerLon, centerLat, centerLon, zoom, width, height);
    if (y >= 4 && y <= height - 4) {
      // Keep hairline across full canvas; omit tick pill when it would collide with top/bottom HUD chips
      const showLabel = y >= 34 && y <= height - 56;
      parallels.push({ value: rounded, pos: y, label: formatLatShort(rounded, dec), showLabel });
    }
  }

  const cWorld = latLonToWorldPx(centerLat, centerLon, zoom);
  const scale = TILE_SIZE * Math.pow(2, zoom);
  const westLonUnwrapped = ((cWorld.wx - width / 2) / scale) * 360 - 180;
  const eastLonUnwrapped = ((cWorld.wx + width / 2) / scale) * 360 - 180;
  const startLon = Math.ceil(westLonUnwrapped / stepDeg) * stepDeg;
  const meridians: GraticuleLine[] = [];
  for (let lon = startLon; lon <= eastLonUnwrapped + 1e-9; lon += stepDeg) {
    const wrapped = wrapLon(Number(lon.toFixed(6)));
    const wx = ((lon + 180) / 360) * scale;
    const x = width / 2 + (wx - cWorld.wx);
    if (x >= 4 && x <= width - 4) {
      // Omit top tick pill whenever it overlaps left lat ticks (<76px) or top-right North arrow (right edge <= width - 56 => center <= width - 84)
      const showLabel = x >= 76 && x <= width - 84;
      meridians.push({ value: wrapped, pos: x, label: formatLonShort(wrapped, dec), showLabel });
    }
  }

  return { stepDeg, parallels, meridians };
}

/** Fit viewport to cover a set of lat/lon points with clean margins at crisp integer zoom levels. */
export function fitBoundsView(
  points: Array<{ lat: number; lon: number }>,
  width: number,
  height: number,
  paddingPx = 76
): { centerLat: number; centerLon: number; zoom: number } | null {
  const valid = points.filter((p) => isValidCoord(p.lat, p.lon));
  if (valid.length === 0) return null;
  if (valid.length === 1) {
    return { centerLat: valid[0].lat, centerLon: valid[0].lon, zoom: 14 };
  }
  let minLat = Infinity;
  let maxLat = -Infinity;
  let minLon = Infinity;
  let maxLon = -Infinity;
  for (const p of valid) {
    minLat = Math.min(minLat, p.lat);
    maxLat = Math.max(maxLat, p.lat);
    minLon = Math.min(minLon, p.lon);
    maxLon = Math.max(maxLon, p.lon);
  }
  const centerLat = (minLat + maxLat) / 2;
  const centerLon = (minLon + maxLon) / 2;
  const usableW = Math.max(120, width - paddingPx * 2);
  const usableH = Math.max(100, height - paddingPx * 2);

  for (let z = 16; z >= MIN_ZOOM; z -= 1) {
    const nw = latLonToWorldPx(maxLat, minLon, z);
    const se = latLonToWorldPx(minLat, maxLon, z);
    const spanX = Math.abs(se.wx - nw.wx);
    const spanY = Math.abs(se.wy - nw.wy);
    if (spanX <= usableW && spanY <= usableH) {
      return { centerLat, centerLon, zoom: clampZoom(z) };
    }
  }
  return { centerLat, centerLon, zoom: MIN_ZOOM };
}

export interface TileConfigState {
  localOnly: boolean;
  tileMode: "osm" | "local_tile_server" | "local_only";
  providerLabel: string;
  attribution: string | null;
  darkTiles: boolean;
}

export interface ResolvedTileDisplay {
  activeMode: "tiles" | "graticule_local" | "graticule_offline";
  badgeLabel: string;
  attribution: string | null;
  showTiles: boolean;
  fallbackNotice: string | null;
}

/** Honest tile mode & fallback state machine (never claims tiles are active when failed or local-only). */
export function resolveTileMode(
  config: TileConfigState,
  stats: { loaded: number; failed: number; attempted: number }
): ResolvedTileDisplay {
  if (config.tileMode === "local_only") {
    return {
      activeMode: "graticule_local",
      badgeLabel: "OFFLINE GRATICULE",
      attribution: "LOCAL ONLY · No external requests",
      showTiles: false,
      fallbackNotice: null,
    };
  }
  if (stats.attempted > 0 && stats.loaded === 0 && stats.failed >= stats.attempted) {
    return {
      activeMode: "graticule_offline",
      badgeLabel: "OFFLINE GRATICULE",
      attribution: "Tiles unavailable · Calibrated grid",
      showTiles: false,
      fallbackNotice: "Basemap tiles unavailable — displaying calibrated lat/lon graticule.",
    };
  }
  return {
    activeMode: "tiles",
    badgeLabel: `TILES: ${config.providerLabel}`,
    attribution: config.attribution,
    showTiles: true,
    fallbackNotice: null,
  };
}

export interface MapMarkerInput {
  id: string;
  name: string;
  category: string;
  lat: number;
  lon: number;
  x: number;
  y: number;
  isOrigin: boolean;
  isSelected: boolean;
  distanceKm: number | null;
  rank: number;
}

export interface PlacedMapMarker extends MapMarkerInput {
  drawX: number;
  drawY: number;
  radius: number;
  tethered: boolean;
  clusterCount: number;
  clusterIds: string[];
}

export interface PlacedMapLabel {
  id: string;
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  anchorX: number;
  anchorY: number;
  tethered: boolean;
  isSelected: boolean;
  isOrigin: boolean;
}

export interface MapLayoutResult {
  markers: PlacedMapMarker[];
  labels: PlacedMapLabel[];
  clusteredCount: number;
}

function rectsOverlap(
  a: { x: number; y: number; w: number; h: number },
  b: { x: number; y: number; w: number; h: number },
  pad = 4
): boolean {
  return (
    a.x - pad < b.x + b.w &&
    a.x + a.w + pad > b.x &&
    a.y - pad < b.y + b.h &&
    a.y + a.h + pad > b.y
  );
}

function rectHitsCircle(
  r: { x: number; y: number; w: number; h: number },
  cx: number,
  cy: number,
  radius: number
): boolean {
  const nearestX = Math.max(r.x, Math.min(cx, r.x + r.w));
  const nearestY = Math.max(r.y, Math.min(cy, r.y + r.h));
  const dx = cx - nearestX;
  const dy = cy - nearestY;
  return dx * dx + dy * dy < radius * radius;
}

function truncateLabel(text: string, maxChars: number): string {
  const trimmed = text.trim();
  if (trimmed.length <= maxChars) return trimmed;
  return `${trimmed.slice(0, Math.max(1, maxChars - 1))}…`;
}

/** Proportional sans-serif glyph width estimator (matches 11px Inter/Segoe UI/DejaVu Sans). */
export function estimateSansWidthPx(text: string, fontSize = 11): number {
  let ems = 0;
  for (const ch of text) {
    if ("ilI1.,:;'|! ".includes(ch)) ems += 0.31;
    else if ("fjrt()-/".includes(ch)) ems += 0.41;
    else if ("mwMW@%".includes(ch)) ems += 0.84;
    else if (ch >= "A" && ch <= "Z") ems += 0.65;
    else ems += 0.55;
  }
  return Math.ceil(ems * fontSize);
}

/** Format raw snake_case categories into crisp title/UI labels. */
export function formatCategoryLabel(raw: string): string {
  const cleaned = raw.trim().replace(/[_-]+/g, " ").replace(/\s+/g, " ");
  return cleaned || "place";
}

/** Deduplicate noisy backend HTTP status prefixes (e.g. "HTTP 503: http 503 ..."). */
export function sanitizeFeedError(raw: string): string {
  const trimmed = raw.trim();
  const dup = trimmed.match(/^HTTP\s+(\d{3})\s*:\s*http\s+\1\b\s*(.*)$/i);
  if (dup) {
    const rest = dup[2].trim();
    return rest ? `HTTP ${dup[1]} · ${rest}` : `HTTP ${dup[1]}`;
  }
  return trimmed.replace(/^HTTP\s+(\d{3})\s*:\s*/i, "HTTP $1 · ");
}

/**
 * Deterministic marker de-overlap (clustering when dense + radial micro-spread)
 * and collision-free pill label placement (`dotOv === 0`, `lblOv === 0`, `dotLblOv === 0`).
 */
export function layoutMapMarkers(
  inputs: MapMarkerInput[],
  width: number,
  height: number,
  showLabels: boolean
): MapLayoutResult {
  if (width <= 0 || height <= 0 || inputs.length === 0) {
    return { markers: [], labels: [], clusteredCount: 0 };
  }

  // Filter to markers near or inside the viewport
  const inBounds = inputs.filter(
    (m) => m.x >= -24 && m.x <= width + 24 && m.y >= -24 && m.y <= height + 24
  );

  const origin = inBounds.find((m) => m.isOrigin) ?? null;
  const stops = inBounds.filter((m) => !m.isOrigin);

  // Cluster dense nearby stops (> 12 stops in viewport) while keeping selected stop unclustered
  const denseMode = stops.length > 12;
  const clusterRadiusPx = denseMode ? 28 : 0;
  const clusters: PlacedMapMarker[] = [];
  let clusteredCount = 0;

  if (origin) {
    clusters.push({
      ...origin,
      drawX: origin.x,
      drawY: origin.y,
      radius: 9,
      tethered: false,
      clusterCount: 1,
      clusterIds: [origin.id],
    });
  }

  const orderedStops = [...stops].sort((a, b) => {
    if (a.isSelected !== b.isSelected) return a.isSelected ? -1 : 1;
    return a.rank - b.rank;
  });

  for (const s of orderedStops) {
    if (clusterRadiusPx > 0 && !s.isSelected) {
      const existing = clusters.find(
        (c) =>
          !c.isOrigin &&
          !c.isSelected &&
          Math.hypot(c.x - s.x, c.y - s.y) < clusterRadiusPx
      );
      if (existing) {
        const n = existing.clusterCount + 1;
        existing.x = (existing.x * existing.clusterCount + s.x) / n;
        existing.y = (existing.y * existing.clusterCount + s.y) / n;
        existing.drawX = existing.x;
        existing.drawY = existing.y;
        existing.clusterCount = n;
        existing.clusterIds.push(s.id);
        existing.radius = Math.min(14, 9 + Math.floor(Math.log2(n)) * 1.5);
        clusteredCount += 1;
        continue;
      }
    }
    clusters.push({
      ...s,
      drawX: s.x,
      drawY: s.y,
      radius: s.isSelected ? 9 : 7,
      tethered: false,
      clusterCount: 1,
      clusterIds: [s.id],
    });
  }

  // Deterministic repulsion pass so zero marker dots overlap (`dotOv === 0`)
  const margin = 18;
  for (let iter = 0; iter < 18; iter++) {
    let moved = false;
    for (let i = 0; i < clusters.length; i++) {
      for (let j = i + 1; j < clusters.length; j++) {
        const a = clusters[i];
        const b = clusters[j];
        const minDist = a.radius + b.radius + 5;
        let dx = b.drawX - a.drawX;
        let dy = b.drawY - a.drawY;
        let dist = Math.hypot(dx, dy);
        if (dist < minDist) {
          if (dist < 0.01) {
            const angle = ((i * 7 + j * 13) % 12) * (Math.PI / 6);
            dx = Math.cos(angle);
            dy = Math.sin(angle);
            dist = 1;
          }
          const overlap = (minDist - dist) + 0.5;
          const ux = dx / dist;
          const uy = dy / dist;
          if (a.isOrigin) {
            b.drawX += ux * overlap;
            b.drawY += uy * overlap;
          } else if (b.isOrigin) {
            a.drawX -= ux * overlap;
            a.drawY -= uy * overlap;
          } else {
            a.drawX -= ux * overlap * 0.5;
            a.drawY -= uy * overlap * 0.5;
            b.drawX += ux * overlap * 0.5;
            b.drawY += uy * overlap * 0.5;
          }
          moved = true;
        }
      }
    }
    for (const m of clusters) {
      if (!m.isOrigin) {
        m.drawX = Math.max(margin, Math.min(width - margin, m.drawX));
        m.drawY = Math.max(margin + 14, Math.min(height - 46, m.drawY));
      }
    }
    if (!moved) break;
  }

  for (const m of clusters) {
    m.tethered = !m.isOrigin && Math.hypot(m.drawX - m.x, m.drawY - m.y) > 2.5;
  }

  if (!showLabels) {
    return { markers: clusters, labels: [], clusteredCount };
  }

  // Reserve HUD overlay boxes so labels never collide with North arrow, Scale bar, Attribution, or Dense Legend
  const reservedHud: Array<{ x: number; y: number; w: number; h: number }> = [
    { x: width - 64, y: 6, w: 58, h: 42 }, // North arrow top-right
    { x: 6, y: height - 46, w: Math.min(340, width * 0.5), h: 42 }, // Scale + Cursor bottom-left
    { x: Math.max(width * 0.5, width - 320), y: height - 42, w: 314, h: 38 }, // Tile badge + Attribution bottom-right
  ];
  if (denseMode) {
    reservedHud.push({ x: 6, y: 24, w: Math.min(460, width * 0.65), h: 38 }); // Dense category legend below top graticule band
  }

  // Prioritize: selected -> origin -> stratified categories by rank
  const labelCandidates: PlacedMapMarker[] = [];
  const selectedM = clusters.find((m) => m.isSelected);
  if (selectedM) labelCandidates.push(selectedM);
  const originM = clusters.find((m) => m.isOrigin && !m.isSelected);
  if (originM) labelCandidates.push(originM);

  const remaining = clusters.filter(
    (m) => !m.isSelected && !m.isOrigin && m.clusterCount === 1
  );
  // Stratify across categories so dense views represent every category
  const byCat = new Map<string, PlacedMapMarker[]>();
  for (const m of remaining) {
    const key = m.category || "place";
    const arr = byCat.get(key) ?? [];
    arr.push(m);
    byCat.set(key, arr);
  }
  const catLists = Array.from(byCat.values());
  let round = 0;
  let added = true;
  while (added) {
    added = false;
    for (const list of catLists) {
      if (round < list.length) {
        labelCandidates.push(list[round]);
        added = true;
      }
    }
    round++;
  }

  const maxLabels = denseMode ? 12 : 16;
  const labels: PlacedMapLabel[] = [];
  const placedRects: Array<{ x: number; y: number; w: number; h: number }> = [...reservedHud];

  const pillH = 20;
  const offsets: Array<{ dx: number; dy: number; align: "left" | "right" | "center"; tether: boolean }> = [
    { dx: 13, dy: -pillH / 2, align: "left", tether: false },
    { dx: -13, dy: -pillH / 2, align: "right", tether: false },
    { dx: 0, dy: -pillH - 12, align: "center", tether: false },
    { dx: 0, dy: 13, align: "center", tether: false },
    { dx: 16, dy: -pillH - 10, align: "left", tether: true },
    { dx: -16, dy: -pillH - 10, align: "right", tether: true },
    { dx: 16, dy: 12, align: "left", tether: true },
    { dx: -16, dy: 12, align: "right", tether: true },
    { dx: 28, dy: -pillH - 20, align: "left", tether: true },
    { dx: -28, dy: -pillH - 20, align: "right", tether: true },
    { dx: 28, dy: 22, align: "left", tether: true },
    { dx: -28, dy: 22, align: "right", tether: true },
    { dx: 42, dy: -pillH - 28, align: "left", tether: true },
    { dx: -42, dy: -pillH - 28, align: "right", tether: true },
    { dx: 42, dy: 30, align: "left", tether: true },
    { dx: -42, dy: 30, align: "right", tether: true },
    { dx: 0, dy: -pillH - 44, align: "center", tether: true },
    { dx: 0, dy: 44, align: "center", tether: true },
    { dx: 64, dy: -pillH / 2, align: "left", tether: true },
    { dx: -64, dy: -pillH / 2, align: "right", tether: true },
    { dx: -42, dy: -pillH - 28, align: "right", tether: true },
    { dx: 42, dy: 30, align: "left", tether: true },
    { dx: -42, dy: 30, align: "right", tether: true },
  ];

  const maxChars = denseMode ? 22 : width >= 1100 ? 40 : 30;
  for (const m of labelCandidates) {
    if (labels.length >= maxLabels) break;
    const text = truncateLabel(m.isOrigin ? "Observer Fix" : m.name, maxChars);
    const pillW = Math.max(52, Math.min(248, estimateSansWidthPx(text, 11) + 18));

    let chosen: PlacedMapLabel | null = null;
    for (const off of offsets) {
      let x = m.drawX + off.dx;
      if (off.align === "right") x = m.drawX + off.dx - pillW;
      else if (off.align === "center") x = m.drawX + off.dx - pillW / 2;
      const y = m.drawY + off.dy;

      // Stay cleanly inside map canvas
      if (x < 10 || y < 26 || x + pillW > width - 10 || y + pillH > height - 10) {
        continue;
      }
      const box = { x, y, w: pillW, h: pillH };

      // Check zero overlap with HUD overlays and already-placed labels
      if (placedRects.some((r) => rectsOverlap(box, r, 5))) {
        continue;
      }
      // Check generous clearance from ALL rendered marker dots (prevents tight neighbor proximity)
      if (clusters.some((dot) => rectHitsCircle(box, dot.drawX, dot.drawY, dot.radius + 9))) {
        continue;
      }
      chosen = {
        id: m.id,
        text,
        x,
        y,
        width: pillW,
        height: pillH,
        anchorX: m.drawX,
        anchorY: m.drawY,
        tethered: off.tether,
        isSelected: m.isSelected,
        isOrigin: m.isOrigin,
      };
      placedRects.push(box);
      break;
    }
    if (chosen) {
      labels.push(chosen);
    }
  }

  return { markers: clusters, labels, clusteredCount };
}

