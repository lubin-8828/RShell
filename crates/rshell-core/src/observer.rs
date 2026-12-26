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

type GuiLauncher = Arc<dyn Fn(Option<&str>, bool) -> Result<(), String> + Send + Sync>;

struct ObserverState {
    suppressed: bool,
    auto_show: bool,
    /// All GUI connections (main windows + observer windows); used for
    /// broadcasting daemon events and addressing a single window by conn id.
    gui_conns: HashMap<String, mpsc::UnboundedSender<EventFrame>>,
    /// Only connections that handshook as `client="observer"`.
    observer_conns: HashSet<String>,
    /// Observer connections that reported `ui.observer_opened` and are still
    /// alive; always a subset of `observer_conns`.
    open_gui: HashSet<String>,
    waiters: Vec<oneshot::Sender<bool>>,
    last_auto_attempt: Option<Instant>,
    last_failure: Option<Instant>,
}

pub struct ObserverCoordinator {
    state: Mutex<ObserverState>,
    config: Arc<Mutex<ConfigStore>>,
    launcher: GuiLauncher,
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
        Self::with_launcher(config, Arc::new(launch_gui))
    }

    fn with_launcher(config: Arc<Mutex<ConfigStore>>, launcher: GuiLauncher) -> Self {
        let suppressed = read_bool_setting(&config, SUPPRESSED_SETTING, false);
        let auto_show = read_bool_setting(&config, AUTO_SHOW_SETTING, true);
        Self {
            state: Mutex::new(ObserverState {
                suppressed,
                auto_show,
                gui_conns: HashMap::new(),
                observer_conns: HashSet::new(),
                open_gui: HashSet::new(),
                waiters: Vec::new(),
                last_auto_attempt: None,
                last_failure: None,
            }),
            config,
            launcher,
        }
    }

    fn persist_suppressed(&self, value: bool) {
        if let Ok(cfg) = self.config.lock() {
            let _ = cfg.set_setting(SUPPRESSED_SETTING, if value { "true" } else { "false" });
        }
    }

    pub fn register_gui(
        &self,
        conn_id: String,
        tx: mpsc::UnboundedSender<EventFrame>,
        is_observer: bool,
    ) {
        if let Ok(mut st) = self.state.lock() {
            if is_observer {
                st.observer_conns.insert(conn_id.clone());
            }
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
            st.observer_conns.remove(conn_id);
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
        if !st.observer_conns.contains(conn_id) {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有观察窗口连接可以上报观察窗口状态",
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
        if !st.observer_conns.contains(conn_id) {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有观察窗口连接可以上报观察窗口状态",
            ));
        }
        st.open_gui.remove(conn_id);
        let last_closed = st.open_gui.is_empty();
        let suppressed = if last_closed {
            st.suppressed = true;
            resolve_waiters(&mut st.waiters, false);
            true
        } else {
            st.suppressed
        };
        drop(st);
        if last_closed {
            self.persist_suppressed(true);
        }
        Ok(json!({"ok": true, "suppressed": suppressed}))
    }

    /// Called after a new Agent session has been registered.
    ///
    /// `allow_auto_launch == false` (`--no-show`, CLI-10): never start or show
    /// the observer window. If the observer window is already open, still push
    /// an incremental tab update (OBS-06: an open window gains a new tab without
    /// stealing focus).
    pub fn on_agent_session_created(&self, session_id: &str, allow_auto_launch: bool) {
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
                false
            }
        };
        if window_open {
            self.send_command_to_open(Some(session_id), false, "new_session");
            return;
        }
        if launch {
            match (self.launcher)(Some(session_id), false) {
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

    /// Force show the observer window / focus a session tab. Always clears the
    /// persisted suppression state first (OBS-06 / CLI-11).
    pub async fn show_session(&self, session_id: &str) -> RpcResult<Value> {
        if let Ok(cfg) = self.config.lock() {
            let _ = cfg.set_setting(SUPPRESSED_SETTING, "false");
        }
        let (already_open, rx) = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "observer state poisoned"))?;
            st.suppressed = false;
            let already_open = !st.open_gui.is_empty();
            let rx = if already_open {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                st.waiters.push(tx);
                Some(rx)
            };
            (already_open, rx)
        };

        if already_open {
            // Send focus only to observer connections that already reported open;
            // a main-window connection must never be treated as the observer.
            self.send_command_to_open(Some(session_id), true, "show");
            return Ok(json!({"shown": true, "session_id": session_id, "focused": true}));
        }

        (self.launcher)(Some(session_id), true)
            .map_err(|e| RpcError::new(codes::GUI_UNAVAILABLE, format!("无法启动观察窗口：{e}")))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(
        settings: &[(&str, &str)],
    ) -> (ObserverCoordinator, Arc<Mutex<Vec<(Option<String>, bool)>>>) {
        let config = Arc::new(Mutex::new(
            ConfigStore::open_in_memory().expect("in-memory config"),
        ));
        for (key, value) in settings {
            config
                .lock()
                .unwrap()
                .set_setting(key, value)
                .expect("set test setting");
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_ref = calls.clone();
        let launcher: GuiLauncher = Arc::new(move |target, focus| {
            calls_ref
                .lock()
                .unwrap()
                .push((target.map(str::to_string), focus));
            Ok(())
        });
        (ObserverCoordinator::with_launcher(config, launcher), calls)
    }

    fn register(
        coord: &ObserverCoordinator,
        id: &str,
        is_observer: bool,
    ) -> mpsc::UnboundedReceiver<EventFrame> {
        let (tx, rx) = mpsc::unbounded_channel();
        coord.register_gui(id.to_string(), tx, is_observer);
        rx
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        for _ in 0..100 {
            if condition() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("condition not reached");
    }

    #[tokio::test]
    async fn main_gui_is_not_observer_and_show_launches_independent_window() {
        let (coord, calls) = setup(&[]);
        let coord = Arc::new(coord);
        let mut main_rx = register(&coord, "c1", false);

        let err = coord.observer_opened("c1").unwrap_err();
        assert_eq!(err.code, codes::PERMISSION_DENIED);
        let err = coord.observer_closed("c1").unwrap_err();
        assert_eq!(err.code, codes::PERMISSION_DENIED);

        let task = tokio::spawn({
            let coord = coord.clone();
            async move { coord.show_session("s1").await }
        });
        wait_until(|| !calls.lock().unwrap().is_empty()).await;
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[(Some("s1".to_string()), true)]
        );
        assert!(
            main_rx.try_recv().is_err(),
            "main window must not get ui.command"
        );

        let _obs_rx = register(&coord, "obs1", true);
        let opened = coord.observer_opened("obs1").unwrap();
        assert_eq!(opened["suppressed"], false);
        let result = task
            .await
            .unwrap()
            .expect("show succeeds after observer opens");
        assert_eq!(result["shown"], true);
        assert_eq!(result["focused"], true);
        assert!(main_rx.try_recv().is_err());
    }

    #[test]
    fn new_session_launches_observer_even_when_main_gui_is_connected() {
        let (coord, calls) = setup(&[]);
        let mut main_rx = register(&coord, "c1", false);

        coord.on_agent_session_created("s1", true);

        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[(Some("s1".to_string()), false)]
        );
        assert!(
            main_rx.try_recv().is_err(),
            "main window must not get ui.command"
        );
        assert_eq!(coord.status(), (false, false));
    }

    #[tokio::test]
    async fn open_observer_receives_focus_command_without_launch() {
        let (coord, calls) = setup(&[]);
        let mut obs_rx = register(&coord, "obs1", true);
        coord.observer_opened("obs1").unwrap();

        let result = coord.show_session("s1").await.unwrap();
        assert_eq!(result["focused"], true);
        assert!(calls.lock().unwrap().is_empty());

        let frame = obs_rx.try_recv().unwrap();
        assert_eq!(frame.event, "ui.command");
        assert_eq!(frame.payload["command"], "ensure_observer");
        assert_eq!(frame.payload["target"], "s1");
        assert_eq!(frame.payload["focus"], true);
        assert_eq!(frame.payload["reason"], "show");
    }

    #[tokio::test]
    async fn new_session_with_open_observer_increments_tabs_without_launch() {
        let (coord, calls) = setup(&[]);
        let mut obs_rx = register(&coord, "obs1", true);
        coord.observer_opened("obs1").unwrap();

        coord.on_agent_session_created("s2", false);

        assert!(calls.lock().unwrap().is_empty());
        let frame = obs_rx.try_recv().unwrap();
        assert_eq!(frame.event, "ui.command");
        assert_eq!(frame.payload["target"], "s2");
        assert_eq!(frame.payload["focus"], false);
        assert_eq!(frame.payload["reason"], "new_session");
    }

    #[test]
    fn only_last_observer_close_suppresses_and_opened_clears_it() {
        let (coord, _calls) = setup(&[]);
        let mut _rx1 = register(&coord, "obs1", true);
        let mut _rx2 = register(&coord, "obs2", true);
        coord.observer_opened("obs1").unwrap();
        coord.observer_opened("obs2").unwrap();
        assert_eq!(coord.status(), (true, false));

        let closed1 = coord.observer_closed("obs1").unwrap();
        assert_eq!(closed1["suppressed"], false);
        assert_eq!(coord.status(), (true, false));

        let closed2 = coord.observer_closed("obs2").unwrap();
        assert_eq!(closed2["suppressed"], true);
        assert_eq!(coord.status(), (false, true));

        coord.observer_opened("obs1").unwrap();
        assert_eq!(coord.status(), (true, false));
    }

    #[test]
    fn no_show_and_auto_show_false_skip_auto_launch() {
        let (coord, calls) = setup(&[]);
        coord.on_agent_session_created("s1", false);
        assert!(calls.lock().unwrap().is_empty());

        let (coord2, calls2) = setup(&[(AUTO_SHOW_SETTING, "false")]);
        coord2.on_agent_session_created("s2", true);
        assert!(calls2.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn observer_closed_without_open_resolves_show_waiter() {
        let (coord, calls) = setup(&[]);
        let coord = Arc::new(coord);
        let task = tokio::spawn({
            let coord = coord.clone();
            async move { coord.show_session("s1").await }
        });
        wait_until(|| !calls.lock().unwrap().is_empty()).await;
        let _obs_rx = register(&coord, "obs1", true);
        let closed = coord.observer_closed("obs1").unwrap();
        assert_eq!(closed["suppressed"], true);

        let err = task.await.unwrap().unwrap_err();
        assert_eq!(err.code, codes::GUI_UNAVAILABLE);
        assert_eq!(err.message, "观察窗口未能打开");
    }
}
