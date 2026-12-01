import { describe, expect, it } from "vitest";
import { formatJumpHosts, keepJumpAuth, parseJumpHosts } from "./jumpHosts";

const agent = { method: "agent" } as const;

/** The hops of a field that must parse. */
function hops(text: string) {
  const r = parseJumpHosts(text);
  if (!r.ok) throw new Error(`expected a valid field, bad entry: ${r.bad}`);
  return r.jumps;
}

describe("parseJumpHosts", () => {
  it("parses a single host with the default port and no user", () => {
    expect(parseJumpHosts("bastion.example")).toEqual({
      ok: true,
      jumps: [{ host: "bastion.example", port: 22, user: "", auth: agent }],
    });
  });

  it("parses user@host:port", () => {
    expect(parseJumpHosts("ops@bastion.example:2222")).toEqual({
      ok: true,
      jumps: [{ host: "bastion.example", port: 2222, user: "ops", auth: agent }],
    });
  });

  it("parses a chain of two hosts", () => {
    expect(parseJumpHosts("ops@edge.example, 10.0.0.5:2200")).toEqual({
      ok: true,
      jumps: [
        { host: "edge.example", port: 22, user: "ops", auth: agent },
        { host: "10.0.0.5", port: 2200, user: "", auth: agent },
      ],
    });
  });

  it("parses bracketed IPv6 with and without a port", () => {
    expect(hops("[::1]:2222")).toEqual([{ host: "::1", port: 2222, user: "", auth: agent }]);
    expect(hops("me@[2001:db8::7]")).toEqual([{ host: "2001:db8::7", port: 22, user: "me", auth: agent }]);
  });

  it("gives no hops for none, empty and blank text", () => {
    expect(parseJumpHosts("none")).toEqual({ ok: true, jumps: [] });
    expect(parseJumpHosts("NONE")).toEqual({ ok: true, jumps: [] });
    expect(parseJumpHosts("")).toEqual({ ok: true, jumps: [] });
    expect(parseJumpHosts("   ")).toEqual({ ok: true, jumps: [] });
  });

  it("rejects a field with only separators", () => {
    expect(parseJumpHosts(" , ,")).toEqual({ ok: false, bad: ", ," });
  });

  it("rejects malformed entries and names the bad one", () => {
    for (const bad of ["bad host!", "@bastion", "host:", "host:0", "host:70000", "host:abc", "::1", "[host]:22", "a b@host"]) {
      expect(parseJumpHosts(bad)).toEqual({ ok: false, bad });
    }
  });

  it("rejects the whole field when one entry is malformed, so no hop is dropped", () => {
    // "bastion, bad host" is invalid: connecting through "bastion" alone would be a shorter chain.
    expect(parseJumpHosts("bastion, bad host")).toEqual({ ok: false, bad: "bad host" });
    expect(parseJumpHosts("bad host!, ops@edge")).toEqual({ ok: false, bad: "bad host!" });
  });

  it("accepts a valid two-hop chain with a user and port on the second hop", () => {
    expect(hops("bastion, carol@gw:2222")).toEqual([
      { host: "bastion", port: 22, user: "", auth: agent },
      { host: "gw", port: 2222, user: "carol", auth: agent },
    ]);
  });
});

describe("formatJumpHosts", () => {
  it("omits empty user and default port", () => {
    expect(formatJumpHosts([{ host: "a.example", port: 22, user: "", auth: agent }])).toBe("a.example");
    expect(formatJumpHosts([{ host: "a.example", port: 2200, user: "", auth: agent }])).toBe("a.example:2200");
    expect(formatJumpHosts([{ host: "a.example", port: 22, user: "ops", auth: agent }])).toBe("ops@a.example");
  });

  it("brackets IPv6 hosts", () => {
    expect(formatJumpHosts([{ host: "::1", port: 2222, user: "", auth: agent }])).toBe("[::1]:2222");
  });

  it("gives an empty string for no hosts", () => {
    expect(formatJumpHosts([])).toBe("");
  });

  it("round-trips through parseJumpHosts", () => {
    const text = "ops@edge.example:2200, 10.0.0.5, me@[::1]:2222";
    expect(formatJumpHosts(hops(text))).toBe(text);
    const jumps = hops(text);
    expect(hops(formatJumpHosts(jumps))).toEqual(jumps);
  });
});

describe("keepJumpAuth", () => {
  it("keeps a key file of a jump host that is still in the field", () => {
    const key = { method: "keyFile", path: "~/.ssh/jump" } as const;
    const known = [{ host: "edge", port: 22, user: "ops", auth: key }];
    expect(keepJumpAuth(hops("ops@edge"), known)).toEqual([{ host: "edge", port: 22, user: "ops", auth: key }]);
  });

  it("uses the agent for a new host and never keeps a password", () => {
    const known = [{ host: "edge", port: 22, user: "", auth: { method: "password" } as const }];
    expect(keepJumpAuth(hops("edge"), known)).toEqual([{ host: "edge", port: 22, user: "", auth: agent }]);
    expect(keepJumpAuth(hops("other"), [])).toEqual([{ host: "other", port: 22, user: "", auth: agent }]);
  });
});
