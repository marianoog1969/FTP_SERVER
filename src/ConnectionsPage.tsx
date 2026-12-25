import { useEffect, useState } from "react";
import { api, type Activity, type Session } from "./api";
import { count, duration, when } from "./format";

export function ConnectionsPage({ activity, running }: { activity: Activity; running: boolean }) {
  const { sessions, transfers, bans } = activity;
  // Sin nada nuevo que contar no llegan avisos, pero los minutos pasan.
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 5000);
    return () => clearInterval(timer);
  }, []);

  const doing = (session: Session): string => {
    const current = transfers.find((t) => t.session === session.id && t.ended === null);
    if (current) return `${current.direction === "upload" ? "Subiendo" : "Bajando"} ${current.path}`;
    if (!session.user) return "Identificándose";
    const idle = (now - session.last) / 1000;
    return idle < 5 ? "Navegando" : `Sin actividad desde hace ${duration(idle)}`;
  };

  return (
    <main className="start page sites">
      <header>
        <h1>Conexiones</h1>
      </header>
      {sessions.length === 0 ? (
        <p className="hint">{running ? "Ahora mismo no hay nadie conectado." : "El servidor está detenido."}</p>
      ) : (
        <table className="people">
          <thead>
            <tr>
              <th style={{ width: "18%" }}>Usuario</th>
              <th style={{ width: "16%" }}>Dirección</th>
              <th style={{ width: "9%" }}>Protocolo</th>
              <th style={{ width: "15%" }}>Desde</th>
              <th>Qué hace</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {sessions.map((s) => (
              <tr key={s.id}>
                <td>{s.user ?? "Sin identificar"}</td>
                <td>{s.ip}</td>
                <td>{s.protocol}</td>
                <td>{when(s.since)}</td>
                <td title={doing(s)}>{doing(s)}</td>
                <td>
                  <button type="button" onClick={() => void api.kick(s.id)}>
                    Desconectar
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      {bans.length > 0 && (
        <>
          <h2>Direcciones bloqueadas</h2>
          <table className="people">
            <thead>
              <tr>
                <th style={{ width: "34%" }}>Dirección</th>
                <th>Se desbloquea sola</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {bans.map((ban) => (
                <tr key={ban.ip}>
                  <td>{ban.ip}</td>
                  <td>En {ban.seconds < 60 ? "menos de un minuto" : count(Math.ceil(ban.seconds / 60), "minuto", "minutos")}</td>
                  <td>
                    <button type="button" onClick={() => void api.unban(ban.ip)}>
                      Desbloquear
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}
    </main>
  );
}
