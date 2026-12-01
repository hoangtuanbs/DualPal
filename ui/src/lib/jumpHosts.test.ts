import { describe, expect, it } from "vitest";
import { formatJumpHosts, keepJumpAuth, parseJumpHosts } from "./jumpHosts";

const agent = { method: "agent" } as const;

describe("parseJumpHosts", () => {
  it("parses a single host with the default port and no user", () => {
    expect(parseJumpHosts("bastion.example")).toEqual([{ host: "bastion.example", port: 22, user: "", auth: agent }]);
  });

  it("parses user@host:port", () => {
    expect(parseJumpHosts("ops@bastion.example:2222")).toEqual([
      { host: "bastion.example", port: 2222, user: "ops", auth: agent },
    ]);
  });

  it("parses a chain of two hosts", () => {
    expect(parseJumpHosts("ops@edge.example, 10.0.0.5:2200")).toEqual([
      { host: "edge.example", port: 22, user: "ops", auth: agent },
      { host: "10.0.0.5", port: 2200, user: "", auth: agent },
    ]);
  });

  it("parses bracketed IPv6 with and without a port", () => {
    expect(parseJumpHosts("[::1]:2222")).toEqual([{ host: "::1", port: 2222, user: "", auth: agent }]);
    expect(parseJumpHosts("me@[2001:db8::7]")).toEqual([{ host: "2001:db8::7", port: 22, user: "me", auth: agent }]);
  });

  it("gives no hosts for none, empty and blank text", () => {
    expect(parseJumpHosts("none")).toEqual([]);
    expect(parseJumpHosts("NONE")).toEqual([]);
    expect(parseJumpHosts("")).toEqual([]);
    expect(parseJumpHosts("   ")).toEqual([]);
    expect(parseJumpHosts(" , ,")).toEqual([]);
  });

  it("skips malformed entries", () => {
    expect(parseJumpHosts("bad host!")).toEqual([]);
    expect(parseJumpHosts("@bastion")).toEqual([]);
    expect(parseJumpHosts("host:")).toEqual([]);
    expect(parseJumpHosts("host:0")).toEqual([]);
    expect(parseJumpHosts("host:70000")).toEqual([]);
    expect(parseJumpHosts("host:abc")).toEqual([]);
    expect(parseJumpHosts("::1")).toEqual([]);
    expect(parseJumpHosts("[host]:22")).toEqual([]);
    expect(parseJumpHosts("a b@host")).toEqual([]);
    // A good entry next to a bad one keeps the good one.
    expect(parseJumpHosts("bad host!, ops@edge")).toEqual([{ host: "edge", port: 22, user: "ops", auth: agent }]);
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
    expect(formatJumpHosts(parseJumpHosts(text))).toBe(text);
    const jumps = parseJumpHosts(text);
    expect(parseJumpHosts(formatJumpHosts(jumps))).toEqual(jumps);
  });
});

describe("keepJumpAuth", () => {
  it("keeps a key file of a jump host that is still in the field", () => {
    const key = { method: "keyFile", path: "~/.ssh/jump" } as const;
    const known = [{ host: "edge", port: 22, user: "ops", auth: key }];
    expect(keepJumpAuth(parseJumpHosts("ops@edge"), known)).toEqual([{ host: "edge", port: 22, user: "ops", auth: key }]);
  });

  it("uses the agent for a new host and never keeps a password", () => {
    const known = [{ host: "edge", port: 22, user: "", auth: { method: "password" } as const }];
    expect(keepJumpAuth(parseJumpHosts("edge"), known)).toEqual([{ host: "edge", port: 22, user: "", auth: agent }]);
    expect(keepJumpAuth(parseJumpHosts("other"), [])).toEqual([{ host: "other", port: 22, user: "", auth: agent }]);
  });
});
