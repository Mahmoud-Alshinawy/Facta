import { beforeEach, describe, expect, it, vi } from "vitest";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

import { launchWidgetApp } from "./widgetLaunch";

describe("launch widget app", () => {
  // Block body: a function returned from beforeEach runs as teardown.
  beforeEach(() => {
    invoke.mockReset();
  });

  it("asks Facta to launch the widgets", async () => {
    invoke.mockResolvedValue(undefined);
    await launchWidgetApp();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("launch_widget_app");
  });

  it("passes the not-found error on to the button", async () => {
    invoke.mockRejectedValue("Facta Widgets app not found. Please install it first.");
    await expect(launchWidgetApp()).rejects.toBe(
      "Facta Widgets app not found. Please install it first.",
    );
  });
});
