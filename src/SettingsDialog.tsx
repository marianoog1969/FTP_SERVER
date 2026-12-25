import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState, type FormEvent } from "react";
import { api, errorText, type Settings } from "./api";
import { Modal } from "./Dialogs";
import { ACCENTS, setPrefs, usePrefs, ZOOMS, type Prefs } from "./prefs";

const SECTIONS = ["Aspecto", "Protocolos", "Red", "Seguridad", "Certificado", "Inicio"] as const;

/** Los ajustes cuyo valor es de un tipo. */
type KeysOf<T> = { [K in keyof Settings]: Settings[K] extends T ? K : never }[keyof Settings];

export function SettingsDialog({ onClose }: { onClose: () => void }) {
  const prefs = usePrefs();
  const [section, setSection] = useState<(typeof SECTIONS)[number]>("Protocolos");
  const [settings, setSettings] = useState<Settings | null>(null);
  const [startup, setStartup] = useState(false);
  const [firewall, setFirewall] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void api.getSettings().then((all) => {
      setSettings(all.settings);
      setStartup(all.startWithWindows);
    });
  }, []);

  const set = (patch: Partial<Settings>) => setSettings((s) => s && { ...s, ...patch });

  const save = async (event: FormEvent) => {
    event.preventDefault();
    try {
      await api.saveSettings(settings!, startup);
      onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };

  const pick = async (key: "certFile" | "keyFile") => {
    const path = await open({
      title: key === "certFile" ? "Elige el certificado" : "Elige la clave privada",
      multiple: false,
      filters: [
        { name: "PEM", extensions: ["pem", "crt", "cer", "key"] },
        { name: "Todos", extensions: ["*"] },
      ],
    });
    if (path) set({ [key]: path });
  };

  const number = (key: KeysOf<number>, label: string, min: number, max: number, disabled = false) => (
    <label>
      {label}
      <input
        required
        type="number"
        min={min}
        max={max}
        disabled={disabled}
        // Mientras se escribe puede quedar vacío.
        value={Number.isNaN(settings![key]) ? "" : settings![key]}
        onChange={(e) => set({ [key]: e.target.valueAsNumber })}
      />
    </label>
  );
  const check = (key: KeysOf<boolean>, label: string, disabled = false) => (
    <label className="check">
      <input
        type="checkbox"
        disabled={disabled}
        checked={settings![key]}
        onChange={(e) => set({ [key]: e.target.checked })}
      />
      {label}
    </label>
  );

  const look = () => (
    <>
      <label>
        Tema
        <select value={prefs.theme} onChange={(e) => setPrefs({ theme: e.target.value as Prefs["theme"] })}>
          <option value="system">El de Windows</option>
          <option value="light">Claro</option>
          <option value="dark">Oscuro</option>
        </select>
      </label>
      <div className="field">
        Color principal
        <div className="accents" role="radiogroup" aria-label="Color principal">
          {ACCENTS.map(({ key, label }) => (
            <button
              key={key}
              type="button"
              role="radio"
              data-accent={key}
              aria-checked={prefs.accent === key}
              onClick={() => setPrefs({ accent: key })}
            >
              <i />
              {label}
            </button>
          ))}
        </div>
      </div>
      <label>
        Tamaño del texto
        <select value={prefs.zoom} onChange={(e) => setPrefs({ zoom: Number(e.target.value) })}>
          {ZOOMS.map((zoom) => (
            <option key={zoom} value={zoom}>
              {zoom} %
            </option>
          ))}
        </select>
      </label>
      <p className="hint">El aspecto cambia al momento.</p>
    </>
  );

  const body = (s: Settings) => {
    switch (section) {
      case "Aspecto":
        return look();
      case "Protocolos":
        return (
          <>
            {check("sftp", "SFTP, cifrado con SSH")}
            {number("sftpPort", "Puerto", 1, 65535, !s.sftp)}
            {check("ftp", "FTP y FTPS explícito")}
            {number("ftpPort", "Puerto", 1, 65535, !s.ftp)}
            {check("requireTls", "Exigir que la conexión vaya cifrada", !s.ftp)}
            {s.ftp && !s.requireTls && (
              <p className="notice warn">
                Sin cifrar, cualquiera que esté en la misma red puede ver las contraseñas y los archivos. Déjalo así
                solo si algún aparato antiguo no admite otra cosa.
              </p>
            )}
            {check("implicit", "FTPS implícito, para programas antiguos")}
            {number("implicitPort", "Puerto", 1, 65535, !s.implicit)}
          </>
        );
      case "Red":
        return (
          <>
            <div className="fields">
              {number("passiveFrom", "Primer puerto de datos", 1, 65535)}
              {number("passiveTo", "Último puerto de datos", 1, 65535)}
            </div>
            <p className="hint">
              FTP usa un puerto distinto para cada transferencia, dentro de este intervalo. SFTP no los necesita.
            </p>
            <label>
              Dirección pública (opcional)
              <input
                spellCheck={false}
                placeholder="203.0.113.10"
                value={s.publicIp ?? ""}
                onChange={(e) => set({ publicIp: e.target.value.trim() || null })}
              />
            </label>
            <p className="hint">
              Hace falta para que entren por FTP desde internet. En el router hay que abrir el puerto de cada protocolo
              y los de datos hacia este equipo.
            </p>
            <div className="field">
              <button
                type="button"
                onClick={() => {
                  setFirewall(null);
                  api
                    .allowFirewall()
                    .then(() => setFirewall("Se ha pedido a Windows que deje pasar las conexiones."))
                    .catch((e: unknown) => setFirewall(errorText(e)));
                }}
              >
                Permitir en el cortafuegos de Windows…
              </button>
            </div>
            <p className="hint" role="status">
              {firewall ??
                "Vale para redes privadas y de dominio, no para las públicas. Windows pedirá permiso de administrador."}
            </p>
          </>
        );
      case "Seguridad":
        return (
          <>
            <div className="fields">
              {number("maxFailures", "Fallos de contraseña", 0, 100)}
              {number("banMinutes", "Minutos de bloqueo", 1, 1440, s.maxFailures === 0)}
            </div>
            <p className="hint">
              Al fallar la contraseña ese número de veces, su dirección queda bloqueada esos minutos. Con cero no se
              bloquea a nadie.
            </p>
            {number("maxConnections", "Conexiones a la vez", 1, 1000)}
            <p className="hint">
              Las que se atienden a la vez, entre todos. Un programa puede abrir varias para copiar más deprisa.
            </p>
            {number("idleMinutes", "Minutos sin actividad", 1, 1440)}
            <p className="hint">Se desconecta a quien pase ese tiempo sin hacer nada.</p>
          </>
        );
      case "Certificado":
        return (
          <>
            <p>
              El programa crea su propio certificado para FTPS. Quien se conecta lo acepta la primera vez, comparando la
              huella que hay en la página Servidor.
            </p>
            <p>Si tenéis uno de vuestra organización, elige aquí sus dos archivos, en formato PEM.</p>
            {(["certFile", "keyFile"] as const).map((key) => (
              <div key={key} className="fields">
                <label className="grow">
                  {key === "certFile" ? "Certificado, con los intermedios" : "Clave privada, sin contraseña"}
                  <input
                    spellCheck={false}
                    placeholder="El del programa"
                    value={s[key] ?? ""}
                    onChange={(e) => set({ [key]: e.target.value || null })}
                  />
                </label>
                <button type="button" onClick={() => void pick(key)}>
                  Elegir…
                </button>
              </div>
            ))}
          </>
        );
      case "Inicio":
        return (
          <>
            {check("startOnOpen", "Poner en marcha el servidor al abrir el programa")}
            <label className="check">
              <input type="checkbox" checked={startup} onChange={(e) => setStartup(e.target.checked)} />
              Abrir el programa al iniciar sesión en Windows
            </label>
            <p className="hint">
              Se abre sin ventana, junto al reloj, y pone en marcha el servidor. Hace falta que alguien inicie sesión en
              este equipo: con la sesión cerrada el servidor no funciona.
            </p>
          </>
        );
    }
  };

  return (
    <Modal title="Ajustes" wide onClose={onClose}>
      {settings && (
        <form onSubmit={(e) => void save(e)}>
          <div className="manual settings">
            <nav aria-label="Secciones">
              {SECTIONS.map((name) => (
                <button
                  key={name}
                  type="button"
                  aria-current={name === section ? "page" : undefined}
                  onClick={(e) => {
                    // Lo que falte por rellenar tiene que estar a la vista para poder señalarlo.
                    if (e.currentTarget.form!.reportValidity()) setSection(name);
                  }}
                >
                  {name}
                </button>
              ))}
            </nav>
            <div className="form">{body(settings)}</div>
          </div>
          {error && (
            <p className="notice error" role="alert">
              {error}
            </p>
          )}
          <div className="actions">
            <button type="button" onClick={onClose}>
              Cancelar
            </button>
            <button type="submit" className="primary">
              Guardar
            </button>
          </div>
        </form>
      )}
    </Modal>
  );
}
