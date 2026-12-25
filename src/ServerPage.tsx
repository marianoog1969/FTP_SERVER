import { useEffect, useState } from "react";
import icon from "../src-tauri/icons/icon.png";
import { api, type Activity, type Status } from "./api";
import type { Page } from "./App";
import { ConfirmDialog } from "./Dialogs";
import { bytes, count, when } from "./format";
import { Icon } from "./Icon";

interface Props {
  status: Status | null;
  activity: Activity;
  working: boolean;
  onStart: () => void;
  onStop: () => void;
  onPage: (page: Page) => void;
}

interface Way {
  scheme: string;
  port: number;
  usual: number;
  title: string;
  fact: string;
  safe: boolean;
}

/** Las formas de conectar que hay activas. */
function ways({ settings: s }: Status): Way[] {
  return [
    s.sftp && { scheme: "sftp", port: s.sftpPort, usual: 22, title: "SFTP", fact: "Cifrado con SSH", safe: true },
    s.ftp && {
      scheme: "ftp",
      port: s.ftpPort,
      usual: 21,
      title: s.requireTls ? "FTPS explícito" : "FTP y FTPS explícito",
      fact: s.requireTls ? "Cifrado con TLS" : "Admite conexiones sin cifrar",
      safe: s.requireTls,
    },
    s.implicit && {
      scheme: "ftps",
      port: s.implicitPort,
      usual: 990,
      title: "FTPS implícito",
      fact: "Cifrado con TLS",
      safe: true,
    },
  ].filter((w) => w !== false);
}

export function ServerPage({ status, activity, working, onStart, onStop, onPage }: Props) {
  const [address, setAddress] = useState<string | null>(null);
  const [users, setUsers] = useState<number | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);

  useEffect(() => {
    void api.listUsers().then((all) => setUsers(all.filter((u) => u.enabled).length));
  }, []);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(null), 1500);
    return () => clearTimeout(timer);
  }, [copied]);

  if (!status) return <main className="start page sites" />;
  const { running, addresses } = status;
  const ip = address && addresses.includes(address) ? address : (addresses[0] ?? "127.0.0.1");
  const people = activity.sessions.length;

  const copy = (text: string) => void navigator.clipboard.writeText(text).then(() => setCopied(text));

  return (
    <main className="start page sites">
      <div className="brand">
        <img src={icon} alt="" width={44} height={44} />
        <div>
          <strong className="state" role="status">
            <i className={`running-dot${running ? " on" : ""}`} />
            {running ? "Servidor en marcha" : "Servidor detenido"}
          </strong>
          <span>
            {running
              ? `Desde ${when(status.since)}. ${people === 0 ? "Nadie conectado" : count(people, "conexión", "conexiones")}.`
              : "Nadie puede conectarse hasta que lo pongas en marcha."}
            {activity.received + activity.sent > 0 &&
              ` Recibido ${bytes(activity.received)}, enviado ${bytes(activity.sent)}.`}
          </span>
        </div>
        {running ? (
          <button type="button" disabled={working} onClick={() => (people > 0 ? setStopping(true) : onStop())}>
            <Icon name="stop" />
            Detener
          </button>
        ) : (
          <button type="button" className="primary" disabled={working} onClick={onStart}>
            <Icon name="play" />
            Poner en marcha
          </button>
        )}
      </div>

      {users === 0 && (
        <div className="notice bar">
          <span>Todavía no hay ningún usuario que pueda entrar. Crea uno y elige su carpeta.</span>
          <button type="button" className="primary" onClick={() => onPage("users")}>
            Ir a Usuarios
          </button>
        </div>
      )}

      <header>
        <h1>Cómo conectar</h1>
        <span className="gap" />
        {addresses.length > 1 && (
          <label>
            Dirección de este equipo{" "}
            <select value={ip} onChange={(e) => setAddress(e.target.value)}>
              {addresses.map((a) => (
                <option key={a}>{a}</option>
              ))}
            </select>
          </label>
        )}
      </header>
      {addresses.length === 0 && (
        <p className="notice warn">Este equipo no está conectado a ninguna red: solo se puede entrar desde él mismo.</p>
      )}
      <div className="site-cards">
        {ways(status).map((way) => {
          const host = ip.includes(":") ? `[${ip}]` : ip;
          const url = `${way.scheme}://${host}${way.port === way.usual ? "" : `:${way.port}`}`;
          return (
            <article key={way.scheme} className={`address-card${running ? "" : " off"}`}>
              <Icon name={way.safe ? "lock" : "unlock"} />
              <div>
                <strong>{way.title}</strong>
                <code>{url}</code>
                <span className="facts">
                  <b>Puerto {way.port}</b>
                  <b className={way.safe ? undefined : "unsafe"}>{way.fact}</b>
                </span>
              </div>
              <button
                type="button"
                className="tool"
                title={copied === url ? "Copiada" : "Copiar la dirección"}
                aria-label={`Copiar la dirección de ${way.title}`}
                onClick={() => copy(url)}
              >
                <Icon name={copied === url ? "check" : "copy"} />
              </button>
            </article>
          );
        })}
      </div>

      <h2>Identidad del servidor</h2>
      <p className="hint">
        La primera vez que alguien se conecta, su programa enseña una de estas huellas. Dásela para que
        compruebe que es este servidor y no otro.
      </p>
      <dl className="prints">
        {status.hostKey && (
          <>
            <dt>Clave de SFTP</dt>
            <dd>{status.hostKey}</dd>
          </>
        )}
        {status.certificate && (
          <>
            <dt>Certificado de FTPS</dt>
            <dd>{status.certificate}</dd>
          </>
        )}
      </dl>

      {stopping && (
        <ConfirmDialog
          title="¿Detener el servidor?"
          action="Detener"
          danger
          onClose={() => setStopping(false)}
          onConfirm={() => {
            setStopping(false);
            onStop();
          }}
        >
          <p>
            {people === 1 ? "Hay una conexión abierta. Se cortará" : `Hay ${people} conexiones abiertas. Se cortarán`}
            , junto con lo que se esté copiando.
          </p>
        </ConfirmDialog>
      )}
    </main>
  );
}
