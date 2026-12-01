import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import userEvent from "@testing-library/user-event";
import PropertiesDialog from "./PropertiesDialog.svelte";
import type { Entry } from "./api";
import { toLocalInput } from "./properties";
import { installMockBackend } from "../../tests/mock-backend";

const MODIFIED = new Date(2026, 0, 2, 3, 4, 5).getTime();

function entry(over: Partial<Entry> = {}): Entry {
  return {
    name: "run.sh",
    path: "/home/user/run.sh",
    kind: "file",
    symlink: false,
    size: 12,
    modifiedMs: MODIFIED,
    createdMs: null,
    hidden: false,
    readonly: false,
    mode: 0o100644,
    ...over,
  };
}

/** Answer `ownership` with `owner` (or null for "no owners here", or throw when `fail`). */
function setup(e: Entry, { owner = { uid: 1000, gid: 1000 } as { uid: number; gid: number } | null, fail = false, readOnly = false, fs = "local" } = {}) {
  const mock = installMockBackend();
  const inner = (globalThis as any).__TAURI_INTERNALS__.invoke;
  (globalThis as any).__TAURI_INTERNALS__.invoke = (cmd: string, args: any, opts: any) => {
    if (cmd === "ownership") return fail ? Promise.reject({ kind: "io", message: "no" }) : Promise.resolve(owner);
    return inner(cmd, args, opts);
  };
  const onapply = vi.fn();
  const oncancel = vi.fn();
  render(PropertiesDialog, { props: { entry: e, fs, readOnly, onapply, oncancel } });
  return { mock, onapply, oncancel };
}

describe("PropertiesDialog", () => {
  it("shows the item's facts and its permissions", async () => {
    setup(entry());
    expect(screen.getByRole("dialog", { name: "Properties of run.sh" })).toBeTruthy();
    expect(screen.getByText("/home/user/run.sh")).toBeTruthy();
    expect((screen.getByLabelText("User Read") as HTMLInputElement).checked).toBe(true);
    expect((screen.getByLabelText("Others Write") as HTMLInputElement).checked).toBe(false);
    expect((screen.getByTestId("properties-octal") as HTMLInputElement).value).toBe("644");
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
  });

  it("applies nothing when the dialog is left as it was", async () => {
    const { onapply } = setup(entry());
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
    await userEvent.click(screen.getByTestId("properties-apply"));
    expect(onapply).toHaveBeenCalledWith([]);
  });

  it("queues a permission change from the checkboxes and keeps the file type", async () => {
    const e = entry({ mode: 0o100644 });
    const { onapply } = setup(e);
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
    await userEvent.click(screen.getByLabelText("Group Write"));
    await userEvent.click(screen.getByTestId("properties-apply"));
    expect(onapply).toHaveBeenCalledWith([
      { type: "setMode", location: { fs: "local", path: "/home/user/run.sh" }, mode: 0o100664 },
    ]);
  });

  it("takes an octal number typed in the field", async () => {
    const { onapply } = setup(entry());
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
    const octal = screen.getByTestId("properties-octal");
    await userEvent.clear(octal);
    await userEvent.type(octal, "700");
    await userEvent.tab();
    await userEvent.click(screen.getByTestId("properties-apply"));
    expect(onapply.mock.calls[0][0]).toEqual([
      { type: "setMode", location: { fs: "local", path: "/home/user/run.sh" }, mode: 0o100700 },
    ]);
  });

  it("queues a new owner group and a new modified date", async () => {
    const { onapply } = setup(entry());
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
    const gid = screen.getByTestId("properties-gid");
    await userEvent.clear(gid);
    await userEvent.type(gid, "27");
    const when = new Date(2020, 5, 6, 7, 8, 9).getTime();
    const date = screen.getByTestId("properties-modified");
    // datetime-local can't be typed into in jsdom, so set its value directly.
    await fireEvent.input(date, { target: { value: toLocalInput(when) } });
    await userEvent.click(screen.getByTestId("properties-apply"));
    expect(onapply.mock.calls[0][0]).toEqual([
      { type: "setOwner", location: { fs: "local", path: "/home/user/run.sh" }, uid: null, gid: 27 },
      { type: "setModified", location: { fs: "local", path: "/home/user/run.sh" }, modifiedMs: when },
    ]);
  });

  it("refuses a group id that is not a number and queues nothing", async () => {
    const { onapply } = setup(entry());
    await waitFor(() => expect((screen.getByTestId("properties-uid") as HTMLInputElement).value).toBe("1000"));
    const gid = screen.getByTestId("properties-gid");
    await userEvent.clear(gid);
    await userEvent.type(gid, "staff");
    await userEvent.click(screen.getByTestId("properties-apply"));
    expect(onapply).not.toHaveBeenCalled();
    expect(screen.getByRole("alert").textContent).toMatch(/whole numbers/);
  });

  it("says when owners are not available here", async () => {
    setup(entry(), { owner: null });
    await waitFor(() => expect(screen.getByText("Owners are not available on this location.")).toBeTruthy());
    expect(screen.queryByTestId("properties-uid")).toBeNull();
  });

  it("says when the owner could not be read", async () => {
    setup(entry(), { fail: true });
    await waitFor(() => expect(screen.getByText(/The owner could not be read/)).toBeTruthy());
    expect(screen.getByText(/no$/)).toBeTruthy();
  });

  it("is read-only inside archives and closes without applying", async () => {
    const { onapply, oncancel } = setup(entry(), { readOnly: true });
    expect(screen.queryByTestId("properties-apply")).toBeNull();
    expect((screen.getByLabelText("User Read") as HTMLInputElement).matches(":disabled")).toBe(true);
    await userEvent.click(screen.getByTestId("properties-cancel"));
    expect(oncancel).toHaveBeenCalled();
    expect(onapply).not.toHaveBeenCalled();
  });

  it("starts on the modified date field and closes on Escape", async () => {
    const { oncancel } = setup(entry());
    expect(document.activeElement).toBe(screen.getByTestId("properties-modified"));
    await userEvent.keyboard("{Escape}");
    expect(oncancel).toHaveBeenCalled();
  });

  it("shows four octal digits when a special bit is set", async () => {
    setup(entry({ mode: 0o104755 }));
    await waitFor(() => expect((screen.getByTestId("properties-octal") as HTMLInputElement).value).toBe("4755"));
  });

  it("does not offer to change the owner of a link on SFTP", async () => {
    setup(entry({ symlink: true }), { fs: "sftp:server" });
    await waitFor(() => expect(screen.getByText(/A link's owner can't be changed/)).toBeTruthy());
    expect((screen.getByTestId("properties-gid") as HTMLInputElement).matches(":disabled")).toBe(true);
  });
});
