import { invoke, Channel } from "@tauri-apps/api/core";
import { api, errorMessage, type Entry, type Location } from "./api";
import { DRAG_ICON } from "./drag-icon";

/** Where a drag would drop: a folder in one of the panes. */
export type DropTarget = { pane: number; folder: Location; name: string; row: string | null };

/** Files being dragged from one pane to the other, or onto a folder. */
export const drag = $state<{
  items: Entry[];
  from: number;
  source: Location | null;
  x: number;
  y: number;
  target: DropTarget | null;
  move: boolean;
}>({ items: [], from: -1, source: null, x: 0, y: 0, target: null, move: false });

export const dragging = () => drag.items.length > 0;

// ---- the keyboard's Menu key --------------------------------------------------
// WebView2 (Windows) sends the Menu key only as a `contextmenu` event, not as
// a key press. A right-click is always preceded by a right-button press, so a
// `contextmenu` without one came from the keyboard.

let rightPressAt = 0;
if (typeof window !== "undefined") {
  window.addEventListener(
    "pointerdown",
    (e) => {
      if (e.button === 2) rightPressAt = performance.now();
    },
    true,
  );
}

/** True if this `contextmenu` event came from the keyboard. */
export function fromKeyboard(_e: MouseEvent) {
  return performance.now() - rightPressAt > 1000;
}

// ---- drag out of the app --------------------------------------------------------
// A pane drag that leaves the window becomes a native drag (copy only), so the
// files can be dropped into Finder, Explorer or other apps.

/** Remote items larger than this are not staged (the backend enforces it too). */
export const NATIVE_DRAG_CAP = 100 * 1024 * 1024;
export const REMOTE_DRAG_NOTICE = "Folders on servers can't be dragged out yet; copy them to this computer first";
export const TOO_LARGE_DRAG_NOTICE = "Too large to drag out; copy them to this computer first";
export const STAGING_NOTICE = "Preparing files to drag…";
/** Clears the in-flight flag if the drag result is missing or unusable. */
const UNUSABLE_RESULT_MS = 2000;
/** Last-resort clear if no drag result ever arrives. */
const NO_RESULT_MS = 10 * 60 * 1000;

/** Shown in the toolbar while files are being staged for a native drag. */
export const nativeDrag = $state({ staging: false });

/** True if (x, y) lies outside the webview's client area. */
export function isOutsideWindow(x: number, y: number, width: number, height: number): boolean {
  return x < 0 || y < 0 || x >= width || y >= height;
}

/** Whether a pane drag should now become a native drag. */
export function shouldStartNativeDrag(s: {
  items: Entry[];
  from: number;
  x: number;
  y: number;
  width: number;
  height: number;
  inFlight: boolean;
}): boolean {
  return s.items.length > 0 && s.from >= 0 && !s.inFlight && isOutsideWindow(s.x, s.y, s.width, s.height);
}

/** The locations to stage for a native drag: every dragged item, on the source's file system. */
export function stageLocations(items: Entry[], source: Location): Location[] {
  return items.map((it) => ({ fs: source.fs, path: it.path }));
}

/** Bytes to download before a drag: the size of the items when they are on a server. */
export function remoteBytes(items: Entry[], source: Location): number {
  if (source.fs === "local") return 0;
  return items.reduce((total, it) => total + it.size, 0);
}

/** Whether these items are too big to stage for a native drag. */
export function tooLargeToStage(items: Entry[], source: Location): boolean {
  return remoteBytes(items, source) > NATIVE_DRAG_CAP;
}

/** Whether a staged drag should go on to the OS: not if the button was let go while staging. */
export function shouldStartStagedDrag(s: { released: boolean; paths: string[] }): boolean {
  return !s.released && s.paths.length > 0;
}

/** Whether a drag result from the plugin ends the native drag. */
export function isFinalDragResult(msg: unknown): boolean {
  const result = (msg as { result?: unknown } | null)?.result;
  return result === "Dropped" || result === "Cancel";
}

let nativeInFlight = false;
let clearTimer: ReturnType<typeof setTimeout> | undefined;

/** True while a native drag is being staged or is still running. Dual Pal's own OS drops are ignored then. */
export function nativeDragInFlight(): boolean {
  return nativeInFlight;
}

function endNativeDrag() {
  clearTimeout(clearTimer);
  clearTimer = undefined;
  nativeInFlight = false;
}

function clearAfter(ms: number) {
  clearTimeout(clearTimer);
  clearTimer = setTimeout(endNativeDrag, ms);
}

/**
 * Stage the files, then start the OS drag (copy mode). Failures are logged and
 * shown through `onnotice`. Nothing is started if the button was released while staging.
 */
export async function startNativeDrag(
  items: Entry[],
  source: Location,
  onnotice: (message: string) => void,
): Promise<void> {
  if (nativeInFlight || items.length === 0) return;
  nativeInFlight = true;
  let released = false;
  const onRelease = () => (released = true);
  window.addEventListener("pointerup", onRelease, { once: true });
  nativeDrag.staging = true;
  let started = false;
  try {
    if (tooLargeToStage(items, source)) {
      onnotice(TOO_LARGE_DRAG_NOTICE);
      return;
    }
    let paths: string[];
    try {
      paths = await api.dragStage(stageLocations(items, source));
    } catch (e) {
      console.error("native drag failed", e);
      onnotice(source.fs === "local" ? errorMessage(e) : REMOTE_DRAG_NOTICE);
      return;
    }
    if (!shouldStartStagedDrag({ released, paths })) return;
    const onEvent = new Channel<unknown>();
    onEvent.onmessage = (msg) => {
      if (isFinalDragResult(msg)) endNativeDrag();
      else clearAfter(UNUSABLE_RESULT_MS);
    };
    await invoke("plugin:drag|start_drag", {
      item: paths,
      image: DRAG_ICON,
      options: { mode: "copy" },
      onEvent,
    });
    started = true;
    clearAfter(NO_RESULT_MS);
  } catch (e) {
    console.error("native drag failed", e);
    onnotice(errorMessage(e));
  } finally {
    window.removeEventListener("pointerup", onRelease);
    nativeDrag.staging = false;
    if (!started) endNativeDrag();
  }
}
