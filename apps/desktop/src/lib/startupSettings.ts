/**
 * Settings → Startup. `supported` comes from `start_with_login_supported`
 * (Windows only for now; Linux and macOS come with the start-on-login slice).
 * null means "not known yet".
 */
export type StartupInput = {
  desktop: boolean;
  supported: boolean | null;
  enabled: boolean | null;
  busy: boolean;
};

export const STARTUP_NOT_DESKTOP = "Available in the desktop app.";
export const STARTUP_COMING_SOON = "Coming soon on this system";

/** Read or change the setting only where this system supports it. */
export function canUseStartupSetting(input: Pick<StartupInput, "desktop" | "supported">): boolean {
  return input.desktop && input.supported === true;
}

export function startupView(input: StartupInput): {
  switchDisabled: boolean;
  note: string | null;
} {
  if (!input.desktop) return { switchDisabled: true, note: STARTUP_NOT_DESKTOP };
  if (input.supported === false) return { switchDisabled: true, note: STARTUP_COMING_SOON };
  return {
    switchDisabled: input.supported !== true || input.enabled === null || input.busy,
    note: null,
  };
}
