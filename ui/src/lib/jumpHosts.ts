// Parses and formats the "Jump host" field of the SFTP connection dialog:
// a comma-separated list of [user@]host[:port] entries, like ssh's ProxyJump.
import type { JumpHost } from "./api";

const PLAIN_HOST = /^[A-Za-z0-9._-]+$/;
const BRACKET_HOST = /^\[([0-9A-Fa-f:.]+)\](?::(\d+))?$/;
const USER = /^[^\s@:/[\]]+$/;

/** One entry of the field, or null when it is malformed. */
function parseEntry(entry: string): JumpHost | null {
  let rest = entry;
  let user = "";
  const at = rest.lastIndexOf("@");
  if (at >= 0) {
    user = rest.slice(0, at);
    rest = rest.slice(at + 1);
    if (!USER.test(user)) return null;
  }

  let host: string;
  let portText: string | undefined;
  if (rest.startsWith("[")) {
    const m = BRACKET_HOST.exec(rest);
    if (!m || !m[1].includes(":")) return null;
    host = m[1];
    portText = m[2];
  } else {
    const parts = rest.split(":");
    if (parts.length > 2) return null; // bare IPv6 needs brackets
    host = parts[0];
    portText = parts[1];
    if (!PLAIN_HOST.test(host)) return null;
  }

  let port = 22;
  if (portText !== undefined) {
    if (!/^\d+$/.test(portText)) return null;
    port = Number(portText);
    if (port < 1 || port > 65535) return null;
  }
  return { host, port, user, auth: { method: "agent" } };
}

/** The result of parsing the field: the hops, or the first entry that is malformed. */
export type JumpParse = { ok: true; jumps: JumpHost[] } | { ok: false; bad: string };

/**
 * Parses the field. Empty text and "none" give no hops. Any non-empty entry
 * that is malformed makes the whole field invalid: a chain with a hop dropped
 * would connect somewhere the user did not ask for.
 */
export function parseJumpHosts(text: string): JumpParse {
  const t = text.trim();
  if (t === "" || t.toLowerCase() === "none") return { ok: true, jumps: [] };
  const jumps: JumpHost[] = [];
  for (const raw of t.split(",")) {
    const entry = raw.trim();
    if (!entry) continue;
    const j = parseEntry(entry);
    if (!j) return { ok: false, bad: entry };
    jumps.push(j);
  }
  // Only separators, such as " , ,": not "none", and no hop either.
  if (jumps.length === 0) return { ok: false, bad: t };
  return { ok: true, jumps };
}

/** Renders jump hosts as the field shows them: user@host:port, without the
 *  parts that are empty or default (no user@, no :22). Sign-in is not shown. */
export function formatJumpHosts(jumps: JumpHost[]): string {
  return jumps
    .map((j) => {
      const host = j.host.includes(":") ? `[${j.host}]` : j.host;
      const user = j.user ? `${j.user}@` : "";
      const port = j.port === 22 ? "" : `:${j.port}`;
      return `${user}${host}${port}`;
    })
    .join(", ");
}

/**
 * The field carries no sign-in, so a jump host that already had a key file
 * (saved, or from ~/.ssh/config) gets it back when it is still in the field.
 * Passwords are never kept: a jump host signs in with a key or the agent.
 */
export function keepJumpAuth(jumps: JumpHost[], known: JumpHost[]): JumpHost[] {
  return jumps.map((j) => {
    const old = known.find((k) => k.host === j.host && k.port === j.port && k.user === j.user);
    return old?.auth.method === "keyFile" ? { ...j, auth: old.auth } : j;
  });
}
