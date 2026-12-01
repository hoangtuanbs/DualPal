<script lang="ts">
  import { onMount, tick } from "svelte";
  import {
    api,
    errorKind,
    errorMessage,
    MIN_MASTER_PASSWORD,
    type VaultStatus,
    type ActivityRecord,
    type Connection,
    type ConnectionView,
    type EditSession,
    type ConflictPolicy,
    type Favorite,
    type Volume,
    type Location,
    type Operation,
    type OperationInfo,
    type DiffTool,
    type LiveStatus,
    type Entry,
    type SyncFavorite,
  } from "./lib/api";
  import Dialog from "./lib/Dialog.svelte";
  import OperationsPanel from "./lib/OperationsPanel.svelte";
  import type { TransferDefaults } from "./lib/transfers";
  import Pane from "./lib/Pane.svelte";
  import Inspector from "./lib/Inspector.svelte";
  import ContextMenu, { type MenuItem } from "./lib/ContextMenu.svelte";
  import { drag, fromKeyboard, type DropTarget } from "./lib/drag.svelte";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { copyText } from "./lib/about";
  import Sidebar from "./lib/Sidebar.svelte";
  import ConnectionDialog from "./lib/ConnectionDialog.svelte";
  import ImportDialog from "./lib/ImportDialog.svelte";
  import EditSessions from "./lib/EditSessions.svelte";
  import { fsNames } from "./lib/fs-names.svelte";
  import { patternMatcher } from "./lib/fileTypes";
  import { PaneGroup, PaneState } from "./lib/pane-state.svelte";
  import { cancelOpening, closeArchive, isArchiveFs, isArchiveName, isSingleCompressed, openArchive, opening, setShownLocations } from "./lib/archives.svelte";
  import CompareView from "./lib/CompareView.svelte";
  import MultiRename from "./lib/MultiRename.svelte";
  import CommandPalette, { type Command } from "./lib/CommandPalette.svelte";
  import FindDialog from "./lib/FindDialog.svelte";
  import { FindSession } from "./lib/find-session.svelte";
  import ChecksumDialog from "./lib/ChecksumDialog.svelte";
  import VerifyDialog from "./lib/VerifyDialog.svelte";
  import { checksumAlgorithmOf } from "./lib/checksum";
  import Insights from "./lib/Insights.svelte";
  import Icon from "./lib/Icon.svelte";
  import AboutDialog from "./lib/AboutDialog.svelte";
  import PropertiesDialog from "./lib/PropertiesDialog.svelte";
  import LinkDialog from "./lib/LinkDialog.svelte";
  import { emailSupport, openProjectPage } from "./lib/about";
  import UpdateBar from "./lib/UpdateBar.svelte";
  import Viewer from "./lib/viewer/Viewer.svelte";
  import DiffView from "./lib/diff/DiffView.svelte";
  import { updates } from "./lib/updates.svelte";
  import { UPDATE_CHECK_DELAY_MS, UPDATE_RECHECK_POLL_MS, activeOperationCount } from "./lib/updates";
  import { SPLIT_DEFAULT, clampSplit, loadSplit, saveSplit, splitAt, splitForKey } from "./lib/split";
  import SettingsDialog, { type KeyCommand, type SettingsSection } from "./lib/SettingsDialog.svelte";
  import { prefs } from "./lib/prefs.svelte";
  import { FIELD_COMMANDS, formatKeys, lookup, worksInFields } from "./lib/keymap";
  import { historyKey } from "./lib/history-keys";
  import { captureSession, parseSession, restoreSide, sessionSaver } from "./lib/session";

  const groups = [new PaneGroup(new PaneState()), new PaneGroup(new PaneState())];
  let activeIndex = $state(0);
  const active = $derived(groups[activeIndex].current);
  const other = $derived(groups[1 - activeIndex].current);
  /** Every open tab, for refreshing after operations. */
  const allPanes = () => groups.flatMap((g) => g.tabs);
  // Archives no tab shows are closed.
  setShownLocations(() => allPanes().map((p) => p.location));

  let showInspector = $state(true);
  /** The left pane's share of the width; the divider between the panes moves it. */
  let split = $state(loadSplit());
  let panesEl = $state<HTMLElement>();
  let splitterEl = $state<HTMLElement>();
  let panesWidth = $state(0);
  /** The split as drawn: the saved one, kept within the minimum pane width as the window or Info panel changes. */
  const shownSplit = $derived(clampSplit(split, panesWidth));
  let resizing = $state(false);

  function splitDown(e: PointerEvent) {
    if (e.button !== 0 || !panesEl) return;
    e.preventDefault();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    resizing = true;
  }
  function splitMove(e: PointerEvent) {
    if (!resizing || !panesEl) return;
    const box = panesEl.getBoundingClientRect();
    split = splitAt(e.clientX, box.left, box.width);
  }
  function splitUp(e: PointerEvent) {
    if (!resizing) return;
    resizing = false;
    (e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId);
    saveSplit(split);
  }
  function splitKey(e: KeyboardEvent) {
    // Tab and Esc hand the keyboard back to the panes. Tab switches panes
    // everywhere else, so without this focus would stay on the divider.
    if (e.key === "Tab" || e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      splitterEl?.blur();
      return;
    }
    const next = splitForKey(shownSplit, e.key, e.shiftKey, panesWidth);
    if (next === null) return;
    // The divider's own keys: the panes' arrow-key handling must not see them.
    e.preventDefault();
    e.stopPropagation();
    split = next;
    saveSplit(split);
  }
  function splitReset() {
    split = SPLIT_DEFAULT;
    saveSplit(split);
  }
  /** The open right-click menu. */
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let volumes = $state<Volume[]>([]);
  let favorites = $state<Favorite[]>([]);
  let connections = $state<ConnectionView[]>([]);
  let editSessions = $state<EditSession[]>([]);
  /** Sessions whose last save was skipped after a conflict: back to watching, but still unsent. */
  const skippedSaves = new Set<string>();
  /** The connection being added (null) or edited; undefined when closed. */
  let editing = $state<Connection | null | undefined>(undefined);
  /** The "Import servers" dialog, opened from the server form. */
  let importing = $state(false);

  let operations = $state<OperationInfo[]>([]);
  /** Queue controls shown in the Operations panel. */
  let queuePaused = $state(false);
  let bandwidthLimit = $state(0);
  let transferDefaults = $state<TransferDefaults>({ verify: false, keepGoing: false });
  // An update waits for queued and running file operations, for saves
  // of files edited on a server that are still uploading, and for the
  // compare view's unsaved changes or running save.
  updates.setBusyCheck(
    () =>
      activeOperationCount(operations) +
      editSessions.filter((s) => s.status === "uploading").length +
      (diffing && diffPending ? 1 : 0),
  );
  let activity = $state<ActivityRecord[]>([]);
  /** The request behind each operation id, so a failed one can be retried. */
  const requests = new Map<string, Operation>();
  let notice = $state<string | null>(null);

  type DialogSpec = {
    title: string;
    message?: string;
    input?: string | null;
    confirmLabel?: string;
    danger?: boolean;
    password?: boolean;
    checkbox?: string | null;
    allowEmpty?: boolean;
    onconfirm: (value: string, checked: boolean) => void;
    oncancel?: () => void;
  };
  let dialog = $state<DialogSpec | null>(null);
  /** The item whose Properties dialog is open, and the pane's file system. */
  let propertiesOf = $state<{ entry: Entry; fs: string; readOnly: boolean } | null>(null);
  /** The New Symbolic Link dialog, for a link in this folder. */
  let linkIn = $state<{ folder: Location; target: string } | null>(null);
  /** A master password prompt. Shown above every other window, including the
   *  server form, which may be waiting on it. */
  let passwordPrompt = $state<DialogSpec | null>(null);
  /** Counts prompts, so a follow-up prompt starts with an empty field. */
  let promptSerial = $state(0);
  let vault = $state<VaultStatus>({ protected: false, unlocked: true });

  let syncs = $state<SyncFavorite[]>([]);
  /** The folder pair in the Compare & Sync window, when it is open. */
  let comparing = $state<{ left: Location; right: Location; favorite: SyncFavorite | null } | null>(null);
  let renaming = $state<{ items: Entry[]; folder: Location; others: string[] } | null>(null);
  let showPalette = $state(false);
  let showFind = $state(false);
  /** The Find dialog's search. It keeps running when the dialog closes, and
   *  panes showing its results receive new matches as they are found. */
  const findSession = new FindSession();
  findSession.onhits = (id, hits) => allPanes().forEach((p) => p.addResults(id, hits));
  /** The Checksums dialog: hash the items of a folder, or verify a checksum file. */
  let checksumJob = $state<{ kind: "calculate"; folder: Location; names: string[] } | { kind: "verify"; file: Location } | null>(null);
  let showInsights = $state(false);
  /** The file open in the viewer (F3). */
  let viewing = $state<{ location: Location; entry: Entry } | null>(null);
  /** The two files in the built-in compare view. */
  let diffing = $state<{ left: Location; right: Location } | null>(null);
  /** The compare view has unsaved changes or a copy or save running. */
  let diffPending = $state(false);
  /** Saves made in the compare view; Compare & Sync plans again on each. */
  let diffSaves = $state(0);
  /** Compare Files opens the external compare app instead (a setting). */
  let externalCompare = $state(false);
  let aboutPage = $state<"about" | "donate" | null>(null);
  /** The Settings screen, open at this section. */
  let settingsPage = $state<SettingsSection | null>(null);
  /** Synchronized browsing: entering or leaving a folder in one pane does the same in the other. */
  let linked = $state(false);
  let diffTools = $state<DiffTool[]>([]);
  /** Auto-sync, while it runs. The panes are frozen meanwhile. */
  let live = $state<LiveStatus | null>(null);
  let liveKind = $state<LiveKind | null>(null);
  const frozen = $derived(live !== null);
  const isMac = navigator.userAgent.includes("Mac");
  const MOD = isMac ? "⌘" : "Ctrl+";

  onMount(() => {
    let unlisten: (() => void) | undefined;
    let unlistenEdits: (() => void) | undefined;
    let unlistenLive: (() => void) | undefined;
    let unlistenSettings: (() => void) | undefined;
    // PREP-06: a deterministic "app ready" signal for E2E tests, after both
    // panes finish their first listing.
    let resolveReady: (() => void) | undefined;
    if (import.meta.env.MODE === "test" || (typeof localStorage !== "undefined" && localStorage.getItem("dualpalTest") === "1")) {
      window.__DUALPAL_TEST__ = { ready: new Promise<void>((r) => (resolveReady = r)) };
    }
    (async () => {
      unlisten = await api.onOperationUpdated(onOperationUpdated);
      unlistenLive = await api.onLiveSyncUpdated(onLiveSyncUpdated);
      unlistenEdits = await api.onEditSessionUpdated(onEditSessionUpdated);
      unlistenSettings = await api.onOpenSettings(() => openSettings());
      await prefs.load().catch((e) => console.warn("Could not read the settings:", errorMessage(e)));
      shownHidden = prefs.settings.showHidden ?? false;
      for (const g of groups) g.current.showHidden = shownHidden;
      await loadConnections();
      editSessions = await api.editSessions();
      const home = await api.homeLocation();
      // Auto-sync left running when the window reloaded: show its folders,
      // the source on the left, before the panes are locked.
      const running = await api.liveSyncStatus();
      // The last session's tabs and layout; none, or an unreadable one, starts fresh.
      const saved = parseSession(await api.session().catch(() => null));
      if (saved) {
        if (saved.split !== null) split = saved.split;
        if (saved.showInspector !== null) showInspector = saved.showInspector;
        activeIndex = saved.activeSide;
      }
      await Promise.all(
        groups.map(async (g, i) => {
          // A running auto-sync, or a start folder chosen in Settings, wins
          // over the last session, which is the default.
          const start = running ? (i === 0 ? running.from : running.to) : startFolder(i, home);
          if (start) {
            await g.current.open(start);
            if (!g.current.location) await g.current.open(home);
          } else {
            await restoreSide(g, saved?.sides[i], home);
          }
        }),
      );
      sessionReady = true;
      operations = await api.operations();
      loadQueueControls().catch(() => {});
      activity = await api.activity();
      favorites = await api.favorites();
      volumes = await api.volumes();
      syncs = await api.syncFavorites();
      diffTools = await api.diffTools();
      externalCompare = !!(await api.settings()).externalCompare;
      if (running) onLiveSyncUpdated(await api.liveSyncStatus());
      started = true;
    })().catch((e) => (notice = errorMessage(e))).finally(() => resolveReady?.());
    PaneState.navigated = followNavigation;
    // Pick up mounted/unmounted drives and changing free space.
    const timer = setInterval(() => api.volumes().then((v) => (volumes = v)), 15000);
    // The automatic-check switch, so the palette names it correctly from the start.
    updates.loadPreferences().catch(() => {});
    // Look for a new release shortly after start, then hourly whether a daily
    // check is due, so a window left open still hears about one (not in E2E tests).
    const updateTimer = window.__DUALPAL_TEST__ ? undefined : setTimeout(() => updates.checkAutomatically(), UPDATE_CHECK_DELAY_MS);
    const updatePoll = window.__DUALPAL_TEST__ ? undefined : setInterval(() => updates.checkAutomatically(), UPDATE_RECHECK_POLL_MS);
    // Save what is pending when the window goes away.
    const flushSession = () => void sessionSaves.flush();
    window.addEventListener("pagehide", flushSession);
    window.addEventListener("beforeunload", flushSession);
    return () => {
      window.removeEventListener("pagehide", flushSession);
      window.removeEventListener("beforeunload", flushSession);
      sessionSaves.flush();
      unlisten?.();
      unlistenEdits?.();
      unlistenLive?.();
      unlistenSettings?.();
      clearInterval(timer);
      clearTimeout(updateTimer);
      clearInterval(updatePoll);
      PaneState.navigated = null;
    };
  });

  // ---- settings -------------------------------------------------------------

  /** The panes have opened their first folders. */
  let started = false;
  /** The "show hidden files" setting the panes were last given. */
  let shownHidden = false;

  /** Open the Settings screen (also from the macOS app menu), unless another
   *  window is in the way. */
  function openSettings(section: SettingsSection = "appearance") {
    if (frozen || dialog || propertiesOf || linkIn || passwordPrompt || editing !== undefined || importing || comparing || renaming || checksumJob || viewing || diffing) return;
    menu = null;
    showPalette = false;
    showFind = false;
    showInsights = false;
    aboutPage = null;
    settingsPage = section;
  }

  /** What pane `i` opens at start when Settings chose home or a folder;
   *  null for the default, where it goes back to the last session. A
   *  missing folder falls back to home later. */
  function startFolder(i: number, home: Location): Location | null {
    const choice = prefs.settings.paneStart?.[i];
    if (choice?.mode === "home") return home;
    if (choice?.mode === "folder" && choice.folder) return { fs: "local", path: choice.folder };
    return null;
  }

  // "Show hidden files" changed in Settings: every pane follows at once.
  $effect(() => {
    const hidden = prefs.settings.showHidden ?? false;
    if (!started || hidden === shownHidden) return;
    shownHidden = hidden;
    for (const p of allPanes()) p.showHidden = hidden;
  });

  // ---- last session ---------------------------------------------------------------

  /** Set once the last session is back, so the empty start never overwrites it. */
  let sessionReady = $state(false);
  const sessionSaves = sessionSaver((s) => api.saveSession(s));
  // Save the tabs, their folders and view settings, and the layout as they change.
  $effect(() => {
    if (!sessionReady) return;
    sessionSaves.schedule(captureSession(groups, { split, showInspector, activeSide: activeIndex }));
  });

  function onOperationUpdated(info: OperationInfo) {
    const i = operations.findIndex((o) => o.id === info.id);
    if (i >= 0) operations[i] = info;
    else operations.push(info);
    if (info.status === "completed" || info.status === "failed" || info.status === "cancelled") {
      allPanes().forEach((p) => p.refresh());
      api.activity().then((a) => (activity = a));
    }
  }

  // ---- auto-sync ------------------------------------------------------------------

  type LiveKind = "right" | "left" | "both";

  /** The folders auto-sync copies from and to: → copies the left pane to
   *  the right, ← the right pane to the left. */
  function liveSides(kind: LiveKind): { from: Location; to: Location } | null {
    const l = groups[0].current.location;
    const r = groups[1].current.location;
    if (!l || !r) return null;
    return kind === "left" ? { from: r, to: l } : { from: l, to: r };
  }

  async function toggleLive(kind: LiveKind) {
    if (liveKind === kind) {
      await api.liveSyncStop().catch((e) => (notice = errorMessage(e)));
      return;
    }
    const sides = liveSides(kind);
    if (!sides) return;
    const { from, to } = sides;
    const arrow = kind === "both" ? "⇄" : kind === "left" ? "←" : "→";
    const [l, r] = kind === "left" ? [to, from] : [from, to];
    const full = (loc: Location) => (loc.fs === "local" ? loc.path : `${loc.path} on ${nameOf(loc.fs)}`);
    dialog = {
      title: `Start auto-sync ${arrow}?`,
      message:
        `${placeName(l)} ${arrow} ${placeName(r)}\n\n` +
        (kind === "both"
          ? `Changes in ${full(l)} and ${full(r)} are copied to the other folder, and files deleted in one are deleted in the other. `
          : `New and changed files in ${full(from)} are copied to ${full(to)}, replacing older versions there. Nothing is deleted. `) +
        "The panes stay locked until you stop it.",
      confirmLabel: "Start",
      danger: kind === "both",
      onconfirm: () => startLive(kind, from, to),
    };
  }

  async function startLive(kind: LiveKind, from: Location, to: Location) {
    const sides = { from, to };
    try {
      notice = null;
      const status = await api.liveSyncStart(sides.from, sides.to, kind === "both" ? "both" : "oneWay");
      liveKind = kind;
      onLiveSyncUpdated(status);
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  let lastSyncs = 0;
  function onLiveSyncUpdated(s: LiveStatus | null) {
    live = s;
    if (!s) {
      liveKind = null;
      lastSyncs = 0;
      return;
    }
    if (!liveKind) {
      const l = groups[0].current.location;
      liveKind = s.direction === "both" ? "both" : l && sameLoc(l, s.to) ? "left" : "right";
    }
    // Show what a sync changed.
    if (s.syncs !== lastSyncs) {
      lastSyncs = s.syncs;
      allPanes().forEach((p) => p.refresh());
    }
  }

  const sameLoc = (a: Location, b: Location) => a.fs === b.fs && a.path === b.path;

  /** A folder's name for the auto-sync bar, with its server's name. */
  function placeName(loc: Location) {
    const name = loc.path.split(/[\\/]/).filter(Boolean).pop() ?? loc.path;
    return loc.fs === "local" ? name || loc.path : `${name || "/"} on ${nameOf(loc.fs)}`;
  }

  /** The synced folders as they sit in the panes, and the arrow between them. */
  const liveLeft = $derived(live ? (liveKind === "left" ? live.to : live.from) : null);
  const liveRight = $derived(live ? (liveKind === "left" ? live.from : live.to) : null);
  const liveArrow = $derived(liveKind === "both" ? "⇄" : liveKind === "left" ? "←" : "→");

  const liveText = $derived.by(() => {
    if (!live) return "";
    if (live.state === "syncing") return "Syncing…";
    if (live.state === "failed") return `Failed: ${live.error ?? "unknown error"}. Trying again shortly.`;
    const time = live.lastSyncMs ? new Date(live.lastSyncMs).toLocaleTimeString() : "";
    const how =
      live.fromWatched && live.toWatched ? "watching for changes" : "watching here, checking the server every 10 s";
    const parts = [`Up to date at ${time}`, how];
    if (live.itemsSynced) parts.push(`${live.itemsSynced} ${live.itemsSynced === 1 ? "item" : "items"} synced`);
    if (live.conflicts) parts.push(`${live.conflicts} changed on both sides, left alone`);
    return parts.join(" · ");
  });

  function onEditSessionUpdated(s: EditSession) {
    const i = editSessions.findIndex((x) => x.id === s.id);
    if (s.status === "stopped" || s.status === "uploaded") skippedSaves.delete(s.id);
    if (s.status === "stopped") {
      if (i >= 0) editSessions.splice(i, 1);
      return;
    }
    if (i >= 0) editSessions[i] = s;
    else editSessions.push(s);
    if (s.status === "uploaded") allPanes().forEach((p) => p.location?.fs === s.remote.fs && p.refresh());
  }

  // ---- servers --------------------------------------------------------------

  /** Servers with a connection attempt in flight, shown as "Connecting…". */
  let connecting = $state<Record<string, boolean>>({});
  /** The connection attempt under way for each server, resolving to its start folder. */
  const inFlight = new Map<string, Promise<Location | null>>();

  async function loadConnections() {
    vault = await api.secretsStatus();
    connections = await api.connections();
    for (const c of connections) fsNames[c.fsId] = c.name;
  }

  /** Connect (asking for a password or a host key confirmation when needed)
   *  and open `path`, or the server's start folder, in the active pane. */
  function connectTo(
    c: ConnectionView,
    path?: string,
    opts: { secret?: string; remember?: boolean; trust?: string } = {},
    // The pane that was active when the user asked, kept through the prompts.
    pane: PaneState = active,
  ) {
    return connectThen(c, (loc) => pane.open(path ? { fs: loc.fs, path } : loc), opts);
  }

  /** Connect, asking for what is needed, then run `after` with the start folder. */
  async function connectThen(
    c: ConnectionView,
    after: (start: Location) => Promise<void> | void,
    opts: { secret?: string; remember?: boolean; trust?: string } = {},
  ) {
    // Already connecting: a second handshake would stack up password prompts,
    // so wait for the one under way and then run this request's own step.
    const waiting = inFlight.get(c.id);
    if (waiting) {
      const start = await waiting;
      if (start) await Promise.resolve(after(start)).catch((e) => (notice = errorMessage(e)));
      return;
    }
    notice = null;
    connecting[c.id] = true;
    let settle: (start: Location | null) => void = () => {};
    inFlight.set(c.id, new Promise((resolve) => (settle = resolve)));
    try {
      const r = await api.connect(c.id, opts);
      fsNames[c.fsId] = c.name;
      await loadConnections();
      settle(r.location);
      await after(r.location);
    } catch (e) {
      const kind = errorKind(e);
      const fp = (e as { fingerprint?: string }).fingerprint;
      if (kind === "locked") {
        // Not awaited: this attempt ends here and a new one starts once unlocked.
        unlockSecrets().then((ok) => {
          if (ok) connectThen(c, after, opts);
        });
      } else if (kind === "unknownHost" && fp) {
        dialog = {
          title: `Trust ${c.name}?`,
          message:
            c.endpoint.type === "ftp"
              ? `This server's certificate is not signed by an authority your computer trusts, which is normal for routers and NAS boxes. Check that its fingerprint is\n\n${fp}\n\nbefore you continue. Dual Pal will remember it for this server.`
              : `Dual Pal has not connected to this server before. Check that its key fingerprint is ${fp} before you continue. It will be added to ~/.ssh/known_hosts.`,
          confirmLabel: "Trust and connect",
          onconfirm: () => connectThen(c, after, { ...opts, trust: fp }),
        };
      } else if (kind === "hostKeyChanged" && fp) {
        // Never accepted silently: the user sees both fingerprints and must
        // choose to replace the recorded one. Cancel leaves it as it was.
        const prev = (e as { previousFingerprint?: string }).previousFingerprint;
        const what = c.endpoint.type === "ftp" ? "certificate" : "host key";
        const where = c.endpoint.type === "ftp" ? "Dual Pal" : "~/.ssh/known_hosts";
        dialog = {
          title: `${c.name}'s ${what} has changed`,
          message:
            `The server now presents a different ${what} than the one recorded for it. ` +
            `This happens when the server was reinstalled or its keys were regenerated, but it can also mean someone is intercepting the connection.\n\n` +
            (prev ? `Recorded:  ${prev}\n` : "") +
            `Now:  ${fp}\n\n` +
            `Only continue if you know why it changed, or have checked the new fingerprint with the server's owner. The recorded ${what} in ${where} will be replaced.`,
          confirmLabel: "Replace key and connect",
          danger: true,
          onconfirm: () => connectThen(c, after, { ...opts, trust: fp }),
        };
      } else if (kind === "authFailed" && c.endpoint.type === "sftp" && c.endpoint.auth.method !== "agent") {
        const what = c.endpoint.auth.method === "keyFile" ? "key passphrase" : "password";
        dialog = {
          title: `Sign in to ${c.name}`,
          message: `${opts.secret ? `That ${what} did not work. ` : ""}Enter the ${what} for ${c.endpoint.user}@${c.endpoint.host}.`,
          input: "",
          password: true,
          checkbox: rememberLabel(),
          confirmLabel: "Connect",
          onconfirm: (secret, remember) => connectThen(c, after, { ...opts, secret, remember }),
        };
      } else if (kind === "authFailed" && (c.endpoint.type === "ftp" || c.endpoint.type === "webDav") && !c.endpoint.user.trim()) {
        // No user name: a password alone cannot sign in, so ask for both.
        dialog = {
          title: `Sign in to ${c.name}`,
          message:
            c.endpoint.type === "ftp"
              ? "This server does not allow anonymous sign-in. Add your user name and password to the server."
              : "This server needs a user name and password. Add them to the server.",
          confirmLabel: "Edit Server",
          onconfirm: () => (editing = c),
        };
      } else if (kind === "authFailed" && (c.endpoint.type === "ftp" || c.endpoint.type === "webDav")) {
        const who = c.endpoint.type === "ftp" ? `${c.endpoint.user}@${c.endpoint.host}` : `${c.endpoint.user} at ${c.endpoint.url}`;
        dialog = {
          title: `Sign in to ${c.name}`,
          message: `${opts.secret ? "That password did not work. " : ""}Enter the password for ${who}.`,
          input: "",
          password: true,
          checkbox: rememberLabel(),
          confirmLabel: "Connect",
          onconfirm: (secret, remember) => connectThen(c, after, { ...opts, secret, remember }),
        };
      } else if (kind === "authFailed" && c.endpoint.type === "s3") {
        notice = errorMessage(e);
        editing = c;
      } else {
        notice = errorMessage(e);
      }
    } finally {
      delete connecting[c.id];
      inFlight.delete(c.id);
      // Requests that waited on a failed attempt do nothing; this one shows the error.
      settle(null);
    }
  }

  /** Label of the "remember this password" checkbox. */
  function rememberLabel() {
    if (vault.protected) return "Remember (encrypted with your master password)";
    return navigator.userAgent.includes("Windows") ? "Remember in Credential Manager" : "Remember in Keychain";
  }

  // ---- master password ----------------------------------------------------------

  /** Ask for a password; null when cancelled. */
  async function askPassword(title: string, message: string, confirmLabel: string): Promise<string | null> {
    passwordPrompt = null;
    await tick();
    promptSerial++;
    return new Promise((resolve) => {
      passwordPrompt = { title, message, input: "", password: true, confirmLabel, onconfirm: (v) => resolve(v), oncancel: () => resolve(null) };
    });
  }

  /** Ask for the master password until it is right or the person cancels.
   *  Resolves true once saved passwords are unlocked. */
  async function unlockSecrets(): Promise<boolean> {
    let message = "Saved server passwords are protected by a master password. Enter it to use them until Dual Pal quits.";
    for (;;) {
      const pw = await askPassword("Unlock saved passwords", message, "Unlock");
      if (pw === null) return false;
      try {
        vault = await api.unlockSecrets(pw);
        return true;
      } catch (e) {
        if (errorKind(e) !== "authFailed") {
          notice = errorMessage(e);
          return false;
        }
        message = "That master password is not correct. Try again, or use “Reset Forgotten Master Password” from the command palette.";
      }
    }
  }

  /** Ask for a new master password twice; null when cancelled. */
  async function chooseMasterPassword(title: string, intro: string): Promise<string | null> {
    let message = intro;
    for (;;) {
      const pw = await askPassword(title, message, "Next");
      if (pw === null) return null;
      if (pw.length < MIN_MASTER_PASSWORD) {
        message = `Use at least ${MIN_MASTER_PASSWORD} characters. ${intro}`;
        continue;
      }
      const again = await askPassword("Confirm the master password", "Type the same master password again.", "Set Password");
      if (again === null) return null;
      if (again === pw) return pw;
      message = `The two passwords were not the same. ${intro}`;
    }
  }

  /** Ask for the current master password and run `f` with it, asking again while it is wrong. */
  async function withCurrentPassword(title: string, message: string, confirmLabel: string, f: (pw: string) => Promise<VaultStatus>) {
    let m = message;
    for (;;) {
      const pw = await askPassword(title, m, confirmLabel);
      if (pw === null) return false;
      try {
        vault = await f(pw);
        return true;
      } catch (e) {
        if (errorKind(e) !== "authFailed") {
          notice = errorMessage(e);
          return false;
        }
        m = `That master password is not correct. ${message}`;
      }
    }
  }

  async function protectSecrets() {
    const store = navigator.userAgent.includes("Windows") ? "Windows Credential Manager" : isMac ? "Keychain" : "system keyring";
    const pw = await chooseMasterPassword(
      "Set a master password",
      `Saved server passwords, key passphrases and S3 secret keys move out of the ${store} into a file encrypted with this password. Dual Pal asks for it the first time a server needs it after starting. It cannot be recovered: if you forget it, you will have to enter the server passwords again.`,
    );
    if (pw === null) return false;
    try {
      vault = await api.protectSecrets(pw);
      notice = "Saved passwords are now protected by your master password.";
      return true;
    } catch (e) {
      notice = errorMessage(e);
      return false;
    }
  }

  async function changeMasterPassword() {
    let current = "";
    const ok = await withCurrentPassword("Change master password", "Enter your current master password.", "Next", async (pw) => {
      // Only checks the password: unlocking with the right one changes nothing else.
      const s = await api.unlockSecrets(pw);
      current = pw;
      return s;
    });
    if (!ok) return;
    const pw = await chooseMasterPassword("New master password", "Choose the new master password.");
    if (pw === null) return;
    try {
      vault = await api.changeMasterPassword(current, pw);
      notice = "Master password changed.";
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  async function unprotectSecrets() {
    const store = navigator.userAgent.includes("Windows") ? "Windows Credential Manager" : isMac ? "Keychain" : "system keyring";
    const ok = await withCurrentPassword(
      "Stop using a master password",
      `Saved passwords move back into the ${store}. Enter your master password to continue.`,
      "Stop Using",
      (pw) => api.unprotectSecrets(pw),
    );
    if (ok) notice = `Saved passwords are back in the ${store}.`;
    return ok;
  }

  function lockSecrets() {
    api.lockSecrets().then((s) => {
      vault = s;
      notice = "Saved passwords are locked. Dual Pal asks for the master password the next time a server needs one.";
    });
  }

  async function resetSecrets() {
    await tick();
    dialog = {
      title: "Reset the master password?",
      message: "Every password saved under the master password is deleted. Your servers and their favorites stay; you will enter their passwords again when you connect. This cannot be undone.",
      confirmLabel: "Delete Saved Passwords",
      danger: true,
      onconfirm: async () => {
        try {
          vault = await api.resetSecrets();
          notice = "The master password is removed. Saved server passwords were deleted.";
        } catch (e) {
          notice = errorMessage(e);
        }
      },
    };
  }

  async function disconnect(c: ConnectionView) {
    await api.disconnect(c.id);
    // Panes showing the server go back home.
    const home = await api.homeLocation();
    for (const p of allPanes()) if (p.location?.fs === c.fsId) await p.open(home, { record: false });
    editSessions = editSessions.filter((s) => s.remote.fs !== c.fsId);
    await loadConnections();
  }

  function removeServer(c: ConnectionView) {
    dialog = {
      title: `Remove ${c.name}?`,
      message: "The server and its favorites are removed from Dual Pal, along with its saved password. Nothing on the server changes.",
      confirmLabel: "Remove",
      danger: true,
      onconfirm: async () => {
        await api.removeConnection(c.id).catch((e) => (notice = errorMessage(e)));
        await loadConnections();
      },
    };
  }

  async function serverSaved(saved: Connection, connect: boolean) {
    editing = undefined;
    await loadConnections();
    const c = connections.find((x) => x.id === saved.id);
    if (c && connect) {
      // Settings may have changed: reconnect with the new ones.
      if (c.connected) await api.disconnect(c.id);
      await connectTo(c);
    }
  }

  /** The saved connection behind a file system id, if it is remote. */
  const connectionOf = (fs: string | undefined) => connections.find((c) => c.fsId === fs);

  // ---- compare, sync and synchronized browsing ------------------------------------

  /** A display name for a file system id. */
  const nameOf = (fs: string) => fsNames[fs] ?? (fs === "local" ? (isMac ? "This Mac" : "This PC") : fs);

  /** Open Compare & Sync for the folders in the two panes. */
  function compareFolders() {
    const left = groups[0].current.location;
    const right = groups[1].current.location;
    if (!left || !right) return;
    if (left.fs === right.fs && left.path === right.path) {
      notice = "Both panes show the same folder. Open the other folder in one of them to compare.";
      return;
    }
    comparing = { left, right, favorite: null };
  }

  /** Open a sync favorite, connecting to its servers first. */
  function openSync(f: SyncFavorite) {
    for (const loc of [f.left, f.right]) {
      const c = connectionOf(loc.fs);
      if (loc.fs !== "local" && !c) {
        notice = `The server of “${f.name}” has been removed.`;
        return;
      }
      if (c && !c.connected) {
        connectThen(c, () => openSync(f));
        return;
      }
    }
    comparing = { left: f.left, right: f.right, favorite: f };
  }

  async function saveSync(f: SyncFavorite) {
    try {
      const saved = await api.saveSyncFavorite(f);
      syncs = await api.syncFavorites();
      return saved;
    } catch (e) {
      notice = errorMessage(e);
      return null;
    }
  }

  function removeSync(f: SyncFavorite) {
    dialog = {
      title: `Remove “${f.name}”?`,
      message: "The sync favorite is removed. No files change.",
      confirmLabel: "Remove",
      onconfirm: async () => {
        await api.removeSyncFavorite(f.id);
        syncs = await api.syncFavorites();
      },
    };
  }

  /** Compare two files in the built-in compare view (or the external compare
   *  app, if chosen): two marked files in the active pane, or the file under
   *  the cursor in each pane, or the file of the same name in the other pane. */
  async function compareFiles() {
    const loc = active.location;
    const oloc = other.location;
    if (!loc) return;
    const files = (es: Entry[]) => es.filter((e) => e.kind === "file");
    let pair: [Location, Location] | null = null;
    const marked = files(active.targets);
    if (active.selected.size === 2 && marked.length === 2) {
      pair = [
        { fs: loc.fs, path: marked[0].path },
        { fs: loc.fs, path: marked[1].path },
      ];
    } else if (active.current?.kind === "file" && oloc) {
      const twin = other.entries.find((e) => e.name === active.current!.name && e.kind === "file");
      const counterpart = twin ?? (other.current?.kind === "file" ? other.current : undefined);
      if (counterpart) pair = [{ fs: loc.fs, path: active.current.path }, { fs: oloc.fs, path: counterpart.path }];
    }
    if (!pair) {
      notice = "Mark two files, or put the cursor on a file in each pane, to compare them.";
      return;
    }
    // Keep the left pane's file on the left.
    if (activeIndex === 1 && active.selected.size !== 2) pair.reverse();
    await openCompare(pair[0], pair[1]).catch((e) => (notice = errorMessage(e)));
  }

  /** Show two files in the compare view, or the external app when chosen. */
  async function openCompare(left: Location, right: Location) {
    if (externalCompare) await api.compareFiles(left, right);
    else diffing = { left, right };
  }

  async function toggleExternalCompare() {
    const s = await api.settings();
    const next = !externalCompare;
    await api.saveSettings({ ...s, externalCompare: next || null }).then(
      () => (externalCompare = next),
      (e) => (notice = errorMessage(e)),
    );
  }

  async function chooseDiffTool() {
    const s = await api.settings();
    diffTools = await api.diffTools();
    const found = diffTools.map((t) => t.name).join(", ");
    dialog = {
      title: "Compare app",
      message: diffTools.length
        ? `Found on this computer: ${found}. The command uses {left} and {right} for the two files. Leave it empty to use ${diffTools[0].name}.`
        : "No compare app was found. Enter the command of one, using {left} and {right} for the two files, e.g. meld {left} {right}.",
      input: s.diffTool ?? diffTools[0]?.command ?? "",
      allowEmpty: true,
      confirmLabel: "Save",
      onconfirm: (cmd) => prefs.update({ diffTool: cmd || null }).catch((e) => (notice = errorMessage(e))),
    };
  }

  async function useDiffTool(t: DiffTool) {
    await prefs.update({ diffTool: t.command }).catch((e) => (notice = errorMessage(e)));
  }

  /** Path segments, for comparing folder paths on any system. */
  const segments = (p: string) => p.split(/[\/]/).filter(Boolean);
  let following = false;

  /** Synchronized browsing: repeat a step into or out of a folder in the other pane. */
  async function followNavigation(pane: PaneState, from: Location | null, to: Location) {
    if (!linked || following || !from || from.fs !== to.fs) return;
    const gi = groups.findIndex((g) => g.current === pane);
    if (gi < 0) return;
    const target = groups[1 - gi].current;
    const start = target.location;
    if (!start) return;
    const a = segments(from.path);
    const b = segments(to.path);
    const common = a.findIndex((s, i) => s !== b[i]);
    let next: Location | null = start;
    if (b.length > a.length && (common < 0 || common >= a.length)) {
      // Went into a subfolder: go into the same one.
      let path = start.path;
      for (const seg of b.slice(a.length)) path = join({ fs: start.fs, path }, seg);
      next = { fs: start.fs, path };
    } else if (a.length > b.length && b.every((s, i) => s === a[i])) {
      // Went up: go up as many levels.
      for (let i = 0; i < a.length - b.length && next; i++) next = await api.parentLocation(next);
    } else {
      return; // Jumped elsewhere: the other pane stays.
    }
    if (!next || next.path === start.path) return;
    try {
      const entry = await api.stat(next);
      if (entry.kind !== "dir") throw new Error();
    } catch {
      notice = `The other pane has no folder “${segments(next.path).pop() ?? next.path}”.`;
      return;
    }
    following = true;
    try {
      await target.open(next);
    } finally {
      following = false;
    }
  }

  function toggleLinked() {
    linked = !linked;
    notice = null;
  }

  /** Show the same folder in both panes. */
  function sameFolderInOther() {
    if (active.location) other.open(active.location);
  }

  function swapPanes() {
    const a = groups[0].current.location;
    const b = groups[1].current.location;
    if (!a || !b) return;
    following = true;
    Promise.all([groups[0].current.open(b), groups[1].current.open(a)]).finally(() => (following = false));
  }

  function multiRename() {
    const loc = active.location;
    const items = active.targets;
    if (!loc || !items.length) return;
    const names = new Set(items.map((e) => e.name));
    renaming = { items, folder: loc, others: active.entries.filter((e) => !names.has(e.name)).map((e) => e.name) };
  }

  // ---- command palette -----------------------------------------------------------

  const commands = $derived.by((): Command[] => {
    const c: Command[] = [
      { id: "copy", group: "File", title: "Copy to Other Pane", run: () => transfer("copy") },
      { id: "move", group: "File", title: "Move to Other Pane", run: () => transfer("move") },
      { id: "newFolder", group: "File", title: "New Folder", run: newFolder },
      { id: "newLink", group: "File", title: "New Symbolic Link", run: () => openLink() },
      { id: "rename", group: "File", title: "Rename", run: rename },
      { id: "multiRename", group: "File", title: "Multi Rename…", run: multiRename },
      { id: "view", group: "File", title: "View", run: viewFile },
      { id: "edit", group: "File", title: "Edit in Editor", run: editInEditor },
      { id: "terminal", group: "File", title: "Open Terminal Here", run: openTerminal },
      { id: "compress", group: "File", title: "Compress into ZIP", run: compress },
      { id: "find", group: "File", title: "Find files…", run: () => active.location && (showFind = true) },
      { id: "checksums", group: "File", title: "Calculate Checksums…", run: calculateChecksums },
      { id: "verifyChecksums", group: "File", title: "Verify Checksums", run: () => active.current && verifyChecksums(active.current) },
      { id: "trash", group: "File", title: "Move to Trash", run: trash },
      { id: "delete", group: "File", title: "Delete Permanently", run: remove },
      { id: "compareFolders", group: "Compare", title: "Compare & Sync Folders…", run: compareFolders },
      { id: "compareFiles", group: "Compare", title: "Compare Files", run: compareFiles },
      { id: "linked", group: "Compare", title: linked ? "Stop Synchronized Browsing" : "Synchronized Browsing", run: toggleLinked },
      { id: "settings", group: "Settings", title: "Settings…", run: () => openSettings() },
      { id: "keyboardSettings", group: "Settings", title: "Keyboard Shortcuts…", run: () => openSettings("keyboard") },
      { id: "chooseDiff", group: "Settings", title: "Choose Compare App…", run: chooseDiffTool },
      {
        id: "externalCompare",
        group: "Settings",
        title: externalCompare ? "Use the Built-in File Compare" : "Use External Compare App",
        run: toggleExternalCompare,
      },
      { id: "chooseEditor", group: "Settings", title: "Choose Editor…", run: chooseEditor },
      ...(vault.protected
        ? [
            vault.unlocked
              ? { id: "lockSecrets", group: "Settings", title: "Lock Saved Passwords", run: lockSecrets }
              : { id: "unlockSecrets", group: "Settings", title: "Unlock Saved Passwords…", run: () => void unlockSecrets() },
            { id: "changeMaster", group: "Settings", title: "Change Master Password…", run: changeMasterPassword },
            { id: "unprotectSecrets", group: "Settings", title: "Stop Using a Master Password…", run: unprotectSecrets },
            { id: "resetSecrets", group: "Settings", title: "Reset Forgotten Master Password…", run: resetSecrets },
          ]
        : [{ id: "protectSecrets", group: "Settings", title: "Protect Saved Passwords with a Master Password…", run: protectSecrets }]),
      { id: "selectAll", group: "Select", title: "Select All", run: () => active.visible.forEach((it) => active.selected.add(it.path)) },
      { id: "selectPattern", group: "Select", title: "Select by Name…", run: () => selectByPattern(true) },
      { id: "deselectPattern", group: "Select", title: "Deselect by Name…", run: () => selectByPattern(false) },
      { id: "deselect", group: "Select", title: "Deselect All", run: () => active.selected.clear() },
      { id: "list", group: "View", title: "List View", run: () => (active.view = "list") },
      { id: "icons", group: "View", title: "Icon View", run: () => (active.view = "icons") },
      { id: "groupByDate", group: "View", title: active.groupByDate ? "Stop Grouping by Date" : "Group by Date Modified", run: () => active.setGroupByDate(!active.groupByDate) },
      ...(active.groupByDate
        ? [
            { id: "collapseGroups", group: "View", title: "Collapse All Date Groups", run: () => active.toggleAllGroups(true) },
            { id: "expandGroups", group: "View", title: "Expand All Date Groups", run: () => active.toggleAllGroups(false) },
          ]
        : []),
      { id: "hidden", group: "View", title: active.showHidden ? "Hide Hidden Files" : "Show Hidden Files", run: () => (active.showHidden = !active.showHidden) },
      { id: "info", group: "View", title: showInspector ? "Hide Info Panel" : "Show Info Panel", run: () => (showInspector = !showInspector) },
      { id: "filter", group: "View", title: "Filter Items by Name", run: () => active.openFilter() },
      { id: "refresh", group: "View", title: "Refresh", run: () => active.refresh() },
      { id: "folderSizes", group: "View", title: "Calculate Folder Sizes", run: () => active.calculateSizes() },
      { id: "newTab", group: "View", title: "New Tab", run: () => groups[activeIndex].newTab() },
      { id: "closeTab", group: "View", title: "Close Tab", run: () => groups[activeIndex].closeTab() },
      { id: "nextTab", group: "View", title: "Next Tab", run: () => groups[activeIndex].cycle(1) },
      { id: "prevTab", group: "View", title: "Previous Tab", run: () => groups[activeIndex].cycle(-1) },
      { id: "switch", group: "View", title: "Switch to Other Pane", run: () => (activeIndex = 1 - activeIndex) },
      { id: "swap", group: "View", title: "Swap Panes", run: swapPanes },
      { id: "resizePanes", group: "View", title: "Resize Panes (← → to move, Tab when done)", run: () => splitterEl?.focus() },
      { id: "evenPanes", group: "View", title: "Make Panes Equal Width", run: splitReset },
      { id: "same", group: "View", title: "Same Folder in Other Pane", run: sameFolderInOther },
      { id: "favorite", group: "Go", title: isFavorite ? "Remove Folder from Favorites" : "Add Folder to Favorites", run: toggleFavorite },
      { id: "back", group: "Go", title: "Go Back", run: () => active.back() },
      { id: "forward", group: "Go", title: "Go Forward", run: () => active.forward() },
      { id: "up", group: "Go", title: "Enclosing Folder", run: () => active.up() },
      { id: "insights", group: "Activity", title: "Activity Insights…", run: () => (showInsights = true) },
      { id: "about", group: "Help", title: "About Dual Pal", run: () => (aboutPage = "about") },
      { id: "donate", group: "Help", title: "Donate…", run: () => (aboutPage = "donate") },
      { id: "email", group: "Help", title: "Email Us…", run: () => emailSupport().catch((e) => (notice = errorMessage(e))) },
      { id: "github", group: "Help", title: "Dual Pal on GitHub", run: () => openProjectPage().catch((e) => (notice = errorMessage(e))) },
      { id: "updates", group: "Help", title: "Check for Updates…", run: () => updates.checkNow().catch(() => {}) },
      {
        id: "autoUpdates",
        group: "Settings",
        title: updates.autoCheck ? "Stop Checking for Updates Automatically" : "Check for Updates Automatically",
        run: () => updates.setAutoCheck(!updates.autoCheck).catch((e) => (notice = errorMessage(e))),
      },
      { id: "clearOps", group: "Activity", title: "Clear Finished Operations", run: clearFinished },
      { id: "addServer", group: "Servers", title: "Add Server…", run: () => (editing = null) },
    ];
    for (const t of diffTools) c.push({ id: `diff:${t.name}`, group: "Settings", title: `Compare Files with ${t.name}`, run: () => useDiffTool(t) });
    for (const v of volumes) c.push({ id: `vol:${v.location.path}`, group: "Go", title: `Go to ${v.name}`, run: () => active.open(v.location) });
    for (const f of favorites) c.push({ id: `fav:${f.location.fs}:${f.location.path}`, group: "Go", title: `Go to ${f.name}`, run: () => active.open(f.location) });
    for (const s of connections) {
      c.push({ id: `conn:${s.id}`, group: "Servers", title: `Connect to ${s.name}`, run: () => connectTo(s) });
      for (const f of s.favorites) c.push({ id: `conn:${s.id}:${f.path}`, group: "Servers", title: `Go to ${f.name} on ${s.name}`, run: () => connectTo(s, f.path) });
      if (s.connected) c.push({ id: `disc:${s.id}`, group: "Servers", title: `Disconnect ${s.name}`, run: () => disconnect(s) });
    }
    for (const f of syncs) c.push({ id: `sync:${f.id}`, group: "Sync", title: `Sync ${f.name}`, run: () => openSync(f) });
    // The person's keys, or the defaults.
    for (const cmd of c) cmd.shortcut = formatKeys(prefs.bindings[cmd.id], isMac);
    return c;
  });

  /** Commands that can have a shortcut: the palette's own ones (not the
   *  servers, places and syncs it lists), and the palette itself. */
  const paletteCommand: Command = { id: "palette", group: "View", title: "Command Palette", run: () => (showPalette = true) };
  const keyCommands = $derived([...commands.filter((c) => !c.id.includes(":")), paletteCommand]);
  const keyCommandList = $derived<KeyCommand[]>(keyCommands.map(({ id, title, group }) => ({ id, title, group })));

  // ---- editing --------------------------------------------------------------

  function stopEditing(id: string) {
    const s = editSessions.find((x) => x.id === id);
    if (!s || (s.status !== "failed" && s.status !== "conflict" && !skippedSaves.has(id))) {
      api.stopEditSession(id);
      return;
    }
    dialog = {
      title: "Discard unsent changes?",
      message: `The last save of ${s.remote.path} has not reached the server. Stopping deletes the local copy with those changes.`,
      confirmLabel: "Discard",
      danger: true,
      onconfirm: () => api.stopEditSession(id),
    };
  }

  function resolveEditConflict(id: string, overwrite: boolean) {
    if (!overwrite) skippedSaves.add(id);
    api.resolveEditConflict(id, overwrite).catch((e) => (notice = errorMessage(e)));
  }

  /** Open the system terminal in the active pane's folder. */
  async function openTerminal() {
    const loc = active.location;
    if (!loc) return;
    if (loc.fs !== "local") {
      notice = "Terminal opens in local folders only. Open a folder on this computer first.";
      return;
    }
    await api.openTerminal(loc).catch((e) => (notice = errorMessage(e)));
  }

  /** Open the marked files, or the file under the cursor, in the preferred editor. */
  async function editInEditor() {
    await openFiles(true);
  }

  /** Open the file under the cursor in the viewer (F3). */
  function viewFile() {
    const loc = active.location;
    const entry = active.current;
    if (!loc || !entry || entry.kind !== "file") return;
    viewing = { location: { fs: loc.fs, path: entry.path }, entry };
  }

  /** Open the marked files (or the one under the cursor) in their apps, or
   *  in the preferred editor. */
  async function openFiles(editor: boolean) {
    const loc = active.location;
    const files = active.targets.filter((e) => e.kind === "file");
    if (!loc || !files.length) return;
    if (files.length > 20) {
      notice = `Open at most 20 files at once (${files.length} are marked).`;
      return;
    }
    for (const f of files) {
      try {
        await api.openFile({ fs: loc.fs, path: f.path }, editor);
      } catch (e) {
        notice = errorMessage(e);
      }
    }
  }

  async function chooseEditor() {
    const s = await api.settings();
    const mac = !navigator.userAgent.includes("Windows");
    dialog = {
      title: "Preferred editor",
      message: mac
        ? "App used by Edit, e.g. Visual Studio Code, BBEdit or /Applications/Sublime Text.app. Leave empty for each file's default app."
        : "Program used by Edit, e.g. C:\\Program Files\\Notepad++\\notepad++.exe or code. Leave empty for each file's default app.",
      input: s.editor ?? "",
      allowEmpty: true,
      confirmLabel: "Save",
      onconfirm: (editor) => prefs.update({ editor: editor || null }).catch((e) => (notice = errorMessage(e))),
    };
  }

  async function loadQueueControls() {
    const s = await api.settings();
    bandwidthLimit = s.bandwidthLimit ?? 0;
    transferDefaults = { verify: !!s.verifyCopies, keepGoing: !!s.keepGoing };
    queuePaused = await api.queuePaused();
  }

  async function saveTransferDefaults(d: TransferDefaults) {
    transferDefaults = d;
    try {
      const s = await api.settings();
      await api.saveSettings({ ...s, verifyCopies: d.verify, keepGoing: d.keepGoing });
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  async function setBandwidthLimit(bytesPerSec: number) {
    try {
      await api.setBandwidthLimit(bytesPerSec);
      bandwidthLimit = bytesPerSec;
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  async function setQueuePaused(paused: boolean) {
    try {
      await api.setQueuePaused(paused);
      queuePaused = paused;
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  function askOperationLimit(id: string) {
    const op = operations.find((o) => o.id === id);
    const limit = op?.options?.limit;
    dialog = {
      title: "Limit this operation",
      message: "KB/s for this operation. Leave empty to use the limit in the Operations panel, 0 for no limit.",
      input: limit == null ? "" : String(Math.round(limit / 1024)),
      allowEmpty: true,
      confirmLabel: "Set",
      onconfirm: (text) => {
        const t = text.trim();
        const n = t === "" ? null : Number(t);
        if (n !== null && (!Number.isFinite(n) || n < 0)) {
          notice = "Enter a number of KB/s.";
          return;
        }
        api.setOperationLimit(id, n === null ? null : Math.round(n * 1024)).catch((e) => (notice = errorMessage(e)));
      },
    };
  }

  function saveFailures(id: string) {
    const folder = active.location;
    if (!folder) return;
    dialog = {
      title: "Save list of errors",
      message: "Saves the failed items and their reasons as a text file in the current folder.",
      input: join(folder, "errors.txt"),
      confirmLabel: "Save",
      onconfirm: (path) =>
        api
          .saveFailureReport(id, { fs: folder.fs, path })
          .then(() => (notice = `Saved ${path}`))
          .catch((e) => (notice = errorMessage(e))),
    };
  }

  function retryFailed(id: string) {
    api.retryFailed(id).catch((e) => (notice = errorMessage(e)));
  }

  async function enqueue(op: Operation) {
    try {
      const transfer = op.type === "copy" || op.type === "move";
      const id = await api.enqueue(
        op,
        transfer ? { verify: transferDefaults.verify, keepGoing: transferDefaults.keepGoing } : undefined,
      );
      requests.set(id, op);
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  function locationsOf(pane: PaneState): Location[] {
    const fs = pane.location?.fs ?? "local";
    return pane.targets.map((e) => ({ fs, path: e.path }));
  }

  function describe(pane: PaneState) {
    const t = pane.targets;
    return t.length === 1 ? `“${t[0].name}”` : `${t.length} items`;
  }

  const READ_ONLY = "Archives are read-only. Copy items out of them with F5.";

  /** Changing the active pane's folder is not possible inside an archive. */
  function readOnlyHere(pane = active): boolean {
    if (pane.inArchive) notice = READ_ONLY;
    return pane.inArchive;
  }

  function transfer(type: "copy" | "move") {
    const sources = locationsOf(active);
    if (!sources.length || !other.location) return;
    if (other.results) {
      notice = "The other pane shows search results. Go back to a folder there to copy or move into it.";
      return;
    }
    if (readOnlyHere(other) || (type === "move" && readOnlyHere())) return;
    enqueue({ type, sources, destination: other.location, conflict: "fail" });
  }

  /** Copy everything in the archive `entry` (in the active pane) into a
   *  new folder named after it in `dest`. */
  async function extract(entry: Entry, dest: Location) {
    const loc = active.location;
    if (!loc) return;
    let fsId: string;
    try {
      fsId = (await openArchive({ fs: loc.fs, path: entry.path }, entry.name)).fsId;
    } catch (e) {
      if (errorKind(e) !== "cancelled") notice = errorMessage(e);
      return;
    }
    try {
      // A single compressed file (notes.txt.gz) extracts as just that file,
      // not as a folder holding it.
      let sources = [{ fs: fsId, path: "/" }];
      if (isSingleCompressed(entry.name)) {
        const inside = await api.listDir({ fs: fsId, path: "/" });
        if (inside.length === 1 && inside[0].kind === "file") sources = [{ fs: fsId, path: inside[0].path }];
      }
      await enqueue({ type: "copy", sources, destination: dest, conflict: "fail" });
    } finally {
      // The backend keeps it open until the copy ends.
      if (!allPanes().some((p) => p.location?.fs === fsId)) closeArchive(fsId);
    }
  }

  function trash() {
    const targets = locationsOf(active);
    if (!targets.length || readOnlyHere()) return;
    // Servers, buckets and Windows network or WSL folders have no Trash: offer to delete instead.
    if (active.location?.fs !== "local") remove();
    else if (isWindowsShare(active.location.path)) remove("This location has no Recycle Bin.");
    else enqueue({ type: "trash", targets });
  }

  /** Hash the marked items, or the one under the cursor, folders recursively. */
  function calculateChecksums() {
    const loc = active.location;
    const names = active.targets.map((e) => e.name);
    if (!loc || !names.length) return;
    checksumJob = { kind: "calculate", folder: loc, names };
  }

  /** Check the files a checksum file lists. */
  function verifyChecksums(entry: Entry) {
    const loc = active.location;
    if (!loc) return;
    if (entry.kind !== "file" || !checksumAlgorithmOf(entry.name)) {
      notice = "Pick a .md5, .sha1, .sha256 or .xxh128 file to verify.";
      return;
    }
    checksumJob = { kind: "verify", file: { fs: loc.fs, path: entry.path } };
  }

  /** Zip the targets into a new archive next to them. */
  function compress() {
    const loc = active.location;
    const t = active.targets;
    if (!loc || !t.length || readOnlyHere()) return;
    const taken = new Set(active.entries.map((e) => e.name.toLowerCase()));
    const stem = t.length === 1 ? t[0].name.replace(/\.[^.]+$/, "") || t[0].name : "Archive";
    let name = `${stem}.zip`;
    for (let n = 2; taken.has(name.toLowerCase()); n++) name = `${stem} ${n}.zip`;
    enqueue({ type: "compress", sources: locationsOf(active), destination: { fs: loc.fs, path: join(loc, name) } });
  }

  /** \\server\share\ paths, including WSL's \\wsl.localhost\<distro>\. */
  function isWindowsShare(path: string) {
    return path.startsWith("\\\\");
  }

  function remove(why?: string) {
    const targets = locationsOf(active);
    if (!targets.length || readOnlyHere()) return;
    dialog = {
      title: `Delete ${describe(active)}?`,
      message: `${why ? why + " " : ""}This permanently deletes the selected items. It cannot be undone.`,
      confirmLabel: "Delete",
      danger: true,
      onconfirm: () => enqueue({ type: "delete", targets }),
    };
  }

  /** Show the Find dialog's matches in the active pane as a flat list. */
  function feedResults(session: FindSession) {
    const base = session.base;
    if (!base) return;
    const f = session.form;
    const name = f.name.trim();
    const label = [name, f.content ? `containing “${f.content}”` : ""].filter(Boolean).join(" ") || "files";
    showFind = false;
    active.showResults(base, label, session.hits, session.id);
  }

  function newFolder() {
    const loc = active.location;
    if (!loc || active.results || readOnlyHere()) return;
    dialog = {
      title: "New folder",
      input: "untitled folder",
      confirmLabel: "Create",
      onconfirm: (name) => {
        const path = join(loc, name);
        enqueue({ type: "createDir", location: { fs: loc.fs, path } });
      },
    };
  }

  /** Open the Properties dialog for one item of the active pane. */
  function openProperties(entry: Entry) {
    const loc = active.location;
    if (!loc) return;
    propertiesOf = {
      entry,
      fs: loc.fs,
      // Archive contents and search results can't be changed in place.
      readOnly: active.inArchive || active.results != null,
    };
  }

  /** Open the New Symbolic Link dialog in the active folder, pointing at `target`. */
  function openLink(target = "") {
    const loc = active.location;
    if (!loc || active.results || readOnlyHere()) return;
    linkIn = { folder: loc, target };
  }

  function rename() {
    if (readOnlyHere()) return;
    // Several marked items: rename them together.
    if (active.selected.size > 1) return multiRename();
    const entry = active.current;
    const loc = active.location;
    if (!entry || !loc) return;
    dialog = {
      title: "Rename",
      input: entry.name,
      confirmLabel: "Rename",
      onconfirm: (newName) => {
        if (newName !== entry.name) enqueue({ type: "rename", location: { fs: loc.fs, path: entry.path }, newName });
      },
    };
  }

  /** Join a child name onto a folder path using the folder's separator. */
  function join(dir: Location, name: string) {
    const sep = dir.path.includes("\\") && !dir.path.includes("/") ? "\\" : "/";
    return dir.path.endsWith(sep) ? dir.path + name : dir.path + sep + name;
  }

  function selectByPattern(select: boolean) {
    dialog = {
      title: select ? "Select items" : "Deselect items",
      message: "Names to match, e.g. *.jpg; *.png or report*. Separate several with ; or ,",
      input: select ? "*.*" : "*",
      confirmLabel: select ? "Select" : "Deselect",
      onconfirm: (pattern) => active.selectWhere(patternMatcher(pattern), select),
    };
  }

  async function toggleFavorite() {
    const loc = active.location;
    if (!loc) return;
    // An archive's folders only exist while it is open.
    if (active.inArchive) {
      notice = "Folders inside archives cannot be favorites. Add the folder holding the archive instead.";
      return;
    }
    const conn = connectionOf(loc.fs);
    try {
      if (conn) {
        // A folder on a server becomes a favorite inside that server.
        if (isFavorite) await api.removeConnectionFavorite(conn.id, loc.path);
        else await api.addConnectionFavorite(conn.id, { name: active.title || loc.path, path: loc.path });
        await loadConnections();
        return;
      }
      favorites = isFavorite
        ? await api.removeFavorite(loc)
        : await api.addFavorite({ name: active.title || loc.path, location: loc, icon: "folder" });
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  const isFavorite = $derived.by(() => {
    const loc = active.location;
    if (!loc) return false;
    const conn = connectionOf(loc.fs);
    if (conn) return conn.favorites.some((f) => f.path === loc.path);
    return favorites.some((f) => f.location.fs === loc.fs && f.location.path === loc.path);
  });

  // ---- right-click menu and drag and drop -------------------------------------------

  function openMenu(x: number, y: number, entry: Entry | null) {
    menu = { x, y, items: entry ? entryMenu(entry) : folderMenu() };
  }

  /** The menu for the marked items, or the one right-clicked. */
  /** The first key of a command, as menus show it. */
  const keyOf = (id: string) => formatKeys(prefs.bindings[id]?.slice(0, 1), isMac);

  function entryMenu(entry: Entry): MenuItem[] {
    const t = active.targets;
    const n = t.length;
    const files = t.filter((e) => e.kind === "file");
    const dest = other.location ? `“${other.title || other.location.path}”` : "the other pane";
    const what = n === 1 ? "" : ` ${n} Items`;
    const single = n === 1 ? t[0] : null;
    return [
      single
        ? {
            label: "Open",
            icon: single.kind === "dir" ? "folder-open" : undefined,
            shortcut: "Enter",
            run: () => active.activate(single),
          }
        : { label: `Open ${files.length} Files`, disabled: !files.length, run: () => openFiles(false) },
      ...(single?.kind === "dir" && active.location
        ? [{ label: "Open in New Tab", icon: "new-tab", run: () => openInNewTab(single) }]
        : []),
      ...(single?.kind === "file" && isArchiveName(single.name) ? archiveItems(single, dest) : []),
      ...(single && active.results
        ? [{ label: "Show in Folder", icon: "folder-open", run: () => active.showInFolder(single) }]
        : []),
      ...(single?.kind === "file"
        ? [{ label: "View", icon: "eye", shortcut: "F3", run: viewFile }]
        : []),
      {
        label: files.length > 1 ? `Edit ${files.length} Files` : "Edit in Editor",
        icon: "edit",
        shortcut: keyOf("edit"),
        disabled: !files.length,
        run: editInEditor,
      },
      "separator",
      { label: `Copy${what} to ${dest}`, icon: "copy", shortcut: keyOf("copy"), disabled: !other.location, run: () => transfer("copy") },
      { label: `Move${what} to ${dest}`, icon: "move", shortcut: keyOf("move"), disabled: !other.location, run: () => transfer("move") },
      "separator",
      single
        ? { label: "Rename…", icon: "rename", shortcut: keyOf("rename"), run: rename }
        : { label: `Rename${what}…`, icon: "multi-rename", shortcut: keyOf("multiRename"), run: multiRename },
      { label: "Compress into ZIP", icon: "archive", run: compress },
      { label: "Calculate Checksums…", run: calculateChecksums },
      ...(single && checksumAlgorithmOf(single.name) && single.kind === "file"
        ? [{ label: "Verify Checksums", run: () => verifyChecksums(single) }]
        : []),
      {
        label: n === 1 ? "Copy Path" : `Copy ${n} Paths`,
        icon: "clipboard",
        run: async () => {
          if (!(await copyText(t.map((e) => e.path).join("\n")))) notice = "Could not copy to the clipboard.";
        },
      },
      ...(n === 2 && files.length === 2
        ? [{ label: "Compare Files", icon: "compare-files", shortcut: keyOf("compareFiles"), run: compareFiles }]
        : []),
      ...(single
        ? [
            { label: "Create Link Here…", run: () => openLink(single.path) },
            { label: "Properties…", run: () => openProperties(single) },
          ]
        : []),
      ...(single ? [{ label: "Show Info", icon: "info", shortcut: keyOf("info"), run: () => (showInspector = true) }] : []),
      "separator",
      { label: `Move${what} to Trash`, icon: "trash", shortcut: keyOf("trash"), run: trash },
      { label: `Delete${what} Permanently…`, shortcut: keyOf("delete"), danger: true, run: () => remove() },
    ];
  }

  /** Extra menu items for an archive file. */
  function archiveItems(entry: Entry, dest: string): MenuItem[] {
    const here = active.location;
    const there = other.location;
    return [
      {
        label: "Open in Default App",
        run: () => here && api.openFile({ fs: here.fs, path: entry.path }).catch((e) => (notice = errorMessage(e))),
      },
      ...(here && !active.inArchive ? [{ label: "Extract Here", icon: "archive", run: () => extract(entry, here) }] : []),
      {
        label: `Extract to ${dest}`,
        icon: "archive",
        disabled: !there || other.inArchive,
        run: () => there && extract(entry, there),
      },
    ];
  }

  /** The menu for empty space in a pane. */
  function folderMenu(): MenuItem[] {
    return [
      { label: "New Folder…", icon: "folder-plus", shortcut: keyOf("newFolder"), run: newFolder },
      { label: "New Symbolic Link…", run: () => openLink() },
      { label: "Refresh", icon: "refresh", shortcut: keyOf("refresh"), run: () => active.refresh() },
      "separator",
      { label: "Select All", icon: "select", shortcut: keyOf("selectAll"), run: () => active.visible.forEach((it) => active.selected.add(it.path)) },
      { label: "Select by Name…", shortcut: keyOf("selectPattern"), run: () => selectByPattern(true) },
      {
        label: active.groupByDate ? "Stop Grouping by Date" : "Group by Date Modified",
        icon: "calendar",
        run: () => active.setGroupByDate(!active.groupByDate),
      },
      {
        label: active.showHidden ? "Hide Hidden Files" : "Show Hidden Files",
        icon: "eye",
        shortcut: keyOf("hidden"),
        run: () => (active.showHidden = !active.showHidden),
      },
      "separator",
      { label: "Compare & Sync Folders…", icon: "sync", shortcut: keyOf("compareFolders"), run: compareFolders },
      { label: isFavorite ? "Remove from Favorites" : "Add to Favorites", icon: "star", run: toggleFavorite },
    ];
  }

  function openInNewTab(entry: Entry) {
    const loc = active.location;
    if (!loc) return;
    // Only the chosen folder loads, so no slower listing can replace it.
    groups[activeIndex].newTab(active.clone({ fs: loc.fs, path: entry.path }));
  }

  /** The keyboard's menu key, or Shift+F10: the menu for the cursor row. */
  function menuFromKeyboard() {
    const row = document.querySelector<HTMLElement>(`[data-pane="${activeIndex}"] [data-index="${active.cursor}"]`);
    const r = row?.getBoundingClientRect();
    if (!r || !active.current) return;
    if (!active.selected.has(active.current.path)) active.selected.clear();
    openMenu(r.left + 32, r.bottom, active.current);
  }

  /** The folder under a point: a folder row in a pane, or the pane's folder. */
  function folderAt(x: number, y: number): DropTarget | null {
    const el = document.elementFromPoint(x, y);
    const paneEl = el?.closest<HTMLElement>("[data-pane]");
    const fs = paneEl?.dataset.fs;
    const path = paneEl?.dataset.path;
    if (!paneEl || !fs || path == null) return null;
    const pane = Number(paneEl.dataset.pane);
    const row = el?.closest<HTMLElement>("[data-dir]");
    if (row?.dataset.dir) return { pane, folder: { fs, path: row.dataset.dir }, name: row.dataset.name ?? "", row: row.dataset.dir };
    return { pane, folder: { fs, path }, name: paneEl.dataset.title || path, row: null };
  }

  // Files dragged in from Explorer or Finder: copy them where they land.
  $effect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    const at = (p: { x: number; y: number }) => folderAt(p.x / devicePixelRatio, p.y / devicePixelRatio);
    getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (payload.type === "enter" || payload.type === "over") {
          drag.target = at(payload.position);
        } else if (payload.type === "drop") {
          const target = at(payload.position);
          drag.target = null;
          if (target && payload.paths.length) {
            enqueue({
              type: "copy",
              sources: payload.paths.map((path) => ({ fs: "local", path })),
              destination: target.folder,
              conflict: "fail",
            });
          }
        } else {
          drag.target = null;
        }
      })
      .then((u) => (gone ? u() : (unlisten = u)))
      .catch(() => {}); // not running inside the app (e.g. a plain browser)
    return () => {
      gone = true;
      unlisten?.();
    };
  });

  /** Items dragged from a pane and let go over a folder. */
  function dropped(items: Entry[], from: Location, target: DropTarget, move: boolean) {
    if (!items.length) return;
    if (isArchiveFs(target.folder.fs) || (move && isArchiveFs(from.fs))) {
      notice = READ_ONLY;
      return;
    }
    enqueue({
      type: move ? "move" : "copy",
      sources: items.map((e) => ({ fs: from.fs, path: e.path })),
      destination: target.folder,
      conflict: "fail",
    });
  }

  function retry(id: string, conflict: ConflictPolicy) {
    const op = requests.get(id);
    if (op && (op.type === "copy" || op.type === "move")) enqueue({ ...op, conflict });
  }

  async function clearFinished() {
    await api.clearFinished();
    operations = await api.operations();
  }

  async function clearActivity() {
    await api.clearActivity();
    activity = [];
  }

  /** Shift+arrows: mark the items the cursor passes over. `rows` moves by
   *  rows (↑/↓) rather than by items. */
  function extendSelection(delta: number, rows = false) {
    if (active.current) active.selected.add(active.current.path);
    if (rows) active.moveRow(delta);
    else active.moveCursor(delta);
    if (active.current) active.selected.add(active.current.path);
  }

  /** Run a command by its id, as a shortcut does. */
  function runCommand(id: string) {
    keyCommands.find((c) => c.id === id)?.run();
  }

  function onkeydown(e: KeyboardEvent) {
    // A dialog, window or the server form is open: its keys are its own.
    if (frozen || menu || dialog || propertiesOf || linkIn || passwordPrompt || editing !== undefined || importing || comparing || renaming || showPalette || showFind || checksumJob || showInsights || aboutPage || settingsPage || viewing || diffing) return;
    // Shortcuts from Settings (or the defaults) for the palette's commands.
    const hit = lookup(prefs.bindings, e, isMac);
    const t = e.target as HTMLElement | null;
    const inField = !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
    if (hit && inField) {
      // A few work while typing in a field (not in the quick editor for the
      // filter, where the key belongs to the text being edited).
      const where = FIELD_COMMANDS[hit.id];
      if (where && worksInFields(hit.combo) && !(where === "noTextarea" && t?.tagName === "TEXTAREA")) {
        runCommand(hit.id);
        return e.preventDefault();
      }
    }
    // Typing in the quick editor or another field: leave keys alone.
    if (inField) return;
    const handled = () => e.preventDefault();
    const icons = active.view === "icons";
    if (e.key === "Escape" && active.filterOpen) {
      active.closeFilter();
      return handled();
    }
    if (hit) {
      runCommand(hit.id);
      return handled();
    }
    const step = historyKey(e, isMac);
    if (step) {
      if (step === "back") active.back();
      else active.forward();
      return handled();
    }
    // Moving the cursor and marking items: fixed keys.
    switch (e.key) {
      case "ArrowDown":
        if (e.shiftKey) extendSelection(1, true);
        else active.moveRow(1);
        return handled();
      case "ArrowUp":
        // Ctrl/⌘ ↑ with Shift still opens the enclosing folder, as before.
        if (e.metaKey || e.ctrlKey) active.up();
        else if (e.shiftKey) extendSelection(-1, true);
        else active.moveRow(-1);
        return handled();
      case "ContextMenu":
        menuFromKeyboard();
        return handled();
      case "ArrowLeft":
        if (!icons) return;
        active.moveCursor(-1);
        return handled();
      case "ArrowRight":
        if (!icons) return;
        active.moveCursor(1);
        return handled();
      case "PageDown":
        active.moveCursor(20);
        return handled();
      case "PageUp":
        active.moveCursor(-20);
        return handled();
      case "Home":
        active.cursor = 0;
        return handled();
      case "End":
        active.moveCursor(active.visible.length);
        return handled();
      case "Enter":
        if (active.current) active.activate(active.current);
        return handled();
      case " ":
      case "Insert":
        if (active.current) {
          active.toggle(active.current);
          // Space also works out the size of a folder, as in Total Commander.
          if (e.key === " ") active.calculateSizes([active.current]);
        }
        active.moveCursor(1);
        return handled();
      case "F10":
        if (!e.shiftKey) return;
        menuFromKeyboard();
        return handled();
    }
  }
</script>

<svelte:window
  {onkeydown}
  oncontextmenu={(e) => {
    // No browser menu (Reload, Inspect…) outside text fields.
    const t = e.target as HTMLElement | null;
    if (t?.closest("input, textarea, [contenteditable]")) return;
    e.preventDefault();
    // The Menu key, which WebView2 delivers only as this event.
    if (fromKeyboard(e) && !menu && !dialog && !passwordPrompt && !frozen) menuFromKeyboard();
  }}
/>

<div class="app">
  <div class="toolbar" data-testid="toolbar">
    <div class="group" inert={frozen}>
      <button onclick={() => transfer("copy")} aria-label="Copy" title="Copy to the other pane (F5)"><Icon name="copy" /></button>
      <button onclick={() => transfer("move")} aria-label="Move" title="Move to the other pane (F6)"><Icon name="move" /></button>
    </div>
    <div class="group" inert={frozen}>
      <button onclick={newFolder} aria-label="New Folder" title="New folder (F7)"><Icon name="folder-plus" /></button>
      <button onclick={rename} aria-label="Rename" title="Rename (F2)"><Icon name="rename" /></button>
      <button onclick={multiRename} aria-label="Multi Rename" title="Multi Rename: rename the marked items with rules and presets (Shift F2)"
        ><Icon name="multi-rename" /></button
      >
      <button onclick={editInEditor} aria-label="Edit" title="Edit in your preferred editor (F4). Files on servers upload again when you save."
        ><Icon name="edit" /></button
      >
      <button onclick={compress} aria-label="Compress" title="Compress into a ZIP archive"><Icon name="archive" /></button>
      <button onclick={trash} aria-label="Trash" title="Move to Trash (F8 / Delete). Shift+Delete deletes permanently."><Icon name="trash" /></button>
    </div>
    <div class="group" inert={frozen}>
      <button onclick={compareFolders} aria-label="Compare & Sync" title="Compare & Sync: compare the two panes' folders and sync them ({MOD}Shift Y)"
        ><Icon name="sync" /></button
      >
      <button onclick={compareFiles} aria-label="Compare Files" title="Compare Files: the two marked files, or the file under the cursor in each pane ({MOD}Shift D)"
        ><Icon name="compare-files" /></button
      >
      <button
        aria-pressed={linked}
        onclick={toggleLinked}
        aria-label="Linked browsing"
        title="Linked browsing: going into or out of a folder in one pane does the same in the other ({MOD}Shift L)"><Icon name="link" /></button
      >
    </div>
    <div class="group live" role="group" aria-label="Auto-sync" data-testid="live-controls">
      <button aria-pressed={liveKind === "right"} onclick={() => toggleLive("right")} aria-label="Auto-sync left to right"
        title="Auto-sync → : copy changes from left to right"><Icon name="arrow-right" /></button
      >
      <button aria-pressed={liveKind === "left"} onclick={() => toggleLive("left")} aria-label="Auto-sync right to left"
        title="Auto-sync ← : copy changes from right to left"><Icon name="arrow-left" /></button
      >
      <button aria-pressed={liveKind === "both"} onclick={() => toggleLive("both")} aria-label="Auto-sync both ways"
        title="Auto-sync ⇄ : copy changes both ways"><Icon name="arrow-left-right" /></button
      >
    </div>
    <!-- Pushes the view and pane groups to the right; errors show in the gap. -->
    <div class="spacer">
      {#if opening.current}
        {@const o = opening.current}
        <span class="opening" data-testid="archive-opening">
          {o.phase === "download" ? "Downloading" : o.phase === "unpack" ? "Unpacking" : "Opening"} {o.name}{o.total
            ? ` ${Math.floor((100 * o.done) / o.total)}%`
            : "…"}
          <button onclick={cancelOpening}>Cancel</button>
        </span>
      {/if}
      {#if notice}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <span class="notice" title={notice} onclick={() => (notice = null)}>{notice}</span>
      {/if}
    </div>
    <div class="group" role="group" aria-label="View" inert={frozen}>
      <button aria-pressed={active.view === "list"} onclick={() => (active.view = "list")} aria-label="List view" title="List view (Ctrl/⌘ 1)"
        ><Icon name="list" /></button
      >
      <button aria-pressed={active.view === "icons"} onclick={() => (active.view = "icons")} aria-label="Icon view" title="Icon view (Ctrl/⌘ 2)"
        ><Icon name="grid" /></button
      >
      <button
        aria-pressed={active.groupByDate}
        onclick={() => active.setGroupByDate(!active.groupByDate)}
        aria-label="Group by date"
        data-testid="group-by-date"
        title={active.groupByDate ? "Stop grouping by date" : "Group by date modified: Today, Yesterday, Last week…"}><Icon name="calendar" /></button
      >
    </div>
    <div class="group" inert={frozen}>
      <button onclick={() => selectByPattern(true)} aria-label="Select" title="Select by name or extension (+). Deselect with −."><Icon name="select" /></button>
      <button
        aria-pressed={isFavorite}
        onclick={toggleFavorite}
        aria-label="Favorite"
        title={isFavorite ? "Remove folder from Favorites" : "Add folder to Favorites"}><Icon name="star" filled={isFavorite} /></button
      >
      <button onclick={() => groups[activeIndex].newTab()} aria-label="New Tab" title="New tab (Ctrl/⌘ T)"><Icon name="new-tab" /></button>
      <button aria-pressed={showInspector} onclick={() => (showInspector = !showInspector)} aria-label="Info" title="Show preview and info (Ctrl/⌘ I)"
        ><Icon name="info" /></button
      >
    </div>
    <div class="group" inert={frozen}>
      <button onclick={() => active.refresh()} aria-label="Refresh" title="Refresh (Ctrl/⌘ R)"><Icon name="refresh" /></button>
      <button onclick={chooseEditor} aria-label="Editor" title="Choose the editor used by Edit"><Icon name="file-code" /></button>
      <button onclick={() => (showPalette = true)} aria-label="Command Palette" title="Command Palette: find and run any command ({MOD}Shift P)"
        ><Icon name="command" /></button
      >
      <button onclick={openTerminal} aria-label="Open Terminal" title="Open a terminal in this folder ({MOD}Shift T)"><Icon name="terminal" /></button>
      <button
        aria-pressed={active.showHidden}
        onclick={() => (active.showHidden = !active.showHidden)}
        aria-label="Hidden files"
        title="Show hidden files (Ctrl/⌘ Shift .)"><Icon name="eye" /></button
      >
    </div>
    <div class="group">
      <button class="heart" onclick={() => (aboutPage = "donate")} aria-label="Donate" title="Support Dual Pal with a donation"
        ><Icon name="heart" /></button
      >
      <button onclick={() => openSettings()} aria-label="Settings" title="Settings: theme, panes, apps and shortcuts (Ctrl/⌘ ,)"><Icon name="settings" /></button>
      <button onclick={() => (aboutPage = "about")} aria-label="About" title="About Dual Pal, help and support"><Icon name="help" /></button>
    </div>
  </div>

  <div class="live-bar" class:on={live} class:failed={live?.state === "failed"} role="status" data-testid="live-bar">
    {#if live && liveLeft && liveRight}
      <strong>Auto-sync</strong>
      <span class="live-places" title="{liveLeft.path} {liveArrow} {liveRight.path}"
        >{placeName(liveLeft)} {liveArrow} {placeName(liveRight)}</span
      >
      <span class="live-state">{liveText}</span>
      <span class="live-note">Panes are locked while this runs.</span>
      <button data-testid="live-stop" onclick={() => liveKind && toggleLive(liveKind)}>Stop</button>
    {/if}
  </div>

  <div class="middle" class:with-inspector={showInspector} class:frozen inert={frozen}>
    <Sidebar
      {volumes}
      {favorites}
      current={active.location}
      onopen={(loc) => active.open(loc)}
      onremovefavorite={async (loc) => (favorites = await api.removeFavorite(loc))}
      onreorder={async (from, to) => {
        try {
          favorites = await api.reorderFavorites(from, to);
        } catch {
          // The list changed underneath (e.g. in another window): show it as it is.
          favorites = await api.favorites();
        }
      }}
      {connections}
      {connecting}
      onconnect={(c, path) => connectTo(c, path)}
      onaddserver={() => (editing = null)}
      oneditserver={(c) => (editing = c)}
      ondisconnect={disconnect}
      onremoveserver={removeServer}
      onremoveremotefavorite={async (c, path) => {
        await api.removeConnectionFavorite(c.id, path);
        await loadConnections();
      }}
      {syncs}
      onopensync={openSync}
      onremovesync={removeSync}
    />
    <main
      class="panes"
      class:resizing
      bind:this={panesEl}
      bind:clientWidth={panesWidth}
      style:grid-template-columns={`minmax(0, ${shownSplit}fr) 1px minmax(0, ${1 - shownSplit}fr)`}
    >
      {#each groups as group, i}
        {#if i === 1}
          <!-- A focusable separator is interactive under ARIA; the lint does not know that. -->
          <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
          <div
            class="splitter"
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize panes"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(shownSplit * 100)}
            tabindex="0"
            title="Drag to resize the panes, double-click to make them equal"
            data-testid="pane-splitter"
            bind:this={splitterEl}
            onpointerdown={splitDown}
            onpointermove={splitMove}
            onpointerup={splitUp}
            onpointercancel={splitUp}
            ondblclick={splitReset}
            onkeydown={splitKey}
          ></div>
        {/if}
        <Pane
          {group}
          index={i}
          active={i === activeIndex}
          onfocus={() => (activeIndex = i)}
          oncontext={openMenu}
          ondrop={dropped}
          search={findSession}
        />
      {/each}
    </main>
    {#if showInspector}
      <Inspector
        entry={active.current ?? null}
        fs={active.location?.fs ?? "local"}
        folderSize={active.current?.kind === "dir" ? (active.sizes.get(active.current.path) ?? null) : null}
        onsetmode={(location, mode) => enqueue({ type: "setMode", location, mode })}
        onsaved={() => allPanes().forEach((p) => p.refresh())}
      />
    {/if}
  </div>

  <div class="bottom">
    <EditSessions
    sessions={editSessions}
    onstop={stopEditing}
    onupload={(id) => api.uploadEditSession(id).catch((e) => (notice = errorMessage(e)))}
    onresolve={(id, overwrite) => resolveEditConflict(id, overwrite)}
  />
    <div class="ops">
      <OperationsPanel
        {operations}
        {activity}
        oncancel={(id) => api.cancel(id)}
        onretry={retry}
        onclear={clearFinished}
        onclearactivity={clearActivity}
        oninsights={() => (showInsights = true)}
        onpause={(id) => api.pauseOperation(id).catch((e) => (notice = errorMessage(e)))}
        onresume={(id) => api.resumeOperation(id).catch((e) => (notice = errorMessage(e)))}
        {queuePaused}
        onpauseall={setQueuePaused}
        {bandwidthLimit}
        onlimit={setBandwidthLimit}
        onoplimit={askOperationLimit}
        defaults={transferDefaults}
        ondefaults={saveTransferDefaults}
        loadfailures={(id) => api.failedItems(id)}
        onsavefailures={saveFailures}
        onretryfailed={retryFailed}
      />
    </div>
  </div>
</div>

{#if propertiesOf}
  {@const p = propertiesOf}
  <PropertiesDialog
    entry={p.entry}
    fs={p.fs}
    readOnly={p.readOnly}
    onapply={(ops) => {
      propertiesOf = null;
      for (const op of ops) enqueue(op);
    }}
    oncancel={() => (propertiesOf = null)}
  />
{/if}

{#if linkIn}
  {@const l = linkIn}
  <LinkDialog
    folder={l.folder.path}
    target={l.target}
    onconfirm={(name, target) => {
      linkIn = null;
      enqueue({ type: "createSymlink", target, link: { fs: l.folder.fs, path: join(l.folder, name) } });
    }}
    oncancel={() => (linkIn = null)}
  />
{/if}

{#if dialog}
  {@const d = dialog}
  <Dialog
    title={d.title}
    message={d.message}
    input={d.input ?? null}
    confirmLabel={d.confirmLabel}
    danger={d.danger}
    password={d.password}
    checkbox={d.checkbox ?? null}
    allowEmpty={d.allowEmpty}
    oncancel={() => {
      const cancel = d.oncancel;
      dialog = null;
      cancel?.();
    }}
    onconfirm={(v, checked) => {
      // Read the callback before clearing: `d` is derived from `dialog`.
      const confirm = d.onconfirm;
      dialog = null;
      confirm(v, checked);
    }}
  />
{/if}

{#if comparing}
  <CompareView
    left={comparing.left}
    right={comparing.right}
    favorite={comparing.favorite}
    {nameOf}
    onclose={() => (comparing = null)}
    onsavefavorite={saveSync}
    paused={!!diffing}
    refresh={diffSaves}
    oncomparefiles={openCompare}
  />
{/if}

{#if renaming}
  <MultiRename
    items={renaming.items}
    folder={renaming.folder}
    others={renaming.others}
    onclose={() => (renaming = null)}
    onrename={(items) => {
      renaming = null;
      enqueue({ type: "batchRename", items });
    }}
  />
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}

{#if drag.items.length}
  <div class="drag-ghost" style:left="{drag.x + 14}px" style:top="{drag.y + 10}px">
    {drag.items.length === 1 ? drag.items[0].name : `${drag.items.length} items`}
    {#if drag.target}
      <span class="drag-action">{drag.move ? "Move" : "Copy"} to “{drag.target.name}”</span>
    {/if}
  </div>
{/if}

{#if showPalette}
  <CommandPalette {commands} onclose={() => (showPalette = false)} />
{/if}
{#if showFind && active.location}
  <FindDialog
    location={active.location}
    session={findSession}
    showHidden={active.showHidden}
    onfeed={feedResults}
    onclose={() => (showFind = false)}
    onopen={async (hit) => {
      showFind = false;
      const parent = await api.parentLocation({ fs: active.location!.fs, path: hit.path });
      if (parent) await active.open(parent, { record: true, focusName: hit.name });
    }}
  />
{/if}

{#if settingsPage}
  <SettingsDialog start={settingsPage} commands={keyCommandList} {diffTools} mac={isMac} onclose={() => (settingsPage = null)} />
{/if}

{#if checksumJob && checksumJob.kind === "calculate"}
  <ChecksumDialog
    folder={checksumJob.folder}
    names={checksumJob.names}
    onclose={() => (checksumJob = null)}
    onsaved={() => allPanes().forEach((p) => p.refresh())}
  />
{:else if checksumJob && checksumJob.kind === "verify"}
  <VerifyDialog file={checksumJob.file} onclose={() => (checksumJob = null)} />
{/if}

{#if aboutPage}
  <AboutDialog start={aboutPage} onclose={() => (aboutPage = null)} />
{/if}

<UpdateBar />


{#if viewing}
  <Viewer location={viewing.location} entry={viewing.entry} onclose={() => (viewing = null)} />
{/if}

{#if diffing}
  <DiffView
    left={diffing.left}
    right={diffing.right}
    {nameOf}
    onpending={(p) => (diffPending = p)}
    onclose={() => (diffing = null)}
    onsaved={() => diffSaves++}
    onexternal={(l, r) => api.compareFiles(l, r)}
  />
{/if}

{#if showInsights}
  <Insights {nameOf} onclose={() => (showInsights = false)} />
{/if}

{#if editing !== undefined}
  <ConnectionDialog
    connection={editing}
    onsave={serverSaved}
    oncancel={() => (editing = undefined)}
    onimport={() => {
      editing = undefined;
      importing = true;
    }}
    unlock={unlockSecrets}
    masterPassword={vault.protected}
    onmasterpassword={(on) => (on ? protectSecrets() : unprotectSecrets())}
  />
{/if}

{#if importing}
  <ImportDialog onsaved={() => loadConnections()} onclose={() => (importing = false)} unlock={unlockSecrets} />
{/if}

{#if passwordPrompt}
  {@const p = passwordPrompt}
  {#key promptSerial}
    <Dialog
      title={p.title}
      message={p.message}
      input=""
      confirmLabel={p.confirmLabel}
      password
      oncancel={() => {
        const cancel = p.oncancel;
        passwordPrompt = null;
        cancel?.();
      }}
      onconfirm={(v) => {
        const confirm = p.onconfirm;
        passwordPrompt = null;
        confirm(v, false);
      }}
    />
  {/key}
{/if}

<style>
  .drag-ghost {
    position: fixed;
    z-index: 30;
    pointer-events: none;
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-width: 320px;
    padding: 5px 9px;
    border-radius: 7px;
    background: var(--pane-bg);
    border: 1px solid var(--border);
    box-shadow: 0 6px 18px rgb(0 0 0 / 0.25);
    font-size: 12.5px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .drag-action {
    color: var(--accent);
    font-size: 11.5px;
  }
  .live-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 12px;
    font-size: 12.5px;
    background: color-mix(in srgb, var(--accent) 12%, var(--pane-bg));
    border-bottom: 1px solid var(--border);
    min-width: 0;
  }
  /* Hidden but kept in the grid, so the rows below keep their places. */
  .live-bar:not(.on) {
    height: 0;
    overflow: hidden;
    border-bottom: 0;
  }
  .live-bar.on {
    height: 34px;
  }
  .live-bar.failed {
    background: color-mix(in srgb, var(--danger) 12%, var(--pane-bg));
  }
  .live-bar :global(.icon) {
    color: var(--accent);
  }
  .live-places {
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 40%;
  }
  .live-state {
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
    min-width: 0;
  }
  .live-note {
    color: var(--muted);
    font-size: 11.5px;
    white-space: nowrap;
  }
  .live-bar button {
    padding: 3px 12px;
    border-radius: 6px;
    background: var(--control);
  }
  .live-bar button:hover {
    background: var(--control-hover);
  }
  .middle.frozen {
    opacity: 0.7;
  }
  .toolbar .group[inert] {
    opacity: 0.4;
  }
  .app {
    display: grid;
    grid-template-rows: auto auto minmax(0, 1fr) auto;
    height: 100vh;
  }
  .bottom {
    display: flex;
    flex-direction: column;
  }
  .ops {
    height: 190px;
    display: grid;
    min-height: 0;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    /* Narrow windows: groups wrap onto a second row instead of being cut off. */
    flex-wrap: wrap;
    row-gap: 6px;
    padding: 8px 12px;
    background: var(--chrome);
    border-bottom: 1px solid var(--border);
  }
  .group {
    display: flex;
    gap: 1px;
    border-radius: 7px;
    overflow: hidden;
    background: var(--border);
    flex-shrink: 0;
  }
  .group button {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 6px 9px;
    background: var(--control);
    white-space: nowrap;
  }
  .group button:hover {
    background: var(--control-hover);
  }
  .group button.heart {
    color: #e0245e;
  }
  .group button[aria-pressed="true"] {
    background: var(--accent);
    color: white;
  }
  .spacer {
    flex: 1;
    display: flex;
    min-width: 0;
  }
  .opening {
    font-size: 12px;
    color: var(--muted);
    white-space: nowrap;
  }
  .opening button {
    margin-left: 4px;
    font-size: 12px;
  }
  .notice {
    color: var(--danger);
    font-size: 12px;
    cursor: pointer;
    min-width: 120px;
    flex: 1;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .middle {
    display: grid;
    grid-template-columns: 200px minmax(0, 1fr);
    min-height: 0;
  }
  .middle.with-inspector {
    grid-template-columns: 200px minmax(0, 1fr) 300px;
  }
  .panes {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 1px minmax(0, 1fr);
    min-height: 0;
  }
  .panes.resizing {
    cursor: col-resize;
    user-select: none;
  }
  .splitter {
    position: relative;
    background: var(--border);
    cursor: col-resize;
    touch-action: none;
    outline: none;
  }
  /* A wider grab area than the 1px line it draws. */
  .splitter::before {
    content: "";
    position: absolute;
    inset: 0 -4px;
    z-index: 2;
  }
  .splitter:hover,
  .splitter:focus-visible,
  .panes.resizing .splitter {
    background: var(--accent);
  }
</style>
