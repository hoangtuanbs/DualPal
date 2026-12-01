import { describe, expect, it } from "vitest";
import {
  changeOps,
  defaultLinkName,
  fromLocalInput,
  octal,
  parseId,
  parseOctal,
  symbolic,
  toLocalInput,
} from "./properties";

const loc = { fs: "local", path: "/home/user/a.txt" };

describe("permission helpers", () => {
  it("writes the nine bits as rwx triples", () => {
    expect(symbolic(0o644)).toBe("rw-r--r--");
    expect(symbolic(0o755)).toBe("rwxr-xr-x");
    expect(symbolic(0o000)).toBe("---------");
  });

  it("reads three or four octal digits and rejects anything else", () => {
    expect(parseOctal("750")).toBe(0o750);
    expect(parseOctal(" 4755 ")).toBe(0o4755);
    expect(parseOctal("78")).toBeNull();
    expect(parseOctal("12")).toBeNull();
    expect(parseOctal("")).toBeNull();
  });

  it("shows the three permission digits", () => {
    expect(octal(0o100644)).toBe("644");
    expect(octal(0o4700)).toBe("4700");
    expect(octal(0o4755)).toBe("4755");
    expect(octal(0o700)).toBe("700");
  });
});

describe("owner ids", () => {
  it("accepts whole numbers up to 2^32 - 1", () => {
    expect(parseId("0")).toBe(0);
    expect(parseId("1000")).toBe(1000);
    expect(parseId("4294967295")).toBe(4294967295);
    expect(parseId("4294967296")).toBeNull();
    expect(parseId("-1")).toBeNull();
    expect(parseId("alice")).toBeNull();
  });
});

describe("modified date", () => {
  it("round-trips through the datetime-local format to the second", () => {
    const ms = new Date(2026, 11, 1, 9, 5, 7).getTime();
    const text = toLocalInput(ms);
    expect(text).toBe("2026-12-01T09:05:07");
    expect(fromLocalInput(text)).toBe(ms);
  });

  it("treats anything that is not a date as no date", () => {
    expect(toLocalInput(null)).toBe("");
    expect(fromLocalInput("")).toBeNull();
    expect(fromLocalInput("2026-13-45")).toBeNull();
    expect(fromLocalInput("2026-12-01T09:05:07.000")).toBe(new Date(2026, 11, 1, 9, 5, 7).getTime());
  });
});

describe("changeOps", () => {
  const before = { mode: 0o100644, modifiedMs: 1_700_000_000_000, owner: { uid: 1000, gid: 1000 } };

  it("queues nothing when nothing changed", () => {
    expect(changeOps(loc, before, { mode: 0o100644, modifiedMs: 1_700_000_000_000, owner: { uid: 1000, gid: 1000 } })).toEqual([]);
  });

  it("keeps the file type bits when the permissions change", () => {
    expect(
      changeOps(loc, before, { mode: 0o100600, modifiedMs: before.modifiedMs, owner: before.owner }),
    ).toEqual([{ type: "setMode", location: loc, mode: 0o100600 }]);
  });

  it("sends only the owner id that changed", () => {
    expect(
      changeOps(loc, before, { mode: before.mode, modifiedMs: before.modifiedMs, owner: { uid: 1000, gid: 27 } }),
    ).toEqual([{ type: "setOwner", location: loc, uid: null, gid: 27 }]);
  });

  it("ignores date differences under a second", () => {
    expect(
      changeOps(loc, before, { mode: before.mode, modifiedMs: before.modifiedMs + 400, owner: before.owner }),
    ).toEqual([]);
  });

  it("sets a new date", () => {
    expect(
      changeOps(loc, before, { mode: before.mode, modifiedMs: 1_600_000_000_000, owner: before.owner }),
    ).toEqual([{ type: "setModified", location: loc, modifiedMs: 1_600_000_000_000 }]);
  });

  it("does not touch owners where there are none", () => {
    expect(
      changeOps(
        loc,
        { mode: null, modifiedMs: before.modifiedMs, owner: null },
        { mode: null, modifiedMs: before.modifiedMs, owner: null },
      ),
    ).toEqual([]);
  });
});

it("names a link after its item", () => {
  expect(defaultLinkName("report.pdf")).toBe("report.pdf link");
});
