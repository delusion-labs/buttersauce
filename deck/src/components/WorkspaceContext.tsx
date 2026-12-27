import { createContext, useContext } from "react";

export type WorkspaceViewId =
  | "assistant"
  | "missions"
  | "activity"
  | "memory_graph"
  | "code_diff"
  | "research"
  | "studio"
  | "settings"
  | "sky_hub"
  | "geo_map"
  | "vision_cam"
  | "life_ops"
  | "lab_bench";

export interface WorkspaceEmbedValue {
  embedded: boolean;
  activeView: WorkspaceViewId;
  onNavigate?: (view: WorkspaceViewId) => void;
  onPopOut?: (view: WorkspaceViewId) => void;
}

const DEFAULT_CTX: WorkspaceEmbedValue = {
  embedded: false,
  activeView: "assistant",
};

export const WorkspaceEmbedContext = createContext<WorkspaceEmbedValue>(DEFAULT_CTX);

export function useWorkspaceEmbed(): WorkspaceEmbedValue {
  return useContext(WorkspaceEmbedContext);
}

const PRESERVED_ACRONYMS = new Set([
  "ai",
  "os",
  "mcp",
  "obd",
  "fts5",
  "gnss",
  "iss",
  "cpu",
  "gpu",
  "ram",
  "api",
  "usb",
  "ui",
  "vlm",
  "kp",
]);

/** Normalize legacy "BUTTERSAUCE · CODE DIFF" / "SKY HUB" titles to calm Title Case. */
export function formatPaneTitle(raw: string): string {
  const stripped = raw.replace(/^BUTTERSAUCE\s*[·•-]\s*/i, "").trim();
  if (!stripped) return "BUTTERSAUCE";
  if (stripped !== stripped.toUpperCase()) {
    return stripped;
  }
  return stripped
    .toLowerCase()
    .split(/\s+/)
    .map((word) => {
      if (PRESERVED_ACRONYMS.has(word)) {
        return word.toUpperCase();
      }
      return word.charAt(0).toUpperCase() + word.slice(1);
    })
    .join(" ");
}
