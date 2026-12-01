// An in-browser fake of the Tauri backend, installed with `mockIPC`.
// It keeps a file tree in memory, records every invoke, and can emit the
// events the UI listens to. Tests assert both the UI result and the exact
// command + arguments that produced it.

import { mockIPC } from "@tauri-apps/api/mocks";
import { diffHandlers } from "./diff";
import type {
  ActivityRecord,
  ConnectionView,
  Entry,
  Favorite,
  Insights,
  Location,
  OperationInfo,
  ReleaseInfo,
  Settings,
  SyncPreview,
  Volume,
} from "../../src/lib/api";

// ---- the in-memory file system ----------------------------------------------

/** A file or folder entry with optional text content. */
export interface MemEntry extends Entry {
  content?: string;
  /** Raw content, for files that are not UTF-8 text (wins over `content`). */
  bytes?: Uint8Array;
}

/** One file system: path → entry. POSIX paths, case-sensitive. */
export type Tree = Map<string, MemEntry>;

export function file(name: string, content = "", extra: Partial<Entry> = {}): MemEntry {
  return {
    name,
    path: name,
    kind: "file",
    symlink: false,
    size: content.length,
    modifiedMs: 1_700_000_000_000,
    createdMs: 1_700_000_000_000,
    hidden: name.startsWith("."),
    readonly: false,
    mode: 0o644,
    content,
    ...extra,
  };
}

export function dir(name: string): MemEntry {
  return {
    name,
    path: name,
    kind: "dir",
    symlink: false,
    size: 0,
    modifiedMs: 1_700_000_000_000,
    createdMs: 1_700_000_000_000,
    hidden: false,
    readonly: false,
    mode: 0o755,
  };
}

const join = (dir: string, name: string) => (dir === "/" ? `/${name}` : `${dir}/${name}`);
const parentOf = (p: string) => (p === "/" ? null : p.slice(0, p.lastIndexOf("/")) || "/");
const baseName = (p: string) => p.slice(p.lastIndexOf("/") + 1);

/** Build a tree from a list of `path → content` strings ("d/" = a folder). */
export function tree(entries: Record<string, string>): Tree {
  const t: Tree = new Map([["/", dir("/")]]);
  for (const raw of Object.keys(entries)) {
    const isDir = raw.endsWith("/");
    const clean = isDir ? raw.slice(0, -1) : raw;
    const parts = clean.split("/").filter(Boolean);
    // Ensure every parent folder exists.
    let acc = "/";
    for (let i = 0; i < parts.length - 1; i++) {
      acc = join(acc, parts[i]);
      if (!t.has(acc)) t.set(acc, dir(parts[i]));
    }
    // The final entry.
    const name = parts[parts.length - 1];
    const full = join(acc, name);
    if (isDir) {
      if (!t.has(full)) t.set(full, dir(name));
    } else {
      t.set(full, file(name, entries[raw]));
    }
  }
  // Fix paths and names to match the map keys.
  for (const [path, e] of t) {
    e.path = path;
    e.name = baseName(path) || "/";
  }
  return t;
}

// ---- scenarios ---------------------------------------------------------------

export interface Scenario {
  /** Local tree (fs id "local"). */
  home: Location;
  /** Additional trees, by file system id. */
  trees: Record<string, Tree>;
  favorites: Favorite[];
  connections: ConnectionView[];
  volumes: Volume[];
  settings: Settings;
  /** What the `session` command returns: the last session as saved. */
  session?: unknown;
  activity: ActivityRecord[];
  /** Contents of archive files, by path on the local tree; `open_archive` serves them. */
  archives?: Record<string, Tree>;
  /** Passwords of protected archives, by path on the local tree. */
  archivePasswords?: Record<string, string>;
}

export const defaultScenario = (): Scenario => ({
  home: { fs: "local", path: "/home/user" },
  trees: {
    local: tree({
      "/home/user/": "",
      "/home/user/readme.md": "# Readme\n",
      "/home/user/docs/": "",
      "/home/user/docs/notes.txt": "alpha\nbeta\n",
      "/home/user/docs/report.pdf": "pdf-bytes",
      "/home/user/empty.txt": "",
      "/home/user/.hidden": "h",
    }),
  },
  favorites: [],
  connections: [],
  volumes: [
    { name: "System", location: { fs: "local", path: "/" }, totalBytes: 1_000_000_000, availableBytes: 500_000_000, removable: false, wsl: false },
  ],
  settings: { editor: null, diffTool: null, externalCompare: null },
  activity: [],
});

// ---- the recorder ------------------------------------------------------------

export interface Call {
  cmd: string;
  args: Record<string, unknown>;
}

export class Recorder {
  private log: Call[] = [];
  record(cmd: string, args: unknown) {
    this.log.push({ cmd, args: (args ?? {}) as Record<string, unknown> });
  }
  calls(name: string): Record<string, unknown>[] {
    return this.log.filter((c) => c.cmd === name).map((c) => c.args);
  }
  lastCall(name: string): Record<string, unknown> | undefined {
    return this.calls(name).at(-1);
  }
}

// ---- the handle --------------------------------------------------------------

export interface MockHandle {
  calls(name: string): Record<string, unknown>[];
  lastCall(name: string): Record<string, unknown> | undefined;
  failNext(name: string, error: { kind: string; message: string }): void;
  setTree(fs: string, entries: Tree): void;
  removeFolder(path: string): void;
  completeAll(): void;
  setSettings(settings: Settings): void;
  /** The release `latest_release` returns; null makes it fail as if offline. */
  setLatestRelease(release: ReleaseInfo | null): void;
  /** What `apply_upgrade` answers. */
  setUpgradeOutcome(outcome: "restart" | "exit" | "opened"): void;
  /** Start with saved passwords protected (and locked) by `password`. */
  setMasterPassword(password: string | null, unlocked?: boolean): void;
}

type Handler = (args: any, state: State) => unknown;

const vaultStatus = (s: State) => ({ protected: s.masterPassword !== null, unlocked: s.masterPassword === null || s.unlocked });
const wrongMaster = () => ({ kind: "authFailed", message: "sign-in failed: the master password is not correct" });

class State {
  scenario: Scenario;
  archiveCount = 0;
  operations = new Map<string, OperationInfo>();
  failures = new Map<string, { kind: string; message: string }>();
  latestRelease: ReleaseInfo | null = null;
  /** The master password; null when none is set. */
  masterPassword: string | null = null;
  unlocked = true;
  upgradeOutcome: "restart" | "exit" | "opened" = "restart";
  upgradeDownloaded: string | null = null;
  listeners = new Map<string, Set<(payload: any) => void>>();
  /** Files open in the viewer, by session - 1. */
  viewer: Uint8Array[] = [];
  constructor(scenario: Scenario) {
    this.scenario = scenario;
  }
}

// ---- command handlers --------------------------------------------------------

const handlers: Record<string, Handler> = {
  file_systems: (_a, s) => [
    { id: "local", name: "Local" },
    ...Object.keys(s.scenario.trees).filter((f) => f !== "local").map((id) => ({ id, name: id })),
  ],
  home_location: (_a, s) => s.scenario.home,
  list_dir: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const here = t.get(loc.path);
    if (!here || here.kind !== "dir") throw { kind: "notFound", message: `not found: ${loc.path}` };
    const out: Entry[] = [];
    for (const [p, e] of t) {
      if (parentOf(p) === loc.path) out.push({ ...e });
    }
    return out;
  },
  parent_location: (a) => {
    const loc: Location = a.location;
    const parent = parentOf(loc.path);
    return parent ? { fs: loc.fs, path: parent } : null;
  },
  available_space: (_a, s) => s.scenario.volumes[0]?.availableBytes ?? null,
  stat: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const e = t.get(loc.path);
    if (!e) throw { kind: "notFound", message: `not found: ${loc.path}` };
    return { ...e };
  },
  read_text: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const e = t.get(loc.path);
    if (!e) throw { kind: "notFound", message: `not found: ${loc.path}` };
    return { text: e.content ?? "", truncated: false, binary: false };
  },
  viewer_open: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const e = t.get(loc.path);
    if (!e || e.kind !== "file") throw { kind: "notFound", message: `not found: ${loc.path}` };
    const bytes = e.bytes ?? new TextEncoder().encode(e.content ?? "");
    s.viewer.push(bytes);
    const [b0, b1, b2] = bytes;
    const detected =
      b0 === 0xef && b1 === 0xbb && b2 === 0xbf
        ? { encoding: "utf-8", bom: 3, binary: false }
        : b0 === 0xff && b1 === 0xfe
          ? { encoding: "utf-16le", bom: 2, binary: false }
          : b0 === 0xfe && b1 === 0xff
            ? { encoding: "utf-16be", bom: 2, binary: false }
            : { encoding: "utf-8", bom: 0, binary: bytes.subarray(0, 8192).includes(0) };
    return { session: s.viewer.length, size: bytes.length, modifiedMs: e.modifiedMs, detected, seekable: true };
  },
  viewer_read: (a, s) => {
    const bytes = s.viewer[a.session - 1];
    if (!bytes) throw { kind: "invalid", message: `the viewer file ${a.session} is not open` };
    return bytes.slice(a.offset, a.offset + a.length);
  },
  viewer_search: (a, s) => {
    const bytes = s.viewer[a.session - 1] ?? new Uint8Array();
    const fold = (b: number) => (a.ignoreCase && b >= 65 && b <= 90 ? b + 32 : b);
    const n: number[] = a.needle.map(fold);
    const at = (i: number) => n.every((b, j) => fold(bytes[i + j]) === b);
    if (a.backward) {
      for (let i = Math.min(a.from - 1, bytes.length - n.length); i >= 0; i--) if (at(i)) return i;
    } else {
      for (let i = a.from; i + n.length <= bytes.length; i++) if (at(i)) return i;
    }
    return null;
  },
  viewer_count_lines: (a, s) => (s.viewer[a.session - 1] ?? new Uint8Array()).subarray(0, a.upto).filter((b) => b === 10).length,
  viewer_cancel: () => null,
  viewer_close: () => null,
  write_text: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const e = t.get(loc.path);
    if (e) {
      e.content = a.text;
      e.size = a.text.length;
    }
    return null;
  },
  favorites: (_a, s) => s.scenario.favorites,
  add_favorite: (a, s) => {
    s.scenario.favorites.push(a.favorite);
    return s.scenario.favorites;
  },
  remove_favorite: (a, s) => {
    s.scenario.favorites = s.scenario.favorites.filter((f) => f.location.path !== a.location.path);
    return s.scenario.favorites;
  },
  reorder_favorites: (_a, s) => s.scenario.favorites,
  volumes: (_a, s) => s.scenario.volumes,
  connections: (_a, s) => s.scenario.connections,
  ssh_config_hosts: () => [],
  settings: (_a, s) => s.scenario.settings,
  save_settings: (a, s) => {
    s.scenario.settings = a.settings;
    return null;
  },
  update_settings: (a, s) => {
    s.scenario.settings = { ...s.scenario.settings, ...a.patch };
    return s.scenario.settings;
  },
  session: (_a, s) => s.scenario.session ?? null,
  save_session: (a, s) => {
    s.scenario.session = a.session;
    return null;
  },
  operations: (_a, s) => [...s.operations.values()],
  activity: (_a, s) => s.scenario.activity,
  activity_insights: (_a, s) =>
    ({
      days: [],
      operations: 0,
      completed: 0,
      failed: 0,
      cancelled: 0,
      files: 0,
      bytes: 0,
      busyMs: 0,
      throughput: null,
      byKind: [],
      byPlace: [],
      largest: [],
      failures: [],
    }) as Insights,
  about_info: () => ({ version: "0.1.0", os: "test", arch: "test" }),
  third_party_notices: () => "Dual Pal third-party notices\n\nMIT\n\nUsed by:\n  svelte 5.0.0 (npm package)\n",
  latest_release: (_a, s) => {
    if (!s.latestRelease) throw { kind: "connection", message: "could not connect: offline" };
    return s.latestRelease;
  },
  download_upgrade: (a, s) => {
    if (!s.latestRelease?.installer || s.latestRelease.version !== a.version) {
      throw { kind: "invalid", message: `no installer for ${a.version}` };
    }
    s.upgradeDownloaded = a.version;
    return s.latestRelease.installer;
  },
  apply_upgrade: (_a, s) => {
    if (!s.upgradeDownloaded) throw { kind: "invalid", message: "no update has been downloaded" };
    s.upgradeDownloaded = null;
    return s.upgradeOutcome;
  },
  rename_preview: (a) => {
    const { rules, inputs } = a;
    // Only enough for the unit tests: apply `replace` rules.
    return (inputs as any[]).map((input: any) => {
      let name = input.name;
      for (const r of rules as any[]) {
        if (r.type === "replace" && !r.regex) {
          name = name.replace(r.find, r.replace);
        }
      }
      return { name: input.name, newName: name, issue: null };
    });
  },
  rename_presets: () => [],
  diff_tools: () => [],
  sync_plan: (a): SyncPreview => ({
    id: "plan-1",
    mode: a.mode,
    comparison: { left: a.left, right: a.right, options: a.options, items: [], summary: { same: 0, leftOnly: 0, rightOnly: 0, leftNewer: 0, rightNewer: 0, different: 0, kindMismatch: 0 } },
    steps: [],
    hasHistory: false,
  }),
  live_sync_status: () => null,
  edit_sessions: () => [],
  enqueue_operation: (a, s) => {
    const id = crypto.randomUUID();
    const op = a.operation;
    const info: OperationInfo = {
      id,
      kind: op.type,
      summary: `${op.type} test`,
      status: "completed",
      progress: { filesTotal: 0, filesDone: 0, bytesTotal: 0, bytesDone: 0, skipped: 0, current: null },
      error: null,
      queuedMs: Date.now(),
      startedMs: Date.now(),
      finishedMs: Date.now(),
      places: [],
    };
    s.operations.set(id, info);
    return id;
  },
  cancel_operation: () => false,
  pause_operation: () => true,
  resume_operation: () => true,
  set_queue_paused: () => null,
  queue_paused: () => false,
  set_bandwidth_limit: (a, s) => {
    s.scenario.settings = { ...s.scenario.settings, bandwidthLimit: a.bytesPerSec || null };
    return null;
  },
  set_operation_limit: () => true,
  failed_items: () => [],
  retry_failed: () => crypto.randomUUID(),
  save_failure_report: () => null,
  clear_finished_operations: () => null,
  clear_activity: () => null,
  open_url: () => null,
  open_path: () => null,
  open_terminal: () => null,
  cancel_compare: () => null,
  folder_size: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const here = t.get(loc.path);
    if (!here || here.kind !== "dir") throw { kind: "invalid", message: `not a folder: ${loc.path}` };
    const prefix = loc.path === "/" ? "/" : `${loc.path}/`;
    const total = { bytes: 0, files: 0, folders: 0, skipped: 0 };
    for (const [p, e] of t) {
      if (p === loc.path || !p.startsWith(prefix)) continue;
      if (e.kind === "dir") total.folders++;
      else {
        total.files++;
        total.bytes += e.size;
      }
    }
    return total;
  },
  cancel_folder_size: () => null,
  find_files: (a, s) => {
    const loc: Location = a.location;
    const t = s.scenario.trees[loc.fs] ?? s.scenario.trees.local;
    const here = t.get(loc.path);
    if (!here || here.kind !== "dir") throw { kind: "notFound", message: `not found: ${loc.path}` };
    const q = String(a.query).trim().toLowerCase();
    // A small part of the core's criteria: text inside, kind, hidden, size.
    const c = a.criteria ?? {};
    const text = String(c.content ?? "");
    const ic = c.ignoreCase !== false;
    const prefix = loc.path === "/" ? "/" : `${loc.path}/`;
    const hits: (Entry & { snippet?: { line: number; text: string } })[] = [];
    let filesRead = 0;
    if (q || text || c.minSize != null || c.maxSize != null) {
      // Shallowest first, like the core search.
      const depth = (p: string) => p.split("/").length;
      const sorted = [...t.entries()].filter(([p]) => p !== loc.path && p.startsWith(prefix)).sort((x, y) => depth(x[0]) - depth(y[0]));
      for (const [, e] of sorted) {
        if (q && !e.name.toLowerCase().includes(q)) continue;
        if (c.includeHidden === false && e.hidden) continue;
        if (c.kind === "files" && e.kind !== "file") continue;
        if (c.kind === "folders" && e.kind !== "dir") continue;
        if ((c.minSize != null || c.maxSize != null) && (e.kind !== "file" || e.size < (c.minSize ?? 0) || e.size > (c.maxSize ?? Infinity))) continue;
        const { content, ...entry } = e;
        if (!text) {
          hits.push({ ...entry });
          continue;
        }
        if (e.kind !== "file") continue;
        filesRead++;
        const lines = (content ?? "").split("\n");
        const i = lines.findIndex((l) => (ic ? l.toLowerCase().includes(text.toLowerCase()) : l.includes(text)));
        if (i >= 0) hits.push({ ...entry, snippet: { line: i + 1, text: lines[i].trim() } });
      }
    }
    return { hits, truncated: false, skipped: 0, filesRead, filesSkipped: 0, tooLarge: 0, binary: 0 };
  },
  cancel_find_files: () => null,
  run_sync: () => "op-1",
  forget_sync_history: () => null,
  live_sync_start: (a) => ({
    from: a.from,
    to: a.to,
    direction: a.direction,
    state: "watching",
    fromWatched: true,
    toWatched: true,
    lastSyncMs: null,
    itemsSynced: 0,
    syncs: 0,
    error: null,
    conflicts: 0,
  }),
  live_sync_stop: () => null,
  sync_favorites: () => [],
  save_sync_favorite: (a) => a.favorite,
  remove_sync_favorite: () => null,
  save_connection: (a) => ({ ...a.connection, connected: false, fsId: `conn:${a.connection.id}` }),
  remove_connection: () => null,
  reorder_connections: () => null,
  connect: (a, s) => {
    if (s.masterPassword !== null && !s.unlocked && !a.secret) throw { kind: "locked", message: "saved passwords are locked" };
    return { location: { fs: "local", path: "/" }, name: "test" };
  },
  secrets_status: (_a, s) => vaultStatus(s),
  protect_secrets: (a, s) => {
    if (a.password.length < 8) throw { kind: "invalid", message: "invalid request: the master password needs at least 8 characters" };
    s.masterPassword = a.password;
    s.unlocked = true;
    return vaultStatus(s);
  },
  unlock_secrets: (a, s) => {
    if (s.masterPassword !== null && a.password !== s.masterPassword) throw wrongMaster();
    s.unlocked = true;
    return vaultStatus(s);
  },
  lock_secrets: (_a, s) => {
    if (s.masterPassword !== null) s.unlocked = false;
    return vaultStatus(s);
  },
  change_master_password: (a, s) => {
    if (a.current !== s.masterPassword) throw wrongMaster();
    s.masterPassword = a.password;
    s.unlocked = true;
    return vaultStatus(s);
  },
  unprotect_secrets: (a, s) => {
    if (s.masterPassword !== null && a.password !== s.masterPassword) throw wrongMaster();
    s.masterPassword = null;
    s.unlocked = true;
    return vaultStatus(s);
  },
  reset_secrets: (_a, s) => {
    s.masterPassword = null;
    s.unlocked = true;
    return vaultStatus(s);
  },
  disconnect: () => null,
  add_connection_favorite: (a, s) => {
    const c = s.scenario.connections.find((x) => x.id === a.id);
    return c ? c : { id: a.id, name: "c", endpoint: { type: "ftp", host: "h", port: 21, user: "", security: "none" }, initialPath: null, favorites: [], connected: false, fsId: `conn:${a.id}` };
  },
  remove_connection_favorite: () => null,
  open_file: () => null,
  open_archive: (a, s) => {
    const loc: Location = a.location;
    const contents = s.scenario.archives?.[loc.path];
    if (!contents) throw { kind: "invalid", message: `${loc.path} is damaged or not a supported archive` };
    const password = s.scenario.archivePasswords?.[loc.path];
    if (password !== undefined) {
      if (a.password === undefined) throw { kind: "passwordRequired", message: "password-protected archives need a password" };
      if (a.password !== password) throw { kind: "wrongPassword", message: "the password is wrong for this archive" };
    }
    const fsId = `archive:${++s.archiveCount}`;
    s.scenario.trees[fsId] = structuredClone(contents);
    return { fsId, name: baseName(loc.path), source: loc };
  },
  cancel_open_archive: () => null,
  close_archive: (a, s) => {
    delete s.scenario.trees[a.fsId];
    return null;
  },
  stop_edit_session: () => false,
  upload_edit_session: () => null,
  resolve_edit_conflict: () => null,
  preview_path: (a) => a.location.path,
  save_rename_preset: () => [],
  remove_rename_preset: () => [],
  compare_files: () => null,
};

// ---- install ------------------------------------------------------------------

export function installMockBackend(scenario: Scenario = defaultScenario()): MockHandle {
  const recorder = new Recorder();
  const state = new State(structuredClone(scenario));
  const diffs = diffHandlers((fs) => state.scenario.trees[fs] ?? state.scenario.trees.local);

  mockIPC((cmd, payload) => {
    const args = (payload ?? {}) as any;
    recorder.record(cmd, args);
    if (state.failures.has(cmd)) {
      const err = state.failures.get(cmd)!;
      state.failures.delete(cmd);
      throw err;
    }
    const handler = handlers[cmd];
    if (handler) return handler(args, state);
    const diff = (diffs as Record<string, (a: any) => unknown>)[cmd];
    if (diff) return diff(args);
    // Unknown command → the real backend would reject it.
    throw { kind: "unsupported", message: `unsupported command ${cmd}` };
  });

  return {
    calls: (name) => recorder.calls(name),
    lastCall: (name) => recorder.lastCall(name),
    failNext: (name, error) => state.failures.set(name, error),
    setTree: (fs, entries) => {
      state.scenario.trees[fs] = entries;
    },
    removeFolder: (path) => {
      const t = state.scenario.trees.local;
      for (const p of [...t.keys()]) if (p.startsWith(path)) t.delete(p);
    },
    completeAll: () => {},
    setSettings: (settings) => {
      state.scenario.settings = settings;
    },
    setLatestRelease: (release) => {
      state.latestRelease = release;
    },
    setUpgradeOutcome: (outcome) => {
      state.upgradeOutcome = outcome;
    },
    setMasterPassword: (password, unlocked = false) => {
      state.masterPassword = password;
      state.unlocked = password === null || unlocked;
    },
  };
}

// Silence "unused" for a type we re-export for future component tests.
export type { Location, Entry };
