import { useEffect, useState } from "react";
import { canUseStartupSetting, startupView } from "@/lib/startupSettings";

const isDesktop = () =>
  typeof window !== "undefined" && !!(window as any).__TAURI_INTERNALS__;

export default function StartupSettings() {
  const [supported, setSupported] = useState<boolean | null>(null);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const desktop = isDesktop();

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    void (async () => {
      const { invoke } = await import("@tauri-apps/api/core");
      let isSupported = false;
      try {
        isSupported = await invoke<boolean>("start_with_login_supported");
      } catch {
        isSupported = false;
      }
      if (!active) return;
      setSupported(isSupported);
      if (!canUseStartupSetting({ desktop, supported: isSupported })) return;
      try {
        const value = await invoke<boolean>("get_start_with_windows");
        if (active) setEnabled(value);
      } catch {
        if (active) setError("Could not read Windows startup settings.");
      }
    })();
    return () => {
      active = false;
    };
  }, [desktop]);

  async function change(next: boolean) {
    if (!canUseStartupSetting({ desktop, supported })) return;
    setBusy(true);
    setEnabled(next);
    setError("");
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const actual = await invoke<boolean>("set_start_with_windows", {
        enabled: next,
      });
      setEnabled(actual);
      if (actual !== next)
        setError("Windows did not apply the startup setting.");
    } catch {
      setError("Could not change Windows startup settings. Please try again.");
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        setEnabled(await invoke<boolean>("get_start_with_windows"));
      } catch {
        setEnabled(null);
      }
    } finally {
      setBusy(false);
    }
  }

  const view = startupView({ desktop, supported, enabled, busy });

  return (
    <section className="settings-card settings-stack" aria-label="Startup">
      <div className="flex items-center justify-between gap-4">
        <div>
          <strong id="startup-label">Start Facta when you sign in</strong>
          <span className="block text-sm text-subtle">
            Also starts your widgets when available.
          </span>
        </div>
        <button
          type="button"
          className="sw"
          role="switch"
          aria-labelledby="startup-label"
          aria-checked={enabled ?? false}
          disabled={view.switchDisabled}
          onClick={() => void change(!enabled)}
        >
          <span className="knob" />
        </button>
      </div>
      {view.note && <p>{view.note}</p>}
      {error && (
        <p className="settings-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
