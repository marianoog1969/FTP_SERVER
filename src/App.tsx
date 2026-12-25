import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import { ActivityPanel } from "./ActivityPanel";
import { api, errorText, type Activity, type Status } from "./api";
import { ConnectionsPage } from "./ConnectionsPage";
import { AboutDialog, ManualDialog } from "./Help";
import { Icon, type IconName } from "./Icon";
import { Menu } from "./Menu";
import { ServerPage } from "./ServerPage";
import { SettingsDialog } from "./SettingsDialog";
import { UsersPage } from "./UsersPage";

export type Page = "server" | "users" | "connections";
const PAGES: { key: Page; label: string; icon: IconName }[] = [
  { key: "server", label: "Servidor", icon: "server" },
  { key: "users", label: "Usuarios", icon: "person" },
  { key: "connections", label: "Conexiones", icon: "computer" },
];

const NOTHING: Activity = { sessions: [], transfers: [], bans: [], received: 0, sent: 0, lines: [] };
const MAX_LINES = 500;

export function App() {
  const [page, setPage] = useState<Page>("server");
  const [status, setStatus] = useState<Status | null>(null);
  const [activity, setActivity] = useState(NOTHING);
  const [dialog, setDialog] = useState<"settings" | "manual" | "about" | null>(null);
  const [help, setHelp] = useState<{ x: number; y: number } | null>(null);
  const [working, setWorking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const closeHelp = useCallback(() => setHelp(null), []);

  useEffect(() => {
    const merge = (next: Activity) =>
      setActivity((now) => {
        const last = now.lines.at(-1)?.id ?? 0;
        const fresh = next.lines.filter((l) => l.id > last);
        return { ...next, lines: fresh.length ? [...now.lines, ...fresh].slice(-MAX_LINES) : now.lines };
      });
    const refresh = () => {
      void api.status().then(setStatus);
      void api.startProblem().then((text) => text && setProblem(text));
    };
    const stops = [
      listen<Activity>("activity", ({ payload }) => merge(payload)),
      listen<Status>("status", ({ payload }) => {
        setStatus(payload);
        if (payload.running) setProblem(null);
        else void api.startProblem().then((text) => text && setProblem(text));
      }),
    ];
    void api.activity().then(merge);
    refresh();
    // La red puede haber cambiado mientras no se miraba.
    window.addEventListener("focus", refresh);
    return () => {
      window.removeEventListener("focus", refresh);
      stops.forEach((stop) => void stop.then((f) => f()));
    };
  }, []);

  const run = async (action: () => Promise<void>) => {
    setWorking(true);
    setProblem(null);
    try {
      await action();
    } catch (e) {
      setProblem(errorText(e));
    }
    setWorking(false);
  };

  useEffect(() => {
    const keys = (e: KeyboardEvent) => {
      if (document.querySelector("dialog[open]")) return;
      const target = PAGES[Number(e.key) - 1];
      if (e.key === "F1") setDialog("manual");
      else if (e.ctrlKey && !e.altKey && target) setPage(target.key);
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  }, []);

  const typing = (target: EventTarget) =>
    target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement;

  return (
    <div className="app" onContextMenu={(e) => !typing(e.target) && e.preventDefault()}>
      <nav className="session-tabs" aria-label="Apartados">
        {PAGES.map(({ key, label, icon }, i) => (
          <div key={key} className={`session-tab${key === page ? " active" : ""}`}>
            <button
              type="button"
              className="session-name"
              title={`Ctrl+${i + 1}`}
              aria-current={key === page ? "page" : undefined}
              onClick={() => setPage(key)}
            >
              {key === "server" ? <i className={`running-dot${status?.running ? " on" : ""}`} /> : <Icon name={icon} />}
              {label}
              {key === "connections" && activity.sessions.length > 0 && <b>{activity.sessions.length}</b>}
            </button>
          </div>
        ))}
        <span className="gap" />
        <button
          type="button"
          className="tool"
          title="Ajustes"
          aria-label="Ajustes"
          onClick={() => setDialog("settings")}
        >
          <Icon name="settings" />
        </button>
        <button
          type="button"
          className="tool"
          title="Ayuda"
          aria-label="Ayuda"
          aria-haspopup="menu"
          onClick={(e) => {
            const box = e.currentTarget.getBoundingClientRect();
            setHelp({ x: box.right - 190, y: box.bottom + 4 });
          }}
        >
          <Icon name="help" />
        </button>
      </nav>
      {help && (
        <Menu
          x={help.x}
          y={help.y}
          groups={[
            [
              { label: "Manual", keys: "F1", run: () => setDialog("manual") },
              { label: "Acerca de", run: () => setDialog("about") },
            ],
          ]}
          onClose={closeHelp}
        />
      )}

      <div className="stage">
        {problem && (
          <div className="notice bar error" role="alert">
            <span>{problem}</span>
            <button type="button" onClick={() => setDialog("settings")}>
              Abrir los ajustes
            </button>
            <button type="button" className="tool" aria-label="Cerrar el aviso" onClick={() => setProblem(null)}>
              <Icon name="close" />
            </button>
          </div>
        )}
        {status?.outdated && (
          <div className="notice bar" role="status">
            <span>
              Los ajustes nuevos valdrán al reiniciar el servidor.
              {activity.sessions.length > 0 && " Se cortarán las conexiones abiertas."}
            </span>
            <button type="button" className="primary" disabled={working} onClick={() => void run(api.restart)}>
              Reiniciar el servidor
            </button>
          </div>
        )}
        {page === "server" && (
          <ServerPage
            status={status}
            activity={activity}
            working={working}
            onStart={() => void run(api.start)}
            onStop={() => void run(api.stop)}
            onPage={setPage}
          />
        )}
        {page === "users" && <UsersPage sessions={activity.sessions} />}
        {page === "connections" && <ConnectionsPage activity={activity} running={status?.running ?? false} />}
      </div>

      <ActivityPanel activity={activity} />

      {dialog === "settings" && <SettingsDialog onClose={() => setDialog(null)} />}
      {dialog === "manual" && <ManualDialog onClose={() => setDialog(null)} />}
      {dialog === "about" && <AboutDialog onClose={() => setDialog(null)} />}
    </div>
  );
}
