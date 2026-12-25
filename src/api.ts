// Órdenes del motor, escrito en Rust (src-tauri/src/lib.rs).
import { invoke } from "@tauri-apps/api/core";

export interface Settings {
  ftp: boolean;
  ftpPort: number;
  requireTls: boolean;
  implicit: boolean;
  implicitPort: number;
  sftp: boolean;
  sftpPort: number;
  passiveFrom: number;
  passiveTo: number;
  publicIp: string | null;
  maxConnections: number;
  idleMinutes: number;
  maxFailures: number;
  banMinutes: number;
  certFile: string | null;
  keyFile: string | null;
  startOnOpen: boolean;
}

export interface Status {
  running: boolean;
  since: number | null;
  /** Los ajustes han cambiado desde que se puso en marcha. */
  outdated: boolean;
  settings: Settings;
  addresses: string[];
  certificate: string | null;
  hostKey: string | null;
}

export interface Rights {
  download: boolean;
  upload: boolean;
  delete: boolean;
}

export interface User {
  id: string;
  name: string;
  note: string;
  enabled: boolean;
  folder: string;
  rights: Rights;
  keys: string;
  hasPassword: boolean;
  folderOk: boolean;
}

export interface Session {
  id: number;
  ip: string;
  protocol: string;
  user: string | null;
  since: number;
  last: number;
}

export interface Transfer {
  id: number;
  session: number;
  user: string;
  ip: string;
  protocol: string;
  direction: "upload" | "download";
  path: string;
  /** En las subidas no se sabe hasta el final. */
  total: number | null;
  done: number;
  /** Sin contar lo que ya estaba al continuar. */
  copied: number;
  started: number;
  speed: number;
  ended: number | null;
  error: string | null;
}

export interface Ban {
  ip: string;
  seconds: number;
}

export interface Line {
  id: number;
  time: number;
  level: "info" | "good" | "bad";
  text: string;
}

export interface Activity {
  sessions: Session[];
  transfers: Transfer[];
  bans: Ban[];
  received: number;
  sent: number;
  /** En los avisos, solo las nuevas. */
  lines: Line[];
}

export interface About {
  version: string;
  dataDir: string;
}

export const api = {
  status: () => invoke<Status>("get_status"),
  start: () => invoke<void>("start_server"),
  stop: () => invoke<void>("stop_server"),
  restart: () => invoke<void>("restart_server"),
  /** Por qué no se puso en marcha solo al abrir el programa. */
  startProblem: () => invoke<string | null>("start_problem"),

  activity: () => invoke<Activity>("get_activity"),
  kick: (id: number) => invoke<void>("kick_session", { id }),
  unban: (ip: string) => invoke<void>("unban", { ip }),
  clearTransfers: () => invoke<void>("clear_transfers"),

  listUsers: () => invoke<User[]>("list_users"),
  /** `password`: `null` deja la que hay y un texto vacío la quita. */
  saveUser: (user: User, password: string | null) => invoke<User>("save_user", { user, password }),
  deleteUser: (id: string) => invoke<void>("delete_user", { id }),
  openUserDir: (id: string) => invoke<void>("open_user_dir", { id }),

  getSettings: () => invoke<{ settings: Settings; startWithWindows: boolean }>("get_settings"),
  saveSettings: (settings: Settings, startWithWindows: boolean) =>
    invoke<void>("save_settings", { settings, startWithWindows }),
  allowFirewall: () => invoke<void>("allow_firewall"),

  about: () => invoke<About>("about"),
  openDataDir: () => invoke<void>("open_data_dir"),
  openLog: () => invoke<void>("open_log"),
  openWebsite: () => invoke<void>("open_website"),
};

export function errorText(error: unknown): string {
  if (error && typeof error === "object" && "message" in error) return String(error.message);
  return String(error);
}
