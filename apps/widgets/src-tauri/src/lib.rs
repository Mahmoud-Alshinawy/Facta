mod single_instance;
#[path = "../../../desktop/src-tauri/src/update_handshake.rs"]
#[allow(dead_code)] // Shared with Facta, which uses other parts.
mod update_handshake;
#[path = "../../../desktop/src-tauri/src/packaging.rs"]
mod packaging;
mod updater;
#[cfg(test)]
mod runtime_safety_tests;

use tauri::{Manager, WebviewWindowBuilder, WebviewUrl};
use tauri::tray::TrayIconBuilder;
use tauri::menu::{Menu, MenuItem};
use tauri_plugin_opener::OpenerExt;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use fs2::FileExt;

fn tray_icon(theme: tauri::Theme) -> tauri::image::Image<'static> {
    match theme {
        tauri::Theme::Light => tauri::include_image!("../../desktop/public/tray-black.png"),
        _ => tauri::include_image!("../../desktop/public/tray-white.png"),
    }
}

// Windows can use a different theme for apps and the taskbar.
fn tray_theme(_fallback: impl FnOnce() -> tauri::Theme) -> tauri::Theme {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;
        #[link(name = "advapi32")]
        extern "system" {
            fn RegGetValueW(
                key: *mut c_void,
                subkey: *const u16,
                value: *const u16,
                flags: u32,
                value_type: *mut u32,
                data: *mut c_void,
                size: *mut u32,
            ) -> i32;
        }
        let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
            .encode_utf16().chain(Some(0)).collect();
        let name: Vec<u16> = "SystemUsesLightTheme".encode_utf16().chain(Some(0)).collect();
        let mut light: u32 = 0;
        let mut size = std::mem::size_of_val(&light) as u32;
        // HKCU is a predefined pseudo-handle; both strings are NUL-terminated,
        // and RRF_RT_REG_DWORD restricts the write to the four-byte buffer.
        let status = unsafe {
            RegGetValueW(
                -2147483647isize as *mut c_void,
                key.as_ptr(), name.as_ptr(), 0x00000010,
                std::ptr::null_mut(), &mut light as *mut u32 as *mut c_void,
                &mut size,
            )
        };
        if status == 0 && light == 1 { tauri::Theme::Light } else { tauri::Theme::Dark }
    }
    #[cfg(not(target_os = "windows"))]
    { _fallback() }
}

// ─── State ────────────────────────────────────────────────────────────────────

struct PositionSaveRequests(mpsc::SyncSender<()>);

struct WidgetState {
    user_closed: Mutex<HashSet<String>>,
    window_positions: Mutex<HashMap<String, WindowPos>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct WindowPos {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn lock_widget_state<'a, T>(state: &'a Mutex<T>, name: &str) -> std::sync::MutexGuard<'a, T> {
    state.lock().unwrap_or_else(|poisoned| {
        log(&format!("{name} lock was poisoned; continuing with its last data"));
        poisoned.into_inner()
    })
}

impl WidgetState {
    fn new() -> Self {
        Self {
            user_closed: Mutex::new(load_user_closed()),
            window_positions: Mutex::new(load_positions()),
        }
    }
}

fn state_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_default()
        .join("Facta")
}

fn user_closed_path() -> PathBuf {
    state_path().join("widget-state.json")
}

fn positions_path() -> PathBuf {
    state_path().join("widget-positions.json")
}

fn load_user_closed() -> HashSet<String> {
    if let Ok(contents) = std::fs::read_to_string(user_closed_path()) {
        if let Ok(data) = serde_json::from_str::<serde_json::Value>(&contents) {
            if let Some(arr) = data.get("user_closed").and_then(|v| v.as_array()) {
                return arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
            }
        }
    }
    HashSet::new()
}

fn save_user_closed(set: &HashSet<String>) {
    let data = serde_json::json!({ "user_closed": set.iter().collect::<Vec<_>>() });
    let _ = std::fs::create_dir_all(state_path());
    let _ = std::fs::write(user_closed_path(), serde_json::to_string(&data).unwrap_or_default());
}

fn load_positions() -> HashMap<String, WindowPos> {
    if let Ok(contents) = std::fs::read_to_string(positions_path()) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, WindowPos>>(&contents) {
            return map;
        }
    }
    HashMap::new()
}

fn save_positions(map: &HashMap<String, WindowPos>) {
    let _ = std::fs::create_dir_all(state_path());
    let _ = std::fs::write(positions_path(), serde_json::to_string(map).unwrap_or_default());
}

// ─── Logging ────────────────────────────────────────────────────────────────

#[cfg(test)]
fn log(msg: &str) { eprintln!("[Facta Widgets] {msg}"); }

#[cfg(not(test))]
fn log(msg: &str) {
    let path = state_path().join("widget-app.log");
    let _ = std::fs::create_dir_all(state_path());
    let _ = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        writeln!(f, "[{}] {}", ts, msg)?;
        Ok(())
    })();
}

// ─── Monitor and coordinate helpers ──────────────────────────────────────────

/// Get work areas and scale factors for all available monitors
/// Returns: Vec<(x, y, width, height, scale_factor)>
fn get_monitor_work_areas(app: &tauri::AppHandle) -> Vec<(i32, i32, u32, u32, f64)> {
    let mut monitors = Vec::new();
    let primary = app.primary_monitor().ok().flatten().map(|m| *m.position());

    if let Ok(available) = app.available_monitors() {
        for monitor in available {
            let scale = monitor.scale_factor();
            
            // Use work area (excludes taskbar)
            let work_area = monitor.work_area();
            let wpos = work_area.position;
            let wsize = work_area.size;
            
            // The primary monitor goes first: new widgets are placed on it.
            let area = (wpos.x, wpos.y, wsize.width, wsize.height, scale);
            if Some(*monitor.position()) == primary {
                monitors.insert(0, area);
            } else {
                monitors.push(area);
            }
        }
    }
    
    // Fallback: assume a single 1920x1080 monitor at 100% DPI
    if monitors.is_empty() {
        monitors.push((0, 0, 1920, 1080, 1.0));
    }
    
    monitors
}

/// Convert physical pixels to logical pixels
fn physical_to_logical(physical: i32, scale: f64) -> f64 {
    physical as f64 / scale
}

/// First spot on a grid over the first monitor's work area (the primary one, from
/// `get_monitor_work_areas`) that doesn't cover a placed widget. `placed` holds
/// (x, y, width, height); everything is in logical pixels.
fn free_widget_position(
    width: f64,
    height: f64,
    placed: &[(f64, f64, f64, f64)],
    monitors: &[(i32, i32, u32, u32, f64)],
) -> (f64, f64) {
    const MARGIN: f64 = 50.0;
    const GAP: f64 = 20.0;
    let (mon_x, mon_y, mon_w, mon_h, scale) = monitors[0];
    let left = physical_to_logical(mon_x, scale) + MARGIN;
    let top = physical_to_logical(mon_y, scale) + MARGIN;
    let right = physical_to_logical(mon_x, scale) + physical_to_logical(mon_w as i32, scale);
    let bottom = physical_to_logical(mon_y, scale) + physical_to_logical(mon_h as i32, scale);
    let free = |x: f64, y: f64| {
        placed.iter().all(|&(px, py, pw, ph)| {
            x + width + GAP <= px || px + pw + GAP <= x || y + height + GAP <= py || py + ph + GAP <= y
        })
    };
    let mut y = top;
    while y + height <= bottom {
        let mut x = left;
        while x + width <= right {
            if free(x, y) {
                return (x, y);
            }
            x += width + GAP;
        }
        y += height + GAP;
    }
    // A full screen: cascade so each widget still has a grabbable corner.
    let step = placed.len() as f64 * 30.0;
    (left + step, top + step)
}

/// Clamp a window position to ensure it's visible on at least one monitor
/// Returns clamped (x, y) in logical coordinates
fn clamp_to_monitors(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    monitors: &[(i32, i32, u32, u32, f64)],
) -> (f64, f64) {
    // Find the monitor that contains the most of the window
    let mut best_monitor = None;
    let mut best_overlap = 0.0;
    
    for &(mon_x, mon_y, mon_w, mon_h, scale) in monitors {
        let mon_x_log = physical_to_logical(mon_x, scale);
        let mon_y_log = physical_to_logical(mon_y, scale);
        let mon_w_log = physical_to_logical(mon_w as i32, scale);
        let mon_h_log = physical_to_logical(mon_h as i32, scale);
        
        // Calculate overlap
        let overlap_x = (x + width).min(mon_x_log + mon_w_log) - x.max(mon_x_log);
        let overlap_y = (y + height).min(mon_y_log + mon_h_log) - y.max(mon_y_log);
        let overlap = overlap_x.max(0.0) * overlap_y.max(0.0);
        
        if overlap > best_overlap {
            best_overlap = overlap;
            best_monitor = Some((mon_x_log, mon_y_log, mon_w_log, mon_h_log));
        }
    }
    
    // If window doesn't overlap any monitor, use the first monitor
    let (mon_x, mon_y, mon_w, mon_h) = best_monitor.unwrap_or_else(|| {
        let (mx, my, mw, mh, scale) = match monitors.first() {
            Some(&monitor) => monitor,
            None => {
                log("No monitor available; using the default work area");
                (0, 0, 1920, 1080, 1.0)
            }
        };
        (
            physical_to_logical(mx, scale),
            physical_to_logical(my, scale),
            physical_to_logical(mw as i32, scale),
            physical_to_logical(mh as i32, scale),
        )
    });
    
    // Keep the full widget in the selected work area when it fits. For a
    // widget larger than the work area, keep its top-left corner reachable.
    let clamped_x = x.max(mon_x).min(mon_x + (mon_w - width).max(0.0));
    let clamped_y = y.max(mon_y).min(mon_y + (mon_h - height).max(0.0));
    
    (clamped_x, clamped_y)
}

// ─── Commands ─────────────────────────────────────────────────────────────────

#[tauri::command]
fn read_shared_data() -> Result<serde_json::Value, String> {
    let path = dirs::data_local_dir()
        .ok_or("Could not find local app data directory")?
        .join("Facta")
        .join("widgets.json");
    
    if !path.exists() {
        log(&format!("widgets.json not found at {:?}", path));
        return Ok(serde_json::json!({ "goals": [], "events": [], "config": { "widgets": [] } }));
    }
    
    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read shared data: {}", e))?;
    
    let data: serde_json::Value = serde_json::from_str(&contents)
        .map_err(|e| format!("Failed to parse shared data: {}", e))?;
    
    log(&format!("Read widgets.json: {} widgets", 
        data.get("config").and_then(|c| c.get("widgets")).and_then(|w| w.as_array()).map(|a| a.len()).unwrap_or(0)));
    
    Ok(data)
}

#[tauri::command]
fn close_widget(app: tauri::AppHandle, state: tauri::State<WidgetState>, label: String) {
    let id = label.strip_prefix("widget-").unwrap_or(&label).to_string();
    {
        let mut user_closed = lock_widget_state(&state.user_closed, "closed widget state");
        user_closed.insert(id);
        save_user_closed(&user_closed);
    }
    // Closing immediately after a drag must not outrun the debounced save.
    save_current_positions(&app, &state);
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
    }
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle, state: tauri::State<WidgetState>) {
    save_current_positions(&app, &state);
    for (_, window) in app.webview_windows() {
        let _ = window.close();
    }
    app.exit(0);
}

fn main_app_url(section: Option<String>, note_id: Option<String>, group_id: Option<String>) -> Result<String, String> {
    let mut url = "facta://focus".to_string();
    if let Some(id)=group_id {
        if section.as_deref()!=Some("goals") || id.len()!=36 || !id.chars().enumerate().all(|(i,c)| if [8,13,18,23].contains(&i) {c=='-'} else {c.is_ascii_hexdigit()}) {
            return Err("Invalid group link".into());
        }
        url=format!("facta://group/{}",id.to_lowercase());
    } else
    if let Some(section) = section.filter(|s| s == "notes" || s == "diary") {
        url.push_str(&format!("?section={}", section));
        if let Some(id) = note_id.filter(|id| id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')) {
            url.push_str(&format!("&note={}", id));
        }
    }
    Ok(url)
}
#[tauri::command]
fn open_main_app(app: tauri::AppHandle, section: Option<String>, note_id: Option<String>, group_id: Option<String>) -> Result<(), String> {
    let url=main_app_url(section,note_id,group_id)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}
#[cfg(test)] mod widget_position_tests {
    use super::free_widget_position;
    const SCREEN: [(i32, i32, u32, u32, f64); 1] = [(0, 0, 1920, 1040, 1.0)];
    #[test] fn first_widget_takes_the_top_left_slot() {
        assert_eq!(free_widget_position(280.0, 360.0, &[], &SCREEN), (50.0, 50.0));
    }
    #[test] fn next_widget_does_not_cover_a_placed_one() {
        let placed = [(50.0, 50.0, 280.0, 360.0)];
        assert_eq!(free_widget_position(300.0, 400.0, &placed, &SCREEN), (370.0, 50.0));
    }
    #[test] fn a_full_row_wraps_and_moved_widgets_are_respected() {
        let placed = [(50.0, 50.0, 900.0, 300.0), (1000.0, 50.0, 880.0, 300.0)];
        assert_eq!(free_widget_position(280.0, 360.0, &placed, &SCREEN), (50.0, 430.0));
    }
    #[test] fn scaled_monitor_uses_logical_pixels() {
        let scaled = [(0, 0, 1920, 1040, 2.0)];
        let placed = [(50.0, 50.0, 800.0, 400.0)];
        // 960x520 logical: nothing else fits, so it cascades instead of leaving the screen.
        assert_eq!(free_widget_position(280.0, 360.0, &placed, &scaled), (80.0, 80.0));
    }
}

#[cfg(test)] mod progress_link_tests {
    use super::main_app_url;
    #[test] fn opens_only_canonical_group_routes_and_preserves_note_routes() {
        let id="ABCDEFAB-1234-4567-8910-ABCDEFABCDEF";
        assert_eq!(main_app_url(Some("goals".into()),None,Some(id.into())).unwrap(),format!("facta://group/{}",id.to_lowercase()));
        assert!(main_app_url(Some("notes".into()),None,Some(id.into())).is_err());
        assert!(main_app_url(Some("goals".into()),None,Some("bad?token=secret".into())).is_err());
        assert_eq!(main_app_url(Some("notes".into()),Some(id.into()),None).unwrap(),format!("facta://focus?section=notes&note={}",id));
        assert_eq!(main_app_url(None,None,None).unwrap(),"facta://focus");
    }
}

#[tauri::command]
fn write_action(action_json: String) -> Result<(), String> {
    let path = dirs::data_local_dir()
        .ok_or("Could not find local app data directory")?
        .join("Facta")
        .join("pending-actions.json");

    let dir = path.parent().unwrap();
    if let Err(e) = std::fs::create_dir_all(dir) {
        let msg = format!("create_dir_all({:?}) failed: {}", dir, e);
        log(&msg);
        eprintln!("[WidgetAction] {}", msg);
        return Err(msg);
    }

    let action: serde_json::Value = match serde_json::from_str(&action_json) {
        Ok(a) => a,
        Err(e) => {
            let msg = format!("Invalid action JSON: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
    };
    let action_id = action.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());

    // Hold an exclusive advisory lock across the whole read-modify-write so the
    // planner app can never interleave a read+clear between our read and write.
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("Failed to open pending actions: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
    };

    // Brief retry loop: better to fail one click than to deadlock.
    let mut locked = false;
    for attempt in 0..5 {
        if file.lock_exclusive().is_ok() {
            locked = true;
            break;
        }
        if attempt == 4 {
            let msg = format!("lock attempt {} failed: {:?}", attempt, file.lock_exclusive().err());
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !locked {
        let msg = "Failed to lock pending actions file after 5 attempts".to_string();
        log(&msg);
        eprintln!("[WidgetAction] {}", msg);
        return Err(msg);
    }

    let result = (|| -> Result<(), String> {
        if let Err(e) = file.seek(std::io::SeekFrom::Start(0)) {
            let msg = format!("seek failed: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
        let mut contents = String::new();
        // Preserve the existing file if reading fails. A fresh empty file parses below.
        if let Err(e) = file.read_to_string(&mut contents) {
            let msg = format!("read_to_string failed (queue retained): {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
        let mut actions: Vec<serde_json::Value> = if contents.trim().is_empty() { Vec::new() }
            else { serde_json::from_str(&contents).map_err(|e| format!("Invalid widget queue; original retained: {}", e))? };

        // De-dup: skip if the same action id is already queued.
        if let Some(id) = action.get("id").and_then(|v| v.as_str()) {
            if actions.iter().any(|a| a.get("id").and_then(|v| v.as_str()) == Some(id)) {
                let msg = format!("action {} already queued, skipping (dedup)", id);
                log(&msg);
                eprintln!("[WidgetAction] {}", msg);
                return Ok(());
            }
        }
        actions.push(action);

        if let Err(e) = file.seek(std::io::SeekFrom::Start(0)) {
            let msg = format!("seek (write) failed: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
        if let Err(e) = file.set_len(0) {
            let msg = format!("set_len failed: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
            return Err(msg);
        }
        let json = serde_json::to_string(&actions).unwrap_or("[]".into());
        let bytes_written = json.len();
        let write_result = write_all(&mut file, json);
        if let Err(e) = &write_result {
            let msg = format!("write_all failed: {}", e);
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
        }
        if write_result.is_ok() {
            let msg = format!(
                "write_action success: wrote {} ({} bytes) to queue ({} actions pending)",
                action_id.as_deref().unwrap_or("<no id>"),
                bytes_written,
                actions.len()
            );
            log(&msg);
            eprintln!("[WidgetAction] {}", msg);
        }
        write_result?;
        file.sync_data().map_err(|e| e.to_string())
    })();

    let _ = file.unlock();
    result
}

fn write_all(file: &mut std::fs::File, s: String) -> Result<(), String> {
    use std::io::Write;
    file.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

// ─── Save widget window positions ─────────────────────────────────────────────

fn save_current_positions(app: &tauri::AppHandle, state: &tauri::State<WidgetState>) {
    let monitors = get_monitor_work_areas(app);
    let mut positions = lock_widget_state(&state.window_positions, "widget positions");
    
    for (label, window) in app.webview_windows() {
        if !label.starts_with("widget-") { continue; }
        
        if let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) {
            // Find the monitor this window is on to get its scale factor
            let scale = monitors.iter()
                .find(|&&(mon_x, mon_y, mon_w, mon_h, _)| {
                    let wx = pos.x;
                    let wy = pos.y;
                    wx >= mon_x && wx < mon_x + mon_w as i32 &&
                    wy >= mon_y && wy < mon_y + mon_h as i32
                })
                .map(|&(_, _, _, _, scale)| scale)
                .unwrap_or(1.0);
            
            // Convert physical to logical coordinates
            let logical_x = physical_to_logical(pos.x, scale);
            let logical_y = physical_to_logical(pos.y, scale);
            let logical_w = physical_to_logical(size.width as i32, scale);
            let logical_h = physical_to_logical(size.height as i32, scale);
            let (logical_x, logical_y) = clamp_to_monitors(
                logical_x, logical_y, logical_w, logical_h, &monitors,
            );
            if !pointer_button_down()
                && ((physical_to_logical(pos.x, scale) - logical_x).abs() > 1.0
                    || (physical_to_logical(pos.y, scale) - logical_y).abs() > 1.0)
            {
                if let Err(error) = window.set_position(tauri::LogicalPosition { x: logical_x, y: logical_y }) {
                    log(&format!("Could not keep {label} within the work area: {error}"));
                }
            }
            
            let id = label.strip_prefix("widget-").unwrap_or(&label).to_string();
            positions.insert(id, WindowPos {
                x: logical_x,
                y: logical_y,
                width: logical_w,
                height: logical_h,
            });
            
            log(&format!("Saved {} position: logical ({:.1}, {:.1}) size {:.1}x{:.1} (scale: {:.2})", 
                label, logical_x, logical_y, logical_w, logical_h, scale));
        }
    }
    save_positions(&positions);
}

// Coalesce the stream of move/resize events before reading and saving positions.
fn pointer_button_down() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        // Querying the current button state does not change any Windows setting.
        unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0 }
    }
    // Linux/macOS save after the 500 ms quiet period without querying global input.
    #[cfg(not(windows))]
    { false }
}

fn save_after_position_events(
    receiver: mpsc::Receiver<()>,
    quiet: Duration,
    mut dragging: impl FnMut() -> bool,
    mut save: impl FnMut(),
) {
    while receiver.recv().is_ok() {
        loop {
            match receiver.recv_timeout(quiet) {
                Ok(()) => continue,
                // On Windows, also wait for the mouse button to be released.
                Err(mpsc::RecvTimeoutError::Timeout) if dragging() => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => { save(); break; }
                Err(mpsc::RecvTimeoutError::Disconnected) => { save(); return; }
            }
        }
    }
}

// Put a widget below every other window without activating it. tao already
// keeps always-on-bottom windows at the bottom when they move; this covers
// the moment right after the window is first shown.
fn send_to_bottom(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_BOTTOM, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOOWNERZORDER, SWP_NOSIZE,
        };
        if let Ok(hwnd) = window.hwnd() {
            // Async: the window belongs to the event-loop thread, and this may
            // run on the file-watcher thread.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
            unsafe { SetWindowPos(hwnd.0 as _, HWND_BOTTOM, 0, 0, 0, 0, flags) };
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

// ─── Widget window spawner ────────────────────────────────────────────────────

fn spawn_or_update_widgets(app: &tauri::AppHandle, state: &tauri::State<WidgetState>) -> Result<(), String> {
    let data = read_shared_data()?;
    let config = data.get("config").cloned().unwrap_or(serde_json::json!({ "widgets": [] }));
    let widgets = config.get("widgets").and_then(|w| w.as_array()).cloned().unwrap_or_default();
    
    log(&format!("spawn_or_update_widgets: {} widgets in config", widgets.len()));
    
    if widgets.is_empty() {
        log("No widgets configured, skipping spawn");
    }

    // Get monitor information for coordinate handling
    let monitors = get_monitor_work_areas(app);
    log(&format!("Found {} monitor(s)", monitors.len()));

    // Save current positions before potentially closing windows
    save_current_positions(app, state);
    
    // Collect all enabled widget IDs from config
    let enabled_ids: HashSet<String> = widgets.iter()
        .filter(|w| w.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter_map(|w| w.get("id").and_then(|v| v.as_str()).map(String::from))
        .collect();
    
    // Remove user_closed entries for widgets that are now enabled in config
    let mut user_closed = lock_widget_state(&state.user_closed, "closed widget state");
    user_closed.retain(|id| !enabled_ids.contains(id));
    let positions = lock_widget_state(&state.window_positions, "widget positions");
    
    let mut expected_labels: Vec<String> = Vec::new();
    let mut spawned_count = 0;
    // Widgets already on screen; new ones are placed around them.
    let mut placed: Vec<(f64, f64, f64, f64)> = widgets.iter()
        .filter_map(|w| w.get("id").and_then(|v| v.as_str()))
        .filter_map(|id| positions.get(id))
        .map(|p| (p.x, p.y, p.width, p.height))
        .collect();

    for w in widgets.iter() {
        let id = w.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let enabled = w.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let widget_type = w.get("type").and_then(|v| v.as_str()).unwrap_or("tasks").to_string();
        let translucent = w.get("translucent").and_then(|v| v.as_bool()).unwrap_or(true);
        let note_style = if w.get("noteStyle").and_then(|v| v.as_str()) == Some("stack") { "stack" } else { "sticky" };
        let theme = w.get("theme").and_then(|v| v.as_str()).unwrap_or("midnight").to_string();
        
        if !enabled || id.is_empty() {
            continue;
        }
        
        let label = format!("widget-{}", id);
        
        if user_closed.contains(&id) {
            log(&format!("Skipping {} (user closed)", label));
            continue;
        }
        
        expected_labels.push(label.clone());
        
        if let Some(window) = app.get_webview_window(&label) {
            // Correct only real drift: routine exports must not fight Windows
            // Snap animations, which caused jitter and window crashes.
            if let Some(pos) = positions.get(&id) {
                let (clamped_x, clamped_y) = clamp_to_monitors(
                    pos.x, pos.y, pos.width, pos.height, &monitors
                );

                if let (Ok(live_pos), Ok(live_size)) = (window.outer_position(), window.inner_size()) {
                    let scale = monitors.iter()
                        .find(|&&(mon_x, mon_y, mon_w, mon_h, _)| {
                            live_pos.x >= mon_x && live_pos.x < mon_x + mon_w as i32 &&
                            live_pos.y >= mon_y && live_pos.y < mon_y + mon_h as i32
                        })
                        .map(|&(_, _, _, _, scale)| scale)
                        .unwrap_or(1.0);

                    let live_x = physical_to_logical(live_pos.x, scale);
                    let live_y = physical_to_logical(live_pos.y, scale);
                    let live_w = physical_to_logical(live_size.width as i32, scale);
                    let live_h = physical_to_logical(live_size.height as i32, scale);

                    let drifted = (live_x - clamped_x).abs() > 2.0
                        || (live_y - clamped_y).abs() > 2.0
                        || (live_w - pos.width).abs() > 2.0
                        || (live_h - pos.height).abs() > 2.0;

                    if drifted && !pointer_button_down() {
                        let _ = window.set_position(tauri::Position::Logical(
                            tauri::LogicalPosition { x: clamped_x, y: clamped_y }
                        ));
                        let _ = window.set_size(tauri::Size::Logical(
                            tauri::LogicalSize { width: pos.width, height: pos.height }
                        ));
                        log(&format!("Corrected drifted position for {} to logical ({:.1}, {:.1}) size {:.1}x{:.1}",
                            label, clamped_x, clamped_y, pos.width, pos.height));
                    }
                }
            }
            continue;
        }
        
        let saved_pos = positions.get(&id);
        
        let (default_w, default_h) = match widget_type.as_str() {
            "progress" => (300.0, 400.0),
            "events" => (280.0, 300.0),
            "calendar" => (260.0, 280.0),
            "dayview" => (300.0, 400.0),
            "notes" | "diary" => (300.0, 360.0),
            _ => (280.0, 360.0),
        };
        let width = saved_pos.map(|p| p.width).unwrap_or(default_w);
        let height = saved_pos.map(|p| p.height).unwrap_or(default_h);
        let (x, y) = match saved_pos {
            Some(p) => (p.x, p.y),
            None => {
                let (x, y) = free_widget_position(width, height, &placed, &monitors);
                placed.push((x, y, width, height));
                (x, y)
            }
        };
        
        // Clamp position to ensure it's visible on screen
        let (clamped_x, clamped_y) = clamp_to_monitors(x, y, width, height, &monitors);
        
        let url = format!("/?widget={}&theme={}&translucent={}&noteStyle={}", widget_type, theme, translucent, note_style);
        
        log(&format!("Creating window {} at logical ({:.1}, {:.1}) size {:.1}x{:.1}", 
            label, clamped_x, clamped_y, width, height));
        
        match WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
            .title(&id)
            .inner_size(width, height)
            .min_inner_size(180.0, 180.0)
            .position(clamped_x, clamped_y)
            .decorations(false)
            .transparent(true)
            .skip_taskbar(true)
            .visible(true)
            // Never activate a widget when it opens: an activated window is
            // raised above the app the user is in (for example at sign-in).
            // Clicking a widget still focuses it.
            .focused(false)
            .resizable(true)
            // Windows Snap requires a maximize box; keep the resize frame.
            .maximizable(false)
            .always_on_bottom(true)
            .build()
        {
            Ok(window) => {
                send_to_bottom(&window);
                log(&format!("Successfully created {}", label));
                spawned_count += 1;
            }
            Err(e) => {
                log(&format!("FAILED to create {}: {}", label, e));
            }
        }
    }
    
    // Close windows no longer in config
    for (label, window) in app.webview_windows() {
        if label.starts_with("widget-") && !expected_labels.contains(&label) {
            log(&format!("Closing {} (not in config)", label));
            let _ = window.close();
            let id = label.strip_prefix("widget-").unwrap_or(&label).to_string();
            user_closed.remove(&id);
        }
    }
    
    save_user_closed(&user_closed);
    log(&format!("Spawn cycle complete. Spawned {} windows.", spawned_count));
    Ok(())
}

fn report_widget_run<E: std::fmt::Display>(result: Result<(), E>, report: impl FnOnce(&str)) {
    if let Err(error) = result {
        report(&format!("Could not run Facta Widgets: {error}"));
    }
}

#[cfg(target_os = "linux")]
fn configure_linux_webview() {
    // Match Facta's workaround for incompatible WebKitGTK graphics stacks.
    // Preserve user choices, including an explicitly empty value.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    if std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() {
        std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    configure_linux_webview();
    // Keep the mutex handle (Windows) or file lock (Linux/macOS) until exit.
    #[cfg(windows)]
    let try_acquire = || single_instance::acquire("Local\\app.facta.widgets.single-instance");
    // Facta probes this file by name (widget_probe.rs in the desktop crate).
    #[cfg(not(windows))]
    let lock_path = state_path().join("widget-instance.lock");
    #[cfg(not(windows))]
    let try_acquire = || single_instance::acquire(&lock_path);
    let instance = single_instance::acquire_with_retry(
        single_instance::ACQUIRE_ATTEMPTS,
        single_instance::ACQUIRE_RETRY,
        try_acquire,
    );
    let _instance_guard = match single_instance::decide_guard(
        instance,
        |error| log(&format!("Could not create single-instance guard; continuing without it: {error}")),
    ) {
        single_instance::GuardDecision::Start(guard) => guard,
        single_instance::GuardDecision::Duplicate => return,
    };
    let t0 = std::time::Instant::now();
    log("Starting Facta Widgets companion app");
    
    let (position_tx, position_rx) = mpsc::sync_channel(1);
    let result = tauri::Builder::default()
        .manage(WidgetState::new())
        .manage(PositionSaveRequests(position_tx))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            read_shared_data,
            close_widget,
            quit_app,
            open_main_app,
            write_action
        ])
        .on_window_event(|window, event| {
            if window.label().starts_with("widget-")
                && matches!(event, tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_))
            {
                if let Some(requests) = window.try_state::<PositionSaveRequests>() {
                    // A pending request already covers this move; never block the event loop.
                    let _ = requests.0.try_send(());
                }
            }
            if window.label() == "keeper" {
                if let tauri::WindowEvent::ThemeChanged(theme) = event {
                    if let Some(tray) = window.app_handle().tray_by_id("facta-widgets-tray") {
                        let _ = tray.set_icon(Some(tray_icon(tray_theme(|| *theme))));
                    }
                }
            }
        })
        .setup(move |app| {
            let position_app = app.handle().clone();
            std::thread::spawn(move || {
                save_after_position_events(position_rx, Duration::from_millis(500), pointer_button_down, || {
                    let state: tauri::State<WidgetState> = position_app.state::<WidgetState>();
                    save_current_positions(&position_app, &state);
                });
            });
            log(&format!("Setup phase (T+{}ms)", t0.elapsed().as_millis()));
            
            // Create tray icon to keep app alive
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&quit_item])?;
            
            let tray = TrayIconBuilder::with_id("facta-widgets-tray")
                .icon(tray_icon(tray_theme(|| tauri::Theme::Dark)))
                .tooltip("Facta Widgets")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "quit" => {
                        log("Quit requested from tray");
                        let state: tauri::State<WidgetState> = app.state::<WidgetState>();
                        save_current_positions(app, &state);
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;
            
            log(&format!("Tray icon created (T+{}ms)", t0.elapsed().as_millis()));
            // A Flatpak is updated by the system's software store.
            if packaging::running_in_flatpak() {
                log("updater: updates come from the system's software store; in-app updates are off");
            } else {
                updater::start(app.handle());
            }
            
            
            // Keeper window to keep app alive in background
            match WebviewWindowBuilder::new(app, "keeper", WebviewUrl::App("/".into()))
                .inner_size(1.0, 1.0)
                .position(-10000.0, -10000.0)
                .decorations(false)
                .transparent(true)
                .skip_taskbar(true)
                .visible(false)
                .build()
            {
                Ok(_) => log(&format!("Keeper window created (T+{}ms)", t0.elapsed().as_millis())),
                Err(e) => log(&format!("Keeper window failed: {}", e)),
            }

            let system_theme = tray_theme(|| app.get_webview_window("keeper")
                .and_then(|window| window.theme().ok()).unwrap_or(tauri::Theme::Dark));
            tray.set_icon(Some(tray_icon(system_theme)))?;
            let app_handle = app.app_handle().clone();
            let state: tauri::State<WidgetState> = app.state::<WidgetState>();
            
            // Initial spawn - immediate
            log(&format!("Initial spawn... (T+{}ms)", t0.elapsed().as_millis()));
            match spawn_or_update_widgets(&app_handle, &state) {
                Ok(_) => log(&format!("Initial spawn complete (T+{}ms)", t0.elapsed().as_millis())),
                Err(e) => log(&format!("Initial spawn failed: {}", e)),
            }
            
            // Watch for config changes using file system notifications
            std::thread::spawn(move || {
                use notify::{Watcher, RecursiveMode, Event, EventKind};
                use std::sync::mpsc::channel;
                use std::time::Duration;
                
                let (tx, rx) = channel();
                
                let mut watcher = match notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
                    if let Ok(event) = res {
                        if matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_)) {
                            if event.paths.iter().any(|p| {
                                p.file_name().map_or(false, |f| f == "widgets.json")
                            }) {
                                let _ = tx.send(());
                            }
                        }
                    }
                }) {
                    Ok(w) => w,
                    Err(e) => {
                        log(&format!("Failed to create file watcher: {}", e));
                        return;
                    }
                };
                
                let widgets_path = dirs::data_local_dir()
                    .unwrap_or_default()
                    .join("Facta")
                    .join("widgets.json");
                
                let watch_dir = widgets_path.parent().unwrap();
                
                if let Err(e) = watcher.watch(watch_dir, RecursiveMode::NonRecursive) {
                    log(&format!("Failed to watch directory {:?}: {}", watch_dir, e));
                    return;
                }
                
                log(&format!("Watching {:?} for changes", watch_dir));
                
                // Debounce: fire once after 100ms of quiet
                let mut last_change = std::time::Instant::now() - Duration::from_secs(1);
                let mut pending = false;
                loop {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(_) => {
                            last_change = std::time::Instant::now();
                            pending = true;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if pending && last_change.elapsed() >= Duration::from_millis(100) {
                                pending = false;
                                log("Config changed, spawning widgets...");
                                let state: tauri::State<WidgetState> = app_handle.state::<WidgetState>();
                                match spawn_or_update_widgets(&app_handle, &state) {
                                    Ok(_) => log("Spawn complete"),
                                    Err(e) => log(&format!("Spawn failed: {}", e)),
                                }
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            log("File watcher disconnected");
                            break;
                        }
                    }
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!());
    report_widget_run(result, |message| {
        log(message);
        eprintln!("[Facta Widgets] {message}");
    });
}
