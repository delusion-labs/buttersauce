import { describe, expect, it } from "vitest";
import {
  buildFullMemoryGraph,
  computePillSize,
  countPillCollisions,
  filterMemoryGraph,
  formatBackendError,
  formatTimestamp,
  intersectRectBoundary,
  layoutMemoryGraphScaled,
  placeDenseHubLabels,
  sortMemoryNodes,
  type RawGraphTriple,
  type RawMemoryHit,
} from "./memory-graph-layout";

function makeDenseDataset(count: number): { hits: RawMemoryHit[]; triples: RawGraphTriple[] } {
  const kinds = ["person", "fact", "skill", "episode", "failure", "research"];
  const hits: RawMemoryHit[] = [];
  for (let i = 1; i <= count; i++) {
    const kind = kinds[i % kinds.length];
    hits.push({
      id: i,
      kind,
      domain: kind,
      title: `${kind}-node-${i}`,
      body: `Detailed semantic memory body for record #${i}.`,
      source: i % 3 === 0 ? "pane_action" : "hive_turn",
      created_at: 1735787000 + i * 60,
      pinned: i % 11 === 0,
      via: "fts5",
    });
  }
  const triples: RawGraphTriple[] = [];
  for (let i = 1; i < count; i += 2) {
    triples.push({
      subject: `${kinds[i % kinds.length]}-node-${i}`,
      predicate: i % 4 === 1 ? "depends_on" : "observed_in",
      object: `${kinds[(i + 1) % kinds.length]}-node-${i + 1}`,
      subject_kind: kinds[i % kinds.length],
      object_kind: kinds[(i + 1) % kinds.length],
    });
  }
  return { hits, triples };
}

describe("memory-graph-layout (U-01.1)", () => {
  it("handles 0 nodes and 1 node cleanly with finite coordinates", () => {
    const empty = layoutMemoryGraphScaled([], [], 760, 520);
    expect(empty.nodes).toHaveLength(0);
    expect(empty.dense).toBe(false);
    expect(empty.fitScale).toBe(1);

    const g1 = buildFullMemoryGraph([{ id: 7, kind: "fact", title: "Single Node" }], []);
    const l1 = layoutMemoryGraphScaled(g1.nodes, g1.edges, 760, 520);
    expect(l1.nodes).toHaveLength(1);
    expect(l1.nodes[0].x).toBe(380);
    expect(l1.nodes[0].y).toBe(260);
    expect(l1.nodes[0].recordId).toBe(7);
  });

  it("lays out 10 nodes with zero NaN, finite bounds, and zero pill collisions", () => {
    const { hits, triples } = makeDenseDataset(10);
    const full = buildFullMemoryGraph(hits, triples);
    const laid = layoutMemoryGraphScaled(full.nodes, full.edges, 840, 560);
    expect(laid.dense).toBe(false);
    expect(laid.nodes).toHaveLength(10);
    for (const n of laid.nodes) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
      expect(n.x).toBeGreaterThan(0);
      expect(n.x).toBeLessThan(laid.worldW);
      expect(n.y).toBeGreaterThan(0);
      expect(n.y).toBeLessThan(laid.worldH);
    }
    expect(countPillCollisions(laid.nodes)).toBe(0);
  });

  it("computes dynamic pill sizes without premature 18-char truncation and terminates edges outside target boxes", () => {
    const medium = computePillSize("Single Worktree Policy", false);
    expect(medium.label).toBe("Single Worktree Policy");
    expect(medium.w).toBeGreaterThan(150);

    const pinned = computePillSize("workspace-engineering", true);
    expect(pinned.label).toBe("workspace-engineering");
    expect(pinned.w).toBeGreaterThan(computePillSize("workspace-engineering", false).w);

    const pt = intersectRectBoundary(350, 100, 100, 100, 90, 14, 4);
    expect(pt.x).toBe(194);
    expect(Math.abs(pt.y - 100)).toBeLessThan(0.01);
  });

  it("places dense hub labels across every kind cluster with zero label-to-label or label-to-dot collisions", () => {
    const { hits, triples } = makeDenseDataset(120);
    const full = buildFullMemoryGraph(hits, triples, 220);
    const laid = layoutMemoryGraphScaled(full.nodes, full.edges, 1220, 640);
    const labels = placeDenseHubLabels(
      laid.nodes,
      laid.fitScale,
      laid.worldW,
      laid.worldH,
      null,
      null,
      new Set()
    );
    expect(labels.length).toBeGreaterThanOrEqual(6);

    // Every kind cluster (all 6 kinds) has at least 1 hub label
    const nodeById = new Map(laid.nodes.map((n) => [n.id, n]));
    const labeledKinds = new Set(labels.map((l) => nodeById.get(l.nodeId)?.kind));
    expect(labeledKinds.size).toBe(6);

    // Zero label-to-label overlap
    for (let i = 0; i < labels.length; i++) {
      for (let j = i + 1; j < labels.length; j++) {
        const a = labels[i];
        const b = labels[j];
        const overlap =
          a.boxX < b.boxX + b.boxW &&
          a.boxX + a.boxW > b.boxX &&
          a.boxY < b.boxY + b.boxH &&
          a.boxY + a.boxH > b.boxY;
        expect(overlap).toBe(false);
      }
    }

    // Zero label-to-node-dot overlap
    for (const lbl of labels) {
      for (const n of laid.nodes) {
        const nr = Math.min(11, 5.5 + n.degree * 0.75);
        const nx = Math.max(lbl.boxX, Math.min(n.x, lbl.boxX + lbl.boxW));
        const ny = Math.max(lbl.boxY, Math.min(n.y, lbl.boxY + lbl.boxH));
        expect(Math.hypot(n.x - nx, n.y - ny)).toBeGreaterThan(nr);
      }
    }
  });

  it("scales cleanly to 120 nodes in dense clustered mode with finite bounds and zero node overlap", () => {
    const { hits, triples } = makeDenseDataset(120);
    const full = buildFullMemoryGraph(hits, triples, 220);
    expect(full.nodes).toHaveLength(120);
    const laid = layoutMemoryGraphScaled(full.nodes, full.edges, 860, 560);
    expect(laid.dense).toBe(true);
    expect(laid.fitScale).toBeGreaterThan(0);
    expect(laid.fitScale).toBeLessThanOrEqual(1);
    for (const n of laid.nodes) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
      expect(n.x).toBeGreaterThanOrEqual(0);
      expect(n.x).toBeLessThanOrEqual(laid.worldW);
      expect(n.y).toBeGreaterThanOrEqual(0);
      expect(n.y).toBeLessThanOrEqual(laid.worldH);
    }
    // Verify circular dense nodes (diameter ~16px) do not collapse onto one another
    let collapsed = 0;
    for (let i = 0; i < laid.nodes.length; i++) {
      for (let j = i + 1; j < laid.nodes.length; j++) {
        if (Math.hypot(laid.nodes[i].x - laid.nodes[j].x, laid.nodes[i].y - laid.nodes[j].y) < 16) {
          collapsed += 1;
        }
      }
    }
    expect(collapsed).toBe(0);
  });

  it("filters by kind, domain, and pinnedOnly while recomputing edge degrees", () => {
    const full = buildFullMemoryGraph(
      [
        { id: 1, kind: "person", domain: "person", title: "Operator", pinned: true },
        { id: 2, kind: "fact", domain: "fact", title: "RTX 3060", pinned: false },
        { id: 3, kind: "skill", domain: "skill", title: "cargo_clippy", pinned: true },
      ],
      [
        { subject: "Operator", predicate: "uses", object: "RTX 3060" },
        { subject: "Operator", predicate: "runs", object: "cargo_clippy" },
      ]
    );

    const pinnedOnly = filterMemoryGraph(full, { kind: "all", domain: "all", pinnedOnly: true });
    expect(pinnedOnly.nodes.map((n) => n.title)).toEqual(["Operator", "cargo_clippy"]);
    expect(pinnedOnly.edges).toHaveLength(1);
    expect(pinnedOnly.edges[0].rel).toBe("runs");
    expect(pinnedOnly.nodes[0].outDegree).toBe(1);

    const byDomain = filterMemoryGraph(full, { kind: "all", domain: "fact", pinnedOnly: false });
    expect(byDomain.nodes.map((n) => n.title)).toEqual(["RTX 3060"]);
    expect(byDomain.edges).toHaveLength(0);
  });

  it("sorts table rows deterministically across columns and formats errors & timestamps", () => {
    const full = buildFullMemoryGraph(
      [
        { id: 1, kind: "skill", domain: "skill", title: "Zeta", created_at: 1735787000 },
        { id: 2, kind: "fact", domain: "fact", title: "Alpha", created_at: 1735788000 },
      ],
      []
    );
    expect(sortMemoryNodes(full.nodes, "title", "asc").map((n) => n.title)).toEqual(["Alpha", "Zeta"]);
    expect(sortMemoryNodes(full.nodes, "createdAt", "desc").map((n) => n.title)).toEqual(["Alpha", "Zeta"]);
    expect(formatTimestamp(1735787045)).toMatch(/^2025-01-02 \d{2}:\d{2}Z$/);
    expect(formatTimestamp(null)).toBe("—");
    expect(formatBackendError({ error: "HTTP 500: sqlite busy" })).toBe("HTTP 500: sqlite busy");
    expect(formatBackendError("disconnected")).toBe("disconnected");
  });
});

