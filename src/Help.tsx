import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, errorText, type About } from "./api";
import { Modal } from "./Dialogs";

export const PUBLISHER = "Servicio de Informática CIS GUILLERMO MIRANDA - MURCIA";

const CHAPTERS: { title: string; body: ReactNode }[] = [
  {
    title: "Primeros pasos",
    body: (
      <>
        <ol>
          <li>
            En <b>Usuarios</b>, pulsa <b>Nuevo usuario</b>. Ponle nombre y contraseña, y elige la carpeta de este equipo
            que va a ver.
          </li>
          <li>
            En <b>Servidor</b>, pulsa <b>Poner en marcha</b>.
          </li>
          <li>
            Si Windows pregunta si permites el acceso a la red, acepta para las redes privadas. Si no lo pregunta y nadie
            consigue entrar, usa el botón del cortafuegos que hay en <b>Ajustes, Red</b>.
          </li>
          <li>
            Da a cada persona la dirección que sale en <b>Cómo conectar</b>, su usuario y su contraseña.
          </li>
        </ol>
        <p>Desde el Cliente FTP basta con crear un sitio nuevo con esa dirección, el mismo protocolo y el mismo puerto.</p>
      </>
    ),
  },
  {
    title: "Usuarios y permisos",
    body: (
      <>
        <p>Cada usuario ve solo su carpeta y lo que hay dentro. Varios usuarios pueden compartir la misma.</p>
        <ul>
          <li>
            <b>Bajar</b> permite copiar archivos del servidor. Sin este permiso solo ve los nombres.
          </li>
          <li>
            <b>Subir</b> permite añadir archivos, reemplazar los que hay y crear carpetas.
          </li>
          <li>
            <b>Borrar</b> permite eliminar y cambiar nombres. Lo borrado no va a la papelera.
          </li>
        </ul>
        <p>
          Los cambios valen al guardar. Si el usuario está conectado, se corta su conexión para que entre con los permisos
          nuevos.
        </p>
        <p>
          Las contraseñas no se guardan, solo una huella con la que comprobarlas. Si alguien olvida la suya hay que ponerle
          otra.
        </p>
        <p>Un acceso directo o enlace que lleve fuera de la carpeta del usuario no se le enseña.</p>
      </>
    ),
  },
  {
    title: "Qué protocolo usar",
    body: (
      <>
        <ul>
          <li>
            <b>SFTP</b> es el más sencillo: va cifrado y usa un solo puerto.
          </li>
          <li>
            <b>FTPS explícito</b> es FTP cifrado con un certificado. Necesita además los puertos de datos.
          </li>
          <li>
            <b>FTPS implícito</b> es una forma antigua de lo mismo. Actívalo solo si un programa lo pide.
          </li>
          <li>
            <b>FTP sin cifrar</b> está desactivado, porque deja a la vista las contraseñas y los archivos. Se puede
            permitir en <b>Ajustes, Protocolos</b>.
          </li>
        </ul>
        <p>
          La primera vez, el programa de quien se conecta pregunta si confía en el servidor y enseña una huella. Tiene que
          ser igual que la de la página <b>Servidor</b>.
        </p>
      </>
    ),
  },
  {
    title: "Conexiones y registro",
    body: (
      <>
        <p>
          En <b>Conexiones</b> se ve quién está conectado y qué hace, y se le puede desconectar. Un mismo programa puede
          abrir varias conexiones a la vez.
        </p>
        <p>
          Quien falla la contraseña varias veces queda bloqueado un rato. Aparece en la misma página, donde también se le
          puede desbloquear.
        </p>
        <p>
          Abajo están las transferencias y el registro. El registro se guarda además en un archivo, <b>registro.log</b>,
          con las entradas, lo que se sube, se baja, se borra o cambia de nombre, y los intentos fallidos. Al llegar a 5 MB
          se empieza otro, y se conservan los cinco anteriores.
        </p>
      </>
    ),
  },
  {
    title: "Dejarlo siempre en marcha",
    body: (
      <>
        <p>
          Al cerrar la ventana con el servidor en marcha, el programa sigue junto al reloj. Pulsa el icono para volver a
          abrirla, o con el botón derecho para detener el servidor o salir.
        </p>
        <p>
          En <b>Ajustes, Inicio</b> puedes hacer que se abra solo al iniciar sesión en Windows. Con la sesión cerrada, o
          con el equipo suspendido, el servidor no funciona. Con la sesión bloqueada, sí.
        </p>
      </>
    ),
  },
  {
    title: "Si no se puede conectar",
    body: (
      <>
        <ul>
          <li>
            <b>El puerto ya lo usa otro programa.</b> Puede ser otro servidor, como el de OpenSSH de Windows o el de IIS.
            Ciérralo o cambia el puerto en <b>Ajustes, Protocolos</b>.
          </li>
          <li>
            <b>Entra desde este equipo, pero no desde otro.</b> Lo impide el cortafuegos: usa el botón de{" "}
            <b>Ajustes, Red</b>.
          </li>
          <li>
            <b>Entra por FTPS, pero no llega a ver la lista de archivos.</b> Los puertos de datos están cerrados en algún
            punto del camino. Prueba con SFTP, que no los usa.
          </li>
          <li>
            <b>«Este servidor solo admite conexiones cifradas».</b> El programa está usando FTP a secas: hay que elegir
            FTPS explícito.
          </li>
          <li>
            <b>Desde internet.</b> El router tiene que enviar los puertos a este equipo y, para FTPS, hay que poner la
            dirección pública en <b>Ajustes, Red</b>.
          </li>
        </ul>
      </>
    ),
  },
];

export function ManualDialog({ onClose }: { onClose: () => void }) {
  const [chapter, setChapter] = useState(0);
  const text = useRef<HTMLElement>(null);
  const { title, body } = CHAPTERS[chapter]!;
  useEffect(() => text.current?.scrollTo({ top: 0 }), [chapter]);
  return (
    <Modal title="Manual" wide onClose={onClose}>
      <div className="manual">
        <nav aria-label="Capítulos">
          {CHAPTERS.map((c, i) => (
            <button
              key={c.title}
              type="button"
              autoFocus={i === 0}
              aria-current={i === chapter ? "page" : undefined}
              onClick={() => setChapter(i)}
            >
              {c.title}
            </button>
          ))}
        </nav>
        <article ref={text} tabIndex={0} aria-label={title}>
          <h3>{title}</h3>
          {body}
        </article>
      </div>
      <div className="actions">
        <button type="button" onClick={onClose}>
          Cerrar
        </button>
      </div>
    </Modal>
  );
}

export function AboutDialog({ onClose }: { onClose: () => void }) {
  const [about, setAbout] = useState<About | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    void api.about().then(setAbout);
  }, []);
  const run = (action: () => Promise<void>) => void action().catch((e: unknown) => setProblem(errorText(e)));

  return (
    <Modal title="Servidor FTP" onClose={onClose}>
      <p>Versión {about?.version}. Comparte carpetas de este equipo por FTP, FTPS y SFTP.</p>
      <p className="publisher">{PUBLISHER}</p>
      <div className="about-row">
        <button type="button" onClick={() => run(api.openWebsite)}>
          Código en GitHub
        </button>
      </div>
      <h3>Tus datos</h3>
      <p>
        Los usuarios, los ajustes, el registro y las claves con las que se identifica el servidor están solo en este
        equipo, en esta carpeta. No la compartas.
      </p>
      <p className="data-dir">{about?.dataDir}</p>
      <div className="about-row">
        <button type="button" onClick={() => run(api.openDataDir)}>
          Abrir la carpeta de datos
        </button>
      </div>
      {problem && (
        <p className="notice error" role="alert">
          {problem}
        </p>
      )}
      <h3>Componentes de terceros</h3>
      <p className="hint">
        Tauri, Tokio, rustls, rcgen, argon2, socket2 y jiff (MIT o Apache 2.0, o MIT o Unlicense), russh, russh-sftp y
        ring (Apache 2.0), if-addrs (MIT o BSD) y React (MIT).
      </p>
      <div className="actions">
        <button type="button" autoFocus onClick={onClose}>
          Cerrar
        </button>
      </div>
    </Modal>
  );
}
