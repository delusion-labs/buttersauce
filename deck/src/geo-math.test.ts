import { describe, expect, it } from "vitest";
import {
  accuracyRadiusPx,
  computeFixAgeStatus,
  computeGraticule,
  computeScaleBar,
  estimateSansWidthPx,
  fitBoundsView,
  formatAccuracy,
  formatAltitude,
  formatBearing,
  formatCategoryLabel,
  formatDistance,
  formatLatLon,
  haversineKm,
  initialBearingDeg,
  isNullIsland,
  isUsableFixCoord,
  latLonToScreenPx,
  latLonToWorldPx,
  layoutMapMarkers,
  metersPerPixel,
  resolveTileMode,
  sanitizeFeedError,
  screenPxToLatLon,
  visibleTiles,
  worldPxToLatLon,
  type MapMarkerInput,
} from "./geo-math";

describe("geo-math formatting and Null Island guards", () => {
  it("formats coordinates with exact hemisphere suffixes", () => {
    expect(formatLatLon(41.9028, 12.4964)).toBe("41.9028°N, 12.4964°E");
    expect(formatLatLon(-33.8688, 151.2093)).toBe("33.8688°S, 151.2093°E");
    expect(formatLatLon(18.5204, -66.1057, 2)).toBe("18.52°N, 66.11°W");
    expect(formatLatLon(null, 12.4)).toBe("—");
    expect(formatLatLon(Number.NaN, 12.4)).toBe("—");
  });

  it("rejects Null Island (0,0) and out-of-range coordinates as usable fixes", () => {
    expect(isNullIsland(0, 0)).toBe(true);
    expect(isUsableFixCoord(0, 0)).toBe(false);
    expect(isUsableFixCoord(91, 12)).toBe(false);
    expect(isUsableFixCoord(41.9, 181)).toBe(false);
    expect(isUsableFixCoord(41.9028, 12.4964)).toBe(true);
  });

  it("formats metric distance, accuracy, and altitude cleanly", () => {
    expect(formatDistance(0.072)).toBe("72 m");
    expect(formatDistance(0.5)).toBe("500 m");
    expect(formatDistance(2.345)).toBe("2.35 km");
    expect(formatDistance(14.26)).toBe("14.3 km");
    expect(formatDistance(184.4)).toBe("184 km");
    expect(formatDistance(null)).toBe("—");

    expect(formatAccuracy(14.2)).toBe("±14 m");
    expect(formatAccuracy(1500)).toBe("±1.5 km");
    expect(formatAccuracy(undefined)).toBe("—");
    expect(formatAltitude(38.4)).toBe("38 m");
    expect(formatAltitude(null)).toBe("—");
  });
});

describe("geo-math haversine distance and forward bearing", () => {
  it("computes accurate great-circle distance and cardinal bearings", () => {
    // Rome Termini -> Colosseum (~1.35 km SSW)
    const d = haversineKm(41.9009, 12.5019, 41.8902, 12.4922);
    expect(d).toBeGreaterThan(1.3);
    expect(d).toBeLessThan(1.5);

    // Pure North, East, South, West bearings from equator
    expect(Math.round(initialBearingDeg(0, 0, 1, 0))).toBe(0);
    expect(Math.round(initialBearingDeg(0, 0, 0, 1))).toBe(90);
    expect(Math.round(initialBearingDeg(0, 0, -1, 0))).toBe(180);
    expect(Math.round(initialBearingDeg(0, 0, 0, -1))).toBe(270);

    expect(formatBearing(90)).toBe("090° E");
    expect(formatBearing(225)).toBe("225° SW");
    expect(formatBearing(null)).toBe("—");
  });
});

describe("geo-math Web Mercator projection, scale bar, and graticule", () => {
  it("round-trips lat/lon <-> worldPx and screenPx accurately", () => {
    const lat = 41.9028;
    const lon = 12.4964;
    const z = 14;
    const w = latLonToWorldPx(lat, lon, z);
    const back = worldPxToLatLon(w.wx, w.wy, z);
    expect(back.lat).toBeCloseTo(lat, 5);
    expect(back.lon).toBeCloseTo(lon, 5);

    const pt = latLonToScreenPx(41.905, 12.502, lat, lon, z, 960, 600);
    const rev = screenPxToLatLon(pt.x, pt.y, lat, lon, z, 960, 600);
    expect(rev.lat).toBeCloseTo(41.905, 5);
    expect(rev.lon).toBeCloseTo(12.502, 5);
  });

  it("computes true metric accuracy radius and nice scale bar intervals", () => {
    const mpp = metersPerPixel(41.9028, 15);
    expect(mpp).toBeGreaterThan(3.0);
    expect(mpp).toBeLessThan(4.0);

    const rPx = accuracyRadiusPx(35.5, 41.9028, 15);
    expect(rPx).not.toBeNull();
    expect(rPx!).toBeCloseTo(35.5 / mpp, 4);
    expect(accuracyRadiusPx(null, 41.9, 15)).toBeNull();

    const scale = computeScaleBar(41.9028, 14, 112);
    expect(scale.widthPx).toBeGreaterThanOrEqual(24);
    expect(scale.widthPx).toBeLessThanOrEqual(112);
    expect(scale.label).toMatch(/^\d+\s+(m|km)$/);
  });

  it("generates visible slippy tiles, calibrated graticule lines, and fitBounds", () => {
    const tiles = visibleTiles(41.9028, 12.4964, 14, 1000, 600);
    expect(tiles.length).toBeGreaterThanOrEqual(12);
    expect(tiles.every((t) => t.z === 14 && t.x >= 0 && t.y >= 0)).toBe(true);

    const grat = computeGraticule(41.9028, 12.4964, 14, 1000, 600);
    expect(grat.parallels.length).toBeGreaterThanOrEqual(2);
    expect(grat.meridians.length).toBeGreaterThanOrEqual(3);
    expect(grat.parallels[0].label).toMatch(/°[NS]$/);
    expect(grat.meridians[0].label).toMatch(/°[EW]$/);
    // Meridian labels never overlap top-right North arrow exclusion zone (right edge <= width - 56 => center <= width - 84)
    expect(grat.meridians.filter((m) => m.showLabel).every((m) => m.pos <= 1000 - 84 && m.pos >= 76)).toBe(true);
    // Parallel labels never overlap bottom-left Scale+Cursor zone (height - 56)
    expect(grat.parallels.filter((p) => p.showLabel).every((p) => p.pos >= 34 && p.pos <= 600 - 56)).toBe(true);

    const fit = fitBoundsView(
      [
        { lat: 41.9028, lon: 12.4964 },
        { lat: 41.915, lon: 12.515 },
      ],
      1000,
      600
    );
    expect(fit).not.toBeNull();
    expect(Number.isInteger(fit!.zoom)).toBe(true);
    expect(fit!.zoom).toBeGreaterThanOrEqual(12);
    expect(fit!.zoom).toBeLessThanOrEqual(16);

    expect(formatCategoryLabel("post_office")).toBe("post office");
    expect(sanitizeFeedError("HTTP 503: http 503 GeoRadar upstream unavailable")).toBe(
      "HTTP 503 · GeoRadar upstream unavailable"
    );
    expect(estimateSansWidthPx("Farmacia Termini", 11)).toBeLessThan(115);
  });
});

describe("geo-math tile fallback and stale age calculation", () => {
  it("resolves honest tile modes for local-only, active tiles, and tile failure fallback", () => {
    const lo = resolveTileMode(
      {
        localOnly: true,
        tileMode: "local_only",
        providerLabel: "LOCAL ONLY",
        attribution: null,
        darkTiles: true,
      },
      { loaded: 0, failed: 0, attempted: 0 }
    );
    expect(lo.showTiles).toBe(false);
    expect(lo.badgeLabel).toBe("OFFLINE GRATICULE");

    const osmOk = resolveTileMode(
      {
        localOnly: false,
        tileMode: "osm",
        providerLabel: "OSM",
        attribution: "© OpenStreetMap contributors",
        darkTiles: false,
      },
      { loaded: 8, failed: 0, attempted: 8 }
    );
    expect(osmOk.showTiles).toBe(true);
    expect(osmOk.badgeLabel).toBe("TILES: OSM");
    expect(osmOk.attribution).toContain("OpenStreetMap");

    const osmDown = resolveTileMode(
      {
        localOnly: false,
        tileMode: "osm",
        providerLabel: "OSM",
        attribution: "© OpenStreetMap contributors",
        darkTiles: false,
      },
      { loaded: 0, failed: 12, attempted: 12 }
    );
    expect(osmDown.showTiles).toBe(false);
    expect(osmDown.activeMode).toBe("graticule_offline");
    expect(osmDown.fallbackNotice).toBeTruthy();
  });

  it("flags stale fixes accurately from age_secs, ts_unix, or kind", () => {
    const live = computeFixAgeStatus({
      ageSecs: 18,
      nowUnixSec: 2000,
      freshSecs: 180,
      kind: "live",
    });
    expect(live.stale).toBe(false);
    expect(live.label).toBe("18s");

    const stale = computeFixAgeStatus({
      tsUnix: 1000,
      nowUnixSec: 1740,
      freshSecs: 180,
      kind: "stale",
    });
    expect(stale.stale).toBe(true);
    expect(stale.ageSecs).toBe(740);
    expect(stale.label).toBe("12m 20s");
  });
});

describe("geo-math dense marker de-overlap and label collision avoidance", () => {
  it("guarantees zero marker overlaps, zero label overlaps, and zero label-dot overlaps on 36 dense stops", () => {
    const width = 960;
    const height = 560;
    const centerLat = 41.9028;
    const centerLon = 12.4964;
    const zoom = 14;
    const categories = ["pharmacy", "cafe", "fuel", "restaurant", "bank", "hospital"];
    const inputs: MapMarkerInput[] = [
      {
        id: "origin",
        name: "Observer Fix",
        category: "observer",
        lat: centerLat,
        lon: centerLon,
        ...latLonToScreenPx(centerLat, centerLon, centerLat, centerLon, zoom, width, height),
        isOrigin: true,
        isSelected: false,
        distanceKm: 0,
        rank: 0,
      },
    ];
    for (let i = 0; i < 36; i++) {
      const angle = i * 0.65;
      const distDeg = 0.0005 + (i % 9) * 0.0014;
      const lat = centerLat + Math.sin(angle) * distDeg;
      const lon = centerLon + Math.cos(angle) * distDeg * 1.25;
      const pt = latLonToScreenPx(lat, lon, centerLat, centerLon, zoom, width, height);
      inputs.push({
        id: `stop-${i}`,
        name: `Place Marker Alpha ${i + 1}`,
        category: categories[i % categories.length],
        lat,
        lon,
        x: pt.x,
        y: pt.y,
        isOrigin: false,
        isSelected: i === 0,
        distanceKm: haversineKm(centerLat, centerLon, lat, lon),
        rank: i + 1,
      });
    }

    const layout = layoutMapMarkers(inputs, width, height, true);
    expect(layout.markers.length).toBeGreaterThan(0);
    expect(layout.labels.length).toBeGreaterThan(3);

    // 0 marker-to-marker overlaps
    let dotOv = 0;
    for (let i = 0; i < layout.markers.length; i++) {
      for (let j = i + 1; j < layout.markers.length; j++) {
        const a = layout.markers[i];
        const b = layout.markers[j];
        if (Math.hypot(a.drawX - b.drawX, a.drawY - b.drawY) < a.radius + b.radius) {
          dotOv++;
        }
      }
    }
    expect(dotOv).toBe(0);

    // 0 label-to-label overlaps
    let lblOv = 0;
    for (let i = 0; i < layout.labels.length; i++) {
      for (let j = i + 1; j < layout.labels.length; j++) {
        const a = layout.labels[i];
        const b = layout.labels[j];
        if (
          a.x < b.x + b.width &&
          a.x + a.width > b.x &&
          a.y < b.y + b.height &&
          a.y + a.height > b.y
        ) {
          lblOv++;
        }
      }
    }
    expect(lblOv).toBe(0);

    // 0 label-to-dot overlaps
    let dotLblOv = 0;
    for (const lbl of layout.labels) {
      for (const dot of layout.markers) {
        const nx = Math.max(lbl.x, Math.min(dot.drawX, lbl.x + lbl.width));
        const ny = Math.max(lbl.y, Math.min(dot.drawY, lbl.y + lbl.height));
        if (Math.hypot(dot.drawX - nx, dot.drawY - ny) < dot.radius) {
          dotLblOv++;
        }
      }
    }
    expect(dotLblOv).toBe(0);
  });
});

