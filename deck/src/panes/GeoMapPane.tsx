import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Check,
  Compass,
  Copy,
  Crosshair,
  Grid3X3,
  Layers,
  Map as MapIcon,
  MapPin,
  Maximize2,
  Minus,
  Navigation,
  Plus,
  RefreshCw,
  Route,
  Search,
  Table2,
  Tag,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell, type PaneStatus } from "../components/PaneShell";
import {
  accuracyRadiusPx,
  clampZoom,
  computeFixAgeStatus,
  computeGraticule,
  computeScaleBar,
  fitBoundsView,
  formatAccuracy,
  formatAltitude,
  formatBearing,
  formatCategoryLabel,
  formatDistance,
  formatLatLon,
  haversineKm,
  initialBearingDeg,
  isUsableFixCoord,
  latLonToScreenPx,
  latLonToWorldPx,
  layoutMapMarkers,
  resolveTileMode,
  sanitizeFeedError,
  screenPxToLatLon,
  visibleTiles,
  worldPxToLatLon,
  type MapMarkerInput,
  type PlacedMapMarker,
  type TileConfigState,
} from "../geo-math";

interface ObserverFix {
  lat: number;
  lon: number;
  accuracyM: number | null;
  altitudeM: number | null;
  source: string;
  tsUnix: number | null;
  ageSecs: number | null;
  kind: "live" | "stale";
  label: string;
  speak: string;
  freshSecs: number;
}

interface GeoStopRecord {
  id: string;
  name: string;
  lat: number;
  lon: number;
  address: string;
  category: string;
  openNow: boolean | null;
  rating: number | null;
  distanceKm: number | null;
  source: string;
  googleMapsUrl?: string;
  wazeUrl?: string;
}

interface ActiveRoute {
  targetId: string;
  kind: "osrm" | "geodesic";
  coords: Array<[number, number]>;
  distanceKm: number;
  durationMin: number | null;
}

interface TrackPoint {
  lat: number;
  lon: number;
  tsUnix: number;
}

type SortKey = "name" | "category" | "coords" | "distance" | "accuracy" | "age";

const DEFAULT_TILE_CONFIG: TileConfigState = {
  localOnly: false,
  tileMode: "osm",
  providerLabel: "OSM",
  attribution: "© OpenStreetMap contributors",
  darkTiles: false,
};

function categoryColor(category: string, isOrigin: boolean, isStale: boolean): string {
  if (isOrigin) return isStale ? "#f59e0b" : "#38bdf8";
  const c = category.toLowerCase();
  if (c.includes("pharm") || c.includes("hosp") || c.includes("clinic") || c.includes("med")) {
    return "#10b981";
  }
  if (c.includes("fuel") || c.includes("gas") || c.includes("park") || c.includes("transit")) {
    return "#fb923c";
  }
  if (c.includes("cafe") || c.includes("rest") || c.includes("food") || c.includes("bar")) {
    return "#a78bfa";
  }
  if (c.includes("bank") || c.includes("atm") || c.includes("post") || c.includes("dhl")) {
    return "#60a5fa";
  }
  return "#e2e8f0";
}

function formatClock(ms: number | null): string {
  if (!ms) return "—";
  const d = new Date(ms);
  return d.toLocaleTimeString([], { hour12: false, hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function formatUnixTimestamp(tsUnix: number | null): string {
  if (!tsUnix || !Number.isFinite(tsUnix)) return "—";
  return new Date(tsUnix * 1000).toISOString().replace("T", " ").slice(0, 19) + " UTC";
}

async function copyTextNative(text: string): Promise<void> {
  try {
    await invoke("hud_clipboard_text", { text });
    return;
  } catch {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      await navigator.clipboard.writeText(text);
      return;
    }
    throw new Error("Clipboard unavailable");
  }
}

function parseObserverFix(loc: any): { fix: ObserverFix | null; speak: string; freshSecs: number; track: TrackPoint[] } {
  const freshSecs =
    typeof loc?.fresh_secs === "number" && Number.isFinite(loc.fresh_secs) ? loc.fresh_secs : 180;
  const speak = typeof loc?.speak === "string" ? loc.speak : "";
  const origin = loc?.origin && typeof loc.origin === "object" ? loc.origin : null;
  const rawFix = loc?.fix && typeof loc.fix === "object" ? loc.fix : null;

  const track: TrackPoint[] = Array.isArray(loc?.track)
    ? loc.track
      .map((pt: any) => ({
        lat: Number(pt?.lat),
        lon: Number(pt?.lon),
        tsUnix: Number(pt?.ts_unix || pt?.ts || 0),
      }))
      .filter((pt: TrackPoint) => isUsableFixCoord(pt.lat, pt.lon))
    : [];

  if (origin?.kind === "none") {
    return { fix: null, speak, freshSecs, track };
  }

  const lat = Number(origin?.lat ?? rawFix?.lat);
  const lon = Number(origin?.lon ?? rawFix?.lon);
  if (!isUsableFixCoord(lat, lon)) {
    return { fix: null, speak, freshSecs, track };
  }

  const rawAcc = origin?.accuracy_m ?? rawFix?.accuracy_m;
  const accuracyM = typeof rawAcc === "number" && Number.isFinite(rawAcc) && rawAcc >= 0 ? rawAcc : null;
  const rawAlt = rawFix?.altitude_m ?? origin?.altitude_m;
  const altitudeM = typeof rawAlt === "number" && Number.isFinite(rawAlt) ? rawAlt : null;
  const source = String(origin?.source ?? rawFix?.source ?? "unknown");
  const tsUnix =
    typeof rawFix?.ts_unix === "number" && Number.isFinite(rawFix.ts_unix) ? rawFix.ts_unix : null;
  const ageSecs =
    typeof origin?.age_secs === "number" && Number.isFinite(origin.age_secs) ? origin.age_secs : null;
  const kind: "live" | "stale" =
    origin?.kind === "live" || (loc?.has_live === true && origin?.kind !== "stale") ? "live" : "stale";

  return {
    fix: {
      lat,
      lon,
      accuracyM,
      altitudeM,
      source,
      tsUnix,
      ageSecs,
      kind,
      label: String(origin?.label ?? rawFix?.label ?? `${source} · ${kind}`),
      speak: String(origin?.speak ?? speak),
      freshSecs,
    },
    speak,
    freshSecs,
    track,
  };
}

function parseGeoStops(payload: any): { stops: GeoStopRecord[]; query: string; source: string } {
  if (!payload || typeof payload !== "object") {
    return { stops: [], query: "", source: "" };
  }
  const src = String(payload.source || "");
  const query = String(payload.query || "");
  const rawList: any[] = Array.isArray(payload.stops) ? payload.stops : [];

  const parsed: GeoStopRecord[] = [];
  for (let i = 0; i < rawList.length; i++) {
    const s = rawList[i];
    const lat = Number(s?.lat);
    const lon = Number(s?.lon);
    if (!isUsableFixCoord(lat, lon)) continue;
    const name = String(s?.name || payload.name || payload.label || `Place ${i + 1}`).trim();
    const id = String(s?.id || `stop-${i}-${lat.toFixed(5)}-${lon.toFixed(5)}`);
    parsed.push({
      id,
      name,
      lat,
      lon,
      address: typeof s?.address === "string" ? s.address.trim() : "",
      category: typeof s?.category === "string" && s.category.trim() ? s.category.trim() : "place",
      openNow: typeof s?.open_now === "boolean" ? s.open_now : null,
      rating: typeof s?.rating === "number" && Number.isFinite(s.rating) ? s.rating : null,
      distanceKm: typeof s?.distance_km === "number" && Number.isFinite(s.distance_km) ? s.distance_km : null,
      source: src || "geo_radar",
      googleMapsUrl: `https://www.google.com/maps/dir/?api=1&destination=${lat.toFixed(6)},${lon.toFixed(6)}`,
      wazeUrl: `https://waze.com/ul?ll=${lat.toFixed(6)},${lon.toFixed(6)}&navigate=yes`,
    });
  }

  if (parsed.length === 0 && isUsableFixCoord(payload.lat, payload.lon)) {
    const lat = Number(payload.lat);
    const lon = Number(payload.lon);
    parsed.push({
      id: `stop-0-${lat.toFixed(5)}-${lon.toFixed(5)}`,
      name: String(payload.name || payload.label || "Target"),
      lat,
      lon,
      address: typeof payload.address === "string" ? payload.address : "",
      category: typeof payload.category === "string" ? payload.category : "place",
      openNow: null,
      rating: null,
      distanceKm: null,
      source: src || "geo_radar",
      googleMapsUrl:
        typeof payload.google_maps_url === "string"
          ? payload.google_maps_url
          : `https://www.google.com/maps/dir/?api=1&destination=${lat.toFixed(6)},${lon.toFixed(6)}`,
      wazeUrl:
        typeof payload.waze_url === "string"
          ? payload.waze_url
          : `https://waze.com/ul?ll=${lat.toFixed(6)},${lon.toFixed(6)}&navigate=yes`,
    });
  }

  return { stops: parsed, query, source: src };
}

export function GeoMapPane() {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const [stageSize, setStageSize] = useState<{ w: number; h: number }>({ w: 960, h: 560 });
  const [viewMode, setViewMode] = useState<"map" | "table">("map");

  // Real telemetry state
  const [observerFix, setObserverFix] = useState<ObserverFix | null>(null);
  const [locSpeak, setLocSpeak] = useState<string>("");
  const [stops, setStops] = useState<GeoStopRecord[]>([]);
  const [geoQuery, setGeoQuery] = useState<string>("");
  const [geoSource, setGeoSource] = useState<string>("");
  const [sessionTrack, setSessionTrack] = useState<TrackPoint[]>([]);

  // Backend / partial error states
  const [loading, setLoading] = useState<boolean>(true);
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [lastUpdatedMs, setLastUpdatedMs] = useState<number | null>(null);
  const [locErr, setLocErr] = useState<string | null>(null);
  const [geoErr, setGeoErr] = useState<string | null>(null);
  const [searchBusy, setSearchBusy] = useState<boolean>(false);
  const [searchNotice, setSearchNotice] = useState<string | null>(null);

  // Tile config & cache
  const [tileConfig, setTileConfig] = useState<TileConfigState>(DEFAULT_TILE_CONFIG);
  const [tileUrls, setTileUrls] = useState<Record<string, string>>({});
  const [tileStats, setTileStats] = useState<{ loaded: number; failed: number; attempted: number }>({
    loaded: 0,
    failed: 0,
    attempted: 0,
  });
  const [tileEpoch, setTileEpoch] = useState<number>(0);
  const tileEpochRef = useRef<number>(0);
  const mountedRef = useRef<boolean>(true);
  const tileLoadedRef = useRef<Set<string>>(new Set());
  const tileInflightRef = useRef<Set<string>>(new Set());
  const tileFailedRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Camera state (never initialized to Null Island — initialized only when real data arrives)
  const [camera, setCamera] = useState<{ centerLat: number; centerLon: number; zoom: number } | null>(null);
  const [cursorCoords, setCursorCoords] = useState<{ lat: number; lon: number } | null>(null);
  const dragRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    startCenterLat: number;
    startCenterLon: number;
    zoom: number;
    moved: boolean;
  } | null>(null);
  const [isDragging, setIsDragging] = useState<boolean>(false);

  // Layer toggles
  const [showGrid, setShowGrid] = useState<boolean>(true);
  const [showAccuracy, setShowAccuracy] = useState<boolean>(true);
  const [showTrack, setShowTrack] = useState<boolean>(true);
  const [showPlaces, setShowPlaces] = useState<boolean>(true);
  const [showLabels, setShowLabels] = useState<boolean>(true);

  // Selection, Route, Filter, Sort, Clipboard
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activeRoute, setActiveRoute] = useState<ActiveRoute | null>(null);
  const [filterText, setFilterText] = useState<string>("");
  const [sortKey, setSortKey] = useState<SortKey>("distance");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [copyErr, setCopyErr] = useState<string | null>(null);
  const [nowSec, setNowSec] = useState<number>(() => Math.floor(Date.now() / 1000));

  // Track map stage dimensions cleanly
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 10 && rect.height > 10) {
        setStageSize({ w: Math.round(rect.width), h: Math.round(rect.height) });
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [viewMode, selectedId, locErr, geoErr, observerFix, stops.length]);

  // Live 1s clock tick for age readout accuracy
  useEffect(() => {
    const id = setInterval(() => setNowSec(Math.floor(Date.now() / 1000)), 5000);
    return () => clearInterval(id);
  }, []);

  const loadTileConfig = useCallback(async () => {
    try {
      const cfg = await invoke<any>("geo_tile_config");
      if (cfg && typeof cfg === "object") {
        setTileConfig({
          localOnly: Boolean(cfg.local_only),
          tileMode:
            cfg.tile_mode === "local_only" || cfg.tile_mode === "local_tile_server"
              ? cfg.tile_mode
              : "osm",
          providerLabel: String(cfg.provider_label || "OSM"),
          attribution: typeof cfg.attribution === "string" ? cfg.attribution : null,
          darkTiles: Boolean(cfg.dark_tiles),
        });
      }
    } catch {
      // Fallback safely to local_only if Tauri IPC unavailable
      setTileConfig({
        localOnly: true,
        tileMode: "local_only",
        providerLabel: "LOCAL ONLY",
        attribution: null,
        darkTiles: true,
      });
    }
  }, []);

  const refreshAll = useCallback(
    async (opts?: { resetTiles?: boolean; refitCamera?: boolean }) => {
      setRefreshing(true);
      setSearchNotice(null);
      if (opts?.resetTiles) {
        tileEpochRef.current += 1;
        tileLoadedRef.current.clear();
        tileInflightRef.current.clear();
        tileFailedRef.current.clear();
        setTileUrls({});
        setTileStats({ loaded: 0, failed: 0, attempted: 0 });
        setTileEpoch(tileEpochRef.current);
      }

      const [locResult, geoResult] = await Promise.allSettled([
        invoke<any>("hive_location"),
        invoke<any>("hive_geo_last"),
      ]);

      let nextFix: ObserverFix | null = null;
      let nextLocErr: string | null = null;
      if (locResult.status === "fulfilled") {
        const parsed = parseObserverFix(locResult.value);
        nextFix = parsed.fix;
        setObserverFix(parsed.fix);
        setLocSpeak(parsed.speak);
        setLocErr(null);
        if (parsed.track.length >= 2) {
          setSessionTrack(parsed.track);
        } else if (parsed.fix) {
          const fx = parsed.fix;
          setSessionTrack((prev) => {
            const last = prev[prev.length - 1];
            if (!last) return [{ lat: fx.lat, lon: fx.lon, tsUnix: fx.tsUnix ?? Math.floor(Date.now() / 1000) }];
            if (haversineKm(last.lat, last.lon, fx.lat, fx.lon) > 0.004) {
              return [...prev.slice(-199), { lat: fx.lat, lon: fx.lon, tsUnix: fx.tsUnix ?? Math.floor(Date.now() / 1000) }];
            }
            return prev;
          });
        } else {
          setSessionTrack([]);
        }
      } else {
        nextLocErr = String(locResult.reason);
        setLocErr(nextLocErr);
        setObserverFix(null);
        setSessionTrack([]);
      }

      let nextStops: GeoStopRecord[] = [];
      let nextGeoErr: string | null = null;
      if (geoResult.status === "fulfilled") {
        const val = geoResult.value;
        if (val?.error && !val?.ok && val?.result === undefined) {
          nextGeoErr = String(val.error);
          setGeoErr(nextGeoErr);
          setStops([]);
        } else {
          setGeoErr(null);
          if (val?.ok && val?.result) {
            const parsed = parseGeoStops(val.result);
            nextStops = parsed.stops;
            setStops(parsed.stops);
            setGeoQuery(parsed.query);
            setGeoSource(parsed.source);
          } else {
            setStops([]);
            setGeoQuery("");
            setGeoSource("");
          }
        }
      } else {
        nextGeoErr = String(geoResult.reason);
        setGeoErr(nextGeoErr);
        setStops([]);
      }

      // Initialize or re-fit camera cleanly without ever plotting Null Island
      setCamera((prev) => {
        if (prev && !opts?.refitCamera) return prev;
        const pts: Array<{ lat: number; lon: number }> = [];
        if (nextFix) pts.push({ lat: nextFix.lat, lon: nextFix.lon });
        for (const s of nextStops) pts.push({ lat: s.lat, lon: s.lon });
        if (pts.length === 0) return null;
        return fitBoundsView(pts, stageSize.w, stageSize.h, 76);
      });

      setLastUpdatedMs(Date.now());
      setNowSec(Math.floor(Date.now() / 1000));
      setLoading(false);
      setRefreshing(false);
    },
    [stageSize.h, stageSize.w]
  );

  // Initial load + hud-update event listener
  useEffect(() => {
    void loadTileConfig().then(() => refreshAll({ refitCamera: true }));

    const unlisten = listen("hud-update", (ev) => {
      const raw = ev.payload as any;
      const p = raw?.payload || raw || {};
      const parsed = parseGeoStops(p);
      if (parsed.stops.length > 0) {
        setStops(parsed.stops);
        setGeoQuery(parsed.query);
        setGeoSource(parsed.source);
        setGeoErr(null);
        const pts: Array<{ lat: number; lon: number }> = parsed.stops.map((s) => ({
          lat: s.lat,
          lon: s.lon,
        }));
        if (isUsableFixCoord(p.origin_lat, p.origin_lon)) {
          pts.unshift({ lat: Number(p.origin_lat), lon: Number(p.origin_lon) });
        }
        const fit = fitBoundsView(pts, stageSize.w, stageSize.h, 76);
        if (fit) setCamera(fit);
      }
    });

    return () => {
      void unlisten.then((fn) => fn());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Keyboard shortcuts: `/` focuses search/filter; `Esc` closes inspector (capture phase so PaneShell does not close window!)
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      const target = ev.target as HTMLElement | null;
      const inInput = target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA");
      if (ev.key === "/" && !inInput && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
        ev.preventDefault();
        searchInputRef.current?.focus();
        return;
      }
      if (ev.key === "Escape") {
        if (selectedId !== null) {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          setSelectedId(null);
          return;
        }
        if (inInput) {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          (target as HTMLElement).blur();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [selectedId]);

  const isFullOffline = Boolean(locErr && geoErr);
  const isAwaitingLocation = !isFullOffline && !observerFix;

  // Filter stops live by filterText
  const filteredStops = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    if (!q) return stops;
    return stops.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.category.toLowerCase().includes(q) ||
        s.address.toLowerCase().includes(q)
    );
  }, [filterText, stops]);

  // Enrich stops with real computed geodesic distance & bearing from observerFix
  const enrichedStops = useMemo(() => {
    return filteredStops.map((s) => {
      const computedDist = observerFix
        ? haversineKm(observerFix.lat, observerFix.lon, s.lat, s.lon)
        : s.distanceKm;
      const bearingDeg = observerFix
        ? initialBearingDeg(observerFix.lat, observerFix.lon, s.lat, s.lon)
        : null;
      return { ...s, distanceKm: computedDist, bearingDeg };
    });
  }, [filteredStops, observerFix]);

  // Clear selection if selected stop disappears
  useEffect(() => {
    if (!selectedId) return;
    if (selectedId === "observer") {
      if (!observerFix) setSelectedId(null);
      return;
    }
    if (!stops.some((s) => s.id === selectedId)) {
      setSelectedId(null);
    }
  }, [observerFix, selectedId, stops]);

  // Selected entity resolution
  const selectedStop = useMemo(
    () => enrichedStops.find((s) => s.id === selectedId) ?? stops.find((s) => s.id === selectedId) ?? null,
    [enrichedStops, selectedId, stops]
  );

  // Fetch OSRM driving route (only if online & NOT local_only) or fallback honestly to Geodesic bearing line
  useEffect(() => {
    if (!observerFix || !selectedStop) {
      setActiveRoute(null);
      return;
    }
    const straightKm = haversineKm(observerFix.lat, observerFix.lon, selectedStop.lat, selectedStop.lon);
    const geodesicFallback: ActiveRoute = {
      targetId: selectedStop.id,
      kind: "geodesic",
      coords: [
        [observerFix.lat, observerFix.lon],
        [selectedStop.lat, selectedStop.lon],
      ],
      distanceKm: straightKm,
      durationMin: null,
    };
    setActiveRoute(geodesicFallback);

    if (tileConfig.localOnly) {
      return;
    }

    let cancelled = false;
    void invoke<any>("geo_route_osrm", {
      fromLat: observerFix.lat,
      fromLon: observerFix.lon,
      toLat: selectedStop.lat,
      toLon: selectedStop.lon,
    })
      .then((res) => {
        if (cancelled) return;
        if (res?.ok && Array.isArray(res.coords) && res.coords.length >= 2) {
          setActiveRoute({
            targetId: selectedStop.id,
            kind: "osrm",
            coords: res.coords,
            distanceKm:
              typeof res.distance_m === "number" ? res.distance_m / 1000 : straightKm,
            durationMin:
              typeof res.duration_s === "number" ? Math.max(1, Math.round(res.duration_s / 60)) : null,
          });
        }
      })
      .catch(() => {
        // Geodesic line remains cleanly labeled as Geodesic (never fake driving route)
      });

    return () => {
      cancelled = true;
    };
  }, [observerFix, selectedStop, tileConfig.localOnly]);

  // Visible Slippy Map tiles + async IPC fetch (strictly gated by tileConfig & online state)
  const tileDisplay = useMemo(() => resolveTileMode(tileConfig, tileStats), [tileConfig, tileStats]);

  const currentTiles = useMemo(() => {
    if (!camera || isFullOffline || tileConfig.tileMode === "local_only") return [];
    return visibleTiles(camera.centerLat, camera.centerLon, camera.zoom, stageSize.w, stageSize.h);
  }, [camera, isFullOffline, stageSize.h, stageSize.w, tileConfig.tileMode]);

  useEffect(() => {
    if (!camera || isFullOffline || tileConfig.tileMode === "local_only") return;
    const myEpoch = tileEpoch;
    let firstBypass = myEpoch > 0 && tileLoadedRef.current.size === 0 && tileInflightRef.current.size === 0;
    for (const t of currentTiles) {
      const cacheKey = `${myEpoch}:${t.key}`;
      if (
        tileLoadedRef.current.has(cacheKey) ||
        tileInflightRef.current.has(cacheKey) ||
        tileFailedRef.current.has(cacheKey)
      ) {
        continue;
      }
      tileInflightRef.current.add(cacheKey);
      const bypassNow = firstBypass;
      firstBypass = false;
      void invoke<any>("geo_fetch_tile", {
        z: t.z,
        x: t.x,
        y: t.y,
        bypassCache: bypassNow,
      })
        .then((res) => {
          tileInflightRef.current.delete(cacheKey);
          if (!mountedRef.current || tileEpochRef.current !== myEpoch) return;
          if (res?.ok && typeof res.data_url === "string") {
            tileLoadedRef.current.add(cacheKey);
            setTileUrls((prev) => (prev[t.key] ? prev : { ...prev, [t.key]: res.data_url }));
            setTileStats((prev) => ({
              loaded: prev.loaded + 1,
              failed: prev.failed,
              attempted: prev.attempted + 1,
            }));
          } else {
            tileFailedRef.current.add(cacheKey);
            setTileStats((prev) => ({
              loaded: prev.loaded,
              failed: prev.failed + 1,
              attempted: prev.attempted + 1,
            }));
          }
        })
        .catch(() => {
          tileInflightRef.current.delete(cacheKey);
          tileFailedRef.current.add(cacheKey);
          if (!mountedRef.current || tileEpochRef.current !== myEpoch) return;
          setTileStats((prev) => ({
            loaded: prev.loaded,
            failed: prev.failed + 1,
            attempted: prev.attempted + 1,
          }));
        });
    }
  }, [camera, currentTiles, isFullOffline, tileConfig.tileMode, tileEpoch]);

  // Age / STALE computation
  const fixAge = useMemo(() => {
    if (!observerFix) {
      return { ageSecs: null, stale: false, label: "—" };
    }
    return computeFixAgeStatus({
      ageSecs: observerFix.ageSecs,
      tsUnix: observerFix.tsUnix,
      nowUnixSec: nowSec,
      freshSecs: observerFix.freshSecs,
      kind: observerFix.kind,
    });
  }, [nowSec, observerFix]);

  // Calibrated graticule & scale bar
  const graticule = useMemo(() => {
    if (!camera) return { stepDeg: 1, parallels: [], meridians: [] };
    return computeGraticule(camera.centerLat, camera.centerLon, camera.zoom, stageSize.w, stageSize.h);
  }, [camera, stageSize.h, stageSize.w]);

  const scaleBar = useMemo(() => {
    if (!camera) return null;
    return computeScaleBar(camera.centerLat, camera.zoom, 108);
  }, [camera]);

  // Accuracy circle radius in pixels (geometrically scaled, with crisp minimum visibility halo)
  const accCircle = useMemo(() => {
    if (!camera || !observerFix || !showAccuracy) return null;
    const rPx = accuracyRadiusPx(observerFix.accuracyM, observerFix.lat, camera.zoom);
    if (rPx === null) return null;
    const pt = latLonToScreenPx(
      observerFix.lat,
      observerFix.lon,
      camera.centerLat,
      camera.centerLon,
      camera.zoom,
      stageSize.w,
      stageSize.h
    );
    return {
      x: pt.x,
      y: pt.y,
      r: Math.max(20, Math.min(340, rPx)),
      exactPx: rPx,
    };
  }, [camera, observerFix, showAccuracy, stageSize.h, stageSize.w]);

  // Project markers + run deterministic de-overlap & label collision avoidance
  const mapLayout = useMemo(() => {
    if (!camera || isFullOffline) {
      return { markers: [], labels: [], clusteredCount: 0 };
    }
    const inputs: MapMarkerInput[] = [];
    if (observerFix) {
      const pt = latLonToScreenPx(
        observerFix.lat,
        observerFix.lon,
        camera.centerLat,
        camera.centerLon,
        camera.zoom,
        stageSize.w,
        stageSize.h
      );
      inputs.push({
        id: "observer",
        name: "Observer Fix",
        category: observerFix.source,
        lat: observerFix.lat,
        lon: observerFix.lon,
        x: pt.x,
        y: pt.y,
        isOrigin: true,
        isSelected: selectedId === "observer",
        distanceKm: 0,
        rank: 0,
      });
    }
    if (showPlaces) {
      enrichedStops.forEach((s, idx) => {
        const pt = latLonToScreenPx(
          s.lat,
          s.lon,
          camera.centerLat,
          camera.centerLon,
          camera.zoom,
          stageSize.w,
          stageSize.h
        );
        inputs.push({
          id: s.id,
          name: s.name,
          category: s.category,
          lat: s.lat,
          lon: s.lon,
          x: pt.x,
          y: pt.y,
          isOrigin: false,
          isSelected: selectedId === s.id,
          distanceKm: s.distanceKm,
          rank: idx + 1,
        });
      });
    }
    return layoutMapMarkers(inputs, stageSize.w, stageSize.h, showLabels);
  }, [camera, enrichedStops, isFullOffline, observerFix, selectedId, showLabels, showPlaces, stageSize.h, stageSize.w]);

  // Screen polylines for track & active route
  const sessionTrackPath = useMemo(() => {
    if (!camera || !showTrack || sessionTrack.length < 2) return "";
    return sessionTrack
      .map((pt, i) => {
        const sc = latLonToScreenPx(
          pt.lat,
          pt.lon,
          camera.centerLat,
          camera.centerLon,
          camera.zoom,
          stageSize.w,
          stageSize.h
        );
        return `${i === 0 ? "M" : "L"}${sc.x.toFixed(1)},${sc.y.toFixed(1)}`;
      })
      .join(" ");
  }, [camera, sessionTrack, showTrack, stageSize.h, stageSize.w]);

  const activeRoutePath = useMemo(() => {
    if (!camera || !showTrack || !activeRoute || activeRoute.coords.length < 2) return "";
    return activeRoute.coords
      .map(([lat, lon], i) => {
        const sc = latLonToScreenPx(
          lat,
          lon,
          camera.centerLat,
          camera.centerLon,
          camera.zoom,
          stageSize.w,
          stageSize.h
        );
        return `${i === 0 ? "M" : "L"}${sc.x.toFixed(1)},${sc.y.toFixed(1)}`;
      })
      .join(" ");
  }, [activeRoute, camera, showTrack, stageSize.h, stageSize.w]);

  // Table rows (Observer fix + filtered places)
  interface TableRowItem {
    id: string;
    isOrigin: boolean;
    name: string;
    subtitle: string;
    category: string;
    lat: number;
    lon: number;
    distanceKm: number | null;
    bearingDeg: number | null;
    accuracyM: number | null;
    ageSecs: number | null;
    statusLabel: string;
  }

  const tableRows = useMemo(() => {
    const rows: TableRowItem[] = [];
    const q = filterText.trim().toLowerCase();
    if (observerFix) {
      const obsMatches =
        !q ||
        "observer fix".includes(q) ||
        observerFix.source.toLowerCase().includes(q) ||
        observerFix.label.toLowerCase().includes(q);
      if (obsMatches) {
        rows.push({
          id: "observer",
          isOrigin: true,
          name: "Observer Fix",
          subtitle: observerFix.label,
          category: observerFix.source,
          lat: observerFix.lat,
          lon: observerFix.lon,
          distanceKm: 0,
          bearingDeg: null,
          accuracyM: observerFix.accuracyM,
          ageSecs: fixAge.ageSecs,
          statusLabel: fixAge.stale ? `STALE · ${fixAge.label}` : fixAge.label,
        });
      }
    }
    for (const s of enrichedStops) {
      rows.push({
        id: s.id,
        isOrigin: false,
        name: s.name,
        subtitle: s.address || s.source,
        category: s.category,
        lat: s.lat,
        lon: s.lon,
        distanceKm: s.distanceKm,
        bearingDeg: s.bearingDeg,
        accuracyM: null,
        ageSecs: null,
        statusLabel: s.openNow === true ? "Open" : s.openNow === false ? "Closed" : "—",
      });
    }
    const mult = sortDir === "asc" ? 1 : -1;
    rows.sort((a, b) => {
      switch (sortKey) {
        case "name":
          return a.name.localeCompare(b.name) * mult;
        case "category":
          return a.category.localeCompare(b.category) * mult;
        case "coords":
          return (a.lat - b.lat || a.lon - b.lon) * mult;
        case "distance": {
          const da = a.distanceKm ?? Number.POSITIVE_INFINITY;
          const db = b.distanceKm ?? Number.POSITIVE_INFINITY;
          return (da - db) * mult;
        }
        case "accuracy": {
          const aa = a.accuracyM ?? Number.POSITIVE_INFINITY;
          const ab = b.accuracyM ?? Number.POSITIVE_INFINITY;
          return (aa - ab) * mult;
        }
        case "age": {
          const ga = a.ageSecs ?? Number.POSITIVE_INFINITY;
          const gb = b.ageSecs ?? Number.POSITIVE_INFINITY;
          return (ga - gb) * mult;
        }
      }
    });
    return rows;
  }, [enrichedStops, filterText, fixAge.ageSecs, fixAge.label, fixAge.stale, observerFix, sortDir, sortKey]);

  const toggleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortKey(key);
      setSortDir("asc");
    }
  };

  // Camera controls
  const zoomBy = (delta: number) => {
    setCamera((prev) => (prev ? { ...prev, zoom: clampZoom(prev.zoom + delta) } : prev));
  };

  const handleFitBounds = () => {
    const pts: Array<{ lat: number; lon: number }> = [];
    if (observerFix) pts.push({ lat: observerFix.lat, lon: observerFix.lon });
    for (const s of enrichedStops) pts.push({ lat: s.lat, lon: s.lon });
    const fit = fitBoundsView(pts, stageSize.w, stageSize.h, 76);
    if (fit) {
      setCamera(fit);
      setCursorCoords(null);
    }
  };

  const handleRecenter = () => {
    if (!observerFix) return;
    setCamera((prev) => ({
      centerLat: observerFix.lat,
      centerLon: observerFix.lon,
      zoom: prev ? Math.max(prev.zoom, 14) : 14,
    }));
    setCursorCoords(null);
  };

  const handleCenterOnSelected = () => {
    if (selectedId === "observer" && observerFix) {
      setCamera({ centerLat: observerFix.lat, centerLon: observerFix.lon, zoom: 15 });
      setCursorCoords(null);
      setViewMode("map");
      return;
    }
    if (selectedStop) {
      setCamera({ centerLat: selectedStop.lat, centerLon: selectedStop.lon, zoom: 15 });
      setCursorCoords(null);
      setViewMode("map");
    }
  };

  const handleGeoFindSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const q = filterText.trim();
    if (!q || searchBusy || isFullOffline || !observerFix) return;
    setSearchBusy(true);
    setSearchNotice(null);
    try {
      const res = await invoke<any>("hive_pane_action", {
        action: "geo_find",
        args: { query: q },
      });
      if (res?.ok && (Array.isArray(res?.stops) && res.stops.length > 0 || isUsableFixCoord(res?.lat, res?.lon))) {
        const parsed = parseGeoStops(res);
        setStops(parsed.stops);
        setGeoQuery(parsed.query || q);
        setGeoSource(parsed.source || "geo_find");
        setGeoErr(null);
        setFilterText("");
        const pts = parsed.stops.map((s) => ({ lat: s.lat, lon: s.lon }));
        if (observerFix) pts.unshift({ lat: observerFix.lat, lon: observerFix.lon });
        const fit = fitBoundsView(pts, stageSize.w, stageSize.h, 76);
        if (fit) setCamera(fit);
      } else {
        setSearchNotice(String(res?.error || `No nearby places found for "${q}"`));
      }
    } catch (err) {
      setSearchNotice(`GeoRadar search failed: ${String(err)}`);
    } finally {
      setSearchBusy(false);
    }
  };

  // Pointer drag pan & wheel zoom
  const onStagePointerDown = (ev: React.PointerEvent<HTMLDivElement>) => {
    if (!camera || ev.button !== 0) return;
    const target = ev.target as HTMLElement | null;
    if (target?.closest("[data-geo-interactive]")) return;
    dragRef.current = {
      pointerId: ev.pointerId,
      startX: ev.clientX,
      startY: ev.clientY,
      startCenterLat: camera.centerLat,
      startCenterLon: camera.centerLon,
      zoom: camera.zoom,
      moved: false,
    };
    setIsDragging(true);
    try {
      ev.currentTarget.setPointerCapture(ev.pointerId);
    } catch {
      // Synthetic pointer events in WebDriver may not have active pointerId
    }
  };

  const onStagePointerMove = (ev: React.PointerEvent<HTMLDivElement>) => {
    if (!camera || !stageRef.current) return;
    const rect = stageRef.current.getBoundingClientRect();
    const localX = ev.clientX - rect.left;
    const localY = ev.clientY - rect.top;
    if (localX >= 0 && localY >= 0 && localX <= rect.width && localY <= rect.height) {
      setCursorCoords(
        screenPxToLatLon(localX, localY, camera.centerLat, camera.centerLon, camera.zoom, stageSize.w, stageSize.h)
      );
    }
    const drag = dragRef.current;
    if (!drag) return;
    const dx = ev.clientX - drag.startX;
    const dy = ev.clientY - drag.startY;
    if (Math.hypot(dx, dy) > 3) drag.moved = true;
    const startWorld = latLonToWorldPx(drag.startCenterLat, drag.startCenterLon, drag.zoom);
    const nextCenter = worldPxToLatLon(startWorld.wx - dx, startWorld.wy - dy, drag.zoom);
    setCamera({ centerLat: nextCenter.lat, centerLon: nextCenter.lon, zoom: drag.zoom });
  };

  const onStagePointerUp = (ev: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    dragRef.current = null;
    setIsDragging(false);
    try {
      if (ev.currentTarget.hasPointerCapture(ev.pointerId)) {
        ev.currentTarget.releasePointerCapture(ev.pointerId);
      }
    } catch {
      // ignore
    }
    if (drag && !drag.moved) {
      const target = ev.target as HTMLElement | null;
      if (!target?.closest("[data-geo-interactive]")) {
        setSelectedId(null);
      }
    }
  };

  const onStageWheel = (ev: React.WheelEvent<HTMLDivElement>) => {
    if (!camera) return;
    ev.preventDefault();
    const step = ev.deltaY < 0 ? 1 : -1;
    zoomBy(step);
  };

  const handleMarkerClick = (m: PlacedMapMarker) => {
    if (m.clusterCount > 1) {
      // Zoom cleanly into cluster
      setCamera((prev) => ({
        centerLat: m.lat,
        centerLon: m.lon,
        zoom: clampZoom((prev?.zoom ?? 14) + 2),
      }));
      return;
    }
    setSelectedId(m.id);
    setCopiedKey(null);
    setCopyErr(null);
  };

  const handleCopyCoords = async (lat: number, lon: number, key = "coords") => {
    const text = `${lat.toFixed(6)}, ${lon.toFixed(6)}`;
    setCopyErr(null);
    try {
      await copyTextNative(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 2000);
    } catch (e) {
      setCopyErr(String(e));
    }
  };

  // Pane header status & subtitle (honest semantics matching dot color)
  const isCanvasStandby = isAwaitingLocation && stops.length === 0;
  const paneStatus: PaneStatus = isFullOffline
    ? "error"
    : !observerFix
      ? "warn"
      : fixAge.stale || Boolean(geoErr) || Boolean(locErr) || tileDisplay.activeMode === "graticule_offline"
        ? "warn"
        : "live";

  const paneStatusLabel = isFullOffline
    ? "OFFLINE"
    : !observerFix
      ? "AWAITING FIX"
      : fixAge.stale
        ? "STALE FIX"
        : Boolean(geoErr) || Boolean(locErr)
          ? "DEGRADED"
          : tileDisplay.activeMode === "graticule_offline"
            ? "GRATICULE"
            : "LIVE FIX";

  const paneSubtitle = isFullOffline
    ? "Hive telemetry unreachable"
    : geoQuery
      ? `Query: ${geoQuery} · Updated ${formatClock(lastUpdatedMs)}`
      : `Updated ${formatClock(lastUpdatedMs)}`;

  // Layer availability flags (zero dead toggles; map layers disabled in Table & Awaiting Standby views)
  const mapViewActive = viewMode === "map" && !isFullOffline && !isCanvasStandby;
  const hasAccuracyData = Boolean(observerFix && observerFix.accuracyM !== null && observerFix.accuracyM > 0);
  const hasTrackData = Boolean(observerFix) && (sessionTrack.length >= 2 || Boolean(activeRoute));
  const hasPlacesData = stops.length > 0;
  const hasAnyPlotData = Boolean(observerFix || stops.length > 0);
  const effectiveShowGrid = showGrid || !tileDisplay.showTiles;
  const gridLockedOn = mapViewActive && hasAnyPlotData && !tileDisplay.showTiles;

  // Partial error message (strictly backend API errors; tile fallback lives cleanly in bottom-right chip without 3x duplication)
  const partialMessages: string[] = [];
  if (!isFullOffline) {
    if (locErr) partialMessages.push(`Location feed error: ${sanitizeFeedError(locErr)}`);
    if (geoErr) partialMessages.push(`Places feed error: ${sanitizeFeedError(geoErr)}`);
    if (searchNotice) partialMessages.push(searchNotice);
  }
  const partialBannerText = partialMessages.join(" · ");
  const loadedTileCount = currentTiles.filter((t) => Boolean(tileUrls[t.key])).length;

  // Inspector data
  const inspectorOpen =
    !isFullOffline &&
    ((selectedId === "observer" && observerFix !== null) || selectedStop !== null);

  const renderSortIcon = (key: SortKey) => {
    if (sortKey !== key) return <ArrowUpDown size={11} className="mem-sort-idle" />;
    return sortDir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />;
  };

  return (
    <PaneShell
      title="BUTTERSAUCE · GEO MAP"
      subtitle={paneSubtitle}
      status={paneStatus}
      statusLabel={paneStatusLabel}
      headerActions={
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <div className="geo-segmented" role="tablist" aria-label="GeoMap View Mode">
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "map"}
              data-testid="geo-mode-map"
              className={`geo-seg-btn${viewMode === "map" ? " active" : ""}`}
              onClick={() => setViewMode("map")}
              disabled={isFullOffline}
            >
              <MapIcon size={12} /> Map
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "table"}
              data-testid="geo-mode-table"
              className={`geo-seg-btn${viewMode === "table" ? " active" : ""}`}
              onClick={() => setViewMode("table")}
              disabled={isFullOffline}
              title={
                observerFix
                  ? `Table view (1 fix + ${enrichedStops.length} places)`
                  : `Table view (${enrichedStops.length} places)`
              }
            >
              <Table2 size={12} /> {isFullOffline ? "Table" : `Table (${tableRows.length})`}
            </button>
          </div>
          <button
            type="button"
            data-testid="geo-refresh"
            className="geo-ui-btn"
            onClick={() => void refreshAll({ resetTiles: true })}
            disabled={refreshing}
            title="Refresh GPS fix, places, and basemap tiles"
          >
            <RefreshCw size={12} className={refreshing ? "spin" : ""} />
            {refreshing ? "Refreshing…" : "Refresh"}
          </button>
        </div>
      }
    >
      <div className="geo-workbench" data-testid="geo-workbench">
        {/* Single-row slim telemetry KPI strip */}
        <section className="geo-metrics-bar" aria-label="Location Telemetry">
          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Observer Fix</span>
              {!isFullOffline && observerFix && fixAge.stale && (
                <span className="geo-stale-badge" data-testid="geo-stale-badge">
                  STALE
                </span>
              )}
            </div>
            <div
              className={`geo-metric-val${isFullOffline || !observerFix ? " muted" : ""}`}
              data-testid="geo-metric-coords"
            >
              {isFullOffline
                ? "—"
                : observerFix
                  ? formatLatLon(observerFix.lat, observerFix.lon, 4)
                  : "Awaiting fix"}
            </div>
            <div className="geo-metric-sub" data-testid="geo-metric-source">
              {isFullOffline
                ? "—"
                : observerFix
                  ? `${formatCategoryLabel(observerFix.source)} · ${fixAge.stale ? "stale" : "live"}`
                  : "No GNSS / iPhone fix"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Accuracy / Alt</span>
            </div>
            <div
              className={`geo-metric-val${isFullOffline || !observerFix ? " muted" : ""}`}
              data-testid="geo-metric-accuracy"
            >
              {isFullOffline || !observerFix ? "—" : formatAccuracy(observerFix.accuracyM)}
            </div>
            <div className="geo-metric-sub" data-testid="geo-metric-altitude">
              {isFullOffline || !observerFix
                ? "—"
                : `Alt ${formatAltitude(observerFix.altitudeM)}`}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Fix Age</span>
            </div>
            <div
              className={`geo-metric-val${isFullOffline || !observerFix ? " muted" : fixAge.stale ? " warn" : ""
                }`}
              data-testid="geo-metric-age"
            >
              {isFullOffline || !observerFix ? "—" : fixAge.label}
            </div>
            <div className="geo-metric-sub">
              {isFullOffline || !observerFix ? "—" : `Fresh ≤ ${observerFix.freshSecs}s`}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Places</span>
            </div>
            <div
              className={`geo-metric-val${isFullOffline ? " muted" : ""}`}
              data-testid="geo-metric-places"
            >
              {isFullOffline
                ? "—"
                : filterText.trim()
                  ? `${filteredStops.length} / ${stops.length}`
                  : `${stops.length} ${stops.length === 1 ? "place" : "places"}`}
            </div>
            <div className="geo-metric-sub" data-testid="geo-metric-geo-source">
              {isFullOffline
                ? "—"
                : geoSource
                  ? `${formatCategoryLabel(geoSource)}${observerFix && sessionTrack.length >= 2 ? ` · ${sessionTrack.length} pts` : ""
                  }`
                  : observerFix && sessionTrack.length >= 2
                    ? `${sessionTrack.length} track pts`
                    : "No places cached"}
            </div>
          </div>

          <div className="geo-metric-tile">
            <div className="geo-metric-top">
              <span className="geo-metric-label">Basemap</span>
            </div>
            <div
              className={`geo-metric-val${isFullOffline || isCanvasStandby
                ? " muted"
                : !tileDisplay.showTiles
                  ? " warn"
                  : ""
                }`}
              data-testid="geo-metric-basemap"
            >
              {isFullOffline ? "—" : isCanvasStandby ? "Standby" : tileDisplay.badgeLabel}
            </div>
            <div className="geo-metric-sub" data-testid="geo-metric-attrib">
              {isFullOffline
                ? "—"
                : isCanvasStandby
                  ? "Awaiting map bounds"
                  : tileDisplay.showTiles
                    ? `${loadedTileCount} / ${currentTiles.length} tiles · Z${camera ? Math.round(camera.zoom) : "—"}`
                    : tileDisplay.activeMode === "graticule_local"
                      ? "Local-only graticule"
                      : "Tiles unavailable"}
            </div>
          </div>
        </section>

        {/* Single-row control toolbar */}
        <section
          className={`geo-toolbar${isFullOffline ? " mem-offline-dim" : ""}`}
          aria-label="Map Controls"
        >
          <div className="geo-layer-group" role="group" aria-label="Map Layers">
            <button
              type="button"
              data-testid="geo-layer-grid"
              className={`geo-ui-btn${gridLockedOn ? " locked-active" : mapViewActive && effectiveShowGrid ? " active" : ""
                }`}
              onClick={() => setShowGrid((v) => !v)}
              disabled={!mapViewActive || !hasAnyPlotData || !tileDisplay.showTiles}
              title={
                !mapViewActive
                  ? "Map layer controls apply in Map view"
                  : !tileDisplay.showTiles
                    ? "Calibrated graticule locked ON while tiles are offline"
                    : "Toggle lat/lon graticule grid"
              }
            >
              <Grid3X3 size={12} /> Grid
            </button>
            <button
              type="button"
              data-testid="geo-layer-accuracy"
              className={`geo-ui-btn${mapViewActive && showAccuracy && hasAccuracyData ? " active" : ""}`}
              onClick={() => setShowAccuracy((v) => !v)}
              disabled={!mapViewActive || !hasAccuracyData}
              title={hasAccuracyData ? "Toggle metric accuracy circle" : "No accuracy_m reported"}
            >
              <Crosshair size={12} /> Accuracy
            </button>
            <button
              type="button"
              data-testid="geo-layer-track"
              className={`geo-ui-btn${mapViewActive && showTrack && hasTrackData ? " active" : ""}`}
              onClick={() => setShowTrack((v) => !v)}
              disabled={!mapViewActive || !hasTrackData}
              title={hasTrackData ? "Toggle track / route overlay" : "No track or selected route"}
            >
              <Route size={12} /> Track
            </button>
            <button
              type="button"
              data-testid="geo-layer-places"
              className={`geo-ui-btn${mapViewActive && showPlaces && hasPlacesData ? " active" : ""}`}
              onClick={() => setShowPlaces((v) => !v)}
              disabled={!mapViewActive || !hasPlacesData}
              title={hasPlacesData ? "Toggle place markers" : "No places loaded"}
            >
              <Layers size={12} /> Places
            </button>
            <button
              type="button"
              data-testid="geo-layer-labels"
              className={`geo-ui-btn${mapViewActive && showLabels && hasAnyPlotData ? " active" : ""}`}
              onClick={() => setShowLabels((v) => !v)}
              disabled={!mapViewActive || !hasAnyPlotData}
              title="Toggle collision-free marker labels"
            >
              <Tag size={12} /> Labels
            </button>
          </div>

          <form className="geo-search-form" onSubmit={(e) => void handleGeoFindSubmit(e)}>
            <div className="geo-search-wrap">
              <Search size={12} className="geo-search-icon" />
              <input
                ref={searchInputRef}
                type="text"
                data-testid="geo-search-input"
                className="geo-search-input"
                value={filterText}
                onChange={(e) => setFilterText(e.target.value)}
                placeholder="Filter places or find nearby (/)…"
                disabled={isFullOffline || searchBusy}
                aria-label="Filter or find nearby places"
              />
              {filterText && (
                <button
                  type="button"
                  data-testid="geo-search-clear"
                  className="geo-search-clear"
                  onClick={() => {
                    setFilterText("");
                    setSearchNotice(null);
                  }}
                  aria-label="Clear filter"
                >
                  <X size={12} />
                </button>
              )}
            </div>
            <button
              type="submit"
              data-testid="geo-search-submit"
              className="geo-ui-btn primary"
              disabled={isFullOffline || !observerFix || !filterText.trim() || searchBusy}
              title={
                !observerFix
                  ? "Live GPS fix required for nearby GeoRadar search"
                  : "Query GeoRadar for nearby places"
              }
            >
              {searchBusy ? "Finding…" : "Find"}
            </button>
          </form>

          <div className="geo-cam-group" role="group" aria-label="Viewport Controls">
            <button
              type="button"
              data-testid="geo-zoom-out"
              className="geo-ui-btn icon-only"
              onClick={() => zoomBy(-1)}
              disabled={isFullOffline || !camera || viewMode !== "map"}
              title="Zoom out"
              aria-label="Zoom out"
            >
              <Minus size={12} />
            </button>
            <span
              className={`geo-zoom-readout${isFullOffline || !mapViewActive ? " muted" : ""}`}
              data-testid="geo-zoom-readout"
            >
              {isFullOffline || !camera || isCanvasStandby ? "—" : `Z${Math.round(camera.zoom)}`}
            </span>
            <button
              type="button"
              data-testid="geo-zoom-in"
              className="geo-ui-btn icon-only"
              onClick={() => zoomBy(1)}
              disabled={isFullOffline || !camera || viewMode !== "map"}
              title="Zoom in"
              aria-label="Zoom in"
            >
              <Plus size={12} />
            </button>
            <button
              type="button"
              data-testid="geo-fit"
              className="geo-ui-btn"
              onClick={handleFitBounds}
              disabled={isFullOffline || !hasAnyPlotData || viewMode !== "map"}
              title="Fit all plotted points in view"
            >
              <Maximize2 size={12} /> Fit
            </button>
            <button
              type="button"
              data-testid="geo-recenter"
              className="geo-ui-btn"
              onClick={handleRecenter}
              disabled={isFullOffline || !observerFix || viewMode !== "map"}
              title="Recenter map on observer fix"
            >
              <Compass size={12} /> Recenter
            </button>
          </div>
        </section>

        {/* Partial feed error banner (suppressed completely in full offline state) */}
        {partialBannerText && (
          <div className="geo-partial-banner" data-testid="geo-partial-banner" role="status">
            <span className="geo-partial-text">
              <AlertTriangle size={13} style={{ flexShrink: 0 }} />
              <span>{partialBannerText}</span>
            </span>
            <button
              type="button"
              data-testid="geo-partial-retry"
              className="geo-ui-btn"
              onClick={() => void refreshAll({ resetTiles: true })}
            >
              Retry
            </button>
          </div>
        )}

        {/* Main Workspace: Map/Table + optional Inspector */}
        <div className={`geo-workspace${inspectorOpen ? " with-inspector" : ""}`}>
          <div className="geo-main-panel">
            {isFullOffline ? (
              <div className="mem-empty-state" data-testid="geo-state-offline">
                <WifiOff size={24} color="#ef4444" />
                <div className="mem-empty-title">GeoMap telemetry offline</div>
                <div className="mem-empty-desc">
                  Could not reach the Hive location or GeoRadar services. Verify{" "}
                  <code className="geo-inline-code">buttersauce-hive</code> is running and retry.
                </div>
                <button
                  type="button"
                  data-testid="geo-offline-retry"
                  className="geo-ui-btn primary"
                  onClick={() => void refreshAll({ resetTiles: true, refitCamera: true })}
                >
                  <RefreshCw size={12} /> Retry Connection
                </button>
                <details className="mem-diag-details">
                  <summary>Technical diagnostics</summary>
                  <pre className="mem-diag-pre">
                    {[locErr ? `GET /location -> ${locErr}` : null, geoErr ? `GET /api/hive/geo/last -> ${geoErr}` : null]
                      .filter(Boolean)
                      .join("\n")}
                  </pre>
                </details>
              </div>
            ) : loading ? (
              <div className="mem-skeleton" data-testid="geo-state-loading">
                <div className="mem-skel-bar" style={{ width: "42%" }} />
                <div className="mem-skel-bar" style={{ width: "76%" }} />
                <div className="mem-skel-bar" style={{ width: "58%" }} />
              </div>
            ) : isAwaitingLocation && stops.length === 0 ? (
              <div className="mem-empty-state" data-testid="geo-state-awaiting">
                <Navigation size={24} color="#f59e0b" />
                <div className="mem-empty-title">Awaiting Location Fix</div>
                <div className="mem-empty-desc">
                  {locSpeak ||
                    "No GNSS or iPhone location fix is active. BUTTERSAUCE will not substitute a default city or plot Null Island (0°, 0°)."}
                </div>
                <button
                  type="button"
                  data-testid="geo-awaiting-refresh"
                  className="geo-ui-btn primary"
                  onClick={() => void refreshAll({ refitCamera: true })}
                >
                  <RefreshCw size={12} /> Check Location
                </button>
              </div>
            ) : viewMode === "table" ? (
              <div className="geo-table-wrap" data-testid="geo-places-table-wrap">
                <table className="geo-table" data-testid="geo-places-table">
                  <colgroup>
                    <col style={{ width: "26%" }} />
                    <col style={{ width: "14%" }} />
                    <col style={{ width: "22%" }} />
                    <col style={{ width: "16%" }} />
                    <col style={{ width: "10%" }} />
                    <col style={{ width: "12%" }} />
                  </colgroup>
                  <thead>
                    <tr>
                      <th>
                        <button
                          type="button"
                          data-testid="geo-sort-name"
                          className={`mem-sort-btn${sortKey === "name" ? " active" : ""}`}
                          onClick={() => toggleSort("name")}
                        >
                          Name {renderSortIcon("name")}
                        </button>
                      </th>
                      <th>
                        <button
                          type="button"
                          data-testid="geo-sort-category"
                          className={`mem-sort-btn${sortKey === "category" ? " active" : ""}`}
                          onClick={() => toggleSort("category")}
                        >
                          Source / Type {renderSortIcon("category")}
                        </button>
                      </th>
                      <th>
                        <button
                          type="button"
                          data-testid="geo-sort-coords"
                          className={`mem-sort-btn${sortKey === "coords" ? " active" : ""}`}
                          onClick={() => toggleSort("coords")}
                        >
                          Coordinates {renderSortIcon("coords")}
                        </button>
                      </th>
                      <th className="num">
                        <button
                          type="button"
                          data-testid="geo-sort-distance"
                          className={`mem-sort-btn num${sortKey === "distance" ? " active" : ""}`}
                          onClick={() => toggleSort("distance")}
                        >
                          Dist / Brg {renderSortIcon("distance")}
                        </button>
                      </th>
                      <th className="num">
                        <button
                          type="button"
                          data-testid="geo-sort-accuracy"
                          className={`mem-sort-btn num${sortKey === "accuracy" ? " active" : ""}`}
                          onClick={() => toggleSort("accuracy")}
                        >
                          Accuracy {renderSortIcon("accuracy")}
                        </button>
                      </th>
                      <th className="num">
                        <button
                          type="button"
                          data-testid="geo-sort-age"
                          className={`mem-sort-btn num${sortKey === "age" ? " active" : ""}`}
                          onClick={() => toggleSort("age")}
                        >
                          Age / State {renderSortIcon("age")}
                        </button>
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {tableRows.length === 0 ? (
                      <tr>
                        <td colSpan={6} style={{ textAlign: "center", padding: 24, color: "#94a3b8" }}>
                          No places match &ldquo;{filterText}&rdquo;
                        </td>
                      </tr>
                    ) : (
                      tableRows.map((row) => {
                        const isSel = selectedId === row.id;
                        const dotColor = categoryColor(row.category, row.isOrigin, fixAge.stale);
                        return (
                          <tr
                            key={row.id}
                            data-testid={`geo-row-${row.id}`}
                            className={isSel ? "selected" : ""}
                            onClick={() => setSelectedId(row.id)}
                          >
                            <td className="mem-cell-main">
                              <div className="mem-cell-title">{row.name}</div>
                              <div className="mem-cell-snippet">{row.subtitle || "—"}</div>
                            </td>
                            <td>
                              <span className="geo-cat-badge">
                                <span className="geo-cat-dot" style={{ background: dotColor }} />
                                {row.isOrigin
                                  ? `FIX · ${formatCategoryLabel(row.category)}`
                                  : formatCategoryLabel(row.category)}
                              </span>
                            </td>
                            <td className="mem-mono mem-tabular">
                              {formatLatLon(row.lat, row.lon, 4)}
                            </td>
                            <td className="mem-mono mem-tabular mem-num">
                              {row.isOrigin
                                ? "0 m · Origin"
                                : row.distanceKm !== null
                                  ? `${formatDistance(row.distanceKm)}${row.bearingDeg !== null ? ` · ${formatBearing(row.bearingDeg)}` : ""
                                  }`
                                  : "—"}
                            </td>
                            <td className="mem-mono mem-tabular mem-num">
                              {formatAccuracy(row.accuracyM)}
                            </td>
                            <td className="mem-mono mem-tabular mem-num">{row.statusLabel}</td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            ) : (
              <div
                ref={stageRef}
                data-testid="geo-map-stage"
                className={`geo-map-stage${isDragging ? " dragging" : ""}`}
                onPointerDown={onStagePointerDown}
                onPointerMove={onStagePointerMove}
                onPointerUp={onStagePointerUp}
                onPointerLeave={() => setCursorCoords(null)}
                onMouseLeave={() => setCursorCoords(null)}
                onWheel={onStageWheel}
              >
                {/* Slippy Map raster tile layer (only when tiles active & loaded — zero grey broken boxes) */}
                {tileDisplay.showTiles && (
                  <div
                    className={`geo-tile-layer${tileConfig.darkTiles ? "" : " invert-dark"}`}
                    data-testid="geo-tile-layer"
                  >
                    {currentTiles.map((t) => {
                      const src = tileUrls[t.key];
                      if (!src) return null;
                      return (
                        <img
                          key={t.key}
                          src={src}
                          alt=""
                          className="geo-tile-img"
                          style={{
                            left: `${t.screenX}px`,
                            top: `${t.screenY}px`,
                            width: `${t.sizePx + 0.6}px`,
                            height: `${t.sizePx + 0.6}px`,
                          }}
                        />
                      );
                    })}
                  </div>
                )}

                {/* Precision vector SVG overlay: Graticule, Accuracy Circle, Track/Route, Markers, Labels */}
                <svg
                  className="geo-svg-overlay"
                  width={stageSize.w}
                  height={stageSize.h}
                  viewBox={`0 0 ${stageSize.w} ${stageSize.h}`}
                  data-testid="geo-svg-overlay"
                >
                  {/* Calibrated lat/lon graticule */}
                  {effectiveShowGrid && (
                    <g data-testid="geo-grid-layer" pointerEvents="none">
                      {graticule.parallels.map((p) => (
                        <g key={`lat-${p.value}`}>
                          <line
                            x1={0}
                            y1={p.pos}
                            x2={stageSize.w}
                            y2={p.pos}
                            stroke={
                              tileDisplay.showTiles
                                ? "rgba(148, 163, 184, 0.16)"
                                : "rgba(148, 163, 184, 0.22)"
                            }
                            strokeWidth={1}
                            strokeDasharray={tileDisplay.showTiles ? "3 4" : undefined}
                          />
                          {p.showLabel && (
                            <>
                              <rect
                                x={6}
                                y={p.pos - 9}
                                width={58}
                                height={15}
                                rx={3}
                                fill="var(--geo-pill-bg)"
                              />
                              <text
                                x={35}
                                y={p.pos + 2}
                                textAnchor="middle"
                                fill="#94a3b8"
                                fontFamily="var(--font-mono)"
                                fontSize={9.5}
                              >
                                {p.label}
                              </text>
                            </>
                          )}
                        </g>
                      ))}
                      {graticule.meridians.map((m) => (
                        <g key={`lon-${m.value}`}>
                          <line
                            x1={m.pos}
                            y1={0}
                            x2={m.pos}
                            y2={stageSize.h}
                            stroke={
                              tileDisplay.showTiles
                                ? "rgba(148, 163, 184, 0.16)"
                                : "rgba(148, 163, 184, 0.22)"
                            }
                            strokeWidth={1}
                            strokeDasharray={tileDisplay.showTiles ? "3 4" : undefined}
                          />
                          {m.showLabel && (
                            <>
                              <rect
                                x={m.pos - 28}
                                y={5}
                                width={56}
                                height={15}
                                rx={3}
                                fill="var(--geo-pill-bg)"
                              />
                              <text
                                x={m.pos}
                                y={15.5}
                                textAnchor="middle"
                                fill="#94a3b8"
                                fontFamily="var(--font-mono)"
                                fontSize={9.5}
                              >
                                {m.label}
                              </text>
                            </>
                          )}
                        </g>
                      ))}
                    </g>
                  )}

                  {/* Metric accuracy radius circle */}
                  {accCircle && (
                    <g data-testid="geo-accuracy-layer" pointerEvents="none">
                      <circle
                        cx={accCircle.x}
                        cy={accCircle.y}
                        r={accCircle.r}
                        fill={fixAge.stale ? "rgba(245, 158, 11, 0.16)" : "rgba(56, 189, 248, 0.16)"}
                        stroke={fixAge.stale ? "rgba(245, 158, 11, 0.84)" : "rgba(56, 189, 248, 0.84)"}
                        strokeWidth={1.6}
                        strokeDasharray="4 3"
                      />
                    </g>
                  )}

                  {/* Real session track & active route */}
                  {showTrack && (sessionTrackPath || activeRoutePath) && (
                    <g data-testid="geo-track-layer" pointerEvents="none">
                      {sessionTrackPath && (
                        <path
                          d={sessionTrackPath}
                          fill="none"
                          stroke="#38bdf8"
                          strokeOpacity={0.65}
                          strokeWidth={2}
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      )}
                      {activeRoutePath && (
                        <path
                          d={activeRoutePath}
                          fill="none"
                          stroke={activeRoute?.kind === "osrm" ? "#38bdf8" : "#7dd3fc"}
                          strokeOpacity={activeRoute?.kind === "osrm" ? 0.92 : 0.72}
                          strokeWidth={activeRoute?.kind === "osrm" ? 2.6 : 1.7}
                          strokeDasharray={activeRoute?.kind === "osrm" ? undefined : "5 4"}
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      )}
                    </g>
                  )}

                  {/* Displaced marker tethers */}
                  <g pointerEvents="none">
                    {mapLayout.markers
                      .filter((m) => m.tethered)
                      .map((m) => (
                        <line
                          key={`tether-${m.id}`}
                          x1={m.x}
                          y1={m.y}
                          x2={m.drawX}
                          y2={m.drawY}
                          stroke="rgba(148, 163, 184, 0.55)"
                          strokeWidth={1}
                        />
                      ))}
                  </g>

                  {/* Markers (Observer beacon + Place pins + Clusters) */}
                  <g data-testid="geo-markers-layer">
                    {mapLayout.markers.map((m) => {
                      const fill = categoryColor(m.category, m.isOrigin, fixAge.stale);
                      if (m.isOrigin) {
                        return (
                          <g
                            key={m.id}
                            data-testid="geo-marker-observer"
                            data-geo-marker={m.id}
                            data-geo-interactive="1"
                            style={{ cursor: "pointer" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              handleMarkerClick(m);
                            }}
                          >
                            {m.isSelected && (
                              <circle
                                cx={m.drawX}
                                cy={m.drawY}
                                r={m.radius + 5}
                                fill="none"
                                stroke="#f8fafc"
                                strokeWidth={2}
                              />
                            )}
                            <circle
                              cx={m.drawX}
                              cy={m.drawY}
                              r={m.radius}
                              fill="var(--bg-canvas)"
                              stroke={fill}
                              strokeWidth={2.2}
                            />
                            <circle cx={m.drawX} cy={m.drawY} r={3.6} fill={fill} />
                            <line
                              x1={m.drawX - 13}
                              y1={m.drawY}
                              x2={m.drawX - 7}
                              y2={m.drawY}
                              stroke={fill}
                              strokeWidth={1.4}
                            />
                            <line
                              x1={m.drawX + 7}
                              y1={m.drawY}
                              x2={m.drawX + 13}
                              y2={m.drawY}
                              stroke={fill}
                              strokeWidth={1.4}
                            />
                            <line
                              x1={m.drawX}
                              y1={m.drawY - 13}
                              x2={m.drawX}
                              y2={m.drawY - 7}
                              stroke={fill}
                              strokeWidth={1.4}
                            />
                            <line
                              x1={m.drawX}
                              y1={m.drawY + 7}
                              x2={m.drawX}
                              y2={m.drawY + 13}
                              stroke={fill}
                              strokeWidth={1.4}
                            />
                          </g>
                        );
                      }

                      if (m.clusterCount > 1) {
                        return (
                          <g
                            key={m.id}
                            data-testid={`geo-cluster-${m.id}`}
                            data-geo-marker={m.id}
                            data-geo-interactive="1"
                            style={{ cursor: "pointer" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              handleMarkerClick(m);
                            }}
                          >
                            <circle
                              cx={m.drawX}
                              cy={m.drawY}
                              r={m.radius}
                              fill="var(--bg-surface)"
                              stroke="#38bdf8"
                              strokeWidth={1.8}
                            />
                            <text
                              x={m.drawX}
                              y={m.drawY + 3.5}
                              textAnchor="middle"
                              fill="#e0f2fe"
                              fontFamily="var(--font-mono)"
                              fontSize={10}
                              fontWeight={700}
                            >
                              {m.clusterCount}
                            </text>
                          </g>
                        );
                      }

                      return (
                        <g
                          key={m.id}
                          data-testid={`geo-marker-${m.id}`}
                          data-geo-marker={m.id}
                          data-geo-interactive="1"
                          style={{ cursor: "pointer" }}
                          onClick={(e) => {
                            e.stopPropagation();
                            handleMarkerClick(m);
                          }}
                        >
                          {m.isSelected && (
                            <circle
                              cx={m.drawX}
                              cy={m.drawY}
                              r={m.radius + 4}
                              fill="none"
                              stroke="#f8fafc"
                              strokeWidth={2}
                            />
                          )}
                          <circle
                            cx={m.drawX}
                            cy={m.drawY}
                            r={m.radius}
                            fill={fill}
                            stroke="var(--bg-canvas)"
                            strokeWidth={2}
                          />
                        </g>
                      );
                    })}
                  </g>

                  {/* Collision-free pill-backed labels */}
                  {showLabels && mapLayout.labels.length > 0 && (
                    <g data-testid="geo-labels-layer">
                      {mapLayout.labels.map((lbl) => (
                        <g
                          key={`lbl-${lbl.id}`}
                          data-geo-label={lbl.id}
                          data-geo-interactive="1"
                          style={{ cursor: "pointer" }}
                          onClick={(e) => {
                            e.stopPropagation();
                            setSelectedId(lbl.id);
                          }}
                        >
                          {lbl.tethered && (
                            <line
                              x1={lbl.anchorX}
                              y1={lbl.anchorY}
                              x2={lbl.x + lbl.width / 2}
                              y2={lbl.y + lbl.height / 2}
                              stroke="rgba(148, 163, 184, 0.68)"
                              strokeWidth={1.1}
                            />
                          )}
                          <rect
                            x={lbl.x}
                            y={lbl.y}
                            width={lbl.width}
                            height={lbl.height}
                            rx={4}
                            fill={lbl.isSelected ? "var(--geo-pill-sel)" : "var(--geo-pill-bg)"}
                            stroke={
                              lbl.isSelected
                                ? "#7dd3fc"
                                : lbl.isOrigin
                                  ? "rgba(56, 189, 248, 0.55)"
                                  : "rgba(148, 163, 184, 0.34)"
                            }
                            strokeWidth={1}
                          />
                          <text
                            x={lbl.x + lbl.width / 2}
                            y={lbl.y + 13.5}
                            textAnchor="middle"
                            fill={lbl.isSelected ? "#ffffff" : "var(--text-primary)"}
                            fontFamily="var(--font-sans)"
                            fontSize={11}
                            fontWeight={lbl.isSelected || lbl.isOrigin ? 600 : 500}
                          >
                            {lbl.text}
                          </text>
                        </g>
                      ))}
                    </g>
                  )}
                </svg>

                {/* Awaiting fix badge when showing persisted places without live fix */}
                {isAwaitingLocation && stops.length > 0 && (
                  <div className="geo-awaiting-chip" data-testid="geo-awaiting-places-chip">
                    <Navigation size={12} />
                    <span>Awaiting live fix · Showing persisted places</span>
                  </div>
                )}

                {/* Compact dense category legend + labeled count hint */}
                {!isAwaitingLocation && enrichedStops.length > 12 && (
                  <div className="geo-dense-legend" data-testid="geo-dense-legend">
                    {observerFix && (
                      <span className="geo-legend-item">
                        <span
                          className="geo-cat-dot"
                          style={{ background: fixAge.stale ? "#f59e0b" : "#38bdf8" }}
                        />
                        <span>Observer</span>
                      </span>
                    )}
                    {(() => {
                      const cats = Array.from(new Set(enrichedStops.map((s) => s.category || "place")));
                      const shown = cats.slice(0, 4);
                      const extra = cats.length - shown.length;
                      return (
                        <>
                          {shown.map((cat) => (
                            <span key={cat} className="geo-legend-item">
                              <span
                                className="geo-cat-dot"
                                style={{ background: categoryColor(cat, false, false) }}
                              />
                              <span>{formatCategoryLabel(cat)}</span>
                            </span>
                          ))}
                          {extra > 0 && (
                            <span className="geo-legend-item" style={{ color: "#94a3b8" }}>
                              {`+${extra} more`}
                            </span>
                          )}
                        </>
                      );
                    })()}
                    <span className="geo-legend-count" data-testid="geo-labeled-count">
                      {`${mapLayout.labels.length} / ${enrichedStops.length + (observerFix ? 1 : 0)} labeled`}
                    </span>
                  </div>
                )}

                {/* North Arrow top-right */}
                <div className="geo-north-chip" data-testid="geo-north-arrow" aria-label="North up">
                  <span>N</span>
                  <span>↑</span>
                </div>

                {/* Bottom-left: Metric Scale Bar + Live Cursor Lat/Lon */}
                <div className="geo-hud-bottom-left" data-testid="geo-scale-cursor">
                  {scaleBar && (
                    <div className="geo-scale-wrap">
                      <div
                        className="geo-scale-bar"
                        style={{ width: `${Math.round(scaleBar.widthPx)}px` }}
                      />
                      <span className="geo-scale-label" data-testid="geo-scale-label">
                        {scaleBar.label}
                      </span>
                    </div>
                  )}
                  <span className="geo-cursor-readout" data-testid="geo-cursor-coords">
                    {cursorCoords
                      ? formatLatLon(cursorCoords.lat, cursorCoords.lon, 4)
                      : camera
                        ? formatLatLon(camera.centerLat, camera.centerLon, 4)
                        : "—"}
                  </span>
                </div>

                {/* Bottom-right: Tile Mode Badge + Attribution (+ Retry tiles when unavailable) */}
                <div className="geo-hud-bottom-right" data-testid="geo-tile-attribution">
                  <span
                    className={`geo-tile-badge${tileDisplay.showTiles ? "" : " offline"}`}
                    data-testid="geo-tile-mode-badge"
                  >
                    {tileDisplay.badgeLabel}
                  </span>
                  {tileDisplay.attribution && stageSize.w >= 680 && (
                    <>
                      <span className="geo-attrib-sep" />
                      <span className="geo-attrib-text" data-testid="geo-attrib-text">
                        {tileDisplay.attribution}
                      </span>
                    </>
                  )}
                  {tileDisplay.activeMode === "graticule_offline" && (
                    <button
                      type="button"
                      data-testid="geo-tiles-retry"
                      className="geo-attrib-retry"
                      onClick={(e) => {
                        e.stopPropagation();
                        void refreshAll({ resetTiles: true });
                      }}
                    >
                      Retry tiles
                    </button>
                  )}
                </div>
              </div>
            )}
          </div>

          {/* Right-hand Inspector Drawer */}
          {inspectorOpen && (
            <aside className="geo-inspector" data-testid="geo-inspector" aria-label="Marker Inspector">
              {selectedId === "observer" && observerFix ? (
                <>
                  <div className="geo-inspector-head">
                    <div>
                      <span className="geo-cat-badge" style={{ marginBottom: 6 }}>
                        <span
                          className="geo-cat-dot"
                          style={{ background: fixAge.stale ? "#f59e0b" : "#38bdf8" }}
                        />
                        OBSERVER · {formatCategoryLabel(observerFix.source)}
                      </span>
                      <h3 className="geo-inspector-title" data-testid="geo-inspector-title">
                        Observer Fix
                      </h3>
                    </div>
                    <button
                      type="button"
                      data-testid="geo-inspector-close"
                      className="hud-icon-btn"
                      onClick={() => setSelectedId(null)}
                      title="Close inspector (Esc)"
                      aria-label="Close inspector"
                    >
                      <X size={13} />
                    </button>
                  </div>

                  <dl className="mem-meta-grid">
                    <div className="geo-meta-full">
                      <dt>Coordinates</dt>
                      <dd className="mem-mono mem-tabular" data-testid="geo-insp-coords">
                        {formatLatLon(observerFix.lat, observerFix.lon, 5)}
                      </dd>
                    </div>
                    <div>
                      <dt>Accuracy</dt>
                      <dd className="mem-mono mem-tabular" data-testid="geo-insp-accuracy">
                        {formatAccuracy(observerFix.accuracyM)}
                      </dd>
                    </div>
                    <div>
                      <dt>Altitude</dt>
                      <dd className="mem-mono mem-tabular">
                        {formatAltitude(observerFix.altitudeM)}
                      </dd>
                    </div>
                    <div>
                      <dt>Fix Age</dt>
                      <dd className="mem-mono mem-tabular">
                        {fixAge.stale ? `${fixAge.label} (STALE)` : fixAge.label}
                      </dd>
                    </div>
                    <div>
                      <dt>Source</dt>
                      <dd className="mem-mono">
                        {observerFix.source ? formatCategoryLabel(observerFix.source) : "—"}
                      </dd>
                    </div>
                    <div>
                      <dt>Timestamp</dt>
                      <dd className="mem-mono mem-tabular">
                        {formatUnixTimestamp(observerFix.tsUnix)}
                      </dd>
                    </div>
                  </dl>

                  <div className="geo-inspector-actions">
                    <button
                      type="button"
                      data-testid="geo-inspector-copy"
                      className="geo-ui-btn primary"
                      onClick={() => void handleCopyCoords(observerFix.lat, observerFix.lon, "coords")}
                    >
                      {copiedKey === "coords" ? <Check size={12} /> : <Copy size={12} />}
                      {copiedKey === "coords" ? "Copied" : "Copy Coords"}
                    </button>
                    <button
                      type="button"
                      data-testid="geo-inspector-center"
                      className="geo-ui-btn"
                      onClick={handleCenterOnSelected}
                    >
                      <Crosshair size={12} /> Center
                    </button>
                  </div>
                  {copyErr && <div className="geo-inspector-note">Clipboard error: {copyErr}</div>}
                  {observerFix.speak && (
                    <div className="geo-inspector-note">{observerFix.speak}</div>
                  )}
                </>
              ) : selectedStop ? (
                <>
                  <div className="geo-inspector-head">
                    <div>
                      <span className="geo-cat-badge" style={{ marginBottom: 6 }}>
                        <span
                          className="geo-cat-dot"
                          style={{ background: categoryColor(selectedStop.category, false, false) }}
                        />
                        {formatCategoryLabel(selectedStop.category)}
                      </span>
                      <h3 className="geo-inspector-title" data-testid="geo-inspector-title">
                        {selectedStop.name}
                      </h3>
                    </div>
                    <button
                      type="button"
                      data-testid="geo-inspector-close"
                      className="hud-icon-btn"
                      onClick={() => setSelectedId(null)}
                      title="Close inspector (Esc)"
                      aria-label="Close inspector"
                    >
                      <X size={13} />
                    </button>
                  </div>

                  <dl className="mem-meta-grid">
                    <div className="geo-meta-full">
                      <dt>Coordinates</dt>
                      <dd className="mem-mono mem-tabular" data-testid="geo-insp-coords">
                        {formatLatLon(selectedStop.lat, selectedStop.lon, 5)}
                      </dd>
                    </div>
                    <div>
                      <dt>Distance / Bearing</dt>
                      <dd className="mem-mono mem-tabular" data-testid="geo-insp-dist-brg">
                        {observerFix
                          ? `${formatDistance(
                            haversineKm(observerFix.lat, observerFix.lon, selectedStop.lat, selectedStop.lon)
                          )} · ${formatBearing(
                            initialBearingDeg(observerFix.lat, observerFix.lon, selectedStop.lat, selectedStop.lon)
                          )}`
                          : "—"}
                      </dd>
                    </div>
                    <div>
                      <dt>Accuracy</dt>
                      <dd className="mem-mono mem-tabular">—</dd>
                    </div>
                    <div>
                      <dt>Altitude</dt>
                      <dd className="mem-mono mem-tabular">—</dd>
                    </div>
                    <div>
                      <dt>Source</dt>
                      <dd className="mem-mono" data-testid="geo-insp-source">
                        {selectedStop.source ? formatCategoryLabel(selectedStop.source) : "—"}
                      </dd>
                    </div>
                    <div>
                      <dt>Status / Rating</dt>
                      <dd className="mem-mono mem-tabular">
                        {selectedStop.openNow === null && selectedStop.rating === null
                          ? "—"
                          : [
                            selectedStop.openNow === true
                              ? "Open"
                              : selectedStop.openNow === false
                                ? "Closed"
                                : null,
                            selectedStop.rating !== null ? `${selectedStop.rating.toFixed(1)}/5` : null,
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                      </dd>
                    </div>
                  </dl>

                  <div className="mem-inspector-section">
                    <div className="mem-section-label">Address</div>
                    <div className="geo-inspector-note">
                      <MapPin size={11} style={{ verticalAlign: "middle", marginRight: 5 }} />
                      {selectedStop.address || "—"}
                    </div>
                  </div>

                  {activeRoute && activeRoute.targetId === selectedStop.id && (
                    <div className="mem-inspector-section">
                      <div className="mem-section-label">Vector / Route</div>
                      <div className="geo-inspector-note mem-mono mem-tabular" data-testid="geo-insp-route">
                        {activeRoute.kind === "osrm"
                          ? `OSRM Driving · ${formatDistance(activeRoute.distanceKm)}${activeRoute.durationMin !== null ? ` (${activeRoute.durationMin} min)` : ""
                          }`
                          : `Geodesic Line · ${formatDistance(activeRoute.distanceKm)}${tileConfig.localOnly ? " (local-only)" : ""
                          }`}
                      </div>
                    </div>
                  )}

                  <div className="geo-inspector-actions">
                    <button
                      type="button"
                      data-testid="geo-inspector-copy"
                      className="geo-ui-btn primary"
                      onClick={() => void handleCopyCoords(selectedStop.lat, selectedStop.lon, "coords")}
                    >
                      {copiedKey === "coords" ? <Check size={12} /> : <Copy size={12} />}
                      {copiedKey === "coords" ? "Copied" : "Copy Coords"}
                    </button>
                    <button
                      type="button"
                      data-testid="geo-inspector-center"
                      className="geo-ui-btn"
                      onClick={handleCenterOnSelected}
                    >
                      <Crosshair size={12} /> Center
                    </button>
                  </div>
                  {copyErr && <div className="geo-inspector-note">Clipboard error: {copyErr}</div>}
                </>
              ) : null}
            </aside>
          )}
        </div>
      </div>
    </PaneShell>
  );
}
