import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/svelte";
import App from "./App.svelte";
import { defaultScenario, installMockBackend } from "../tests/mock-backend";
import type { ConnectionView } from "./lib/api";

let mock: ReturnType<typeof installMockBackend>;

beforeEach(() => {
  const scenario = defaultScenario();
  scenario.connections = [buildBox()];
  mock = installMockBackend(scenario);
  // jsdom has no layout; the panes watch their width.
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

// The app listens for backend events, which the mock backend does not send.
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {}, emit: async () => {}, once: async () => () => {} }));

/** A saved server "Build box" at 10.0.0.5, reached through a jump host. */
function buildBox(): ConnectionView {
  return {
    id: "c1",
    name: "Build box",
    initialPath: null,
    favorites: [],
    connected: false,
    fsId: "conn:c1",
    endpoint: {
      type: "sftp",
      host: "10.0.0.5",
      port: 22,
      user: "deploy",
      auth: { method: "agent" },
      jumps: [{ host: "bastion.example", port: 2200, user: "ops", auth: { method: "agent" } }],
    },
  };
}

/** Connect to "Build box", with the backend refusing the first connect with `error`. */
async function connectRefused(error: { kind: string; message: string; host: string; port: number; fingerprint: string }) {
  mock.failNext("connect", error);
  render(App);
  const row = (await screen.findByText("Build box")).closest('[role="button"]') as HTMLElement;
  await fireEvent.keyDown(row, { key: "Enter" });
}

describe("host key trust prompt", () => {
  it("names the jump host, not the server, when the unknown key belongs to a jump host", async () => {
    await connectRefused({
      kind: "unknownHost",
      message: "host key not known",
      host: "bastion.example",
      port: 2200,
      fingerprint: "SHA256:jumpkey",
    });
    expect(await screen.findByRole("heading", { name: "Trust jump host bastion.example?" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Trust Build box?" })).toBeNull();
    expect(screen.getByText(/This jump host is on the way to Build box\./)).toBeInTheDocument();
    expect(screen.getByText(/SHA256:jumpkey/)).toBeInTheDocument();
  });
});
