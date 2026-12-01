// Typed wrappers around the Tauri commands in src-tauri/src (commands.rs, remote.rs, tools.rs).
// Types mirror the serde shapes in crates/dualpal-core.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface Location {
  fs: string;
  path: string;
}

export interface AboutInfo {
  version: string;
  os: string;
  arch: string;
}

export type EntryKind = "file" | "dir" | "other";

export interface Entry {
  name: string;
  path: string;
  kind: EntryKind;
  symlink: boolean;
  size: number;
  modifiedMs: number | null;
  createdMs: number | null;
  hidden: boolean;
  readonly: boolean;
  mode: number | null;
}

/** Total size and item counts of a folder, from `folder_size`. */
export interface FolderSize {
  bytes: number;
  files: number;
  folders: number;
  /** Subfolders that could not be read and are not counted. */
  skipped: number;
}

/** Where a text search matched in a file: the first matching line. */
export interface Snippet {
  /** Line number, from 1. */
  line: number;
  text: string;
}

/** A match of `find_files`: the entry, and for a text search, the line that matched. */
export interface SearchHit extends Entry {
  snippet?: Snippet | null;
}

/** What `find_files` looks for besides the name (see the core's SearchCriteria). */
export interface SearchCriteria {
  nameRegex?: boolean;
  /** Text inside files; empty searches names only. */
  content?: string;
  contentRegex?: boolean;
  ignoreCase?: boolean;
  includeBinary?: boolean;
  minSize?: number | null;
  maxSize?: number | null;
  newerThanMs?: number | null;
  olderThanMs?: number | null;
  kind?: "any" | "files" | "folders";
  includeHidden?: boolean;
}

/** Matches below a folder, from `find_files`. */
export interface SearchResult {
  hits: SearchHit[];
  /** The result cap was reached, so more matches may exist. */
  truncated: boolean;
  /** Subfolders that could not be read and are not searched. */
  skipped: number;
  /** Files whose text was searched. */
  filesRead?: number;
  /** Files that could not be read for a text search. */
  filesSkipped?: number;
  /** Server files too large to search for text. */
  tooLarge?: number;
  /** Files left out of a text search because they look binary. */
  binary?: number;
}

/** Matches found so far by search `request` (`find-files-progress`). */
export interface FindProgress {
  request: number;
  hits: SearchHit[];
  /** Folders read so far. */
  folders: number;
  /** Files whose text was read so far. */
  files?: number;
}

/** Hash algorithms of the Checksums dialog; the names match the Rust enum. */
export type ChecksumAlgorithm = "md5" | "sha1" | "sha256" | "xxh128";

/** One file in a checksum calculation. Exactly one of `hash` and `error` is set. */
export interface ChecksumEntry {
  /** Path relative to the folder, with "/" between the parts. */
  path: string;
  hash: string | null;
  error: string | null;
}

/** Progress of a running checksum calculation or verification (`checksum-progress`). */
export interface ChecksumProgress {
  request: number;
  filesDone: number;
  filesTotal: number;
  bytesDone: number;
  /** Bytes to read in all; zero when unknown (verification). */
  bytesTotal: number;
  current: string;
}

export type VerifyStatus = "ok" | "failed" | "missing";

/** One line of a checksum file, checked. */
export interface VerifyEntry {
  path: string;
  status: VerifyStatus;
  expected: string;
  actual: string | null;
  error: string | null;
}

export interface VerifyReport {
  entries: VerifyEntry[];
  ok: number;
  failed: number;
  missing: number;
}

export type ConflictPolicy = "fail" | "skip" | "overwrite";

export type Operation =
  | { type: "copy"; sources: Location[]; destination: Location; conflict?: ConflictPolicy }
  | { type: "move"; sources: Location[]; destination: Location; conflict?: ConflictPolicy }
  | { type: "trash"; targets: Location[] }
  | { type: "delete"; targets: Location[] }
  | { type: "compress"; sources: Location[]; destination: Location }
  | { type: "setMode"; location: Location; mode: number }
  | { type: "createDir"; location: Location }
  | { type: "rename"; location: Location; newName: string }
  | { type: "batchRename"; items: { location: Location; newName: string }[] }
  | {
      type: "copyItems";
      items: { source: Location; target: Location }[];
      isMove?: boolean;
      conflict?: ConflictPolicy;
    };

export type OperationStatus = "queued" | "running" | "paused" | "completed" | "failed" | "cancelled";

/** Per-operation choices for copies and moves. */
export interface TransferOptions {
  /** Don't stop on errors: skip failed items and list them at the end. */
  keepGoing?: boolean;
  /** Check each copied file against its source. */
  verify?: boolean;
  /** Bytes per second; null or missing = the global limit, 0 = none. */
  limit?: number | null;
}

/** An item a copy or move skipped because it failed. */
export interface FailedItem {
  source: Location;
  target: Location;
  error: ErrorInfo;
}

export interface ErrorInfo {
  kind: string;
  message: string;
  /** SSH host key or FTPS certificate fingerprint, for `unknownHost` and `hostKeyChanged`. */
  fingerprint?: string;
  /** The fingerprint recorded before, for `hostKeyChanged`, when it could be read. */
  previousFingerprint?: string;
  /** The host whose key is in question: the server, or a jump host on the way to it. */
  host?: string;
  /** The port of `host`. */
  port?: number;
}

export interface Progress {
  filesTotal: number;
  filesDone: number;
  bytesTotal: number;
  bytesDone: number;
  skipped: number;
  current: string | null;
}

export interface OperationInfo {
  id: string;
  kind: string;
  summary: string;
  status: OperationStatus;
  progress: Progress;
  error: ErrorInfo | null;
  queuedMs: number;
  startedMs: number | null;
  finishedMs: number | null;
  places: string[];
  options?: TransferOptions;
  /** Items skipped because they failed (with keepGoing). */
  failed?: number;
  /** Id of a server that is not connected and that this operation waits for. */
  waitingFor?: string | null;
  /** Kept from the last run of the app: waits for Resume or Discard. */
  restored?: boolean;
}

export interface ActivityRecord {
  id: string;
  kind: string;
  summary: string;
  status: OperationStatus;
  startedMs: number;
  finishedMs: number;
  filesDone: number;
  bytesDone: number;
  skipped: number;
  error: string | null;
  places: string[];
}

export interface TextFile {
  text: string;
  truncated: boolean;
  binary: boolean;
}

export interface FileSystemInfo {
  id: string;
  name: string;
}

export interface Volume {
  name: string;
  location: Location;
  totalBytes: number;
  availableBytes: number;
  removable: boolean;
  /** A WSL distribution (Windows only). */
  wsl: boolean;
}

export interface Favorite {
  name: string;
  location: Location;
  icon: string;
}

export type SshAuth = { method: "password" } | { method: "keyFile"; path: string } | { method: "agent" };

/** A jump host (ProxyJump) the SSH connection goes through first. */
export interface JumpHost {
  host: string;
  port: number;
  user: string;
  auth: SshAuth;
}

export type FtpSecurity = "none" | "explicit" | "implicit";

export type Endpoint =
  | { type: "sftp"; host: string; port: number; user: string; auth: SshAuth; jumps?: JumpHost[] }
  | { type: "ftp"; host: string; port: number; user: string; security: FtpSecurity }
  | { type: "webDav"; url: string; user: string }
  | {
      type: "s3";
      bucket: string;
      region: string;
      endpoint: string | null;
      accessKeyId: string;
      pathStyle: boolean;
    };

export interface RemoteFavorite {
  name: string;
  path: string;
}

export interface Connection {
  id: string;
  name: string;
  endpoint: Endpoint;
  initialPath: string | null;
  favorites: RemoteFavorite[];
}

export interface ConnectionView extends Connection {
  connected: boolean;
  /** File system id once connected, e.g. "conn:…". */
  fsId: string;
}

/** Apps that saved servers can be imported from. */
export type ImportSource = "winscp" | "filezilla" | "cyberduck";

export interface ImportedConnection {
  /** Ready to save: the id is empty, so the store assigns one. */
  connection: Connection;
  /** Decoded password, to save with the connection. Null when the export had none. */
  secret: string | null;
  /** The connection needs a password that the export did not contain. */
  passwordMissing: boolean;
}

export interface SkippedImport {
  name: string;
  reason: string;
}

export interface ImportReport {
  connections: ImportedConnection[];
  skipped: SkippedImport[];
}

export interface SshConfigHost {
  alias: string;
  hostName: string;
  user: string | null;
  port: number | null;
  identityFile: string | null;
  /** ProxyJump hosts from the config; empty when there are none. */
  jumps: JumpHost[];
  /** Why the ProxyJump in the config could not be read; null when it could (or there is none). */
  jumpsError: string | null;
}

export type EditStatus = "watching" | "uploading" | "uploaded" | "failed" | "conflict" | "stopped";

export interface EditSession {
  id: string;
  remote: Location;
  localPath: string;
  status: EditStatus;
  uploads: number;
  lastUploadMs: number | null;
  error: string | null;
}

export interface Settings {
  editor: string | null;
  diffTool: string | null;
  /** true: Compare Files opens the external compare app instead of the built-in view. */
  externalCompare?: boolean | null;
  /** Milliseconds since the epoch of the last update check. */
  lastUpdateCheck?: number | null;
  /** false turns off the automatic check for a new release. Empty means on. */
  updateChecks?: boolean | null;
  /** A release the person chose to skip; the automatic check stays quiet about it. */
  skippedVersion?: string | null;
  /** Global bandwidth limit for copies, bytes per second. Empty or 0 = none. */
  bandwidthLimit?: number | null;
  /** New copies and moves check each file after writing it. */
  verifyCopies?: boolean | null;
  /** New copies and moves don't stop on errors. */
  keepGoing?: boolean | null;
  // The Settings screen. All optional: an older backend or file leaves them out.
  theme?: Theme;
  fontSize?: FontSize;
  density?: Density;
  /** New panes and tabs show hidden files. */
  showHidden?: boolean;
  /** List view columns turned off, e.g. "size" or "modified". */
  hiddenColumns?: string[];
  /** What the left and right panes open at start. */
  paneStart?: PaneStart[];
  /** The local folder each pane last showed. */
  lastFolders?: (string | null)[];
  /** Shortcuts changed from the defaults: command id → key combinations. */
  keyBindings?: Record<string, string[]>;
}

export type Theme = "system" | "light" | "dark";
export type FontSize = "small" | "normal" | "large";
export type Density = "normal" | "compact";
export type StartMode = "home" | "last" | "folder";

export interface PaneStart {
  mode: StartMode;
  folder?: string | null;
}

/** The newest published release on GitHub. */
export interface ReleaseInfo {
  /** Without the leading "v", e.g. "0.2.0". */
  version: string;
  tag: string;
  name: string;
  /** The release page on github.com, with the installers. */
  url: string;
  publishedAt: string | null;
  /** The installer the app can run for this copy, or empty when it cannot install it itself. */
  installer?: string | null;
}

/** What to do after the installer ran: restart into the new version, quit for it, or nothing (it is open). */
export type UpgradeOutcome = "restart" | "exit" | "opened";

// ---- compare and sync ----

export type CompareBy = "sizeAndDate" | "size" | "content";

export interface CompareOptions {
  by: CompareBy;
  toleranceMs: number;
  exclude: string[];
  includeHidden: boolean;
}

export const defaultCompareOptions = (): CompareOptions => ({
  by: "sizeAndDate",
  toleranceMs: 2000,
  exclude: [".DS_Store", "Thumbs.db", "desktop.ini", "._*"],
  includeHidden: true,
});

export type DiffState = "same" | "leftOnly" | "rightOnly" | "leftNewer" | "rightNewer" | "different" | "kindMismatch";

export interface Side {
  dir: boolean;
  size: number;
  modifiedMs: number | null;
}

export interface DiffItem {
  rel: string;
  name: string;
  depth: number;
  dir: boolean;
  left: Side | null;
  right: Side | null;
  state: DiffState;
}

export interface Comparison {
  left: Location;
  right: Location;
  options: CompareOptions;
  items: DiffItem[];
  summary: Record<"same" | "leftOnly" | "rightOnly" | "leftNewer" | "rightNewer" | "different" | "kindMismatch", number>;
}

export type SyncMode = "update" | "mirror" | "twoWay";

export type LiveDirection = "oneWay" | "both";
export type LiveState = "syncing" | "watching" | "failed";
/** What auto-sync is doing. */
export interface LiveStatus {
  from: Location;
  to: Location;
  direction: LiveDirection;
  state: LiveState;
  /** False for sides checked every few seconds (servers, network and WSL folders). */
  fromWatched: boolean;
  toWatched: boolean;
  lastSyncMs: number | null;
  itemsSynced: number;
  syncs: number;
  error: string | null;
  /** Items changed on both sides, which two-way sync leaves alone. */
  conflicts: number;
}
export type SyncAction = "copyToRight" | "copyToLeft" | "deleteLeft" | "deleteRight" | "skip";
export type SyncReason =
  | "new"
  | "changed"
  | "deleted"
  | "extra"
  | "onlyOnTarget"
  | "targetChanged"
  | "conflict"
  | "changedAndDeleted"
  | "kindMismatch"
  | "caseConflict";

export interface Totals {
  files: number;
  bytes: number;
}

export interface SyncStep {
  rel: string;
  dir: boolean;
  action: SyncAction;
  reason: SyncReason;
  conflict: boolean;
  left: Totals | null;
  right: Totals | null;
}

export interface SyncPreview {
  id: string;
  mode: SyncMode;
  comparison: Comparison;
  steps: SyncStep[];
  hasHistory: boolean;
}

export interface SyncFavorite {
  id: string;
  name: string;
  left: Location;
  right: Location;
  mode: SyncMode;
  options: CompareOptions;
}

// ---- Multi Rename ----

export type Scope = "name" | "extension" | "whole";
export type Position = "start" | "end";
export type CaseKind = "lower" | "upper" | "title" | "sentence";

export type RenameRule =
  | { type: "replace"; find: string; replace: string; regex: boolean; caseSensitive: boolean; scope: Scope }
  | { type: "case"; case: CaseKind; scope: Scope }
  | { type: "insert"; text: string; at: Position; scope: Scope }
  | { type: "number"; start: number; step: number; pad: number; at: Position; separator: string }
  | { type: "remove"; count: number; from: Position; offset: number; scope: Scope }
  | { type: "extension"; ext: string };

export interface RenameInput {
  name: string;
  dir: boolean;
  modifiedMs: number | null;
  parent: string;
}

export interface RenamePreview {
  name: string;
  newName: string;
  issue: string | null;
}

export interface RenamePreset {
  name: string;
  rules: RenameRule[];
  builtin: boolean;
}

// ---- tools and insights ----

export interface DiffTool {
  name: string;
  command: string;
  folders: boolean;
}

export interface DayStat {
  startMs: number;
  operations: number;
  failed: number;
  files: number;
  bytes: number;
}

export interface GroupStat {
  key: string;
  operations: number;
  failed: number;
  files: number;
  bytes: number;
}

export interface Insights {
  days: DayStat[];
  operations: number;
  completed: number;
  failed: number;
  cancelled: number;
  files: number;
  bytes: number;
  busyMs: number;
  throughput: number | null;
  byKind: GroupStat[];
  byPlace: GroupStat[];
  largest: ActivityRecord[];
  failures: ActivityRecord[];
}

/** An archive opened as a folder, from `open_archive`. */
export interface OpenedArchive {
  /** File system id of the archive's contents, e.g. "archive:…". */
  fsId: string;
  /** The archive's file name. */
  name: string;
  /** Where the archive file is. */
  source: Location;
}

/** Progress of `open_archive` `request`: downloading it from a server, or unpacking a compressed tar. */
export interface ArchiveProgress {
  request: number;
  phase: "download" | "unpack";
  done: number;
  total: number;
}

/** Whether a master password protects the saved server passwords. */
export interface VaultStatus {
  protected: boolean;
  /** Entered in this run of the app (always true when not protected). */
  unlocked: boolean;
}

/** Shortest master password the app accepts. */
export const MIN_MASTER_PASSWORD = 8;

export function errorKind(e: unknown): string | null {
  return e && typeof e === "object" && "kind" in e ? String((e as ErrorInfo).kind) : null;
}

/** Run `f`. When it fails because saved passwords are locked, ask `unlock`
 *  for the master password and, once unlocked, run it again. */
export async function withUnlock<T>(f: () => Promise<T>, unlock?: () => Promise<boolean>): Promise<T> {
  try {
    return await f();
  } catch (e) {
    if (errorKind(e) === "locked" && unlock && (await unlock())) return f();
    throw e;
  }
}

/** Errors from commands arrive as `{ kind, message }`. */
export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as ErrorInfo).message);
  return String(e);
}

export const api = {
  fileSystems: () => invoke<FileSystemInfo[]>("file_systems"),
  homeLocation: () => invoke<Location>("home_location"),
  listDir: (location: Location) => invoke<Entry[]>("list_dir", { location }),
  parentLocation: (location: Location) => invoke<Location | null>("parent_location", { location }),
  enqueue: (operation: Operation, options?: TransferOptions) =>
    invoke<string>("enqueue_operation", { operation, options: options ?? null }),
  cancel: (id: string) => invoke<boolean>("cancel_operation", { id }),
  pauseOperation: (id: string) => invoke<boolean>("pause_operation", { id }),
  resumeOperation: (id: string) => invoke<boolean>("resume_operation", { id }),
  setQueuePaused: (paused: boolean) => invoke<void>("set_queue_paused", { paused }),
  queuePaused: () => invoke<boolean>("queue_paused"),
  setBandwidthLimit: (bytesPerSec: number) => invoke<void>("set_bandwidth_limit", { bytesPerSec }),
  setOperationLimit: (id: string, bytesPerSec: number | null) =>
    invoke<boolean>("set_operation_limit", { id, bytesPerSec }),
  failedItems: (id: string) => invoke<FailedItem[]>("failed_items", { id }),
  retryFailed: (id: string, conflict?: ConflictPolicy) =>
    invoke<string>("retry_failed", { id, conflict: conflict ?? null }),
  saveFailureReport: (id: string, location: Location) =>
    invoke<void>("save_failure_report", { id, location }),
  operations: () => invoke<OperationInfo[]>("operations"),
  clearFinished: () => invoke<void>("clear_finished_operations"),
  activity: () => invoke<ActivityRecord[]>("activity"),
  clearActivity: () => invoke<void>("clear_activity"),
  volumes: () => invoke<Volume[]>("volumes"),
  availableSpace: (location: Location) => invoke<number | null>("available_space", { location }),
  favorites: () => invoke<Favorite[]>("favorites"),
  addFavorite: (favorite: Favorite) => invoke<Favorite[]>("add_favorite", { favorite }),
  removeFavorite: (location: Location) => invoke<Favorite[]>("remove_favorite", { location }),
  reorderFavorites: (from: number, to: number) => invoke<Favorite[]>("reorder_favorites", { from, to }),
  openPath: (location: Location) => invoke<void>("open_path", { location }),
  openTerminal: (location: Location) => invoke<void>("open_terminal", { location }),
  aboutInfo: () => invoke<AboutInfo>("about_info"),
  thirdPartyNotices: () => invoke<string>("third_party_notices"),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  latestRelease: () => invoke<ReleaseInfo>("latest_release"),
  /** Download and verify the installer of release `version`; returns its file name. */
  downloadUpgrade: (version: string) => invoke<string>("download_upgrade", { version }),
  /** Run the downloaded installer. */
  applyUpgrade: () => invoke<UpgradeOutcome>("apply_upgrade"),
  onUpgradeProgress: (cb: (p: { downloaded: number; total: number | null }) => void): Promise<UnlistenFn> =>
    listen<{ downloaded: number; total: number | null }>("upgrade-progress", (e) => cb(e.payload)),
  stat: (location: Location) => invoke<Entry>("stat", { location }),
  /** Size of a folder. `request` names the calculation for `cancelFolderSize`. */
  folderSize: (location: Location, request: number) => invoke<FolderSize>("folder_size", { location, request }),
  cancelFolderSize: (request: number) => invoke<void>("cancel_folder_size", { request }),
  /** Search below `location` for names matching `query` (and `criteria`, when
   *  given). `request` names the search for `cancelFindFiles`. */
  findFiles: (location: Location, query: string, request: number, criteria?: SearchCriteria) =>
    invoke<SearchResult>("find_files", criteria ? { location, query, criteria, request } : { location, query, request }),
  cancelFindFiles: (request: number) => invoke<void>("cancel_find_files", { request }),
  /** Hash `names` (items in `folder`) with `algorithm`. `request` names the run for `cancelChecksum`. */
  checksumCalculate: (folder: Location, names: string[], algorithm: ChecksumAlgorithm, request: number) =>
    invoke<ChecksumEntry[]>("checksum_calculate", { folder, names, algorithm, request }),
  /** Check the files listed in the checksum file `file`. */
  checksumVerify: (file: Location, algorithm: ChecksumAlgorithm, request: number) =>
    invoke<VerifyReport>("checksum_verify", { file, algorithm, request }),
  cancelChecksum: (request: number) => invoke<void>("cancel_checksum", { request }),
  /** Write `entries` as a checksum file named `fileName` in `folder`. Returns the new file. */
  checksumSave: (folder: Location, fileName: string, algorithm: ChecksumAlgorithm, entries: ChecksumEntry[], overwrite: boolean) =>
    invoke<Location>("checksum_save", { folder, fileName, algorithm, entries, overwrite }),
  readText: (location: Location, maxBytes: number) => invoke<TextFile>("read_text", { location, maxBytes }),
  writeText: (location: Location, text: string) => invoke<void>("write_text", { location, text }),
  connections: () => invoke<ConnectionView[]>("connections"),
  importConnections: (source: ImportSource, text: string) =>
    invoke<ImportReport>("import_connections", { source, text }),
  saveConnection: (connection: Connection, secret: string | null) =>
    invoke<ConnectionView>("save_connection", { connection, secret }),
  removeConnection: (id: string) => invoke<void>("remove_connection", { id }),
  reorderConnections: (ids: string[]) => invoke<void>("reorder_connections", { ids }),
  connect: (
    id: string,
    opts: {
      secret?: string | null;
      remember?: boolean;
      trust?: string | null;
      /** The host whose fingerprint `trust` confirms: the server, or a jump host. */
      trustHost?: string | null;
      /** The port of `trustHost`. */
      trustPort?: number | null;
    } = {},
  ) =>
    invoke<{ location: Location; name: string }>("connect", {
      id,
      secret: opts.secret ?? null,
      remember: opts.remember ?? false,
      trust: opts.trust ?? null,
      // Sent only when the trust prompt named a host, so existing calls keep their arguments.
      ...(opts.trustHost ? { trustHost: opts.trustHost, trustPort: opts.trustPort ?? null } : {}),
    }),
  disconnect: (id: string) => invoke<void>("disconnect", { id }),
  addConnectionFavorite: (id: string, favorite: RemoteFavorite) =>
    invoke<ConnectionView>("add_connection_favorite", { id, favorite }),
  removeConnectionFavorite: (id: string, path: string) =>
    invoke<ConnectionView>("remove_connection_favorite", { id, path }),
  sshConfigHosts: () => invoke<SshConfigHost[]>("ssh_config_hosts"),
  /** Open a file in its default app, or the preferred editor. Remote files upload on save. */
  openFile: (location: Location, editor = false) => invoke<EditSession | null>("open_file", { location, editor }),
  editSessions: () => invoke<EditSession[]>("edit_sessions"),
  stopEditSession: (id: string) => invoke<boolean>("stop_edit_session", { id }),
  uploadEditSession: (id: string) => invoke<EditSession>("upload_edit_session", { id }),
  /** A save held because the server copy changed: overwrite the server copy, or skip this save. */
  resolveEditConflict: (id: string, overwrite: boolean) =>
    invoke<EditSession>("resolve_edit_conflict", { id, overwrite }),
  previewPath: (location: Location) => invoke<string>("preview_path", { location }),
  secretsStatus: () => invoke<VaultStatus>("secrets_status"),
  /** Set a master password; saved passwords move from the system store into an encrypted vault. */
  protectSecrets: (password: string) => invoke<VaultStatus>("protect_secrets", { password }),
  unlockSecrets: (password: string) => invoke<VaultStatus>("unlock_secrets", { password }),
  lockSecrets: () => invoke<VaultStatus>("lock_secrets"),
  changeMasterPassword: (current: string, password: string) =>
    invoke<VaultStatus>("change_master_password", { current, password }),
  /** Stop using a master password; saved passwords go back to the system store. */
  unprotectSecrets: (password: string) => invoke<VaultStatus>("unprotect_secrets", { password }),
  /** Forgotten master password: delete the protected passwords (servers stay). */
  resetSecrets: () => invoke<VaultStatus>("reset_secrets"),
  settings: () => invoke<Settings>("settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  /** Change only the given settings; returns them all. */
  updateSettings: (patch: Partial<Settings>) => invoke<Settings>("update_settings", { patch }),
  /** Settings… chosen in the macOS app menu. */
  onOpenSettings: (cb: () => void): Promise<UnlistenFn> => listen("open-settings", () => cb()),
  /** The last session as it was saved; check it with `parseSession` before use. */
  session: () => invoke<unknown>("session"),
  saveSession: (session: object) => invoke<void>("save_session", { session }),
  syncPlan: (left: Location, right: Location, mode: SyncMode, options: CompareOptions) =>
    invoke<SyncPreview>("sync_plan", { left, right, mode, options }),
  cancelCompare: () => invoke<void>("cancel_compare"),
  runSync: (plan: string, overrides: Record<string, SyncAction>) => invoke<string>("run_sync", { plan, overrides }),
  forgetSyncHistory: (left: Location, right: Location) => invoke<void>("forget_sync_history", { left, right }),
  syncFavorites: () => invoke<SyncFavorite[]>("sync_favorites"),
  saveSyncFavorite: (favorite: SyncFavorite) => invoke<SyncFavorite>("save_sync_favorite", { favorite }),
  removeSyncFavorite: (id: string) => invoke<void>("remove_sync_favorite", { id }),
  /** Matches of a running `findFiles` search, as they are found. */
  onFindProgress: (cb: (p: FindProgress) => void): Promise<UnlistenFn> =>
    listen<FindProgress>("find-files-progress", (e) => cb(e.payload)),
  /** Progress of a running checksum calculation or verification. */
  onChecksumProgress: (cb: (p: ChecksumProgress) => void): Promise<UnlistenFn> =>
    listen<ChecksumProgress>("checksum-progress", (e) => cb(e.payload)),
  onCompareProgress: (cb: (p: { folders: number; current: string }) => void): Promise<UnlistenFn> =>
    listen<{ folders: number; current: string }>("compare-progress", (e) => cb(e.payload)),
  renamePreview: (rules: RenameRule[], inputs: RenameInput[], others: string[]) =>
    invoke<RenamePreview[]>("rename_preview", { rules, inputs, others }),
  renamePresets: () => invoke<RenamePreset[]>("rename_presets"),
  saveRenamePreset: (preset: RenamePreset) => invoke<RenamePreset[]>("save_rename_preset", { preset }),
  removeRenamePreset: (name: string) => invoke<RenamePreset[]>("remove_rename_preset", { name }),
  diffTools: () => invoke<DiffTool[]>("diff_tools"),
  compareFiles: (left: Location, right: Location) => invoke<void>("compare_files", { left, right }),
  activityInsights: (days: number) =>
    invoke<Insights>("activity_insights", { days, utcOffsetMinutes: -new Date().getTimezoneOffset() }),
  liveSyncStart: (from: Location, to: Location, direction: LiveDirection) =>
    invoke<LiveStatus>("live_sync_start", { from, to, direction }),
  liveSyncStop: () => invoke<void>("live_sync_stop"),
  liveSyncStatus: () => invoke<LiveStatus | null>("live_sync_status"),
  /** Auto-sync updates; null once it stops. */
  onLiveSyncUpdated: (cb: (s: LiveStatus | null) => void): Promise<UnlistenFn> =>
    listen<LiveStatus | null>("live-sync-updated", (e) => cb(e.payload)),
  onEditSessionUpdated: (cb: (s: EditSession) => void): Promise<UnlistenFn> =>
    listen<EditSession>("edit-session-updated", (e) => cb(e.payload)),
  /** Open an archive as a read-only folder. `request` names it for `cancelOpenArchive`. */
  openArchive: (location: Location, request: number) => invoke<OpenedArchive>("open_archive", { location, request }),
  cancelOpenArchive: (request: number) => invoke<void>("cancel_open_archive", { request }),
  /** Close an archive the panes no longer show (once no operation uses it). */
  closeArchive: (fsId: string) => invoke<void>("close_archive", { fsId }),
  onArchiveProgress: (cb: (p: ArchiveProgress) => void): Promise<UnlistenFn> =>
    listen<ArchiveProgress>("archive-progress", (e) => cb(e.payload)),
  onOperationUpdated: (cb: (info: OperationInfo) => void): Promise<UnlistenFn> =>
    listen<OperationInfo>("operation-updated", (e) => cb(e.payload)),
};
