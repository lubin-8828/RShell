//! Shadow terminal (alacritty_terminal), decoding, output filtering and text capture.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
pub use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::{Config as TermConfig, Term};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Processor};
use rshell_types::TermSize;
use serde::{Deserialize, Serialize};

pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;

// ---------------------------------------------------------------------------
// Encoding & decoding
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EncodingKind {
    #[serde(rename = "UTF-8")]
    #[default]
    Utf8,
    #[serde(rename = "GBK")]
    Gbk,
    #[serde(rename = "GB18030")]
    Gb18030,
    #[serde(rename = "Big5")]
    Big5,
    #[serde(rename = "Shift_JIS")]
    ShiftJis,
    #[serde(rename = "UTF-16LE")]
    Utf16Le,
}

impl EncodingKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().replace('_', "-").as_str() {
            "UTF-8" | "UTF8" => Some(Self::Utf8),
            "GBK" | "CP936" => Some(Self::Gbk),
            "GB18030" => Some(Self::Gb18030),
            "BIG5" | "BIG-5" => Some(Self::Big5),
            "SHIFT-JIS" | "SHIFTJIS" | "SJIS" | "CP932" => Some(Self::ShiftJis),
            "UTF-16LE" | "UTF16LE" => Some(Self::Utf16Le),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Gbk => "GBK",
            Self::Gb18030 => "GB18030",
            Self::Big5 => "Big5",
            Self::ShiftJis => "Shift_JIS",
            Self::Utf16Le => "UTF-16LE",
        }
    }

    fn encoding_rs(&self) -> Option<&'static encoding_rs::Encoding> {
        match self {
            Self::Utf8 => None,
            Self::Gbk => Some(encoding_rs::GBK),
            Self::Gb18030 => Some(encoding_rs::GB18030),
            Self::Big5 => Some(encoding_rs::BIG5),
            Self::ShiftJis => Some(encoding_rs::SHIFT_JIS),
            Self::Utf16Le => Some(encoding_rs::UTF_16LE),
        }
    }
}

/// Incremental byte decoder supporting UTF-8 across chunk boundaries and legacy encodings.
pub struct StreamDecoder {
    kind: EncodingKind,
    pending_utf8: Vec<u8>,
    pending_raw: Vec<u8>,
    decoder: Option<encoding_rs::Decoder>,
}

impl StreamDecoder {
    pub fn new(kind: EncodingKind) -> Self {
        Self {
            kind,
            pending_utf8: Vec::new(),
            pending_raw: Vec::new(),
            decoder: kind
                .encoding_rs()
                .map(|e| e.new_decoder_without_bom_handling()),
        }
    }

    pub fn set_encoding(&mut self, kind: EncodingKind) {
        *self = Self::new(kind);
    }

    pub fn encoding(&self) -> EncodingKind {
        self.kind
    }

    pub fn decode(&mut self, bytes: &[u8]) -> String {
        match self.kind {
            EncodingKind::Utf8 => self.decode_utf8(bytes),
            _ => self.decode_legacy(bytes),
        }
    }

    pub fn finish(&mut self) -> String {
        match self.kind {
            EncodingKind::Utf8 => {
                let out = String::from_utf8_lossy(&self.pending_utf8).into_owned();
                self.pending_utf8.clear();
                out
            }
            _ => {
                let mut out = String::new();
                if let Some(dec) = self.decoder.as_mut() {
                    let (_, _, _) = dec.decode_to_string(&[], &mut out, true);
                }
                self.pending_raw.clear();
                out
            }
        }
    }

    fn decode_utf8(&mut self, bytes: &[u8]) -> String {
        self.pending_utf8.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            if self.pending_utf8.is_empty() {
                break;
            }
            match std::str::from_utf8(&self.pending_utf8) {
                Ok(s) => {
                    out.push_str(s);
                    self.pending_utf8.clear();
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        let s =
                            unsafe { std::str::from_utf8_unchecked(&self.pending_utf8[..valid]) };
                        out.push_str(s);
                    }
                    match e.error_len() {
                        Some(bad_len) => {
                            out.push('\u{FFFD}');
                            self.pending_utf8.drain(..valid + bad_len);
                        }
                        None => {
                            self.pending_utf8.drain(..valid);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    fn decode_legacy(&mut self, bytes: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.pending_raw);
        input.extend_from_slice(bytes);
        let mut out = String::new();
        if let Some(dec) = self.decoder.as_mut() {
            let mut offset = 0usize;
            out.reserve(input.len().saturating_mul(3).max(16));
            while offset < input.len() {
                let (res, read, _) = dec.decode_to_string(&input[offset..], &mut out, false);
                offset += read;
                match res {
                    encoding_rs::CoderResult::InputEmpty => break,
                    encoding_rs::CoderResult::OutputFull => {
                        out.reserve(256);
                        if read == 0 && out.capacity() == 0 {
                            break;
                        }
                    }
                }
            }
            self.pending_raw = input[offset..].to_vec();
        } else {
            out.push_str(&String::from_utf8_lossy(&input));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// OSC 6973 / cmd sentinel filter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    Start {
        nonce: String,
        cwd: String,
    },
    Done {
        nonce: String,
        exit_code: i32,
        cwd: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Marker(Marker),
}

#[derive(Debug, Default)]
pub struct FilterOutput {
    pub clean: String,
    pub markers: Vec<Marker>,
    /// Clean text and markers in their original stream order.
    pub segments: Vec<Segment>,
}

impl FilterOutput {
    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.clean.push_str(text);
        match self.segments.last_mut() {
            Some(Segment::Text(last)) => last.push_str(text),
            _ => self.segments.push(Segment::Text(text.to_string())),
        }
    }

    fn push_marker(&mut self, marker: Marker) {
        self.markers.push(marker.clone());
        self.segments.push(Segment::Marker(marker));
    }
}

/// Removes RShell private OSC 6973 sequences and cmd sentinel lines from a decoded stream.
pub struct OutputFilter {
    osc_pending: String,
    line_pending: String,
    cmd_mode: bool,
}

impl OutputFilter {
    pub fn new(cmd_mode: bool) -> Self {
        Self {
            osc_pending: String::new(),
            line_pending: String::new(),
            cmd_mode,
        }
    }

    pub fn process(&mut self, input: &str) -> FilterOutput {
        if self.cmd_mode {
            return self.process_cmd(input);
        }
        self.osc_pending.push_str(input);
        let mut out = FilterOutput::default();
        let mut work = std::mem::take(&mut self.osc_pending);
        loop {
            let Some(pos) = work.find('\x1b') else {
                out.push_text(&work);
                work.clear();
                break;
            };
            if pos > 0 {
                out.push_text(&work[..pos]);
                work.drain(..pos);
            }
            // work starts with ESC now.
            let rest = &work[1..];
            if rest.is_empty() {
                break; // hold ESC
            }
            if rest.starts_with(']') {
                let candidate = &work[..work.len().min(7)];
                // Is this a prefix of ESC ] 6973; ?
                if candidate.len() < 7 && "]\x1b".is_empty() {
                    // unreachable
                }
                if "6973;".starts_with(&rest[1..rest.len().min(6)]) || rest.starts_with("6973;") {
                    let prefix = "\x1b]6973;";
                    if work.len() < prefix.len() {
                        if prefix.starts_with(&work) {
                            break; // hold partial prefix
                        }
                    }
                    if work.starts_with(prefix) {
                        // Find terminator BEL or ST.
                        let body_start = prefix.len();
                        let mut end: Option<(usize, usize)> = None; // (body_end, seq_end)
                        for (i, ch) in work[body_start..].char_indices() {
                            let idx = body_start + i;
                            if ch == '\x07' {
                                end = Some((idx, idx + 1));
                                break;
                            }
                            if ch == '\x1b' && work[idx..].starts_with("\x1b\\") {
                                end = Some((idx, idx + 2));
                                break;
                            }
                        }
                        match end {
                            Some((body_end, seq_end)) => {
                                let body = &work[body_start..body_end];
                                if let Some(m) = parse_osc_body(body) {
                                    out.push_marker(m);
                                }
                                work.drain(..seq_end);
                                continue;
                            }
                            None => break, // hold unfinished OSC
                        }
                    }
                }
            }
            // Not a marker sequence: emit ESC literally and preserve arbitrary ESC
            // sequences verbatim up to the next ESC.
            out.push_text("\x1b");
            work.drain(..1);
            if let Some(next_esc) = work.find('\x1b') {
                out.push_text(&work[..next_esc]);
                work.drain(..next_esc);
            } else {
                out.push_text(&work);
                work.clear();
            }
        }
        self.osc_pending = work;
        out
    }

    fn process_cmd(&mut self, input: &str) -> FilterOutput {
        self.line_pending.push_str(input);
        let mut out = FilterOutput::default();
        loop {
            if self.line_pending.is_empty() {
                break;
            }
            if self.line_pending.starts_with('\x1b') {
                // Forward VT sequences (including DSR queries) immediately; ConPTY
                // often positions the cursor right after a command's last output
                // without emitting a newline, so line-based buffering would hang.
                match escape_sequence_len(&self.line_pending) {
                    Some(n) => {
                        let seq: String = self.line_pending.drain(..n).collect();
                        out.push_text(&seq);
                        continue;
                    }
                    None => break,
                }
            }
            let boundary = self
                .line_pending
                .char_indices()
                .find(|(_, c)| matches!(c, '\r' | '\n' | '\x1b'))
                .map(|(i, _)| i);
            let Some(idx) = boundary else {
                // PowerShell prompts and echoed input often arrive without a CR/LF.
                // Only hold a tail that could still become a cmd-mode sentinel;
                // everything else must be forwarded immediately or the prompt is
                // never rendered.
                if !cmd_tail_may_be_sentinel(&self.line_pending) {
                    let text = std::mem::take(&mut self.line_pending);
                    out.push_text(&text);
                }
                break;
            };
            if idx > 0 {
                let chunk: String = self.line_pending.drain(..idx).collect();
                let visible = strip_terminal_escapes(&chunk);
                if let Some(marker) = parse_cmd_sentinel(visible.trim()) {
                    out.push_marker(marker);
                    if self.line_pending.starts_with("\r\n") {
                        self.line_pending.drain(..2);
                    } else if self.line_pending.starts_with('\r')
                        || self.line_pending.starts_with('\n')
                    {
                        self.line_pending.drain(..1);
                    }
                } else {
                    out.push_text(&chunk);
                }
                continue;
            }
            // Boundary is CR/LF (ESC at index 0 was handled above).
            if self.line_pending.starts_with("\r\n") {
                out.push_text("\r\n");
                self.line_pending.drain(..2);
            } else {
                let ch = self.line_pending.chars().next().unwrap();
                out.push_text(&ch.to_string());
                self.line_pending.drain(..ch.len_utf8());
            }
        }
        out
    }

    pub fn finish(&mut self) -> FilterOutput {
        let mut out = FilterOutput::default();
        if !self.osc_pending.is_empty() {
            let pending = std::mem::take(&mut self.osc_pending);
            out.push_text(&pending);
        }
        if self.cmd_mode && !self.line_pending.is_empty() {
            let line = std::mem::take(&mut self.line_pending);
            let visible = strip_terminal_escapes(&line);
            if let Some(marker) = parse_cmd_sentinel(visible.trim()) {
                out.push_marker(marker);
            } else {
                out.push_text(&line);
            }
        }
        out
    }
}

fn parse_osc_body(body: &str) -> Option<Marker> {
    let mut parts = body.split(';');
    match parts.next()? {
        "S" => {
            let nonce = parts.next()?.to_string();
            let cwd = parts.collect::<Vec<_>>().join(";");
            Some(Marker::Start { nonce, cwd })
        }
        "D" => {
            let nonce = parts.next()?.to_string();
            let ec = parts.next()?.parse::<i32>().unwrap_or(0);
            let cwd = parts.collect::<Vec<_>>().join(";");
            Some(Marker::Done {
                nonce,
                exit_code: ec,
                cwd,
            })
        }
        _ => None,
    }
}

/// Removes terminal escape sequences so protocol sentinels can be recognized even when
/// ConPTY prefixes a line with cursor/attribute control sequences.
fn escape_sequence_len(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&0x1b) {
        return Some(0);
    }
    if bytes.len() < 2 {
        return None;
    }
    match bytes[1] {
        b'[' => {
            for (i, b) in bytes.iter().enumerate().skip(2) {
                if (0x40..=0x7e).contains(b) {
                    return Some(i + 1);
                }
            }
            None
        }
        b']' => {
            let mut i = 2;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    return Some(i + 1);
                }
                if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    return Some(i + 2);
                }
                i += 1;
            }
            None
        }
        _ => Some(2),
    }
}

fn strip_terminal_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                while let Some(ch) = chars.next() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn cmd_tail_may_be_sentinel(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    ["__RSHELL_START_", "__RSHELL_DONE_"]
        .iter()
        .any(|prefix| prefix.starts_with(trimmed) || trimmed.starts_with(prefix))
}

fn parse_cmd_sentinel(line: &str) -> Option<Marker> {
    let line = line.trim_end_matches('\r');
    if let Some(rest) = line.strip_prefix("__RSHELL_START_") {
        let nonce = rest.strip_suffix("__")?;
        return Some(Marker::Start {
            nonce: nonce.to_string(),
            cwd: String::new(),
        });
    }
    if let Some(rest) = line.strip_prefix("__RSHELL_DONE_") {
        let (nonce, tail) = rest.split_once("__")?;
        let tail = tail.trim_start();
        let (ec_s, cwd) = match tail.split_once(' ') {
            Some((a, b)) => (a, b),
            None => (tail, ""),
        };
        let ec = ec_s.parse::<i32>().unwrap_or(0);
        return Some(Marker::Done {
            nonce: nonce.to_string(),
            exit_code: ec,
            cwd: cwd.to_string(),
        });
    }
    None
}

// ---------------------------------------------------------------------------
// Shadow terminal
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct TitleState(Arc<Mutex<Option<String>>>);

struct TitleListener {
    state: TitleState,
    replies: Arc<Mutex<Vec<u8>>>,
}

impl EventListener for TitleListener {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::Title(t) => {
                if let Ok(mut g) = self.state.0.lock() {
                    *g = Some(t);
                }
            }
            TermEvent::ResetTitle => {
                if let Ok(mut g) = self.state.0.lock() {
                    *g = None;
                }
            }
            TermEvent::PtyWrite(data) => {
                if let Ok(mut g) = self.replies.lock() {
                    g.extend_from_slice(data.as_bytes());
                }
            }
            _ => {}
        }
    }
}

struct TermDimensions {
    cols: usize,
    rows: usize,
}

impl Dimensions for TermDimensions {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct ShadowTerminal {
    term: Term<TitleListener>,
    parser: Processor,
    title_state: TitleState,
    replies: Arc<Mutex<Vec<u8>>>,
    cols: usize,
    rows: usize,
    scrollback: usize,
    decoder: StreamDecoder,
    title: String,
}

impl ShadowTerminal {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let cols = cols.max(1) as usize;
        let rows = rows.max(1) as usize;
        let config = TermConfig {
            scrolling_history: scrollback,
            ..TermConfig::default()
        };
        let title_state = TitleState::default();
        let replies: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let listener = TitleListener {
            state: title_state.clone(),
            replies: replies.clone(),
        };
        let dims = TermDimensions { cols, rows };
        let term = Term::new(config, &dims, listener);
        Self {
            term,
            parser: Processor::new(),
            title_state,
            replies,
            cols,
            rows,
            scrollback,
            decoder: StreamDecoder::new(EncodingKind::Utf8),
            title: String::new(),
        }
    }

    pub fn size(&self) -> TermSize {
        TermSize::new(self.cols as u16, self.rows as u16)
    }

    pub fn encoding(&self) -> EncodingKind {
        self.decoder.encoding()
    }

    pub fn set_encoding(&mut self, kind: EncodingKind) {
        self.decoder.set_encoding(kind);
    }

    /// Decodes raw PTY bytes into UTF-8 for filtering/broadcast. Does not feed the terminal.
    pub fn decode_bytes(&mut self, bytes: &[u8]) -> String {
        self.decoder.decode(bytes)
    }

    pub fn finish_decode(&mut self) -> String {
        self.decoder.finish()
    }

    /// Feeds clean terminal text into the shadow terminal. Returns a changed title, if any.
    pub fn write_clean(&mut self, text: &str) -> Option<String> {
        if text.is_empty() {
            return None;
        }
        self.parser.advance(&mut self.term, text.as_bytes());
        self.poll_title()
    }

    /// Returns and clears terminal-generated replies (DSR/DA/etc.) that must be sent back to the PTY.
    pub fn take_pty_replies(&mut self) -> Vec<u8> {
        self.replies
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    pub fn title(&self) -> String {
        self.title.clone()
    }

    /// Refresh title from terminal state (call after write_clean / feed).
    pub fn poll_title(&mut self) -> Option<String> {
        let new_title = self
            .title_state
            .0
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default();
        if new_title != self.title {
            self.title = new_title.clone();
            Some(new_title)
        } else {
            None
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let new_cols = cols.max(1) as usize;
        let new_rows = rows.max(1) as usize;
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        let dims = TermDimensions {
            cols: new_cols,
            rows: new_rows,
        };
        self.term.resize(dims);
        self.cols = new_cols;
        self.rows = new_rows;
    }

    pub fn clear_scrollback(&mut self) {
        self.term.grid_mut().clear_history();
        let _ = self.term.scroll_display(Scroll::Bottom);
    }

    pub fn modes(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn history_size(&self) -> usize {
        self.term.grid().history_size()
    }

    pub fn scrollback_limit(&self) -> usize {
        self.scrollback
    }

    pub fn cursor(&self) -> (i32, usize, bool) {
        let point = self.term.grid().cursor.point;
        let visible = self.term.mode().contains(TermMode::SHOW_CURSOR);
        (point.line.0, point.column.0, visible)
    }

    /// Cursor shape name used by the snapshot protocol: block | underline | bar.
    pub fn cursor_shape(&self) -> &'static str {
        use alacritty_terminal::vte::ansi::CursorShape;
        match self.term.cursor_style().shape {
            CursorShape::Underline => "underline",
            CursorShape::Beam => "bar",
            _ => "block",
        }
    }

    /// Extracts plain text from screen/scrollback/all.
    pub fn plain_text(&self, scope: &str) -> String {
        let lines = self.collect_lines(scope);
        lines.join("\n")
    }

    /// Extracts text with SGR attributes only (no cursor movement / clear sequences).
    pub fn ansi_text(&self, scope: &str) -> String {
        self.collect_ansi_lines(scope).join("\n")
    }

    /// Serializes the visible terminal state as an ANSI restore stream for a fresh
    /// xterm.js instance: clear, optional scrollback, screen rows, cursor position,
    /// cursor visibility and display-related modes. Private OSC markers are never
    /// included; input-related modes are intentionally omitted.
    pub fn snapshot_ansi(&self, include_scrollback: bool) -> String {
        let mode = *self.term.mode();
        let has_alt = mode.contains(TermMode::ALT_SCREEN);
        let mut out = String::new();
        if has_alt {
            out.push_str("\x1b[?1049h");
        }
        out.push_str("\x1b[2J\x1b[H");
        let mut wrote_any = false;
        if include_scrollback && !has_alt {
            let history = self.ansi_text("scrollback");
            if !history.is_empty() {
                for line in history.split('\n') {
                    out.push_str(line);
                    out.push_str("\r\n");
                }
                wrote_any = true;
            }
        }
        let screen = self.ansi_text("screen");
        if !screen.is_empty() {
            for (i, line) in screen.split('\n').enumerate() {
                if i > 0 {
                    out.push_str("\r\n");
                }
                out.push_str(line);
            }
            wrote_any = true;
        }
        if !wrote_any {
            out.push_str("\x1b[0m");
        }
        let point = self.term.grid().cursor.point;
        let row = (point.line.0.max(0) as usize).min(self.rows.saturating_sub(1)) + 1;
        let col = point.column.0.min(self.cols.saturating_sub(1)) + 1;
        out.push_str(&format!("\x1b[{row};{col}H"));
        if mode.contains(TermMode::SHOW_CURSOR) {
            out.push_str("\x1b[?25h");
        } else {
            out.push_str("\x1b[?25l");
        }
        if mode.contains(TermMode::APP_CURSOR) {
            out.push_str("\x1b[?1h");
        } else {
            out.push_str("\x1b[?1l");
        }
        if mode.contains(TermMode::LINE_WRAP) {
            out.push_str("\x1b[?7h");
        } else {
            out.push_str("\x1b[?7l");
        }
        match self.cursor_shape() {
            "underline" => out.push_str("\x1b[4 q"),
            "bar" => out.push_str("\x1b[6 q"),
            _ => out.push_str("\x1b[2 q"),
        }
        out
    }

    fn line_range(&self, scope: &str) -> (i32, i32) {
        let grid = self.term.grid();
        let history = grid.history_size() as i32;
        let rows = self.rows as i32;
        match scope {
            "screen" => (0, rows - 1),
            "scrollback" => (-history, -1),
            _ => (-history, rows - 1),
        }
    }

    fn collect_lines(&self, scope: &str) -> Vec<String> {
        let (start, end) = self.line_range(scope);
        if end < start {
            return Vec::new();
        }
        self.collect_rows(start, end, false)
    }

    fn collect_ansi_lines(&self, scope: &str) -> Vec<String> {
        let (start, end) = self.line_range(scope);
        if end < start {
            return Vec::new();
        }
        self.collect_rows(start, end, true)
    }

    fn collect_rows(&self, start: i32, end: i32, ansi: bool) -> Vec<String> {
        let grid = self.term.grid();
        let cols = self.cols;
        let mut result: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut current_ansi = String::new();
        let mut last_wrapped = false;
        for line_idx in start..=end {
            let row = &grid[Line(line_idx)];
            let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            let mut plain = String::new();
            let mut styled = String::new();
            let mut last_style: Option<(String, String, String)> = None;
            for cell in row {
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                    || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                plain.push(cell.c);
                if let Some(zw) = cell.zerowidth() {
                    for ch in zw {
                        plain.push(*ch);
                    }
                }
                if ansi {
                    let style = cell_style(cell);
                    if last_style.as_ref() != Some(&style) {
                        styled.push_str(&style_to_sgr(&style.0, &style.1, &style.2));
                        last_style = Some(style);
                    }
                    styled.push(cell.c);
                    if let Some(zw) = cell.zerowidth() {
                        for ch in zw {
                            styled.push(*ch);
                        }
                    }
                }
            }
            let plain_trim = trim_end_spaces(&plain);
            if last_wrapped {
                current.push_str(&plain_trim);
                if ansi {
                    current_ansi.push_str(&styled);
                    if styled.is_empty() && !plain_trim.is_empty() {
                        current_ansi.push_str(&plain_trim);
                    }
                }
            } else {
                if !current.is_empty() || !result.is_empty() {
                    // previous line was appended to current already
                }
                current = plain_trim.clone();
                if ansi {
                    current_ansi = styled;
                }
            }
            // Decide whether to flush: if not wrapped, push line.
            if !wrapped {
                if ansi {
                    if last_style.is_some() {
                        current_ansi.push_str("\x1b[0m");
                    }
                    result.push(std::mem::take(&mut current_ansi));
                } else {
                    result.push(std::mem::take(&mut current));
                }
                if !ansi {
                    current.clear();
                }
            } else {
                if current.is_empty() && !plain_trim.is_empty() {
                    current = plain_trim;
                }
            }
            last_wrapped = wrapped;
        }
        if last_wrapped && (!current.is_empty() || !current_ansi.is_empty()) {
            if ansi {
                current_ansi.push_str("\x1b[0m");
                result.push(current_ansi);
            } else {
                result.push(current);
            }
        }
        while result.last().map(|l| l.is_empty()).unwrap_or(false) {
            result.pop();
        }
        result
    }
}

fn trim_end_spaces(s: &str) -> String {
    // Only trim ASCII spaces emitted for empty cells; keep other content.
    s.trim_end_matches(' ').to_string()
}

fn color_fg(c: &AnsiColor) -> String {
    match c {
        AnsiColor::Named(n) => named_fg(n),
        AnsiColor::Indexed(i) => format!("38;5;{i}"),
        AnsiColor::Spec(rgb) => format!("38;2;{};{};{}", rgb.r, rgb.g, rgb.b),
    }
}

fn color_bg(c: &AnsiColor) -> String {
    match c {
        AnsiColor::Named(n) => named_bg(n),
        AnsiColor::Indexed(i) => format!("48;5;{i}"),
        AnsiColor::Spec(rgb) => format!("48;2;{};{};{}", rgb.r, rgb.g, rgb.b),
    }
}

fn named_fg(n: &NamedColor) -> String {
    match n {
        NamedColor::Black => "30".into(),
        NamedColor::Red => "31".into(),
        NamedColor::Green => "32".into(),
        NamedColor::Yellow => "33".into(),
        NamedColor::Blue => "34".into(),
        NamedColor::Magenta => "35".into(),
        NamedColor::Cyan => "36".into(),
        NamedColor::White => "37".into(),
        NamedColor::BrightBlack => "90".into(),
        NamedColor::BrightRed => "91".into(),
        NamedColor::BrightGreen => "92".into(),
        NamedColor::BrightYellow => "93".into(),
        NamedColor::BrightBlue => "94".into(),
        NamedColor::BrightMagenta => "95".into(),
        NamedColor::BrightCyan => "96".into(),
        NamedColor::BrightWhite => "97".into(),
        NamedColor::DimBlack => "30".into(),
        NamedColor::DimRed => "31".into(),
        NamedColor::DimGreen => "32".into(),
        NamedColor::DimYellow => "33".into(),
        NamedColor::DimBlue => "34".into(),
        NamedColor::DimMagenta => "35".into(),
        NamedColor::DimCyan => "36".into(),
        NamedColor::DimWhite => "37".into(),
        _ => "39".into(),
    }
}

fn named_bg(n: &NamedColor) -> String {
    let fg = named_fg(n);
    if let Ok(v) = fg.parse::<u32>() {
        // Map 30-37 -> 40-47, 90-97 -> 100-107, 39 -> 49.
        if (30..=37).contains(&v) {
            return (v + 10).to_string();
        }
        if (90..=97).contains(&v) {
            return (v + 10).to_string();
        }
    }
    "49".into()
}

fn cell_style(cell: &Cell) -> (String, String, String) {
    let mut attrs = String::new();
    let f = cell.flags;
    if f.contains(Flags::BOLD) || f.contains(Flags::BOLD_ITALIC) {
        attrs.push_str(";1");
    }
    if f.contains(Flags::ITALIC) || f.contains(Flags::BOLD_ITALIC) {
        attrs.push_str(";3");
    }
    if f.contains(Flags::UNDERLINE)
        || f.contains(Flags::DOUBLE_UNDERLINE)
        || f.intersects(Flags::ALL_UNDERLINES)
    {
        attrs.push_str(";4");
    }
    if f.contains(Flags::INVERSE) {
        attrs.push_str(";7");
    }
    if f.contains(Flags::DIM) {
        attrs.push_str(";2");
    }
    if f.contains(Flags::STRIKEOUT) {
        attrs.push_str(";9");
    }
    if f.contains(Flags::HIDDEN) {
        attrs.push_str(";8");
    }
    (color_fg(&cell.fg), color_bg(&cell.bg), attrs)
}

fn style_to_sgr(fg: &str, bg: &str, attrs: &str) -> String {
    format!("\x1b[0;{fg};{bg}{attrs}m")
}

// ---------------------------------------------------------------------------
// Input key mapping
// ---------------------------------------------------------------------------

pub fn key_sequence(name: &str, app_cursor: bool) -> Option<Vec<u8>> {
    let seq: &[u8] = match name {
        "ctrl-c" => &[0x03],
        "ctrl-d" => &[0x04],
        "ctrl-z" => &[0x1a],
        "ctrl-\\" => &[0x1c],
        "ctrl-l" => &[0x0c],
        "ctrl-u" => &[0x15],
        "ctrl-w" => &[0x17],
        "tab" => b"\t",
        "esc" => b"\x1b",
        "enter" => b"\r",
        "backspace" => &[0x7f],
        "up" => {
            if app_cursor {
                b"\x1bOA"
            } else {
                b"\x1b[A"
            }
        }
        "down" => {
            if app_cursor {
                b"\x1bOB"
            } else {
                b"\x1b[B"
            }
        }
        "right" => {
            if app_cursor {
                b"\x1bOC"
            } else {
                b"\x1b[C"
            }
        }
        "left" => {
            if app_cursor {
                b"\x1bOD"
            } else {
                b"\x1b[D"
            }
        }
        "home" => b"\x1b[H",
        "end" => b"\x1b[F",
        "pageup" => b"\x1b[5~",
        "pagedown" => b"\x1b[6~",
        _ => return None,
    };
    Some(seq.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf8_split_multibyte() {
        let mut d = StreamDecoder::new(EncodingKind::Utf8);
        let bytes = "中文".as_bytes();
        let a = d.decode(&bytes[..1]);
        assert_eq!(a, "");
        let b = d.decode(&bytes[1..4]);
        let c = d.decode(&bytes[4..]);
        assert_eq!(format!("{a}{b}{c}"), "中文");
        assert_eq!(d.finish(), "");
    }

    #[test]
    fn decode_utf8_invalid_replacement() {
        let mut d = StreamDecoder::new(EncodingKind::Utf8);
        let out = d.decode(b"ok\xff!");
        assert_eq!(out, "ok\u{FFFD}!");
    }

    #[test]
    fn decode_gbk() {
        let (bytes, _, _) = encoding_rs::GBK.encode("你好");
        let mut d = StreamDecoder::new(EncodingKind::Gbk);
        assert_eq!(d.decode(&bytes), "你好");
    }

    #[test]
    fn filter_strips_osc_markers_across_chunks() {
        let mut f = OutputFilter::new(false);
        let one = f.process("hello\x1b]6973;S;abc;");
        assert_eq!(one.clean, "hello");
        assert!(one.markers.is_empty());
        let two = f.process("/tmp\x1b\\world\x1b]6973;D;abc;7;/tmp\x07!");
        assert_eq!(two.clean, "world!");
        assert_eq!(two.markers.len(), 2);
        assert_eq!(
            two.markers[0],
            Marker::Start {
                nonce: "abc".into(),
                cwd: "/tmp".into()
            }
        );
        assert_eq!(
            two.markers[1],
            Marker::Done {
                nonce: "abc".into(),
                exit_code: 7,
                cwd: "/tmp".into()
            }
        );
    }

    #[test]
    fn filter_keeps_other_escapes() {
        let mut f = OutputFilter::new(false);
        let out = f.process("\x1b[31mred\x1b[0m");
        assert_eq!(out.clean, "\x1b[31mred\x1b[0m");
        assert!(out.markers.is_empty());
    }

    #[test]
    fn filter_cmd_sentinels() {
        let mut f = OutputFilter::new(true);
        let a = f.process("echo __RSHELL_DONE_n__\r\nout\r\n__RSHELL_DONE_n__ 3 C:\\tmp\r\n");
        assert_eq!(a.markers.len(), 1);
        assert_eq!(
            a.markers[0],
            Marker::Done {
                nonce: "n".into(),
                exit_code: 3,
                cwd: "C:\\tmp".into()
            }
        );
        assert!(a.clean.contains("out\r\n"));
        assert!(!a.clean.contains("__RSHELL_DONE_n__ 3"));
    }

    #[test]
    fn filter_cmd_sentinels_with_conpty_escapes() {
        let mut f = OutputFilter::new(true);
        let a = f.process("\x1b[?25l\x1b[1;1H__RSHELL_START_n__\r\n\x1b[2;1Hout\r\n\x1b[3;1H__RSHELL_DONE_n__ 0 C:\\tmp\r\n");
        assert_eq!(a.markers.len(), 2);
        assert_eq!(
            a.markers[0],
            Marker::Start {
                nonce: "n".into(),
                cwd: String::new()
            }
        );
        assert_eq!(
            a.markers[1],
            Marker::Done {
                nonce: "n".into(),
                exit_code: 0,
                cwd: "C:\\tmp".into()
            }
        );
        assert!(!a.clean.contains("__RSHELL_"));
    }

    #[test]
    fn filter_cmd_passes_dsr_without_newline() {
        let mut f = OutputFilter::new(true);
        let a = f.process("\x1b[6n");
        assert_eq!(a.clean, "\x1b[6n");
        let b = f.process("prompt>");
        assert_eq!(b.clean, "prompt>");
        let c = f.process("\r\n");
        assert_eq!(c.clean, "\r\n");
    }

    #[test]
    fn filter_cmd_holds_only_possible_sentinel_prefix() {
        let mut f = OutputFilter::new(true);
        let a = f.process("__RSHELL_D");
        assert_eq!(a.clean, "");
        let b = f.process("ONE_n__ 0 C:\\\\tmp\r\n");
        assert_eq!(b.markers.len(), 1);
        assert!(b.clean.is_empty());
        let c = f.process("PS C:\\> ");
        assert_eq!(c.clean, "PS C:\\> ");
    }

    #[test]
    fn shadow_terminal_text_and_ansi() {
        let mut t = ShadowTerminal::new(80, 24, 100);
        t.write_clean("hello\r\nworld");
        let screen = t.plain_text("screen");
        assert!(screen.contains("hello"));
        assert!(screen.contains("world"));
        let ansi = t.ansi_text("screen");
        assert!(ansi.contains("\x1b["));
        t.write_clean("\x1b[31mred\x1b[0m");
        assert!(t.ansi_text("screen").contains("31"));
        assert!(t.plain_text("screen").contains("red"));
    }

    #[test]
    fn shadow_answers_dsr_cursor_position() {
        let mut t = ShadowTerminal::new(80, 24, 100);
        t.write_clean("\x1b[6n");
        let replies = t.take_pty_replies();
        assert_eq!(String::from_utf8(replies).unwrap(), "\x1b[1;1R");
        assert!(t.take_pty_replies().is_empty());
    }

    #[test]
    fn shadow_resize_and_scrollback() {
        let mut t = ShadowTerminal::new(20, 3, 100);
        let mut s = String::new();
        for i in 0..10 {
            s.push_str(&format!("line{i}\r\n"));
        }
        t.write_clean(&s);
        let all = t.plain_text("all");
        assert!(all.contains("line9"));
        let screen = t.plain_text("screen");
        assert!(!screen.is_empty());
        t.resize(40, 5);
        assert_eq!(t.size(), TermSize::new(40, 5));
        t.clear_scrollback();
        assert_eq!(t.history_size(), 0);
    }

    #[test]
    fn snapshot_restores_cursor_shape_and_tracks_scrollback_limit() {
        let mut t = ShadowTerminal::new(20, 2, 5);
        t.write_clean("\x1b[4 qhello");
        assert_eq!(t.cursor_shape(), "underline");
        let snap = t.snapshot_ansi(false);
        assert!(
            snap.contains("\x1b[4 q"),
            "snapshot should restore cursor shape: {snap:?}"
        );
        let mut s = String::new();
        for i in 0..20 {
            s.push_str(&format!("line{i}\r\n"));
        }
        t.write_clean(&s);
        assert_eq!(t.scrollback_limit(), 5);
        assert_eq!(t.history_size(), 5);
    }

    #[test]
    fn key_sequences() {
        assert_eq!(key_sequence("ctrl-c", false), Some(vec![3]));
        assert_eq!(key_sequence("up", false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_sequence("up", true), Some(b"\x1bOA".to_vec()));
        assert!(key_sequence("nope", false).is_none());
    }
}
