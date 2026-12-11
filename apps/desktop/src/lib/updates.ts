/** Mirrors `UpdateStatus` in src-tauri/src/updater.rs. */
export type UpdateStatus = {
  /** "managed": a Flatpak, updated by the system's software store. */
  state: "idle" | "ready" | "installing" | "managed";
  version: string | null;
  current: string;
};

/**
 * The bar shows only while Facta's window is on screen, so a login start that
 * stays hidden in the tray shows nothing until the window is opened. "Later"
 * hides it for that version until the next app start; a newer version shows
 * it again.
 */
export function shouldShowUpdateBar(
  status: UpdateStatus | null,
  dismissedVersion: string | null,
  windowVisible: boolean,
): boolean {
  if (!status || !windowVisible) return false;
  if (isManaged(status)) return false;
  if (status.state === "installing") return true;
  return (
    status.state === "ready" &&
    !!status.version &&
    status.version !== dismissedVersion
  );
}

export function updateBarText(
  status: UpdateStatus,
  phase: "idle" | "widgets" | "installing",
): string {
  if (phase === "widgets") return "Updating the widgets…";
  if (phase === "installing" || status.state === "installing")
    return "Installing the update…";
  return "Update ready, restart to install";
}

/** True when the system's software store updates Facta (a Flatpak). */
export function isManaged(status: UpdateStatus | null): boolean {
  return status?.state === "managed";
}

/** The tray's "Restart to update" acts only when Facta updates itself. */
export function shouldHandleRestartRequest(status: UpdateStatus | null): boolean {
  return !isManaged(status);
}

export const MANAGED_UPDATES_TEXT =
  "Updates for Facta come from your system's software store.";

/** What Settings → About shows for updates. */
export function aboutUpdatesView(status: UpdateStatus | null): {
  showCheck: boolean;
  note: string;
} {
  if (isManaged(status)) return { showCheck: false, note: MANAGED_UPDATES_TEXT };
  return {
    showCheck: true,
    note: "Facta checks for updates in the background and asks before installing.",
  };
}
