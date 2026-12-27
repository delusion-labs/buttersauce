import React from "react";
import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import "./styles/hud.css";
import "./styles/workspace.css";

function syncThemeFromStorage() {
  try {
    const saved = window.localStorage.getItem("buttersauce.theme");
    const next =
      saved === "graphite" || saved === "light" || saved === "high-contrast"
        ? saved
        : "graphite";
    document.documentElement.dataset.theme = next;
    document.documentElement.style.colorScheme = next === "light" ? "light" : "dark";
  } catch {
    document.documentElement.dataset.theme = "graphite";
    document.documentElement.style.colorScheme = "dark";
  }
}

syncThemeFromStorage();
window.addEventListener("storage", (ev) => {
  if (ev.key === "buttersauce.theme") syncThemeFromStorage();
});

export function mountPane(node: React.ReactNode) {
  const target = document.getElementById("root") ?? document.body;
  createRoot(target).render(<React.StrictMode>{node}</React.StrictMode>);
}
