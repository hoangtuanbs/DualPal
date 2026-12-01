// Pure helpers behind the Properties dialog: permission bits, owner ids,
// the modified date, and the operations for whatever the user changed.
import type { Location, Operation } from "./api";

/** Owner of an item as numeric ids (Unix disks and SFTP servers). */
export interface OwnerIds {
  uid: number;
  gid: number;
}

/** Who each triple of permission bits belongs to, and its shift. */
export const WHO = [
  ["User", 6],
  ["Group", 3],
  ["Others", 0],
] as const;

/** The bits within a triple, and their value. */
export const BITS = [
  ["Read", 4],
  ["Write", 2],
  ["Execute", 1],
] as const;

/** `rwxr-xr-x` for the permission bits of `mode`. */
export function symbolic(mode: number): string {
  const triple = (shift: number) =>
    `${mode & (4 << shift) ? "r" : "-"}${mode & (2 << shift) ? "w" : "-"}${mode & (1 << shift) ? "x" : "-"}`;
  return triple(6) + triple(3) + triple(0);
}

/** Three or four octal digits, as typed, to permission bits; `null` if not octal. */
export function parseOctal(text: string): number | null {
  const t = text.trim();
  return /^[0-7]{3,4}$/.test(t) ? parseInt(t, 8) : null;
}

/** The permission digits of `mode`, e.g. `644`; four when setuid, setgid or sticky is set. */
export function octal(mode: number): string {
  const special = mode & 0o7000;
  return (mode & 0o7777).toString(8).padStart(special ? 4 : 3, "0");
}

/** Parse a user or group id typed in a field: a whole number from 0 up to 2^32 - 1. */
export function parseId(text: string): number | null {
  const t = text.trim();
  if (!/^\d+$/.test(t)) return null;
  const n = Number(t);
  return n <= 0xffffffff ? n : null;
}

/** A time in the form `datetime-local` shows (local time, to the second). */
export function toLocalInput(ms: number | null): string {
  if (ms == null) return "";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return (
    `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}` +
    `T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
  );
}

/** The milliseconds of a `datetime-local` value (local time), or `null` if it is not a date. */
export function fromLocalInput(value: string): number | null {
  // Browsers may add fractional seconds ("…:05.000") when the step is under a second.
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,3})?)?$/.test(value)) return null;
  const ms = new Date(value).getTime();
  return Number.isNaN(ms) ? null : ms;
}

/** What the dialog shows, as read from the item. */
export interface PropsBefore {
  mode: number | null;
  modifiedMs: number | null;
  /** `null` where the file system has no owners. */
  owner: OwnerIds | null;
}

/** What the user has left in the dialog. */
export interface PropsAfter {
  /** Full mode including file type bits, as read; only permission bits change. */
  mode: number | null;
  modifiedMs: number | null;
  owner: OwnerIds | null;
}

/**
 * The operations that take an item from `before` to `after`: only what
 * changed, so an untouched dialog queues nothing. Permission bits keep the
 * file type bits they came with.
 */
export function changeOps(loc: Location, before: PropsBefore, after: PropsAfter): Operation[] {
  const ops: Operation[] = [];
  if (before.mode != null && after.mode != null && (after.mode & 0o7777) !== (before.mode & 0o7777)) {
    ops.push({ type: "setMode", location: loc, mode: (before.mode & ~0o7777) | (after.mode & 0o7777) });
  }
  if (before.owner && after.owner && (before.owner.uid !== after.owner.uid || before.owner.gid !== after.owner.gid)) {
    ops.push({
      type: "setOwner",
      location: loc,
      uid: before.owner.uid !== after.owner.uid ? after.owner.uid : null,
      gid: before.owner.gid !== after.owner.gid ? after.owner.gid : null,
    });
  }
  // The dialog shows whole seconds, so a date within a second is unchanged.
  if (
    before.modifiedMs != null &&
    after.modifiedMs != null &&
    Math.abs(after.modifiedMs - before.modifiedMs) >= 1000
  ) {
    ops.push({ type: "setModified", location: loc, modifiedMs: after.modifiedMs });
  }
  return ops;
}

/** A name for a link to `name`, e.g. `report.pdf link`. */
export function defaultLinkName(name: string): string {
  return `${name} link`;
}
