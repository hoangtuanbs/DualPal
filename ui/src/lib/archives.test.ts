import { beforeEach, describe, expect, it, vi } from "vitest";
import { PaneState } from "./pane-state.svelte";
import { archiveCrumbs, archiveStem, isArchiveName, isSingleCompressed, openArchive, openArchives, releaseArchives, setArchivePasswordPrompt, setShownLocations } from "./archives.svelte";
import { defaultScenario, installMockBackend, tree, type MockHandle } from "../../tests/mock-backend";
import type { Location } from "./api";

const HOME: Location = { fs: "local", path: "/home/user" };

let mock: MockHandle;
let panes: PaneState[] = [];

beforeEach(() => {
  const s = defaultScenario();
  s.trees.local = tree({
    "/home/user/": "",
    "/home/user/a.txt": "a",
    "/home/user/pack.zip": "zip-bytes",
    "/home/user/broken.zip": "junk",
  });
  s.archives = {
    "/home/user/pack.zip": tree({ "/docs/": "", "/docs/inner.txt": "inside", "/top.txt": "t", "/nested.tar": "tar-bytes" }),
    "/nested.tar": tree({ "/deep.txt": "deep" }),
  };
  mock = installMockBackend(s);
  for (const id of [...openArchives.keys()]) openArchives.delete(id);
  panes = [];
  setShownLocations(() => panes.map((p) => p.location));
});

async function paneAt(loc: Location): Promise<PaneState> {
  const p = new PaneState();
  panes.push(p);
  await p.open(loc);
  return p;
}

const entry = (p: PaneState, name: string) => p.visible.find((e) => e.name === name)!;

describe("UI-UNIT-019 archive names", () => {
  it("knows which files open as folders", () => {
    const yes = ["a.zip", "B.ZIP", "a.tar", "a.tar.gz", "a.tgz", "a.tar.bz2", "a.tbz2", "a.tar.xz", "a.txz", "a.7z"];
    yes.push("a.tar.zst", "a.tzst", "a.rar", "A.RAR", "a.gz", "log.txt.bz2", "a.xz", "a.zst");
    for (const n of yes) expect(isArchiveName(n), n).toBe(true);
    for (const n of [".zip", "zip", ".gz", "a.txt", "a.gzip"]) expect(isArchiveName(n), n).toBe(false);
    expect(archiveStem("photos.tar.gz")).toBe("photos");
    expect(archiveStem("x.7z")).toBe("x");
    expect(archiveStem("site.tar.zst")).toBe("site");
    expect(archiveStem("notes.txt.gz")).toBe("notes.txt");
    expect(isSingleCompressed("notes.txt.gz")).toBe(true);
    expect(isSingleCompressed("a.ZST")).toBe(true);
    expect(isSingleCompressed("site.tar.gz")).toBe(false);
    expect(isSingleCompressed("a.zip")).toBe(false);
  });
});

describe("UI-UNIT-020 entering and leaving archives", () => {
  it("Enter on an archive opens it as a folder; up at its top goes back onto it", async () => {
    const p = await paneAt(HOME);
    await p.activate(entry(p, "pack.zip"));
    expect(mock.lastCall("open_archive")).toEqual({ location: { fs: "local", path: "/home/user/pack.zip" }, request: expect.any(Number) });
    expect(mock.calls("open_file")).toHaveLength(0);
    expect(p.location?.fs).toMatch(/^archive:/);
    expect(p.location?.path).toBe("/");
    expect(p.inArchive).toBe(true);
    expect(p.visible.map((e) => e.name)).toEqual(["docs", "nested.tar", "top.txt"]);
    expect(p.title).toBe("pack.zip");

    await p.activate(entry(p, "docs"));
    expect(p.location?.path).toBe("/docs");
    await p.up();
    expect(p.location?.path).toBe("/");
    const fsId = p.location!.fs;
    await p.up();
    expect(p.location).toEqual(HOME);
    expect(p.current?.name).toBe("pack.zip");
    // Left behind: the archive is closed and dropped from the history.
    expect(mock.lastCall("close_archive")).toEqual({ fsId });
    expect(openArchives.size).toBe(0);
    expect(p.canBack).toBe(true);
    await p.back();
    expect(p.location).toEqual(HOME);
  });

  it("an archive another pane shows stays open", async () => {
    const left = await paneAt(HOME);
    await left.activate(entry(left, "pack.zip"));
    const right = await paneAt(left.location!);
    await left.up();
    expect(mock.calls("close_archive")).toHaveLength(0);
    right.location = HOME;
    releaseArchives();
    expect(mock.calls("close_archive")).toHaveLength(1);
  });

  it("swapping panes keeps the archive the other pane is entering", async () => {
    const left = await paneAt(HOME);
    await left.activate(entry(left, "pack.zip"));
    const inside = left.location!;
    const right = await paneAt(HOME);
    await Promise.all([left.open(HOME), right.open(inside)]);
    expect(right.location).toEqual(inside);
    expect(mock.calls("close_archive")).toHaveLength(0);
    expect(openArchives.has(inside.fs)).toBe(true);
  });

  it("an archive inside an archive returns into the outer one", async () => {
    const p = await paneAt(HOME);
    await p.activate(entry(p, "pack.zip"));
    const outer = p.location!.fs;
    await p.activate(entry(p, "nested.tar"));
    expect(p.visible.map((e) => e.name)).toEqual(["deep.txt"]);
    expect(openArchives.size).toBe(2);
    await p.up();
    expect(p.location).toEqual({ fs: outer, path: "/" });
    expect(p.current?.name).toBe("nested.tar");
    expect(openArchives.size).toBe(1);
  });

  it("a damaged archive shows an error and stays put", async () => {
    const p = await paneAt(HOME);
    await p.activate(entry(p, "broken.zip"));
    expect(p.location).toEqual(HOME);
    expect(p.error).toContain("damaged");
  });

  it("crumbs lead from the folder holding the archive", async () => {
    const p = await paneAt(HOME);
    await p.activate(entry(p, "pack.zip"));
    const fs = p.location!.fs;
    const outer = (l: Location) =>
      ["/", ...l.path.split("/").filter(Boolean)].map((name, i, all) => ({
        name,
        loc: { fs: l.fs, path: i === 0 ? "/" : "/" + all.slice(1, i + 1).join("/") },
      }));
    const crumbs = archiveCrumbs({ fs, path: "/docs" }, outer)!;
    expect(crumbs.map((c) => c.name)).toEqual(["/", "home", "user", "pack.zip", "docs"]);
    expect(crumbs[2].loc).toEqual({ fs: "local", path: "/home/user" });
    expect(crumbs[3].loc).toEqual({ fs, path: "/" });
    expect(archiveCrumbs(HOME, outer)).toBeNull();
  });
});

describe("UI-UNIT-021 password-protected archives", () => {
  const LOCKED: Location = { fs: "local", path: "/home/user/locked.zip" };

  beforeEach(() => {
    const s = defaultScenario();
    s.trees.local = tree({ "/home/user/": "", "/home/user/locked.zip": "zip-bytes" });
    s.archives = { "/home/user/locked.zip": tree({ "/secret.txt": "shh" }) };
    s.archivePasswords = { "/home/user/locked.zip": "open sesame" };
    mock = installMockBackend(s);
  });

  it("asks for the password, again after a wrong one, and opens with the right one", async () => {
    const asked: [string, boolean][] = [];
    const answers = ["wrong", "open sesame"];
    setArchivePasswordPrompt(async (name, wrong) => {
      asked.push([name, wrong]);
      return answers.shift() ?? null;
    });
    const a = await openArchive(LOCKED, "locked.zip");
    expect(asked).toEqual([["locked.zip", false], ["locked.zip", true]]);
    expect(openArchives.get(a.fsId)?.name).toBe("locked.zip");
    // The password is sent with the request that opened it, and only there.
    const sent = mock.calls("open_archive").map((c) => c.password);
    expect(sent).toEqual([undefined, "wrong", "open sesame"]);
  });

  it("opens nothing when the person cancels the prompt", async () => {
    setArchivePasswordPrompt(async () => null);
    await expect(openArchive(LOCKED, "locked.zip")).rejects.toMatchObject({ kind: "cancelled" });
    expect(openArchives.size).toBe(0);
    expect(mock.calls("open_archive")).toHaveLength(1);
  });

  it("every attempt uses one request id, and cancelling the prompt releases it", async () => {
    const answers = ["wrong", null];
    setArchivePasswordPrompt(async () => answers.shift() ?? null);
    await expect(openArchive(LOCKED, "locked.zip")).rejects.toMatchObject({ kind: "cancelled" });
    const requests = mock.calls("open_archive").map((c) => c.request);
    expect(requests).toHaveLength(2);
    expect(new Set(requests).size).toBe(1);
    const cancelled = mock.calls("cancel_open_archive").map((c) => c.request);
    expect(cancelled).toEqual([requests[0]]);
  });
});

describe("UI-UNIT-022 several locked archives at once", () => {
  const FIRST: Location = { fs: "local", path: "/home/user/first.zip" };
  const SECOND: Location = { fs: "local", path: "/home/user/second.zip" };

  beforeEach(() => {
    const s = defaultScenario();
    s.trees.local = tree({ "/home/user/": "", "/home/user/first.zip": "zip-bytes", "/home/user/second.zip": "zip-bytes" });
    s.archives = { "/home/user/first.zip": tree({ "/one.txt": "1" }), "/home/user/second.zip": tree({ "/two.txt": "2" }) };
    s.archivePasswords = { "/home/user/first.zip": "pw-one", "/home/user/second.zip": "pw-two" };
    mock = installMockBackend(s);
  });

  /** A prompt that waits for the test to answer it, recording how many are open at once. */
  function manualPrompts() {
    const shown: { name: string; answer: (v: string | null) => void }[] = [];
    let open = 0;
    let most = 0;
    setArchivePasswordPrompt(
      (name) =>
        new Promise((resolve) => {
          open++;
          most = Math.max(most, open);
          shown.push({
            name,
            answer: (v) => {
              open--;
              resolve(v);
            },
          });
        }),
    );
    return { shown, most: () => most };
  }

  it("two locked archives requested at once are both prompted for, one at a time, and both open", async () => {
    const prompts = manualPrompts();
    const a = openArchive(FIRST, "first.zip");
    const b = openArchive(SECOND, "second.zip");
    await vi.waitFor(() => expect(prompts.shown).toHaveLength(1));
    expect(prompts.shown[0].name).toBe("first.zip");
    prompts.shown[0].answer("pw-one");
    await vi.waitFor(() => expect(prompts.shown).toHaveLength(2));
    expect(prompts.shown[1].name).toBe("second.zip");
    prompts.shown[1].answer("pw-two");
    const [opened1, opened2] = await Promise.all([a, b]);
    expect(opened1.name).toBe("first.zip");
    expect(opened2.name).toBe("second.zip");
    expect(prompts.most()).toBe(1);
    expect(openArchives.size).toBe(2);
  });

  it("cancelling the first prompt rejects only its archive; the second still prompts and opens", async () => {
    const prompts = manualPrompts();
    const a = openArchive(FIRST, "first.zip");
    const b = openArchive(SECOND, "second.zip");
    await vi.waitFor(() => expect(prompts.shown).toHaveLength(1));
    prompts.shown[0].answer(null);
    await expect(a).rejects.toMatchObject({ kind: "cancelled" });
    await vi.waitFor(() => expect(prompts.shown).toHaveLength(2));
    expect(prompts.shown[1].name).toBe("second.zip");
    prompts.shown[1].answer("pw-two");
    expect((await b).name).toBe("second.zip");
    expect(openArchives.size).toBe(1);
  });
});
