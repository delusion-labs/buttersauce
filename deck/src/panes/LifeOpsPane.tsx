import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  BookOpen,
  Check,
  Copy,
  FileText,
  Home,
  Inbox,
  Package,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  Trash2,
  Upload,
  WifiOff,
  X,
} from "lucide-react";
import { PaneShell, type PaneStatus } from "../components/PaneShell";
import {
  computeLifeKpis,
  formatLifeLabel,
  formatLifeTimestamp,
  formatTelemetryValue,
  isInventoryLowStock,
  parseAgendaItems,
  parseLifeSnapshot,
  sanitizeLifeError,
  validateAddRecord,
  type AlertSeverity,
  type LifeAgendaItem,
  type LifeSnapshotData,
  type LifeTab,
  type SelectedLifeRecord,
  type SortDir,
} from "../life-helpers";

const EMPTY_SNAPSHOT: LifeSnapshotData = {
  alerts: [],
  assets: [],
  inventory: [],
  telemetry: [],
  documents: [],
};

function nowClock(): string {
  return new Date().toLocaleTimeString("en-GB", { hour12: false });
}

export function LifeOpsPane() {
  const searchRef = useRef<HTMLInputElement | null>(null);

  const [snapshot, setSnapshot] = useState<LifeSnapshotData>(EMPTY_SNAPSHOT);
  const [agenda, setAgenda] = useState<LifeAgendaItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [offline, setOffline] = useState(false);
  const [offlineDiag, setOfflineDiag] = useState("");
  const [partialErr, setPartialErr] = useState<{ summary: string; detail: string } | null>(null);
  const [agendaDegraded, setAgendaDegraded] = useState(false);
  const [lastSyncTs, setLastSyncTs] = useState("—");

  const [activeTab, setActiveTab] = useState<LifeTab>("alerts");
  const [searchQuery, setSearchQuery] = useState("");
  const [severityFilter, setSeverityFilter] = useState<"all" | AlertSeverity | "unacked">("all");
  const [invFilter, setInvFilter] = useState<"all" | "low">("all");
  const [agendaFilter, setAgendaFilter] = useState<"all" | "active" | "completed">("all");
  const [domainFilter, setDomainFilter] = useState("all");
  const [agendaKindFilter, setAgendaKindFilter] = useState("all");
  const [sortCol, setSortCol] = useState<string>("primary");
  const [sortDir, setSortDir] = useState<SortDir>("desc");

  const [selected, setSelected] = useState<SelectedLifeRecord | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [mutating, setMutating] = useState(false);
  const [copiedKey, setCopiedKey] = useState<"id" | "json" | null>(null);

  // Add Drawer State
  const [showAdd, setShowAdd] = useState(false);
  const [addKind, setAddKind] = useState<"agenda" | "asset" | "inventory">("agenda");
  const [addTitle, setAddTitle] = useState("");
  const [addDomain, setAddDomain] = useState("home");
  const [addSubKind, setAddSubKind] = useState("task");
  const [addQty, setAddQty] = useState("1");
  const [addUnit, setAddUnit] = useState("ea");
  const [addMinQty, setAddMinQty] = useState("");
  const [addLocation, setAddLocation] = useState("");
  const [addDue, setAddDue] = useState("");
  const [addNotes, setAddNotes] = useState("");
  const [addErr, setAddErr] = useState<string | null>(null);

  // Local PDF Manual Vault state
  interface ManualRecord {
    id: string;
    title: string;
    filename: string;
    category: string;
    asset_tag?: string | null;
    page_count: number;
    ocr_pages: number;
    sha256: string;
    imported_at?: string;
  }
  interface ManualSearchHit {
    manual_id: string;
    title: string;
    filename: string;
    category: string;
    asset_tag?: string | null;
    page_start: number;
    page_end: number;
    citation: string;
    snippet: string;
    extraction: string;
  }
  const [manuals, setManuals] = useState<ManualRecord[]>([]);
  const [manualCategory, setManualCategory] = useState<"car" | "home" | "lab">("car");
  const [manualAssetTag, setManualAssetTag] = useState("");
  const [manualTitleInput, setManualTitleInput] = useState("");
  const [manualImporting, setManualImporting] = useState(false);
  const [manualStatusMsg, setManualStatusMsg] = useState<string | null>(null);
  const [manualErrMsg, setManualErrMsg] = useState<string | null>(null);
  const [manualSearchQuery, setManualSearchQuery] = useState("");
  const [manualSearchHits, setManualSearchHits] = useState<ManualSearchHit[]>([]);
  const [manualSearching, setManualSearching] = useState(false);
  const [confirmDeleteManualId, setConfirmDeleteManualId] = useState<string | null>(null);

  // Smart Home (Home Assistant live entities inside Life Ops)
  interface LifeHaEntity {
    entity_id: string;
    domain: string;
    friendly_name?: string;
    name?: string;
    state: string;
    unit?: string | null;
  }
  const [haEntities, setHaEntities] = useState<LifeHaEntity[]>([]);
  const [haLoading, setHaLoading] = useState(false);
  const [haError, setHaError] = useState<string | null>(null);
  const [haNotice, setHaNotice] = useState<string | null>(null);
  const [haPending, setHaPending] = useState<{
    domain: string;
    service: string;
    entity_id: string;
    message: string;
  } | null>(null);

  const loadManuals = useCallback(async () => {
    try {
      const res = await invoke<{ manuals?: ManualRecord[] }>("hive_manuals_list", {
        category: null,
      });
      setManuals(Array.isArray(res?.manuals) ? res.manuals : []);
    } catch {
      // ignore if offline
    }
  }, []);

  const loadSmartHome = useCallback(async () => {
    setHaLoading(true);
    setHaError(null);
    try {
      const res = await invoke<{ entities?: LifeHaEntity[]; count?: number; latency_ms?: number }>(
        "hive_domotics_ha_states",
        { payload: {} }
      );
      setHaEntities(Array.isArray(res?.entities) ? res.entities : []);
      setHaNotice(
        `Synced ${Number(res?.count ?? 0)} entities in ${Number(res?.latency_ms ?? 0)} ms.`
      );
    } catch (e) {
      setHaError(e instanceof Error ? e.message : String(e));
    } finally {
      setHaLoading(false);
    }
  }, []);

  const handleManualFileChange = async (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    if (!file) return;
    setManualImporting(true);
    setManualErrMsg(null);
    setManualStatusMsg(null);
    try {
      const buf = await file.arrayBuffer();
      const bytes = new Uint8Array(buf);
      let binary = "";
      for (let i = 0; i < bytes.length; i += 1) {
        binary += String.fromCharCode(bytes[i]);
      }
      const pdfBase64 = btoa(binary);
      const res = await invoke<Record<string, unknown>>("hive_manuals_import", {
        payload: {
          filename: file.name,
          title: manualTitleInput.trim() || undefined,
          category: manualCategory,
          asset_tag: manualAssetTag.trim() || undefined,
          pdf_base64: pdfBase64,
        },
      });
      const rec = (res.manual as ManualRecord | undefined) ?? null;
      setManualStatusMsg(
        rec
          ? `Indexed "${rec.title}" (${rec.page_count} pages, ${rec.ocr_pages} OCR).`
          : "Manual imported and indexed."
      );
      setManualTitleInput("");
      ev.target.value = "";
      await loadManuals();
    } catch (e) {
      setManualErrMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setManualImporting(false);
    }
  };

  const handleManualSearch = async (ev?: React.FormEvent) => {
    ev?.preventDefault();
    if (!manualSearchQuery.trim()) {
      setManualSearchHits([]);
      return;
    }
    setManualSearching(true);
    setManualErrMsg(null);
    try {
      const res = await invoke<{ hits?: ManualSearchHit[] }>("hive_manuals_search", {
        payload: {
          query: manualSearchQuery.trim(),
          limit: 12,
        },
      });
      setManualSearchHits(Array.isArray(res?.hits) ? res.hits : []);
    } catch (e) {
      setManualErrMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setManualSearching(false);
    }
  };

  const handleDeleteManual = async (manualId: string) => {
    try {
      await invoke("hive_manuals_delete", { manualId });
      setConfirmDeleteManualId(null);
      setManualStatusMsg("Removed manual from local vault.");
      await loadManuals();
    } catch (e) {
      setManualErrMsg(e instanceof Error ? e.message : String(e));
    }
  };

  const handleSmartHomeAction = async (
    domain: string,
    service: string,
    entityId: string,
    confirmed: boolean
  ) => {
    setHaLoading(true);
    setHaError(null);
    try {
      const res = await invoke<Record<string, unknown>>("hive_domotics_ha_service", {
        payload: { domain, service, entity_id: entityId, confirmed },
      });
      if (res.approval_required) {
        setHaPending({
          domain,
          service,
          entity_id: entityId,
          message: String(res.message ?? `Confirm ${domain}.${service} on ${entityId}`),
        });
      } else {
        setHaPending(null);
        setHaNotice(`Executed ${domain}.${service} on ${entityId}.`);
      }
    } catch (e) {
      setHaError(e instanceof Error ? e.message : String(e));
    } finally {
      setHaLoading(false);
    }
  };

  useEffect(() => {
    void loadManuals();
  }, [loadManuals]);

  const loadAll = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    const errs: string[] = [];
    let snapOk = false;
    let agendaOk = false;

    const [snapRes, agendaRes] = await Promise.all([
      invoke<Record<string, unknown>>("hive_pane_action", {
        action: "life_snapshot",
        args: { limit: 250 },
      }).catch((e) => {
        errs.push(`ledger: ${String(e)}`);
        return null;
      }),
      invoke<Record<string, unknown>>("hive_pane_action", {
        action: "life_agenda",
        args: { action: "list" },
      }).catch((e) => {
        errs.push(`agenda: ${String(e)}`);
        return null;
      }),
    ]);

    if (snapRes && snapRes.ok !== false) {
      snapOk = true;
      setSnapshot(parseLifeSnapshot(snapRes));
    } else if (snapRes && typeof snapRes.error === "string") {
      errs.push(`ledger: ${snapRes.error}`);
    }

    if (agendaRes && agendaRes.ok !== false) {
      agendaOk = true;
      setAgendaDegraded(false);
      setAgenda(parseAgendaItems(agendaRes));
    } else {
      setAgendaDegraded(true);
      if (agendaRes && typeof agendaRes.error === "string") {
        errs.push(`agenda: ${agendaRes.error}`);
      }
    }

    if (!snapOk && !agendaOk) {
      const joined = errs.join(" · ") || "Life Ops endpoints unreachable";
      setOffline(true);
      setAgendaDegraded(false);
      setOfflineDiag(joined);
      setPartialErr(null);
      setSelected(null);
    } else {
      setOffline(false);
      setOfflineDiag("");
      setLastSyncTs(nowClock());
      if (errs.length > 0) {
        setPartialErr(sanitizeLifeError(errs.join(" · ")));
      } else {
        setPartialErr(null);
      }
    }
    setLoading(false);
    if (manual) setRefreshing(false);
  }, []);

  useEffect(() => {
    void loadAll(false);
  }, [loadAll]);

  // Keep selected inspector record fresh after reload/mutations
  useEffect(() => {
    if (!selected) return;
    if (selected.tab === "alerts") {
      const next = snapshot.alerts.find((a) => a.id === selected.item.id);
      setSelected(next ? { tab: "alerts", item: next } : null);
    } else if (selected.tab === "assets") {
      const next = snapshot.assets.find((a) => a.id === selected.item.id);
      setSelected(next ? { tab: "assets", item: next } : null);
    } else if (selected.tab === "inventory") {
      const next = snapshot.inventory.find((i) => i.id === selected.item.id);
      setSelected(next ? { tab: "inventory", item: next } : null);
    } else if (selected.tab === "telemetry") {
      const next = snapshot.telemetry.find((t) => t.id === selected.item.id);
      setSelected(next ? { tab: "telemetry", item: next } : null);
    } else if (selected.tab === "documents") {
      const next = snapshot.documents.find((d) => d.id === selected.item.id);
      setSelected(next ? { tab: "documents", item: next } : null);
    } else if (selected.tab === "agenda") {
      const next = agenda.find((a) => a.id === selected.item.id);
      setSelected(next ? { tab: "agenda", item: next } : null);
    }
  }, [snapshot, agenda]); // eslint-disable-line react-hooks/exhaustive-deps

  // Keyboard shortcuts: `/` focuses search; `Esc` closes add drawer or inspector before PaneShell closes pane.
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      const tag = (ev.target as HTMLElement | null)?.tagName;
      const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if (ev.key === "/" && !inInput && !offline) {
        ev.preventDefault();
        searchRef.current?.focus();
        return;
      }
      if (ev.key === "Escape" && (showAdd || selected !== null)) {
        ev.preventDefault();
        ev.stopPropagation();
        ev.stopImmediatePropagation();
        if (showAdd) {
          setShowAdd(false);
          setAddErr(null);
        } else {
          setSelected(null);
          setConfirmDeleteId(null);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [showAdd, selected, offline]);

  const kpis = useMemo(() => computeLifeKpis(snapshot, agenda), [snapshot, agenda]);

  const assetNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const a of snapshot.assets) {
      map.set(a.id, a.name);
    }
    return map;
  }, [snapshot.assets]);

  const resolveAssetLabel = useCallback(
    (assetId: string | null | undefined): string => {
      if (!assetId) return "—";
      return assetNameById.get(assetId) ?? formatLifeLabel(assetId);
    },
    [assetNameById]
  );

  const domainOptions = useMemo(() => {
    const counts = new Map<string, number>();
    const list =
      activeTab === "alerts"
        ? snapshot.alerts
        : activeTab === "assets"
          ? snapshot.assets
          : activeTab === "inventory"
            ? snapshot.inventory
            : activeTab === "telemetry"
              ? snapshot.telemetry
              : activeTab === "documents"
                ? snapshot.documents
                : [];
    for (const row of list) {
      const d = row.domain || "home";
      counts.set(d, (counts.get(d) ?? 0) + 1);
    }
    return Array.from(counts.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  }, [snapshot, activeTab]);

  const agendaKindOptions = useMemo(() => {
    const counts = new Map<string, number>();
    for (const row of agenda) {
      counts.set(row.kind, (counts.get(row.kind) ?? 0) + 1);
    }
    return Array.from(counts.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  }, [agenda]);

  function toggleSort(col: string) {
    if (sortCol === col) {
      setSortDir((d) => (d === "desc" ? "asc" : "desc"));
    } else {
      setSortCol(col);
      setSortDir(col === "time" || col === "qty" || col === "value" ? "desc" : "asc");
    }
  }

  function switchTab(next: LifeTab) {
    setActiveTab(next);
    setSelected(null);
    setConfirmDeleteId(null);
    setDomainFilter("all");
    setAgendaKindFilter("all");
    setSortCol("time");
    setSortDir("desc");
    if (next === "assets") setAddKind("asset");
    else if (next === "inventory") setAddKind("inventory");
    else if (next === "agenda") setAddKind("agenda");
  }

  const qLow = searchQuery.trim().toLowerCase();
  const dirMul = sortDir === "asc" ? 1 : -1;

  const filteredAlerts = useMemo(() => {
    const out = snapshot.alerts.filter((a) => {
      if (severityFilter === "unacked" && a.pushed) return false;
      if (
        severityFilter !== "all" &&
        severityFilter !== "unacked" &&
        a.severity !== severityFilter
      ) {
        return false;
      }
      if (domainFilter !== "all" && a.domain !== domainFilter) return false;
      if (qLow) {
        const hay = `${a.id} ${a.title} ${a.body} ${a.domain} ${a.severity} ${a.asset_id ?? ""}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    const sevRank = (s: AlertSeverity) => (s === "critical" ? 3 : s === "warning" ? 2 : 1);
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "severity") cmp = sevRank(a.severity) - sevRank(b.severity);
      else if (sortCol === "title") cmp = a.title.localeCompare(b.title);
      else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
      else if (sortCol === "status") cmp = Number(a.pushed) - Number(b.pushed);
      else cmp = (Date.parse(a.created_at) || 0) - (Date.parse(b.created_at) || 0);
      return cmp !== 0 ? cmp * dirMul : a.id.localeCompare(b.id);
    });
  }, [snapshot.alerts, severityFilter, domainFilter, qLow, sortCol, dirMul]);

  const filteredAssets = useMemo(() => {
    const out = snapshot.assets.filter((a) => {
      if (domainFilter !== "all" && a.domain !== domainFilter) return false;
      if (qLow) {
        const hay = `${a.id} ${a.name} ${a.kind} ${a.domain} ${a.location} ${a.serial} ${a.notes}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "name") cmp = a.name.localeCompare(b.name);
      else if (sortCol === "kind") cmp = a.kind.localeCompare(b.kind);
      else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
      else if (sortCol === "service")
        cmp = (a.next_service_on ?? "9999").localeCompare(b.next_service_on ?? "9999");
      else cmp = (Date.parse(a.updated_at) || 0) - (Date.parse(b.updated_at) || 0);
      return cmp !== 0 ? cmp * dirMul : a.id.localeCompare(b.id);
    });
  }, [snapshot.assets, domainFilter, qLow, sortCol, dirMul]);

  const filteredInventory = useMemo(() => {
    const out = snapshot.inventory.filter((it) => {
      if (invFilter === "low" && !isInventoryLowStock(it)) return false;
      if (domainFilter !== "all" && it.domain !== domainFilter) return false;
      if (qLow) {
        const hay = `${it.id} ${it.name} ${it.sku} ${it.domain} ${it.location} ${it.barcode}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "name") cmp = a.name.localeCompare(b.name);
      else if (sortCol === "qty") cmp = a.qty - b.qty;
      else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
      else if (sortCol === "location") cmp = a.location.localeCompare(b.location);
      else cmp = (Date.parse(a.updated_at) || 0) - (Date.parse(b.updated_at) || 0);
      return cmp !== 0 ? cmp * dirMul : a.id.localeCompare(b.id);
    });
  }, [snapshot.inventory, invFilter, domainFilter, qLow, sortCol, dirMul]);

  const filteredTelemetry = useMemo(() => {
    const out = snapshot.telemetry.filter((t) => {
      if (domainFilter !== "all" && t.domain !== domainFilter) return false;
      if (qLow) {
        const hay = `${t.id} ${t.source} ${t.metric} ${formatLifeLabel(t.metric)} ${t.domain}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "source") cmp = a.source.localeCompare(b.source);
      else if (sortCol === "metric") cmp = a.metric.localeCompare(b.metric);
      else if (sortCol === "value") cmp = (a.value ?? -Infinity) - (b.value ?? -Infinity);
      else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
      else cmp = (Date.parse(a.at) || 0) - (Date.parse(b.at) || 0);
      return cmp !== 0 ? cmp * dirMul : Number(b.id) - Number(a.id);
    });
  }, [snapshot.telemetry, domainFilter, qLow, sortCol, dirMul]);

  const filteredDocuments = useMemo(() => {
    const out = snapshot.documents.filter((d) => {
      if (domainFilter !== "all" && d.domain !== domainFilter) return false;
      if (qLow) {
        const hay = `${d.id} ${d.title} ${d.kind} ${d.domain} ${d.path} ${d.asset_id ?? ""}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "title") cmp = a.title.localeCompare(b.title);
      else if (sortCol === "kind") cmp = a.kind.localeCompare(b.kind);
      else if (sortCol === "domain") cmp = a.domain.localeCompare(b.domain);
      else cmp = (Date.parse(a.created_at) || 0) - (Date.parse(b.created_at) || 0);
      return cmp !== 0 ? cmp * dirMul : a.id.localeCompare(b.id);
    });
  }, [snapshot.documents, domainFilter, qLow, sortCol, dirMul]);

  const filteredAgenda = useMemo(() => {
    const out = agenda.filter((ag) => {
      const isDone = ag.status.toLowerCase() === "completed";
      if (agendaFilter === "active" && isDone) return false;
      if (agendaFilter === "completed" && !isDone) return false;
      if (agendaKindFilter !== "all" && ag.kind !== agendaKindFilter) return false;
      if (qLow) {
        const hay = `${ag.id} ${ag.title} ${ag.notes} ${ag.kind} ${ag.condition ?? ""}`.toLowerCase();
        if (!hay.includes(qLow)) return false;
      }
      return true;
    });
    return [...out].sort((a, b) => {
      let cmp = 0;
      if (sortCol === "title") cmp = a.title.localeCompare(b.title);
      else if (sortCol === "kind") cmp = a.kind.localeCompare(b.kind);
      else if (sortCol === "status") cmp = a.status.localeCompare(b.status);
      else cmp = (Date.parse(a.due_at ?? a.created_at) || 0) - (Date.parse(b.due_at ?? b.created_at) || 0);
      return cmp !== 0 ? cmp * dirMul : a.id.localeCompare(b.id);
    });
  }, [agenda, agendaFilter, agendaKindFilter, qLow, sortCol, dirMul]);

  const activeTotals = useMemo(() => {
    switch (activeTab) {
      case "alerts":
        return { visible: filteredAlerts.length, total: snapshot.alerts.length };
      case "assets":
        return { visible: filteredAssets.length, total: snapshot.assets.length };
      case "inventory":
        return { visible: filteredInventory.length, total: snapshot.inventory.length };
      case "telemetry":
        return { visible: filteredTelemetry.length, total: snapshot.telemetry.length };
      case "documents":
        return { visible: filteredDocuments.length, total: snapshot.documents.length };
      case "manuals":
        return { visible: manuals.length, total: manuals.length };
      case "domotics":
        return { visible: haEntities.length, total: haEntities.length };
      case "agenda":
        return { visible: filteredAgenda.length, total: agenda.length };
    }
  }, [
    manuals.length,
    haEntities.length,
    activeTab,
    filteredAlerts.length,
    snapshot.alerts.length,
    filteredAssets.length,
    snapshot.assets.length,
    filteredInventory.length,
    snapshot.inventory.length,
    filteredTelemetry.length,
    snapshot.telemetry.length,
    filteredDocuments.length,
    snapshot.documents.length,
    filteredAgenda.length,
    agenda.length,
  ]);

  const filtersActive =
    searchQuery.trim().length > 0 ||
    domainFilter !== "all" ||
    agendaKindFilter !== "all" ||
    (activeTab === "alerts" && severityFilter !== "all") ||
    (activeTab === "inventory" && invFilter !== "all") ||
    (activeTab === "agenda" && agendaFilter !== "all");

  function resetFilters() {
    setSearchQuery("");
    setSeverityFilter("all");
    setInvFilter("all");
    setAgendaFilter("all");
    setDomainFilter("all");
    setAgendaKindFilter("all");
  }

  async function runMutation(action: string, args: Record<string, unknown>, clearSel = false) {
    setMutating(true);
    setPartialErr(null);
    try {
      const r = await invoke<Record<string, unknown>>("hive_pane_action", { action, args });
      if (r && r.ok === false) {
        throw new Error(String(r.error || "Operation failed"));
      }
      setConfirmDeleteId(null);
      if (clearSel) setSelected(null);
      await loadAll(false);
    } catch (e) {
      setPartialErr(sanitizeLifeError(e));
    } finally {
      setMutating(false);
    }
  }

  async function handleAddSubmit(ev: React.FormEvent) {
    ev.preventDefault();
    const validation = validateAddRecord(addKind, {
      title: addTitle,
      qty: addQty,
      minQty: addMinQty,
    });
    if (validation) {
      setAddErr(validation);
      return;
    }
    setAddErr(null);
    setMutating(true);
    try {
      let res: Record<string, unknown>;
      if (addKind === "agenda") {
        res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: "life_agenda",
          args: {
            action: "add",
            kind: addSubKind,
            title: addTitle.trim(),
            due: addDue.trim() || undefined,
            notes: addNotes.trim() || undefined,
          },
        });
      } else if (addKind === "asset") {
        res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: "life_asset_upsert",
          args: {
            domain: addDomain,
            name: addTitle.trim(),
            kind: addSubKind.trim() || "equipment",
            location: addLocation.trim() || undefined,
            next_service_on: addDue.trim() || undefined,
            notes: addNotes.trim() || undefined,
          },
        });
      } else {
        res = await invoke<Record<string, unknown>>("hive_pane_action", {
          action: "life_inventory_upsert",
          args: {
            domain: addDomain,
            name: addTitle.trim(),
            qty: Number(addQty),
            unit: addUnit.trim() || "ea",
            min_qty: addMinQty.trim() ? Number(addMinQty) : undefined,
            location: addLocation.trim() || undefined,
          },
        });
      }
      if (res && res.ok === false) {
        throw new Error(String(res.error || "Save failed"));
      }
      setAddTitle("");
      setAddNotes("");
      setAddDue("");
      setAddLocation("");
      setAddMinQty("");
      setShowAdd(false);
      setActiveTab(addKind === "asset" ? "assets" : addKind === "inventory" ? "inventory" : "agenda");
      await loadAll(false);
    } catch (e) {
      setAddErr(sanitizeLifeError(e).summary);
    } finally {
      setMutating(false);
    }
  }

  async function copyNative(kind: "id" | "json", text: string) {
    try {
      await invoke("hud_clipboard_text", { text });
      setCopiedKey(kind);
      setTimeout(() => setCopiedKey(null), 1600);
    } catch (e) {
      setPartialErr(sanitizeLifeError(e));
    }
  }

  const paneStatus: PaneStatus = offline
    ? "error"
    : partialErr
      ? "warn"
      : kpis.alertsCritical > 0
        ? "error"
        : "live";

  const paneStatusLabel = offline
    ? "OFFLINE"
    : partialErr
      ? "DEGRADED"
      : kpis.alertsCritical > 0
        ? `${kpis.alertsCritical} CRIT`
        : "LIVE";

  const paneSubtitle = offline
    ? "Life Ops ledger unreachable"
    : loading
      ? "Loading operations ledger…"
      : `Operations ledger · Synced ${lastSyncTs}`;

  const latestTel = formatLifeTimestamp(kpis.telemetryLatestIso);

  const renderSortHead = (col: string, label: string, numeric = false, extraClass?: string) => {
    const cls = [numeric ? "num" : "", extraClass ?? ""].filter(Boolean).join(" ") || undefined;
    return (
      <th className={cls}>
        <button
          type="button"
          data-testid={`life-sort-${col}`}
          className={`act-sort-btn${sortCol === col ? " active" : ""}`}
          onClick={() => toggleSort(col)}
        >
          <span>{label}</span>
          {sortCol === col ? (
            sortDir === "asc" ? (
              <ArrowUp size={11} />
            ) : (
              <ArrowDown size={11} />
            )
          ) : null}
        </button>
      </th>
    );
  };

  const totalDbRecords =
    kpis.alertsTotal +
    kpis.assetsTotal +
    kpis.inventoryTotal +
    kpis.telemetryTotal +
    kpis.documentsTotal +
    agenda.length;

  return (
    <PaneShell
      title="BUTTERSAUCE · LIFE OPS"
      subtitle={paneSubtitle}
      status={paneStatus}
      statusLabel={paneStatusLabel}
      headerActions={
        <div className="life-header-actions" data-testid="life-header-actions">
          {!offline ? (
            <>
              <button
                type="button"
                data-testid="life-add-toggle"
                className={`act-btn compact ${showAdd ? "primary" : ""}`}
                onClick={() => {
                  setShowAdd((v) => !v);
                  setAddErr(null);
                }}
              >
                <Plus size={12} />
                <span>Add Record</span>
              </button>
              <button
                type="button"
                data-testid="life-refresh-btn"
                className="act-btn compact"
                disabled={refreshing}
                onClick={() => void loadAll(true)}
              >
                <RefreshCw size={11} />
                <span>{refreshing ? "Syncing…" : "Refresh"}</span>
              </button>
            </>
          ) : null}
        </div>
      }
    >
      <div className="life-workbench" data-testid="life-workbench">
        {/* Top Overview KPI Bar */}
        <div className="life-kpi-bar" data-testid="life-kpi-bar">
          <div className="life-kpi-card" data-testid="life-kpi-alerts">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Alerts</span>
              <span
                className={`life-kpi-val ${
                  offline
                    ? "muted"
                    : kpis.alertsCritical > 0
                      ? "err"
                      : kpis.alertsWarning > 0
                        ? "warn"
                        : kpis.alertsTotal === 0
                          ? ""
                          : "ok"
                }`}
              >
                {offline ? "—" : `${kpis.alertsTotal}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline
                ? "Unavailable"
                : kpis.alertsTotal === 0
                  ? "No active alerts"
                  : `${kpis.alertsCritical} crit · ${kpis.alertsWarning} warn · ${kpis.alertsInfo} info`}
            </div>
          </div>

          <div className="life-kpi-card" data-testid="life-kpi-assets">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Assets</span>
              <span className={`life-kpi-val ${offline ? "muted" : ""}`}>
                {offline ? "—" : `${kpis.assetsTotal}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline ? "—" : kpis.assetsTotal === 0 ? "No assets tracked" : "Registered assets"}
            </div>
          </div>

          <div className="life-kpi-card" data-testid="life-kpi-inventory">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Inventory</span>
              <span
                className={`life-kpi-val ${
                  offline ? "muted" : kpis.inventoryLowStock > 0 ? "warn" : ""
                }`}
              >
                {offline ? "—" : `${kpis.inventoryTotal}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline
                ? "—"
                : kpis.inventoryTotal === 0
                  ? "No stock items"
                  : kpis.inventoryHasThresholds
                    ? `${kpis.inventoryLowStock} low stock`
                    : "Stock items"}
            </div>
          </div>

          <div className="life-kpi-card" data-testid="life-kpi-telemetry">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Telemetry</span>
              <span className={`life-kpi-val ${offline ? "muted" : ""}`}>
                {offline ? "—" : `${kpis.telemetryTotal}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline ? (
                "—"
              ) : kpis.telemetryTotal === 0 ? (
                "No readings"
              ) : (
                <>
                  <span>{latestTel.age}</span>
                  {kpis.telemetryStale ? (
                    <span className="life-stale-tag" data-testid="life-telemetry-stale">
                      STALE
                    </span>
                  ) : null}
                </>
              )}
            </div>
          </div>

          <div className="life-kpi-card" data-testid="life-kpi-documents">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Documents</span>
              <span className={`life-kpi-val ${offline ? "muted" : ""}`}>
                {offline ? "—" : `${kpis.documentsTotal}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline ? "—" : kpis.documentsTotal === 0 ? "No indexed docs" : "Indexed records"}
            </div>
          </div>

          <div className="life-kpi-card" data-testid="life-kpi-agenda">
            <div className="life-kpi-top">
              <span className="life-kpi-label">Agenda</span>
              <span
                className={`life-kpi-val ${
                  offline ? "muted" : agendaDegraded ? "warn" : agenda.length > 0 ? "ok" : ""
                }`}
              >
                {offline ? "—" : `${agenda.length}`}
              </span>
            </div>
            <div className="life-kpi-sub">
              {offline ? (
                "—"
              ) : agendaDegraded ? (
                <>
                  <span>Store error</span>
                  <span className="life-stale-tag">STALE</span>
                </>
              ) : agenda.length === 0 ? (
                "No agenda items"
              ) : (
                `${kpis.agendaActive} active · ${kpis.agendaCompleted} done`
              )}
            </div>
          </div>
        </div>

        {/* Real Section Tabs */}
        <div className="life-tabs-bar" data-testid="life-tabs-bar">
          <div className={`life-tab-group${offline ? " disabled" : ""}`} role="tablist">
            {(
              [
                ["alerts", "Alerts", snapshot.alerts.length],
                ["assets", "Assets", snapshot.assets.length],
                ["inventory", "Inventory", snapshot.inventory.length],
                ["telemetry", "Telemetry", snapshot.telemetry.length],
                ["documents", "Documents", snapshot.documents.length],
                ["manuals", "Manuals (PDF)", manuals.length],
                ["domotics", "Smart Home", haEntities.length],
                ["agenda", "Agenda", agenda.length],
              ] as Array<[LifeTab, string, number]>
            ).map(([tab, label, count]) => (
              <button
                key={tab}
                type="button"
                role="tab"
                aria-selected={activeTab === tab}
                data-testid={`life-tab-${tab}`}
                className={`life-tab-btn${activeTab === tab ? " active" : ""}`}
                disabled={offline}
                onClick={() => switchTab(tab)}
              >
                <span>{label}</span>
                <span className="life-tab-count">{offline ? "—" : count}</span>
              </button>
            ))}
          </div>

          {!offline && filtersActive ? (
            <span className="life-visible-pill" data-testid="life-visible-count">
              {`Showing ${activeTotals.visible} / ${activeTotals.total}`}
            </span>
          ) : null}
        </div>

        {/* Toolbar: Search + Contextual Chips + Domain/Kind Select + Reset */}
        <div className="act-toolbar" data-testid="life-toolbar">
          <div className="act-toolbar-left">
            <div className={`act-search-wrap${offline ? " disabled" : ""}`}>
              <Search size={13} className="act-search-icon" />
              <input
                ref={searchRef}
                data-testid="life-search-input"
                className="act-search-input"
                value={searchQuery}
                disabled={offline}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={`Search ${formatLifeLabel(activeTab).toLowerCase()}… (/)`}
                aria-label="Search Life Ops records"
              />
              {searchQuery && !offline ? (
                <button
                  type="button"
                  data-testid="life-search-clear"
                  className="act-search-clear"
                  onClick={() => setSearchQuery("")}
                  aria-label="Clear search"
                >
                  <X size={12} />
                </button>
              ) : null}
            </div>

            {activeTab === "alerts" ? (
              <div className="act-chip-group" data-testid="life-alert-chips">
                <button
                  type="button"
                  data-testid="life-sev-all"
                  className={`act-chip${!offline && severityFilter === "all" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setSeverityFilter("all")}
                >
                  <span>All</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.alertsTotal}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-sev-critical"
                  className={`act-chip err${!offline && severityFilter === "critical" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setSeverityFilter("critical")}
                >
                  <span>Critical</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.alertsCritical}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-sev-warning"
                  className={`act-chip${!offline && severityFilter === "warning" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setSeverityFilter("warning")}
                >
                  <span>Warning</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.alertsWarning}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-sev-unacked"
                  className={`act-chip${!offline && severityFilter === "unacked" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setSeverityFilter("unacked")}
                >
                  <span>Unacked</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.alertsUnacked}</span>
                </button>
              </div>
            ) : null}

            {activeTab === "inventory" ? (
              <div className="act-chip-group" data-testid="life-inv-chips">
                <button
                  type="button"
                  data-testid="life-inv-all"
                  className={`act-chip${!offline && invFilter === "all" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setInvFilter("all")}
                >
                  <span>All Stock</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.inventoryTotal}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-inv-low"
                  className={`act-chip err${!offline && invFilter === "low" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setInvFilter("low")}
                >
                  <span>Low Stock</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.inventoryLowStock}</span>
                </button>
              </div>
            ) : null}

            {activeTab === "agenda" ? (
              <div className="act-chip-group" data-testid="life-agenda-chips">
                <button
                  type="button"
                  data-testid="life-agenda-all"
                  className={`act-chip${!offline && agendaFilter === "all" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setAgendaFilter("all")}
                >
                  <span>All</span>
                  <span className="act-chip-count">{offline ? "—" : agenda.length}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-agenda-active"
                  className={`act-chip ok${!offline && agendaFilter === "active" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setAgendaFilter("active")}
                >
                  <span>Active</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.agendaActive}</span>
                </button>
                <button
                  type="button"
                  data-testid="life-agenda-completed"
                  className={`act-chip${!offline && agendaFilter === "completed" ? " active" : ""}`}
                  disabled={offline}
                  onClick={() => setAgendaFilter("completed")}
                >
                  <span>Completed</span>
                  <span className="act-chip-count">{offline ? "—" : kpis.agendaCompleted}</span>
                </button>
              </div>
            ) : null}
          </div>

          <div className="act-toolbar-right">
            {activeTab === "agenda" ? (
              <select
                data-testid="life-kind-select"
                className="act-select"
                value={agendaKindFilter}
                disabled={offline}
                onChange={(e) => setAgendaKindFilter(e.target.value)}
                aria-label="Filter agenda by kind"
              >
                <option value="all">
                  {offline || agendaKindOptions.length === 0
                    ? "All Kinds"
                    : `All Kinds (${agendaKindOptions.length})`}
                </option>
                {agendaKindOptions.map(([k, count]) => (
                  <option key={k} value={k}>
                    {`${formatLifeLabel(k)} (${count})`}
                  </option>
                ))}
              </select>
            ) : (
              <select
                data-testid="life-domain-select"
                className="act-select"
                value={domainFilter}
                disabled={offline}
                onChange={(e) => setDomainFilter(e.target.value)}
                aria-label="Filter by domain"
              >
                <option value="all">
                  {offline || domainOptions.length === 0
                    ? "All Domains"
                    : `All Domains (${domainOptions.length})`}
                </option>
                {domainOptions.map(([d, count]) => (
                  <option key={d} value={d}>
                    {`${formatLifeLabel(d)} (${count})`}
                  </option>
                ))}
              </select>
            )}

            {filtersActive && !offline && activeTotals.visible > 0 ? (
              <button
                type="button"
                data-testid="life-reset-filters"
                className="act-btn"
                onClick={resetFilters}
              >
                <RotateCcw size={12} />
                <span>Reset</span>
              </button>
            ) : null}
          </div>
        </div>

        {/* Inline Add Record Drawer */}
        {!offline && showAdd ? (
          <form
            className="life-add-drawer"
            data-testid="life-add-form"
            onSubmit={(e) => void handleAddSubmit(e)}
          >
            <div className="life-add-row">
              <select
                data-testid="life-add-kind"
                className="life-add-select"
                value={addKind}
                onChange={(e) => {
                  const v = e.target.value as "agenda" | "asset" | "inventory";
                  setAddKind(v);
                  setAddErr(null);
                  setAddSubKind(v === "agenda" ? "task" : "equipment");
                }}
                aria-label="Record type"
              >
                <option value="agenda">Agenda Item</option>
                <option value="asset">Asset</option>
                <option value="inventory">Inventory Item</option>
              </select>

              <input
                data-testid="life-add-title"
                className="life-add-input"
                style={{ flex: "1 1 220px" }}
                value={addTitle}
                onChange={(e) => {
                  setAddTitle(e.target.value);
                  if (addErr) setAddErr(null);
                }}
                placeholder={
                  addKind === "agenda"
                    ? "Task or reminder title…"
                    : addKind === "asset"
                      ? "Asset name (e.g. Primary NVMe SSD)…"
                      : "Inventory item name…"
                }
              />

              {addKind === "agenda" ? (
                <>
                  <select
                    data-testid="life-add-subkind"
                    className="life-add-select"
                    value={addSubKind}
                    onChange={(e) => setAddSubKind(e.target.value)}
                    aria-label="Agenda kind"
                  >
                    <option value="task">Task</option>
                    <option value="reminder">Reminder</option>
                    <option value="agenda">Agenda</option>
                    <option value="alert">Threshold Alert</option>
                  </select>
                  <input
                    data-testid="life-add-due"
                    className="life-add-input"
                    style={{ width: 140 }}
                    value={addDue}
                    onChange={(e) => setAddDue(e.target.value)}
                    placeholder="Due (+2h, HH:MM)"
                  />
                </>
              ) : (
                <select
                  data-testid="life-add-domain"
                  className="life-add-select"
                  value={addDomain}
                  onChange={(e) => setAddDomain(e.target.value)}
                  aria-label="Domain"
                >
                  <option value="home">Home</option>
                  <option value="auto">Auto</option>
                  <option value="lab">Lab</option>
                  <option value="fleet">Fleet</option>
                </select>
              )}

              {addKind === "inventory" ? (
                <>
                  <input
                    data-testid="life-add-qty"
                    className="life-add-input"
                    style={{ width: 78 }}
                    value={addQty}
                    onChange={(e) => setAddQty(e.target.value)}
                    placeholder="Qty"
                  />
                  <input
                    data-testid="life-add-unit"
                    className="life-add-input"
                    style={{ width: 68 }}
                    value={addUnit}
                    onChange={(e) => setAddUnit(e.target.value)}
                    placeholder="Unit"
                  />
                  <input
                    data-testid="life-add-minqty"
                    className="life-add-input"
                    style={{ width: 92 }}
                    value={addMinQty}
                    onChange={(e) => setAddMinQty(e.target.value)}
                    placeholder="Min threshold"
                  />
                </>
              ) : null}

              {addKind !== "agenda" ? (
                <input
                  data-testid="life-add-location"
                  className="life-add-input"
                  style={{ width: 140 }}
                  value={addLocation}
                  onChange={(e) => setAddLocation(e.target.value)}
                  placeholder="Location"
                />
              ) : null}

              <button
                type="submit"
                data-testid="life-add-submit"
                className="act-btn compact primary"
                disabled={mutating}
              >
                <span>{mutating ? "Saving…" : "Save"}</span>
              </button>
              <button
                type="button"
                data-testid="life-add-cancel"
                className="act-btn compact"
                onClick={() => {
                  setShowAdd(false);
                  setAddErr(null);
                }}
              >
                Cancel
              </button>
            </div>
            {addErr ? (
              <div className="life-form-err" data-testid="life-add-error" role="alert">
                {addErr}
              </div>
            ) : null}
          </form>
        ) : null}

        {/* Partial Error Banner */}
        {!offline && partialErr ? (
          <div className="act-partial-banner" data-testid="life-partial-banner" role="alert">
            <div className="act-partial-left">
              <AlertTriangle size={14} style={{ flexShrink: 0 }} />
              <span className="act-partial-text">{partialErr.summary}</span>
            </div>
            <div className="act-partial-actions">
              <details className="act-details" style={{ width: "auto" }}>
                <summary>Diagnostics</summary>
                <pre>{partialErr.detail}</pre>
              </details>
              <button
                type="button"
                data-testid="life-partial-retry"
                className="act-btn compact primary"
                onClick={() => void loadAll(true)}
              >
                Retry
              </button>
              <button
                type="button"
                data-testid="life-partial-dismiss"
                className="act-btn compact"
                onClick={() => setPartialErr(null)}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : null}

        {/* Main Workspace: Offline | Table + Inspector */}
        {offline ? (
          <div className="act-main-panel">
            <div className="act-center-state" data-testid="life-offline-panel" role="status">
              <div className="act-state-card">
                <WifiOff size={26} color="#f87171" />
                <div className="act-state-title">Life Ops Offline</div>
                <div className="act-state-sub">
                  Could not reach the local Hive ledger or agenda store. Verify that buttersauce-hive is
                  running and retry.
                </div>
                <button
                  type="button"
                  data-testid="life-offline-retry"
                  className="act-btn primary"
                  disabled={refreshing}
                  onClick={() => void loadAll(true)}
                >
                  <RefreshCw size={12} />
                  <span>{refreshing ? "Retrying…" : "Retry Connection"}</span>
                </button>
                <details className="act-details">
                  <summary>Technical Diagnostics</summary>
                  <pre>{offlineDiag || "No response from Hive Life Ops endpoints."}</pre>
                </details>
              </div>
            </div>
          </div>
        ) : (
          <div
            className={`act-workspace${selected ? " with-inspector" : ""}`}
            data-testid="life-workspace"
          >
            <div className="act-main-panel" data-testid="life-main-panel">
              {activeTab === "manuals" ? (
                <div className="settings-stack hud-scroll" style={{ padding: 14, overflowY: "auto", height: "100%" }} data-testid="life-manuals-panel">
                  <div className="settings-card">
                    <div className="settings-card-head">
                      <div>
                        <h3 className="settings-card-title">
                          <BookOpen size={15} style={{ verticalAlign: "-2px", marginRight: 6 }} />
                          Local PDF Manual Vault
                        </h3>
                        <p className="settings-card-desc">
                          Import car, home, or lab workshop manuals. Pages are extracted via sandboxed pdftotext (with Tesseract OCR fallback) and indexed with exact page citations.
                        </p>
                      </div>
                    </div>

                    <div className="settings-inline-row" style={{ flexWrap: "wrap", gap: 8, marginTop: 8 }}>
                      <select
                        className="act-select"
                        data-testid="manual-category-select"
                        value={manualCategory}
                        onChange={(e) => setManualCategory(e.target.value as "car" | "home" | "lab")}
                      >
                        <option value="car">Car Maintenance</option>
                        <option value="home">Home Maintenance</option>
                        <option value="lab">Lab & Datasheets</option>
                      </select>
                      <input
                        className="settings-input"
                        style={{ maxWidth: 180 }}
                        data-testid="manual-asset-tag"
                        value={manualAssetTag}
                        onChange={(e) => setManualAssetTag(e.target.value)}
                        placeholder="Asset tag (e.g. Civic-2019)"
                      />
                      <input
                        className="settings-input"
                        style={{ maxWidth: 220 }}
                        data-testid="manual-title-input"
                        value={manualTitleInput}
                        onChange={(e) => setManualTitleInput(e.target.value)}
                        placeholder="Optional title"
                      />
                      <label className="act-btn primary" style={{ cursor: "pointer" }} data-testid="manual-upload-label">
                        <Upload size={12} />
                        <span>{manualImporting ? "Indexing PDF…" : "Add Manual (PDF)"}</span>
                        <input
                          type="file"
                          accept=".pdf,application/pdf"
                          data-testid="manual-file-input"
                          style={{ display: "none" }}
                          disabled={manualImporting}
                          onChange={(e) => void handleManualFileChange(e)}
                        />
                      </label>
                    </div>

                    {manualStatusMsg ? (
                      <div className="settings-banner ok" style={{ marginTop: 8 }} data-testid="manual-status-banner">
                        {manualStatusMsg}
                      </div>
                    ) : null}
                    {manualErrMsg ? (
                      <div className="settings-banner err" style={{ marginTop: 8 }} data-testid="manual-err-banner">
                        {manualErrMsg}
                      </div>
                    ) : null}
                  </div>

                  <div className="settings-card">
                    <form onSubmit={(e) => void handleManualSearch(e)} className="settings-inline-row" style={{ gap: 8 }}>
                      <input
                        className="settings-input"
                        data-testid="manual-search-input"
                        value={manualSearchQuery}
                        onChange={(e) => setManualSearchQuery(e.target.value)}
                        placeholder='Search manuals (e.g. "caliper torque", "error E04", "SPI1 pinout")'
                      />
                      <button
                        type="submit"
                        className="act-btn primary"
                        data-testid="manual-search-btn"
                        disabled={manualSearching}
                      >
                        <Search size={12} /> {manualSearching ? "Searching…" : "Search Citations"}
                      </button>
                    </form>

                    {manualSearchHits.length > 0 ? (
                      <div className="settings-stack" style={{ marginTop: 10 }} data-testid="manual-search-results">
                        {manualSearchHits.map((hit, idx) => (
                          <div
                            key={`${hit.manual_id}-${hit.page_start}-${idx}`}
                            className="settings-doctor-row"
                            data-testid={`manual-hit-${idx}`}
                          >
                            <div>
                              <div className="settings-doctor-name">
                                {hit.title}{" "}
                                <span className="settings-status-pill ok mono" data-testid={`manual-citation-${idx}`}>
                                  {hit.citation}
                                </span>
                              </div>
                              <div className="settings-doctor-detail" style={{ marginTop: 4 }}>
                                {hit.snippet}
                              </div>
                              <div className="settings-doctor-detail mono" style={{ marginTop: 2, opacity: 0.8 }}>
                                {hit.category.toUpperCase()}
                                {hit.asset_tag ? ` · ${hit.asset_tag}` : ""} · {hit.extraction}
                              </div>
                            </div>
                          </div>
                        ))}
                      </div>
                    ) : null}
                  </div>

                  <div className="settings-card">
                    <div className="settings-card-head">
                      <h3 className="settings-card-title">Indexed Manuals ({manuals.length})</h3>
                      <button type="button" className="act-btn" onClick={() => void loadManuals()}>
                        <RefreshCw size={12} /> Refresh
                      </button>
                    </div>
                    {manuals.length === 0 ? (
                      <div className="settings-doctor-detail" data-testid="manuals-empty-hint">
                        No PDF manuals imported yet. Upload a car, home, or lab datasheet above to enable page-cited search.
                      </div>
                    ) : (
                      <div className="settings-stack" data-testid="manuals-list">
                        {manuals.map((m) => (
                          <div key={m.id} className="settings-doctor-row" data-testid={`manual-row-${m.id}`}>
                            <div>
                              <div className="settings-doctor-name">{m.title}</div>
                              <div className="settings-doctor-detail mono">
                                {m.filename} · {m.category}
                                {m.asset_tag ? ` · ${m.asset_tag}` : ""} · {m.page_count}p
                                {m.ocr_pages > 0 ? ` (${m.ocr_pages} OCR)` : ""}
                              </div>
                            </div>
                            {confirmDeleteManualId === m.id ? (
                              <div className="settings-inline-row">
                                <button
                                  type="button"
                                  className="act-btn primary"
                                  data-testid={`manual-confirm-delete-${m.id}`}
                                  onClick={() => void handleDeleteManual(m.id)}
                                >
                                  Confirm Delete
                                </button>
                                <button
                                  type="button"
                                  className="act-btn"
                                  onClick={() => setConfirmDeleteManualId(null)}
                                >
                                  Cancel
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="act-btn"
                                data-testid={`manual-delete-${m.id}`}
                                onClick={() => setConfirmDeleteManualId(m.id)}
                              >
                                <Trash2 size={12} /> Remove
                              </button>
                            )}
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              ) : activeTab === "domotics" ? (
                <div className="settings-stack hud-scroll" style={{ padding: 14, overflowY: "auto", height: "100%" }} data-testid="life-domotics-panel">
                  <div className="settings-card">
                    <div className="settings-card-head">
                      <div>
                        <h3 className="settings-card-title">
                          <Home size={15} style={{ verticalAlign: "-2px", marginRight: 6 }} />
                          Smart Home Entities (Home Assistant)
                        </h3>
                        <p className="settings-card-desc">
                          Pair your Home Assistant instance or MQTT broker in Settings → Domotics. All mutating controls require explicit Ask-First confirmation.
                        </p>
                      </div>
                      <button
                        type="button"
                        className="act-btn primary"
                        data-testid="life-domotics-refresh"
                        disabled={haLoading}
                        onClick={() => void loadSmartHome()}
                      >
                        <RefreshCw size={12} /> {haLoading ? "Syncing…" : "Sync Entities"}
                      </button>
                    </div>

                    {haNotice ? <div className="settings-banner ok">{haNotice}</div> : null}
                    {haError ? <div className="settings-banner err">{haError}</div> : null}

                    {haPending ? (
                      <div className="settings-banner warn" style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                        <span>
                          <ShieldAlert size={13} style={{ verticalAlign: "-2px", marginRight: 5 }} />
                          {haPending.message}
                        </span>
                        <div className="settings-inline-row">
                          <button
                            type="button"
                            className="act-btn primary"
                            onClick={() =>
                              void handleSmartHomeAction(
                                haPending.domain,
                                haPending.service,
                                haPending.entity_id,
                                true
                              )
                            }
                          >
                            Confirm
                          </button>
                          <button
                            type="button"
                            className="act-btn"
                            onClick={() => setHaPending(null)}
                          >
                            Cancel
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {haEntities.length === 0 ? (
                      <div className="settings-doctor-detail" style={{ marginTop: 8 }}>
                        Click Sync Entities after pairing Home Assistant in Settings → Domotics.
                      </div>
                    ) : (
                      <div className="settings-stack" style={{ marginTop: 10 }}>
                        {haEntities.slice(0, 20).map((ent) => {
                          const controllable = ["light", "switch", "lock", "fan", "cover"].includes(
                            ent.domain
                          );
                          const svc =
                            ent.domain === "lock"
                              ? ent.state === "locked"
                                ? "unlock"
                                : "lock"
                              : "toggle";
                          return (
                            <div key={ent.entity_id} className="settings-doctor-row">
                              <div>
                                <div className="settings-doctor-name">{ent.friendly_name ?? ent.name ?? ent.entity_id}</div>
                                <div className="settings-doctor-detail mono">
                                  {ent.entity_id} · {ent.state}
                                  {ent.unit ? ` ${ent.unit}` : ""}
                                </div>
                              </div>
                              {controllable ? (
                                <button
                                  type="button"
                                  className="act-btn"
                                  onClick={() =>
                                    void handleSmartHomeAction(ent.domain, svc, ent.entity_id, false)
                                  }
                                >
                                  {svc === "toggle" ? "Toggle" : svc === "unlock" ? "Unlock" : "Lock"}
                                </button>
                              ) : (
                                <span className="settings-status-pill ok">Sensor</span>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </div>
              ) : activeTotals.visible === 0 ? (
                <div className="act-center-state" data-testid="life-empty-state">
                  <div className="act-state-card">
                    {filtersActive ? (
                      <Search size={24} color="#94a3b8" />
                    ) : activeTab === "documents" ? (
                      <FileText size={24} color="#38bdf8" />
                    ) : activeTab === "inventory" ? (
                      <Package size={24} color="#38bdf8" />
                    ) : (
                      <Inbox size={24} color="#94a3b8" />
                    )}
                    <div className="act-state-title">
                      {filtersActive
                        ? `No Matching ${formatLifeLabel(activeTab)}`
                        : totalDbRecords === 0
                          ? "Operations Ledger Empty"
                          : `No ${formatLifeLabel(activeTab)} Recorded`}
                    </div>
                    <div className="act-state-sub">
                      {filtersActive
                        ? "Adjust or reset your search query or filters to view matching records."
                        : activeTab === "alerts"
                          ? "Active system, disk SMART, and service-due alerts raised by Hive watchers will appear here."
                          : activeTab === "telemetry"
                            ? "Persisted hardware, disk, and home sensor readings recorded in life.sqlite will appear here."
                            : activeTab === "documents"
                              ? "Indexed warranties, bills, manuals, and OCR-extracted records linked to assets will appear here."
                              : "Use Add Record to register new entries into the local persistent SQLite ledger."}
                    </div>
                    {filtersActive ? (
                      <button
                        type="button"
                        data-testid="life-empty-reset"
                        className="act-btn primary"
                        onClick={resetFilters}
                      >
                        <RotateCcw size={12} />
                        <span>Reset Filters</span>
                      </button>
                    ) : totalDbRecords === 0 ||
                      activeTab === "assets" ||
                      activeTab === "inventory" ||
                      activeTab === "agenda" ? (
                      <button
                        type="button"
                        data-testid="life-empty-add"
                        className="act-btn primary"
                        onClick={() => {
                          setAddKind(
                            activeTab === "assets"
                              ? "asset"
                              : activeTab === "inventory"
                                ? "inventory"
                                : "agenda"
                          );
                          setShowAdd(true);
                        }}
                      >
                        <Plus size={12} />
                        <span>Add Record</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : (
                <div className="life-table-scroll-wrap">
                  <div className="act-table-wrap hud-scroll" data-testid={`life-table-${activeTab}`}>
                    {activeTab === "alerts" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col style={{ width: 92 }} />
                          <col />
                          <col className="life-col-secondary" style={{ width: 92 }} />
                          <col className="life-col-secondary" style={{ width: 170 }} />
                          <col style={{ width: 80 }} />
                          <col style={{ width: 88 }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("severity", "Severity", false, "life-badge-cell")}
                            {renderSortHead("title", "Alert")}
                            {renderSortHead("domain", "Domain", false, "life-col-secondary")}
                            <th className="life-col-secondary">Asset</th>
                            {renderSortHead("status", "State", false, "life-badge-cell")}
                            {renderSortHead("time", "Raised", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredAlerts.map((a) => {
                            const tm = formatLifeTimestamp(a.created_at);
                            const isSel = selected?.tab === "alerts" && selected.item.id === a.id;
                            return (
                              <tr
                                key={a.id}
                                data-testid={`life-row-${a.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "alerts", item: a });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td className="life-badge-cell">
                                  <span
                                    className={`act-badge ${
                                      a.severity === "critical"
                                        ? "err"
                                        : a.severity === "warning"
                                          ? "warn"
                                          : "info"
                                    }`}
                                  >
                                    {formatLifeLabel(a.severity)}
                                  </span>
                                </td>
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {a.title}
                                </td>
                                <td className="life-col-secondary">{formatLifeLabel(a.domain)}</td>
                                <td className="life-col-secondary">
                                  {resolveAssetLabel(a.asset_id)}
                                </td>
                                <td className="life-badge-cell">
                                  <span className={`act-badge ${a.pushed ? "ok" : "warn"}`}>
                                    {a.pushed ? "Acked" : "Open"}
                                  </span>
                                </td>
                                <td className="num">{tm.age}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}

                    {activeTab === "assets" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col />
                          <col style={{ width: 108 }} />
                          <col className="life-col-secondary" style={{ width: 92 }} />
                          <col className="life-col-secondary" style={{ width: 160 }} />
                          <col style={{ width: 112 }} />
                          <col style={{ width: 88 }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("name", "Asset")}
                            {renderSortHead("kind", "Category", false, "life-badge-cell")}
                            {renderSortHead("domain", "Domain", false, "life-col-secondary")}
                            <th className="life-col-secondary">Location</th>
                            {renderSortHead("service", "Next Service")}
                            {renderSortHead("time", "Updated", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredAssets.map((a) => {
                            const tm = formatLifeTimestamp(a.updated_at);
                            const isSel = selected?.tab === "assets" && selected.item.id === a.id;
                            return (
                              <tr
                                key={a.id}
                                data-testid={`life-row-${a.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "assets", item: a });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {a.name}
                                </td>
                                <td className="life-badge-cell">
                                  <span className="act-badge info">{formatLifeLabel(a.kind)}</span>
                                </td>
                                <td className="life-col-secondary">{formatLifeLabel(a.domain)}</td>
                                <td className="life-col-secondary">{a.location || "—"}</td>
                                <td style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                                  {a.next_service_on || "—"}
                                </td>
                                <td className="num">{tm.age}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}

                    {activeTab === "inventory" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col />
                          <col className="life-col-secondary" style={{ width: 90 }} />
                          <col style={{ width: 102 }} />
                          <col className="life-col-secondary" style={{ width: 150 }} />
                          <col style={{ width: 106 }} />
                          <col style={{ width: 88 }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("name", "Item")}
                            {renderSortHead("domain", "Domain", false, "life-col-secondary")}
                            {renderSortHead("qty", "Stock", true)}
                            {renderSortHead("location", "Location", false, "life-col-secondary")}
                            <th className="life-badge-cell">Status</th>
                            {renderSortHead("time", "Updated", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredInventory.map((it) => {
                            const low = isInventoryLowStock(it);
                            const tm = formatLifeTimestamp(it.updated_at);
                            const isSel =
                              selected?.tab === "inventory" && selected.item.id === it.id;
                            return (
                              <tr
                                key={it.id}
                                data-testid={`life-row-${it.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "inventory", item: it });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {it.name}
                                </td>
                                <td className="life-col-secondary">{formatLifeLabel(it.domain)}</td>
                                <td className="num">{`${it.qty} ${it.unit}`}</td>
                                <td className="life-col-secondary">{it.location || "—"}</td>
                                <td className="life-badge-cell">
                                  <span className={`act-badge ${low ? "warn" : "ok"}`}>
                                    {low
                                      ? `Low (≤ ${it.min_qty})`
                                      : it.min_qty !== null
                                        ? "Healthy"
                                        : "Tracked"}
                                  </span>
                                </td>
                                <td className="num">{tm.age}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}

                    {activeTab === "telemetry" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col style={{ width: "17%" }} />
                          <col style={{ width: "24%" }} />
                          <col style={{ width: "15%" }} />
                          <col className="life-col-secondary" style={{ width: "13%" }} />
                          <col style={{ width: "31%" }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("source", "Source")}
                            {renderSortHead("metric", "Metric")}
                            {renderSortHead("value", "Value", true)}
                            {renderSortHead("domain", "Domain", false, "life-col-secondary")}
                            {renderSortHead("time", "Recorded", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredTelemetry.map((t) => {
                            const tm = formatLifeTimestamp(t.at);
                            const isSel =
                              selected?.tab === "telemetry" && selected.item.id === t.id;
                            return (
                              <tr
                                key={t.id}
                                data-testid={`life-row-${t.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "telemetry", item: t });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
                                  {t.source}
                                </td>
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {formatLifeLabel(t.metric)}
                                </td>
                                <td className="num">{formatTelemetryValue(t.value, t.unit)}</td>
                                <td className="life-col-secondary">{formatLifeLabel(t.domain)}</td>
                                <td className="num">{`${tm.short} (${tm.age})`}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}

                    {activeTab === "documents" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col />
                          <col style={{ width: 108 }} />
                          <col className="life-col-secondary" style={{ width: 92 }} />
                          <col className="life-col-secondary" style={{ width: 170 }} />
                          <col style={{ width: 138 }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("title", "Document")}
                            {renderSortHead("kind", "Type", false, "life-badge-cell")}
                            {renderSortHead("domain", "Domain", false, "life-col-secondary")}
                            <th className="life-col-secondary">Asset / Due</th>
                            {renderSortHead("time", "Indexed", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredDocuments.map((d) => {
                            const tm = formatLifeTimestamp(d.created_at);
                            const isSel =
                              selected?.tab === "documents" && selected.item.id === d.id;
                            return (
                              <tr
                                key={d.id}
                                data-testid={`life-row-${d.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "documents", item: d });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {d.title}
                                </td>
                                <td className="life-badge-cell">
                                  <span className="act-badge info">{formatLifeLabel(d.kind)}</span>
                                </td>
                                <td className="life-col-secondary">{formatLifeLabel(d.domain)}</td>
                                <td className="life-col-secondary">
                                  {d.due_on || resolveAssetLabel(d.asset_id)}
                                </td>
                                <td className="num">{tm.short}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}

                    {activeTab === "agenda" ? (
                      <table className="act-table life-table">
                        <colgroup>
                          <col style={{ width: 132 }} />
                          <col />
                          <col style={{ width: 102 }} />
                          <col className="life-col-secondary" style={{ width: 96 }} />
                          <col style={{ width: 224 }} />
                        </colgroup>
                        <thead>
                          <tr>
                            {renderSortHead("kind", "Type", false, "life-badge-cell")}
                            {renderSortHead("title", "Title")}
                            {renderSortHead("status", "Status", false, "life-badge-cell")}
                            <th className="life-col-secondary">Repeat</th>
                            {renderSortHead("time", "Due / Created", true)}
                          </tr>
                        </thead>
                        <tbody>
                          {filteredAgenda.map((ag) => {
                            const isDone = ag.status.toLowerCase() === "completed";
                            const tm = formatLifeTimestamp(ag.due_at || ag.created_at);
                            const isSel =
                              selected?.tab === "agenda" && selected.item.id === ag.id;
                            return (
                              <tr
                                key={ag.id}
                                data-testid={`life-row-${ag.id}`}
                                className={isSel ? "selected" : undefined}
                                onClick={() => {
                                  setSelected({ tab: "agenda", item: ag });
                                  setConfirmDeleteId(null);
                                }}
                              >
                                <td className="life-badge-cell">
                                  <span className="act-badge info">{formatLifeLabel(ag.kind)}</span>
                                </td>
                                <td style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {ag.title}
                                </td>
                                <td className="life-badge-cell">
                                  <span className={`act-badge ${isDone ? "ok" : "info"}`}>
                                    {formatLifeLabel(ag.status)}
                                  </span>
                                </td>
                                <td className="life-col-secondary">{formatLifeLabel(ag.repeat)}</td>
                                <td className="num">
                                  {ag.due_at ? `${tm.short} (${tm.age})` : tm.age}
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}
                  </div>
                </div>
              )}
            </div>

            {/* Right-Side Framed Inspector Drawer */}
            {selected ? (
              <aside className="act-inspector" data-testid="life-inspector">
                <div className="act-insp-header">
                  <div className="act-insp-title-block">
                    <div className="act-row-badges">
                      <span className="act-badge info">{formatLifeLabel(selected.tab)}</span>
                      {selected.tab === "alerts" ? (
                        <span
                          className={`act-badge ${
                            selected.item.severity === "critical"
                              ? "err"
                              : selected.item.severity === "warning"
                                ? "warn"
                                : "info"
                          }`}
                        >
                          {formatLifeLabel(selected.item.severity)}
                        </span>
                      ) : null}
                      {selected.tab === "agenda" ? (
                        <span
                          className={`act-badge ${
                            selected.item.status === "completed" ? "ok" : "info"
                          }`}
                        >
                          {formatLifeLabel(selected.item.status)}
                        </span>
                      ) : null}
                    </div>
                    <div className="act-insp-id" data-testid="life-insp-id">
                      {selected.item.id}
                    </div>
                  </div>
                  <button
                    type="button"
                    data-testid="life-insp-close"
                    className="hud-icon-btn close"
                    onClick={() => {
                      setSelected(null);
                      setConfirmDeleteId(null);
                    }}
                    aria-label="Close inspector"
                  >
                    <X size={13} />
                  </button>
                </div>

                <div className="act-insp-scroll-wrap">
                  <div className="act-insp-body hud-scroll">
                    {selected.tab === "alerts" ? (
                      <>
                        <div className="act-insp-section">
                          <div className="act-insp-sec-head">
                            <span className="act-insp-sec-title">Alert Detail</span>
                            <span className="act-insp-sec-meta">
                              {formatLifeTimestamp(selected.item.created_at).age}
                            </span>
                          </div>
                          <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
                            {selected.item.title}
                          </div>
                          <div className="act-insp-copy-box">
                            {selected.item.body || "No additional detail recorded."}
                          </div>
                        </div>
                        <div className="act-insp-section">
                          <div className="act-insp-sec-head">
                            <span className="act-insp-sec-title">Metadata</span>
                          </div>
                          <div className="act-insp-kv-grid">
                            <div className="act-insp-kv">
                              <span className="act-insp-k">Domain</span>
                              <span className="act-insp-v">
                                {formatLifeLabel(selected.item.domain)}
                              </span>
                            </div>
                            <div className="act-insp-kv">
                              <span className="act-insp-k">State</span>
                              <span className="act-insp-v">
                                {selected.item.pushed ? "Acknowledged" : "Unacknowledged"}
                              </span>
                            </div>
                            <div className="act-insp-kv">
                              <span className="act-insp-k">Asset</span>
                              <span className="act-insp-v">
                                {resolveAssetLabel(selected.item.asset_id)}
                              </span>
                            </div>
                            <div className="act-insp-kv">
                              <span className="act-insp-k">Due On</span>
                              <span className="act-insp-v">{selected.item.due_on || "—"}</span>
                            </div>
                          </div>
                        </div>
                      </>
                    ) : null}

                    {selected.tab === "assets" ? (
                      <div className="act-insp-section">
                        <div className="act-insp-sec-head">
                          <span className="act-insp-sec-title">Asset Specification</span>
                          <span className="act-insp-sec-meta">
                            {formatLifeTimestamp(selected.item.updated_at).age}
                          </span>
                        </div>
                        <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
                          {selected.item.name}
                        </div>
                        <div className="act-insp-kv-grid">
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Category</span>
                            <span className="act-insp-v">{formatLifeLabel(selected.item.kind)}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Domain</span>
                            <span className="act-insp-v">
                              {formatLifeLabel(selected.item.domain)}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Location</span>
                            <span className="act-insp-v">{selected.item.location || "—"}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Serial</span>
                            <span className="act-insp-v">{selected.item.serial || "—"}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Installed</span>
                            <span className="act-insp-v">{selected.item.installed_on || "—"}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Next Service</span>
                            <span className="act-insp-v">
                              {selected.item.next_service_on || "—"}
                            </span>
                          </div>
                        </div>
                        {selected.item.notes ? (
                          <div className="act-insp-copy-box" style={{ marginTop: 4 }}>
                            {selected.item.notes}
                          </div>
                        ) : null}
                      </div>
                    ) : null}

                    {selected.tab === "inventory" ? (
                      <div className="act-insp-section">
                        <div className="act-insp-sec-head">
                          <span className="act-insp-sec-title">Inventory Stock</span>
                          <span className="act-insp-sec-meta">
                            {formatLifeTimestamp(selected.item.updated_at).age}
                          </span>
                        </div>
                        <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
                          {selected.item.name}
                        </div>
                        <div className="act-insp-kv-grid">
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Quantity</span>
                            <span className="act-insp-v">
                              {`${selected.item.qty} ${selected.item.unit}`}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Min Threshold</span>
                            <span className="act-insp-v">
                              {selected.item.min_qty !== null
                                ? `${selected.item.min_qty} ${selected.item.unit}`
                                : "—"}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Location</span>
                            <span className="act-insp-v">{selected.item.location || "—"}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">SKU / Barcode</span>
                            <span className="act-insp-v">
                              {selected.item.sku || selected.item.barcode || "—"}
                            </span>
                          </div>
                        </div>
                      </div>
                    ) : null}

                    {selected.tab === "telemetry" ? (
                      <div className="act-insp-section">
                        <div className="act-insp-sec-head">
                          <span className="act-insp-sec-title">Sensor Telemetry</span>
                          <span className="act-insp-sec-meta">
                            {formatLifeTimestamp(selected.item.at).age}
                          </span>
                        </div>
                        <div className="act-insp-kv-grid">
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Source</span>
                            <span className="act-insp-v">{selected.item.source}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Metric</span>
                            <span className="act-insp-v">
                              {formatLifeLabel(selected.item.metric)}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Value</span>
                            <span className="act-insp-v">
                              {formatTelemetryValue(selected.item.value, selected.item.unit)}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Recorded</span>
                            <span className="act-insp-v">
                              {formatLifeTimestamp(selected.item.at).full}
                            </span>
                          </div>
                        </div>
                      </div>
                    ) : null}

                    {selected.tab === "documents" ? (
                      <div className="act-insp-section">
                        <div className="act-insp-sec-head">
                          <span className="act-insp-sec-title">Indexed Document</span>
                          <span className="act-insp-sec-meta">
                            {formatLifeTimestamp(selected.item.created_at).age}
                          </span>
                        </div>
                        <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
                          {selected.item.title}
                        </div>
                        <div className="act-insp-kv-grid">
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Type</span>
                            <span className="act-insp-v">{formatLifeLabel(selected.item.kind)}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Due On</span>
                            <span className="act-insp-v">{selected.item.due_on || "—"}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Linked Asset</span>
                            <span className="act-insp-v">
                              {resolveAssetLabel(selected.item.asset_id)}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Path</span>
                            <span className="act-insp-v">{selected.item.path || "—"}</span>
                          </div>
                        </div>
                      </div>
                    ) : null}

                    {selected.tab === "agenda" ? (
                      <div className="act-insp-section">
                        <div className="act-insp-sec-head">
                          <span className="act-insp-sec-title">Agenda Entry</span>
                          <span className="act-insp-sec-meta">
                            {formatLifeTimestamp(selected.item.created_at).age}
                          </span>
                        </div>
                        <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
                          {selected.item.title}
                        </div>
                        <div className="act-insp-kv-grid">
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Kind</span>
                            <span className="act-insp-v">{formatLifeLabel(selected.item.kind)}</span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Repeat</span>
                            <span className="act-insp-v">
                              {formatLifeLabel(selected.item.repeat)}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Due At</span>
                            <span className="act-insp-v">
                              {selected.item.due_at
                                ? formatLifeTimestamp(selected.item.due_at).full
                                : "—"}
                            </span>
                          </div>
                          <div className="act-insp-kv">
                            <span className="act-insp-k">Condition</span>
                            <span className="act-insp-v">{selected.item.condition || "—"}</span>
                          </div>
                        </div>
                        {selected.item.notes ? (
                          <div className="act-insp-copy-box" style={{ marginTop: 4 }}>
                            {selected.item.notes}
                          </div>
                        ) : null}
                      </div>
                    ) : null}

                    {/* Inline 2-Step Confirm Delete / Resolve Bar (Zero window.confirm) */}
                    {confirmDeleteId === selected.item.id ? (
                      <div className="life-confirm-bar" data-testid="life-delete-confirm-bar">
                        <span>
                          {selected.tab === "alerts"
                            ? "Resolve and remove this alert?"
                            : "Permanently delete this record?"}
                        </span>
                        <div style={{ display: "flex", gap: 5 }}>
                          <button
                            type="button"
                            data-testid="life-delete-confirm"
                            className="act-btn compact life-btn-danger"
                            disabled={mutating}
                            onClick={() => {
                              if (selected.tab === "alerts") {
                                void runMutation("life_alert_resolve", { id: selected.item.id }, true);
                              } else if (selected.tab === "assets") {
                                void runMutation("life_asset_delete", { id: selected.item.id }, true);
                              } else if (selected.tab === "inventory") {
                                void runMutation(
                                  "life_inventory_delete",
                                  { id: selected.item.id },
                                  true
                                );
                              } else if (selected.tab === "agenda") {
                                void runMutation(
                                  "life_agenda",
                                  { action: "remove", id: selected.item.id },
                                  true
                                );
                              }
                            }}
                          >
                            Confirm
                          </button>
                          <button
                            type="button"
                            data-testid="life-delete-cancel"
                            className="act-btn compact"
                            onClick={() => setConfirmDeleteId(null)}
                          >
                            Cancel
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {/* Collapsible Raw Record Payload */}
                    <details className="act-details" data-testid="life-raw-details">
                      <summary>Raw Record Payload</summary>
                      <pre>{JSON.stringify(selected.item, null, 2)}</pre>
                    </details>
                  </div>
                </div>

                {/* Safe Actions Row */}
                <div className="act-insp-footer">
                  {selected.tab === "alerts" && !selected.item.pushed ? (
                    <button
                      type="button"
                      data-testid="life-alert-ack"
                      className="act-btn compact ok"
                      disabled={mutating}
                      onClick={() =>
                        void runMutation("life_alert_ack", { id: selected.item.id }, false)
                      }
                    >
                      <Check size={11} />
                      <span>Acknowledge</span>
                    </button>
                  ) : null}

                  {selected.tab === "agenda" && selected.item.status !== "completed" ? (
                    <button
                      type="button"
                      data-testid="life-agenda-complete"
                      className="act-btn compact ok"
                      disabled={mutating}
                      onClick={() =>
                        void runMutation(
                          "life_agenda",
                          { action: "complete", id: selected.item.id },
                          false
                        )
                      }
                    >
                      <Check size={11} />
                      <span>Complete</span>
                    </button>
                  ) : null}

                  <button
                    type="button"
                    data-testid="life-copy-id"
                    className={`act-btn compact ${copiedKey === "id" ? "ok" : ""}`}
                    onClick={() => void copyNative("id", selected.item.id)}
                  >
                    {copiedKey === "id" ? <Check size={11} /> : <Copy size={11} />}
                    <span>{copiedKey === "id" ? "Copied ID" : "Copy ID"}</span>
                  </button>
                  <button
                    type="button"
                    data-testid="life-copy-json"
                    className={`act-btn compact ${copiedKey === "json" ? "ok" : ""}`}
                    onClick={() =>
                      void copyNative("json", JSON.stringify(selected.item, null, 2))
                    }
                  >
                    {copiedKey === "json" ? <Check size={11} /> : <Copy size={11} />}
                    <span>{copiedKey === "json" ? "Copied" : "Copy JSON"}</span>
                  </button>
                </div>

                {/* Separated Destructive Footer Strip */}
                {selected.tab === "alerts" ||
                selected.tab === "assets" ||
                selected.tab === "inventory" ||
                selected.tab === "agenda" ? (
                  <div className="life-insp-danger-footer">
                    <span className="life-insp-danger-label">
                      {selected.tab === "alerts" ? "Resolution" : "Destructive"}
                    </span>
                    <button
                      type="button"
                      data-testid="life-delete-btn"
                      className="act-btn compact life-btn-danger"
                      disabled={mutating}
                      onClick={() => setConfirmDeleteId(selected.item.id)}
                    >
                      <Trash2 size={11} />
                      <span>{selected.tab === "alerts" ? "Resolve Alert" : "Delete Record"}</span>
                    </button>
                  </div>
                ) : null}
              </aside>
            ) : null}
          </div>
        )}
      </div>
    </PaneShell>
  );
}
