/** Settings → Widgets "Launch widget app": Rust picks and starts the app. */
export async function launchWidgetApp(): Promise<void> {
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("launch_widget_app");
}
