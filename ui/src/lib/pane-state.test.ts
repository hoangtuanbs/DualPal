import { beforeEach, describe, expect, it, vi } from "vitest";
import { PaneGroup, PaneState } from "./pane-state.svelte";
import { archiveListenerCount } from "./archives.svelte";
import { installMockBackend, tree } from "../../tests/mock-backend";
import { api, type Entry, type Location } from "./api";

const LOC: Location = { fs: "local", path: "/dir" };

const file = (name: string, size = 0, modifiedMs: number | null = null): Entry => ({
  name,
  path: `/dir/${name}`,
  kind: "file",
  symlink: false,
  size,
  modifiedMs,
  createdMs: null,
  hidden: name.startsWith("."),
  readonly: false,
  mode: null,
});

const dir = (name: string): Entry => ({ ...file(name), kind: "dir", size: 0 });

beforeEach(() => {
  installMockBackend();
});

async function pane(entries: Entry[], location = LOC): Promise<PaneState> {
  const p = new PaneState();
  await p.open(location, { entries });
  return p;
}

describe("UI-UNIT-009 PaneState.visible sorting", () => {
  it("sorts folders first, then names naturally and case-insensitively", async () => {
    const p = await pane([file("file2.txt"), dir("z"), file("a.txt"), dir("A"), file("file10.txt")]);
    expect(p.visible.map((e) => e.name)).toEqual(["A", "z", "a.txt", "file2.txt", "file10.txt"]);
  });

  it("sorts by size and modified, ascending and descending", async () => {
    const p = await pane([file("a.txt", 10, 5), file("b.txt", 5, 2), file("c.txt", 20, 8)]);
    p.setSort("size");
    expect(p.visible.map((e) => e.name)).toEqual(["b.txt", "a.txt", "c.txt"]);
    p.setSort("size"); // toggles descending
    expect(p.visible.map((e) => e.name)).toEqual(["c.txt", "a.txt", "b.txt"]);

    p.setSort("modified");
    expect(p.visible.map((e) => e.name)).toEqual(["b.txt", "a.txt", "c.txt"]);
  });

  it("sorts equal names case-insensitively, keeping a stable order", async () => {
    const p = await pane([file("a"), file("A")]);
    expect(p.visible.map((e) => e.name)).toEqual(["a", "A"]);
  });
});

describe("UI-UNIT-010 PaneState hidden filter", () => {
  it("hides dot files until showHidden", async () => {
    const p = await pane([file("shown.txt"), file(".secret")]);
    expect(p.visible.map((e) => e.name)).toEqual(["shown.txt"]);
    p.showHidden = true;
    expect(p.visible.map((e) => e.name)).toEqual([".secret", "shown.txt"]);
  });
});

describe("UI-UNIT-011 PaneState.targets", () => {
  it("is the cursor entry when nothing is marked, otherwise the marked ones", async () => {
    const p = await pane([file("a.txt"), file("b.txt"), file("c.txt")]);
    expect(p.targets.map((e) => e.name)).toEqual(["a.txt"]);

    p.toggle(p.visible[2]);
    expect(p.targets.map((e) => e.name)).toEqual(["c.txt"]);

    p.toggle(p.visible[0]);
    expect(p.targets.map((e) => e.name)).toEqual(["a.txt", "c.txt"]);
  });
});

describe("UI-UNIT-012 PaneState history", () => {
  it("back and forward move through the open history", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/inside.txt": "i" }));

    const p = new PaneState();
    await p.open(LOC); // lists /dir via the mock
    const sub = { fs: "local", path: "/dir/sub" };
    await p.open(sub);
    expect(p.location).toEqual(sub);
    expect(p.canBack).toBe(true);
    expect(p.canForward).toBe(false);

    await p.back();
    expect(p.location).toEqual(LOC);
    expect(p.canForward).toBe(true);

    await p.forward();
    expect(p.location).toEqual(sub);
  });
});

describe("UI-UNIT-013 PaneState folder disappears", () => {
  it("goes to the nearest existing parent", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/a/": "", "/a/b/": "", "/a/b/c/": "", "/a/keep.txt": "k" }));

    const deep = { fs: "local", path: "/a/b/c" };
    const p = new PaneState();
    await p.open(deep); // lists via the mock, which now has the tree
    expect(p.location).toEqual(deep);

    // The folder vanishes: /a/b/c and /a/b are gone, /a remains.
    mock.setTree("local", tree({ "/a/": "", "/a/keep.txt": "k" }));
    await p.refresh();
    expect(p.location).toEqual({ fs: "local", path: "/a" });
    expect(p.error).toBeNull();
  });
});

describe("UI-UNIT-014 PaneState.navigated hook", () => {
  it("fires after a folder opens", async () => {
    let fired: { from: Location | null; to: Location } | null = null;
    PaneState.navigated = (_pane, from, to) => {
      fired = { from, to };
    };
    try {
      const p = new PaneState();
      await p.open(LOC, { entries: [] });
      expect(fired).toEqual({ from: null, to: LOC });

      const sub = { fs: "local", path: "/dir/sub" };
      await p.open(sub, { entries: [] });
      expect(fired).toEqual({ from: LOC, to: sub });
    } finally {
      PaneState.navigated = null;
    }
  });
});

describe("PaneState helpers", () => {
  it("title is the last path segment", async () => {
    const p = await pane([file("a.txt")], { fs: "local", path: "/dir/sub" });
    expect(p.title).toBe("sub");
  });

  it("moveCursor clamps to the visible range", async () => {
    const p = await pane([file("a.txt"), file("b.txt"), file("c.txt")]);
    expect(p.current?.name).toBe("a.txt");
    p.moveCursor(5);
    expect(p.current?.name).toBe("c.txt");
    p.moveCursor(-10);
    expect(p.current?.name).toBe("a.txt");
  });

  it("selectWhere marks and unmarks matching names", async () => {
    const p = await pane([file("a.jpg"), file("b.jpg"), file("c.txt")]);
    p.selectWhere((n) => n.endsWith(".jpg"), true);
    expect(p.selected.size).toBe(2);
    p.selectWhere((n) => n === "a.jpg", false);
    expect(p.selected.size).toBe(1);
  });

  it("setSort toggles direction for the same key", async () => {
    const p = await pane([file("b.txt"), file("a.txt")]);
    expect(p.visible.map((e) => e.name)).toEqual(["a.txt", "b.txt"]);
    p.setSort("name"); // already "name", so this toggles to descending
    expect(p.visible.map((e) => e.name)).toEqual(["b.txt", "a.txt"]);
    p.setSort("name"); // toggle back to ascending
    expect(p.visible.map((e) => e.name)).toEqual(["a.txt", "b.txt"]);
  });

  it("clone copies the view settings", async () => {
    const p = await pane([file("a.txt")]);
    p.showHidden = true;
    p.setSort("size");
    const c = p.clone();
    expect(c.showHidden).toBe(true);
    expect(c.sortKey).toBe("size");
  });

  it("up navigates to the parent", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/x.txt": "x" }));
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir/sub" });
    await p.up();
    expect(p.location).toEqual({ fs: "local", path: "/dir" });
  });

  it("activate opens a folder and a file", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/a.txt": "a" }));
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });

    await p.activate(p.visible.find((e) => e.name === "sub")!);
    expect(p.location).toEqual({ fs: "local", path: "/dir/sub" });

    // A file is opened with its default app (open_file), not listed.
    await p.up();
    await p.activate(p.visible.find((e) => e.name === "a.txt")!);
    expect(mock.lastCall("open_file")).toEqual({ location: { fs: "local", path: "/dir/a.txt" }, editor: false });
  });
});

/** Let the pending folder size calls settle. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("Folder sizes", () => {
  it("calculates folders only, once per folder, and keeps the result", async () => {
    const mock = installMockBackend();
    mock.setTree(
      "local",
      tree({ "/dir/": "", "/dir/big/": "", "/dir/big/x.txt": "x".repeat(100), "/dir/small/": "", "/dir/small/y.txt": "y", "/dir/f.txt": "f" }),
    );
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });

    p.calculateSizes();
    expect([...p.sizing].sort()).toEqual(["/dir/big", "/dir/small"]);
    await settle();
    expect(p.sizing.size).toBe(0);
    expect(p.sizes.get("/dir/big")).toEqual({ bytes: 100, files: 1, folders: 0, skipped: 0 });
    expect(p.sizes.get("/dir/small")).toEqual({ bytes: 1, files: 1, folders: 0, skipped: 0 });
    expect(p.sizes.has("/dir/f.txt")).toBe(false);

    // Known folders are not calculated again.
    p.calculateSizes();
    expect(mock.calls("folder_size")).toHaveLength(2);
  });

  it("calculates just the folder given, and ignores files", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/x": "x", "/dir/f.txt": "f" }));
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });

    p.calculateSizes([p.visible.find((e) => e.name === "f.txt")!]);
    expect(mock.calls("folder_size")).toHaveLength(0);

    p.calculateSizes([p.visible.find((e) => e.name === "sub")!]);
    await settle();
    expect([...p.sizes.keys()]).toEqual(["/dir/sub"]);
  });

  it("sorts folders by their calculated size once known", async () => {
    installMockBackend().setTree(
      "local",
      tree({ "/dir/": "", "/dir/a/": "", "/dir/a/x": "x".repeat(500), "/dir/b/": "", "/dir/b/y": "y".repeat(10) }),
    );
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });
    p.setSort("size");
    expect(p.visible.map((e) => e.name)).toEqual(["a", "b"]);

    p.calculateSizes();
    await settle();
    expect(p.visible.map((e) => e.name)).toEqual(["b", "a"]);
    // The cursor was on "a" and follows it to its new row.
    expect(p.current?.name).toBe("a");
  });

  it("leaves links to folders out of the calculate-all, but sizes one when asked", async () => {
    const mock = installMockBackend();
    const link = { ...dir("link"), symlink: true };
    const p = await pane([dir("real"), link]);

    p.calculateSizes();
    expect(mock.calls("folder_size").map((c) => (c.location as Location).path)).toEqual(["/dir/real"]);

    p.calculateSizes([link]);
    expect(mock.calls("folder_size")).toHaveLength(2);
  });

  it("drops the sizes and cancels the calculations in flight when the pane navigates", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/x": "x", "/other/": "" }));
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });

    p.calculateSizes();
    expect(p.sizing.has("/dir/sub")).toBe(true);
    // An open with the listing already at hand resets the pane at once.
    void p.open({ fs: "local", path: "/other" }, { entries: [] });
    expect(p.sizing.size).toBe(0);
    expect(mock.calls("cancel_folder_size")).toHaveLength(1);

    await settle();
    expect(p.sizes.size).toBe(0);
  });

  it("discards the sizes when the folder is refreshed", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/x": "x" }));
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });
    p.calculateSizes();
    await settle();
    expect(p.sizes.size).toBe(1);

    await p.refresh();
    expect(p.sizes.size).toBe(0);
  });

  it("leaves a folder without a size when it cannot be read", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/x": "x" }));
    mock.failNext("folder_size", { kind: "permissionDenied", message: "permission denied: /dir/sub" });
    const p = new PaneState();
    await p.open({ fs: "local", path: "/dir" });
    p.calculateSizes();
    await settle();
    expect(p.sizing.size).toBe(0);
    expect(p.sizes.size).toBe(0);
  });
});

describe("UI-UNIT-018 PaneState quick filter", () => {
  it("shows only the names that match, and visible follows the filter", async () => {
    const p = await pane([file("Report.pdf"), file("notes.txt"), dir("reports")]);
    p.setFilter("rep");
    expect(p.visible.map((e) => e.name)).toEqual(["reports", "Report.pdf"]);
    expect(p.listed.length).toBe(3);

    p.setFilter("*.txt");
    expect(p.visible.map((e) => e.name)).toEqual(["notes.txt"]);

    p.setFilter("");
    expect(p.visible.length).toBe(3);
  });

  it("keeps the cursor on the same entry when it is still shown", async () => {
    const p = await pane([file("a.txt"), file("b.txt"), file("c.txt")]);
    p.moveCursor(2);
    expect(p.current?.name).toBe("c.txt");
    p.setFilter("c");
    expect(p.current?.name).toBe("c.txt");
    expect(p.cursor).toBe(0);
  });

  it("moves the cursor to the first shown entry when its own entry is hidden", async () => {
    const p = await pane([file("a.txt"), file("b.txt")]);
    p.moveCursor(1);
    p.setFilter("a");
    expect(p.current?.name).toBe("a.txt");
  });

  it("unmarks marked entries that the filter hides, so operations skip them", async () => {
    const p = await pane([file("a.txt"), file("b.txt"), file("c.jpg")]);
    p.toggle(p.visible[0]); // a.txt
    p.toggle(p.visible[2]); // c.jpg
    p.setFilter("*.txt");
    expect(p.selected.size).toBe(1);
    expect(p.targets.map((e) => e.name)).toEqual(["a.txt"]);
    p.setFilter("");
    expect(p.targets.map((e) => e.name)).toEqual(["a.txt"]);
  });

  it("closeFilter clears the text and hides the bar", async () => {
    const p = await pane([file("a.txt"), file("b.txt")]);
    p.openFilter();
    expect(p.filterOpen).toBe(true);
    p.setFilter("b");
    p.closeFilter();
    expect(p.filter).toBe("");
    expect(p.filterOpen).toBe(false);
    expect(p.visible.length).toBe(2);
  });

  it("is cleared when the pane opens another folder", async () => {
    const p = await pane([file("a.txt"), file("b.txt")]);
    p.openFilter();
    p.setFilter("a");
    await p.open({ fs: "local", path: "/dir/sub" }, { entries: [file("x.txt")] });
    expect(p.filter).toBe("");
    expect(p.filterOpen).toBe(false);
    expect(p.visible.map((e) => e.name)).toEqual(["x.txt"]);
  });

  it("keeps the filter across a refresh of the same folder", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/a.txt": "a", "/dir/b.jpg": "b" }));
    const p = new PaneState();
    await p.open(LOC);
    p.setFilter("*.txt");
    p.toggle(p.visible[0]);
    mock.setTree("local", tree({ "/dir/": "", "/dir/a.txt": "a", "/dir/b.jpg": "b", "/dir/c.txt": "c" }));
    await p.refresh();
    expect(p.filter).toBe("*.txt");
    expect(p.visible.map((e) => e.name)).toEqual(["a.txt", "c.txt"]);
    expect(p.selected.size).toBe(1);
  });
});

describe("closing a tab", () => {
  it("stops the closed pane listening for closed archives", () => {
    const g = new PaneGroup(new PaneState());
    const before = archiveListenerCount();
    g.newTab(new PaneState());
    expect(archiveListenerCount()).toBe(before + 1);
    g.closeTab(1);
    expect(archiveListenerCount()).toBe(before);
  });
});

describe("Group by date", () => {
  const day = 24 * 3600 * 1000;
  const now = Date.now();
  const entries = () => [
    file("today.txt", 1, now - 60_000),
    file("old.txt", 1, new Date(2000, 0, 1).getTime()),
    file("nodate.txt", 1, null),
    file("today2.txt", 1, now - 120_000),
    file("ancient.txt", 1, new Date(1999, 0, 1).getTime()),
  ];

  it("groups newest first and sorts newest first inside each group", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    expect(p.sections.map((s) => s.label)).toEqual(["Today", "A long time ago", "Date unknown"]);
    expect(p.visible.map((e) => e.name)).toEqual(["today.txt", "today2.txt", "old.txt", "ancient.txt", "nodate.txt"]);
    expect(p.sections.map((s) => s.start)).toEqual([0, 2, 4]);
  });

  it("puts oldest groups first when sorted oldest first, with unknown dates last", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    p.setSort("modified"); // now ascending
    expect(p.sections.map((s) => s.label)).toEqual(["A long time ago", "Today", "Date unknown"]);
  });

  it("collapsing hides a group's entries, drops their marks and keeps the cursor on its entry", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    p.cursor = 2; // old.txt
    p.selected.add("/dir/today.txt");
    p.selected.add("/dir/old.txt");
    p.toggleGroup("today");
    expect(p.visible.map((e) => e.name)).toEqual(["old.txt", "ancient.txt", "nodate.txt"]);
    expect(p.current?.name).toBe("old.txt");
    expect([...p.selected]).toEqual(["/dir/old.txt"]);
    expect(p.sections.map((s) => s.start)).toEqual([0, 0, 2]);
    // The summary still counts the folded entries.
    expect(p.filtered).toHaveLength(5);

    p.toggleGroup("today");
    expect(p.visible).toHaveLength(5);
    expect(p.current?.name).toBe("old.txt");
  });

  it("collapses and expands every group", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    p.toggleAllGroups(true);
    expect(p.visible).toEqual([]);
    expect(p.current).toBeUndefined();
    p.toggleAllGroups(false);
    expect(p.visible).toHaveLength(5);
  });

  it("works with the quick filter", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    p.setFilter("today*");
    expect(p.sections.map((s) => s.label)).toEqual(["Today"]);
  });

  it("is kept by new tabs", async () => {
    const p = await pane(entries());
    p.setGroupByDate(true);
    p.toggleGroup("older");
    const q = p.clone(null);
    expect(q.groupByDate).toBe(true);
    expect(q.collapsed.has("older")).toBe(true);
  });

  it("moves ↑/↓ by column through the groups in the icon grid", async () => {
    // Today: 5 entries, a long time ago: 2.
    const list = [0, 1, 2, 3, 4].map((i) => file(`t${i}`, 1, now - (i + 1) * 1000));
    list.push(file("o0", 1, now - 9000 * day), file("o1", 1, now - 9001 * day));
    const p = await pane(list);
    p.setGroupByDate(true);
    p.view = "icons";
    p.columns = 3;
    p.cursor = 1; // t1, column 2
    p.moveRow(1);
    expect(p.current?.name).toBe("t4");
    p.moveRow(1); // into the next group, same column
    expect(p.current?.name).toBe("o1");
    p.moveRow(1); // nowhere further down
    expect(p.current?.name).toBe("o1");
    p.moveRow(-1); // up into the last row of Today, same column
    expect(p.current?.name).toBe("t4");
    p.cursor = 2; // t2, column 3
    p.moveRow(1); // the row below is shorter: its last item
    expect(p.current?.name).toBe("t4");
    p.view = "list";
    p.moveRow(1);
    expect(p.current?.name).toBe("o0");
  });
});

describe("UI-UNIT-017 PaneState back and forward", () => {
  const at = (path: string): Location => ({ fs: "local", path });
  /** A mock tree with these folders, so that back and forward can list them. */
  const folders = (...names: string[]) => tree(Object.fromEntries(names.map((n) => [`${n}/`, ""])));

  it("pushes on every folder change, and a new navigation clears forward", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a", "/b", "/c", "/d"));
    const p = new PaneState();
    await p.open(at("/a"));
    await p.open(at("/b"));
    await p.open(at("/c"));

    await p.back();
    expect(p.location).toEqual(at("/b"));
    await p.back();
    expect(p.location).toEqual(at("/a"));
    expect(p.canForward).toBe(true);

    await p.forward();
    expect(p.location).toEqual(at("/b"));

    // Going somewhere new drops what was ahead.
    await p.open(at("/d"));
    expect(p.canForward).toBe(false);
    await p.back();
    expect(p.location).toEqual(at("/b"));
  });

  it("opening the folder already shown records nothing", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a"));
    const p = new PaneState();
    await p.open(at("/a"));
    await p.open(at("/a"));
    expect(p.canBack).toBe(false);
  });

  it("keeps at most 100 folders back", async () => {
    const mock = installMockBackend();
    const names = Array.from({ length: 105 }, (_, i) => `/f${i}`);
    mock.setTree("local", folders(...names));
    const p = new PaneState();
    for (const n of names) await p.open(at(n));

    // f0..f104 were visited: the 104 before the current folder are kept, the oldest four dropped.
    for (let i = 0; i < 100; i++) await p.back();
    expect(p.location).toEqual(at("/f4"));
    expect(p.canBack).toBe(false);
  });

  it("puts the cursor back on the item it left, going back and forward", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/p", "/p/x", "/p/y", "/p/z"));
    const p = new PaneState();
    await p.open(at("/p"));
    p.cursor = 1; // "y"
    await p.open(at("/p/y"));
    p.cursor = 0;

    await p.back();
    expect(p.location).toEqual(at("/p"));
    expect(p.current?.name).toBe("y");

    await p.forward();
    expect(p.location).toEqual(at("/p/y"));
  });

  it("skips a folder that no longer exists, with a notice", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a", "/b", "/c"));
    const p = new PaneState();
    await p.open(at("/a"));
    await p.open(at("/b"));
    await p.open(at("/c"));
    mock.setTree("local", folders("/a", "/c")); // /b is gone

    await p.back();
    expect(p.location).toEqual(at("/a"));
    expect(p.error).toBeNull();
    expect(p.notice).toContain("“b”");
    expect(p.canBack).toBe(false);

    // Forward goes to where the pane was, not to the skipped folder.
    await p.forward();
    expect(p.location).toEqual(at("/c"));
    expect(p.notice).toBeNull();
  });

  it("skips a folder on a server that is no longer connected", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a"));
    const server: Location = { fs: "conn:box", path: "/srv" };
    const real = api.listDir;
    vi.spyOn(api, "listDir").mockImplementation((loc: Location) =>
      loc.fs === "conn:box" ? Promise.reject({ kind: "unknownFileSystem", message: "unknown file system: conn:box" }) : real(loc),
    );
    try {
      const p = new PaneState();
      await p.open(server, { entries: [] });
      await p.open(at("/a"));

      await p.back();
      expect(p.location).toEqual(at("/a"));
      expect(p.notice).toContain("“srv”");
      expect(p.canBack).toBe(false);
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("keeps a folder that fails for another reason, and shows that error", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a", "/b", "/c"));
    const real = api.listDir;
    let denied = false;
    vi.spyOn(api, "listDir").mockImplementation((loc: Location) =>
      denied && loc.path === "/b"
        ? Promise.reject({ kind: "permissionDenied", message: "permission denied: /b" })
        : real(loc),
    );
    try {
      const p = new PaneState();
      await p.open(at("/a"));
      await p.open(at("/b"));
      await p.open(at("/c"));
      denied = true;

      await p.back();
      expect(p.location).toEqual(at("/c"));
      expect(p.error).toBe("permission denied: /b");
      expect(p.notice).toBeNull();

      // Once it can be read again, back still goes there.
      denied = false;
      await p.back();
      expect(p.location).toEqual(at("/b"));
      expect(p.error).toBeNull();
      await p.back();
      expect(p.location).toEqual(at("/a"));
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("stops going back when the user opens another folder meanwhile", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a", "/b", "/c", "/d"));
    const real = api.listDir;
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    let hold = false;
    vi.spyOn(api, "listDir").mockImplementation(async (loc: Location) => {
      if (hold && loc.path === "/b") {
        await held;
        throw { kind: "notFound", message: "not found: /b" };
      }
      return real(loc);
    });
    try {
      const p = new PaneState();
      await p.open(at("/a"));
      await p.open(at("/b"));
      await p.open(at("/c"));
      hold = true;

      const step = p.back();
      await p.open(at("/d")); // the user picks a folder while /b is still loading
      release();
      await step;
      expect(p.location).toEqual(at("/d"));
      expect(p.notice).toBeNull();
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("serializes quick repeats so that each step lands in turn", async () => {
    const mock = installMockBackend();
    mock.setTree("local", folders("/a", "/b", "/c"));
    const p = new PaneState();
    await p.open(at("/a"));
    await p.open(at("/b"));
    await p.open(at("/c"));

    await Promise.all([p.back(), p.back()]);
    expect(p.location).toEqual(at("/a"));
    expect(p.canBack).toBe(false);
  });
});

describe("UI-UNIT-052 PaneState search results", () => {
  const found = (path: string, kind: "file" | "dir" = "file"): Entry => ({
    ...file(path.slice(path.lastIndexOf("/") + 1)),
    path,
    kind,
  });

  it("shows matches with their path below the folder searched and leaves with Backspace", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/a.txt": "", "/dir/sub/": "", "/dir/sub/b.txt": "x" }));
    const p = await pane([file("a.txt"), dir("sub")]);
    p.showResults(LOC, "b", [found("/dir/sub/b.txt"), found("/dir/a.txt")], 7);
    expect(p.results).toEqual({ base: LOC, label: "b", search: 7 });
    expect(p.title).toBe("Search: b");
    expect(p.visible.map((e) => p.displayName(e))).toEqual(["a.txt", "sub/b.txt"]);
    // Operations use each entry's real location.
    p.cursor = 1;
    expect(p.targets.map((e) => ({ fs: p.location!.fs, path: e.path }))).toEqual([{ fs: "local", path: "/dir/sub/b.txt" }]);

    // Later matches of the same search join in; others are ignored.
    p.addResults(7, [found("/dir/sub/c.txt"), found("/dir/a.txt")]);
    p.addResults(8, [found("/dir/zzz.txt")]);
    expect(p.entries.map((e) => e.path)).toEqual(["/dir/sub/b.txt", "/dir/a.txt", "/dir/sub/c.txt"]);

    await p.up();
    expect(p.results).toBeNull();
    expect(p.location).toEqual(LOC);
    expect(p.visible.map((e) => e.name)).toEqual(["sub", "a.txt"]);
  });

  it("Back returns to where the pane was; opening a folder leaves the results", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/elsewhere/": "" }));
    const p = await pane([file("a.txt")], { fs: "local", path: "/elsewhere" });
    p.showResults(LOC, "x", [found("/dir/sub", "dir")], 1);
    expect(p.canBack).toBe(true);
    await p.activate(p.visible[0]);
    expect(p.results).toBeNull();
    expect(p.location).toEqual({ fs: "local", path: "/dir/sub" });
  });

  it("refresh drops matches that are gone and shows hidden matches", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/.keep": "x", "/dir/b.txt": "new content" }));
    const p = await pane([]);
    expect(p.showHidden).toBe(false);
    p.showResults(LOC, "x", [found("/dir/.keep"), found("/dir/b.txt"), found("/dir/gone.txt")], 2);
    p.selected.add("/dir/gone.txt");
    expect(p.visible).toHaveLength(3);
    await p.refresh();
    expect(p.entries.map((e) => e.path)).toEqual(["/dir/.keep", "/dir/b.txt"]);
    expect(p.entries[1].size).toBe("new content".length);
    expect(p.selected.size).toBe(0);
    expect(p.results).not.toBeNull();
  });

  it("Show in Folder opens the folder holding a match with it under the cursor", async () => {
    const mock = installMockBackend();
    mock.setTree("local", tree({ "/dir/": "", "/dir/sub/": "", "/dir/sub/a.txt": "", "/dir/sub/b.txt": "" }));
    const p = await pane([]);
    p.showResults(LOC, "b", [found("/dir/sub/b.txt")], 3);
    await p.showInFolder(p.visible[0]);
    expect(p.results).toBeNull();
    expect(p.location).toEqual({ fs: "local", path: "/dir/sub" });
    expect(p.current?.name).toBe("b.txt");
  });
});
