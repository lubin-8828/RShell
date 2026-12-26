#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rshell_proto::{EventFrame, IpcClient};
use rshell_types::{codes, RpcError, RpcResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{Emitter, Manager, WindowEvent};
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Clone, Serialize)]
struct StartupInfo {
    mode: String,
    window_id: String,
    focus_session: Option<String>,
    connect_error: Option<String>,
    #[serde(default)]
    owned_sessions: Vec<Value>,
    #[serde(default)]
    attach_session: Option<String>,
    #[serde(default)]
    primary: bool,
}

struct AppState {
    client: Mutex<Option<Arc<IpcClient>>>,
    startup: Mutex<StartupInfo>,
    mode: String,
    window_id: String,
    hwnd: Mutex<String>,
    force_closed: AtomicBool,
    close_requested: AtomicBool,
    epoch: AtomicU64,
}

#[tauri::command]
async fn ipc_request(
    state: tauri::State<'_, AppState>,
    op: String,
    params: Value,
) -> Result<Value, Value> {
    let client = {
        let guard = state
            .client
            .lock()
            .map_err(|_| json!({"code": "INTERNAL_ERROR", "message": "IPC 状态锁失效"}))?;
        guard.clone()
    };
    let client = client.ok_or_else(|| {
        json!({"code": "DAEMON_UNAVAILABLE", "message": "无法连接 RShell daemon"})
    })?;
    client.request(&op, params).await.map_err(|e| {
        serde_json::to_value(&e)
            .unwrap_or_else(|_| json!({"code": "INTERNAL_ERROR", "message": e.message}))
    })
}

#[tauri::command]
fn startup_info(state: tauri::State<'_, AppState>) -> StartupInfo {
    state
        .startup
        .lock()
        .map(|s| s.clone())
        .unwrap_or(StartupInfo {
            mode: "main".into(),
            window_id: String::new(),
            focus_session: None,
            connect_error: Some("启动信息不可用".into()),
            owned_sessions: Vec::new(),
            attach_session: None,
            primary: false,
        })
}

#[tauri::command]
async fn close_observer(app: tauri::AppHandle, state: tauri::State<'_, AppState>) -> Result<(), ()> {
    close_current_window(&app, &state).await;
    Ok(())
}

async fn close_current_window(app: &tauri::AppHandle, state: &tauri::State<'_, AppState>) {
    if state.force_closed.swap(true, Ordering::SeqCst) {
        return;
    }
    let client = state.client.lock().ok().and_then(|g| g.clone());
    if let Some(c) = client {
        if state.mode == "observer" {
            let _ = c.request("ui.observer_closed", json!({})).await;
        } else {
            let _ = c
                .request("ui.window_closed", json!({"window_id": state.window_id.clone()}))
                .await;
        }
    }
    app.exit(0);
}

#[tauri::command]
async fn close_window(app: tauri::AppHandle, state: tauri::State<'_, AppState>) -> Result<(), ()> {
    close_current_window(&app, &state).await;
    Ok(())
}

#[tauri::command]
fn cancel_close(state: tauri::State<'_, AppState>) {
    state.close_requested.store(false, Ordering::SeqCst);
}

#[tauri::command]
fn hide_main_window(app: tauri::AppHandle, state: tauri::State<'_, AppState>) {
    state.close_requested.store(false, Ordering::SeqCst);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

#[tauri::command]
fn show_main_window(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

#[tauri::command]
fn toggle_observer_fullscreen(app: tauri::AppHandle) -> Result<bool, ()> {
    let win = app.get_webview_window("observer").ok_or(())?;
    let next = !win.is_fullscreen().map_err(|_| ())?;
    win.set_fullscreen(next).map_err(|_| ())?;
    Ok(next)
}

#[tauri::command]
fn open_new_main_window() -> Result<(), Value> {
    let exe = std::env::current_exe().map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("无法定位 GUI 程序：{e}")}))?;
    std::process::Command::new(exe)
        .arg("--new-window")
        .spawn()
        .map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("启动新窗口失败：{e}")}))?;
    Ok(())
}

#[tauri::command]
fn detach_session_window(session_id: String) -> Result<(), Value> {
    let exe = std::env::current_exe().map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("无法定位 GUI 程序：{e}")}))?;
    std::process::Command::new(exe)
        .arg("--attach-session")
        .arg(&session_id)
        .spawn()
        .map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("启动新窗口失败：{e}")}))?;
    Ok(())
}

#[derive(Serialize)]
struct DragProbe {
    cursor_x: i32,
    cursor_y: i32,
    hwnd: String,
    button_down: bool,
    local_x: f64,
    local_y: f64,
}

#[tauri::command]
fn drag_probe() -> DragProbe {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetCursorPos, WindowFromPoint, GA_ROOT,
        };
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let ok = GetCursorPos(&mut pt) != 0;
            let under = if ok { WindowFromPoint(pt) } else { std::ptr::null_mut() };
            let root = if !under.is_null() {
                GetAncestor(under, GA_ROOT)
            } else {
                std::ptr::null_mut()
            };
            let hwnd = if root.is_null() {
                "0".to_string()
            } else {
                format!("{}", root as isize as usize)
            };
            let button_down = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
            let mut local_x = 0.0f64;
            let mut local_y = 0.0f64;
            if !root.is_null() {
                let mut origin = POINT { x: 0, y: 0 };
                if ClientToScreen(root, &mut origin) != 0 {
                    let dpi = GetDpiForWindow(root);
                    let scale = if dpi > 0 { dpi as f64 / 96.0 } else { 1.0 };
                    local_x = (pt.x - origin.x) as f64 / scale;
                    local_y = (pt.y - origin.y) as f64 / scale;
                }
            }
            DragProbe {
                cursor_x: pt.x,
                cursor_y: pt.y,
                hwnd,
                button_down,
                local_x,
                local_y,
            }
        }
    }
    #[cfg(not(windows))]
    {
        DragProbe {
            cursor_x: 0,
            cursor_y: 0,
            hwnd: "0".into(),
            button_down: false,
            local_x: 0.0,
            local_y: 0.0,
        }
    }
}

#[tauri::command]
fn detach_session_window_at(
    app: tauri::AppHandle,
    session_id: String,
    cursor_x: i32,
    cursor_y: i32,
) -> Result<(), Value> {
    let exe = std::env::current_exe()
        .map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("无法定位 GUI 程序：{e}")}))?;
    let (width, height) = app
        .get_webview_window("main")
        .and_then(|w| w.inner_size().ok())
        .map(|s| (s.width, s.height))
        .unwrap_or((1360, 840));
    let bounds = format!("{cursor_x},{cursor_y},{width},{height}");
    std::process::Command::new(exe)
        .arg("--new-window")
        .arg("--attach-session")
        .arg(&session_id)
        .arg("--bounds")
        .arg(&bounds)
        .spawn()
        .map_err(|e| json!({"code": "GUI_UNAVAILABLE", "message": format!("启动新窗口失败：{e}")}))?;
    Ok(())
}

fn daemon_exe_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("rshelld.exe");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from("rshelld.exe")
}

fn spawn_daemon() -> RpcResult<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = daemon_exe_path();
    Command::new(&exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            RpcError::new(
                codes::DAEMON_START_FAILED,
                format!("启动 daemon 失败（{}）：{e}", exe.display()),
            )
        })
}

async fn connect_with_daemon_autostart(
    kind: &str,
    window_id: Option<&str>,
) -> RpcResult<(IpcClient, UnboundedReceiver<EventFrame>)> {
    match IpcClient::connect_and_hello(kind, env!("CARGO_PKG_VERSION"), window_id).await {
        Ok(pair) => Ok(pair),
        Err(e) if e.code != codes::DAEMON_UNAVAILABLE => Err(e),
        Err(_) => {
            spawn_daemon()?;
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut delay_ms: u64 = 50;
            loop {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                let last_message = match IpcClient::connect_and_hello(kind, env!("CARGO_PKG_VERSION"), window_id).await {
                    Ok(pair) => return Ok(pair),
                    Err(e) => {
                        delay_ms = (delay_ms * 2).min(500);
                        e.message
                    }
                };
                if Instant::now() >= deadline {
                    return Err(RpcError::new(
                        codes::DAEMON_UNAVAILABLE,
                        format!("等待 daemon 就绪超时（10s）：{last_message}"),
                    ));
                }
            }
        }
    }
}

#[tauri::command]
async fn reconnect_ipc(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), Value> {
    let (kind, wid) = {
        let st = state.mode.clone();
        let wid = state.window_id.clone();
        if st == "observer" { ("observer", Some("observer".to_string())) } else if wid.is_empty() { ("gui", None) } else { ("gui", Some(wid)) }
    };
    let (client, rx) = connect_with_daemon_autostart(kind, wid.as_deref())
        .await
        .map_err(|e| serde_json::to_value(&e).unwrap_or_else(|_| json!({"code": "DAEMON_UNAVAILABLE", "message": e.message})))?;
    let client = Arc::new(client);
    let epoch = state.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut guard = state
            .client
            .lock()
            .map_err(|_| json!({"code": "INTERNAL_ERROR", "message": "IPC 状态锁失效"}))?;
        *guard = Some(client.clone());
    }
    spawn_event_task(app.clone(), rx, epoch);
    if state.mode == "observer" {
        client.request("ui.observer_opened", json!({})).await.map_err(|e| {
            serde_json::to_value(&e).unwrap_or_else(|_| json!({"code": "DAEMON_UNAVAILABLE", "message": e.message}))
        })?;
    } else if let Ok(v) = client
        .request(
            "ui.window_opened",
            json!({
                "window_id": state.window_id.clone(),
                "hwnd": state.hwnd.lock().ok().map(|s| s.clone()).unwrap_or_default(),
            }),
        )
        .await
    {
        if let Ok(mut s) = state.startup.lock() {
            if let Some(arr) = v.get("owned_sessions").and_then(|x| x.as_array()) {
                s.owned_sessions = arr.clone();
            }
        }
    }
    let _ = app.emit("ipc:reconnected", ());
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct WindowGeometry {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
}

fn gui_state_path(file: &str) -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RShell").join(file))
}

fn load_window_geometry(file: &str) -> Option<WindowGeometry> {
    let path = gui_state_path(file)?;
    let data = std::fs::read(path).ok()?;
    let geom: WindowGeometry = serde_json::from_slice(&data).ok()?;
    if geom.width < 800 || geom.height < 500 {
        return None;
    }
    Some(geom)
}

fn write_window_geometry(path: &PathBuf, geom: &WindowGeometry) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(bytes) = serde_json::to_vec(geom) else { return };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn save_window_geometry(handle: &tauri::AppHandle, label: &str, file: &str) {
    let Some(win) = handle.get_webview_window(label) else { return };
    // 最小化/隐藏时外框位置不可靠，保持上次记录的几何信息。
    if win.is_minimized().unwrap_or(false) || !win.is_visible().unwrap_or(false) {
        return;
    }
    let Some(path) = gui_state_path(file) else { return };
    let maximized = win.is_maximized().unwrap_or(false);
    if maximized {
        // 最大化时保留上次的普通窗口几何，只记录 maximized 标记，
        // 这样下次还原时仍回到最大化前的大小与位置。
        if let Some(mut prev) = load_window_geometry(file) {
            prev.maximized = true;
            write_window_geometry(&path, &prev);
        }
        return;
    }
    // 位置记忆外框坐标，尺寸记忆内框尺寸（set_size 设置的是内框尺寸）。
    let (Ok(pos), Ok(size)) = (win.outer_position(), win.inner_size()) else { return };
    if size.width < 800 || size.height < 500 {
        return;
    }
    let geom = WindowGeometry {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized: false,
    };
    write_window_geometry(&path, &geom);
}

/// 最大化/还原过渡期间会先触发 Moved/Resized，等窗口状态落定后再写盘，
/// 避免把最大化瞬间的临时尺寸当作普通窗口几何保存下来。
fn schedule_save_geometry(handle: tauri::AppHandle, label: &'static str, file: &'static str) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        save_window_geometry(&handle, label, file);
    });
}

fn show_observer_window(app: &tauri::AppHandle, focus: bool) {
    if let Some(win) = app.get_webview_window("observer") {
        let min = win.is_minimized().unwrap_or(false);
        let vis = win.is_visible().unwrap_or(false);
        if focus {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
        } else if !min && !vis {
            // 窗口已打开（含最小化）时不要调用 show()，避免抢焦点或还原最小化窗口。
            let _ = win.show();
        }
    }
}

fn spawn_event_task(app: tauri::AppHandle, mut rx: UnboundedReceiver<EventFrame>, epoch: u64) {
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if app.state::<AppState>().epoch.load(Ordering::SeqCst) != epoch {
                continue;
            }
            if ev.event == "ui.command" {
                if ev.payload.get("command").and_then(|v| v.as_str()) == Some("ensure_observer") {
                    let focus = ev
                        .payload
                        .get("focus")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    show_observer_window(&app, focus);
                    let _ = app.emit("observer:command", ev.payload.clone());
                }
            }
            if let Ok(val) = serde_json::to_value(&ev) {
                let _ = app.emit("ipc:event", val);
            }
        }
        if app.state::<AppState>().epoch.load(Ordering::SeqCst) == epoch {
            let _ = app.emit("ipc:disconnected", ());
        }
    });
}

struct LaunchArgs {
    observer: bool,
    focus: Option<String>,
    new_window: bool,
    attach_session: Option<String>,
    bounds: Option<(i32, i32, u32, u32)>,
}

fn parse_bounds(s: &str) -> Option<(i32, i32, u32, u32)> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    let x = parts[0].trim().parse::<i32>().ok()?;
    let y = parts[1].trim().parse::<i32>().ok()?;
    let w = parts[2].trim().parse::<u32>().ok()?;
    let h = parts[3].trim().parse::<u32>().ok()?;
    if w < 200 || h < 150 {
        return None;
    }
    Some((x, y, w, h))
}

fn parse_args() -> LaunchArgs {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = LaunchArgs {
        observer: false,
        focus: None,
        new_window: false,
        attach_session: None,
        bounds: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--observer" => out.observer = true,
            "--new-window" => out.new_window = true,
            "--bounds" => {
                if i + 1 < args.len() {
                    out.bounds = parse_bounds(&args[i + 1]);
                    i += 1;
                }
            }
            "--focus-session" => {
                if i + 1 < args.len() {
                    out.focus = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--attach-session" => {
                if i + 1 < args.len() {
                    out.attach_session = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            other => {
                if let Some(rest) = other.strip_prefix("--focus-session=") {
                    out.focus = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--attach-session=") {
                    out.attach_session = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--bounds=") {
                    out.bounds = parse_bounds(rest);
                }
            }
        }
        i += 1;
    }
    out
}

fn main() {
    let LaunchArgs {
        observer: observer_flag,
        focus: focus_arg,
        new_window: new_window_flag,
        attach_session: attach_arg,
        bounds: bounds_arg,
    } = parse_args();
    let primary = !observer_flag && !new_window_flag && attach_arg.is_none();
    let mode = if observer_flag { "observer" } else { "main" }.to_string();
    let window_id = if observer_flag {
        "observer".to_string()
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("win-{}-{}", std::process::id(), nanos)
    };

    let mut builder: tauri::Builder<tauri::Wry> = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init());
    if primary {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app.clone());
        }));
    }
    builder
        .invoke_handler(tauri::generate_handler![
            ipc_request,
            startup_info,
            close_observer,
            close_window,
            reconnect_ipc,
            open_new_main_window,
            detach_session_window,
            drag_probe,
            detach_session_window_at,
            hide_main_window,
            show_main_window,
            toggle_observer_fullscreen,
            cancel_close
        ])
        .setup(move |app| {
            let handle = app.handle().clone();

            let mut client_opt: Option<Arc<IpcClient>> = None;
            let mut rx_opt = None;
            let mut connect_error = None;
            let hello_kind = if mode == "observer" { "observer" } else { "gui" };
            let hello_wid = if mode == "observer" {
                Some("observer".to_string())
            } else {
                Some(window_id.clone())
            };
            match tauri::async_runtime::block_on(connect_with_daemon_autostart(
                hello_kind,
                hello_wid.as_deref(),
            )) {
                Ok((client, rx)) => {
                    client_opt = Some(Arc::new(client));
                    rx_opt = Some(rx);
                }
                Err(e) => {
                    connect_error = Some(format!("{}: {}", e.code, e.message));
                }
            }

            let owned_sessions = if mode == "main" {
                if let Some(c) = &client_opt {
                    match tauri::async_runtime::block_on(
                        c.request("ui.window_opened", json!({"window_id": window_id.clone()})),
                    ) {
                        Ok(v) => v
                            .get("owned_sessions")
                            .and_then(|x| x.as_array())
                            .cloned()
                            .unwrap_or_default(),
                        Err(e) => {
                            connect_error = Some(format!("{}: {}", e.code, e.message));
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            app.manage(AppState {
                client: Mutex::new(client_opt.clone()),
                startup: Mutex::new(StartupInfo {
                    mode: mode.clone(),
                    window_id: window_id.clone(),
                    focus_session: focus_arg,
                    connect_error,
                    owned_sessions,
                    attach_session: attach_arg,
                    primary,
                }),
                mode: mode.clone(),
                window_id: window_id.clone(),
                hwnd: Mutex::new(String::new()),
                force_closed: AtomicBool::new(false),
                close_requested: AtomicBool::new(false),
                epoch: AtomicU64::new(1),
            });

            let label = if mode == "observer" { "observer" } else { "main" };
            let builder = tauri::WebviewWindowBuilder::new(
                app,
                label,
                tauri::WebviewUrl::App("index.html".into()),
            );
            let win = if mode == "observer" {
                builder
                    .title("RShell 观察窗口")
                    .inner_size(1180.0, 760.0)
                    .min_inner_size(800.0, 500.0)
                    .fullscreen(true)
                    .visible(false)
                    .build()?
            } else {
                builder
                    .title("RShell")
                    .inner_size(1360.0, 840.0)
                    .min_inner_size(960.0, 600.0)
                    .visible(false)
                    .build()?
            };

            if mode == "main" {
                if let Some((x, y, width, height)) = bounds_arg {
                    use tauri::{PhysicalPosition, PhysicalSize, Position, Size};
                    let _ = win.set_position(Position::Physical(PhysicalPosition::new(x, y)));
                    let _ = win.set_size(Size::Physical(PhysicalSize::new(width, height)));
                } else if let Some(geom) = load_window_geometry("gui-state-main.json") {
                    use tauri::{PhysicalPosition, PhysicalSize, Position, Size};
                    let _ = win.set_position(Position::Physical(PhysicalPosition::new(geom.x, geom.y)));
                    let _ = win.set_size(Size::Physical(PhysicalSize::new(geom.width, geom.height)));
                    if geom.maximized {
                        let _ = win.maximize();
                    }
                }
            }
            #[cfg(windows)]
            let hwnd_str = win
                .hwnd()
                .map(|h| format!("{}", h.0 as isize as usize))
                .unwrap_or_default();
            #[cfg(not(windows))]
            let hwnd_str = String::new();
            if mode == "main" {
                if let Ok(mut h) = app.state::<AppState>().hwnd.lock() {
                    *h = hwnd_str.clone();
                }
            }
            let _ = win.show();

            let handle_close = handle.clone();
            let mode_for_close = mode.clone();
            win.on_window_event(move |event| {
                match event {
                    WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                        if mode_for_close != "observer" {
                            schedule_save_geometry(handle_close.clone(), "main", "gui-state-main.json");
                        }
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        if mode_for_close != "observer" {
                            save_window_geometry(&handle_close, "main", "gui-state-main.json");
                        }
                        let state = handle_close.state::<AppState>();
                        if !state.close_requested.swap(true, Ordering::SeqCst) {
                            let _ = handle_close.emit("window:close-request", ());
                            let fallback = handle_close.clone();
                            let mode_c = mode_for_close.clone();
                            tauri::async_runtime::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(if mode_c == "observer" { 1500 } else { 3500 })).await;
                                let st = fallback.state::<AppState>();
                                if !st.close_requested.load(Ordering::SeqCst) || st.force_closed.swap(true, Ordering::SeqCst) {
                                    return;
                                }
                                let client = st.client.lock().ok().and_then(|g| g.clone());
                                if let Some(c) = client {
                                    if mode_c == "observer" {
                                        let _ = c.request("ui.observer_closed", json!({})).await;
                                    } else {
                                        let _ = c.request("ui.window_closed", json!({"window_id": st.window_id.clone()})).await;
                                    }
                                }
                                fallback.exit(0);
                            });
                        }
                    }
                    _ => {}
                }
            });

            if let (Some(client), Some(rx)) = (client_opt.clone(), rx_opt) {
                spawn_event_task(handle.clone(), rx, 1);

                let opened_handle = handle.clone();
                let mode_open = mode.clone();
                let hwnd_for_open = hwnd_str.clone();
                let window_id_for_open = window_id.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    if mode_open == "observer" {
                        if let Ok(v) = client.request("ui.observer_opened", json!({})).await {
                            let _ = opened_handle.emit("observer:opened-ack", v);
                        }
                    } else {
                        let _ = client
                            .request(
                                "ui.window_opened",
                                json!({
                                    "window_id": window_id_for_open,
                                    "hwnd": hwnd_for_open,
                                }),
                            )
                            .await;
                    }
                });
            }


            if mode == "main" && primary {
                use tauri::menu::{Menu, MenuItem};
                let open_main = MenuItem::with_id(app, "open_main", "打开主窗口", true, None::<&str>)?;
                let new_session = MenuItem::with_id(app, "new_session", "新建会话", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&open_main, &new_session, &quit])?;
                let mut tray_builder = tauri::tray::TrayIconBuilder::with_id("main-tray")
                    .tooltip("RShell")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| {
                        let id = event.id().as_ref().to_string();
                        match id.as_str() {
                            "open_main" => show_main_window(app.clone()),
                            "new_session" => {
                                show_main_window(app.clone());
                                let _ = app.emit("tray:command", "new-session");
                            }
                            "quit" => {
                                show_main_window(app.clone());
                                let _ = app.emit("tray:command", "exit");
                            }
                            _ => {}
                        }
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let tauri::tray::TrayIconEvent::DoubleClick { .. } = event {
                            show_main_window(tray.app_handle().clone());
                        }
                    });
                if let Some(icon) = app.default_window_icon() {
                    tray_builder = tray_builder.icon(icon.clone());
                }
                let _ = tray_builder.build(app);
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running RShell GUI");
}
