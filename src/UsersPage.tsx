import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { api, errorText, type Rights, type Session, type User } from "./api";
import { ConfirmDialog } from "./Dialogs";
import { Icon } from "./Icon";

const NEW: User = {
  id: "",
  name: "",
  note: "",
  enabled: true,
  folder: "",
  rights: { download: true, upload: true, delete: false },
  keys: "",
  hasPassword: false,
  folderOk: true,
};

const RIGHTS: { key: keyof Rights; label: string; short: string; detail: string }[] = [
  { key: "download", label: "Bajar archivos", short: "Bajar", detail: "Sin esto solo ve los nombres." },
  { key: "upload", label: "Subir archivos", short: "Subir", detail: "También reemplazarlos y crear carpetas." },
  { key: "delete", label: "Borrar y cambiar nombres", short: "Borrar", detail: "Lo que borre no va a la papelera." },
];

const collator = new Intl.Collator("es", { numeric: true, sensitivity: "base" });

/** 16 caracteres sin los que se confunden al leerlos. */
function suggestPassword(): string {
  const letters = "abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  let password = "";
  while (password.length < 16) {
    for (const byte of crypto.getRandomValues(new Uint8Array(32))) {
      // Se descarta el resto para que todas salgan por igual.
      if (byte < 256 - (256 % letters.length) && password.length < 16) password += letters[byte % letters.length];
    }
  }
  return password;
}

export function UsersPage({ sessions }: { sessions: Session[] }) {
  const [users, setUsers] = useState<User[] | null>(null);
  const [editing, setEditing] = useState<User | null>(null);
  const [search, setSearch] = useState("");
  const [problem, setProblem] = useState<string | null>(null);

  const refresh = () => void api.listUsers().then(setUsers);
  useEffect(refresh, []);

  if (editing) {
    return (
      <UserForm
        initial={editing}
        online={sessions.some((s) => s.user === editing.name)}
        onDone={() => {
          setEditing(null);
          refresh();
        }}
      />
    );
  }

  const wanted = search.trim().toLocaleLowerCase("es");
  const shown = (users ?? [])
    .filter((u) => `${u.name} ${u.note} ${u.folder}`.toLocaleLowerCase("es").includes(wanted))
    .sort((a, b) => collator.compare(a.name, b.name));

  return (
    <main className="start page sites">
      <header>
        <h1>Usuarios</h1>
        {(users?.length ?? 0) > 0 && (
          <input
            type="search"
            aria-label="Buscar un usuario"
            placeholder="Buscar un usuario"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        )}
        <span className="gap" />
        <button type="button" className="primary" onClick={() => setEditing(NEW)}>
          <Icon name="add" />
          Nuevo usuario
        </button>
      </header>
      {problem && (
        <p className="notice error" role="alert">
          {problem}
        </p>
      )}
      <div className="site-cards">
        {shown.map((user) => {
          const online = sessions.filter((s) => s.user === user.name).length;
          return (
            <article key={user.id} className={`site-card${user.enabled ? "" : " off"}`}>
              <button type="button" className="open" onClick={() => setEditing(user)}>
                <Icon name="person" />
                <strong>{user.name}</strong>
                <span className={user.folderOk ? undefined : "bad"} title={user.note || undefined}>
                  {user.folderOk ? user.folder : `No se encuentra ${user.folder}`}
                </span>
                <span className="facts">
                  {!user.enabled && <b className="unsafe">Desactivado</b>}
                  {online > 0 && <b>Conectado</b>}
                  {RIGHTS.filter((r) => user.rights[r.key]).map((r) => (
                    <b key={r.key}>{r.short}</b>
                  ))}
                  {!RIGHTS.some((r) => user.rights[r.key]) && <b>Solo ver nombres</b>}
                </span>
              </button>
              <button
                type="button"
                className="tool"
                title="Abrir su carpeta"
                aria-label={`Abrir la carpeta de ${user.name}`}
                onClick={() => {
                  setProblem(null);
                  api.openUserDir(user.id).catch((e: unknown) => setProblem(errorText(e)));
                }}
              >
                <Icon name="folder" />
              </button>
            </article>
          );
        })}
      </div>
      {users && shown.length === 0 && (
        <p className="hint">
          {wanted
            ? "Ningún usuario coincide con la búsqueda."
            : "Cada persona entra con su usuario y solo ve la carpeta que le asignes. Crea el primero con «Nuevo usuario»."}
        </p>
      )}
    </main>
  );
}

function UserForm(props: { initial: User; online: boolean; onDone: () => void }) {
  const { initial, online, onDone } = props;
  const [user, setUser] = useState(initial);
  // `null` deja la contraseña como esté.
  const [password, setPassword] = useState<string | null>(null);
  const [visible, setVisible] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [working, setWorking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const first = useRef<HTMLInputElement>(null);
  const isNew = initial.id === "";
  useEffect(() => first.current?.focus(), []);

  const set = (patch: Partial<User>) => setUser((u) => ({ ...u, ...patch }));
  const attempt = async (action: () => Promise<unknown>) => {
    setWorking(true);
    setProblem(null);
    try {
      await action();
      onDone();
    } catch (e) {
      setProblem(errorText(e));
      setWorking(false);
    }
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    void attempt(() => api.saveUser(user, password));
  };
  const pick = async () => {
    const path = await open({
      title: "Elige la carpeta del usuario",
      multiple: false,
      directory: true,
      defaultPath: user.folder || undefined,
    });
    if (path) set({ folder: path });
  };

  return (
    <form className="start site-form" onSubmit={submit}>
      <button type="button" className="quiet back" onClick={onDone}>
        <Icon name="back" />
        Usuarios
      </button>
      <h2>{isNew ? "Nuevo usuario" : initial.name}</h2>
      <fieldset disabled={working}>
        <div className="fields">
          <label className="grow">
            Usuario
            <input
              ref={first}
              required
              spellCheck={false}
              autoComplete="off"
              value={user.name}
              onChange={(e) => set({ name: e.target.value })}
            />
          </label>
          <label className="grow">
            Nota (opcional)
            <input value={user.note} onChange={(e) => set({ note: e.target.value })} />
          </label>
        </div>
        <div className="fields">
          <label className="grow">
            Contraseña
            <input
              type={visible ? "text" : "password"}
              spellCheck={false}
              autoComplete="new-password"
              placeholder={user.hasPassword ? "La que ya tiene" : ""}
              value={password ?? ""}
              onChange={(e) => setPassword(e.target.value || null)}
            />
          </label>
          <button
            type="button"
            onClick={() => {
              setPassword(suggestPassword());
              setVisible(true);
            }}
          >
            Proponer una
          </button>
        </div>
        {visible && password && (
          <p className="notice warn">Apunta la contraseña antes de guardar: después no se puede volver a ver.</p>
        )}
        <div className="fields">
          <label className="grow">
            Carpeta de este equipo
            <input
              required
              spellCheck={false}
              placeholder="D:\Compartido"
              value={user.folder}
              onChange={(e) => set({ folder: e.target.value })}
            />
          </label>
          <button type="button" onClick={() => void pick()}>
            Elegir…
          </button>
        </div>

        <h3>Qué puede hacer</h3>
        <div className="right-choices">
          {RIGHTS.map(({ key, label, detail }) => (
            <label key={key} className="check">
              <input
                type="checkbox"
                checked={user.rights[key]}
                onChange={(e) => set({ rights: { ...user.rights, [key]: e.target.checked } })}
              />
              <span>
                {label}. <span className="hint">{detail}</span>
              </span>
            </label>
          ))}
        </div>
        <label className="check">
          <input type="checkbox" checked={user.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
          Puede entrar
        </label>

        <h3>Entrar por SFTP con una clave (opcional)</h3>
        <label>
          Claves públicas SSH, una por línea
          <textarea
            spellCheck={false}
            placeholder="ssh-ed25519 AAAA…"
            value={user.keys}
            onChange={(e) => set({ keys: e.target.value })}
          />
        </label>
      </fieldset>
      <footer>
        {problem && (
          <p className="notice error" role="alert">
            {problem}
          </p>
        )}
        {online && !problem && (
          <p className="notice warn">Está conectado. Al guardar se corta su conexión y tendrá que volver a entrar.</p>
        )}
        <div className="actions">
          {!isNew && (
            <button type="button" className="first" disabled={working} onClick={() => setRemoving(true)}>
              Eliminar…
            </button>
          )}
          <button type="button" onClick={onDone}>
            Cancelar
          </button>
          <button type="submit" className="primary" disabled={working}>
            Guardar
          </button>
        </div>
      </footer>
      {removing && (
        <ConfirmDialog
          title={`¿Eliminar el usuario ${initial.name}?`}
          action="Eliminar"
          danger
          onClose={() => setRemoving(false)}
          onConfirm={() => {
            setRemoving(false);
            void attempt(() => api.deleteUser(initial.id));
          }}
        >
          <p>No podrá volver a entrar. Su carpeta y sus archivos se quedan como están.</p>
        </ConfirmDialog>
      )}
    </form>
  );
}
