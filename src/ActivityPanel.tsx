import { useEffect, useRef, useState } from "react";
import { api, type Activity, type Transfer } from "./api";
import { bytes, count, duration, when } from "./format";
import { Icon } from "./Icon";

const time = new Intl.DateTimeFormat("es-ES", { timeStyle: "medium" });

/** Lo que se copia y el registro, como en el cliente. */
export function ActivityPanel({ activity }: { activity: Activity }) {
  const { transfers, lines } = activity;
  const [tab, setTab] = useState<"jobs" | "log">("jobs");
  const [expanded, setExpanded] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  // Se queda al final mientras no se suba a leer algo.
  const following = useRef(true);

  useEffect(() => {
    following.current = true;
  }, [tab, expanded]);
  useEffect(() => {
    if (following.current && list.current) list.current.scrollTop = list.current.scrollHeight;
  }, [tab, expanded, lines]);

  const active = transfers.filter((t) => t.ended === null);
  const last = transfers.find((t) => t.ended !== null);

  const tabButton = (key: typeof tab, label: string, amount: number) => (
    <button
      type="button"
      aria-pressed={expanded && tab === key}
      onClick={() => {
        setTab(key);
        setExpanded(true);
      }}
    >
      {label}
      {amount > 0 && ` (${amount})`}
    </button>
  );

  return (
    <section className={`activity${expanded ? "" : " folded"}`} aria-label="Actividad">
      <div className="tabs">
        {tabButton("jobs", "Transferencias", active.length)}
        {tabButton("log", "Registro", 0)}
        {active.length > 0 ? (
          <Overall transfers={active} />
        ) : (
          <span className="gap last">{!expanded && last && `${last.user}, ${last.path}: ${status(last)}`}</span>
        )}
        {expanded && tab === "jobs" && last && (
          <button type="button" onClick={() => void api.clearTransfers()}>
            Quitar las terminadas
          </button>
        )}
        {expanded && tab === "log" && (
          <button type="button" onClick={() => void api.openLog().catch(() => {})}>
            Abrir el archivo
          </button>
        )}
        <button
          type="button"
          className={`tool fold${expanded ? " open" : ""}`}
          title={expanded ? "Plegar" : "Desplegar"}
          aria-label={expanded ? "Plegar la actividad" : "Desplegar la actividad"}
          aria-expanded={expanded}
          onClick={() => setExpanded(!expanded)}
        >
          <Icon name="expand" />
        </button>
      </div>
      {expanded && tab === "jobs" && (
        <div className="jobs">
          {transfers.length === 0 && <p className="hint">Aquí se verá lo que suban y bajen los usuarios.</p>}
          {transfers.map((t) => (
            <Row key={t.id} transfer={t} />
          ))}
        </div>
      )}
      {expanded && tab === "log" && (
        <div
          ref={list}
          className="log"
          onScroll={(e) => {
            const { scrollHeight, scrollTop, clientHeight } = e.currentTarget;
            following.current = scrollHeight - scrollTop - clientHeight < 24;
          }}
        >
          {lines.map((l) => (
            <div key={l.id} className={l.level}>
              {time.format(l.time)} {l.text}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function Track({ label, ratio }: { label: string; ratio: number | null }) {
  return (
    <div
      className={`track${ratio === null ? " unknown" : ""}`}
      role="progressbar"
      aria-label={label}
      aria-valuenow={ratio === null ? undefined : Math.round(ratio * 100)}
    >
      <div style={ratio === null ? undefined : { transform: `scaleX(${ratio})` }} />
    </div>
  );
}

/** Lo que está en marcha, a la vista aunque la lista esté plegada. */
function Overall({ transfers }: { transfers: Transfer[] }) {
  const [first] = transfers;
  const speed = transfers.reduce((sum, t) => sum + t.speed, 0);
  const down = transfers.every((t) => t.direction === "download");
  const total = transfers.reduce((sum, t) => sum + (t.total ?? 0), 0);
  const done = transfers.reduce((sum, t) => sum + t.done, 0);
  // De una subida no se sabe cuánto falta.
  const ratio = down && total > 0 ? done / total : null;
  return (
    <div className={`overall job running ${down ? "download" : "upload"}`}>
      <Icon name={down ? "download" : "upload"} />
      <strong>
        {transfers.length === 1 ? `${first!.user}, ${first!.path}` : count(transfers.length, "transferencia", "transferencias")}
      </strong>
      <Track label="Progreso total" ratio={ratio} />
      <span>{[ratio !== null && `${Math.floor(ratio * 100)} %`, `${bytes(speed)}/s`].filter(Boolean).join(" · ")}</span>
    </div>
  );
}

function Row({ transfer: t }: { transfer: Transfer }) {
  const state = t.error ? "failed" : t.ended === null ? "running" : "done";
  const ratio = state === "done" ? 1 : t.total === null ? null : t.total > 0 ? t.done / t.total : 0;
  return (
    <article className={`job ${t.direction} ${state}`}>
      <div className="job-line">
        <Icon name={t.direction} />
        <strong title={`${t.user}, ${t.ip}, ${t.protocol}: ${t.path}`}>{t.path}</strong>
        <span className="job-status">
          {t.user}, {status(t)}
        </span>
      </div>
      <Track label={t.path} ratio={state === "failed" ? (ratio ?? 0) : ratio} />
    </article>
  );
}

function status(t: Transfer): string {
  const upload = t.direction === "upload";
  if (t.error) return `no se ha ${upload ? "subido" : "bajado"} entero: ${t.error}`;
  if (t.ended !== null) {
    const seconds = (t.ended - t.started) / 1000;
    const pace = seconds >= 1 ? ` en ${duration(seconds)}` : "";
    return `${upload ? "subido" : "bajado"} ${when(t.ended)} (${bytes(t.copied)}${pace})`;
  }
  const size = t.total === null ? bytes(t.done) : `${bytes(t.done)} de ${bytes(t.total)}`;
  const left = t.total !== null && t.speed > 0 ? `, quedan ${duration((t.total - t.done) / t.speed)}` : "";
  return `${upload ? "subiendo" : "bajando"} ${size}, ${bytes(t.speed)}/s${left}`;
}
