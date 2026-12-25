// Preferencias de aspecto, las mismas que en el cliente. Son de este equipo.
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useSyncExternalStore } from "react";

/** El ámbar no está: es el de los equipos que se conectan. */
export const ACCENTS = [
  { key: "blue", label: "Azul" },
  { key: "teal", label: "Turquesa" },
  { key: "green", label: "Verde" },
  { key: "purple", label: "Morado" },
  { key: "graphite", label: "Grafito" },
] as const;

export interface Prefs {
  theme: "system" | "light" | "dark";
  accent: (typeof ACCENTS)[number]["key"];
  /** En tanto por ciento. */
  zoom: number;
}

export const ZOOMS = [90, 100, 110, 125, 150];
const DEFAULTS: Prefs = { theme: "system", accent: "blue", zoom: 100 };
const KEY = "preferencias";

function read(): Prefs {
  try {
    return { ...DEFAULTS, ...(JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Prefs>) };
  } catch {
    return DEFAULTS;
  }
}

let current = read();
const listeners = new Set<() => void>();

export function setPrefs(patch: Partial<Prefs>) {
  current = { ...current, ...patch };
  localStorage.setItem(KEY, JSON.stringify(current));
  applyLook();
  listeners.forEach((l) => l());
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};
export const usePrefs = () => useSyncExternalStore(subscribe, () => current);

/** Tema, color y tamaño. Hay que llamarla también al abrir el programa. */
export function applyLook() {
  const { theme, accent, zoom } = current;
  document.documentElement.dataset.accent = accent;
  document.documentElement.style.colorScheme = theme === "system" ? "light dark" : theme;
  void getCurrentWindow().setTheme(theme === "system" ? null : theme);
  void getCurrentWebview().setZoom(zoom / 100);
}
