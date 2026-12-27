import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Check,
  Cloud,
  Compass,
  Copy,
  Eye,
  List,
  Minus,
  Orbit,
  Plus,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Sun,
  Tag,
  Wind,
  X,
  Zap,
} from "lucide-react";
import { PaneShell } from "../components/PaneShell";
import {
  BRIGHT_STARS,
  CONSTELLATION_LINES,
  DEEP_SKY_OBJECTS,
  bvToRgb,
  type DsoEntry,
  type StarEntry,
} from "../data/starCatalog";
import {
  SKY_ORIENTATION_LABEL,
  buildKpMeterSegments,
  computeDataAge,
  formatCompassDir,
  formatLatLon,
  formatLst,
  localSiderealTime,
  noaaKpScale,
  orbitalAltAz,
  placeSkyLabels,
  projectAltAz,
  raDecToAltAz,
  type LabelCandidate,
  type MarkerObstacle,
  type OrbitalLookAngles,
  type ProtectedObstacle,
} from "../sky-math";

interface SkyWeather {
  ok?: boolean;
  source?: string;
  timezone?: string;
  observed_time?: string;
  temperature_c?: number;
  apparent_temperature_c?: number;
  humidity_pct?: number;
  cloud_cover_pct?: number;
  precipitation_mm?: number;
  wind_kmh?: number;
  wind_direction_deg?: number;
  surface_pressure_hpa?: number;
  is_day?: boolean;
  weather_code?: number;
  condition?: string;
  sunrise?: string;
  sunset?: string;
  error?: string;
}

interface SkyKp {
  ok?: boolean;
  source?: string;
  kp_index?: number;
  time_tag?: string;
  status?: string;
  error?: string;
}

interface SkyIss {
  ok?: boolean;
  source?: string;
  lat?: number;
  lon?: number;
  ra?: number;
  dec?: number;
  altitude_km?: number;
  velocity_kmh?: number;
  visibility?: string;
  distance_km?: number;
  verdict?: string;
  error?: string;
}

interface SkyTelemetry {
  ok?: boolean;
  gps_status?: string;
  conclusion?: string;
  fetched_unix?: number;
  kp?: SkyKp;
  weather?: SkyWeather;
  iss?: SkyIss;
}

interface OriginFix {
  lat: number;
  lon: number;
  kind: "live" | "stale" | "none";
  ageSecs: number | null;
  accuracyM: number | null;
  altitudeM: number | null;
  source: string | null;
  tsUnix: number | null;
  freshSecs: number;
  speak?: string;
}

type SkyObjectKind = "star" | "nebula" | "galaxy" | "cluster" | "orbital";

interface SkyObjectItem {
  id: string;
  name: string;
  kind: SkyObjectKind;
  altDeg: number;
  azDeg: number;
  aboveHorizon: boolean;
  mag: number | null;
  raDeg: number | null;
  decDeg: number | null;
  constellation: string | null;
  subtitle: string;
  x: number;
  y: number;
  color: string;
  radius: number;
  star?: StarEntry;
  dso?: DsoEntry;
  issMeta?: {
    altitudeKm: number | null;
    velocityKmh: number | null;
    visibility: string | null;
    distanceKm: number | null;
    slantRangeKm: number | null;
    lat: number;
    lon: number;
    verdict: string;
  };
}

type SortCol = "kind" | "name" | "altDeg" | "azDeg" | "mag";
type SortDir = "asc" | "desc";

const VIEWBOX_SIZE = 660;
const DOME_CX = VIEWBOX_SIZE / 2;
const DOME_CY = VIEWBOX_SIZE / 2;
const DOME_R = 252;

async function copyNativeText(text: string): Promise<boolean> {
  try {
    await invoke("hud_clipboard_text", { text });
    return true;
  } catch {
    // Fallback to browser clipboard if native IPC unavailable
  }
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Handled by caller
  }
  return false;
}

function fmtNum(v: number | null | undefined, digits = 1, suffix = ""): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  return `${v.toFixed(digits)}${suffix}`;
}

function fmtTimeShort(iso: string | undefined): string {
  if (!iso) return "—";
  const m = iso.match(/(\d{2}:\d{2})/);
  return m ? m[1] : iso;
}

function formatUtcClock(d: Date): string {
  const hh = String(d.getUTCHours()).padStart(2, "0");
  const mm = String(d.getUTCMinutes()).padStart(2, "0");
  return `${hh}:${mm} UTC`;
}

export function SkyHubPane() {
  const [sky, setSky] = useState<SkyTelemetry | null>(null);
  const [origin, setOrigin] = useState<OriginFix>({
    lat: 0,
    lon: 0,
    kind: "none",
    ageSecs: null,
    accuracyM: null,
    altitudeM: null,
    source: null,
    tsUnix: null,
    freshSecs: 180,
  });
  const [viewMode, setViewMode] = useState<"chart" | "objects">("chart");
  const [showGrid, setShowGrid] = useState(true);
  const [showLines, setShowLines] = useState(true);
  const [showDso, setShowDso] = useState(true);
  const [showOrbital, setShowOrbital] = useState(true);
  const [showLabels, setShowLabels] = useState(true);
  const [nightOps, setNightOps] = useState(false);

  const [zoom, setZoom] = useState(1.0);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [sortCol, setSortCol] = useState<SortCol>("altDeg");
  const [sortDir, setSortDir] = useState<SortDir>("desc");

  const [loading, setLoading] = useState(false);
  const [hasLoadedOnce, setHasLoadedOnce] = useState(false);
  const [stateErr, setStateErr] = useState<string | null>(null);
  const [locErr, setLocErr] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [nowTick, setNowTick] = useState(() => Date.now());
  const [dragStart, setDragStart] = useState<{
    sx: number;
    sy: number;
    px: number;
    py: number;
  } | null>(null);

  const refreshTelemetry = useCallback(async () => {
    setLoading(true);
    try {
      const [stateResult, locResult] = await Promise.allSettled([
        invoke<any>("buttersauce_state"),
        invoke<any>("hive_location"),
      ]);

      if (stateResult.status === "fulfilled" && stateResult.value) {
        setStateErr(null);
        if (stateResult.value.sky) {
          setSky(stateResult.value.sky as SkyTelemetry);
        } else {
          setSky({});
        }
      } else {
        setStateErr(
          stateResult.status === "rejected"
            ? String(stateResult.reason)
            : "empty state response"
        );
      }

      if (locResult.status === "fulfilled" && locResult.value) {
        setLocErr(null);
        const locRes = locResult.value;
        const freshSecs =
          typeof locRes.fresh_secs === "number" && locRes.fresh_secs > 0
            ? locRes.fresh_secs
            : 180;
        const fixObj = locRes.fix || locRes.last_known || null;
        const origObj = locRes.origin || null;

        if (locRes.has_live && origObj?.lat != null && origObj?.lon != null) {
          setOrigin({
            lat: Number(origObj.lat),
            lon: Number(origObj.lon),
            kind: "live",
            ageSecs: typeof origObj.age_secs === "number" ? origObj.age_secs : null,
            accuracyM:
              typeof origObj.accuracy_m === "number"
                ? origObj.accuracy_m
                : typeof fixObj?.accuracy_m === "number"
                  ? fixObj.accuracy_m
                  : null,
            altitudeM: typeof fixObj?.altitude_m === "number" ? fixObj.altitude_m : null,
            source: origObj.source ?? fixObj?.source ?? null,
            tsUnix: typeof fixObj?.ts_unix === "number" ? fixObj.ts_unix : null,
            freshSecs,
            speak: origObj.speak ?? locRes.speak,
          });
        } else if (
          (origObj?.lat != null && origObj?.lon != null) ||
          (fixObj?.lat != null && fixObj?.lon != null)
        ) {
          const lat = Number(origObj?.lat ?? fixObj?.lat);
          const lon = Number(origObj?.lon ?? fixObj?.lon);
          setOrigin({
            lat,
            lon,
            kind: "stale",
            ageSecs: typeof origObj?.age_secs === "number" ? origObj.age_secs : null,
            accuracyM:
              typeof origObj?.accuracy_m === "number"
                ? origObj.accuracy_m
                : typeof fixObj?.accuracy_m === "number"
                  ? fixObj.accuracy_m
                  : null,
            altitudeM: typeof fixObj?.altitude_m === "number" ? fixObj.altitude_m : null,
            source: origObj?.source ?? fixObj?.source ?? null,
            tsUnix: typeof fixObj?.ts_unix === "number" ? fixObj.ts_unix : null,
            freshSecs,
            speak: origObj?.speak ?? locRes.speak,
          });
        } else {
          setOrigin({
            lat: 0,
            lon: 0,
            kind: "none",
            ageSecs: null,
            accuracyM: null,
            altitudeM: null,
            source: null,
            tsUnix: null,
            freshSecs,
            speak: locRes.speak,
          });
        }
      } else {
        setLocErr(
          locResult.status === "rejected"
            ? String(locResult.reason)
            : "empty location response"
        );
      }
      setNowTick(Date.now());
    } finally {
      setHasLoadedOnce(true);
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refreshTelemetry();
    const timer = setInterval(() => void refreshTelemetry(), 15000);
    return () => clearInterval(timer);
  }, [refreshTelemetry]);

  // Esc dismisses selected object inspector
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSelectedId(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const isFullOffline = Boolean(stateErr && locErr);
  const w = sky?.weather || {};
  const kp = sky?.kp || {};
  const iss = sky?.iss || {};
  const hasObserverFix = origin.kind === "live" || origin.kind === "stale";

  const feedFailures = useMemo(() => {
    const list: string[] = [];
    if (stateErr && !isFullOffline) list.push(`state IPC: ${stateErr}`);
    if (locErr && !isFullOffline) list.push(`location IPC: ${locErr}`);
    if (!stateErr && sky) {
      if (w.ok === false && w.error && origin.kind !== "none") {
        list.push(`Open-Meteo: ${w.error}`);
      }
      if (kp.ok === false && kp.error) {
        list.push(`NOAA Kp: ${kp.error}`);
      }
      if (iss.ok === false && iss.error) {
        list.push(`ISS: ${iss.error}`);
      }
    }
    return list;
  }, [stateErr, locErr, isFullOffline, sky, w.ok, w.error, kp.ok, kp.error, iss.ok, iss.error, origin.kind]);

  const nowDate = useMemo(() => new Date(nowTick), [nowTick]);

  // Data age / staleness checks (never invented — strictly derived from real timestamps)
  const gnssAge = useMemo(() => {
    if (!hasObserverFix) return { ageSecs: null, label: "—", isStale: false };
    if (origin.tsUnix !== null) {
      const info = computeDataAge(origin.tsUnix, nowTick, origin.freshSecs);
      return {
        ...info,
        isStale: origin.kind === "stale" || info.isStale,
      };
    }
    if (origin.ageSecs !== null) {
      const fakeTs = Math.floor(nowTick / 1000) - origin.ageSecs;
      const info = computeDataAge(fakeTs, nowTick, origin.freshSecs);
      return {
        ...info,
        isStale: origin.kind === "stale" || info.isStale,
      };
    }
    return { ageSecs: null, label: origin.kind === "stale" ? "stale" : "live", isStale: origin.kind === "stale" };
  }, [hasObserverFix, origin.tsUnix, origin.ageSecs, origin.freshSecs, origin.kind, nowTick]);

  const kpAge = useMemo(
    () => computeDataAge(kp.time_tag ?? null, nowTick, 4 * 3600),
    [kp.time_tag, nowTick]
  );

  const skyFetchAge = useMemo(
    () => computeDataAge(sky?.fetched_unix ?? null, nowTick, 300),
    [sky?.fetched_unix, nowTick]
  );

  // Compute ISS topocentric look angles if observer fix + ISS fix exist
  const issLook: OrbitalLookAngles | null = useMemo(() => {
    if (!hasObserverFix || !iss.ok || iss.lat == null || iss.lon == null) return null;
    return orbitalAltAz(
      origin.lat,
      origin.lon,
      Number(iss.lat),
      Number(iss.lon),
      iss.altitude_km ?? 420,
      origin.altitudeM ?? 0
    );
  }, [hasObserverFix, origin.lat, origin.lon, origin.altitudeM, iss.ok, iss.lat, iss.lon, iss.altitude_km]);

  // Build real sky plot ONLY when observer GNSS fix exists (never fake 0,0 coordinates!)
  const skyPlot = useMemo(() => {
    if (isFullOffline || !hasObserverFix) return null;

    const starPos = new Map<string, SkyObjectItem>();
    const visibleStars: SkyObjectItem[] = [];
    const allObjects: SkyObjectItem[] = [];

    for (const s of BRIGHT_STARS) {
      const aa = raDecToAltAz(s.ra, s.dec, origin.lat, origin.lon, nowDate);
      const p = projectAltAz(aa.altDeg, aa.azDeg, DOME_CX, DOME_CY, DOME_R);
      const r = Math.max(1.7, 4.1 - s.mag * 0.72);
      const item: SkyObjectItem = {
        id: `star:${s.name}`,
        name: s.name,
        kind: "star",
        altDeg: aa.altDeg,
        azDeg: aa.azDeg,
        aboveHorizon: aa.altDeg >= 0,
        mag: s.mag,
        raDeg: s.ra,
        decDeg: s.dec,
        constellation: s.constellation,
        subtitle: `Mag ${s.mag.toFixed(2)} · ${s.constellation}`,
        x: p.x,
        y: p.y,
        color: nightOps ? "#fca5a5" : bvToRgb(s.bv),
        radius: r,
        star: s,
      };
      starPos.set(s.name, item);
      if (aa.altDeg >= 0) {
        visibleStars.push(item);
        allObjects.push(item);
      }
    }

    const lines: Array<{ key: string; x1: number; y1: number; x2: number; y2: number }> = [];
    if (showLines) {
      for (const c of CONSTELLATION_LINES) {
        for (const [aName, bName] of c.edges) {
          const pa = starPos.get(aName);
          const pb = starPos.get(bName);
          if (!pa || !pb) continue;
          if (pa.altDeg < 0 && pb.altDeg < 0) continue;
          lines.push({
            key: `${c.name}:${aName}-${bName}`,
            x1: pa.x,
            y1: pa.y,
            x2: pb.x,
            y2: pb.y,
          });
        }
      }
    }

    const visibleDsos: SkyObjectItem[] = [];
    for (const dso of DEEP_SKY_OBJECTS) {
      const aa = raDecToAltAz(dso.ra, dso.dec, origin.lat, origin.lon, nowDate);
      if (aa.altDeg < 0) continue;
      const p = projectAltAz(aa.altDeg, aa.azDeg, DOME_CX, DOME_CY, DOME_R);
      const item: SkyObjectItem = {
        id: `dso:${dso.id}`,
        name: `${dso.id} ${dso.name}`,
        kind: dso.kind,
        altDeg: aa.altDeg,
        azDeg: aa.azDeg,
        aboveHorizon: true,
        mag: dso.mag,
        raDeg: dso.ra,
        decDeg: dso.dec,
        constellation: null,
        subtitle: `${dso.kind} · Mag ${dso.mag.toFixed(1)}`,
        x: p.x,
        y: p.y,
        color: nightOps ? "#fb923c" : "#a78bfa",
        radius: 6,
        dso,
      };
      visibleDsos.push(item);
      if (showDso) allObjects.push(item);
    }

    let issItem: SkyObjectItem | null = null;
    if (iss.ok && iss.lat != null && iss.lon != null && issLook) {
      // Plot strictly inside dome if above horizon; otherwise anchor bearing tick on horizon rim
      const plotAlt = issLook.aboveHorizon ? issLook.altDeg : 0;
      const p = projectAltAz(plotAlt, issLook.azDeg, DOME_CX, DOME_CY, DOME_R);
      issItem = {
        id: "orbital:ISS",
        name: "ISS (ZARYA)",
        kind: "orbital",
        altDeg: issLook.altDeg,
        azDeg: issLook.azDeg,
        aboveHorizon: issLook.aboveHorizon,
        mag: null,
        raDeg: typeof iss.ra === "number" ? iss.ra : null,
        decDeg: typeof iss.dec === "number" ? iss.dec : null,
        constellation: null,
        subtitle: issLook.aboveHorizon
          ? `LEO ${fmtNum(iss.altitude_km, 1, " km")} · ${iss.visibility || "live"}`
          : `Below horizon · ${fmtNum(iss.distance_km, 0, " km")}`,
        x: p.x,
        y: p.y,
        color: issLook.aboveHorizon
          ? nightOps
            ? "#fda4af"
            : "#34d399"
          : "#94a3b8",
        radius: 8,
        issMeta: {
          altitudeKm: typeof iss.altitude_km === "number" ? iss.altitude_km : null,
          velocityKmh: typeof iss.velocity_kmh === "number" ? iss.velocity_kmh : null,
          visibility: iss.visibility ?? null,
          distanceKm: typeof iss.distance_km === "number" ? iss.distance_km : null,
          slantRangeKm: issLook.slantRangeKm,
          lat: Number(iss.lat),
          lon: Number(iss.lon),
          verdict: iss.verdict || "Live single orbital fix",
        },
      };
      if (showOrbital) allObjects.push(issItem);
    }

    // Build obstacle list (all plotted markers + altitude ring tick labels + zenith crosshair)
    const markers: MarkerObstacle[] = [];
    for (const s of visibleStars) {
      markers.push({ id: s.id, x: s.x, y: s.y, r: Math.max(3, s.radius + 1) });
    }
    if (showDso) {
      for (const d of visibleDsos) {
        markers.push({ id: d.id, x: d.x, y: d.y, r: 7 });
      }
    }
    if (showOrbital && issItem && issItem.aboveHorizon) {
      markers.push({ id: issItem.id, x: issItem.x, y: issItem.y, r: 10 });
    }

    // Protect radial altitude tick boxes (along 330° / NNW radial or N vertical) + zenith center
    const protectedBoxes: ProtectedObstacle[] = [
      { x1: DOME_CX - 14, y1: DOME_CY - 14, x2: DOME_CX + 14, y2: DOME_CY + 14 },
    ];
    if (showGrid) {
      for (const altRing of [30, 60]) {
        const r = ((90 - altRing) / 90) * DOME_R;
        const tx = DOME_CX + 6;
        const ty = DOME_CY - r;
        protectedBoxes.push({ x1: tx - 4, y1: ty - 8, x2: tx + 32, y2: ty + 14 });
      }
    }

    const candidates: LabelCandidate[] = [];
    if (showLabels) {
      if (showOrbital && issItem && issItem.aboveHorizon) {
        candidates.push({
          id: issItem.id,
          anchorX: issItem.x,
          anchorY: issItem.y,
          text: "ISS",
          priority: 100,
          radius: 9,
        });
      }
      for (const s of visibleStars) {
        if (
          s.star &&
          (s.star.mag < 1.35 ||
            s.star.name === "Polaris" ||
            selectedId === s.id)
        ) {
          candidates.push({
            id: s.id,
            anchorX: s.x,
            anchorY: s.y,
            text: s.star.name,
            priority: selectedId === s.id ? 95 : 50 - s.star.mag * 10,
            radius: s.radius,
          });
        }
      }
      if (showDso) {
        for (const d of visibleDsos) {
          candidates.push({
            id: d.id,
            anchorX: d.x,
            anchorY: d.y,
            text: d.dso!.id,
            priority: selectedId === d.id ? 92 : 28,
            radius: 7,
          });
        }
      }
    }

    const labels = placeSkyLabels(
      candidates,
      DOME_CX,
      DOME_CY,
      DOME_R,
      markers,
      protectedBoxes
    );

    return { visibleStars, lines, visibleDsos, issItem, allObjects, labels };
  }, [
    isFullOffline,
    hasObserverFix,
    origin.lat,
    origin.lon,
    nowDate,
    showLines,
    showDso,
    showOrbital,
    showLabels,
    showGrid,
    nightOps,
    iss,
    issLook,
    selectedId,
  ]);

  // Allow inspecting ISS even in Awaiting GNSS mode (where skyPlot is null)
  const issStandaloneItem: SkyObjectItem | null = useMemo(() => {
    if (skyPlot?.issItem) return skyPlot.issItem;
    if (isFullOffline || !iss.ok || iss.lat == null || iss.lon == null) return null;
    return {
      id: "orbital:ISS",
      name: "ISS (ZARYA)",
      kind: "orbital",
      altDeg: Number.NaN,
      azDeg: Number.NaN,
      aboveHorizon: false,
      mag: null,
      raDeg: typeof iss.ra === "number" ? iss.ra : null,
      decDeg: typeof iss.dec === "number" ? iss.dec : null,
      constellation: null,
      subtitle: `LEO ${fmtNum(iss.altitude_km, 1, " km")} · ${iss.visibility || "live"}`,
      x: 0,
      y: 0,
      color: "#34d399",
      radius: 8,
      issMeta: {
        altitudeKm: typeof iss.altitude_km === "number" ? iss.altitude_km : null,
        velocityKmh: typeof iss.velocity_kmh === "number" ? iss.velocity_kmh : null,
        visibility: iss.visibility ?? null,
        distanceKm: typeof iss.distance_km === "number" ? iss.distance_km : null,
        slantRangeKm: null,
        lat: Number(iss.lat),
        lon: Number(iss.lon),
        verdict: iss.verdict || "Live single orbital fix",
      },
    };
  }, [skyPlot?.issItem, isFullOffline, iss]);

  const selectedObj: SkyObjectItem | null = useMemo(() => {
    if (!selectedId) return null;
    if (selectedId === "orbital:ISS") return issStandaloneItem;
    return skyPlot?.allObjects.find((o) => o.id === selectedId) ?? null;
  }, [selectedId, skyPlot, issStandaloneItem]);

  const sortedObjects = useMemo(() => {
    const list = skyPlot?.allObjects ? [...skyPlot.allObjects] : [];
    const dir = sortDir === "asc" ? 1 : -1;
    list.sort((a, b) => {
      let cmp = 0;
      switch (sortCol) {
        case "kind":
          cmp = a.kind.localeCompare(b.kind) || a.name.localeCompare(b.name);
          break;
        case "name":
          cmp = a.name.localeCompare(b.name);
          break;
        case "altDeg":
          cmp = a.altDeg - b.altDeg;
          break;
        case "azDeg":
          cmp = a.azDeg - b.azDeg;
          break;
        case "mag":
          cmp = (a.mag ?? 99) - (b.mag ?? 99);
          break;
      }
      return cmp * dir;
    });
    return list;
  }, [skyPlot?.allObjects, sortCol, sortDir]);

  const handleSort = (col: SortCol) => {
    if (sortCol === col) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortCol(col);
      setSortDir(col === "altDeg" ? "desc" : "asc");
    }
  };

  const handleCopyCoords = async (obj: SkyObjectItem) => {
    const text =
      obj.kind === "orbital" && obj.issMeta
        ? `${obj.name} | Sub-point ${formatLatLon(obj.issMeta.lat, obj.issMeta.lon, 3)} | Alt ${fmtNum(obj.issMeta.altitudeKm, 1, " km")}${Number.isFinite(obj.altDeg) ? ` | El ${obj.altDeg.toFixed(1)}° Az ${obj.azDeg.toFixed(1)}°` : ""}`
        : `${obj.name} | Alt ${obj.altDeg.toFixed(1)}° Az ${obj.azDeg.toFixed(1)}° | RA ${fmtNum(obj.raDeg, 2, "°")} Dec ${fmtNum(obj.decDeg, 2, "°")}`;
    const ok = await copyNativeText(text);
    if (ok) {
      setCopiedKey(obj.id);
      setTimeout(() => setCopiedKey((cur) => (cur === obj.id ? null : cur)), 1800);
    }
  };

  const kpVal = typeof kp.kp_index === "number" ? kp.kp_index : null;
  const kpScale = kpVal !== null ? noaaKpScale(kpVal) : null;
  const kpSegments = kpVal !== null ? buildKpMeterSegments(kpVal) : [];
  const lstStr = hasObserverFix ? formatLst(localSiderealTime(nowDate, origin.lon)) : "—";
  const chartControlsDisabled = isFullOffline || !skyPlot || viewMode !== "chart";
  const issHeadline =
    iss.ok && iss.lat != null && iss.lon != null
      ? issLook
        ? issLook.aboveHorizon
          ? `ISS above horizon · ${fmtNum(iss.distance_km, 0, " km")} ground (${iss.visibility || "live"})`
          : `ISS below horizon · ${fmtNum(iss.distance_km, 0, " km")} ground (${iss.visibility || "live"})`
        : `ISS sub-point ${formatLatLon(Number(iss.lat), Number(iss.lon), 1)} (${iss.visibility || "live"})`
      : "Live orbital telemetry";

  // Theme colors (matte dark neutral vs restrained night-vision red)
  const strokeAccent = nightOps ? "#e11d48" : "#38bdf8";
  const ringStroke = nightOps ? "rgba(225, 29, 72, 0.24)" : "rgba(148, 163, 184, 0.22)";
  const spokeStroke = nightOps ? "rgba(225, 29, 72, 0.14)" : "rgba(148, 163, 184, 0.12)";
  const tickColor = nightOps ? "#fda4af" : "#94a3b8";
  const cardinalColor = nightOps ? "#fecdd3" : "#7dd3fc";
  const domeFill = nightOps ? "#100508" : "var(--sky-dome-bg)";

  const paneStatus = isFullOffline
    ? "error"
    : feedFailures.length > 0 || origin.kind !== "live" || gnssAge.isStale
      ? "warn"
      : "live";

  const paneStatusLabel = isFullOffline
    ? "OFFLINE"
    : feedFailures.length > 0
      ? "DEGRADED"
      : origin.kind === "live" && !gnssAge.isStale
        ? "GNSS LIVE"
        : origin.kind === "stale" || gnssAge.isStale
          ? "GNSS STALE"
          : "NO FIX";

  const viewTransform = `translate(${pan.x.toFixed(1)} ${pan.y.toFixed(1)}) translate(${DOME_CX} ${DOME_CY}) scale(${zoom.toFixed(3)}) translate(${-DOME_CX} ${-DOME_CY})`;

  return (
    <PaneShell
      title="BUTTERSAUCE · SKY HUB"
      subtitle={
        isFullOffline
          ? "Backend telemetry unreachable"
          : "Equidistant Polar Sky & Space Weather"
      }
      status={paneStatus}
      statusLabel={paneStatusLabel}
      headerActions={
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <div className="mem-segmented" role="group" aria-label="Sky view mode">
            <button
              type="button"
              data-testid="sky-mode-chart"
              className={`mem-seg-btn${viewMode === "chart" ? " active" : ""}`}
              aria-pressed={viewMode === "chart"}
              onClick={() => setViewMode("chart")}
            >
              <Compass size={12} /> Sky Chart
            </button>
            <button
              type="button"
              data-testid="sky-mode-objects"
              className={`mem-seg-btn${viewMode === "objects" ? " active" : ""}`}
              aria-pressed={viewMode === "objects"}
              onClick={() => setViewMode("objects")}
            >
              <List size={12} /> Objects
            </button>
          </div>
          <button
            type="button"
            data-testid="sky-toggle-redops"
            className={`hud-btn mem-ui-btn${nightOps ? " danger" : ""}`}
            aria-pressed={nightOps}
            onClick={() => setNightOps((v) => !v)}
          >
            <Eye size={12} /> Red Ops
          </button>
          <button
            type="button"
            data-testid="sky-refresh"
            className="hud-btn mem-ui-btn"
            aria-label="Refresh sky telemetry"
            title="Refresh sky telemetry"
            onClick={() => void refreshTelemetry()}
            disabled={loading}
          >
            <RefreshCw size={12} />
          </button>
        </div>
      }
    >
      <div className={`sky-workbench${nightOps ? " night-ops" : ""}`}>
        {/* Slim Single-Row Observer & Telemetry Strip (never wraps or truncates storm grade at 960x640) */}
        <div className="sky-metrics-bar" data-testid="sky-metrics">
          <div className="sky-metric-tile sky-metric-wide">
            <div className="sky-metric-top">
              <span className="sky-metric-label">Observer</span>
              <span
                className={`sky-metric-val sky-metric-val-sm${gnssAge.isStale ? " warn" : ""}`}
                data-testid="sky-metric-gnss"
              >
                {isFullOffline
                  ? "—"
                  : hasObserverFix
                    ? formatLatLon(origin.lat, origin.lon, 3)
                    : "No fix"}
              </span>
            </div>
            <span className="sky-metric-sub" data-testid="sky-metric-gnss-sub">
              {isFullOffline
                ? "Offline"
                : hasObserverFix
                  ? `${origin.source || "gnss"}${origin.accuracyM != null ? ` · ±${Math.round(origin.accuracyM)}m` : ""} · ${gnssAge.label}${gnssAge.isStale ? " · STALE" : ""}`
                  : "Awaiting live GNSS fix"}
            </span>
          </div>

          <div className="sky-metric-tile">
            <div className="sky-metric-top">
              <span className="sky-metric-label">Sidereal</span>
              <span className="sky-metric-val" data-testid="sky-metric-lst">
                {isFullOffline ? "—" : lstStr}
              </span>
            </div>
            <span className="sky-metric-sub">
              {isFullOffline
                ? "Offline"
                : `${formatUtcClock(nowDate)}${origin.altitudeM != null ? ` · Elev ${Math.round(origin.altitudeM)} m` : ""}`}
            </span>
          </div>

          <div className="sky-metric-tile">
            <div className="sky-metric-top">
              <span className="sky-metric-label">Cloud Cover</span>
              <span
                className={`sky-metric-val${!isFullOffline && w.ok === false && hasObserverFix ? " warn" : ""}`}
                data-testid="sky-metric-weather"
              >
                {isFullOffline
                  ? "—"
                  : w.ok && typeof w.cloud_cover_pct === "number"
                    ? `${w.cloud_cover_pct}%`
                    : "—"}
              </span>
            </div>
            <span className="sky-metric-sub">
              {isFullOffline
                ? "Offline"
                : w.ok
                  ? `${fmtNum(w.temperature_c, 1, "°C")} · ${w.condition || "clear"}`
                  : hasObserverFix
                    ? "Weather unavailable"
                    : "Requires GNSS fix"}
            </span>
          </div>

          <div className="sky-metric-tile sky-metric-kp">
            <div className="sky-metric-top">
              <span className="sky-metric-label">Geomag</span>
              <span
                className={`sky-metric-val${kpScale && kpScale.severity !== "quiet" ? " warn" : ""}`}
                data-testid="sky-metric-kp"
              >
                {isFullOffline
                  ? "—"
                  : kpVal !== null && kpScale
                    ? `Kp ${kpVal.toFixed(1)} · ${kpScale.gScale}`
                    : "—"}
              </span>
            </div>
            <span className="sky-metric-sub">
              {isFullOffline
                ? "Offline"
                : kp.ok && kpScale
                  ? `${kpScale.label}${kpAge.ageSecs !== null ? ` · ${kpAge.label}` : ""}${kpAge.isStale ? " · STALE" : ""}`
                  : "NOAA feed unavailable"}
            </span>
          </div>

          <div className="sky-metric-tile">
            <div className="sky-metric-top">
              <span className="sky-metric-label">ISS Orbital</span>
              <span className="sky-metric-val sky-metric-val-sm" data-testid="sky-metric-iss">
                {isFullOffline
                  ? "—"
                  : iss.ok
                    ? issLook
                      ? issLook.aboveHorizon
                        ? `El ${issLook.altDeg.toFixed(1)}°`
                        : "Below horizon"
                      : fmtNum(iss.altitude_km, 0, " km")
                    : "—"}
              </span>
            </div>
            <span className="sky-metric-sub">
              {isFullOffline
                ? "Offline"
                : iss.ok
                  ? issLook && issLook.aboveHorizon
                    ? `Az ${String(Math.round(issLook.azDeg)).padStart(3, "0")}° · ${fmtNum(iss.distance_km, 0, " km")}`
                    : `${fmtNum(iss.altitude_km, 1, " km")} · ${iss.visibility || "live"}`
                  : "ISS feed unavailable"}
            </span>
          </div>
        </div>

        {/* Non-blocking Partial Feed Banner (suppressed on full offline to prevent duplicate error walls) */}
        {!isFullOffline && feedFailures.length > 0 ? (
          <div className="sky-partial-banner" role="alert" data-testid="sky-partial-banner">
            <AlertTriangle size={14} color="#fbbf24" style={{ flexShrink: 0 }} />
            <span className="sky-partial-text">
              Partial telemetry degraded: {feedFailures.join(" · ")}
            </span>
            <button
              type="button"
              data-testid="sky-partial-retry"
              className="hud-btn mem-ui-btn"
              onClick={() => void refreshTelemetry()}
            >
              <RefreshCw size={11} /> Retry
            </button>
          </div>
        ) : null}

        {/* Layer Controls Bar (disabled & dimmed whenever polar chart is inactive or offline) */}
        <div className={`sky-toolbar${isFullOffline ? " mem-offline-dim" : ""}`}>
          <div
            className={`sky-layer-group${chartControlsDisabled && !isFullOffline ? " mem-offline-dim" : ""}`}
            role="group"
            aria-label="Chart layers"
          >
            <button
              type="button"
              data-testid="sky-layer-grid"
              className={`hud-btn mem-ui-btn${showGrid && !chartControlsDisabled ? " primary" : ""}`}
              aria-pressed={showGrid}
              disabled={chartControlsDisabled}
              onClick={() => setShowGrid((v) => !v)}
            >
              <Compass size={12} /> Grid
            </button>
            <button
              type="button"
              data-testid="sky-layer-constellations"
              className={`hud-btn mem-ui-btn${showLines && !chartControlsDisabled ? " primary" : ""}`}
              aria-pressed={showLines}
              disabled={chartControlsDisabled}
              onClick={() => setShowLines((v) => !v)}
            >
              <Sparkles size={12} /> Constellations
            </button>
            <button
              type="button"
              data-testid="sky-layer-dso"
              className={`hud-btn mem-ui-btn${showDso && !chartControlsDisabled ? " primary" : ""}`}
              aria-pressed={showDso}
              disabled={chartControlsDisabled}
              onClick={() => setShowDso((v) => !v)}
            >
              Deep-Sky
            </button>
            <button
              type="button"
              data-testid="sky-layer-orbital"
              className={`hud-btn mem-ui-btn${showOrbital && !chartControlsDisabled ? " primary" : ""}`}
              aria-pressed={showOrbital}
              disabled={chartControlsDisabled}
              onClick={() => setShowOrbital((v) => !v)}
            >
              <Orbit size={12} /> Orbital
            </button>
            <button
              type="button"
              data-testid="sky-layer-labels"
              className={`hud-btn mem-ui-btn${showLabels && !chartControlsDisabled ? " primary" : ""}`}
              aria-pressed={showLabels}
              disabled={chartControlsDisabled}
              onClick={() => setShowLabels((v) => !v)}
            >
              <Tag size={12} /> Labels
            </button>
          </div>

          <div className="sky-toolbar-meta" data-testid="sky-object-summary">
            {isFullOffline
              ? "Offline"
              : skyPlot
                ? `${skyPlot.visibleStars.length} ${skyPlot.visibleStars.length === 1 ? "star" : "stars"} · ${showDso ? skyPlot.visibleDsos.length : 0} ${(showDso ? skyPlot.visibleDsos.length : 0) === 1 ? "DSO" : "DSOs"}${skyFetchAge.ageSecs !== null ? ` · synced ${skyFetchAge.label}` : ""}`
                : "Awaiting GNSS fix"}
          </div>
        </div>

        {/* Main Full-Height Workspace (collapses to calm single panel on Full Offline) */}
        <div className={`sky-workspace${isFullOffline ? " offline-single" : ""}`}>
          {/* Left Stage: Polar Sky Chart or Sortable Objects Table */}
          <div className="sky-main-panel">
            {!hasLoadedOnce && loading ? (
              <div className="mem-empty-state" data-testid="sky-loading">
                <Compass size={28} color="var(--accent)" />
                <div className="mem-empty-title">Connecting to sky telemetry</div>
                <div className="mem-empty-desc">
                  Querying local GNSS coordinates, geomagnetic indices, and orbital ephemeris from buttersauce-hive.
                </div>
              </div>
            ) : isFullOffline ? (
              <div className="mem-empty-state" data-testid="sky-state-offline">
                <AlertTriangle size={26} color="#f87171" />
                <div className="mem-empty-title">Sky telemetry unreachable</div>
                <div className="mem-empty-desc">
                  Unable to reach the local buttersauce-hive state and location endpoints. Verify that buttersauce-hive is running and retry.
                </div>
                <button
                  type="button"
                  data-testid="sky-offline-retry"
                  className="hud-btn mem-ui-btn primary"
                  onClick={() => void refreshTelemetry()}
                >
                  <RefreshCw size={12} /> Retry connection
                </button>
                <details className="mem-diag-details">
                  <summary>Technical details</summary>
                  <pre className="mem-diag-pre">
                    {[stateErr ? `state: ${stateErr}` : null, locErr ? `location: ${locErr}` : null]
                      .filter(Boolean)
                      .join("\n")}
                  </pre>
                </details>
              </div>
            ) : !skyPlot ? (
              <div className="mem-empty-state" data-testid="sky-state-awaiting-gnss">
                <Compass size={28} color="#5b8def" />
                <div className="mem-empty-title">Awaiting GNSS observer fix</div>
                <div className="mem-empty-desc">
                  Polar sky projection requires verified observer coordinates and never fabricates default coordinates. Geomagnetic and orbital feeds remain live in the telemetry rail.
                </div>
                <button
                  type="button"
                  data-testid="sky-gnss-retry"
                  className="hud-btn mem-ui-btn"
                  onClick={() => void refreshTelemetry()}
                  disabled={loading}
                >
                  <RefreshCw size={12} /> Check for fix
                </button>
              </div>
            ) : viewMode === "chart" ? (
              <div
                className="sky-chart-stage"
                data-testid="sky-chart-stage"
                onWheel={(e) => {
                  e.preventDefault();
                  setZoom((z) =>
                    Math.max(0.75, Math.min(2.6, Number((z + (e.deltaY < 0 ? 0.14 : -0.14)).toFixed(2))))
                  );
                }}
                onPointerDown={(e) => {
                  if ((e.target as HTMLElement).closest("button")) return;
                  if ((e.target as HTMLElement).closest("[data-sky-obj]")) return;
                  setDragStart({ sx: e.clientX, sy: e.clientY, px: pan.x, py: pan.y });
                }}
                onPointerMove={(e) => {
                  if (!dragStart) return;
                  setPan({
                    x: dragStart.px + (e.clientX - dragStart.sx) * 0.75,
                    y: dragStart.py + (e.clientY - dragStart.sy) * 0.75,
                  });
                }}
                onPointerUp={() => setDragStart(null)}
                onPointerLeave={() => setDragStart(null)}
                onClick={(e) => {
                  if ((e.target as HTMLElement).closest("[data-sky-obj]")) return;
                  if ((e.target as HTMLElement).closest("button")) return;
                  setSelectedId(null);
                }}
              >
                <svg
                  viewBox={`0 0 ${VIEWBOX_SIZE} ${VIEWBOX_SIZE}`}
                  className="sky-polar-svg"
                  role="img"
                  aria-label={`Equidistant Polar Sky Chart (${SKY_ORIENTATION_LABEL})`}
                >
                  <defs>
                    <pattern id="skyDotBg" width="24" height="24" patternUnits="userSpaceOnUse">
                      <circle
                        cx="1"
                        cy="1"
                        r="0.8"
                        fill={nightOps ? "rgba(248, 113, 113, 0.08)" : "rgba(148, 163, 184, 0.08)"}
                      />
                    </pattern>
                    <clipPath id="skyHorizonClip">
                      <circle cx={DOME_CX} cy={DOME_CY} r={DOME_R} />
                    </clipPath>
                  </defs>

                  <rect width={VIEWBOX_SIZE} height={VIEWBOX_SIZE} fill="url(#skyDotBg)" />

                  <g transform={viewTransform} data-testid="sky-viewport">
                    {/* Flat matte sky dome (zero radial banding) */}
                    <circle cx={DOME_CX} cy={DOME_CY} r={DOME_R} fill={domeFill} />

                    <g clipPath="url(#skyHorizonClip)">
                      {/* Altitude rings (30°, 60°) + azimuth spokes every 30° */}
                      {showGrid ? (
                        <g data-testid="sky-grid-layer">
                          {[30, 60].map((altRing) => {
                            const r = ((90 - altRing) / 90) * DOME_R;
                            return (
                              <g key={altRing}>
                                <circle
                                  cx={DOME_CX}
                                  cy={DOME_CY}
                                  r={r}
                                  fill="none"
                                  stroke={ringStroke}
                                  strokeWidth="1"
                                  strokeDasharray={altRing === 30 ? "4 4" : undefined}
                                />
                                <rect
                                  x={DOME_CX + 4}
                                  y={DOME_CY - r - 6}
                                  width={26}
                                  height={14}
                                  rx={3}
                                  fill={domeFill}
                                  fillOpacity="0.88"
                                />
                                <text
                                  x={DOME_CX + 7}
                                  y={DOME_CY - r + 4.5}
                                  fill={tickColor}
                                  fontSize="9.5"
                                  fontFamily="var(--font-mono)"
                                >
                                  {altRing}°
                                </text>
                              </g>
                            );
                          })}
                          {Array.from({ length: 12 }, (_, idx) => {
                            const az = idx * 30;
                            const rad = (az * Math.PI) / 180;
                            const isCardinal = az % 90 === 0;
                            return (
                              <line
                                key={az}
                                x1={DOME_CX}
                                y1={DOME_CY}
                                x2={DOME_CX - Math.sin(rad) * DOME_R}
                                y2={DOME_CY - Math.cos(rad) * DOME_R}
                                stroke={spokeStroke}
                                strokeWidth={isCardinal ? "1.1" : "0.75"}
                                strokeDasharray={isCardinal ? undefined : "2 5"}
                              />
                            );
                          })}
                        </g>
                      ) : null}

                      {/* Constellation asterism lines */}
                      {showLines ? (
                        <g data-testid="sky-constellations-layer">
                          {skyPlot.lines.map((ln) => (
                            <line
                              key={ln.key}
                              x1={ln.x1.toFixed(1)}
                              y1={ln.y1.toFixed(1)}
                              x2={ln.x2.toFixed(1)}
                              y2={ln.y2.toFixed(1)}
                              stroke={
                                nightOps
                                  ? "rgba(248, 113, 113, 0.34)"
                                  : "rgba(56, 189, 248, 0.28)"
                              }
                              strokeWidth="1.05"
                            />
                          ))}
                        </g>
                      ) : null}

                      {/* Zenith 90° crosshair */}
                      <g stroke={strokeAccent} strokeOpacity="0.55" strokeWidth="1">
                        <line x1={DOME_CX - 6} y1={DOME_CY} x2={DOME_CX + 6} y2={DOME_CY} />
                        <line x1={DOME_CX} y1={DOME_CY - 6} x2={DOME_CX} y2={DOME_CY + 6} />
                      </g>

                      {/* Deep-Sky Objects (distinct shapes: tilted ellipse for galaxy, diamond for cluster/nebula) */}
                      {showDso ? (
                        <g data-testid="sky-dso-layer">
                          {skyPlot.visibleDsos.map((d) => {
                            const isSel = selectedId === d.id;
                            return (
                              <g
                                key={d.id}
                                data-sky-obj={d.id}
                                data-testid={`sky-obj-${d.dso!.id}`}
                                style={{ cursor: "pointer" }}
                                onClick={(ev) => {
                                  ev.stopPropagation();
                                  setSelectedId(d.id);
                                }}
                              >
                                <circle cx={d.x} cy={d.y} r={11} fill="transparent" />
                                {isSel ? (
                                  <circle
                                    cx={d.x}
                                    cy={d.y}
                                    r={10}
                                    fill="none"
                                    stroke="#f8fafc"
                                    strokeWidth="1.4"
                                  />
                                ) : null}
                                {d.kind === "galaxy" ? (
                                  <ellipse
                                    cx={d.x}
                                    cy={d.y}
                                    rx={6.5}
                                    ry={3.2}
                                    transform={`rotate(-32 ${d.x} ${d.y})`}
                                    fill="none"
                                    stroke={d.color}
                                    strokeWidth="1.4"
                                  />
                                ) : (
                                  <rect
                                    x={d.x - 4.2}
                                    y={d.y - 4.2}
                                    width="8.4"
                                    height="8.4"
                                    transform={`rotate(45 ${d.x} ${d.y})`}
                                    fill="none"
                                    stroke={d.color}
                                    strokeWidth="1.35"
                                    strokeDasharray={d.kind === "cluster" ? "2 1.5" : undefined}
                                  />
                                )}
                              </g>
                            );
                          })}
                        </g>
                      ) : null}

                      {/* Magnitude-scaled stars */}
                      <g data-testid="sky-stars-layer">
                        {skyPlot.visibleStars.map((ps) => {
                          const isSel = selectedId === ps.id;
                          return (
                            <g
                              key={ps.id}
                              data-sky-obj={ps.id}
                              data-testid={`sky-obj-${ps.star!.name.replace(/\s+/g, "-")}`}
                              style={{ cursor: "pointer" }}
                              onClick={(ev) => {
                                ev.stopPropagation();
                                setSelectedId(ps.id);
                              }}
                            >
                              <circle cx={ps.x} cy={ps.y} r={Math.max(9, ps.radius + 5)} fill="transparent" />
                              {isSel ? (
                                <circle
                                  cx={ps.x}
                                  cy={ps.y}
                                  r={ps.radius + 5.5}
                                  fill="none"
                                  stroke="#f8fafc"
                                  strokeWidth="1.4"
                                />
                              ) : null}
                              <circle cx={ps.x} cy={ps.y} r={ps.radius} fill={ps.color} />
                            </g>
                          );
                        })}
                      </g>

                      {/* Live ISS marker (ONLY plotted inside sky dome when truly above horizon!) */}
                      {showOrbital && skyPlot.issItem && skyPlot.issItem.aboveHorizon ? (
                        <g
                          data-sky-obj={skyPlot.issItem.id}
                          data-testid="sky-obj-ISS"
                          style={{ cursor: "pointer" }}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            setSelectedId(skyPlot.issItem!.id);
                          }}
                        >
                          <circle
                            cx={skyPlot.issItem.x}
                            cy={skyPlot.issItem.y}
                            r={13}
                            fill="transparent"
                          />
                          {selectedId === skyPlot.issItem.id ? (
                            <circle
                              cx={skyPlot.issItem.x}
                              cy={skyPlot.issItem.y}
                              r={12}
                              fill="none"
                              stroke="#f8fafc"
                              strokeWidth="1.4"
                            />
                          ) : null}
                          <circle
                            cx={skyPlot.issItem.x}
                            cy={skyPlot.issItem.y}
                            r={8}
                            fill="rgba(16, 185, 129, 0.14)"
                            stroke={skyPlot.issItem.color}
                            strokeWidth="1.6"
                          />
                          <line
                            x1={skyPlot.issItem.x - 11}
                            y1={skyPlot.issItem.y}
                            x2={skyPlot.issItem.x - 5}
                            y2={skyPlot.issItem.y}
                            stroke={skyPlot.issItem.color}
                            strokeWidth="1.3"
                          />
                          <line
                            x1={skyPlot.issItem.x + 5}
                            y1={skyPlot.issItem.y}
                            x2={skyPlot.issItem.x + 11}
                            y2={skyPlot.issItem.y}
                            stroke={skyPlot.issItem.color}
                            strokeWidth="1.3"
                          />
                          <circle
                            cx={skyPlot.issItem.x}
                            cy={skyPlot.issItem.y}
                            r={2.4}
                            fill={skyPlot.issItem.color}
                          />
                        </g>
                      ) : null}

                      {/* Collision-free astronomical labels layer (strictly on top, pill-backed for legibility) */}
                      {showLabels ? (
                        <g data-testid="sky-labels-layer" style={{ pointerEvents: "none" }}>
                          {Array.from(skyPlot.labels.values()).map((lbl) => {
                            const isIss = lbl.id === "orbital:ISS";
                            const isDso = lbl.id.startsWith("dso:");
                            const isSel = selectedId === lbl.id;
                            const text =
                              isIss
                                ? "ISS"
                                : isDso
                                  ? lbl.id.slice(4)
                                  : lbl.id.slice(5);
                            const fillCol = isIss
                              ? nightOps
                                ? "#fda4af"
                                : "#34d399"
                              : isDso
                                ? nightOps
                                  ? "#fed7aa"
                                  : "#c4b5fd"
                                : isSel
                                  ? "#f8fafc"
                                  : nightOps
                                    ? "#fecdd3"
                                    : "#e2e8f0";
                            return (
                              <g key={lbl.id} data-sky-label={lbl.id}>
                                <rect
                                  x={lbl.boxX.toFixed(1)}
                                  y={lbl.boxY.toFixed(1)}
                                  width={lbl.boxW.toFixed(1)}
                                  height={lbl.boxH.toFixed(1)}
                                  rx={3}
                                  fill={domeFill}
                                  fillOpacity="0.82"
                                />
                                <text
                                  x={lbl.x.toFixed(1)}
                                  y={lbl.y.toFixed(1)}
                                  textAnchor={lbl.textAnchor}
                                  fill={fillCol}
                                  fontSize={isSel || isIss ? "10.5" : "9.8"}
                                  fontWeight={isSel || isIss ? "600" : "500"}
                                  fontFamily={isIss || isDso ? "var(--font-mono)" : "var(--font-sans)"}
                                >
                                  {text}
                                </text>
                              </g>
                            );
                          })}
                        </g>
                      ) : null}
                    </g>

                    {/* Horizon 0° graduated ring (ticks every 15°, degree labels every 30°) */}
                    <circle
                      cx={DOME_CX}
                      cy={DOME_CY}
                      r={DOME_R}
                      fill="none"
                      stroke={strokeAccent}
                      strokeOpacity="0.62"
                      strokeWidth="1.5"
                    />
                    {Array.from({ length: 24 }, (_, idx) => {
                      const deg = idx * 15;
                      const rad = (deg * Math.PI) / 180;
                      const isCardinal = deg % 90 === 0;
                      const isMajor = deg % 30 === 0;
                      const rIn = DOME_R - (isCardinal ? 8 : isMajor ? 5.5 : 3.5);
                      const rOut = DOME_R + (isCardinal ? 2 : 0);
                      const labelR = DOME_R + 18;
                      return (
                        <g key={deg}>
                          <line
                            x1={(DOME_CX - Math.sin(rad) * rIn).toFixed(1)}
                            y1={(DOME_CY - Math.cos(rad) * rIn).toFixed(1)}
                            x2={(DOME_CX - Math.sin(rad) * rOut).toFixed(1)}
                            y2={(DOME_CY - Math.cos(rad) * rOut).toFixed(1)}
                            stroke={strokeAccent}
                            strokeOpacity={isCardinal ? "0.85" : isMajor ? "0.52" : "0.28"}
                            strokeWidth={isCardinal ? "1.5" : "1"}
                          />
                          {isMajor && !isCardinal ? (
                            <text
                              x={(DOME_CX - Math.sin(rad) * labelR).toFixed(1)}
                              y={(DOME_CY - Math.cos(rad) * labelR + 3.5).toFixed(1)}
                              textAnchor="middle"
                              fill={tickColor}
                              fontSize="9.5"
                              fontFamily="var(--font-mono)"
                            >
                              {String(deg).padStart(3, "0")}°
                            </text>
                          ) : null}
                        </g>
                      );
                    })}

                    {/* Below-horizon ISS bearing indicator on the horizon rim (honest, never inside dome) */}
                    {showOrbital && skyPlot.issItem && !skyPlot.issItem.aboveHorizon ? (() => {
                      const azRad = (skyPlot.issItem.azDeg * Math.PI) / 180;
                      const tagR = DOME_R + 30;
                      const tagX = DOME_CX - Math.sin(azRad) * tagR;
                      const tagY = DOME_CY - Math.cos(azRad) * tagR + 3;
                      return (
                        <g
                          data-sky-obj={skyPlot.issItem.id}
                          data-testid="sky-obj-ISS-below"
                          style={{ cursor: "pointer" }}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            setSelectedId(skyPlot.issItem!.id);
                          }}
                        >
                          <circle
                            cx={skyPlot.issItem.x}
                            cy={skyPlot.issItem.y}
                            r={6}
                            fill={domeFill}
                            stroke="#94a3b8"
                            strokeWidth="1.4"
                            strokeDasharray="2 2"
                          />
                          <text
                            x={tagX.toFixed(1)}
                            y={tagY.toFixed(1)}
                            textAnchor="middle"
                            fill="#94a3b8"
                            fontSize="9"
                            fontFamily="var(--font-mono)"
                          >
                            ISS↓
                          </text>
                        </g>
                      );
                    })() : null}

                    {/* Unambiguous Looking-Up Cardinal Markers (N↑, E←, S↓, W→) */}
                    {[
                      { label: "N 000°", x: DOME_CX, y: DOME_CY - DOME_R - 18, anchor: "middle" as const },
                      { label: "S 180°", x: DOME_CX, y: DOME_CY + DOME_R + 26, anchor: "middle" as const },
                      { label: "E 090°", x: DOME_CX - DOME_R - 14, y: DOME_CY + 4, anchor: "end" as const },
                      { label: "W 270°", x: DOME_CX + DOME_R + 14, y: DOME_CY + 4, anchor: "start" as const },
                    ].map((c) => (
                      <text
                        key={c.label}
                        x={c.x}
                        y={c.y}
                        textAnchor={c.anchor}
                        fill={cardinalColor}
                        fontSize="11.5"
                        fontWeight="700"
                        fontFamily="var(--font-mono)"
                      >
                        {c.label}
                      </text>
                    ))}
                  </g>
                </svg>

                {/* Bottom-left Legend with explicit projection orientation */}
                <div className="sky-legend-bar" data-testid="sky-legend">
                  <span className="sky-legend-item">
                    <span className="sky-swatch star" /> Star
                  </span>
                  <span className="sky-legend-item">
                    <span className="sky-swatch dso" /> DSO
                  </span>
                  <span className="sky-legend-item">
                    <span className="sky-swatch iss" /> ISS
                  </span>
                  <span className="sky-orient-tag" data-testid="sky-orientation-label">
                    {SKY_ORIENTATION_LABEL}
                  </span>
                </div>

                {/* Bottom-right Zoom Controls: standard [-] left / [+] right */}
                <div className="memory-controls" data-testid="sky-zoom-controls">
                  <span className="mem-zoom-readout" data-testid="sky-zoom-readout">
                    {Math.round(zoom * 100)}%
                  </span>
                  <button
                    type="button"
                    data-testid="sky-zoom-out"
                    className="hud-btn mem-ui-btn mem-icon-sm"
                    title="Zoom out"
                    aria-label="Zoom out"
                    onClick={() => setZoom((z) => Math.max(0.75, Number((z - 0.25).toFixed(2))))}
                  >
                    <Minus size={13} />
                  </button>
                  <button
                    type="button"
                    data-testid="sky-zoom-in"
                    className="hud-btn mem-ui-btn mem-icon-sm"
                    title="Zoom in"
                    aria-label="Zoom in"
                    onClick={() => setZoom((z) => Math.min(2.6, Number((z + 0.25).toFixed(2))))}
                  >
                    <Plus size={13} />
                  </button>
                  <button
                    type="button"
                    data-testid="sky-zoom-reset"
                    className="hud-btn mem-ui-btn"
                    title="Reset zenith view"
                    onClick={() => {
                      setZoom(1.0);
                      setPan({ x: 0, y: 0 });
                    }}
                  >
                    <RotateCcw size={12} /> Zenith
                  </button>
                </div>
              </div>
            ) : (
              /* Sortable Visible Sky Objects Table */
              <div className="mem-table-wrap" data-testid="sky-objects-table-wrap">
                <table className="mem-table" data-testid="sky-objects-table">
                  <colgroup>
                    <col style={{ width: "92px" }} />
                    <col />
                    <col style={{ width: "76px" }} />
                    <col style={{ width: "76px" }} />
                    <col style={{ width: "68px" }} />
                  </colgroup>
                  <thead>
                    <tr>
                      {(
                        [
                          ["kind", "Type", false],
                          ["name", "Object", false],
                          ["altDeg", "Alt", true],
                          ["azDeg", "Az", true],
                          ["mag", "Mag", true],
                        ] as Array<[SortCol, string, boolean]>
                      ).map(([col, label, alignRight]) => {
                        const active = sortCol === col;
                        return (
                          <th key={col} scope="col" className={alignRight ? "num" : ""}>
                            <button
                              type="button"
                              data-testid={`sky-sort-${col}`}
                              className={`mem-sort-btn${active ? " active" : ""}${alignRight ? " num" : ""}`}
                              onClick={() => handleSort(col)}
                            >
                              <span>{label}</span>
                              {active ? (
                                sortDir === "asc" ? (
                                  <ArrowUp size={11} />
                                ) : (
                                  <ArrowDown size={11} />
                                )
                              ) : (
                                <ArrowUpDown size={10} className="mem-sort-idle" />
                              )}
                            </button>
                          </th>
                        );
                      })}
                    </tr>
                  </thead>
                  <tbody>
                    {sortedObjects.map((obj) => (
                      <tr
                        key={obj.id}
                        data-testid={`sky-row-${obj.id.replace(/[^a-zA-Z0-9_-]/g, "_")}`}
                        className={selectedId === obj.id ? "selected" : ""}
                        onClick={() => setSelectedId(obj.id)}
                      >
                        <td>
                          <span
                            className="mem-kind-badge"
                            style={{ borderColor: obj.color, color: obj.color }}
                          >
                            {obj.kind}
                          </span>
                        </td>
                        <td className="mem-cell-main">
                          <div className="mem-cell-title">{obj.name}</div>
                          <div className="mem-cell-snippet">{obj.subtitle}</div>
                        </td>
                        <td className="mem-mono mem-tabular mem-num">
                          {Number.isFinite(obj.altDeg) ? `${obj.altDeg.toFixed(1)}°` : "—"}
                        </td>
                        <td className="mem-mono mem-tabular mem-num">
                          {Number.isFinite(obj.azDeg) ? `${obj.azDeg.toFixed(0)}°` : "—"}
                        </td>
                        <td className="mem-mono mem-tabular mem-num">
                          {obj.mag !== null ? obj.mag.toFixed(2) : "—"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>

          {/* Right Column: Selected Object Inspector + Real Telemetry Cards (collapsed on Full Offline) */}
          {!isFullOffline ? (
            <aside className="sky-sidebar-col" aria-label="Sky telemetry and inspector">
              {/* Object Inspector Card (when any star, DSO, or ISS is selected) */}
              {selectedObj ? (
                <section
                  className="sky-card sky-inspector-card"
                  data-testid="sky-inspector"
                  aria-label="Selected sky object"
                >
                  <div className="sky-card-head">
                    <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                      <span
                        className="mem-kind-badge"
                        style={{ borderColor: selectedObj.color, color: selectedObj.color }}
                      >
                        {selectedObj.kind}
                      </span>
                      <strong className="sky-inspector-name" data-testid="sky-inspector-title">
                        {selectedObj.name}
                      </strong>
                    </div>
                    <button
                      type="button"
                      data-testid="sky-inspector-close"
                      className="hud-icon-btn"
                      aria-label="Close object inspector"
                      title="Close (Esc)"
                      onClick={() => setSelectedId(null)}
                    >
                      <X size={13} />
                    </button>
                  </div>

                  <dl className="mem-meta-grid">
                    <div>
                      <dt>Altitude</dt>
                      <dd className="mem-mono mem-tabular">
                        {Number.isFinite(selectedObj.altDeg)
                          ? `${selectedObj.altDeg.toFixed(1)}°${selectedObj.aboveHorizon ? "" : " (below)"}`
                          : "—"}
                      </dd>
                    </div>
                    <div>
                      <dt>Azimuth</dt>
                      <dd className="mem-mono mem-tabular">
                        {Number.isFinite(selectedObj.azDeg)
                          ? `${selectedObj.azDeg.toFixed(1)}° (${formatCompassDir(selectedObj.azDeg)})`
                          : "—"}
                      </dd>
                    </div>
                    {selectedObj.issMeta ? (
                      <>
                        <div>
                          <dt>Orbital Alt</dt>
                          <dd className="mem-mono mem-tabular">
                            {fmtNum(selectedObj.issMeta.altitudeKm, 1, " km")}
                          </dd>
                        </div>
                        <div>
                          <dt>Velocity</dt>
                          <dd className="mem-mono mem-tabular">
                            {fmtNum(selectedObj.issMeta.velocityKmh, 0, " km/h")}
                          </dd>
                        </div>
                        <div>
                          <dt>Sub-point</dt>
                          <dd className="mem-mono mem-tabular">
                            {formatLatLon(selectedObj.issMeta.lat, selectedObj.issMeta.lon, 2)}
                          </dd>
                        </div>
                        <div>
                          <dt>Visibility</dt>
                          <dd className="mem-mono">{selectedObj.issMeta.visibility || "—"}</dd>
                        </div>
                      </>
                    ) : (
                      <>
                        <div>
                          <dt>Magnitude</dt>
                          <dd className="mem-mono mem-tabular">
                            {selectedObj.mag !== null ? selectedObj.mag.toFixed(2) : "—"}
                          </dd>
                        </div>
                        <div>
                          <dt>Constellation</dt>
                          <dd className="mem-mono">{selectedObj.constellation || "—"}</dd>
                        </div>
                        <div>
                          <dt>RA (J2000)</dt>
                          <dd className="mem-mono mem-tabular">
                            {fmtNum(selectedObj.raDeg, 2, "°")}
                          </dd>
                        </div>
                        <div>
                          <dt>Dec (J2000)</dt>
                          <dd className="mem-mono mem-tabular">
                            {fmtNum(selectedObj.decDeg, 2, "°")}
                          </dd>
                        </div>
                      </>
                    )}
                  </dl>

                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <button
                      type="button"
                      data-testid="sky-inspector-copy"
                      className="hud-btn mem-ui-btn"
                      onClick={() => void handleCopyCoords(selectedObj)}
                    >
                      {copiedKey === selectedObj.id ? (
                        <Check size={12} color="#34d399" />
                      ) : (
                        <Copy size={12} />
                      )}
                      {copiedKey === selectedObj.id ? "Copied Coords" : "Copy Coords"}
                    </button>
                    <span className="sky-footnote">Esc to close</span>
                  </div>
                </section>
              ) : null}

              {/* Card 1: Local Atmosphere (Open-Meteo — real fields only) */}
              <section className="sky-card" data-testid="sky-card-weather">
                <div className="sky-card-head">
                  <span className="sky-card-title">
                    <Cloud size={12} /> Local Atmosphere
                  </span>
                  <span className="sky-source-tag">
                    {!isFullOffline && w.ok ? fmtTimeShort(w.observed_time) : "Open-Meteo"}
                  </span>
                </div>

                {w.ok ? (
                  <>
                    <div className="sky-hero-row">
                      <span className="sky-hero-val">{fmtNum(w.temperature_c, 1, "°C")}</span>
                      <span className="sky-hero-cond">{w.condition || "—"}</span>
                      {typeof w.is_day === "boolean" ? (
                        <span className="sky-day-pill">{w.is_day ? "Day" : "Night"}</span>
                      ) : null}
                    </div>

                    <dl className="sky-kv-grid">
                      <div>
                        <dt>Clouds</dt>
                        <dd className="mem-mono mem-tabular">
                          {typeof w.cloud_cover_pct === "number" ? `${w.cloud_cover_pct}%` : "—"}
                        </dd>
                      </div>
                      <div>
                        <dt>Feels like</dt>
                        <dd className="mem-mono mem-tabular">
                          {fmtNum(w.apparent_temperature_c, 1, "°C")}
                        </dd>
                      </div>
                      <div>
                        <dt>Wind</dt>
                        <dd className="mem-mono mem-tabular">
                          <Wind size={10} style={{ marginRight: 3, verticalAlign: "middle" }} />
                          {fmtNum(w.wind_kmh, 1, " km/h")} {formatCompassDir(w.wind_direction_deg)}
                        </dd>
                      </div>
                      <div>
                        <dt>Humidity</dt>
                        <dd className="mem-mono mem-tabular">
                          {typeof w.humidity_pct === "number" ? `${w.humidity_pct}%` : "—"}
                        </dd>
                      </div>
                      <div>
                        <dt>Pressure</dt>
                        <dd className="mem-mono mem-tabular">
                          {fmtNum(w.surface_pressure_hpa, 1, " hPa")}
                        </dd>
                      </div>
                      <div>
                        <dt>Precip</dt>
                        <dd className="mem-mono mem-tabular">
                          {fmtNum(w.precipitation_mm, 1, " mm")}
                        </dd>
                      </div>
                    </dl>

                    <div className="sky-sun-row">
                      <span className="sky-sun-times">
                        <Sun size={12} color="#fbbf24" style={{ flexShrink: 0 }} />
                        <span>Sunrise {fmtTimeShort(w.sunrise)}</span>
                        <span>·</span>
                        <span>Sunset {fmtTimeShort(w.sunset)}</span>
                      </span>
                      {w.timezone ? <span className="sky-tz-tag">{w.timezone}</span> : null}
                    </div>
                  </>
                ) : !hasObserverFix ? (
                  <div className="sky-unavail" data-testid="sky-weather-error">
                    Requires GNSS observer fix to query local Open-Meteo conditions.
                  </div>
                ) : (
                  <div className="sky-card-error-box" data-testid="sky-weather-error">
                    <span className="hud-pill warn">UNAVAILABLE</span>
                    <span>{w.error || "Open-Meteo weather unavailable"}</span>
                  </div>
                )}
              </section>

              {/* Card 2: Geomagnetic Index (NOAA SWPC — calibrated 0–9 & G1–G5 scale) */}
              <section className="sky-card" data-testid="sky-card-kp">
                <div className="sky-card-head">
                  <span className="sky-card-title">
                    <Zap size={12} /> Geomagnetic Kp
                  </span>
                  <span className={`sky-source-tag${!isFullOffline && kpAge.isStale ? " warn" : ""}`}>
                    {!isFullOffline && kp.ok && kpAge.ageSecs !== null
                      ? `${kpAge.label}${kpAge.isStale ? " · STALE" : ""}`
                      : "NOAA SWPC"}
                  </span>
                </div>

                {kp.ok && kpVal !== null && kpScale ? (
                  <>
                    <div className="sky-kp-head">
                      <span className="sky-hero-val" data-testid="sky-kp-value">
                        Kp {kpVal.toFixed(1)}
                      </span>
                      <span
                        className={`hud-pill ${kpScale.severity === "quiet" ? "ok" : kpScale.severity === "unsettled" ? "info" : "warn"}`}
                        data-testid="sky-kp-scale"
                      >
                        {kpScale.gScale} · {kpScale.label}
                      </span>
                    </div>

                    {/* Calibrated 0..9 (10-step) segmented bar with strict G1..G5 storm thresholds */}
                    <div className="sky-kp-meter" aria-label={`Kp ${kpVal.toFixed(1)} (${kpScale.gScale})`}>
                      {kpSegments.map((seg) => (
                        <div key={seg.level} className="sky-kp-col">
                          <div
                            className="sky-kp-seg"
                            style={{
                              background: seg.filled ? seg.color : "rgba(148, 163, 184, 0.16)",
                            }}
                          />
                          <span className="sky-kp-num">{seg.level}</span>
                          <span className={`sky-kp-g${seg.level >= 5 ? " storm" : ""}`}>
                            {seg.gLabel}
                          </span>
                        </div>
                      ))}
                    </div>

                    <div className="sky-footnote">
                      {kp.time_tag ? `Observed ${kp.time_tag.slice(0, 16)} UTC` : "Timestamp unavailable"}
                    </div>
                  </>
                ) : (
                  <div className="sky-card-error-box" data-testid="sky-kp-error">
                    <span className="hud-pill warn">UNAVAILABLE</span>
                    <span>{kp.error || "NOAA SWPC Kp feed unavailable"}</span>
                  </div>
                )}
              </section>

              {/* Card 3: ISS Orbital Tracker (WhereTheISS — honest single fix, clickable) */}
              <section
                className={`sky-card${issStandaloneItem ? " sky-card-clickable" : ""}${selectedId === "orbital:ISS" ? " selected" : ""}`}
                data-testid="sky-card-iss"
                onClick={() => {
                  if (issStandaloneItem) setSelectedId("orbital:ISS");
                }}
              >
                <div className="sky-card-head">
                  <span className="sky-card-title">
                    <Orbit size={12} /> ISS Orbital Fix
                  </span>
                  <span className="sky-source-tag">WhereTheISS</span>
                </div>

                {iss.ok && iss.lat != null && iss.lon != null ? (
                  <>
                    <div className="sky-iss-verdict">{issHeadline}</div>
                    <dl className="sky-kv-grid">
                      <div>
                        <dt>Altitude</dt>
                        <dd className="mem-mono mem-tabular">{fmtNum(iss.altitude_km, 1, " km")}</dd>
                      </div>
                      <div>
                        <dt>Velocity</dt>
                        <dd className="mem-mono mem-tabular">{fmtNum(iss.velocity_kmh, 0, " km/h")}</dd>
                      </div>
                      <div>
                        <dt>Sub-point</dt>
                        <dd className="mem-mono mem-tabular">
                          {formatLatLon(Number(iss.lat), Number(iss.lon), 2)}
                        </dd>
                      </div>
                      <div>
                        <dt>Visibility</dt>
                        <dd className="mem-mono">{iss.visibility || "—"}</dd>
                      </div>
                      <div>
                        <dt>Topocentric</dt>
                        <dd className="mem-mono mem-tabular">
                          {issLook
                            ? issLook.aboveHorizon
                              ? `El ${issLook.altDeg.toFixed(1)}° · Az ${issLook.azDeg.toFixed(0)}°`
                              : `Below (${issLook.altDeg.toFixed(1)}°)`
                            : "Needs GNSS"}
                        </dd>
                      </div>
                      <div>
                        <dt>Ground Dist</dt>
                        <dd className="mem-mono mem-tabular">{fmtNum(iss.distance_km, 0, " km")}</dd>
                      </div>
                    </dl>
                    <div className="sky-footnote">
                      Single live fix · pass arc (AOS/TCA/LOS) not supplied by API
                    </div>
                  </>
                ) : (
                  <div className="sky-card-error-box" data-testid="sky-iss-error">
                    <span className="hud-pill warn">UNAVAILABLE</span>
                    <span>{iss.error || "WhereTheISS telemetry unavailable"}</span>
                  </div>
                )}
              </section>
            </aside>
          ) : null}
        </div>
      </div>
    </PaneShell>
  );
}
