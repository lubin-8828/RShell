import { Terminal } from "@xterm/xterm";
import { SearchAddon } from "@xterm/addon-search";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { EventFrame, SessionInfo, SnapshotBegin } from "./types";
import { InputModeFilter } from "./filter";

export interface TabCallbacks {
  onTitle: (title: string) => void;
  onClosed: (payload: any) => void;
  onResync: () => void;
  onSyncState: (syncing: boolean) => void;
  onTruncated?: () => void;
}

export interface TabTerminalOptions {
  readOnly?: boolean;
  onData?: (data: string) => void;
  onResize?: (cols: number, rows: number) => void;
  onSelectionChange?: (text: string) => void;
  filterInputModes?: boolean;
  fontSize?: number;
  scrollback?: number;
  theme?: string;
  fontFamily?: string;
  lineHeight?: number;
  fontWeightBold?: string;
  cursorStyle?: string;
  cursorBlink?: boolean;
}

export interface SearchOptions {
  caseSensitive: boolean;
  wholeWord: boolean;
  regex: boolean;
}

export const SEARCH_DECORATIONS = {
  matchBackground: "#334155",
  matchBorder: "#64748b",
  matchOverviewRuler: "#64748b",
  activeMatchBackground: "#0284c7",
  activeMatchBorder: "#38bdf8",
  activeMatchColorOverviewRuler: "#38bdf8",
};

interface PendingEvent {
  event: string;
  payload: any;
  seq: number | null;
}

const baseTheme = (background: string, foreground: string, cursor: string, sel: string, ansi: string[]) => ({
  background,
  foreground,
  cursor,
  cursorAccent: background,
  selectionBackground: sel,
  selectionForeground: foreground,
  black: ansi[0],
  red: ansi[1],
  green: ansi[2],
  yellow: ansi[3],
  blue: ansi[4],
  magenta: ansi[5],
  cyan: ansi[6],
  white: ansi[7],
  brightBlack: ansi[8],
  brightRed: ansi[9],
  brightGreen: ansi[10],
  brightYellow: ansi[11],
  brightBlue: ansi[12],
  brightMagenta: ansi[13],
  brightCyan: ansi[14],
  brightWhite: ansi[15],
});

export const TERMINAL_THEMES: Record<string, { label: string; dark: boolean; colors: Record<string, string> }> = {
  "rshell-dark": {
    label: "RShell Dark",
    dark: true,
    colors: baseTheme("#0b1220", "#dbe7f3", "#38bdf8", "#264f78", [
      "#0f172a", "#f87171", "#4ade80", "#facc15", "#60a5fa", "#c084fc", "#22d3ee", "#cbd5e1",
      "#64748b", "#fca5a5", "#86efac", "#fde047", "#93c5fd", "#d8b4fe", "#67e8f9", "#f8fafc",
    ]),
  },
  "dracula": {
    label: "Dracula",
    dark: true,
    colors: baseTheme("#282a36", "#f8f8f2", "#f8f8f2", "#44475a", [
      "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
      "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
    ]),
  },
  "solarized-dark": {
    label: "Solarized Dark",
    dark: true,
    colors: baseTheme("#002b36", "#839496", "#93a1a1", "#073642", [
      "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
      "#586e75", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
    ]),
  },
  "solarized-light": {
    label: "Solarized Light",
    dark: false,
    colors: baseTheme("#fdf6e3", "#657b83", "#586e75", "#eee8d5", [
      "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
      "#586e75", "#cb4b16", "#586e75", "#839496", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
    ]),
  },
  "one-light": {
    label: "One Light",
    dark: false,
    colors: baseTheme("#fafafa", "#383a42", "#526eff", "#d7daea", [
      "#383a42", "#e45649", "#50a14f", "#c18401", "#4078f2", "#a626a4", "#0184bc", "#fafafa",
      "#4f525e", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#ffffff",
    ]),
  },
  "monokai": {
    label: "Monokai",
    dark: true,
    colors: baseTheme("#272822", "#f8f8f2", "#f8f8f0", "#49483e", [
      "#272822", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff", "#a1efe4", "#f8f8f2",
      "#75715e", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff", "#a1efe4", "#f9f8f5",
    ]),
  },
  "catppuccin-mocha": {
    label: "Catppuccin Mocha",
    dark: true,
    colors: baseTheme("#1e1e2e", "#cdd6f4", "#f5e0dc", "#585b70", [
      "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
      "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
    ]),
  },
};

const customThemeColors = new Map<string, Record<string, string>>();

export function registerCustomThemes(themes: Array<{ id: string; data?: any }>) {
  customThemeColors.clear();
  for (const item of themes) {
    const d = item?.data;
    if (!d || typeof d.background !== "string" || typeof d.foreground !== "string") continue;
    const ansi = Array.isArray(d.ansi) && d.ansi.length >= 16 ? d.ansi.map((x: any) => String(x)) : null;
    if (!ansi) continue;
    const dark = d.dark !== false;
    customThemeColors.set(item.id, baseTheme(
      String(d.background),
      String(d.foreground),
      typeof d.cursor === "string" ? d.cursor : String(d.foreground),
      typeof d.selection === "string" ? d.selection : "#264f78",
      ansi,
    ));
  }
}

export function resolveTerminalTheme(name?: string) {
  if (name && customThemeColors.has(name)) return customThemeColors.get(name)!;
  const t = (name && TERMINAL_THEMES[name]) || TERMINAL_THEMES["rshell-dark"];
  return t.colors;
}

export class TabTerminal {
  readonly term: Terminal;
  readonly search: SearchAddon;
  private inputFilter = new InputModeFilter();
  private phase: "idle" | "syncing" | "live" | "closed" = "idle";
  private snapshotId: string | null = null;
  private lastSeq = 0;
  private pending: PendingEvent[] = [];

  private opts: TabTerminalOptions;
  private highlightRules: any[] = [];
  private highlightDecos: any[] = [];
  private highlightMarkers: any[] = [];
  private highlightTimer: number | null = null;
  private fitAddon: FitAddon;
  private replayWrites = 0;
  private bypassFocusGuard = false;
  private hostEl: HTMLElement;
  private resizeObserver: ResizeObserver | null = null;
  private fitTimer: number | null = null;

  constructor(
    host: HTMLElement,
    info: SessionInfo,
    private callbacks: TabCallbacks,
    options?: TabTerminalOptions,
  ) {
    const opts = options ?? {};
    this.opts = opts;
    const readOnly = opts.readOnly !== false;
    const cols = clampInt(info.cols, 2, 1000, 80);
    const rows = clampInt(info.rows, 1, 1000, 24);
    this.term = new Terminal({
      cols,
      rows,
      disableStdin: readOnly,
      allowProposedApi: true,
      scrollback: opts.scrollback ?? 10000,
      cursorBlink: opts.cursorBlink ?? !readOnly,
      cursorStyle: (opts.cursorStyle as any) ?? "block",
      fontFamily: opts.fontFamily || '"Cascadia Mono", "Consolas", "Microsoft YaHei Mono", monospace',
      fontSize: opts.fontSize ?? 14,
      lineHeight: opts.lineHeight ?? 1.2,
      fontWeightBold: (opts.fontWeightBold as any) ?? "bold",
      letterSpacing: 0,
      theme: resolveTerminalTheme(opts.theme),
      convertEol: false,
      drawBoldTextInBrightColors: true,
      scrollOnUserInput: !readOnly,
      rightClickSelectsWord: false,
      altClickMovesCursor: false,
      screenReaderMode: false,
      windowsPty: undefined,
    });
    this.search = new SearchAddon({ highlightLimit: 1000 });
    this.fitAddon = new FitAddon();
    this.term.loadAddon(this.search);
    this.term.loadAddon(this.fitAddon);
    this.hostEl = host;
    this.term.open(host);
    try { this.fitAddon.fit(); } catch { /* host may not be laid out yet */ }
    if (typeof ResizeObserver !== "undefined") {
      this.resizeObserver = new ResizeObserver(() => {
        if (this.hostEl.clientWidth > 0 && this.hostEl.clientHeight > 0) this.scheduleFit();
      });
      this.resizeObserver.observe(host);
    }
    this.term.parser.registerOscHandler(52, () => true);
    this.term.attachCustomKeyEventHandler((ev) => {
      if (this.opts.readOnly !== false && !this.opts.onData) return false;
      if (ev.ctrlKey && ev.shiftKey && (ev.key === "C" || ev.key === "c" || ev.key === "V" || ev.key === "v")) {
        return false;
      }
      return true;
    });
    this.term.onData((data) => {
      if (this.replayWrites > 0) return;
      if (!this.bypassFocusGuard) {
        const ta = (this.term as any).textarea as HTMLElement | undefined;
        if (!ta || document.activeElement !== ta) return;
      }
      if (this.opts.readOnly !== false && !this.opts.onData) return;
      this.opts.onData?.(data);
    });
    this.term.onSelectionChange(() => {
      const sel = this.term.getSelection();
      if (sel) this.opts.onSelectionChange?.(sel);
    });
    this.term.onResize(({ cols: c, rows: r }) => this.opts.onResize?.(c, r));
  }

  applyOptions(opts: Partial<TabTerminalOptions>) {
    Object.assign(this.opts, opts);
    const t = this.term;
    t.options.fontSize = opts.fontSize ?? this.opts.fontSize ?? 14;
    t.options.fontFamily = opts.fontFamily ?? this.opts.fontFamily ?? '"Cascadia Mono", "Consolas", monospace';
    t.options.lineHeight = opts.lineHeight ?? this.opts.lineHeight ?? 1.2;
    t.options.scrollback = opts.scrollback ?? this.opts.scrollback ?? 10000;
    t.options.cursorStyle = ((opts.cursorStyle ?? this.opts.cursorStyle) as any) ?? "block";
    t.options.cursorBlink = opts.cursorBlink ?? this.opts.cursorBlink ?? false;
    t.options.fontWeightBold = ((opts.fontWeightBold ?? this.opts.fontWeightBold) as any) ?? "bold";
    t.options.theme = resolveTerminalTheme(opts.theme ?? this.opts.theme);
    this.scheduleFit();
  }

  private scheduleFit() {
    if (this.fitTimer != null) return;
    this.fitTimer = window.setTimeout(() => {
      this.fitTimer = null;
      this.fit();
    }, 16);
  }

  fit() {
    if (!this.hostEl) return;
    if (this.hostEl.clientWidth <= 0 || this.hostEl.clientHeight <= 0) return;
    try {
      this.fitAddon.fit();
    } catch { /* ignore fit failures while hidden */ }
  }

  setReadOnly(readOnly: boolean) {
    this.opts.readOnly = readOnly;
    this.term.options.disableStdin = readOnly;
  }

  getPhase() {
    return this.phase;
  }

  resetForResubscribe() {
    this.phase = "idle";
    this.snapshotId = null;
    this.pending = [];
    this.inputFilter.reset();
    this.callbacks.onSyncState(true);
  }

  handleEvent(ev: EventFrame) {
    const payload = ev.payload;
    switch (ev.event) {
      case "snapshot.begin":
        this.onSnapshotBegin(payload as SnapshotBegin);
        break;
      case "snapshot.chunk":
        if (this.phase === "syncing" && payload?.snapshot_id === this.snapshotId) {
          this.writeData(String(payload.data ?? ""), true);
        }
        break;
      case "snapshot.end":
        if (this.phase === "syncing" && payload?.snapshot_id === this.snapshotId) {
          this.onSnapshotEnd(payload);
        }
        break;
      case "session.closed":
        this.phase = "closed";
        this.callbacks.onClosed(payload);
        break;
      case "sub.resync_required":
        this.callbacks.onResync();
        break;
      default:
        if (ev.event.startsWith("term.")) {
          this.onTermEvent(ev.event, payload);
        }
        break;
    }
  }

  private onSnapshotBegin(begin: SnapshotBegin) {
    this.phase = "syncing";
    this.snapshotId = begin.snapshot_id;
    this.lastSeq = typeof begin.seq === "number" ? begin.seq : 0;
    this.pending = [];
    this.inputFilter.reset();
    this.term.reset();
    this.term.clear();
    const cols = clampInt(begin.cols, 2, 1000, this.term.cols);
    const rows = clampInt(begin.rows, 1, 1000, this.term.rows);
    if (cols !== this.term.cols || rows !== this.term.rows) {
      this.term.resize(cols, rows);
    }
    if (begin.title) this.callbacks.onTitle(begin.title);
    if (begin.truncated) this.callbacks.onTruncated?.();
    this.callbacks.onSyncState(true);
  }

  private onSnapshotEnd(payload: { snapshot_id: string; seq: number }) {
    this.phase = "live";
    this.snapshotId = null;
    if (typeof payload.seq === "number") {
      this.lastSeq = payload.seq;
    }
    this.callbacks.onSyncState(false);
    this.scheduleFit();
    const queued = this.pending;
    this.pending = [];
    for (const item of queued) {
      if (!this.processSequenced(item.event, item.payload, item.seq)) {
        return;
      }
    }
  }

  private onTermEvent(event: string, payload: any) {
    const seq = typeof payload?.seq === "number" ? (payload.seq as number) : null;
    if (this.phase === "syncing" || this.phase === "idle") {
      this.pending.push({ event, payload, seq });
      return;
    }
    if (this.phase !== "live") return;
    this.processSequenced(event, payload, seq);
  }

  // 返回 false 表示检测到 seq 缺口，触发了重同步
  private processSequenced(event: string, payload: any, seq: number | null): boolean {
    if (seq === null) {
      this.applyPayload(event, payload);
      return true;
    }
    if (seq <= this.lastSeq) return true;
    if (seq !== this.lastSeq + 1) {
      this.callbacks.onResync();
      return false;
    }
    this.applyPayload(event, payload);
    this.lastSeq = seq;
    return true;
  }

  private applyPayload(event: string, payload: any) {
    switch (event) {
      case "term.output":
        this.writeData(String(payload?.data ?? ""));
        break;
      case "term.title":
        if (typeof payload?.title === "string" && payload.title.length > 0) {
          this.callbacks.onTitle(payload.title);
        }
        break;
      case "term.resized": {
        const cols = clampInt(payload?.cols, 2, 1000, this.term.cols);
        const rows = clampInt(payload?.rows, 1, 1000, this.term.rows);
        if (cols !== this.term.cols || rows !== this.term.rows) {
          this.term.resize(cols, rows);
        }
        break;
      }
      case "term.encoding":
        break;
      default:
        break;
    }
  }

  private writeData(data: string, fromSnapshot = false) {
    if (!data) return;
    if (this.opts.filterInputModes === false) {
      if (fromSnapshot) {
        this.replayWrites++;
        this.term.write(data, () => { this.replayWrites = Math.max(0, this.replayWrites - 1); });
      } else {
        this.term.write(data);
      }
      this.scheduleHighlights();
      return;
    }
    const filtered = this.inputFilter.feed(data);
    if (filtered) {
      this.term.write(filtered);
      this.scheduleHighlights();
    }
  }

  setHighlightRules(rules: any[]) {
    this.highlightRules = Array.isArray(rules) ? rules : [];
    this.scheduleHighlights();
  }

  private scheduleHighlights() {
    if (!this.highlightRules.length && !this.highlightDecos.length) return;
    if (this.highlightTimer != null) return;
    this.highlightTimer = window.setTimeout(() => {
      this.highlightTimer = null;
      this.refreshHighlights();
    }, 150);
  }

  private refreshHighlights() {
    for (const d of this.highlightDecos) { try { d.dispose(); } catch {} }
    for (const m of this.highlightMarkers) { try { m.dispose(); } catch {} }
    this.highlightDecos = [];
    this.highlightMarkers = [];
    const rules = this.highlightRules.filter((r) => r && r.enabled !== false && r.pattern);
    if (!rules.length) return;
    try {
      const buf = this.term.buffer.active;
      const total = buf.length;
      const start = Math.max(0, total - 2000);
      const curAbs = buf.baseY + buf.cursorY;
      for (let y = start; y < total; y++) {
        const line = buf.getLine(y);
        if (!line) continue;
        const text = line.translateToString(true);
        if (!text) continue;
        for (const rule of rules) {
          let re: RegExp;
          try {
            const pat = String(rule.pattern);
            if (rule.isRegex) re = new RegExp(pat, rule.caseSensitive ? "g" : "gi");
            else re = new RegExp(pat.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), rule.caseSensitive ? "g" : "gi");
          } catch { continue; }
          let m: RegExpExecArray | null;
          let guard = 0;
          while ((m = re.exec(text)) && guard++ < 50) {
            if (!m[0]) { re.lastIndex++; continue; }
            const marker = this.term.registerMarker(y - curAbs);
            if (!marker) continue;
            this.highlightMarkers.push(marker);
            const deco = (this.term as any).registerDecoration?.({
              marker,
              x: Math.min(m.index, Math.max(0, this.term.cols - 1)),
              width: Math.max(1, Math.min(m[0].length, this.term.cols - m.index)),
              foregroundColor: rule.foreground || undefined,
              backgroundColor: rule.background || undefined,
              layer: "top",
            });
            if (deco) this.highlightDecos.push(deco);
            if (!re.global) break;
          }
        }
      }
    } catch { /* decoration API is best-effort */ }
  }

  getBufferText(includeScrollback = true): string {
    const buf = this.term.buffer.active;
    const total = buf.length;
    const start = includeScrollback ? 0 : buf.baseY;
    const out: string[] = [];
    for (let y = start; y < total; y++) {
      const line = buf.getLine(y);
      if (line) out.push(line.translateToString(true).replace(/\s+$/, ""));
    }
    return out.join("\n").replace(/\n+$/, "");
  }

  clearScrollbackShown() {
    try { this.term.clear(); this.scheduleHighlights(); } catch {}
  }

  focusTerminal() {
    this.term.focus();
  }

  focus() {
    this.term.focus();
  }

  pasteText(text: string) {
    // 弹窗确认后焦点可能仍在模态框内，程序化粘贴需绕过“仅聚焦页签可输入”的检查。
    this.bypassFocusGuard = true;
    try {
      this.term.focus();
      this.term.paste(text);
    } finally {
      this.bypassFocusGuard = false;
    }
  }

  refresh() {
    this.term.refresh(0, this.term.rows - 1);
  }

  getSelection() {
    return this.term.getSelection();
  }

  clearSelection() {
    this.term.clearSelection();
  }

  selectAll() {
    this.term.selectAll();
  }

  scrollLines(amount: number) {
    this.term.scrollLines(amount);
  }

  scrollPages(amount: number) {
    this.term.scrollPages(amount);
  }

  scrollToTop() {
    this.term.scrollToTop();
  }

  scrollToBottom() {
    this.term.scrollToBottom();
  }

  searchNext(query: string, opts: SearchOptions) {
    return this.search.findNext(query, this.searchOptions(opts));
  }

  searchPrevious(query: string, opts: SearchOptions) {
    return this.search.findPrevious(query, this.searchOptions(opts));
  }

  private searchOptions(opts: SearchOptions) {
    return {
      caseSensitive: opts.caseSensitive,
      wholeWord: opts.wholeWord,
      regex: opts.regex,
      decorations: SEARCH_DECORATIONS,
    };
  }

  clearSearch() {
    this.search.clearDecorations();
  }

  onSearchResults(cb: (ev: { resultIndex: number; resultCount: number }) => void) {
    return this.search.onDidChangeResults(cb);
  }

  searchVisible(open: boolean) {
    if (!open) {
      this.search.clearActiveDecoration();
    }
  }

  dispose() {
    if (this.fitTimer != null) { window.clearTimeout(this.fitTimer); this.fitTimer = null; }
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.term.dispose();
  }
}

function clampInt(v: unknown, min: number, max: number, fallback: number): number {
  const n = typeof v === "number" ? v : Number(v);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(n)));
}
