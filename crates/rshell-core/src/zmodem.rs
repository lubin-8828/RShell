//! TOOL-04: Zmodem 传输状态机（zmodem2 驱动，无阻塞文件 I/O）。
//!
//! 运行时只负责协议与文件读写，通过 `outbox` 输出需要发往 SSH
//! 通道的原始字节，通过 `events` 输出 `zmodem.prompt/progress/finished`
//! 事件负载；由 `SessionActor` 负责实际发送与广播。

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rshell_types::{codes, RpcError, RpcResult};
use serde_json::{json, Value};
use zmodem2::{Action, Event, FileInfo, Position, Receiver, Sender};

const TEMP_PREFIX: &str = ".rshell-zmodem.part.";

enum Engine {
    Rx(Receiver),
    Tx(Sender),
}

struct RxSink {
    file: BufWriter<File>,
    final_path: PathBuf,
    temp_path: PathBuf,
    name: String,
    size: u64,
}

struct TxFile {
    path: PathBuf,
    name: String,
    size: u64,
}

/// 检测 SSH 原始输出中的 Zmodem 起始帧。
/// 返回起始下标与方向：`download`（远端 sz → 本地接收）或
/// `upload`（远端 rz → 本地上传）。
pub fn detect(bytes: &[u8]) -> Option<(usize, &'static str)> {
    if bytes.len() < 6 {
        return None;
    }
    for i in 0..=bytes.len() - 6 {
        if bytes[i] == b'*' && bytes[i + 1] == b'*' && bytes[i + 2] == 0x18 {
            let kind = bytes[i + 3];
            let ty = if kind == b'B' {
                let hi = hex_val(bytes[i + 4])?;
                let lo = hex_val(bytes[i + 5])?;
                (hi << 4) | lo
            } else if kind == b'A' || kind == b'C' {
                bytes[i + 4]
            } else {
                continue;
            };
            if ty == 0 {
                return Some((i, "download"));
            }
            if ty == 1 {
                return Some((i, "upload"));
            }
        }
    }
    None
}

pub fn hex_digit(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub struct ZmodemRuntime {
    pub transfer_id: String,
    pub session_id: String,
    pub direction: &'static str,
    pub outbox: Vec<u8>,
    events: Vec<(&'static str, Value)>,
    finished: bool,
    engine: Engine,
    pending_wire: Vec<u8>,
    waiting_accept: bool,
    pending_remote: Option<(String, u64)>,
    rx_sink: Option<RxSink>,
    tx_files: Vec<TxFile>,
    tx_current: Option<usize>,
    files_report: Vec<Value>,
    bytes_done: u64,
    bytes_total: u64,
    current_name: String,
    last_progress: Instant,
    cancel_requested: bool,
    rx_sent_zfin: bool,
    passthrough: Vec<u8>,
}

impl ZmodemRuntime {
    pub fn receiver(session_id: String, transfer_id: String) -> Result<Self, String> {
        let mut rx = Receiver::new().map_err(|e| format!("初始化 Zmodem 接收器失败：{e}"))?;
        rx.set_manual_file_accept(true);
        Ok(Self {
            transfer_id,
            session_id,
            direction: "download",
            outbox: Vec::new(),
            events: Vec::new(),
            finished: false,
            engine: Engine::Rx(rx),
            pending_wire: Vec::new(),
            waiting_accept: false,
            pending_remote: None,
            rx_sink: None,
            tx_files: Vec::new(),
            tx_current: None,
            files_report: Vec::new(),
            bytes_done: 0,
            bytes_total: 0,
            current_name: String::new(),
            last_progress: Instant::now(),
            cancel_requested: false,
            rx_sent_zfin: false,
            passthrough: Vec::new(),
        })
    }

    pub fn sender(session_id: String, transfer_id: String) -> Result<Self, String> {
        let tx = Sender::new().map_err(|e| format!("初始化 Zmodem 发送器失败：{e}"))?;
        let mut rt = Self {
            transfer_id,
            session_id,
            direction: "upload",
            outbox: Vec::new(),
            events: Vec::new(),
            finished: false,
            engine: Engine::Tx(tx),
            pending_wire: Vec::new(),
            waiting_accept: true,
            pending_remote: None,
            rx_sink: None,
            tx_files: Vec::new(),
            tx_current: None,
            files_report: Vec::new(),
            bytes_done: 0,
            bytes_total: 0,
            current_name: String::new(),
            last_progress: Instant::now(),
            cancel_requested: false,
            rx_sent_zfin: false,
            passthrough: Vec::new(),
        };
        rt.events.push((
            "zmodem.prompt",
            json!({
                "transfer_id": rt.transfer_id,
                "session_id": rt.session_id,
                "direction": "upload",
                "files": []
            }),
        ));
        Ok(rt)
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn drain_outbox(&mut self) -> Vec<Vec<u8>> {
        if self.outbox.is_empty() {
            return Vec::new();
        }
        vec![std::mem::take(&mut self.outbox)]
    }

    pub fn take_events(&mut self) -> Vec<(&'static str, Value)> {
        std::mem::take(&mut self.events)
    }

    pub fn take_passthrough(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.passthrough)
    }

    pub fn feed_wire(&mut self, wire: &[u8]) -> Result<(), String> {
        if self.finished {
            self.passthrough.extend_from_slice(wire);
            return Ok(());
        }
        if self.direction == "download" && self.rx_sent_zfin && !wire.is_empty() {
            // lrzsz 的 sz 在收到接收端 ZFIN 后直接退出，不发送协议要求的 "OO"。
            // 若后续到达的不是 "OO"（可能是单个 O 分包，也可能是 shell 提示符），
            // 直接判定完成，并把该批字节交回终端管线，避免提示符被协议引擎吞掉。
            let starts_oo = wire.len() >= 2 && &wire[..2] == b"OO";
            let single_o = wire == b"O";
            if !(starts_oo || single_o) {
                self.maybe_progress(true);
                self.finish("completed");
                self.passthrough.extend_from_slice(wire);
                return Ok(());
            }
        }
        if self.direction == "upload" {}
        self.pending_wire.extend_from_slice(wire);
        if self.waiting_accept {
            return Ok(());
        }
        self.pump()?;
        if self.finished && !self.pending_wire.is_empty() {
            let leftover = std::mem::take(&mut self.pending_wire);
            self.passthrough.extend_from_slice(&leftover);
        }
        Ok(())
    }

    fn pump(&mut self) -> Result<(), String> {
        loop {
            if self.finished || self.waiting_accept {
                break;
            }
            if !self.pending_wire.is_empty() {
                let consumed = match &mut self.engine {
                    Engine::Rx(rx) => rx.submit_wire(&self.pending_wire),
                    Engine::Tx(tx) => tx.submit_wire(&self.pending_wire),
                };
                match consumed {
                    Ok(0) => {}
                    Ok(n) => {
                        self.pending_wire.drain(..n);
                    }
                    Err(e) => {
                        self.fail(&format!("Zmodem 协议错误：{e}"));
                        break;
                    }
                }
            }
            let mut stop = false;
            let mut idle = false;
            let mut err_msg: Option<String> = None;
            let mut finish_status: Option<&'static str> = None;
            let mut completed_sink: Option<RxSink> = None;
            match &mut self.engine {
                Engine::Rx(rx) => match rx.poll() {
                    Action::WriteWire(data) => {
                        let bytes = data.to_vec();
                        if wire_is_zfin(&bytes) {
                            self.rx_sent_zfin = true;
                        }
                        rx.wire_written(bytes.len());
                        self.outbox.extend_from_slice(&bytes);
                    }
                    Action::WriteFile(data) => {
                        let data = data.to_vec();
                        let n = data.len();
                        if let Some(sink) = self.rx_sink.as_mut() {
                            match sink.file.write_all(&data) {
                                Ok(()) => {
                                    let _ = rx.file_written(n);
                                    self.bytes_done += n as u64;
                                }
                                Err(e) => {
                                    err_msg = Some(format!("写入文件失败：{e}"));
                                    stop = true;
                                }
                            }
                        } else {
                            err_msg = Some("Zmodem 接收状态缺失文件句柄".into());
                            stop = true;
                        }
                    }
                    Action::Event(Event::FileStarted(info)) => {
                        let name = String::from_utf8_lossy(info.name).to_string();
                        let size = info.size.map(|p| p.get() as u64).unwrap_or(0);
                        self.pending_remote = Some((name.clone(), size));
                        self.waiting_accept = true;
                        self.events.push((
                            "zmodem.prompt",
                            json!({
                                "transfer_id": self.transfer_id,
                                "session_id": self.session_id,
                                "direction": "download",
                                "files": [{ "name": name, "size": size }]
                            }),
                        ));
                        stop = true;
                    }
                    Action::Event(Event::FileCompleted) => {
                        completed_sink = self.rx_sink.take();
                    }
                    Action::Event(Event::SessionCompleted) => {
                        finish_status = Some("completed");
                        stop = true;
                    }
                    Action::Event(Event::Aborted) => {
                        finish_status = Some(if self.cancel_requested {
                            "cancelled"
                        } else {
                            "failed"
                        });
                        stop = true;
                    }
                    Action::Idle => {
                        idle = true;
                        stop = true;
                    }
                    _ => {}
                },
                Engine::Tx(tx) => match tx.poll() {
                    Action::WriteWire(data) => {
                        let bytes = data.to_vec();
                        tx.wire_written(bytes.len());
                        self.outbox.extend_from_slice(&bytes);
                    }
                    Action::ReadFile { offset, max_len } => {
                        if self.tx_current.is_none() && !self.tx_files.is_empty() {
                            self.tx_current = Some(0);
                        }
                        let result = self
                            .tx_current
                            .and_then(|i| self.tx_files.get(i))
                            .ok_or_else(|| "Zmodem 上传状态缺少当前文件".to_string())
                            .and_then(|f| {
                                let mut file = File::open(&f.path)
                                    .map_err(|e| format!("打开文件失败：{e}"))?;
                                file.seek(SeekFrom::Start(offset.get() as u64))
                                    .map_err(|e| format!("定位文件失败：{e}"))?;
                                let mut buf = vec![0u8; max_len.min(64 * 1024)];
                                let n = file
                                    .read(&mut buf)
                                    .map_err(|e| format!("读取文件失败：{e}"))?;
                                buf.truncate(n);
                                Ok(buf)
                            });
                        match result {
                            Ok(buf) => {
                                if let Err(e) = tx.submit_file(&buf) {
                                    err_msg = Some(format!("Zmodem 写入失败：{e}"));
                                    stop = true;
                                } else {
                                    self.bytes_done += buf.len() as u64;
                                }
                            }
                            Err(e) => {
                                err_msg = Some(e);
                                stop = true;
                            }
                        }
                    }
                    Action::Event(Event::FileStarted(info)) => {
                        let name = String::from_utf8_lossy(info.name).to_string();
                        if let Some(idx) = self.tx_files.iter().position(|f| f.name == name) {
                            self.tx_current = Some(idx);
                            let f = &self.tx_files[idx];
                            self.current_name = f.name.clone();
                            self.bytes_total = self.tx_files.iter().map(|x| x.size).sum();
                        }
                    }
                    Action::Event(Event::FileCompleted) => {
                        if let Some(idx) = self.tx_current.take() {
                            if let Some(f) = self.tx_files.get(idx) {
                                let skipped = tx.last_file_skipped();
                                self.files_report.push(json!({
                                    "name": f.name,
                                    "path": f.path.to_string_lossy(),
                                    "size": f.size,
                                    "status": if skipped { "skipped" } else { "completed" }
                                }));
                            }
                            if idx + 1 < self.tx_files.len() {
                                self.tx_current = Some(idx + 1);
                                self.current_name = self.tx_files[idx + 1].name.clone();
                            }
                        }
                    }
                    Action::Event(Event::SessionCompleted) => {
                        finish_status = Some("completed");
                        stop = true;
                    }
                    Action::Event(Event::Aborted) => {
                        finish_status = Some(if self.cancel_requested {
                            "cancelled"
                        } else {
                            "failed"
                        });
                        stop = true;
                    }
                    Action::Idle => {
                        idle = true;
                        stop = true;
                    }
                    _ => {}
                },
            }
            if let Some(sink) = completed_sink {
                let mut sink = sink;
                let _ = sink.file.flush();
                drop(sink.file);
                let temp = sink.temp_path.clone();
                let final_path = sink.final_path.clone();
                if final_path.exists() {
                    let _ = std::fs::remove_file(&final_path);
                }
                match std::fs::rename(&temp, &final_path) {
                    Ok(()) => self.files_report.push(json!({
                        "name": sink.name,
                        "path": final_path.to_string_lossy(),
                        "size": sink.size,
                        "status": "completed"
                    })),
                    Err(e) => {
                        let _ = std::fs::remove_file(&temp);
                        self.files_report.push(json!({
                            "name": sink.name,
                            "status": "failed",
                            "error": format!("重命名文件失败：{e}")
                        }));
                    }
                }
            }
            if let Some(e) = err_msg {
                self.fail(&e);
                break;
            }
            if let Some(st) = finish_status {
                self.maybe_progress(true);
                self.finish(st);
                break;
            }
            self.maybe_progress(false);
            if stop || idle || self.finished || self.waiting_accept {
                break;
            }
        }
        Ok(())
    }

    pub fn accept(&mut self, params: &Value) -> RpcResult<()> {
        if self.finished {
            return Err(RpcError::new(
                codes::ZMODEM_NOT_PENDING,
                "没有待处理的 Zmodem 传输",
            ));
        }
        let result = if self.direction == "download" {
            self.accept_download(params)
        } else {
            self.accept_upload(params)
        };
        match result {
            Ok(()) => self
                .pump()
                .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e)),
            Err(e) => Err(e),
        }
    }

    fn accept_download(&mut self, params: &Value) -> RpcResult<()> {
        let (remote_name, size) = self
            .pending_remote
            .clone()
            .ok_or_else(|| RpcError::new(codes::ZMODEM_NOT_PENDING, "没有待确认的下载文件"))?;
        let save_dir = params
            .get("save_dir")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(default_download_dir);
        std::fs::create_dir_all(&save_dir)
            .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("创建保存目录失败：{e}")))?;
        let safe_name = sanitize_filename(&remote_name);
        let policy = params
            .get("conflict_policy")
            .and_then(|v| v.as_str())
            .unwrap_or("rename");
        let mut final_path = save_dir.join(&safe_name);
        if final_path.exists() {
            match policy {
                "skip" => {
                    if let Engine::Rx(rx) = &mut self.engine {
                        rx.skip_file().map_err(|e| {
                            RpcError::new(codes::INTERNAL_ERROR, format!("跳过文件失败：{e}"))
                        })?;
                    }
                    self.files_report
                        .push(json!({"name": safe_name, "size": size, "status": "skipped"}));
                    self.waiting_accept = false;
                    self.pending_remote = None;
                    self.maybe_progress(true);
                    return Ok(());
                }
                "overwrite" => {}
                _ => {
                    final_path = unique_path(&save_dir, &safe_name);
                }
            }
        }
        let temp_path = save_dir.join(format!("{TEMP_PREFIX}{}", self.transfer_id));
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp_path)
            .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("创建临时文件失败：{e}")))?;
        self.rx_sink = Some(RxSink {
            file: BufWriter::new(file),
            final_path,
            temp_path,
            name: safe_name.clone(),
            size,
        });
        if let Engine::Rx(rx) = &mut self.engine {
            if let Err(e) = rx.accept_file_at(0) {
                if let Some(sink) = self.rx_sink.take() {
                    let _ = std::fs::remove_file(&sink.temp_path);
                }
                return Err(RpcError::new(
                    codes::INTERNAL_ERROR,
                    format!("接受文件失败：{e}"),
                ));
            }
        }
        self.waiting_accept = false;
        self.pending_remote = None;
        self.current_name = safe_name;
        self.bytes_done = 0;
        self.bytes_total = size;
        self.maybe_progress(true);
        Ok(())
    }

    fn accept_upload(&mut self, params: &Value) -> RpcResult<()> {
        let files = params
            .get("files")
            .and_then(|v| v.as_array())
            .ok_or_else(|| RpcError::invalid("缺少 files 数组"))?;
        if files.is_empty() {
            return Err(RpcError::invalid("files 不能为空"));
        }
        let mut tx_files = Vec::new();
        for item in files {
            let path_str = item
                .as_str()
                .ok_or_else(|| RpcError::invalid("files 元素必须是路径字符串"))?;
            let path = PathBuf::from(path_str);
            let meta = std::fs::metadata(&path).map_err(|e| {
                RpcError::new(
                    codes::FILE_IO_ERROR,
                    format!("无法读取文件 {path_str}：{e}"),
                )
            })?;
            if !meta.is_file() {
                return Err(RpcError::new(
                    codes::FILE_IO_ERROR,
                    format!("不是普通文件：{path_str}"),
                ));
            }
            let size = meta.len();
            if size > u32::MAX as u64 {
                return Err(RpcError::new(
                    codes::RESOURCE_LIMIT,
                    "文件超过 Zmodem 4GiB 上限",
                ));
            }
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "upload.bin".to_string());
            tx_files.push(TxFile {
                path,
                name: name.clone(),
                size,
            });
            if let Engine::Tx(tx) = &mut self.engine {
                tx.start_file(FileInfo::new(
                    name.as_bytes(),
                    Some(Position::new(size as u32)),
                ))
                .map_err(|e| {
                    RpcError::new(codes::INTERNAL_ERROR, format!("Zmodem 添加文件失败：{e}"))
                })?;
            }
        }
        if let Engine::Tx(tx) = &mut self.engine {
            tx.finish().map_err(|e| {
                RpcError::new(codes::INTERNAL_ERROR, format!("Zmodem 开始传输失败：{e}"))
            })?;
        }
        self.bytes_total = tx_files.iter().map(|f| f.size).sum();
        self.bytes_done = 0;
        self.tx_files = tx_files;
        self.tx_current = if self.tx_files.is_empty() {
            None
        } else {
            Some(0)
        };
        self.current_name = self
            .tx_files
            .first()
            .map(|f| f.name.clone())
            .unwrap_or_default();
        self.waiting_accept = false;
        self.maybe_progress(true);
        Ok(())
    }

    pub fn cancel(&mut self) -> RpcResult<()> {
        if self.finished {
            return Ok(());
        }
        self.cancel_requested = true;
        self.waiting_accept = false;
        if let Some(sink) = self.rx_sink.take() {
            let _ = std::fs::remove_file(&sink.temp_path);
        }
        match &mut self.engine {
            Engine::Rx(rx) => {
                let _ = rx.abort();
            }
            Engine::Tx(tx) => tx.abort(),
        }
        let _ = self.pump();
        if !self.finished {
            self.finish("cancelled");
        }
        Ok(())
    }

    fn maybe_progress(&mut self, force: bool) {
        if !force && self.last_progress.elapsed() < Duration::from_millis(100) {
            return;
        }
        if self.bytes_done == 0 && !force {
            return;
        }
        self.last_progress = Instant::now();
        self.events.push((
            "zmodem.progress",
            json!({
                "transfer_id": self.transfer_id,
                "session_id": self.session_id,
                "direction": self.direction,
                "file_name": self.current_name,
                "bytes_done": self.bytes_done,
                "bytes_total": self.bytes_total,
                "files": self.files_report
            }),
        ));
    }

    fn finish(&mut self, status: &'static str) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.cleanup_temp();
        self.events.push((
            "zmodem.finished",
            json!({
                "transfer_id": self.transfer_id,
                "session_id": self.session_id,
                "direction": self.direction,
                "status": status,
                "files": self.files_report
            }),
        ));
    }

    fn fail(&mut self, message: &str) {
        if self.finished {
            return;
        }
        self.cleanup_temp();
        self.finished = true;
        self.events.push((
            "zmodem.finished",
            json!({
                "transfer_id": self.transfer_id,
                "session_id": self.session_id,
                "direction": self.direction,
                "status": "failed",
                "error": message,
                "files": self.files_report
            }),
        ));
    }

    fn cleanup_temp(&mut self) {
        if let Some(sink) = self.rx_sink.take() {
            let _ = std::fs::remove_file(&sink.temp_path);
        }
    }
}

impl Drop for ZmodemRuntime {
    fn drop(&mut self) {
        self.cleanup_temp();
    }
}

fn wire_is_zfin(data: &[u8]) -> bool {
    if data.len() < 6 || &data[..3] != b"**\x18" {
        return false;
    }
    match data[3] {
        b'B' => match (hex_val(data[4]), hex_val(data[5])) {
            (Some(hi), Some(lo)) => ((hi << 4) | lo) == 8,
            _ => false,
        },
        b'A' | b'C' => data[4] == 8,
        _ => false,
    }
}

fn default_download_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn sanitize_filename(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .unwrap_or("download.bin");
    let mut out = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_end_matches(['.', ' ']).to_string();
    let mut clean = if trimmed.is_empty() {
        "download.bin".to_string()
    } else {
        trimmed
    };
    let stem = clean
        .split('.')
        .next()
        .unwrap_or(&clean)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        clean = format!("_{clean}");
    }
    clean
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..=9999 {
        let candidate = dir.join(format!("{stem} ({i}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.tmp{ext}", std::process::id()))
}
