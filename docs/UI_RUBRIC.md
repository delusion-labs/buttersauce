# BUTTERSAUCE Deck S-Tier UI/UX Rubric & Native WebKitGTK Audit Guide

This document defines the mandatory visual, interactive, and verification standard for every `buttersauce-deck` pane (`U-01.1` through `U-01.10`) and the post-Slice-10 polish gates (`U-02`, `U-03`).

## 1. Benchmark Bar

Every pane must visually and functionally stand alongside flagship desktop developer/agent tools — **Goose Desktop**, **OpenCode Desktop**, **AionUi**, **Contenox Harness**, **Linear**, and **Raycast** — on native Linux WebKitGTK (`libwebkit2gtk-4.1`), NOT merely look passable in Chromium.

## 2. Mandatory Design Tokens & Craft Rules

### Palette & Surface Restraint
- **Matte dark canvas (`#090e1a` / `#0b101c`):** Avoid large radial gradients on dark backgrounds (8-bit WebKitGTK compositing causes visible color banding). Use flat matte fills with subtle geometric structure (e.g., 24px dot grid at `rgba(148,163,184,0.09)`).
- **One color = one semantic meaning:** Never reuse a categorical accent color (e.g., `Skill` yellow `#fbbf24`) for an unrelated status marker (e.g., pinned state). Use distinct glyphs/shapes when encoding orthogonal attributes.
- **No decorative HUD theater:** Zero fake gauges, fake pulsing animations, decorative corner brackets, or unrequested sci-fi chrome that competes with real operational data.

### Typography & Tabular Numerals
- **UI controls (`--font-sans`):** Buttons, filters, tabs, form labels, and headings use crisp sans-serif UI typography consistently — never mix monospace and sans-serif on adjacent toolbar controls.
- **Data readouts (`--font-mono` + `font-variant-numeric: tabular-nums`):** IDs, timestamps, counts, percentages, coordinates, and scale readouts (`1:1`, `100%`) use monospace tabular numerals.
- **Numeric table columns:** Right-align both header and cell values (`text-align: right`, `justify-content: flex-end`).
- **No premature hard-coded JS truncation:** Use CSS `overflow: hidden; text-overflow: ellipsis; white-space: nowrap` (or dynamic SVG pill sizing) so wide viewports show full labels and snippets.

### Layout, Chrome & Responsiveness
- **Canvas priority:** Keep top chrome (titlebar + slim single-row telemetry strip + toolbar) to `<= 26%` of height even at compact desktop `960x640`. Never let a KPI bar wrap into 2 tall rows at `960x640`.
- **Zero horizontal/vertical viewport overflow** across `960x640`, `1280x800`, and `1920x1080`.
- **Deduplicated copy:** Never repeat the same count or status string across titlebar, KPI cards, and toolbar simultaneously.
- **Destructive action separation:** Keep safe utility buttons (`Copy`, `Pin`, `Refresh`) grouped on one clean row; isolate destructive actions (`Delete`) in a separated footer with an inline 2-step confirmation (`Cancel` + `Confirm`).

### Data Visuals & Graph/Diagram Legibility
- **Exact perimeter edge termination:** Directed graph arrows must intersect the target node's outer bounding shape (plus padding) so arrowheads are never buried behind node boxes.
- **Zero overlaps:** `0` node-to-node collisions, `0` label-to-label overlaps, and `0` label-to-node-dot overlaps — proven programmatically in both Vitest unit tests and live WebKitGTK DOM bounds checks.
- **Dense-mode scaling:** Diagrams and graphs must transition cleanly from sparse (detailed pills) to dense (`120+` nodes: clustered sectors, pill-backed tethered hub callouts stratified across every active category).
- **Standard zoom affordance:** `[-]` on the left, `[+]` on the right, using clear `Minus`/`Plus` glyphs and tabular zoom readout (`100%`).

### Honesty & Failure States
- **Mathematical consistency:** Displayed totals, `shown`, `visible`, and `in view` counts must reconcile identically across empty, normal, filtered, no-match, partial-index, and deleted-record states.
- **Honest health badges:** Never display green `LIVE` on partial coverage (`< 100%` -> amber `PARTIAL`) or `100%` on an empty `0`-record store (`ready · 0 vectors`).
- **Calm, single-source offline/error UX:** When the backend is unreachable, show one clean centered empty/error panel (suppressing any redundant top banner), replace live counters with muted `—`, disable/dim filter controls, provide one clear `Retry` button, and tuck raw URL/socket diagnostics inside a collapsed `<details>` disclosure.
- **Never fake success on HTTP 4xx/5xx:** Mutation buttons (`Pin`, `Delete`, `Save`, etc.) must only update UI state after a verified `2xx` backend response and must surface the real HTTP error honestly on failure.

## 3. Linux WebKitGTK / Tauri Pitfalls (Enforced on Every Pane)

1. **Compositor required for `transparent: true`:** Under `Xvfb`, GTK3 transparent windows render solid black unless `xcompmgr` is running. Always launch native audits via `scripts/ui-audit-rig.sh`.
2. **Native `<select>` dark styling:** GTK3/WebKitGTK ignores default dark background on `<select>` (rendering white-on-white). Always apply `appearance: none; -webkit-appearance: none; color-scheme: dark;` with explicit `background-color` and custom SVG chevron.
3. **Native clipboard in WebKitGTK:** `navigator.clipboard.writeText` is often denied under `tauri://` / `http://tauri.localhost`. Always route clipboard writes through the native Tauri IPC command `hud_clipboard_text` (`arboard`) first.
4. **Isolated `XDG_RUNTIME_DIR` & process-group reaping:** `scripts/ui-audit-rig.sh` isolates `XDG_RUNTIME_DIR` (preventing `xdg-desktop-portal` / `org.freedesktop.secrets` stalls) and spawns `tauri-driver` via `setsid` with `trap cleanup EXIT INT TERM` reaping the entire process group so `0` orphan processes remain.
5. **Default window slot size:** Interactive workbench panes must open in a usable centered workspace size (e.g., `1280x800`), never a `384x347` corner postage stamp.

## 4. 6-Point Independent Critic Rubric (`U-01.1`..`U-01.10`)

Every pane must be audited by an **independent read-only Critic sub-agent** inspecting **actual rendered pixels** (`read_file` at `MediaResolution: "high"`) of native composited WebKitGTK PNGs plus the native `tauri-driver` E2E JSON report:

1. **First-Impression Professionalism:** Would a senior Linux engineer immediately respect this next to Goose Desktop / OpenCode Desktop / Linear / Raycast?
2. **Visual Craft & Hierarchy:** Spacing, alignment, contrast, typography consistency, restrained matte surface, zero clutter or amateur ornaments.
3. **Data Visualization & Legibility:** Crisp vector geometry, zero truncation abuse, zero text/node/label overlaps, visible directional arrows, clean scaling from `0` to dense (`120+`) datasets.
4. **Responsiveness & Multi-Viewport Fit:** Clean rendering across `960x640`, `1280x800`, and `1920x1080` with `0` horizontal/vertical overflow and `0` awkward wrapping or clipping.
5. **State & Data Truthfulness:** Empty, no-match, partial-coverage, HTTP 4xx/5xx, and offline states are mathematically honest, calm, and actionable with zero duplicate error dumps or fabricated values.
6. **Native WebKitGTK Interactive Completeness:** Every button, input, toggle, dropdown, sort header, keyboard shortcut, and backend mutation is physically clicked via `tauri-driver` + `WebKitWebDriver` against a real isolated `buttersauce-hive` with `0` JS errors and `0` leftover processes.

### Gate Rule
- **`PASS_S_TIER`:** `0` P0 findings AND `0` P1 findings from the Independent Critic + `100%` pass on the native WebKitGTK click matrix + `0` JS errors + `0` orphan processes.
- **`BLOCK_FIX_REQUIRED`:** Any P0 or P1 finding blocks marking the ledger row `FIXED` until fixed, rebuilt, re-captured, and re-verified on fresh pixels by the Independent Critic.
