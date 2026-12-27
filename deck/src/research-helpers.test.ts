import { describe, expect, it } from "vitest";
import {
  computeResearchKpis,
  extractDomain,
  filterAndSortSources,
  formatBriefMarkdown,
  formatCitationText,
  formatElapsedMs,
  formatResearchError,
  formatResearchProvider,
  formatResearchTimestamp,
  formatSessionOptionLabel,
  formatSourceStatusLabel,
  formatSourcesBreakdown,
  parseLiveResearchResponse,
  parseMemoryResearchSessions,
  sanitizeHttpUrl,
  tokenizeBriefCitations,
} from "./research-helpers";

describe("research-helpers URL sanitization & domain extraction", () => {
  it("allows http and https URLs and rejects unsafe schemes or userinfo", () => {
    expect(sanitizeHttpUrl("https://docs.rs/rusqlite/latest")).toBe("https://docs.rs/rusqlite/latest");
    expect(sanitizeHttpUrl("http://127.0.0.1:8080/test")).toBe("http://127.0.0.1:8080/test");
    expect(sanitizeHttpUrl("javascript:alert(1)")).toBeNull();
    expect(sanitizeHttpUrl("file:///etc/passwd")).toBeNull();
    expect(sanitizeHttpUrl("data:text/html,hi")).toBeNull();
    expect(sanitizeHttpUrl("https://user:pass@example.com/path")).toBeNull();
    expect(sanitizeHttpUrl("https://example.com/with space")).toBeNull();
    expect(sanitizeHttpUrl("")).toBeNull();
  });

  it("extracts canonical domains without www prefix", () => {
    expect(extractDomain("https://www.kernel.org/doc/html/latest/")).toBe("kernel.org");
    expect(extractDomain("https://docs.rs/tokio")).toBe("docs.rs");
    expect(extractDomain("javascript:void(0)")).toBe("—");
  });
});

describe("research-helpers formatting & honest verification labels", () => {
  it("formats internal provider identifiers into clean human labels", () => {
    expect(formatResearchProvider("gemini_google_search:gemini-2.5-flash")).toBe("Gemini (2.5 flash)");
    expect(formatResearchProvider("openrouter_perplexity_sonar")).toBe("Perplexity Sonar");
    expect(formatResearchProvider("duckduckgo_instant")).toBe("DuckDuckGo");
    expect(formatResearchProvider("wikipedia_search")).toBe("Wikipedia");
    expect(formatResearchProvider("local_only_blocked")).toBe("Local Only");
    expect(formatResearchProvider("")).toBe("—");
  });

  it("never reports Verified when claimVerified is false", () => {
    expect(
      formatSourceStatusLabel({ status: "unverified", httpStatus: null, claimVerified: false })
    ).toBe("Unverified");
    expect(
      formatSourceStatusLabel({ status: "fetched", httpStatus: 200, claimVerified: false })
    ).toBe("Fetched");
    expect(
      formatSourceStatusLabel({ status: "failed", httpStatus: 502, claimVerified: false })
    ).toBe("Failed · 502");
    expect(
      formatSourceStatusLabel({ status: "verified", httpStatus: 200, claimVerified: true })
    ).toBe("Verified");
  });

  it("formats elapsed ms and staleness accurately", () => {
    expect(formatElapsedMs(420)).toBe("420 ms");
    expect(formatElapsedMs(1840)).toBe("1.84 s");
    expect(formatElapsedMs(null)).toBe("—");

    const now = Date.parse("2026-12-22T22:00:00Z");
    const fresh = formatResearchTimestamp("2026-12-22T21:55:00Z", now);
    expect(fresh.age).toBe("5m ago");
    expect(fresh.stale).toBe(false);

    const old = formatResearchTimestamp("2026-12-20T20:00:00Z", now);
    expect(old.age).toBe("2d ago");
    expect(old.stale).toBe(true);
  });
});

describe("research-helpers parsing, citations, filtering & sorting", () => {
  it("tokenizes only in-range citation markers", () => {
    const segs = tokenizeBriefCitations("See [1] and [2], ignore [99] and [0].", 2);
    expect(segs).toEqual([
      { kind: "text", value: "See " },
      { kind: "citation", index: 1 },
      { kind: "text", value: " and " },
      { kind: "citation", index: 2 },
      { kind: "text", value: ", ignore [99] and [0]." },
    ]);
  });

  it("parses memory research records and live responses with KPIs, filters, and sorts", () => {
    const sessions = parseMemoryResearchSessions([
      {
        id: 42,
        kind: "research",
        title: "SQLite WAL concurrency limits",
        body: "WAL allows concurrent readers [1] while serializing writers [2].",
        created_at: "2026-12-22T21:40:00Z",
        meta: JSON.stringify({
          provider: "wikipedia_search",
          elapsed_ms: 510,
          claim_verified: false,
          sources: [
            {
              title: "SQLite Write-Ahead Logging",
              url: "https://sqlite.org/wal.html",
              http_status: 200,
              snippet: "Readers do not block writers and writers do not block readers.",
            },
            {
              title: "Broken Upstream Mirror",
              url: "https://mirror.example.org/wal",
              http_status: 502,
              error: "HTTP 502 Bad Gateway",
            },
            {
              title: "Unsafe Link Sample",
              url: "javascript:alert(1)",
              snippet: "Should be flagged unsafe.",
            },
          ],
        }),
      },
      {
        id: 43,
        kind: "fact",
        title: "Non-research fact",
        body: "Ignored because kind is fact without sources",
      },
    ]);

    expect(sessions).toHaveLength(1);
    const s = sessions[0];
    expect(s.sources).toHaveLength(3);
    expect(s.sources[0].status).toBe("fetched");
    expect(s.sources[1].status).toBe("failed");
    expect(s.sources[2].safeUrl).toBeNull();
    expect(s.sources[2].status).toBe("unverified");

    const failedOnly = filterAndSortSources(s.sources, "", "failed", "all", "index", "asc");
    expect(failedOnly).toHaveLength(1);
    expect(failedOnly[0].domain).toBe("mirror.example.org");

    const byTitleDesc = filterAndSortSources(s.sources, "", "all", "all", "title", "desc");
    expect(byTitleDesc[0].title).toBe("Unsafe Link Sample");

    const kpis = computeResearchKpis(sessions, s, failedOnly, Date.parse("2026-12-22T22:00:00Z"));
    expect(kpis.sessionCount).toBe(1);
    expect(kpis.totalSources).toBe(3);
    expect(kpis.visibleSources).toBe(1);
    expect(kpis.fetchedCount).toBe(1);
    expect(kpis.failedCount).toBe(1);
    expect(kpis.unverifiedCount).toBe(1);
    expect(kpis.stale).toBe(false);
    expect(formatSourcesBreakdown(kpis)).toBe("1 fetched · 1 unverified · 1 failed");
    expect(formatSessionOptionLabel("SQLite WAL concurrency and checkpointing", 4, 24)).toBe(
      "SQLite WAL concurrency… (4)"
    );
    expect(formatSessionOptionLabel("Short query", 2, 24)).toBe("Short query (2)");

    expect(formatCitationText(s.sources[0])).toContain("[1] SQLite Write-Ahead Logging");
    expect(formatBriefMarkdown(s)).toContain("Claim Verification: Not Run");

    const live = parseLiveResearchResponse("Rust async traits", {
      ok: true,
      text: "Supported natively since Rust 1.75 [1].",
      source: "duckduckgo_instant",
      elapsed_ms: 315,
      links: [{ title: "Rust Blog", url: "https://blog.rust-lang.org/2023/12/21/async-fn-rpit-in-traits.html" }],
    });
    expect(live.query).toBe("Rust async traits");
    expect(live.sources).toHaveLength(1);
    expect(live.sources[0].domain).toBe("blog.rust-lang.org");
    expect(formatResearchError("Error: Connection refused")).toContain("Cannot connect");
  });
});

