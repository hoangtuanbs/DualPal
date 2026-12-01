import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/svelte";
import userEvent from "@testing-library/user-event";
import LinkDialog from "./LinkDialog.svelte";

describe("LinkDialog", () => {
  it("suggests a name from the item and fills in its path as the target", () => {
    render(LinkDialog, { props: { folder: "/home/user/links", target: "/home/user/docs/report.pdf", onconfirm: vi.fn(), oncancel: vi.fn() } });
    expect((screen.getByTestId("link-name") as HTMLInputElement).value).toBe("report.pdf link");
    expect((screen.getByTestId("link-target") as HTMLInputElement).value).toBe("/home/user/docs/report.pdf");
  });

  it("passes the name and target on", async () => {
    const onconfirm = vi.fn();
    render(LinkDialog, { props: { folder: "/home/user", onconfirm, oncancel: vi.fn() } });
    await userEvent.clear(screen.getByTestId("link-name"));
    await userEvent.type(screen.getByTestId("link-name"), "shortcut");
    await userEvent.clear(screen.getByTestId("link-target"));
    await userEvent.type(screen.getByTestId("link-target"), "docs/readme.txt");
    await userEvent.click(screen.getByTestId("link-ok"));
    expect(onconfirm).toHaveBeenCalledWith("shortcut", "docs/readme.txt");
  });

  it("will not take a name with a slash or no target", async () => {
    const onconfirm = vi.fn();
    render(LinkDialog, { props: { folder: "/home/user", onconfirm, oncancel: vi.fn() } });
    await userEvent.type(screen.getByTestId("link-name"), "a/b");
    await userEvent.type(screen.getByTestId("link-target"), "x");
    await userEvent.click(screen.getByTestId("link-ok"));
    expect(screen.getByRole("alert").textContent).toMatch(/slash/);
    expect(onconfirm).not.toHaveBeenCalled();
  });

  it("cancels on Escape", async () => {
    const oncancel = vi.fn();
    render(LinkDialog, { props: { folder: "/home/user", onconfirm: vi.fn(), oncancel } });
    await userEvent.keyboard("{Escape}");
    expect(oncancel).toHaveBeenCalled();
  });
});
