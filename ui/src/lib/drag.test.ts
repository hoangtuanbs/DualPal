import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  drag,
  dragging,
  isOutsideWindow,
  NATIVE_DRAG_CAP,
  nativeDragInFlight,
  REMOTE_DRAG_NOTICE,
  remoteBytes,
  shouldStartNativeDrag,
  shouldStartStagedDrag,
  stageLocations,
  startNativeDrag,
  TOO_LARGE_DRAG_NOTICE,
  tooLargeToStage,
} from "./drag.svelte";
import { DRAG_ICON } from "./drag-icon";
import type { Entry, Location } from "./api";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(),
  // A plain stand-in: the real channel needs Tauri's IPC bridge.
  Channel: class {
    onmessage: (msg: unknown) => void = () => {};
  },
}));

describe("UI-UNIT-015 drag state transitions", () => {
  it("is not dragging until items are set, and Shift toggles move", () => {
    expect(dragging()).toBe(false);
    drag.items = [{ name: "a.txt", path: "/a.txt", kind: "file", symlink: false, size: 0, modifiedMs: null, createdMs: null, hidden: false, readonly: false, mode: null }];
    drag.from = 0;
    expect(dragging()).toBe(true);

    expect(drag.move).toBe(false);
    drag.move = true; // Shift held on drop
    expect(drag.move).toBe(true);
  });
});

const file = (path: string): Entry => ({ name: path.slice(1), path, kind: "file", symlink: false, size: 0, modifiedMs: null, createdMs: null, hidden: false, readonly: false, mode: null });

describe("drag out of the app", () => {
  it("is outside the window only past its edges", () => {
    expect(isOutsideWindow(0, 0, 800, 600)).toBe(false);
    expect(isOutsideWindow(799, 599, 800, 600)).toBe(false);
    expect(isOutsideWindow(-1, 10, 800, 600)).toBe(true);
    expect(isOutsideWindow(10, -1, 800, 600)).toBe(true);
    expect(isOutsideWindow(800, 10, 800, 600)).toBe(true);
    expect(isOutsideWindow(10, 600, 800, 600)).toBe(true);
  });

  it("starts a native drag only for a pane drag that left the window and is not in flight", () => {
    const base = { items: [file("/a")], from: 0, x: -5, y: 10, width: 800, height: 600, inFlight: false };
    expect(shouldStartNativeDrag(base)).toBe(true);
    expect(shouldStartNativeDrag({ ...base, x: 10 })).toBe(false);
    expect(shouldStartNativeDrag({ ...base, inFlight: true })).toBe(false);
    expect(shouldStartNativeDrag({ ...base, items: [] })).toBe(false);
    expect(shouldStartNativeDrag({ ...base, from: -1 })).toBe(false);
  });

  it("stages every dragged item on the source file system", () => {
    const items = [file("/a"), file("/b/c"), file("/d")];
    expect(stageLocations(items, { fs: "local", path: "/b" })).toEqual([
      { fs: "local", path: "/a" },
      { fs: "local", path: "/b/c" },
      { fs: "local", path: "/d" },
    ]);
  });
});

const REMOTE: Location = { fs: "conn-1", path: "/srv" };
const LOCAL: Location = { fs: "local", path: "/home" };
const MB = 1024 * 1024;

/** An entry of the given size, for the size cap. */
const sized = (path: string, size: number): Entry => ({ ...file(path), size });

type Event = { onmessage: (msg: unknown) => void };

/** The channel passed to the last start_drag call. */
function startDragChannel(): Event {
  const call = vi.mocked(invoke).mock.calls.find((c) => c[0] === "plugin:drag|start_drag");
  return (call![1] as { onEvent: Event }).onEvent;
}

const startCalls = () => vi.mocked(invoke).mock.calls.filter((c) => c[0] === "plugin:drag|start_drag");

describe("native drag from a pane", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation(async (cmd: string) => (cmd === "drag_stage" ? ["/tmp/dp/a.txt"] : undefined));
  });

  afterEach(() => {
    // Finish any drag a test left in flight, then restore real timers.
    if (nativeDragInFlight()) startDragChannel().onmessage({ result: "Cancel", cursorPos: { x: 0, y: 0 } });
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("starts the OS drag with the bare staged paths and copy mode", async () => {
    await startNativeDrag([file("/a.txt")], REMOTE, () => {});
    expect(invoke).toHaveBeenCalledWith("plugin:drag|start_drag", {
      item: ["/tmp/dp/a.txt"],
      image: DRAG_ICON,
      options: { mode: "copy" },
      onEvent: expect.anything(),
    });
    expect(startCalls()).toHaveLength(1);
  });

  it("shows a notice when staging fails on a server", async () => {
    vi.mocked(invoke).mockImplementation(async () => {
      throw new Error("not supported");
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    const onnotice = vi.fn();
    await startNativeDrag([file("/a.txt")], REMOTE, onnotice);
    expect(onnotice).toHaveBeenCalledWith(REMOTE_DRAG_NOTICE);
    expect(console.error).toHaveBeenCalled();
    expect(startCalls()).toHaveLength(0);
    expect(nativeDragInFlight()).toBe(false);
  });

  it("skips start_drag when the button is released while staging", async () => {
    let finish!: (paths: string[]) => void;
    vi.mocked(invoke).mockImplementation((cmd: string) =>
      cmd === "drag_stage" ? new Promise<string[]>((r) => (finish = r)) : Promise.resolve(undefined),
    );
    const pending = startNativeDrag([file("/a.txt")], REMOTE, () => {});
    window.dispatchEvent(new Event("pointerup"));
    finish(["/tmp/dp/a.txt"]);
    await pending;
    expect(startCalls()).toHaveLength(0);
    expect(nativeDragInFlight()).toBe(false);
  });

  it("decides to start only when the button is still down and paths exist", () => {
    expect(shouldStartStagedDrag({ released: false, paths: ["/x"] })).toBe(true);
    expect(shouldStartStagedDrag({ released: true, paths: ["/x"] })).toBe(false);
    expect(shouldStartStagedDrag({ released: false, paths: [] })).toBe(false);
  });

  it("refuses remote items over the size cap before staging", async () => {
    const big = [sized("/a", NATIVE_DRAG_CAP / 2 + 1), sized("/b", NATIVE_DRAG_CAP / 2)];
    expect(remoteBytes(big, REMOTE)).toBeGreaterThan(NATIVE_DRAG_CAP);
    expect(tooLargeToStage(big, REMOTE)).toBe(true);
    const onnotice = vi.fn();
    await startNativeDrag(big, REMOTE, onnotice);
    expect(onnotice).toHaveBeenCalledWith(TOO_LARGE_DRAG_NOTICE);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("counts only remote items toward the size cap", () => {
    const small = [sized("/a", MB), sized("/b", MB)];
    expect(tooLargeToStage([sized("/x", NATIVE_DRAG_CAP * 2)], LOCAL)).toBe(false);
    expect(remoteBytes([sized("/x", NATIVE_DRAG_CAP * 2)], LOCAL)).toBe(0);
    expect(tooLargeToStage(small, REMOTE)).toBe(false);
    expect(tooLargeToStage([sized("/a", NATIVE_DRAG_CAP)], REMOTE)).toBe(false);
  });

  it("ignores OS drops while its own drag is in flight, until the drag ends", async () => {
    await startNativeDrag([file("/a.txt")], REMOTE, () => {});
    expect(nativeDragInFlight()).toBe(true);
    startDragChannel().onmessage({ result: "Dropped", cursorPos: { x: 0, y: 0 } });
    expect(nativeDragInFlight()).toBe(false);
  });

  it("clears the in-flight flag after a short timeout when the result is unusable", async () => {
    vi.useFakeTimers();
    await startNativeDrag([file("/a.txt")], REMOTE, () => {});
    startDragChannel().onmessage({ unexpected: true });
    expect(nativeDragInFlight()).toBe(true);
    vi.advanceTimersByTime(2000);
    expect(nativeDragInFlight()).toBe(false);
  });
});
