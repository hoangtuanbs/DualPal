import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/svelte";
import App from "./App.svelte";
import { defaultScenario, installMockBackend } from "../tests/mock-backend";
import type { ConnectionView } from "./lib/api";

// Kept in its own file: each App mount in a test file leaves state behind for the others.

let mock: ReturnType<typeof installMockBackend>;

beforeEach(() => {
  const scenario = defaultScenario();
  scenario.connections = [buildBox()];
  mock = installMockBackend(scenario);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
});

afterEach(() => vi.unstubAllGlobals());

vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {}, emit: async () => {}, once: async () => () => {} }));

/** A saved server "Build box" at 10.0.0.5:22. */
function buildBox(): ConnectionView {
  return {
    id: "c1",
    name: "Build box",
    initialPath: null,
    favorites: [],
    connected: false,
    fsId: "conn:c1",
    endpoint: { type: "sftp", host: "10.0.0.5", port: 22, user: "deploy", auth: { method: "agent" } },
  };
}

describe("host key trust prompt with the same host on another port", () => {
  it("shows a host on another port than the server as a jump host", async () => {
    // The same name as the server, but port 2222: a different host, so a jump host.
    mock.failNext("connect", {
      kind: "unknownHost",
      message: "host key not known",
      host: "10.0.0.5",
      port: 2222,
      fingerprint: "SHA256:otherport",
    } as { kind: string; message: string });
    render(App);
    const row = (await screen.findByText("Build box")).closest('[role="button"]') as HTMLElement;
    await fireEvent.keyDown(row, { key: "Enter" });

    expect(await screen.findByRole("heading", { name: "Trust jump host 10.0.0.5?" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Trust Build box?" })).toBeNull();
  });
});
