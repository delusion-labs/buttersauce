import { describe, expect, it } from "vitest";
import {
  buildSplitRows,
  classifyDiffError,
  computeDiffKpis,
  filterDiffFiles,
  formatFilesBreakdown,
  parseCodeDiffSnapshot,
  repoBasename,
  splitRepoPath,
} from "./code-diff-helpers";

const SAMPLE_DIFF = [
  "diff --git a/src/main.rs b/src/main.rs",
  "index 1111111..2222222 100644",
  "--- a/src/main.rs",
  "+++ b/src/main.rs",
  "@@ -10,4 +10,5 @@ fn main() {",
  "     let x = 1;",
  "-    println!(\"old\");",
  "+    println!(\"new\");",
  "+    println!(\"extra\");",
  " }",
  "diff --git a/src/added.rs b/src/added.rs",
  "new file mode 100644",
  "--- /dev/null",
  "+++ b/src/added.rs",
  "@@ -0,0 +1,2 @@",
  "+pub fn hello() {}",
  "+pub fn world() {}",
  "diff --git a/src/old.rs b/src/old.rs",
  "deleted file mode 100644",
  "--- a/src/old.rs",
  "+++ /dev/null",
  "@@ -1,1 +0,0 @@",
  "-fn legacy() {}",
  "diff --git a/assets/logo.png b/assets/logo.png",
  "Binary files a/assets/logo.png and b/assets/logo.png differ",
].join("\n");

describe("code-diff-helpers parsing, split pairing, KPIs, and boundary classification", () => {
  it("parses modified, added, deleted, and binary files with exact line numbers", () => {
    const snap = parseCodeDiffSnapshot({
      ok: true,
      repo: "/tmp/buttersauce-test-repo",
      branch: "feature/diff-view",
      files: [
        { added: "2", removed: "1", path: "src/main.rs" },
        { added: "2", removed: "0", path: "src/added.rs" },
        { added: "0", removed: "1", path: "src/old.rs" },
        { added: "-", removed: "-", path: "assets/logo.png" },
      ],
      diff: SAMPLE_DIFF,
      cargo_check: null,
    });

    expect(snap.repoName).toBe("buttersauce-test-repo");
    expect(snap.branch).toBe("feature/diff-view");
    expect(snap.diffTruncated).toBe(false);
    expect(snap.cargoCheck).toBeNull();
    expect(snap.files).toHaveLength(4);

    const [modFile, addFile, delFile, binFile] = snap.files;
    expect(modFile.status).toBe("modified");
    expect(modFile.additions).toBe(2);
    expect(modFile.deletions).toBe(1);
    expect(modFile.lines[0].kind).toBe("hunk");
    expect(modFile.lines[1]).toMatchObject({ kind: "context", oldNum: 10, newNum: 10 });
    expect(modFile.lines[2]).toMatchObject({ kind: "del", oldNum: 11, newNum: null });
    expect(modFile.lines[3]).toMatchObject({ kind: "add", oldNum: null, newNum: 11 });
    expect(modFile.lines[4]).toMatchObject({ kind: "add", oldNum: null, newNum: 12 });

    expect(addFile.status).toBe("added");
    expect(delFile.status).toBe("deleted");
    expect(binFile.binary).toBe(true);
    expect(binFile.status).toBe("binary");
    expect(binFile.additions).toBeNull();

    const split = buildSplitRows(modFile.lines);
    expect(split[0].kind).toBe("hunk");
    expect(split[2].left?.kind).toBe("del");
    expect(split[2].right?.kind).toBe("add");
    expect(split[3].left?.kind).toBe("empty");
    expect(split[3].right?.kind).toBe("add");

    const kpis = computeDiffKpis(snap, snap.files);
    expect(kpis.totalFiles).toBe(4);
    expect(kpis.totalAdditions).toBe(4);
    expect(kpis.totalDeletions).toBe(2);
    expect(formatFilesBreakdown(kpis)).toBe("1 mod · 1 add · 1 del · 1 bin");

    expect(filterDiffFiles(snap.files, "logo", "all")).toHaveLength(1);
    expect(filterDiffFiles(snap.files, "", "binary")).toHaveLength(1);
    expect(filterDiffFiles(snap.files, "", "added")).toHaveLength(1);
    expect(filterDiffFiles(snap.files, "", "deleted")).toHaveLength(1);
  });

  it("detects truncation, path helpers, and HTTP 400 security boundary rejections", () => {
    const big = parseCodeDiffSnapshot({
      repo: "/home/dev/project/",
      branch: "main",
      files: [{ added: "500", removed: "0", path: "big.txt" }],
      diff: "x".repeat(12_000),
      cargo_check: { ok: false, code: 101, diagnostics: ["error[E0308]: mismatched types"] },
    });
    expect(big.diffTruncated).toBe(true);
    expect(big.cargoCheck?.ok).toBe(false);
    expect(big.cargoCheck?.diagnostics).toHaveLength(1);
    expect(repoBasename("/home/dev/project/")).toBe("project");
    expect(splitRepoPath("crates/buttersauce-hive/src/main.rs")).toEqual({
      dir: "crates/buttersauce-hive/src/",
      name: "main.rs",
    });

    expect(
      classifyDiffError("HTTP 400: repo path `/tmp/outside` is outside allowed workspace root").kind
    ).toBe("boundary_rejected");
    expect(classifyDiffError("Connection refused (os error 111)").kind).toBe("offline");
    expect(classifyDiffError("cargo check timed out").kind).toBe("partial");
  });

  it("handles multi-hunk offsets, no-newline markers, unequal split padding, and exact 12_000 truncation threshold", () => {
    const multiHunkDiff = [
      "diff --git a/src/lib.rs b/src/lib.rs",
      "--- a/src/lib.rs",
      "+++ b/src/lib.rs",
      "@@ -1,3 +1,2 @@",
      " fn a() {}",
      "-fn removed_1() {}",
      "-fn removed_2() {}",
      "+fn kept() {}",
      "@@ -40,2 +39,4 @@ fn b() {",
      "     let v = 1;",
      "+    let w = 2;",
      "+    let z = 3;",
      " }",
      "\\ No newline at end of file",
    ].join("\n");

    const snap = parseCodeDiffSnapshot({
      ok: true,
      repo: "/tmp/repo",
      branch: "main",
      files: [{ added: "3", removed: "2", path: "src/lib.rs" }],
      diff: multiHunkDiff,
      cargo_check: null,
    });
    expect(snap.diffTruncated).toBe(false);
    expect(snap.files).toHaveLength(1);
    const f = snap.files[0];
    const hunks = f.lines.filter((l) => l.kind === "hunk");
    expect(hunks).toHaveLength(2);

    const split = buildSplitRows(f.lines);
    const hunkRows = split.filter((r) => r.kind === "hunk");
    expect(hunkRows).toHaveLength(2);
    // Hunk 1 has 2 deletions paired with 1 addition -> 2nd row has empty right cell
    const unpairedDel = split.find((r) => r.left?.kind === "del" && r.right?.kind === "empty");
    expect(unpairedDel).toBeDefined();
    // Hunk 2 has 0 deletions and 2 additions -> rows have empty left cell
    const unpairedAdd = split.find((r) => r.left?.kind === "empty" && r.right?.kind === "add");
    expect(unpairedAdd).toBeDefined();

    // Exact 11_999 chars is not truncated; 12_000 chars is truncated
    const under = parseCodeDiffSnapshot({
      repo: "/tmp/repo",
      branch: "main",
      files: [{ added: "1", removed: "0", path: "a.rs" }],
      diff: "a".repeat(11_999),
    });
    expect(under.diffTruncated).toBe(false);
  });
});
