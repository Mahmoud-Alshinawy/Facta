import { describe, expect, it } from "vitest";
import {
  canUseStartupSetting,
  STARTUP_COMING_SOON,
  STARTUP_NOT_DESKTOP,
  startupView,
} from "./startupSettings";

const base = { desktop: true, supported: true, enabled: false, busy: false };

describe("startup setting", () => {
  it("reads and changes the setting only where it is supported", () => {
    expect(canUseStartupSetting({ desktop: true, supported: true })).toBe(true);
    expect(canUseStartupSetting({ desktop: true, supported: false })).toBe(false);
    expect(canUseStartupSetting({ desktop: true, supported: null })).toBe(false);
    expect(canUseStartupSetting({ desktop: false, supported: true })).toBe(false);
  });

  it("enables the switch once a supported setting is read", () => {
    expect(startupView(base)).toEqual({ switchDisabled: false, note: null });
    expect(startupView({ ...base, enabled: null }).switchDisabled).toBe(true);
    expect(startupView({ ...base, busy: true }).switchDisabled).toBe(true);
    expect(startupView({ ...base, supported: null })).toEqual({ switchDisabled: true, note: null });
  });

  it("says coming soon where this system does not support it yet", () => {
    expect(startupView({ ...base, supported: false, enabled: null })).toEqual({
      switchDisabled: true,
      note: STARTUP_COMING_SOON,
    });
    expect(STARTUP_COMING_SOON).toBe("Coming soon on this system");
  });

  it("points the web preview to the desktop app", () => {
    expect(startupView({ ...base, desktop: false, supported: null })).toEqual({
      switchDisabled: true,
      note: STARTUP_NOT_DESKTOP,
    });
    expect(STARTUP_NOT_DESKTOP).toBe("Available in the desktop app.");
  });
});
