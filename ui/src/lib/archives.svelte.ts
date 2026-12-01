// Archives (zip, tar, tar.gz, tar.bz2, tar.xz, tar.zst, 7z, rar) and single
// compressed files (.gz, .bz2, .xz, .zst) opened as folders.
//
// The backend registers each open archive as a read-only file system with
// an id like "archive:…". This module remembers where each one came from,
// so that leaving its top returns to the folder holding it, and closes the
// archives no pane shows any more (which removes their temporary files).

import { SvelteMap } from "svelte/reactivity";
import { api, errorKind, type Location, type OpenedArchive } from "./api";
import { fsNames } from "./fs-names.svelte";

/** Open archives, by file system id. */
export const openArchives = new SvelteMap<string, OpenedArchive>();

const EXT = String.raw`tar\.gz|tar\.bz2|tar\.xz|tar\.zst|tgz|tbz2|tbz|txz|tzst|zip|tar|7z|rar|gz|bz2|xz|zst`;
const ARCHIVE = new RegExp(String.raw`^(.+?)\.(${EXT})$`, "i");
/** Single compressed files: `notes.txt.gz` holds just `notes.txt`. */
const SINGLE = /^(.+?)\.(gz|bz2|xz|zst)$/i;

/** Whether a file with this name opens as a folder. */
export function isArchiveName(name: string): boolean {
  return ARCHIVE.test(name);
}

/** The name without its archive extension: the folder "Extract Here" creates. */
export function archiveStem(name: string): string {
  const m = ARCHIVE.exec(name);
  return m ? m[1] : name;
}

/** Whether `name` is one compressed file rather than an archive of many
 *  (`notes.txt.gz`, but not `site.tar.gz`). */
export function isSingleCompressed(name: string): boolean {
  return SINGLE.test(name) && !/\.tar\.[^.]+$/i.test(name);
}

/** Whether `fs` is the inside of an archive. */
export function isArchiveFs(fs: string | undefined | null): boolean {
  return !!fs && fs.startsWith("archive:");
}

/** The archive being opened, with download or unpack progress. */
export const opening = $state<{
  current: { request: number; name: string; phase: string | null; done: number; total: number } | null;
}>({ current: null });

let nextRequest = 1;

/** Asks for the password of the archive `name`; `wrong` after a wrong one.
 *  Resolves to the password, or to null when the person cancels. Set by the app. */
let askPassword: (name: string, wrong: boolean) => Promise<string | null> = async () => null;

export function setArchivePasswordPrompt(f: (name: string, wrong: boolean) => Promise<string | null>) {
  askPassword = f;
}

/** Prompts are shown one at a time: each waits for the prompts asked before
 *  it, so a prompt is never replaced while its caller still waits for it. */
let promptQueue: Promise<unknown> = Promise.resolve();

function askQueued(name: string, wrong: boolean): Promise<string | null> {
  const run = promptQueue.then(() => askPassword(name, wrong));
  promptQueue = run.catch(() => null);
  return run;
}

/** Open the archive file at `source` and remember it. When the archive is
 *  password-protected, asks for the password and tries again, until it is
 *  right or the person cancels (the error then has kind "cancelled"). */
export async function openArchive(source: Location, name: string): Promise<OpenedArchive> {
  // One request id for every attempt: the backend keeps the download under it
  // while the prompt is open, so a retry reuses it instead of downloading again.
  const request = nextRequest++;
  let password: string | undefined;
  for (;;) {
    try {
      return await openWith(source, name, request, password);
    } catch (e) {
      const kind = errorKind(e);
      if (kind !== "passwordRequired" && kind !== "wrongPassword") {
        api.cancelOpenArchive(request).catch(() => {});
        throw e;
      }
      password = (await askQueued(name, kind === "wrongPassword")) ?? undefined;
      if (password === undefined) {
        api.cancelOpenArchive(request).catch(() => {});
        throw { kind: "cancelled", message: "Cancelled" };
      }
    }
  }
}

/** One attempt to open the archive under `request`, with `password` when given. */
async function openWith(source: Location, name: string, request: number, password: string | undefined): Promise<OpenedArchive> {
  opening.current = { request, name, phase: null, done: 0, total: 0 };
  const unlisten = await api
    .onArchiveProgress((p) => {
      if (opening.current?.request === p.request) opening.current = { ...opening.current, ...p };
    })
    .catch(() => undefined);
  try {
    const a = await api.openArchive(source, request, password);
    openArchives.set(a.fsId, a);
    fsNames[a.fsId] = a.name;
    return a;
  } finally {
    unlisten?.();
    if (opening.current?.request === request) opening.current = null;
  }
}

/** Stop opening the archive (a download or unpack in progress). */
export function cancelOpening() {
  const r = opening.current?.request;
  if (r != null) api.cancelOpenArchive(r).catch(() => {});
}

/** Forget an archive and let the backend close it once nothing uses it. */
export function closeArchive(fsId: string) {
  if (!openArchives.delete(fsId)) return;
  delete fsNames[fsId];
  for (const f of forgetters) f(fsId);
  api.closeArchive(fsId).catch(() => {});
}

/** Where every pane is (all tabs of both sides); set by the app. */
let shown: () => (Location | null)[] = () => [];
/** Called with each closed archive, so panes can drop it from their history. */
const forgetters = new Set<(fsId: string) => void>();

export function setShownLocations(f: () => (Location | null)[]) {
  shown = f;
}

export function onArchiveClosed(f: (fsId: string) => void): () => void {
  forgetters.add(f);
  return () => forgetters.delete(f);
}

/** How many panes listen for closed archives (for tests). */
export function archiveListenerCount(): number {
  return forgetters.size;
}

/** Where panes are going: listings still loading (Swap Panes, a new tab). */
const incoming: Location[] = [];

/** Count `loc` as shown while a pane lists it; call the result when done. */
export function holdLocation(loc: Location): () => void {
  incoming.push(loc);
  return () => {
    const i = incoming.indexOf(loc);
    if (i >= 0) incoming.splice(i, 1);
  };
}

/** Close the archives that no pane shows or is going to. An archive holding
 *  a shown archive (a zip inside a zip) stays open, since leaving goes back
 *  into it. */
export function releaseArchives() {
  const used = new Set<string>();
  for (const loc of [...shown(), ...incoming]) {
    let fs = loc?.fs;
    while (fs && openArchives.has(fs) && !used.has(fs)) {
      used.add(fs);
      fs = openArchives.get(fs)!.source.fs;
    }
  }
  for (const id of [...openArchives.keys()]) if (!used.has(id)) closeArchive(id);
}

/** Path crumbs for a location inside an archive: the folders holding the
 *  archive (from `outer`, the crumbs of its source), then the archive
 *  itself, then the folders inside it. */
export function archiveCrumbs(
  loc: Location,
  outer: (source: Location) => { name: string; loc: Location }[],
): { name: string; loc: Location }[] | null {
  const a = openArchives.get(loc.fs);
  if (!a) return null;
  // The source's crumbs end with the archive file; that crumb opens its top.
  const out = outer(a.source).slice(0, -1);
  out.push({ name: a.name, loc: { fs: loc.fs, path: "/" } });
  let acc = "";
  for (const part of loc.path.split("/").filter(Boolean)) {
    acc = `${acc}/${part}`;
    out.push({ name: part, loc: { fs: loc.fs, path: acc } });
  }
  return out;
}
