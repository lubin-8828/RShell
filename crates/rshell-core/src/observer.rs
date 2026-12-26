//! Observer window coordination: suppression state machine, GUI connection
//! registry, auto-launch of `rshell-gui.exe` and `ui.show_session` waiting.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rshell_config::ConfigStore;
use rshell_proto::EventFrame;
use rshell_types::{codes, RpcError, RpcResult};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);
pub const AUTO_COOLDOWN: Duration = Duration::from_secs(60);
pub const AUTO_SHOW_SETTING: &str = "observer.auto_show";
pub const SUPPRESSED_SETTING: &str = "observer.suppressed";

struct ObserverState {
    suppressed: bool,
    auto_show: bool,
    gui_conns: HashMap<String, mpsc::UnboundedSender<EventFrame>>,
    open_gui: HashSet<String>,
    waiters: Vec<oneshot::Sender<bool>>,
    last_auto_attempt: Option<Instant>,
    last_failure: Option<Instant>,
}

pub struct ObserverCoordinator {
    state: Mutex<ObserverState>,
    config: Arc<Mutex<ConfigStore>>,
}

fn read_bool_setting(config: &Arc<Mutex<ConfigStore>>, key: &str, default: bool) -> bool {
    config
        .lock()
        .ok()
        .and_then(|c| c.get_setting(key).ok().flatten())
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(default)
}

impl ObserverCoordinator {
    pub fn new(config: Arc<Mutex<ConfigStore>>) -> Self {
        let suppressed = read_bool_setting(&config, SUPPRESSED_SETTING, false);
        let auto_show = read_bool_setting(&config, AUTO_SHOW_SETTING, true);
        Self {
            state: Mutex::new(ObserverState {
                suppressed,
                auto_show,
                gui_conns: HashMap::new(),
                open_gui: HashSet::new(),
                waiters: Vec::new(),
                last_auto_attempt: None,
                last_failure: None,
            }),
            config,
        }
    }

    fn persist_suppressed(&self, value: bool) {
        if let Ok(cfg) = self.config.lock() {
            let _ = cfg.set_setting(SUPPRESSED_SETTING, if value { "true" } else { "false" });
        }
    }

    pub fn register_gui(&self, conn_id: String, tx: mpsc::UnboundedSender<EventFrame>) {
        if let Ok(mut st) = self.state.lock() {
            st.gui_conns.insert(conn_id, tx);
        }
    }

    /// 向指定 GUI 连接发送一条连接级事件（不广播给其他窗口）。
    pub fn send_to_gui(&self, conn_id: &str, frame: EventFrame) {
        let tx = self
            .state
            .lock()
            .ok()
            .and_then(|st| st.gui_conns.get(conn_id).cloned());
        if let Some(tx) = tx {
            let _ = tx.send(frame);
        }
    }

    pub fn unregister_gui(&self, conn_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.gui_conns.remove(conn_id);
            st.open_gui.remove(conn_id);
            // GUI disconnected unexpectedly: runtime state only, never touch the
            // persisted suppression flag in this path.
            if st.open_gui.is_empty() {
                resolve_waiters(&mut st.waiters, false);
            }
        }
    }

    /// Broadcast a daemon event to every connected GUI/observer connection.
    pub fn broadcast_gui(&self, event: &str, payload: Value) {
        let conns: Vec<mpsc::UnboundedSender<EventFrame>> = match self.state.lock() {
            Ok(st) => st.gui_conns.values().cloned().collect(),
            Err(_) => return,
        };
        for tx in conns {
            let _ = tx.send(EventFrame::new(event, None, payload.clone()));
        }
    }

    pub fn has_gui(&self) -> bool {
        self.state
            .lock()
            .map(|s| !s.gui_conns.is_empty())
            .unwrap_or(false)
    }

    pub fn status(&self) -> (bool, bool) {
        self.state
            .lock()
            .map(|s| (!s.open_gui.is_empty(), s.suppressed))
            .unwrap_or((false, false))
    }

    pub fn observer_opened(&self, conn_id: &str) -> RpcResult<Value> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "observer state poisoned"))?;
        if !st.gui_conns.contains_key(conn_id) {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 连接可以上报观察窗口状态",
            ));
        }
        st.open_gui.insert(conn_id.to_string());
        st.suppressed = false;
        resolve_waiters(&mut st.waiters, true);
        drop(st);
        self.persist_suppressed(false);
        Ok(json!({"ok": true, "suppressed": false}))
    }

    pub fn observer_closed(&self, conn_id: &str) -> RpcResult<Value> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "observer state poisoned"))?;
        if !st.gui_conns.contains_key(conn_id) {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 连接可以上报观察窗口状态",
            ));
        }
        st.open_gui.remove(conn_id);
        st.suppressed = true;
        resolve_waiters(&mut st.waiters, false);
        drop(st);
        self.persist_suppressed(true);
        Ok(json!({"ok": true, "suppressed": true}))
    }

    /// Called after a new Agent session has been registered.
    ///
    /// `allow_auto_launch == false` (`--no-show`, CLI-10): never start or show
    /// the observer window. If the observer window is already open, still push
    /// an incremental tab update (OBS-06: an open window gains a new tab without
    /// stealing focus).
    pub fn on_agent_session_created(&self, session_id: &str, allow_auto_launch: bool) {
        let mut send = false;
        let mut launch = false;
        let window_open = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if !st.open_gui.is_empty() {
                // 观察窗口已打开时，任何新建会话（含 --no-show / auto_show=false）
                // 都只向该窗口增量发页签，不抢焦点、不拉起新窗口。
                true
            } else {
                if !allow_auto_launch || !st.auto_show || st.suppressed {
                    return;
                }
                if !st.gui_conns.is_empty() {
                    send = true;
                } else {
                    let now = Instant::now();
                    let cooling = st
                        .last_auto_attempt
                        .map(|t| now.duration_since(t) < AUTO_COOLDOWN)
                        .unwrap_or(false)
                        || st
                            .last_failure
                            .map(|t| now.duration_since(t) < AUTO_COOLDOWN)
                            .unwrap_or(false);
                    if cooling {
                        return;
                    }
                    st.last_auto_attempt = Some(now);
                    launch = true;
                }
                false
            }
        };
        if window_open {
            self.send_command_to_open(Some(session_id), false, "new_session");
            return;
        }
        if send {
            let sent = self.send_command(Some(session_id), false, "new_session");
            if sent == 0 {
                // GUI connection vanished; fall through to launch path.
                launch = true;
            }
        }
        if launch {
            match launch_gui(Some(session_id), false) {
                Ok(()) => {
                    if let Ok(mut st) = self.state.lock() {
                        st.last_failure = None;
                    }
                }
                Err(e) => {
                    if let Ok(mut st) = self.state.lock() {
                        st.last_failure = Some(Instant::now());
                    }
                    tracing::debug!("observer auto-launch skipped: {e}");
                }
            }
        }
    }

    /// Send a ui.command only to GUI connections that currently report an open
    /// observer window (never launches or shows anything).
    fn send_command_to_open(&self, target: Option<&str>, focus: bool, reason: &str) -> usize {
        let senders: Vec<_> = match self.state.lock() {
            Ok(st) => st
                .open_gui
                .iter()
                .filter_map(|id| st.gui_conns.get(id).cloned())
                .collect(),
            Err(_) => return 0,
        };
        let payload = json!({
            "command": "ensure_observer",
            "target": target,
            "focus": focus,
            "reason": reason,
        });
        let mut sent = 0;
        for tx in senders {
            let frame = EventFrame::new("ui.command", None, payload.clone());
            if tx.send(frame).is_ok() {
                sent += 1;
            }
        }
        sent
    }

    fn send_command(&self, target: Option<&str>, focus: bool, reason: &str) -> usize {
        let senders: Vec<_> = match self.state.lock() {
            Ok(st) => st.gui_conns.values().cloned().collect(),
            Err(_) => return 0,
        };
        let payload = json!({
            "command": "ensure_observer",
            "target": target,
            "focus": focus,
            "reason": reason,
        });
        let mut sent = 0;
        for tx in senders {
            let frame = EventFrame::new("ui.command", None, payload.clone());
            if tx.send(frame).is_ok() {
                sent += 1;
            }
        }
        sent
    }

    /// Force show the observer window / focus a session tab. Always clears the
    /// persisted suppression state first (OBS-06 / CLI-11).
    pub async fn show_session(&self, session_id: &str) -> RpcResult<Value> {
        if let Ok(cfg) = self.config.lock() {
            let _ = cfg.set_setting(SUPPRESSED_SETTING, "false");
        }
        let (already_open, rx, have_gui) = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "observer state poisoned"))?;
            st.suppressed = false;
            let already_open = !st.open_gui.is_empty();
            let have_gui = !st.gui_conns.is_empty();
            let rx = if already_open {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                st.waiters.push(tx);
                Some(rx)
            };
            (already_open, rx, have_gui)
        };

        if have_gui {
            self.send_command(Some(session_id), true, "show");
        } else {
            launch_gui(Some(session_id), true).map_err(|e| {
                RpcError::new(codes::GUI_UNAVAILABLE, format!("无法启动观察窗口：{e}"))
            })?;
        }

        if already_open {
            return Ok(json!({"shown": true, "session_id": session_id, "focused": true}));
        }
        let Some(rx) = rx else {
            return Ok(json!({"shown": true, "session_id": session_id, "focused": true}));
        };
        match tokio::time::timeout(LAUNCH_TIMEOUT, rx).await {
            Ok(Ok(true)) => Ok(json!({"shown": true, "session_id": session_id, "focused": true})),
            Ok(Ok(false)) => Err(RpcError::new(codes::GUI_UNAVAILABLE, "观察窗口未能打开")),
            Ok(Err(_)) => Err(RpcError::new(
                codes::GUI_UNAVAILABLE,
                "观察窗口确认通道已关闭",
            )),
            Err(_) => Err(RpcError::new(
                codes::GUI_UNAVAILABLE,
                "等待观察窗口打开超时",
            )),
        }
    }
}

fn resolve_waiters(waiters: &mut Vec<oneshot::Sender<bool>>, value: bool) {
    for tx in waiters.drain(..) {
        let _ = tx.send(value);
    }
}

fn gui_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(env_path) = std::env::var("RSHELL_GUI_BIN") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            out.push(p);
            return out;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("rshell-gui.exe");
            if sibling.is_file() {
                out.push(sibling);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in [
            "target/debug/rshell-gui.exe",
            "target/release/rshell-gui.exe",
            "apps/gui/src-tauri/target/debug/rshell-gui.exe",
            "apps/gui/src-tauri/target/release/rshell-gui.exe",
        ] {
            let p = cwd.join(rel);
            if p.is_file() {
                out.push(p);
            }
        }
    }
    out
}

fn launch_gui(focus_session: Option<&str>, focus: bool) -> Result<(), String> {
    let path = gui_candidates()
        .into_iter()
        .next()
        .ok_or_else(|| "未找到 rshell-gui.exe".to_string())?;
    let mut cmd = Command::new(&path);
    cmd.arg("--observer");
    if focus {
        if let Some(target) = focus_session {
            cmd.arg("--focus-session").arg(target);
        }
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("启动 {} 失败：{e}", path.display()))
}
