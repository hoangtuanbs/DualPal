import { invoke, Channel } from "@tauri-apps/api/core";
import { api, type Entry, type Location } from "./api";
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

let nativeInFlight = false;

/** True while a native drag is being staged or started. */
export function nativeDragInFlight(): boolean {
  return nativeInFlight;
}

/** Stage the files, then start the OS drag (copy mode). Errors are logged, not shown. */
export async function startNativeDrag(items: Entry[], source: Location): Promise<void> {
  if (nativeInFlight || items.length === 0) return;
  nativeInFlight = true;
  try {
    const paths = await api.dragStage(stageLocations(items, source));
    await invoke("plugin:drag|start_drag", {
      item: { Files: paths },
      image: DRAG_ICON,
      options: { mode: "copy" },
      onEvent: new Channel(),
    });
  } catch (e) {
    console.error("native drag failed", e);
  } finally {
    nativeInFlight = false;
  }
}
