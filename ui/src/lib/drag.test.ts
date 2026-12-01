import { describe, expect, it } from "vitest";
import { drag, dragging, isOutsideWindow, shouldStartNativeDrag, stageLocations } from "./drag.svelte";
import type { Entry } from "./api";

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
