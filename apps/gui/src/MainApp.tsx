import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Alert,
  App as AntdApp,
  Button,
  Checkbox,
  ConfigProvider,
  Divider,
  Dropdown,
  Empty,
  Form,
  Input,
  InputNumber,
  List,
  Menu,
  Modal,
  Progress,
  Select,
  Space,
  Spin,
  Switch,
  Tabs,
  Tag,
  Tooltip,
  Typography,
  theme as antdTheme,
} from "antd";
import zhCN from "antd/locale/zh_CN";
import enUS from "antd/locale/en_US";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import {
  cancelClose,
  closeWindow,
  detachSessionWindow,
  detachSessionWindowAt,
  dragProbe,
  getStartupInfo,
  hideMainWindow,
  ipcRequest,
  onDisconnected,
  onIpcEvent,
  onReconnected,
  onTrayCommand,
  onWindowCloseRequest,
  openNewMainWindow,
  reconnectIpc,
} from "./ipc";
import { TabTerminal, TERMINAL_THEMES, registerCustomThemes, type SearchOptions } from "./terminal";
import { CURSOR_STYLES, ENCODINGS, normalizeLang, tr, type Lang } from "./i18n";
import type { EventFrame, RpcErr, SessionInfo, StartupInfo } from "./types";
import { QuickCommandBar, SftpPanel, RulesModal, LockScreen, LockSettingsModal, type LockState } from "./M3Panels";

function playBeep() {
  try {
    const Ctx = (window as any).AudioContext || (window as any).webkitAudioContext;
    if (!Ctx) return;
    const ctx = new Ctx();
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.frequency.value = 880;
    gain.gain.value = 0.06;
    osc.start();
    window.setTimeout(() => { try { osc.stop(); ctx.close(); } catch { /* ignore */ } }, 180);
  } catch { /* browser autoplay policy */ }
}

const { Text } = Typography;

type TabStatus = "connecting" | "syncing" | "connected" | "disconnected" | "error";
type PaneLayout = "single" | "vertical" | "horizontal" | "tile";

function tabStatusDotClass(status: TabStatus): string {
  return status === "connected" ? "dot-green" : status === "error" || status === "disconnected" ? "dot-red" : "dot-yellow";
}

function paneGeometry(index: number, count: number, layout: PaneLayout): React.CSSProperties {
  if (layout === "single" || count <= 1) return {};
  if (layout === "vertical") {
    const w = 100 / count;
    return { left: `${index * w}%`, top: 0, width: `${w}%`, height: "100%" };
  }
  if (layout === "horizontal") {
    const h = 100 / count;
    return { left: 0, top: `${index * h}%`, width: "100%", height: `${h}%` };
  }
  const rows = count <= 3 ? 1 : Math.floor(Math.sqrt(count));
  const base = Math.floor(count / rows);
  const rem = count % rows;
  const rowCounts = Array.from({ length: rows }, (_, r) => base + (r >= rows - rem ? 1 : 0));
  const rowHeight = 100 / rows;
  let offset = 0;
  for (let r = 0; r < rows; r++) {
    const cols = rowCounts[r];
    if (index < offset + cols) {
      const col = index - offset;
      const w = 100 / cols;
      return { left: `${col * w}%`, top: `${r * rowHeight}%`, width: `${w}%`, height: `${rowHeight}%` };
    }
    offset += cols;
  }
  return {};
}

type TabDropEdge = "top" | "bottom" | "left" | "right" | "center";
type TabDropTarget =
  | { kind: "tab"; tabId: string; edge: TabDropEdge; rect: { left: number; top: number; width: number; height: number } }
  | { kind: "tabsBar"; insertBeforeId: string | null; markerX: number; rect: { left: number; top: number; width: number; height: number } }
  | { kind: "terminal"; rect?: { left: number; top: number; width: number; height: number } };

interface DropHintState {
  left: number;
  top: number;
  width: number;
  height: number;
  mode: "edge" | "line" | "area";
  edge?: TabDropEdge;
}

function detectTabDropEdge(rect: { left: number; top: number; width: number; height: number }, x: number, y: number): TabDropEdge {
  const topDist = y - rect.top;
  const bottomDist = rect.top + rect.height - y;
  const leftDist = x - rect.left;
  const rightDist = rect.left + rect.width - x;
  const vThresh = Math.max(5, Math.min(12, rect.height * 0.32));
  const hThresh = Math.max(24, Math.min(72, rect.width * 0.25));
  const candidates = [
    { edge: "left" as const, dist: leftDist, thresh: hThresh },
    { edge: "right" as const, dist: rightDist, thresh: hThresh },
    { edge: "top" as const, dist: topDist, thresh: vThresh },
    { edge: "bottom" as const, dist: bottomDist, thresh: vThresh },
  ].filter((c) => c.dist <= c.thresh);
  if (!candidates.length) return "center";
  candidates.sort((a, b) => a.dist - b.dist);
  return candidates[0].edge;
}

function hintFromDropTarget(target: TabDropTarget | null): DropHintState | null {
  if (!target) return null;
  if (target.kind === "tab") {
    if (target.edge === "center") return { ...target.rect, mode: "area" };
    return { ...target.rect, mode: "edge", edge: target.edge };
  }
  if (target.kind === "tabsBar") {
    return { left: target.markerX - 1, top: target.rect.top, width: 2, height: target.rect.height, mode: "line" };
  }
  if (target.kind === "terminal" && target.rect) return { ...target.rect, mode: "area" };
  return null;
}

function reorderTabsArray(prev: TabMeta[], fromId: string, toId: string): TabMeta[] {
  if (fromId === toId) return prev;
  const from = prev.findIndex((t) => t.id === fromId);
  const to = prev.findIndex((t) => t.id === toId);
  if (from < 0 || to < 0 || from === to) return prev;
  const next = [...prev];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}

function moveTabAdjacentInList(list: TabMeta[], sourceId: string, targetId: string, before: boolean): TabMeta[] {
  if (sourceId === targetId) return list;
  const source = list.find((t) => t.id === sourceId);
  if (!source) return list;
  const without = list.filter((t) => t.id !== sourceId);
  const idx = without.findIndex((t) => t.id === targetId);
  if (idx < 0) return list;
  const next = [...without];
  next.splice(before ? idx : idx + 1, 0, source);
  return next;
}

interface TabOverlay {
  kind: "disconnected" | "error";
  title: string;
  message: string;
  suggestion?: string;
}

interface TabMeta {
  id: string;
  sessionId: string | null;
  title: string;
  subId?: number | null;
  syncing?: boolean;
  status: TabStatus;
  info: SessionInfo | null;
  connectParams: Record<string, any> | null;
  overlay?: TabOverlay | null;
  appearance?: Record<string, any> | null;
}

interface FolderRec {
  id: string;
  name: string;
  parentId?: string | null;
  sortOrder?: number;
  isDefault?: boolean;
  [key: string]: any;
}

interface KeyRec {
  id: string;
  name: string;
  algorithm: string;
  public_key: string;
  fingerprint_sha256: string;
  comment?: string;
  has_passphrase?: boolean;
  [key: string]: any;
}


interface SavableTabInfo {
  kind: "ssh" | "local";
  defaultName: string;
  summary: string;
  externalKey: boolean;
  ssh?: Record<string, any>;
  local?: Record<string, any>;
  methods?: string[];
  useAgent?: boolean;
  password?: string;
}

function analyzeSavableTab(tab: TabMeta): SavableTabInfo | null {
  const cp = tab.connectParams;
  if (!cp || cp.profile_id) return null;
  if (cp.ssh) {
    const ssh = cp.ssh as Record<string, any>;
    const keys: any[] = Array.isArray(ssh.keys) ? ssh.keys : [];
    const externalKey = keys.some((k: any) => Boolean(k?.key_path) && !k?.key_id);
    const rawAuth: string[] = Array.isArray(ssh.auth) ? ssh.auth.filter((x: any) => typeof x === "string") : [];
    const useAgent = Boolean(ssh.use_agent) || rawAuth.includes("agent");
    let methods = rawAuth.filter((m) => m !== "agent");
    if (methods.length === 0) methods = [useAgent ? "publickey" : "password"];
    const host = String(ssh.host || "");
    const user = String(ssh.user || "");
    const port = Number(ssh.port || 22);
    const password = typeof ssh.password === "string" && ssh.password.length > 0 ? ssh.password : undefined;
    const summary = `${user}@${host}:${port}`;
    return { kind: "ssh", defaultName: summary, summary, externalKey, ssh, methods, useAgent, password };
  }
  if (cp.local) {
    const rawSpec = cp.local?.shell;
    let shell = "powershell";
    let distro: string | undefined;
    if (typeof rawSpec === "string") {
      shell = rawSpec;
    } else if (rawSpec && typeof rawSpec === "object" && (rawSpec as any).wsl) {
      shell = "wsl";
      distro = (rawSpec as any).wsl?.distro || undefined;
    }
    const cwd = typeof cp.local?.cwd === "string" ? cp.local.cwd.trim() : "";
    const local: Record<string, any> = { shell, ...(shell === "wsl" && distro ? { distro } : {}), ...(cwd ? { cwd } : {}) };
    const summary = shell === "wsl" ? `WSL${distro ? ` (${distro})` : ""}` : shell === "powershell" ? "PowerShell" : shell === "cmd" ? "cmd.exe" : shell;
    return { kind: "local", defaultName: shell === "powershell" ? "PowerShell" : summary, summary, externalKey: false, local };
  }
  return null;
}

const METHOD_LABELS: Record<string, [string, string]> = {
  password: ["密码", "Password"],
  "keyboard-interactive": ["键盘交互", "Keyboard Interactive"],
  publickey: ["公钥", "Public Key"],
  agent: ["SSH Agent", "SSH Agent"],
  cert: ["证书", "Certificate"],
};

function normalizeSessionInfo(raw: any): SessionInfo {
  const id = String(raw?.session_id ?? raw?.id ?? "");
  return {
    ...raw,
    session_id: id,
    name: raw?.name ?? null,
    state: raw?.state ?? raw?.status ?? "ready",
    shell: raw?.shell ?? "unknown",
    local: Boolean(raw?.local),
    host: raw?.host ?? null,
    port: raw?.port ?? null,
    user: raw?.user ?? null,
    cols: Number(raw?.cols ?? 120) || 120,
    rows: Number(raw?.rows ?? 30) || 30,
    last_activity: raw?.last_activity ?? "",
    ttl_seconds: Number(raw?.ttl_seconds ?? 0),
    idle_remaining_seconds: Number(raw?.idle_remaining_seconds ?? 0),
    created_at: raw?.created_at ?? "",
    busy: Boolean(raw?.busy),
  };
}

function toErr(e: any): RpcErr {
  if (e && typeof e === "object" && "code" in e) {
    return { code: String((e as any).code), message: String((e as any).message ?? ""), details: (e as any).details };
  }
  if (typeof e === "string") {
    try {
      const j = JSON.parse(e);
      if (j && j.code) return { code: String(j.code), message: String(j.message ?? ""), details: j.details };
    } catch {
      /* ignore */
    }
  }
  return { code: "INTERNAL_ERROR", message: String((e as any)?.message ?? e ?? "unknown error") };
}

function suggestFor(code: string, tt: (zh: string, en: string) => string): string | undefined {
  const map: Record<string, [string, string]> = {
    DAEMON_UNAVAILABLE: ["后台服务未运行，请点击“重新连接”或启动 RShell daemon。", "Background service is not running. Reconnect or start the daemon."],
    CONNECT_FAILED: ["检查主机地址、端口、网络与防火墙设置。", "Check host, port, network and firewall."],
    CONNECTION_REFUSED: ["目标端口未开放或被拒绝连接。", "Connection refused by the remote host."],
    DNS_FAILED: ["无法解析主机名，请检查地址拼写或 DNS。", "Host name could not be resolved."],
    AUTH_FAILED: ["检查用户名、密码、密钥与认证方式。", "Check username, password, key and auth method."],
    AUTH_TIMEOUT: ["认证等待超时，请重新连接。", "Authentication timed out. Try again."],
    AUTH_CANCELLED: ["认证已被取消。", "Authentication was cancelled."],
    HOST_KEY_UNKNOWN: ["未知主机密钥，确认指纹后接受或先导入 known_hosts。", "Unknown host key. Verify the fingerprint before accepting."],
    HOST_KEY_CHANGED: ["主机密钥与已保存记录不一致，可能存在中间人攻击；请检查服务器或清理 known_hosts 条目。", "Host key differs from the stored record. Verify the server or remove the old known_hosts entry."],
    HOST_KEY_REVOKED: ["主机密钥已被标记为撤销。", "The host key is marked as revoked."],
    TIMEOUT: ["连接超时，请检查网络或增大连接超时时间。", "Connection timed out. Check network or increase timeout."],
    PROXY_FAILED: ["代理连接失败，请检查代理地址、端口与凭据。", "Proxy connection failed. Check address, port and credentials."],
    KEY_NOT_FOUND: ["所选密钥不存在，请在密钥管理中重新选择。", "Selected key was not found. Choose another key."],
    KEY_PASSPHRASE_REQUIRED: ["需要输入私钥口令。", "Private key passphrase is required."],
    KEY_PASSPHRASE_INVALID: ["私钥口令错误。", "Private key passphrase is incorrect."],
    UNSUPPORTED_AUTH_METHOD: ["服务器不支持所选认证方式，请调整认证方式顺序。", "Server does not support the configured auth method."],
    LOCAL_SHELL_UNAVAILABLE: ["本地 Shell 不可用，请检查 PowerShell/cmd/WSL 安装。", "Local shell is unavailable."],
    INVALID_ARGUMENT: ["连接参数无效，请检查填写内容。", "Invalid arguments. Check the form values."],
    INVALID_PORT: ["端口必须在 1..65535 之间。", "Port must be between 1 and 65535."],
    MISSING_HOST: ["缺少主机地址。", "Host is required."],
  };
  const v = map[code];
  return v ? tt(v[0], v[1]) : undefined;
}

function terminalOptions(settings: Record<string, any>, appearance?: Record<string, any> | null) {
  const s = settings || {};
  const a = appearance || {};
  const rawSize = Number(a.fontSize ?? s["terminal.font_size"] ?? 14);
  const rawScroll = Number(s["terminal.scrollback"] ?? 10000);
  return {
    fontSize: Number.isFinite(rawSize) && rawSize >= 6 && rawSize <= 72 ? rawSize : 14,
    scrollback: Number.isFinite(rawScroll) && rawScroll >= 0 ? Math.trunc(rawScroll) : 10000,
    theme: String(a.theme ?? s["terminal.theme"] ?? "rshell-dark"),
    fontFamily: String(s["terminal.font_family"] || '"Cascadia Mono", "Consolas", "Microsoft YaHei Mono", monospace'),
    lineHeight: Number(s["terminal.line_height"] ?? 1.2) || 1.2,
    fontWeightBold: String(s["terminal.font_weight_bold"] || "bold") === "normal" ? "normal" : "bold",
    cursorStyle: String(s["terminal.cursor_style"] || "block"),
    cursorBlink: s["terminal.cursor_blink"] !== false,
  };
}

function sessionLabel(info: SessionInfo): string {
  if (info.name) return info.name;
  if (info.local) return "Local";
  const host = info.host || "";
  const user = info.user || "";
  return user ? `${user}@${host}` : host || info.shell || "session";
}

function titleForParams(params: any, lang: Lang, profiles?: any[]): string {
  if (!params) return tr(lang, "会话", "Session");
  if (params.profile_id && profiles) {
    const p = profiles.find((x) => x.id === params.profile_id);
    if (p?.name) return p.name;
  }
  if (params.local) return tr(lang, "本地终端", "Local terminal");
  const ssh = params.ssh || {};
  const host = ssh.host || "";
  const user = ssh.user || "";
  const port = Number(ssh.port || 22);
  return `${user ? user + "@" : ""}${host}${port && port !== 22 ? ":" + port : ""}`;
}

function formatTime(ts: any): string {
  if (!ts) return "-";
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return String(ts);
  return d.toLocaleString();
}

function profileToForm(p: any, settings: Record<string, any>): any {
  const d = p || {};
  const conn = d.connection || {};
  const auth = d.auth || {};
  const term = d.terminal || {};
  const adv = d.advanced || {};
  const proxy = adv.proxy || {};
  const hops: any[] = Array.isArray(adv.jumpHops) ? adv.jumpHops : [];
  const methods: string[] = Array.isArray(auth.methods) ? auth.methods : ["password"];
  return {
    name: d.name || "",
    kind: d.kind || "ssh",
    folderId: d.folderId || "",
    host: conn.host || "",
    port: conn.port || 22,
    user: conn.user || "",
    initialCols: conn.initialCols || 120,
    initialRows: conn.initialRows || 30,
    connectTimeoutSecs: conn.connectTimeoutSecs || 15,
    serverAliveIntervalSecs: conn.serverAliveIntervalSecs ?? 60,
    termType: conn.termType || "xterm-256color",
    loginCommands: Array.isArray(conn.loginCommands) ? conn.loginCommands.join("\n") : "",
    methods: methods.includes("agent") || auth.useAgent ? Array.from(new Set([...methods, ...(auth.useAgent ? ["agent"] : [])])) : methods,
    keyId: auth.keyId || undefined,
    certPath: auth.certPath || "",
    password: "",
    savePassword: true,
    passphrase: "",
    savePassphrase: true,
    rootSwitchMethod: auth.rootSwitchMethod || undefined,
    rootPassword: "",
    encoding: term.encoding || settings["terminal.default_encoding"] || "utf-8",
    appearanceTheme: term.theme || "inherit",
    appearanceFontSize: term.fontSize || undefined,
    localShell: d.local?.shell || "powershell",
    distro: d.local?.distro || "",
    localCwd: d.local?.cwd || "",
    proxyKind: proxy.kind || "none",
    proxyHost: proxy.host || "",
    proxyPort: proxy.port || 1080,
    proxyUser: proxy.username || "",
    proxyPassword: "",
    jumpHops: hops.map((h: any) => ({
      host: h.host || "",
      port: h.port || 22,
      user: h.user || "",
      method: Array.isArray(h.methods) && h.methods.length ? h.methods[0] : h.keyId ? "publickey" : "password",
      keyId: h.keyId || undefined,
      password: "",
    })),
  };
}

type ToolWindowKey = "sessions" | "keys" | "hosts" | "settings";

function ToolWindow({
  title, width, height, onClose, children,
}: {
  title: string;
  width: number;
  height: number;
  onClose: () => void;
  children: React.ReactNode;
}) {
  const [pos, setPos] = useState(() => {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    return {
      x: Math.max(16, Math.round((vw - width) / 2)),
      y: Math.max(54, Math.round((vh - height) / 2)),
    };
  });
  const dragRef = useRef<{ dx: number; dy: number } | null>(null);
  return (
    <div className="tool-window" role="dialog" aria-label={title} style={{ left: pos.x, top: pos.y, width, height }}>
      <div
        className="tool-window-titlebar"
        onPointerDown={(e) => {
          if ((e.target as HTMLElement).closest("button")) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          dragRef.current = { dx: e.clientX - pos.x, dy: e.clientY - pos.y };
        }}
        onPointerMove={(e) => {
          if (!dragRef.current) return;
          const maxX = window.innerWidth - 120;
          const maxY = window.innerHeight - 44;
          setPos({
            x: Math.min(maxX, Math.max(-width + 120, e.clientX - dragRef.current.dx)),
            y: Math.min(maxY, Math.max(36, e.clientY - dragRef.current.dy)),
          });
        }}
        onPointerUp={(e) => {
          dragRef.current = null;
          try { e.currentTarget.releasePointerCapture(e.pointerId); } catch { /* ignore */ }
        }}
        onPointerCancel={() => { dragRef.current = null; }}
      >
        <span className="tool-window-title">{title}</span>
        <Button
          size="small"
          type="text"
          className="tool-window-close"
          onPointerDown={(e) => e.stopPropagation()}
          onClick={onClose}
          aria-label="Close"
        >
          ×
        </Button>
      </div>
      <div className="tool-window-body">{children}</div>
    </div>
  );
}

export default function MainApp() {
  const { message: msg, modal, notification } = AntdApp.useApp();

  // ---------- core state ----------
  const [startup, setStartup] = useState<StartupInfo | null>(null);
  const startupRef = useRef<StartupInfo | null>(null);
  const startupBootstrapRef = useRef(false);
  const [settings, setSettings] = useState<Record<string, any>>({});
  const settingsRef = useRef<Record<string, any>>({});
  const [themes, setThemes] = useState<any[]>([]);
  const [profiles, setProfiles] = useState<any[]>([]);
  const profilesRef = useRef<any[]>([]);
  const [folders, setFolders] = useState<FolderRec[]>([]);
  const foldersRef = useRef<FolderRec[]>([]);
  const defaultFolder = folders.find((f) => f.isDefault);
  const defaultFolderId = defaultFolder?.id || "";
  const [keysList, setKeysList] = useState<KeyRec[]>([]);
  const keysRef = useRef<KeyRec[]>([]);
  const [knownHosts, setKnownHosts] = useState<any[]>([]);
  const [localShells, setLocalShells] = useState<any>({ powerShell: true, cmd: true, wsl: false, wslDistros: [] });
  const [daemonConnected, setDaemonConnected] = useState(true);
  const [daemonError, setDaemonError] = useState<string | null>(null);
  const [connectingCount, setConnectingCount] = useState(0);

  const [tabs, setTabs] = useState<TabMeta[]>([]);
  const tabsRef = useRef<TabMeta[]>([]);
  tabsRef.current = tabs;
  const [activeId, setActiveId] = useState<string | null>(null);
  const movedTabHandlerRef = useRef<(sessionId: string) => void>(() => {});
  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;
  const [paneLayout, setPaneLayout] = useState<PaneLayout>("single");
  const paneLayoutRef = useRef<PaneLayout>("single");
  paneLayoutRef.current = paneLayout;
  const [activityTabs, setActivityTabs] = useState<Set<string>>(() => new Set());
  const clearTabActivity = useCallback((tabId: string) => {
    setActivityTabs((prev) => {
      if (!prev.has(tabId)) return prev;
      const next = new Set(prev);
      next.delete(tabId);
      return next;
    });
  }, []);
  useEffect(() => {
    if (activeId) clearTabActivity(activeId);
  }, [activeId, clearTabActivity]);
  const [tabDragUi, setTabDragUi] = useState<{ tabId: string; title: string; x: number; y: number } | null>(null);
  const [dropHint, setDropHint] = useState<DropHintState | null>(null);
  const pendingDragRef = useRef<any>(null);
  const dragSessionRef = useRef<any>(null);
  const suppressTabClickUntilRef = useRef(0);
  const externalDragRef = useRef<{ sourceWindowId: string; sessionId: string; timer: number } | null>(null);
  const externalDragActionsRef = useRef<{ over: (p: any) => void; drop: (p: any) => void }>({ over: () => {}, drop: () => {} });
  const [syncInputEnabled, setSyncInputEnabled] = useState(false);
  const [syncTargetIds, setSyncTargetIds] = useState<string[]>([]);
  const syncInputEnabledRef = useRef(false);
  syncInputEnabledRef.current = syncInputEnabled;
  const syncTargetIdsRef = useRef<string[]>([]);
  syncTargetIdsRef.current = syncTargetIds;
  const [syncTargetsOpen, setSyncTargetsOpen] = useState(false);
  const [batchOpen, setBatchOpen] = useState(false);
  const [batchTargetIds, setBatchTargetIds] = useState<string[]>([]);
  const [batchText, setBatchText] = useState("");
  const [batchAutoEnter, setBatchAutoEnter] = useState(true);
  useEffect(() => {
    if (tabs.length <= 1 && paneLayout !== "single") setPaneLayout("single");
  }, [tabs.length, paneLayout]);
  useEffect(() => {
    if (activeId) clearTabActivity(activeId);
  }, [activeId, clearTabActivity]);
  const connectedTabs = useMemo(
    () => tabs.filter((t) => Boolean(t.sessionId) && t.status === "connected"),
    [tabs],
  );
  const syncReceiverCount = connectedTabs.filter((t) => t.id !== activeId && syncTargetIds.includes(t.id)).length;
  const terminalsRef = useRef<Map<string, TabTerminal>>(new Map());
  const hostElsRef = useRef<Map<string, HTMLDivElement>>(new Map());
  const subMapRef = useRef<Map<number, string>>(new Map());
  const sessionSubIdRef = useRef<Map<string, number>>(new Map());
  const pendingBySubRef = useRef<Map<number, EventFrame[]>>(new Map());
  const resizeTimersRef = useRef<Map<string, number>>(new Map());
  const resyncInFlightRef = useRef<Set<string>>(new Set());

  const [authPrompt, setAuthPrompt] = useState<any | null>(null);
  const [authValues, setAuthValues] = useState<string[]>([]);
  const [hostKeyPrompt, setHostKeyPrompt] = useState<any | null>(null);

  const [showSearch, setShowSearch] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchCase, setSearchCase] = useState(false);
  const [searchWord, setSearchWord] = useState(false);
  const [searchRegex, setSearchRegex] = useState(false);
  const [searchResult, setSearchResult] = useState({ index: 0, count: 0 });
  const searchInputRef = useRef<any>(null);

  const [toolWindow, setToolWindow] = useState<ToolWindowKey | null>(null);
  const [rightPanelVisible, setRightPanelVisible] = useState(false);
  const [rightPanelWidth, setRightPanelWidth] = useState(340);
  const [rightPanelHeight, setRightPanelHeight] = useState(260);
  const [rightPanelDock, setRightPanelDock] = useState<"left" | "right" | "bottom">("right");
  const [rightPanelTab, setRightPanelTab] = useState("sftp");
  const [layoutLoaded, setLayoutLoaded] = useState(false);
  const [treeFilter, setTreeFilter] = useState("");
  const [collapsedFolders, setCollapsedFolders] = useState<Set<string>>(() => new Set());
  const [selectedProfileId, setSelectedProfileId] = useState<string | null>(null);
  const [termMenu, setTermMenu] = useState<{ x: number; y: number } | null>(null);

  // dialogs
  const [quickOpen, setQuickOpen] = useState(false);
  const [quickForm] = Form.useForm();
  const quickMethod = Form.useWatch("method", quickForm);
  const [localOpen, setLocalOpen] = useState(false);
  const [localForm] = Form.useForm();
  const localShellSel = Form.useWatch("shell", localForm);
  const [profileOpen, setProfileOpen] = useState(false);
  const [profileEditing, setProfileEditing] = useState<any | null>(null);
  const [profileForm] = Form.useForm();
  const profileKind = Form.useWatch("kind", profileForm);
  const profileMethods = Form.useWatch("methods", profileForm);
  const profileProxyKind = Form.useWatch("proxyKind", profileForm);
  const profileUser = Form.useWatch("user", profileForm);
  const profileRootSwitchMethod = Form.useWatch("rootSwitchMethod", profileForm);
  const [folderModal, setFolderModal] = useState<{ mode: "create" | "rename"; id?: string; parentId?: string | null; name: string } | null>(null);
  const [keyGenOpen, setKeyGenOpen] = useState(false);
  const [keyGenForm] = Form.useForm();
  const [keyImportOpen, setKeyImportOpen] = useState(false);
  const [keyImportForm] = Form.useForm();
  const [keyExport, setKeyExport] = useState<{ key: KeyRec; publicKey: string; savePath: string } | null>(null);
  const [keyPassModal, setKeyPassModal] = useState<{ key: KeyRec; oldPass: string; newPass: string } | null>(null);
  const [keyRenameModal, setKeyRenameModal] = useState<{ key: KeyRec; name: string } | null>(null);
  const [hostImportPath, setHostImportPath] = useState("");
  const [hostExportPath, setHostExportPath] = useState("");
  const [customThemeOpen, setCustomThemeOpen] = useState(false);
  const [themeForm] = Form.useForm();
  const [settingsDraft, setSettingsDraft] = useState<Record<string, any>>({});
  const [aboutOpen, setAboutOpen] = useState(false);
  const [systemDark, setSystemDark] = useState(false);

  // ---------- M3 state ----------
  const [highlightRules, setHighlightRules] = useState<any[]>([]);
  const highlightRulesRef = useRef<any[]>([]);
  highlightRulesRef.current = highlightRules;
  const [triggerRules, setTriggerRules] = useState<any[]>([]);
  const [rulesModal, setRulesModal] = useState<{ open: boolean; kind: "highlight" | "trigger" }>({ open: false, kind: "highlight" });
  const [zmodemPrompt, setZmodemPrompt] = useState<any | null>(null);
  const [zmodemProgress, setZmodemProgress] = useState<any | null>(null);
  const [zmodemFiles, setZmodemFiles] = useState("");
  const [zmodemDir, setZmodemDir] = useState("");
  const [zmodemPolicy, setZmodemPolicy] = useState<"rename" | "overwrite" | "skip">("rename");
  const [lockState, setLockState] = useState<LockState>({ locked: false, has_master_password: false, auto_lock_minutes: 0 });
  const lockStateRef = useRef<LockState>(lockState);
  lockStateRef.current = lockState;
  const [lockSettingsOpen, setLockSettingsOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [importPaths, setImportPaths] = useState("");
  const [importFolderId, setImportFolderId] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [importReport, setImportReport] = useState<any | null>(null);
  const [saveProfileOpen, setSaveProfileOpen] = useState(false);
  const [saveProfileTabId, setSaveProfileTabId] = useState<string | null>(null);
  const [saveProfileBusy, setSaveProfileBusy] = useState(false);
  const [saveProfileForm] = Form.useForm();
  const saveProfileSavePassword = Form.useWatch("savePassword", saveProfileForm);
  const [logStatus, setLogStatus] = useState<Record<string, { enabled: boolean; path?: string | null; error?: string | null }>>({});
  const [pasteNotice, setPasteNotice] = useState<string | null>(null);
  const pasteNoticeTimerRef = useRef<number | null>(null);
  const lastLockActivityRef = useRef(0);

  const lang: Lang = normalizeLang(settings["ui.language"]);
  const langRef = useRef<Lang>(lang);
  langRef.current = lang;
  const tt = useCallback((zh: string, en: string) => tr(langRef.current, zh, en), []);
  const t = useCallback((zh: string, en: string) => tr(lang, zh, en), [lang]);
  const showPasteNotice = useCallback((text: string) => {
    const count = Array.from(text).length;
    if (pasteNoticeTimerRef.current !== null) window.clearTimeout(pasteNoticeTimerRef.current);
    setPasteNotice(tt(`已粘贴 ${count} 个字符`, `Pasted ${count} characters`));
    pasteNoticeTimerRef.current = window.setTimeout(() => {
      pasteNoticeTimerRef.current = null;
      setPasteNotice(null);
    }, 2000);
  }, [tt]);
  useEffect(() => () => {
    if (pasteNoticeTimerRef.current !== null) window.clearTimeout(pasteNoticeTimerRef.current);
  }, []);
  const themeMode = String(settings["ui.theme_mode"] || "system");
  const isLight = themeMode === "light" || (themeMode === "system" && !systemDark);
  const closePromptRef = useRef(false);
  const autoCopyTimersRef = useRef<Map<string, number>>(new Map());

  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (mq) {
      setSystemDark(mq.matches);
      const handler = (e: MediaQueryListEvent) => setSystemDark(e.matches);
      mq.addEventListener?.("change", handler);
      return () => mq.removeEventListener?.("change", handler);
    }
  }, []);

  // ---------- data loading ----------
  const applySettings = useCallback((values: Record<string, any>) => {
    const merged = values || {};
    settingsRef.current = merged;
    setSettings(merged);
  }, []);

  const loadSettings = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("config.settings.get");
      const vals = r?.values || {};
      applySettings(vals);
      setSettingsDraft((prev) => ({ ...vals, ...Object.fromEntries(Object.keys(prev).filter((k) => vals[k] !== undefined).map((k) => [k, prev[k]])) }));
    } catch (e) {
      /* daemon may be down */
    }
  }, [applySettings]);

  const loadThemes = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("config.themes.list");
      const list = Array.isArray(r?.themes) ? r.themes : [];
      setThemes(list);
      registerCustomThemes(list);
    } catch {
      /* ignore */
    }
  }, []);

  const loadTree = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("config.tree.get");
      const fs = Array.isArray(r?.folders) ? r.folders : [];
      const ps = Array.isArray(r?.profiles) ? r.profiles : [];
      foldersRef.current = fs;
      setFolders(fs);
      profilesRef.current = ps;
      setProfiles(ps);
    } catch {
      /* ignore */
    }
  }, []);

  const loadKeys = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("keys.list");
      const items = Array.isArray(r?.items) ? r.items : [];
      keysRef.current = items;
      setKeysList(items);
    } catch {
      /* ignore */
    }
  }, []);

  const loadKnownHosts = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("knownhosts.list");
      setKnownHosts(Array.isArray(r?.items) ? r.items : []);
    } catch {
      /* ignore */
    }
  }, []);

  const loadLocalShells = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("local.shells");
      setLocalShells(r || {});
    } catch {
      /* ignore */
    }
  }, []);

  const loadRules = useCallback(async () => {
    try {
      const [h, t] = await Promise.all([ipcRequest<any>("highlight.list"), ipcRequest<any>("trigger.list")]);
      const hr = Array.isArray(h?.rules) ? h.rules : [];
      setHighlightRules(hr);
      highlightRulesRef.current = hr;
      setTriggerRules(Array.isArray(t?.rules) ? t.rules : []);
    } catch {
      /* ignore */
    }
  }, []);

  const loadLock = useCallback(async () => {
    try {
      const r = await ipcRequest<any>("lock.status");
      setLockState({ locked: !!r?.locked, has_master_password: !!r?.has_master_password, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
    } catch {
      /* ignore */
    }
  }, []);

  const loadAll = useCallback(async () => {
    await Promise.allSettled([loadSettings(), loadThemes(), loadTree(), loadKeys(), loadKnownHosts(), loadLocalShells(), loadRules(), loadLock()]);
  }, [loadSettings, loadThemes, loadTree, loadKeys, loadKnownHosts, loadLocalShells, loadRules, loadLock]);

  // ---------- helpers for tabs / events ----------
  const cleanupTabSub = useCallback((tabId: string) => {
    const oldSub = sessionSubIdRef.current.get(tabId);
    if (oldSub != null) {
      subMapRef.current.delete(oldSub);
      pendingBySubRef.current.delete(oldSub);
      sessionSubIdRef.current.delete(tabId);
      void ipcRequest("observer.unsubscribe", { sub_id: oldSub }).catch(() => {});
    }
  }, []);

  const scheduleResize = useCallback((sessionId: string, cols: number, rows: number) => {
    const old = resizeTimersRef.current.get(sessionId);
    if (old) window.clearTimeout(old);
    const timer = window.setTimeout(() => {
      resizeTimersRef.current.delete(sessionId);
      void ipcRequest("session.resize", { session_id: sessionId, cols, rows }).catch(() => {});
    }, 80);
    resizeTimersRef.current.set(sessionId, timer);
  }, []);

  const flushPending = useCallback((subId: number, entry: TabTerminal) => {
    const queue = pendingBySubRef.current.get(subId);
    if (!queue) return;
    pendingBySubRef.current.delete(subId);
    for (const ev of queue) entry.handleEvent(ev);
  }, []);

  const markDisconnected = useCallback((tabId: string, payload: any, errOverride?: RpcErr) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab) return;
    if (!errOverride && tab.overlay && (tab.status === "disconnected" || tab.status === "error")) return;
    const reason = String(payload?.reason ?? "");
    if (!errOverride && reason === "local_exit") {
      // 本地 Shell 输入 exit / 进程正常退出：与原生 PowerShell 窗口一致，自动关闭标签。
      cleanupTabSub(tabId);
      const entry = terminalsRef.current.get(tabId);
      if (entry) {
        entry.dispose();
        terminalsRef.current.delete(tabId);
      }
      const timer = resizeTimersRef.current.get(tabId);
      if (timer) window.clearTimeout(timer);
      resizeTimersRef.current.delete(tabId);
      setTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === tabId);
        const next = prev.filter((t) => t.id !== tabId);
        if (activeIdRef.current === tabId) {
          const neighbor = next[Math.min(idx, next.length - 1)] || null;
          setActiveId(neighbor ? neighbor.id : null);
        }
        return next;
      });
      return;
    }
    const entry = terminalsRef.current.get(tabId);
    const oldSub = sessionSubIdRef.current.get(tabId);
    if (oldSub != null) {
      subMapRef.current.delete(oldSub);
      sessionSubIdRef.current.delete(tabId);
    }
    entry?.setReadOnly(true);
    const isErr =
      Boolean(errOverride) ||
      /error|fail|timeout|refused/i.test(reason) ||
      (errOverride?.code !== undefined);
    const overlay: TabOverlay = errOverride
      ? {
          kind: "error",
          title: tt("连接或会话错误", "Connection or session error"),
          message: `${errOverride.code}: ${errOverride.message}`,
          suggestion:
            suggestFor(errOverride.code, tt) +
            (errOverride.code === "HOST_KEY_CHANGED" && errOverride.details?.known_fingerprints
              ? ` (${tt("已保存指纹", "Stored fingerprints")}: ${JSON.stringify(errOverride.details.known_fingerprints)})`
              : ""),
        }
      : reason === "daemon"
        ? {
            kind: "disconnected",
            title: tt("后台服务连接中断", "Daemon connection lost"),
            message: tt("与 RShell daemon 的连接已断开，会话可能已关闭。", "Lost connection to the RShell daemon."),
            suggestion: tt("点击“重新连接”恢复 IPC，然后可对会话执行重连。", "Reconnect IPC, then reconnect the session."),
          }
        : isErr
          ? {
              kind: "error",
              title: tt("会话异常结束", "Session terminated with error"),
              message: `${tt("原因", "Reason")}: ${reason || "error"}${payload?.exit_code !== undefined ? ` (exit ${payload.exit_code})` : ""}`,
              suggestion: tt("可点击重连重新建立会话。", "Use Reconnect to create a new session."),
            }
          : {
              kind: "disconnected",
              title: tt("会话已断开", "Session disconnected"),
              message:
                reason === "user_kill"
                  ? tt("会话已由用户断开。", "Session was disconnected by the user.")
                  : `${tt("会话已结束", "Session ended")}${reason ? ` (${reason})` : ""}${payload?.exit_code !== undefined ? ` (exit ${payload.exit_code})` : ""}`,
            };
    setTabs((prev) =>
      prev.map((t) =>
        t.id === tabId
          ? { ...t, sessionId: null, subId: null, syncing: false, status: overlay.kind === "error" ? "error" : "disconnected", overlay }
          : t,
      ),
    );
  }, [tt, cleanupTabSub]);

  const markAllDaemonDisconnected = useCallback(() => {
    for (const t of tabsRef.current) {
      const entry = terminalsRef.current.get(t.id);
      const oldSub = sessionSubIdRef.current.get(t.id);
      if (oldSub != null) {
        subMapRef.current.delete(oldSub);
        sessionSubIdRef.current.delete(t.id);
      }
      entry?.setReadOnly(true);
    }
    setTabs((prev) =>
      prev.map((t) => {
        if (t.status === "disconnected" || t.status === "error") return t;
        return {
          ...t,
          sessionId: null,
          subId: null,
          syncing: false,
          status: "disconnected",
          overlay: {
            kind: "disconnected",
            title: tt("后台服务连接中断", "Daemon connection lost"),
            message: tt("与 RShell daemon 的连接已断开。", "Lost connection to the RShell daemon."),
            suggestion: tt("点击“重新连接”恢复 IPC。", "Reconnect IPC to resume."),
          },
        };
      }),
    );
  }, [tt]);

  const requestAttach = useCallback(async (tabId: string, sessionId: string): Promise<number> => {
    const r = await ipcRequest<any>("session.attach", {
      session_id: sessionId,
      window_id: startupRef.current?.window_id || "",
    });
    const subId = Number(r?.sub_id);
    if (!Number.isFinite(subId)) throw new Error("bad sub_id");
    subMapRef.current.set(subId, tabId);
    sessionSubIdRef.current.set(tabId, subId);
    const entry = terminalsRef.current.get(tabId);
    if (entry) flushPending(subId, entry);
    return subId;
  }, [flushPending]);

  const resyncTab = useCallback(async (tabId: string) => {
    if (resyncInFlightRef.current.has(tabId)) return;
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab?.sessionId) return;
    resyncInFlightRef.current.add(tabId);
    try {
      const oldSub = sessionSubIdRef.current.get(tabId);
      if (oldSub != null) {
        subMapRef.current.delete(oldSub);
        sessionSubIdRef.current.delete(tabId);
        void ipcRequest("observer.unsubscribe", { sub_id: oldSub }).catch(() => {});
      }
      await requestAttach(tabId, tab.sessionId);
    } catch (e) {
      markDisconnected(tabId, { reason: "error" }, toErr(e));
    } finally {
      resyncInFlightRef.current.delete(tabId);
    }
  }, [requestAttach, markDisconnected]);

  const sendInput = useCallback((sessionId: string, data: string) => {
    void ipcRequest("session.input", { session_id: sessionId, data }).catch(() => {});
  }, []);

  const sendInputToTab = useCallback((tabId: string, data: string, allowSync: boolean) => {
    const tabsNow = tabsRef.current;
    const source = tabsNow.find((t) => t.id === tabId);
    if (!source?.sessionId || source.status !== "connected") return;
    const delivered = new Set<string>();
    const deliver = (sessionId: string) => {
      if (!sessionId || delivered.has(sessionId)) return;
      delivered.add(sessionId);
      sendInput(sessionId, data);
    };
    deliver(source.sessionId);
    if (!allowSync || !syncInputEnabledRef.current || activeIdRef.current !== tabId) return;
    const targets = new Set(syncTargetIdsRef.current);
    for (const tab of tabsNow) {
      if (!targets.has(tab.id) || !tab.sessionId || tab.status !== "connected") continue;
      deliver(tab.sessionId);
    }
  }, [sendInput]);

  const createTerminalForTab = useCallback((tabId: string) => {
    if (terminalsRef.current.has(tabId)) return;
    const host = hostElsRef.current.get(tabId);
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!host || !tab || !tab.info) return;
    const opts = terminalOptions(settingsRef.current, tab.appearance);
    const entry = new TabTerminal(
      host,
      tab.info,
      {
        onTitle: () => {},
        onClosed: (payload: any) => markDisconnected(tabId, payload),
        onResync: () => void resyncTab(tabId),
        onSyncState: (syncing: boolean) => {
          setTabs((prev) =>
            prev.map((t) =>
              t.id === tabId
                ? { ...t, syncing, status: syncing ? "syncing" : t.sessionId ? "connected" : t.status }
                : t,
            ),
          );
        },
      },
      {
        readOnly: false,
        filterInputModes: false,
        ...opts,
        onSelectionChange: (text: string) => {
          const prev = autoCopyTimersRef.current.get(tabId);
          if (prev) window.clearTimeout(prev);
          const timer = window.setTimeout(() => {
            autoCopyTimersRef.current.delete(tabId);
            void writeText(text).catch(() => {});
          }, 100);
          autoCopyTimersRef.current.set(tabId, timer);
        },
        onData: (data: string) => {
          sendInputToTab(tabId, data, true);
        },
        onResize: (cols: number, rows: number) => {
          const cur = tabsRef.current.find((t) => t.id === tabId);
          if (cur?.sessionId) scheduleResize(cur.sessionId, cols, rows);
        },
      },
    );
    terminalsRef.current.set(tabId, entry);
    entry.setHighlightRules(highlightRulesRef.current);
    const subId = sessionSubIdRef.current.get(tabId);
    if (subId != null) flushPending(subId, entry);
    entry.onSearchResults((ev) => setSearchResult({ index: ev.resultIndex, count: ev.resultCount }));
    if (tab.overlay) entry.setReadOnly(true);
  }, [flushPending, markDisconnected, resyncTab, scheduleResize, sendInputToTab]);

  const attachHost = useCallback((tabId: string, el: HTMLDivElement | null) => {
    if (el) {
      hostElsRef.current.set(tabId, el);
      createTerminalForTab(tabId);
    } else {
      hostElsRef.current.delete(tabId);
    }
  }, [createTerminalForTab]);

  const handleEvent = useCallback((ev: EventFrame) => {
    if (ev.sub_id != null) {
      const tabId = subMapRef.current.get(ev.sub_id);
      if (tabId && ev.event === "term.output") {
        const data = String((ev.payload as any)?.data ?? "");
        if (data && tabId !== activeIdRef.current) {
          setActivityTabs((prev) => {
            if (prev.has(tabId)) return prev;
            const next = new Set(prev);
            next.add(tabId);
            return next;
          });
        }
      }
      const entry = tabId ? terminalsRef.current.get(tabId) : undefined;
      if (entry) {
        entry.handleEvent(ev);
      } else {
        const arr = pendingBySubRef.current.get(ev.sub_id) || [];
        arr.push(ev);
        pendingBySubRef.current.set(ev.sub_id, arr);
      }
      return;
    }
    switch (ev.event) {
      case "ui.drag_over": {
        externalDragActionsRef.current.over(ev.payload || {});
        break;
      }
      case "ui.drag_drop": {
        externalDragActionsRef.current.drop(ev.payload || {});
        break;
      }
      case "auth.prompt": {
        const p = ev.payload || {};
        setAuthPrompt(p);
        const prompts = Array.isArray(p.prompts) && p.prompts.length ? p.prompts : [{ label: p.prompt || "", echo: p.echo !== false }];
        setAuthValues(prompts.map(() => ""));
        break;
      }
      case "hostkey.confirm":
        setHostKeyPrompt(ev.payload || {});
        break;
      case "ui.session_moved": {
        const sid = String(ev.payload?.session_id || "");
        if (sid) movedTabHandlerRef.current(sid);
        break;
      }
      case "config.changed": {
        const kind = ev.payload?.kind;
        if (kind === "settings") void loadSettings();
        else if (kind === "themes") void loadThemes();
        else if (kind === "profile" || kind === "folder") void loadTree();
        else if (kind === "keys") void loadKeys();
        else if (kind === "knownhosts") void loadKnownHosts();
        break;
      }
      case "lock.state": {
        const p = ev.payload || {};
        setLockState((prev) => ({
          locked: !!p.locked,
          has_master_password: p.has_master_password != null ? !!p.has_master_password : prev.has_master_password,
          auto_lock_minutes: p.auto_lock_minutes != null ? Number(p.auto_lock_minutes) : prev.auto_lock_minutes,
        }));
        break;
      }
      case "notify": {
        const p = ev.payload || {};
        if (lockStateRef.current.locked) break;
        if (p.sound) playBeep();
        if (p.title || p.message) {
          notification.open({
            message: String(p.title || "RShell"),
            description: String(p.message || ""),
            placement: "bottomRight",
          });
        }
        break;
      }
      case "log.status": {
        const p = ev.payload || {};
        const sid = String(p.session_id || "");
        if (sid) {
          setLogStatus((prev) => ({ ...prev, [sid]: { enabled: !!p.enabled, path: p.path ?? null, error: p.error ?? null } }));
        }
        break;
      }
      case "highlight.changed":
        void loadRules();
        break;
      case "zmodem.prompt": {
        const p = ev.payload || {};
        setZmodemPrompt(p);
        setZmodemFiles("");
        setZmodemDir("");
        setZmodemPolicy("rename");
        setZmodemProgress(null);
        break;
      }
      case "zmodem.progress":
        setZmodemProgress(ev.payload || {});
        break;
      case "zmodem.finished": {
        const p = ev.payload || {};
        setZmodemProgress(null);
        setZmodemPrompt((prev: any) => (prev && prev.transfer_id === p.transfer_id ? null : prev));
        if (p.status === "completed") {
          msg.success(t(`Zmodem 传输完成（${Array.isArray(p.files) ? p.files.length : 0} 个文件）`, `Zmodem transfer completed (${Array.isArray(p.files) ? p.files.length : 0} files)`));
        } else if (p.status === "cancelled") {
          msg.info(t("Zmodem 传输已取消", "Zmodem transfer cancelled"));
        } else {
          msg.error(t(`Zmodem 传输失败：${p.error || p.status}`, `Zmodem transfer failed: ${p.error || p.status}`));
        }
        break;
      }
      default:
        break;
    }
  }, [loadSettings, loadThemes, loadTree, loadKeys, loadKnownHosts, loadRules, notification]);
  const handleEventRef = useRef(handleEvent);
  handleEventRef.current = handleEvent;

  // ---------- settings application to terminals ----------
  useEffect(() => {
    const connectedIds = new Set(tabs.filter((t) => t.sessionId && t.status === "connected").map((t) => t.id));
    setSyncTargetIds((prev) => {
      const next = prev.filter((id) => connectedIds.has(id));
      return next.length === prev.length ? prev : next;
    });
    setBatchTargetIds((prev) => {
      const next = prev.filter((id) => connectedIds.has(id));
      return next.length === prev.length ? prev : next;
    });
  }, [tabs]);

  // ---------- settings application to terminals ----------
  useEffect(() => {
    for (const [tabId, entry] of terminalsRef.current.entries()) {
      const tab = tabsRef.current.find((t) => t.id === tabId);
      entry.applyOptions(terminalOptions(settings, tab?.appearance));
    }
  }, [settings]);

  useEffect(() => {
    for (const entry of terminalsRef.current.values()) {
      entry.setHighlightRules(highlightRules);
    }
  }, [highlightRules]);

  // GUI activity heartbeat for workspace auto-lock (TOOL-06).
  useEffect(() => {
    if (!daemonConnected) return;
    const heartbeat = () => {
      if (lockStateRef.current.locked) return;
      const now = Date.now();
      if (now - lastLockActivityRef.current < 5000) return;
      lastLockActivityRef.current = now;
      void ipcRequest("lock.activity").catch(() => {});
    };
    const timer = window.setInterval(heartbeat, 10000);
    window.addEventListener("mousedown", heartbeat, true);
    window.addEventListener("keydown", heartbeat, true);
    window.addEventListener("mousemove", heartbeat, true);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("mousedown", heartbeat, true);
      window.removeEventListener("keydown", heartbeat, true);
      window.removeEventListener("mousemove", heartbeat, true);
    };
  }, [daemonConnected]);

  // ---------- session create / attach / reconnect / close ----------
  const addErrorTab = useCallback((title: string, params: Record<string, any>, err: RpcErr, appearance?: any) => {
    const id = `err-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    const suggestion =
      suggestFor(err.code, tt) +
      (err.code === "HOST_KEY_CHANGED" && err.details?.known_fingerprints
        ? ` (${tt("已保存指纹", "Stored fingerprints")}: ${JSON.stringify(err.details.known_fingerprints)})`
        : "");
    const tab: TabMeta = {
      id,
      sessionId: null,
      title: title || err.code,
      status: "error",
      info: null,
      connectParams: params,
      appearance,
      overlay: {
        kind: "error",
        title: tt("连接失败", "Connection failed"),
        message: `${err.code}: ${err.message}`,
        suggestion: suggestion || undefined,
      },
    };
    setTabs((prev) => [...prev, tab]);
    setActiveId(id);
    return id;
  }, [tt]);

  const addSessionTab = useCallback(async (info: SessionInfo, connectParams: Record<string, any> | null, appearance?: any, titleOverride?: string) => {
    if (tabsRef.current.some((t) => t.id === info.session_id || t.sessionId === info.session_id)) return;
    let subId: number;
    try {
      const r = await ipcRequest<any>("session.attach", {
        session_id: info.session_id,
        window_id: startupRef.current?.window_id || "",
      });
      subId = Number(r?.sub_id);
      if (!Number.isFinite(subId)) throw new Error("bad sub_id");
      subMapRef.current.set(subId, info.session_id);
      sessionSubIdRef.current.set(info.session_id, subId);
    } catch (e) {
      await ipcRequest("session.kill", { session_id: info.session_id }).catch(() => {});
      throw e;
    }
    const tab: TabMeta = {
      id: info.session_id,
      sessionId: info.session_id,
      title: titleOverride || sessionLabel(info),
      subId,
      status: "syncing",
      syncing: true,
      info,
      connectParams,
      appearance,
    };
    setTabs((prev) => (prev.some((t) => t.id === tab.id) ? prev : [...prev, tab]));
    setActiveId(tab.id);
  }, []);

  const createSession = useCallback(async (
    params: Record<string, any>,
    extra?: { errorTab?: boolean; title?: string; appearance?: any; connectParams?: Record<string, any> },
  ): Promise<boolean> => {
    const full: Record<string, any> = {
      cols: 120,
      rows: 30,
      ...params,
      window_id: startupRef.current?.window_id || "",
    };
    if (extra?.title && !full.name) full.name = extra.title;
    if (!full.encoding) full.encoding = settingsRef.current["terminal.default_encoding"] || "utf-8";
    setToolWindow(null);
    setConnectingCount((c) => c + 1);
    try {
      const raw = await ipcRequest<any>("session.create", full);
      const info = normalizeSessionInfo(raw);
      const connParams = extra?.connectParams ?? full;
      await addSessionTab(info, connParams, extra?.appearance, extra?.title);
      return true;
    } catch (e) {
      const er = toErr(e);
      const title = extra?.title || titleForParams(extra?.connectParams ?? full, langRef.current, profilesRef.current);
      msg.error(`${er.code}: ${er.message}`);
      if (extra?.errorTab !== false) addErrorTab(title, full, er, extra?.appearance);
      return false;
    } finally {
      setConnectingCount((c) => Math.max(0, c - 1));
    }
  }, [addErrorTab, addSessionTab, msg]);

  const connectProfile = useCallback(async (profile: any) => {
    if (!profile) return;
    const appearance: Record<string, any> = {};
    if (profile.terminal?.theme && profile.terminal.theme !== "inherit") appearance.theme = profile.terminal.theme;
    if (profile.terminal?.fontSize) appearance.fontSize = profile.terminal.fontSize;
    await createSession(
      {
        profile_id: profile.id,
        cols: profile.connection?.initialCols || 120,
        rows: profile.connection?.initialRows || 30,
        encoding: profile.terminal?.encoding || settingsRef.current["terminal.default_encoding"] || "utf-8",
      },
      {
        title: profile.name,
        appearance: Object.keys(appearance).length ? appearance : undefined,
        connectParams: { profile_id: profile.id, appearance: Object.keys(appearance).length ? appearance : undefined },
      },
    );
  }, [createSession]);

  const createDefaultLocalTab = useCallback(async () => {
    const s = settingsRef.current;
    const shell = String(s["local.shell"] || "powershell");
    const spec: any = shell === "wsl" ? { wsl: { distro: null } } : shell;
    const local: Record<string, any> = { shell: spec };
    const cwd = typeof s["local.cwd"] === "string" ? s["local.cwd"].trim() : "";
    if (cwd) local.cwd = cwd;
    return createSession(
      {
        local,
        cols: 120,
        rows: 30,
        encoding: s["terminal.default_encoding"] || "utf-8",
      },
      { connectParams: { local, cols: 120, rows: 30 } },
    );
  }, [createSession]);

  const reconnectTab = useCallback(async (tabId: string) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab?.connectParams) return;
    const cp = tab.connectParams;
    const entry = terminalsRef.current.get(tabId);
    const cols = entry?.term.cols || cp.cols || 120;
    const rows = entry?.term.rows || cp.rows || 30;
    let base: Record<string, any>;
    if (cp.profile_id) {
      base = { profile_id: cp.profile_id };
    } else {
      base = { ...cp };
      delete base.window_id;
    }
    const full: Record<string, any> = {
      ...base,
      cols,
      rows,
      window_id: startupRef.current?.window_id || "",
    };
    if (!full.encoding) full.encoding = settingsRef.current["terminal.default_encoding"] || "utf-8";
    cleanupTabSub(tabId);
    if (entry) {
      entry.resetForResubscribe();
      entry.setReadOnly(false);
    }
    setTabs((prev) => prev.map((t) => (t.id === tabId ? { ...t, status: "connecting", syncing: true, overlay: undefined, subId: null } : t)));
    setConnectingCount((c) => c + 1);
    try {
      const raw = await ipcRequest<any>("session.create", full);
      const info = normalizeSessionInfo(raw);
      const subId = await requestAttach(tabId, info.session_id);
      setTabs((prev) =>
        prev.map((t) =>
          t.id === tabId
            ? {
                ...t,
                sessionId: info.session_id,
                info,
                subId,
                title: sessionLabel(info),
                status: "syncing",
                syncing: true,
                overlay: undefined,
                connectParams: cp,
              }
            : t,
        ),
      );
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
      const suggestion = suggestFor(er.code, tt);
      setTabs((prev) =>
        prev.map((t) =>
          t.id === tabId
            ? {
                ...t,
                sessionId: null,
                subId: null,
                syncing: false,
                status: "error",
                overlay: {
                  kind: "error",
                  title: tt("重新连接失败", "Reconnect failed"),
                  message: `${er.code}: ${er.message}`,
                  suggestion,
                },
              }
            : t,
        ),
      );
      entry?.setReadOnly(true);
    } finally {
      setConnectingCount((c) => Math.max(0, c - 1));
    }
  }, [cleanupTabSub, msg, requestAttach, tt]);

  const removeTabDirect = useCallback((tabId: string) => {
    cleanupTabSub(tabId);
    const entry = terminalsRef.current.get(tabId);
    if (entry) {
      entry.dispose();
      terminalsRef.current.delete(tabId);
    }
    const timer = resizeTimersRef.current.get(tabId);
    if (timer) window.clearTimeout(timer);
    resizeTimersRef.current.delete(tabId);
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === tabId);
      const next = prev.filter((t) => t.id !== tabId);
      if (activeIdRef.current === tabId) {
        const neighbor = next[Math.min(idx, next.length - 1)] || null;
        setActiveId(neighbor ? neighbor.id : null);
      }
      return next;
    });
  }, [cleanupTabSub]);

  movedTabHandlerRef.current = (sessionId: string) => {
    const tab = tabsRef.current.find((t) => t.sessionId === sessionId);
    if (!tab) return;
    const remaining = tabsRef.current.filter((t) => t.id !== tab.id).length;
    removeTabDirect(tab.id);
    if (remaining === 0) {
      void closeWindow().catch(() => {});
      return;
    }
    msg.info(tt("会话已分离到新窗口", "Session detached to a new window"));
  };

  const disconnectTab = useCallback(async (tabId: string) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab?.sessionId) return;
    if (tab.status === "disconnected" || tab.status === "error") return;
    try {
      await ipcRequest("session.kill", { session_id: tab.sessionId });
    } catch (e) {
      const er = toErr(e);
      if (er.code !== "SESSION_NOT_FOUND" && er.code !== "SESSION_GONE") msg.error(`${er.code}: ${er.message}`);
    }
    markDisconnected(tabId, { reason: "user_kill" });
  }, [markDisconnected, msg]);

  const closeTab = useCallback((tabId: string) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab) return;
    if (tab.sessionId && tab.status !== "disconnected" && tab.status !== "error") {
      modal.confirm({
        title: tt("关闭会话标签", "Close session tab"),
        content: tt("关闭标签将终止当前会话，确定继续？", "Closing this tab will terminate the session. Continue?"),
        okText: tt("关闭并终止", "Close & terminate"),
        cancelText: tt("取消", "Cancel"),
        okButtonProps: { danger: true },
        onOk: async () => {
          try {
            await ipcRequest("session.kill", { session_id: tab.sessionId }).catch(() => {});
          } finally {
            removeTabDirect(tabId);
          }
        },
      });
    } else {
      removeTabDirect(tabId);
    }
  }, [modal, removeTabDirect, tt]);

  const duplicateTab = useCallback(async (tabId: string) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab?.connectParams) return;
    const cp = tab.connectParams;
    const entry = terminalsRef.current.get(tabId);
    let base: Record<string, any>;
    if (cp.profile_id) base = { profile_id: cp.profile_id };
    else {
      base = { ...cp };
      delete base.window_id;
    }
    const full: Record<string, any> = { ...base, cols: entry?.term.cols || cp.cols || 120, rows: entry?.term.rows || cp.rows || 30 };
    if (!full.encoding) full.encoding = settingsRef.current["terminal.default_encoding"] || "utf-8";
    await createSession(full, {
      connectParams: cp.profile_id ? { profile_id: cp.profile_id, appearance: cp.appearance } : full,
      appearance: cp.appearance,
      title: tab.title,
    });
  }, [createSession]);

  // ---------- close / tray / ipc lifecycle ----------
  const requestExit = useCallback(async () => {
    if (closePromptRef.current) return;
    closePromptRef.current = true;
    await cancelClose().catch(() => {});
    modal.confirm({
      title: tt("退出 RShell", "Exit RShell"),
      content: tt("退出将关闭本窗口创建的全部会话。Agent 会话仍由后台 daemon 管理。", "Quitting closes all sessions created by this window. Agent sessions stay under daemon control."),
      okText: tt("退出", "Quit"),
      cancelText: tt("取消", "Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        closePromptRef.current = false;
        await closeWindow().catch(() => {});
      },
      onCancel: () => {
        closePromptRef.current = false;
      },
    });
  }, [modal, tt]);

  const handleWindowClose = useCallback(async () => {
    const isPrimary = startupRef.current?.primary !== false;
    if (isPrimary && settingsRef.current["ui.close_to_tray"] !== false) {
      await hideMainWindow().catch(() => {});
      return;
    }
    await requestExit();
  }, [requestExit]);

  const activeTab = useMemo(() => tabs.find((t) => t.id === activeId) || null, [tabs, activeId]);
  const isPaneSplit = paneLayout !== "single" && tabs.length > 1;
  const activeEntry = activeTab ? terminalsRef.current.get(activeTab.id) : undefined;

  const copySelection = useCallback(async () => {
    const tabId = activeIdRef.current;
    if (!tabId) return;
    const entry = terminalsRef.current.get(tabId);
    const sel = entry?.getSelection() || "";
    if (!sel) {
      msg.info(tt("没有选中文本", "No selection"));
      return;
    }
    try {
      await writeText(sel);
      msg.success(tt("已复制", "Copied"));
    } catch (e) {
      msg.error(String(e));
    }
  }, [msg, tt]);

  const pasteToActive = useCallback(async (targetTabId?: string) => {
    const tabId = targetTabId || activeIdRef.current;
    if (!tabId) return;
    const tab = tabsRef.current.find((t) => t.id === tabId);
    const entry = terminalsRef.current.get(tabId);
    if (!tab?.sessionId || !entry || !["connected", "syncing"].includes(tab.status)) return;
    let text = "";
    try {
      text = await readText();
    } catch {
      msg.warning(tt("无法读取剪贴板", "Clipboard unavailable"));
      return;
    }
    if (!text) return;
    const doPaste = () => {
      try {
        entry.pasteText(text);
      } catch {
        sendInputToTab(tabId, text.replace(/\r?\n/g, "\r"), true);
      }
      showPasteNotice(text);
    };
    if (text.includes("\n") && settings["terminal.paste_multiline_confirm"] !== false) {
      modal.confirm({
        title: tt("粘贴多行文本", "Paste multiple lines"),
        content: tt(`将粘贴 ${text.split(/\r?\n/).length} 行文本到终端，确定继续？`, `Paste ${text.split(/\r?\n/).length} lines into the terminal?`),
        okText: tt("粘贴", "Paste"),
        cancelText: tt("取消", "Cancel"),
        onOk: doPaste,
      });
    } else {
      doPaste();
    }
  }, [modal, msg, sendInputToTab, settings, showPasteNotice, tt]);

  const clearActiveScrollback = useCallback(() => {
    const tabId = activeIdRef.current;
    if (!tabId) return;
    const entry = terminalsRef.current.get(tabId);
    if (!entry) return;
    entry.term.clear();
    msg.success(tt("已清空滚动缓冲", "Scrollback cleared"));
  }, [msg, tt]);

  const openSaveProfile = useCallback((tabId: string) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab) return;
    if (tab.connectParams?.profile_id) {
      msg.info(tt("当前会话已是已保存的会话", "This session is already saved"));
      return;
    }
    const info = analyzeSavableTab(tab);
    if (!info) return;
    saveProfileForm.resetFields();
    saveProfileForm.setFieldsValue({ name: info.defaultName, folderId: defaultFolderId, savePassword: false });
    setSaveProfileTabId(tabId);
    setSaveProfileOpen(true);
  }, [defaultFolderId, msg, saveProfileForm, tt]);

  const openTabContextMenu = useCallback((tabId: string, x: number, y: number) => {
    const tab = tabsRef.current.find((t) => t.id === tabId);
    if (!tab) return;
    const connected = tab.sessionId && tab.status !== "disconnected" && tab.status !== "error";
    const items: any[] = [];
    if (connected) items.push({ key: "disconnect", label: tt("断开连接", "Disconnect") });
    if (tab.connectParams) items.push({ key: "reconnect", label: tt("重连", "Reconnect") });
    if (tab.connectParams) items.push({ key: "duplicate", label: tt("复制会话", "Duplicate session") });
    if (tab.status === "connected" && tab.connectParams && !tab.connectParams.profile_id) items.push({ key: "save", label: tt("保存为会话", "Save as session") });
    items.push({ type: "divider" });
    items.push({ key: "close", label: tt("关闭标签", "Close tab"), danger: true });
    setTermMenu({ x, y, tabId, items } as any);
  }, [tt]);

  // ---------- startup effect ----------
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    (async () => {
      try {
        const un = await onIpcEvent((ev) => {
          try {
            handleEventRef.current(ev);
          } catch {
            /* ignore event handler errors */
          }
        });
        if (disposed) { try { un(); } catch { /* ignore */ } } else { unlisteners.push(un); }
      } catch { /* ignore */ }
      try {
        const un = await onDisconnected(() => {
          setDaemonConnected(false);
          setDaemonError(tt("与后台服务的连接已断开。", "Connection to daemon lost."));
          markAllDaemonDisconnected();
        });
        if (disposed) { try { un(); } catch { /* ignore */ } } else { unlisteners.push(un); }
      } catch { /* ignore */ }
      try {
        const un = await onReconnected(() => {
          setDaemonConnected(true);
          setDaemonError(null);
          void loadAll();
        });
        if (disposed) { try { un(); } catch { /* ignore */ } } else { unlisteners.push(un); }
      } catch { /* ignore */ }
      try {
        const un = await onWindowCloseRequest(() => void handleWindowClose());
        if (disposed) { try { un(); } catch { /* ignore */ } } else { unlisteners.push(un); }
      } catch { /* ignore */ }
      try {
        const un = await onTrayCommand((cmd) => {
          if (cmd === "new-session") {
            setQuickOpen(true);
          } else if (cmd === "exit") {
            void requestExit();
          }
        });
        if (disposed) { try { un(); } catch { /* ignore */ } } else { unlisteners.push(un); }
      } catch { /* ignore */ }
      try {
        const info = await getStartupInfo();
        if (disposed) return;
        startupRef.current = info;
        setStartup(info);
        if (info.connect_error) {
          setDaemonConnected(false);
          setDaemonError(info.connect_error);
        }
        await loadAll();
        if (disposed) return;
        loadThemes();
        let restored = 0;
        const owned = Array.isArray(info.owned_sessions) ? info.owned_sessions : [];
        for (const raw of owned) {
          const sInfo = normalizeSessionInfo(raw);
          if (!sInfo.session_id) continue;
          try {
            await addSessionTab(sInfo, { profile_id: undefined }, undefined);
            restored += 1;
          } catch {
            /* ignore failed reattach */
          }
        }
        if (info.attach_session) {
          const ownedIds = owned.map((raw) => normalizeSessionInfo(raw).session_id).filter(Boolean);
          if (!ownedIds.includes(info.attach_session)) {
            try {
              const moved = await ipcRequest<any>("ui.session_move_window", {
                session_id: info.attach_session,
                window_id: info.window_id,
                target_window_id: info.window_id,
              });
              const sInfo = normalizeSessionInfo(moved?.session);
              if (sInfo.session_id) {
                await addSessionTab(sInfo, { profile_id: undefined }, undefined);
                restored += 1;
              }
            } catch (e) {
              msg.error(toErr(e).message);
            }
          }
        }
        if (
          !disposed &&
          !info.connect_error &&
          !info.attach_session &&
          restored === 0 &&
          !startupBootstrapRef.current
        ) {
          startupBootstrapRef.current = true;
          await createDefaultLocalTab();
        }
      } catch (e) {
        if (!disposed) {
          setDaemonConnected(false);
          setDaemonError(toErr(e).message);
        }
      }
    })();
    return () => {
      disposed = true;
      for (const un of unlisteners) {
        try { un(); } catch { /* ignore */ }
      }
      for (const entry of terminalsRef.current.values()) entry.dispose();
      terminalsRef.current.clear();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ---------- keyboard shortcuts / context menu dismissal ----------
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.shiftKey && (e.key === "C" || e.key === "c")) {
        e.preventDefault();
        void copySelection();
      } else if (e.ctrlKey && e.shiftKey && (e.key === "V" || e.key === "v")) {
        e.preventDefault();
        void pasteToActive();
      } else if (e.ctrlKey && e.shiftKey && (e.key === "F" || e.key === "f")) {
        e.preventDefault();
        setShowSearch(true);
        window.setTimeout(() => searchInputRef.current?.focus?.(), 30);
      } else if (e.ctrlKey && !e.shiftKey && (e.key === "Tab" || e.key === "Tab")) {
        e.preventDefault();
        const list = tabsRef.current;
        if (list.length > 1) {
          const idx = list.findIndex((t) => t.id === activeIdRef.current);
          const next = list[(idx + (e.shiftKey ? -1 : 1) + list.length) % list.length];
          setActiveId(next.id);
        }
      } else if (e.key === "Escape") {
        setTermMenu(null as any);
      }
    };
    const onClick = () => setTermMenu(null as any);
    window.addEventListener("keydown", onKey);
    window.addEventListener("click", onClick);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("click", onClick);
    };
  }, [copySelection, pasteToActive]);

  // 统一终端粘贴入口：Ctrl+V / Shift+Insert 也走 pasteToActive（多行确认 + 字符数提示）。
  useEffect(() => {
    const onPasteKey = (e: KeyboardEvent) => {
      const key = e.key.toLowerCase();
      const isCtrlV = e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && key === "v";
      const isShiftInsert = e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey && e.key === "Insert";
      if (!isCtrlV && !isShiftInsert) return;
      const target = e.target as HTMLElement | null;
      if (!target?.closest?.(".main-term-host")) return;
      e.preventDefault();
      e.stopPropagation();
      void pasteToActive();
    };
    const onNativePaste = (e: ClipboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (!target?.closest?.(".main-term-host")) return;
      const tab = tabsRef.current.find((t) => t.id === activeIdRef.current);
      if (!tab || !["connected", "syncing"].includes(tab.status)) return;
      const text = e.clipboardData?.getData("text/plain") || e.clipboardData?.getData("text") || "";
      if (text) showPasteNotice(text);
    };
    window.addEventListener("keydown", onPasteKey, true);
    document.addEventListener("paste", onNativePaste, true);
    return () => {
      window.removeEventListener("keydown", onPasteKey, true);
      document.removeEventListener("paste", onNativePaste, true);
    };
  }, [pasteToActive, showPasteNotice]);

  useEffect(() => {
    if (!showSearch) return;
    const tab = tabsRef.current.find((t) => t.id === activeIdRef.current);
    if (!tab) return;
    const entry = terminalsRef.current.get(tab.id);
    if (!entry) return;
    const opts: SearchOptions = { caseSensitive: searchCase, wholeWord: searchWord, regex: searchRegex };
    if (!searchQuery) {
      entry.clearSearch();
      setSearchResult({ index: 0, count: 0 });
    } else {
      entry.searchNext(searchQuery, opts);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showSearch, searchQuery, searchCase, searchWord, searchRegex]);

  // ---------- dialog handlers ----------
  const saveSettingValues = async (updates: Record<string, any>) => {
    try {
      const r = await ipcRequest<any>("config.settings.set", { values: updates });
      const updated = r?.updated || updates;
      const merged = { ...settingsRef.current, ...updated };
      applySettings(merged);
      setSettingsDraft((d) => ({ ...d, ...updated }));
      return true;
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
      return false;
    }
  };

  const submitQuick = async () => {
    try {
      const v = await quickForm.validateFields();
      const method = v.method || "password";
      const ssh: Record<string, any> = {
        host: String(v.host || "").trim(),
        port: Number(v.port || 22),
        user: String(v.user || "").trim(),
        host_key_policy: "gui_confirm",
      };
      if (method === "password") {
        ssh.auth = ["password"];
        ssh.password = v.password || "";
      } else if (method === "keyboard-interactive") {
        ssh.auth = ["keyboard-interactive"];
      } else if (method === "agent") {
        ssh.auth = ["agent"];
        ssh.use_agent = true;
      } else if (method === "publickey") {
        ssh.auth = ["publickey"];
        const keyPath = String(v.keyPath || "").trim();
        if (!keyPath) {
          msg.warning(t("请输入私钥文件路径", "Enter the private key path"));
          return;
        }
        ssh.keys = [{ key_path: keyPath, passphrase: v.passphrase || undefined }];
        if (v.certPath) ssh.keys[0].cert_path = String(v.certPath).trim();
      }
      const ok = await createSession(
        {
          name: `${ssh.user}@${ssh.host}`,
          ssh,
          cols: 120,
          rows: 30,
          encoding: v.encoding || settings["terminal.default_encoding"] || "utf-8",
        },
        { connectParams: { ssh, cols: 120, rows: 30, encoding: v.encoding || settings["terminal.default_encoding"] || "utf-8" } },
      );
      if (ok) setQuickOpen(false);
    } catch (e: any) {
      if (!e?.errorFields) msg.error(toErr(e).message);
    }
  };

  const submitLocal = async () => {
    try {
      const v = await localForm.validateFields();
      const shell = v.shell || "powershell";
      const spec: any = shell === "wsl" ? { wsl: { distro: v.distro || null } } : shell;
      const ok = await createSession(
        {
          local: { shell: spec, cwd: v.cwd ? String(v.cwd).trim() : undefined },
          cols: 120,
          rows: 30,
          encoding: settings["terminal.default_encoding"] || "utf-8",
        },
        { connectParams: { local: { shell: spec, cwd: v.cwd ? String(v.cwd).trim() : undefined }, cols: 120, rows: 30 } },
      );
      if (ok) setLocalOpen(false);
    } catch (e: any) {
      if (!e?.errorFields) msg.error(toErr(e).message);
    }
  };

  const openProfileEditor = (profile?: any, folderId?: string | null) => {
    const initial = profile || {
      kind: "ssh",
      folderId: folderId || defaultFolderId || "",
      connection: { host: "", port: 22, user: "", initialCols: 120, initialRows: 30, connectTimeoutSecs: 15, serverAliveIntervalSecs: 60 },
      auth: { methods: ["password"], useAgent: false },
    };
    setProfileEditing({ ...initial, _isNew: !profile });
    profileForm.resetFields();
    profileForm.setFieldsValue(profileToForm(initial, settings));
    setProfileOpen(true);
  };

  const submitProfile = async () => {
    try {
      const v = await profileForm.validateFields();
      const editing = profileEditing;
      const existingId: string | undefined = editing?.id;
      const kind = v.kind || "ssh";
      const nonRootUser = kind === "ssh" && String(v.user || "").trim() !== "root";
      const rootSwitchMethod =
        nonRootUser && (v.rootSwitchMethod === "su" || v.rootSwitchMethod === "sudo su")
          ? v.rootSwitchMethod
          : undefined;
      const base: any = {
        name: String(v.name || "").trim(),
        kind,
        folderId: v.folderId || defaultFolderId || null,
      };
      const hopPasswords: Array<{ idx: number; password: string }> = [];
      if (kind === "local") {
        base.local = {
          shell: v.localShell || "powershell",
          ...(v.localShell === "wsl" && v.distro ? { distro: v.distro } : {}),
          ...(v.localCwd ? { cwd: String(v.localCwd).trim() } : {}),
        };
      } else {
        let methods: string[] = Array.isArray(v.methods) && v.methods.length ? [...v.methods] : ["password"];
        const useAgent = methods.includes("agent");
        methods = methods.filter((m) => m !== "agent");
        if (methods.length === 0 && useAgent) methods = ["publickey"];
        const loginCommands: string[] = String(v.loginCommands || "")
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter((line) => line.length > 0);
        base.connection = {
          host: String(v.host || "").trim(),
          port: Number(v.port || 22),
          user: String(v.user || "").trim(),
          initialCols: Number(v.initialCols || 120),
          initialRows: Number(v.initialRows || 30),
          connectTimeoutSecs: Number(v.connectTimeoutSecs || 15),
          serverAliveIntervalSecs: Number(v.serverAliveIntervalSecs ?? 60),
          termType: String(v.termType || "xterm-256color"),
          ...(loginCommands.length ? { loginCommands } : {}),
        };
        const auth: any = {
          methods,
          useAgent,
          ...(v.keyId ? { keyId: v.keyId } : {}),
          ...(v.certPath ? { certPath: String(v.certPath).trim() } : {}),
        };
        const oldAuth = editing?.auth || {};
        if (oldAuth.passwordCredentialRef && v.savePassword !== false) auth.passwordCredentialRef = oldAuth.passwordCredentialRef;
        if (oldAuth.passphraseCredentialRef && v.savePassphrase !== false) auth.passphraseCredentialRef = oldAuth.passphraseCredentialRef;
        if (rootSwitchMethod) {
          auth.rootSwitchMethod = rootSwitchMethod;
          if (oldAuth.rootPasswordCredentialRef) {
            auth.rootPasswordCredentialRef = oldAuth.rootPasswordCredentialRef;
          }
        }
        base.auth = auth;
        const term: any = { encoding: v.encoding || "utf-8" };
        if (v.appearanceTheme && v.appearanceTheme !== "inherit") term.theme = v.appearanceTheme;
        if (v.appearanceFontSize) term.fontSize = Number(v.appearanceFontSize);
        base.terminal = term;

        const oldAdv = editing?.advanced || {};
        const oldProxy = oldAdv.proxy || {};
        const advanced: any = {};
        if (v.proxyKind && v.proxyKind !== "none") {
          advanced.proxy = {
            kind: v.proxyKind,
            host: String(v.proxyHost || "").trim(),
            port: Number(v.proxyPort || 1080),
            ...(v.proxyUser ? { username: String(v.proxyUser).trim() } : {}),
            ...(oldProxy.passwordCredentialRef ? { passwordCredentialRef: oldProxy.passwordCredentialRef } : {}),
          };
        }
        const oldHops: any[] = Array.isArray(oldAdv.jumpHops) ? oldAdv.jumpHops : [];
        const rawHops: any[] = Array.isArray(v.jumpHops) ? v.jumpHops : [];
        const hops: any[] = [];
        for (let i = 0; i < rawHops.length; i++) {
          const h = rawHops[i];
          if (!h || (!h.host && !h.user)) continue;
          const prev = oldHops[i] || {};
          const hm: string = h.method || "password";
          const hop: any = {
            host: String(h.host || "").trim(),
            port: Number(h.port || 22),
            user: String(h.user || "").trim(),
            methods: hm === "publickey" ? ["publickey"] : hm === "keyboard-interactive" ? ["keyboard-interactive"] : ["password"],
          };
          if (prev.passwordCredentialRef && hm === "password") hop.passwordCredentialRef = prev.passwordCredentialRef;
          if (hm === "publickey" && h.keyId) hop.keyId = h.keyId;
          if (hm === "publickey" && prev.passphraseCredentialRef) hop.passphraseCredentialRef = prev.passphraseCredentialRef;
          if (hm === "password" && h.password) hopPasswords.push({ idx: hops.length, password: String(h.password) });
          hops.push(hop);
        }
        if (hops.length) advanced.jumpHops = hops;
        base.advanced = advanced;
      }

      let saved: any;
      if (existingId) {
        saved = await ipcRequest<any>("config.profile.update", { profile: { ...base, id: existingId, folderId: base.folderId } });
      } else {
        saved = await ipcRequest<any>("config.profile.create", { profile: base });
      }
      const id: string = saved.id;
      // Save secrets after we have the profile id and update references, then persist once.
      const patch: any = { ...saved, id };
      let needsUpdate = false;
      if (kind === "ssh") {
        const authPatch = { ...(saved.auth || {}) };
        let authChanged = false;
        if (v.password) {
          const ref = `profile/${id}/password`;
          await ipcRequest("creds.set", { ref, secret: v.password });
          authPatch.passwordCredentialRef = ref;
          authChanged = true;
        } else if (v.savePassword === false && authPatch.passwordCredentialRef) {
          await ipcRequest("creds.delete", { ref: authPatch.passwordCredentialRef }).catch(() => {});
          delete authPatch.passwordCredentialRef;
          authChanged = true;
        }
        if (rootSwitchMethod && v.rootPassword) {
          const ref = `profile/${id}/root-password`;
          await ipcRequest("creds.set", { ref, secret: v.rootPassword });
          authPatch.rootPasswordCredentialRef = ref;
          authChanged = true;
        }
        if (v.passphrase) {
          const ref = `profile/${id}/key-passphrase`;
          await ipcRequest("creds.set", { ref, secret: v.passphrase });
          authPatch.passphraseCredentialRef = ref;
          authChanged = true;
        } else if (v.savePassphrase === false && authPatch.passphraseCredentialRef) {
          await ipcRequest("creds.delete", { ref: authPatch.passphraseCredentialRef }).catch(() => {});
          delete authPatch.passphraseCredentialRef;
          authChanged = true;
        }
        if (authChanged) {
          patch.auth = authPatch;
          needsUpdate = true;
        }
        const advPatch = { ...(saved.advanced || {}) };
        let advChanged = false;
        if (advPatch.proxy && v.proxyPassword) {
          const ref = `profile/${id}/proxy-password`;
          await ipcRequest("creds.set", { ref, secret: v.proxyPassword });
          advPatch.proxy = { ...advPatch.proxy, passwordCredentialRef: ref };
          advChanged = true;
        }
        const hopsPatch: any[] = Array.isArray(advPatch.jumpHops) ? advPatch.jumpHops.map((h: any) => ({ ...h })) : [];
        let hopsChanged = false;
        for (const hp of hopPasswords) {
          if (!hopsPatch[hp.idx]) continue;
          const ref = `profile/${id}/hop/${hp.idx}/password`;
          await ipcRequest("creds.set", { ref, secret: hp.password });
          hopsPatch[hp.idx] = { ...hopsPatch[hp.idx], passwordCredentialRef: ref };
          hopsChanged = true;
        }
        if (hopsChanged) {
          advPatch.jumpHops = hopsPatch;
          advChanged = true;
        }
        if (advChanged) {
          patch.advanced = advPatch;
          needsUpdate = true;
        }
      }
      if (needsUpdate) {
        await ipcRequest("config.profile.update", { profile: patch });
      }
      msg.success(t("会话配置已保存", "Profile saved"));
      setProfileOpen(false);
      await loadTree();
    } catch (e: any) {
      if (!e?.errorFields) {
        const er = toErr(e);
        msg.error(`${er.code}: ${er.message}`);
      }
    }
  };

  const deleteProfile = (profile: any) => {
    modal.confirm({
      title: t("删除会话配置", "Delete profile"),
      content: t(`确定删除“${profile.name}”？其独占凭据也会被清理。`, `Delete "${profile.name}"? Its exclusive credentials will be removed.`),
      okText: t("删除", "Delete"),
      cancelText: t("取消", "Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await ipcRequest("config.profile.delete", { id: profile.id });
          await loadTree();
          msg.success(t("已删除", "Deleted"));
        } catch (e) {
          const er = toErr(e);
          msg.error(`${er.code}: ${er.message}`);
        }
      },
    });
  };

  const duplicateProfile = async (profile: any) => {
    try {
      await ipcRequest("config.profile.duplicate", { id: profile.id });
      await loadTree();
      msg.success(t("已复制会话配置", "Profile duplicated"));
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const acceptZmodem = async () => {
    const p = zmodemPrompt;
    if (!p) return;
    try {
      const params: any = { transfer_id: p.transfer_id, session_id: p.session_id };
      if (p.direction === "download") {
        if (zmodemDir.trim()) params.save_dir = zmodemDir.trim();
        params.conflict_policy = zmodemPolicy;
      } else {
        const files = zmodemFiles.split(/\r?\n/).map((x) => x.trim()).filter(Boolean);
        if (!files.length) {
          msg.warning(t("请填写至少一个本地文件路径", "Enter at least one local file path"));
          return;
        }
        params.files = files;
      }
      await ipcRequest("zmodem.accept", params);
      setZmodemPrompt(null);
    } catch (e: any) {
      msg.error(String(e?.message || e));
    }
  };

  const cancelZmodem = async () => {
    const p = zmodemPrompt;
    if (!p) return;
    try {
      await ipcRequest("zmodem.cancel", { transfer_id: p.transfer_id, session_id: p.session_id });
      setZmodemPrompt(null);
    } catch (e: any) {
      msg.error(String(e?.message || e));
    }
  };

  const saveFolderModal = async () => {
    if (!folderModal) return;
    const name = folderModal.name.trim();
    if (!name) {
      msg.warning(t("请输入文件夹名称", "Enter a folder name"));
      return;
    }
    try {
      if (folderModal.mode === "create") {
        await ipcRequest("config.folder.create", { name, parentId: folderModal.parentId || null });
      } else {
        await ipcRequest("config.folder.update", { id: folderModal.id, name });
      }
      setFolderModal(null);
      await loadTree();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const deleteFolder = (folder: FolderRec) => {
    if (folder.isDefault) {
      msg.warning(t("默认文件夹不可删除", "The default folder cannot be deleted"));
      return;
    }
    modal.confirm({
      title: t("删除文件夹", "Delete folder"),
      content: t(`删除“${folder.name}”会同时删除其中的子文件夹与会话配置，且不可撤销。`, `Deleting "${folder.name}" also deletes its subfolders and profiles.`),
      okText: t("删除", "Delete"),
      cancelText: t("取消", "Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await ipcRequest("config.folder.delete", { id: folder.id });
          await loadTree();
        } catch (e) {
          const er = toErr(e);
          msg.error(`${er.code}: ${er.message}`);
        }
      },
    });
  };

  const moveItemToFolder = async (type: "profile" | "folder", id: string, folderId: string | null) => {
    try {
      if (type === "profile") {
        await ipcRequest("config.profile.move", { id, folderId, sortOrder: 0 });
      } else {
        await ipcRequest("config.folder.move", { id, parentId: folderId, sortOrder: 0 });
      }
      await loadTree();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  // keys handlers
  const submitKeyGenerate = async () => {
    try {
      const v = await keyGenForm.validateFields();
      const algoRaw: string = v.algorithm || "ed25519";
      let algorithm = "ed25519";
      let bits: number | undefined;
      let curve: string | undefined;
      if (algoRaw.startsWith("rsa")) {
        algorithm = "rsa";
        bits = Number(algoRaw.split("-")[1] || 2048);
      } else if (algoRaw.startsWith("ecdsa")) {
        algorithm = "ecdsa";
        curve = algoRaw.split("-")[1] || "p256";
      }
      await ipcRequest("keys.generate", {
        name: v.name,
        algorithm,
        ...(bits ? { bits } : {}),
        ...(curve ? { curve } : {}),
        comment: v.comment || v.name,
        passphrase: v.passphrase || "",
      });
      setKeyGenOpen(false);
      keyGenForm.resetFields();
      await loadKeys();
      msg.success(t("密钥已生成", "Key generated"));
    } catch (e: any) {
      if (!e?.errorFields) {
        const er = toErr(e);
        msg.error(`${er.code}: ${er.message}`);
      }
    }
  };

  const submitKeyImport = async () => {
    try {
      const v = await keyImportForm.validateFields();
      await ipcRequest("keys.import", {
        name: v.name,
        data: v.data,
        passphrase: v.passphrase || undefined,
        new_passphrase: v.newPassphrase || undefined,
      });
      setKeyImportOpen(false);
      keyImportForm.resetFields();
      await loadKeys();
      msg.success(t("密钥已导入", "Key imported"));
    } catch (e: any) {
      if (!e?.errorFields) {
        const er = toErr(e);
        msg.error(`${er.code}: ${er.message}`);
      }
    }
  };

  const exportPublicKey = async (key: KeyRec, savePath?: string) => {
    try {
      const r = await ipcRequest<any>("keys.export_public", { key_id: key.id, ...(savePath ? { save_path: savePath } : {}) });
      return r;
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
      return null;
    }
  };

  const submitKeyExport = async () => {
    if (!keyExport) return;
    const r = await exportPublicKey(keyExport.key, keyExport.savePath.trim() || undefined);
    if (r) {
      msg.success(t("公钥已导出", "Public key exported"));
      setKeyExport(null);
    }
  };

  const submitKeyPass = async () => {
    if (!keyPassModal) return;
    try {
      await ipcRequest("keys.change_passphrase", {
        key_id: keyPassModal.key.id,
        old_passphrase: keyPassModal.oldPass || undefined,
        new_passphrase: keyPassModal.newPass || "",
      });
      setKeyPassModal(null);
      await loadKeys();
      msg.success(t("口令已更新", "Passphrase updated"));
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const submitKeyRename = async () => {
    if (!keyRenameModal) return;
    try {
      await ipcRequest("keys.rename", { key_id: keyRenameModal.key.id, name: keyRenameModal.name });
      setKeyRenameModal(null);
      await loadKeys();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const deleteKey = (key: KeyRec) => {
    modal.confirm({
      title: t("删除密钥", "Delete key"),
      content: t(`确定删除密钥“${key.name}”？使用它的配置将保留引用并在连接时报错。`, `Delete key "${key.name}"? Profiles referencing it will fail on connect.`),
      okText: t("删除", "Delete"),
      cancelText: t("取消", "Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await ipcRequest("keys.delete", { key_id: key.id });
          await loadKeys();
          await loadTree();
        } catch (e) {
          const er = toErr(e);
          msg.error(`${er.code}: ${er.message}`);
        }
      },
    });
  };

  const submitHostImport = async () => {
    try {
      await ipcRequest("knownhosts.import", hostImportPath.trim() ? { path: hostImportPath.trim() } : {});
      msg.success(t("known_hosts 已导入", "known_hosts imported"));
      await loadKnownHosts();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const submitHostExport = async () => {
    const p = hostExportPath.trim();
    if (!p) {
      msg.warning(t("请输入导出路径", "Enter export path"));
      return;
    }
    try {
      await ipcRequest("knownhosts.export", { path: p });
      msg.success(t("known_hosts 已导出", "known_hosts exported"));
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const deleteKnownHost = (item: any) => {
    modal.confirm({
      title: t("删除主机密钥记录", "Delete host key record"),
      content: `${item.host_key} (${item.key_type})`,
      okText: t("删除", "Delete"),
      cancelText: t("取消", "Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await ipcRequest("knownhosts.delete", {
            host_key: item.host_key,
            key_type: item.key_type,
            public_key: item.public_key,
          });
          await loadKnownHosts();
        } catch (e) {
          const er = toErr(e);
          msg.error(`${er.code}: ${er.message}`);
        }
      },
    });
  };

  const submitCustomTheme = async () => {
    try {
      const v = await themeForm.validateFields();
      const ansi = String(v.ansi || "")
        .split(/[\s,]+/)
        .map((x: string) => x.trim())
        .filter(Boolean);
      if (ansi.length !== 16) {
        msg.warning(t("需要 16 个 ANSI 颜色（逗号分隔）", "Provide 16 ANSI colors (comma separated)"));
        return;
      }
      await ipcRequest("config.themes.save", {
        name: v.name,
        data: {
          background: v.background,
          foreground: v.foreground,
          cursor: v.cursor || v.foreground,
          selection: v.selection || "#264f78",
          dark: v.dark !== false,
          ansi,
        },
      });
      setCustomThemeOpen(false);
      themeForm.resetFields();
      await loadThemes();
      msg.success(t("自定义主题已保存", "Custom theme saved"));
    } catch (e: any) {
      if (!e?.errorFields) {
        const er = toErr(e);
        msg.error(`${er.code}: ${er.message}`);
      }
    }
  };

  const deleteCustomTheme = async (id: string) => {
    try {
      await ipcRequest("config.themes.delete", { id });
      await loadThemes();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const submitAuth = async () => {
    if (!authPrompt) return;
    try {
      await ipcRequest("auth.answer", { request_id: authPrompt.request_id, answers: authValues });
      setAuthPrompt(null);
      setAuthValues([]);
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const cancelAuth = async () => {
    if (!authPrompt) return;
    try {
      await ipcRequest("auth.cancel", { request_id: authPrompt.request_id });
    } catch {
      /* ignore */
    }
    setAuthPrompt(null);
    setAuthValues([]);
  };

  const replyHostKey = async (accept: boolean) => {
    if (!hostKeyPrompt) return;
    try {
      await ipcRequest("hostkey.reply", { request_id: hostKeyPrompt.request_id, accept });
      setHostKeyPrompt(null);
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  // Suppress WebView2 default browser context menu (e.g. "Save as HTML") in non-editable areas.
  useEffect(() => {
    const onContextMenu = (e: MouseEvent) => {
      const el = e.target as HTMLElement | null;
      if (el?.closest('input, textarea, [contenteditable="true"]')) return;
      e.preventDefault();
    };
    document.addEventListener("contextmenu", onContextMenu);
    return () => document.removeEventListener("contextmenu", onContextMenu);
  }, []);

  // Layout state persistence (GUI-01): geometry is handled by the Rust shell,
  // panel state lives in window_states keyed by window_id (fallback to latest main).
  useEffect(() => {
    const wid = startup?.window_id;
    if (!wid) return;
    let cancelled = false;
    (async () => {
      try {
        const r = await ipcRequest<any>("config.window_states.get", {});
        const states = Array.isArray(r?.states) ? r.states : [];
        const own = states.find((s: any) => s.window_id === wid)
          || states.find((s: any) => String(s.window_id || "").startsWith("main"))
          || states[0];
        const st = own?.state;
        if (st && !cancelled) {
          if (typeof st.rightPanelVisible === "boolean") setRightPanelVisible(st.rightPanelVisible);
          if (typeof st.rightPanelWidth === "number") setRightPanelWidth(Math.max(260, Math.min(600, st.rightPanelWidth)));
          if (typeof st.rightPanelHeight === "number") setRightPanelHeight(Math.max(160, Math.min(480, st.rightPanelHeight)));
          if (["left", "right", "bottom"].includes(st.rightPanelDock)) setRightPanelDock(st.rightPanelDock);
          if (st.rightPanelTab === "sftp") setRightPanelTab(st.rightPanelTab);
        }
      } catch { /* defaults */ }
      if (!cancelled) setLayoutLoaded(true);
    })();
    return () => { cancelled = true; };
  }, [startup?.window_id]);

  useEffect(() => {
    if (!layoutLoaded) return;
    const wid = startupRef.current?.window_id || "main-1";
    const tmr = window.setTimeout(() => {
      void ipcRequest("config.window_states.set", {
        windowId: wid,
        state: {
          rightPanelVisible,
          rightPanelWidth: Math.round(rightPanelWidth),
          rightPanelHeight: Math.round(rightPanelHeight),
          rightPanelDock,
          rightPanelTab,
        },
      }).catch(() => {});
    }, 300);
    return () => window.clearTimeout(tmr);
  }, [layoutLoaded, rightPanelVisible, rightPanelWidth, rightPanelHeight, rightPanelDock, rightPanelTab]);

  const resetLayout = () => {
    setToolWindow(null);
    setRightPanelVisible(false);
    setRightPanelWidth(340);
    setRightPanelHeight(260);
    setRightPanelDock("right");
    setRightPanelTab("sftp");
  };

  const startDockResize = (e: React.MouseEvent) => {
    e.preventDefault();
    if (rightPanelDock === "bottom") {
      const startY = e.clientY;
      const startH = rightPanelHeight;
      const move = (ev: MouseEvent) => setRightPanelHeight(Math.max(160, Math.min(480, startH - (ev.clientY - startY))));
      const up = () => { window.removeEventListener("mousemove", move); window.removeEventListener("mouseup", up); };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
      return;
    }
    const startX = e.clientX;
    const startW = rightPanelWidth;
    const dir = rightPanelDock === "left" ? 1 : -1;
    const move = (ev: MouseEvent) => setRightPanelWidth(Math.max(260, Math.min(600, startW + dir * (ev.clientX - startX))));
    const up = () => { window.removeEventListener("mousemove", move); window.removeEventListener("mouseup", up); };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // ---------- derived lists ----------
  const themeOptions = useMemo(() => {
    const opts = Object.entries(TERMINAL_THEMES).map(([id, v]) => ({ value: id, label: v.label }));
    for (const th of themes) opts.push({ value: th.id, label: th.name || th.id });
    return opts;
  }, [themes]);

  const folderOptions = useMemo(() => {
    const sorted = [...folders].sort((a, b) => Number(Boolean(b.isDefault)) - Number(Boolean(a.isDefault)));
    return sorted.map((f) => ({ value: f.id, label: f.isDefault ? t(`${f.name}（默认）`, `${f.name} (default)`) : f.name }));
  }, [folders, lang, t]);

  const methodOptions = ["password", "keyboard-interactive", "publickey", "agent", "cert"].map((m) => ({
    value: m,
    label: t(METHOD_LABELS[m][0], METHOD_LABELS[m][1]),
  }));

  const filteredProfiles = useMemo(() => {
    const q = treeFilter.trim().toLowerCase();
    if (!q) return profiles;
    return profiles.filter((p) => {
      const conn = p.connection || {};
      return (
        String(p.name || "").toLowerCase().includes(q) ||
        String(conn.host || "").toLowerCase().includes(q) ||
        String(conn.user || "").toLowerCase().includes(q)
      );
    });
  }, [profiles, treeFilter]);

  const profilesByFolder = useMemo(() => {
    const map = new Map<string, any[]>();
    for (const p of filteredProfiles) {
      const fid = p.folderId || "";
      if (!map.has(fid)) map.set(fid, []);
      map.get(fid)!.push(p);
    }
    for (const arr of map.values()) arr.sort((a, b) => (a.sortOrder ?? 0) - (b.sortOrder ?? 0) || String(a.name).localeCompare(String(b.name)));
    return map;
  }, [filteredProfiles]);

  const countFolderProfiles = (folderId: string): number => {
    const direct = (profilesByFolder.get(folderId) || []).length;
    const nested = folders.filter((f) => (f.parentId || "") === folderId).reduce((sum, f) => sum + countFolderProfiles(f.id), 0);
    return direct + nested;
  };

  const toggleFolder = (id: string) => {
    setCollapsedFolders((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const renderProfileRow = (p: any) => {
    const conn = p.connection || {};
    const sub = p.kind === "local" ? t("本地", "Local") : `${conn.user || ""}@${conn.host || ""}${conn.port && conn.port !== 22 ? ":" + conn.port : ""}`;
    return (
      <div
        key={p.id}
        className={`profile-row ptree-profile${selectedProfileId === p.id ? " selected" : ""}`}
        tabIndex={0}
        draggable
        onDragStart={(e) => e.dataTransfer.setData("application/x-rshell-item", JSON.stringify({ type: "profile", id: p.id }))}
        onClick={() => setSelectedProfileId(p.id)}
        onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); void connectProfile(p); } }}
        onDoubleClick={(e) => { e.preventDefault(); e.stopPropagation(); void connectProfile(p); }}
      >
        <span className="ptree-node-icon">{p.kind === "local" ? "▣" : "◈"}</span>
        <div className="profile-main">
          <span className="profile-name">{p.name}</span>
          <span className="profile-sub">{sub}</span>
        </div>
        <Dropdown
          trigger={["click"]}
          menu={{
            items: [
              { key: "connect", label: t("连接", "Connect") },
              { key: "edit", label: t("编辑", "Edit") },
              { key: "duplicate", label: t("复制", "Duplicate") },
              { type: "divider" },
              { key: "delete", label: t("删除", "Delete"), danger: true },
            ],
            onClick: ({ key, domEvent }) => {
              domEvent.stopPropagation();
              if (key === "connect") void connectProfile(p);
              else if (key === "edit") openProfileEditor(p);
              else if (key === "duplicate") void duplicateProfile(p);
              else if (key === "delete") deleteProfile(p);
            },
          }}
        >
          <Button size="small" type="text" onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>⋯</Button>
        </Dropdown>
      </div>
    );
  };

  const renderFolderNode = (folder: FolderRec): React.ReactNode => {
    const isDefault = Boolean(folder.isDefault);
    const children = folders.filter((f) => (f.parentId || "") === folder.id);
    const ps = [...(profilesByFolder.get(folder.id) || []), ...(isDefault ? (profilesByFolder.get("") || []) : [])];
    const total = countFolderProfiles(folder.id);
    const collapsed = collapsedFolders.has(folder.id) && !treeFilter.trim();
    const menuItems: any[] = [
      { key: "newProfile", label: t("新建会话", "New session") },
      { key: "newFolder", label: t("新建子文件夹", "New subfolder") },
    ];
    if (!isDefault) {
      menuItems.push({ type: "divider" });
      menuItems.push({ key: "rename", label: t("重命名", "Rename") });
      menuItems.push({ key: "delete", label: t("删除", "Delete"), danger: true });
    }
    return (
      <div key={folder.id} className={`profile-group ptree-group${isDefault ? " ptree-default-group" : ""}`}>
        <div
          className={`profile-folder ptree-folder-row${isDefault ? " is-default" : ""}`}
          draggable={!isDefault}
          onDragStart={(e) => {
            if (isDefault) { e.preventDefault(); return; }
            e.dataTransfer.setData("application/x-rshell-item", JSON.stringify({ type: "folder", id: folder.id }));
          }}
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => {
            e.preventDefault();
            try {
              const d = JSON.parse(e.dataTransfer.getData("application/x-rshell-item") || "{}");
              if (d.id && d.id !== folder.id) void moveItemToFolder(d.type, d.id, folder.id);
            } catch { /* ignore */ }
          }}
          onClick={() => toggleFolder(folder.id)}
        >
          <button
            type="button"
            className="ptree-caret"
            aria-label={collapsed ? t("展开文件夹", "Expand folder") : t("折叠文件夹", "Collapse folder")}
            onClick={(e) => { e.stopPropagation(); toggleFolder(folder.id); }}
          >
            {collapsed ? "▸" : "▾"}
          </button>
          <span className="ptree-node-icon">{isDefault ? "🏠" : "📁"}</span>
          <span className="ptree-folder-name">{folder.name}</span>
          {isDefault && <span className="ptree-default-badge">{t("默认", "default")}</span>}
          {total > 0 && <span className="ptree-count">{total}</span>}
          <Dropdown
            trigger={["click"]}
            menu={{
              items: menuItems,
              onClick: ({ key, domEvent }) => {
                domEvent.stopPropagation();
                if (key === "newProfile") openProfileEditor(undefined, folder.id);
                else if (key === "newFolder") setFolderModal({ mode: "create", parentId: folder.id, name: "" });
                else if (key === "rename" && !isDefault) setFolderModal({ mode: "rename", id: folder.id, name: folder.name });
                else if (key === "delete" && !isDefault) deleteFolder(folder);
              },
            }}
          >
            <Button size="small" type="text" onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>⋯</Button>
          </Dropdown>
        </div>
        {!collapsed && (
          <div className="profile-folder-children ptree-children">
            {children.map((c) => renderFolderNode(c))}
            {ps.map((p) => renderProfileRow(p))}
          </div>
        )}
      </div>
    );
  };

  const rootFolders = folders.filter((f) => !f.parentId || !folders.some((x) => x.id === f.parentId));

  const activeSize = (() => {
    const term = activeTab ? terminalsRef.current.get(activeTab.id)?.term : undefined;
    return { cols: term?.cols || activeTab?.info?.cols || 0, rows: term?.rows || activeTab?.info?.rows || 0 };
  })();
  const activeEncoding = activeTab?.connectParams?.encoding || settings["terminal.default_encoding"] || "utf-8";
  const toolWindowTitles: Record<ToolWindowKey, string> = {
    sessions: t("会话管理", "Session Manager"),
    keys: t("密钥管理", "Key Management"),
    hosts: t("主机密钥", "Known Hosts"),
    settings: t("设置", "Settings"),
  };
  const toolWindowSizes: Record<ToolWindowKey, { width: number; height: number }> = {
    sessions: { width: 760, height: 620 },
    keys: { width: 760, height: 600 },
    hosts: { width: 760, height: 600 },
    settings: { width: 760, height: 660 },
  };

  // ---------- sync input / batch send / pane arrangement ----------
  const toggleSyncInput = useCallback(() => {
    if (syncInputEnabled) {
      setSyncInputEnabled(false);
      msg.info(tt("同步输入已关闭", "Sync input disabled"));
      return;
    }
    const connected = tabsRef.current.filter((t) => t.sessionId && t.status === "connected");
    if (connected.length < 2) {
      msg.warning(tt("至少需要两个已连接的会话才能开启同步输入", "At least two connected sessions are required for sync input"));
      return;
    }
    const connectedIds = connected.map((t) => t.id);
    let nextTargets = syncTargetIds.filter((id) => connectedIds.includes(id));
    if (!nextTargets.some((id) => id !== activeIdRef.current)) nextTargets = connectedIds;
    setSyncTargetIds(nextTargets);
    setSyncInputEnabled(true);
    msg.success(tt(
      `同步输入已开启（${nextTargets.filter((id) => id !== activeIdRef.current).length} 个目标）`,
      `Sync input enabled (${nextTargets.filter((id) => id !== activeIdRef.current).length} targets)`,
    ));
  }, [msg, syncInputEnabled, syncTargetIds, tt]);

  const openBatchSend = useCallback(() => {
    const connected = tabsRef.current.filter((t) => t.sessionId && t.status === "connected");
    if (!connected.length) {
      msg.warning(tt("当前没有已连接的会话", "No connected sessions"));
      return;
    }
    setBatchTargetIds(connected.map((t) => t.id));
    setBatchText("");
    setBatchAutoEnter(true);
    setBatchOpen(true);
  }, [msg, tt]);

  const submitBatchSend = useCallback(() => {
    const connectedMap = new Map(
      tabsRef.current.filter((t) => t.sessionId && t.status === "connected").map((t) => [t.id, t]),
    );
    const targets = [...new Set(batchTargetIds)].map((id) => connectedMap.get(id)).filter(Boolean) as TabMeta[];
    if (!targets.length) {
      msg.warning(tt("请至少选择一个已连接的会话", "Select at least one connected session"));
      return;
    }
    let payload = batchText.replace(/\r?\n/g, "\r");
    if (batchAutoEnter && !payload.endsWith("\r")) payload += "\r";
    if (!payload) {
      msg.warning(tt("请输入要发送的内容", "Enter text to send"));
      return;
    }
    for (const tab of targets) {
      if (tab.sessionId) sendInput(tab.sessionId, payload);
    }
    setBatchOpen(false);
    msg.success(tt(`已向 ${targets.length} 个会话发送`, `Sent to ${targets.length} sessions`));
  }, [batchAutoEnter, batchTargetIds, batchText, msg, sendInput, tt]);

  const applyPaneLayout = useCallback((layout: "vertical" | "horizontal" | "tile" | "merge") => {
    if (layout === "merge") {
      if (paneLayout === "single" || tabsRef.current.length <= 1) {
        msg.info(tt("当前已是单视图，无需合并", "Already in single view"));
        return;
      }
      setPaneLayout("single");
      msg.success(tt("已合并所有排列，全部会话保留在标签栏", "Merged all panes; all sessions remain open in tabs"));
      return;
    }
    if (tabsRef.current.length < 2) {
      msg.info(tt("至少需要两个会话标签才能分屏排列", "At least two session tabs are required for pane layout"));
      return;
    }
    setPaneLayout(layout);
  }, [msg, paneLayout, tt]);

  const paneLayoutMenuItems: any[] = useMemo(() => [
    { key: "vertical", label: t("垂直排列", "Tile Vertically") },
    { key: "horizontal", label: t("水平排列", "Tile Horizontally") },
    { key: "tile", label: t("瓷砖排列", "Tile") },
    { type: "divider" },
    { key: "merge", label: t("合并所有排列", "Merge All") },
  ], [t]);

  // ---------- menu ----------
  const menuItems: any[] = [
    { key: "nav-sessions", label: t("会话", "Sessions") },
    { key: "nav-keys", label: t("密钥", "Keys") },
    { key: "nav-hosts", label: t("主机", "Hosts") },
    { key: "nav-settings", label: t("设置", "Settings") },
    { key: "newWindow", label: t("新窗口", "New Window") },
    {
      key: "file",
      label: t("文件", "File"),
      children: [
        { key: "quick", label: t("快速连接…", "Quick Connect…") },
        { key: "newProfile", label: t("新建会话…", "New Session…") },
        { key: "newFolder", label: t("新建文件夹…", "New Folder…") },
        { key: "local", label: t("本地终端…", "Local Terminal…") },
        { key: "importXshell", label: t("导入 Xshell 会话…", "Import Xshell Sessions…") },
        { type: "divider" },
        { key: "newWindowFile", label: t("新建主窗口", "New Main Window") },
        { type: "divider" },
        { key: "exit", label: t("退出", "Exit") },
      ],
    },
    {
      key: "view",
      label: t("视图", "View"),
      children: [
        { key: "toggleRightPanel", label: t("显示/隐藏工具面板", "Toggle Tools Panel") },
        { key: "resetLayout", label: t("重置布局", "Reset Layout") },
        { key: "search", label: t("搜索终端", "Find in Terminal") },
        { type: "divider" },
        { key: "lang-zh", label: "简体中文" },
        { key: "lang-en", label: "English" },
        { type: "divider" },
        { key: "theme-system", label: t("主题：跟随系统", "Theme: System") },
        { key: "theme-dark", label: t("主题：深色", "Theme: Dark") },
        { key: "theme-light", label: t("主题：浅色", "Theme: Light") },
      ],
    },
    {
      key: "window",
      label: t("窗口", "Window"),
      children: [
        { key: "paneVertical", label: t("垂直排列", "Tile Vertically") },
        { key: "paneHorizontal", label: t("水平排列", "Tile Horizontally") },
        { key: "paneTile", label: t("瓷砖排列", "Tile") },
        { type: "divider" },
        { key: "paneMerge", label: t("合并所有排列", "Merge All") },
      ],
    },
    {
      key: "tools",
      label: t("工具", "Tools"),
      children: [
        { key: "keys", label: t("密钥管理", "Key Management") },
        { key: "hosts", label: t("主机密钥", "Known Hosts") },
        { key: "settings", label: t("设置", "Settings") },
        { key: "themes", label: t("配色方案", "Color Schemes") },
        { type: "divider" },
        { key: "highlightRules", label: t("高亮规则", "Highlight Rules") },
        { key: "triggerRules", label: t("触发规则", "Trigger Rules") },
        { key: "lockSettings", label: t("工作区锁定设置", "Workspace Lock Settings") },
        { key: "lockNow", label: t("立即锁定工作区", "Lock Workspace Now") },
        { type: "divider" },
      ],
    },
    {
      key: "help",
      label: t("帮助", "Help"),
      children: [{ key: "about", label: t("关于 RShell", "About RShell") }],
    },
  ];

  const onMenuClick = async ({ key }: { key: string }) => {
    switch (key) {
      case "nav-sessions": setToolWindow("sessions"); break;
      case "nav-keys": setToolWindow("keys"); break;
      case "nav-hosts": setToolWindow("hosts"); break;
      case "nav-settings": setToolWindow("settings"); break;
      case "quick": setQuickOpen(true); break;
      case "newProfile": openProfileEditor(); break;
      case "newFolder": setFolderModal({ mode: "create", parentId: null, name: "" }); break;
      case "local": setLocalOpen(true); break;
      case "importXshell": setImportOpen(true); break;
      case "newWindow":
      case "newWindowFile": await openNewMainWindow().catch((e) => msg.error(toErr(e).message)); break;
      case "paneVertical": applyPaneLayout("vertical"); break;
      case "paneHorizontal": applyPaneLayout("horizontal"); break;
      case "paneTile": applyPaneLayout("tile"); break;
      case "paneMerge": applyPaneLayout("merge"); break;
      case "exit": await requestExit(); break;
      case "toggleRightPanel": setRightPanelVisible((v) => !v); break;
      case "resetLayout": resetLayout(); break;
      case "search": setShowSearch(true); setTimeout(() => searchInputRef.current?.focus?.(), 30); break;
      case "lang-zh": await saveSettingValues({ "ui.language": "zh-CN" }); break;
      case "lang-en": await saveSettingValues({ "ui.language": "en-US" }); break;
      case "theme-system": await saveSettingValues({ "ui.theme_mode": "system" }); break;
      case "theme-dark": await saveSettingValues({ "ui.theme_mode": "dark" }); break;
      case "theme-light": await saveSettingValues({ "ui.theme_mode": "light" }); break;
      case "keys": setToolWindow("keys"); break;
      case "hosts": setToolWindow("hosts"); break;
      case "settings": setToolWindow("settings"); break;
      case "themes": setToolWindow("settings"); break;
      case "highlightRules": setRulesModal({ open: true, kind: "highlight" }); break;
      case "triggerRules": setRulesModal({ open: true, kind: "trigger" }); break;
      case "lockSettings": setLockSettingsOpen(true); break;
      case "lockNow":
        try {
          const r = await ipcRequest<any>("lock.lock");
          setLockState({ locked: !!r?.locked, has_master_password: !!r?.has_master_password, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
        } catch (e) { msg.error(`${toErr(e).code}: ${toErr(e).message}`); }
        break;
      case "about": setAboutOpen(true); break;
      default: break;
    }
  };

  // ---------- sidebar render ----------
  const renderSessionsTab = () => (
    <div className="sidebar-pane">
      <Space wrap style={{ marginBottom: 8 }}>
        <Button size="small" type="primary" onClick={() => setQuickOpen(true)}>{t("快速连接", "Quick Connect")}</Button>
        <Button size="small" onClick={() => openProfileEditor()}>{t("新建会话", "New Session")}</Button>
        <Button size="small" onClick={() => setLocalOpen(true)}>{t("本地终端", "Local Terminal")}</Button>
      </Space>
      <Input.Search
        size="small"
        allowClear
        placeholder={t("搜索会话", "Search sessions")}
        value={treeFilter}
        onChange={(e) => setTreeFilter(e.target.value)}
        style={{ marginBottom: 8 }}
      />
      <div className="profile-tree-scroll">
        {rootFolders.map((f) => renderFolderNode(f))}
        {folders.length === 0 && profiles.length === 0 && (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无会话配置", "No session profiles yet")} />
        )}
      </div>
    </div>
  );

  const renderKeysTab = () => (
    <div className="sidebar-pane">
      <Space wrap style={{ marginBottom: 8 }}>
        <Button size="small" type="primary" onClick={() => { keyGenForm.resetFields(); keyGenForm.setFieldsValue({ algorithm: "ed25519" }); setKeyGenOpen(true); }}>{t("生成", "Generate")}</Button>
        <Button size="small" onClick={() => { keyImportForm.resetFields(); setKeyImportOpen(true); }}>{t("导入", "Import")}</Button>
      </Space>
      {keysList.length === 0 && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无密钥", "No keys")} />}
      {keysList.map((k) => (
        <div key={k.id} className="profile-row key-row">
          <div className="profile-main">
            <span className="profile-name">{k.name} <Tag style={{ marginInlineStart: 4 }}>{k.algorithm}</Tag></span>
            <span className="profile-sub" title={k.fingerprint_sha256}>{k.fingerprint_sha256}</span>
            {k.has_passphrase && <span className="profile-sub">{t("已加密", "Encrypted")}</span>}
          </div>
          <Dropdown
            trigger={["click"]}
            menu={{
              items: [
                { key: "export", label: t("导出公钥", "Export public key") },
                { key: "copy", label: t("复制公钥", "Copy public key") },
                { key: "pass", label: t("修改口令", "Change passphrase") },
                { key: "rename", label: t("重命名", "Rename") },
                { type: "divider" },
                { key: "delete", label: t("删除", "Delete"), danger: true },
              ],
              onClick: async ({ key }) => {
                if (key === "export") {
                  const r = await exportPublicKey(k);
                  if (r) setKeyExport({ key: k, publicKey: r.public_key, savePath: "" });
                } else if (key === "copy") {
                  try {
                    await writeText(k.public_key);
                    msg.success(t("公钥已复制", "Public key copied"));
                  } catch (e) { msg.error(String(e)); }
                } else if (key === "pass") {
                  setKeyPassModal({ key: k, oldPass: "", newPass: "" });
                } else if (key === "rename") {
                  setKeyRenameModal({ key: k, name: k.name });
                } else if (key === "delete") {
                  deleteKey(k);
                }
              },
            }}
          >
            <Button size="small" type="text">⋯</Button>
          </Dropdown>
        </div>
      ))}
    </div>
  );

  const renderHostsTab = () => (
    <div className="sidebar-pane">
      <Input
        size="small"
        placeholder={t("known_hosts 路径（留空用默认）", "known_hosts path (optional)")}
        value={hostImportPath}
        onChange={(e) => setHostImportPath(e.target.value)}
        style={{ marginBottom: 4 }}
      />
      <Button size="small" onClick={() => void submitHostImport()} style={{ marginBottom: 8 }}>{t("导入 known_hosts", "Import known_hosts")}</Button>
      <Input
        size="small"
        placeholder={t("导出路径", "Export path")}
        value={hostExportPath}
        onChange={(e) => setHostExportPath(e.target.value)}
        style={{ marginBottom: 4 }}
      />
      <Button size="small" onClick={() => void submitHostExport()} style={{ marginBottom: 8 }}>{t("导出 known_hosts", "Export known_hosts")}</Button>
      {knownHosts.length === 0 && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无主机密钥记录", "No known host keys")} />}
      {knownHosts.map((h: any) => (
        <div key={`${h.id || h.host_key + h.key_type}`} className="profile-row">
          <div className="profile-main">
            <span className="profile-name">{h.host_key} <Tag>{h.key_type}</Tag></span>
            <span className="profile-sub">{h.fingerprint_sha256}</span>
            <span className="profile-sub">{t("来源", "Source")}: {h.source || "-"} · {formatTime(h.added_at)}</span>
          </div>
          <Button size="small" type="text" danger onClick={() => deleteKnownHost(h)}>✕</Button>
        </div>
      ))}
    </div>
  );

  const settingFields: Array<{ key: string; zh: string; en: string; type: "select" | "number" | "switch" | "text" | "textarea"; options?: { value: any; label: string }[]; min?: number; max?: number }> = [
    { key: "ui.theme_mode", zh: "界面主题", en: "Interface theme", type: "select", options: [
      { value: "system", label: t("跟随系统", "System") },
      { value: "dark", label: t("深色", "Dark") },
      { value: "light", label: t("浅色", "Light") },
    ] },
    { key: "ui.language", zh: "语言", en: "Language", type: "select", options: [
      { value: "zh-CN", label: "简体中文" },
      { value: "en-US", label: "English" },
    ] },
    { key: "ui.close_to_tray", zh: "关闭主窗口时最小化到托盘", en: "Close main window to tray", type: "switch" },
    { key: "terminal.default_encoding", zh: "默认编码", en: "Default encoding", type: "select", options: ENCODINGS.map((e) => ({ value: e, label: e.toUpperCase() })) },
    { key: "terminal.theme", zh: "终端配色方案", en: "Terminal color scheme", type: "select", options: themeOptions },
    { key: "terminal.font_family", zh: "字体族", en: "Font family", type: "text" },
    { key: "terminal.font_size", zh: "字号", en: "Font size", type: "number", min: 6, max: 72 },
    { key: "terminal.line_height", zh: "行高", en: "Line height", type: "number", min: 0.8, max: 3 },
    { key: "terminal.scrollback", zh: "回滚行数", en: "Scrollback lines", type: "number", min: 0, max: 200000 },
    { key: "terminal.font_weight_bold", zh: "粗体", en: "Bold weight", type: "select", options: [
      { value: "bold", label: t("粗体", "Bold") },
      { value: "normal", label: t("常规", "Normal") },
    ] },
    { key: "terminal.cursor_style", zh: "光标样式", en: "Cursor style", type: "select", options: CURSOR_STYLES.map((c) => ({ value: c, label: c })) },
    { key: "terminal.cursor_blink", zh: "光标闪烁", en: "Cursor blink", type: "switch" },
    { key: "terminal.copy_on_select", zh: "选中即复制", en: "Copy on select", type: "switch" },
    { key: "terminal.paste_multiline_confirm", zh: "多行粘贴确认", en: "Confirm multi-line paste", type: "switch" },
    { key: "terminal.right_click", zh: "右键行为", en: "Right click behavior", type: "select", options: [
      { value: "copy_paste", label: t("有选区复制，否则粘贴", "Copy selection or paste") },
      { value: "menu", label: t("显示菜单", "Show menu") },
    ] },
    { key: "local.shell", zh: "默认本地 Shell", en: "Default local shell", type: "select", options: [
      { value: "powershell", label: "PowerShell" },
      { value: "cmd", label: "cmd" },
      { value: "wsl", label: "WSL" },
    ] },
    { key: "local.cwd", zh: "本地终端起始目录", en: "Local start directory", type: "text" },
    { key: "logging.enabled", zh: "启用会话日志（M3）", en: "Enable session logging (M3)", type: "switch" },
    { key: "logging.directory", zh: "日志目录（M3）", en: "Log directory (M3)", type: "text" },
  ];

  const renderSettingsTab = () => (
    <div className="sidebar-pane">
      <div className="sidebar-row-between" style={{ marginBottom: 8 }}>
        <Text strong>{t("设置", "Settings")}</Text>
        <Button size="small" type="primary" onClick={async () => {
          const updates: Record<string, any> = {};
          for (const f of settingFields) {
            const v = settingsDraft[f.key];
            if (v !== undefined) updates[f.key] = v;
          }
          if (await saveSettingValues(updates)) msg.success(t("设置已保存", "Settings saved"));
        }}>{t("保存设置", "Save settings")}</Button>
      </div>
      {settingFields.map((f) => {
        const val = settingsDraft[f.key] ?? settings[f.key];
        return (
          <div className="setting-row" key={f.key}>
            <span className="setting-label">{t(f.zh, f.en)}</span>
            <div className="setting-control">
              {f.type === "switch" && (
                <Switch size="small" checked={val !== false && val !== "false"} onChange={(checked) => setSettingsDraft((d) => ({ ...d, [f.key]: checked }))} />
              )}
              {f.type === "select" && (
                <Select
                  size="small"
                  style={{ width: "100%" }}
                  value={val}
                  options={f.options}
                  onChange={(v) => setSettingsDraft((d) => ({ ...d, [f.key]: v }))}
                  showSearch
                />
              )}
              {f.type === "number" && (
                <InputNumber
                  size="small"
                  style={{ width: "100%" }}
                  value={typeof val === "number" ? val : Number(val)}
                  min={f.min}
                  max={f.max}
                  onChange={(v) => setSettingsDraft((d) => ({ ...d, [f.key]: v ?? 0 }))}
                />
              )}
              {f.type === "text" && (
                <Input size="small" value={val ?? ""} onChange={(e) => setSettingsDraft((d) => ({ ...d, [f.key]: e.target.value }))} />
              )}
            </div>
          </div>
        );
      })}
      <Divider style={{ margin: "10px 0" }} />
      <div className="sidebar-row-between">
        <Text style={{ fontSize: 12 }}>{t("自定义配色方案", "Custom color schemes")}</Text>
        <Button size="small" onClick={() => { themeForm.resetFields(); themeForm.setFieldsValue({ dark: true }); setCustomThemeOpen(true); }}>{t("新增", "Add")}</Button>
      </div>
      {themes.length === 0 && <Text type="secondary" style={{ fontSize: 12 }}>{t("尚无自定义主题", "No custom themes")}</Text>}
      {themes.map((th) => (
        <div key={th.id} className="profile-row">
          <span className="profile-name">{th.name}</span>
          <Button size="small" type="text" danger onClick={() => void deleteCustomTheme(th.id)}>✕</Button>
        </div>
      ))}
    </div>
  );

  // ---------- stage & tab items ----------
  const buildTabMenuItems = (tab: TabMeta): any[] => {
    const connected = Boolean(tab.sessionId) && tab.status !== "disconnected" && tab.status !== "error";
    const items: any[] = [];
    if (connected) items.push({ key: "disconnect", label: t("断开连接", "Disconnect") });
    if (tab.connectParams) items.push({ key: "reconnect", label: t("重连", "Reconnect") });
    if (tab.connectParams) items.push({ key: "duplicate", label: t("复制会话", "Duplicate session") });
    if (tab.status === "connected" && tab.connectParams && !tab.connectParams.profile_id) items.push({ key: "save", label: t("保存为会话", "Save as session") });
    if (tab.sessionId) items.push({ key: "detach", label: t("分离到新窗口", "Detach to new window") });
    if (tabs.length > 1) items.push({ key: "closeOthers", label: t("关闭其他标签", "Close other tabs") });
    const idx = tabs.findIndex((t) => t.id === tab.id);
    if (idx >= 0 && idx < tabs.length - 1) items.push({ key: "closeRight", label: t("关闭右侧标签", "Close tabs to the right") });
    items.push({
      key: "paneLayout",
      label: t("会话排列", "Pane Layout"),
      children: [
        { key: "paneVertical", label: t("垂直排列", "Tile Vertically") },
        { key: "paneHorizontal", label: t("水平排列", "Tile Horizontally") },
        { key: "paneTile", label: t("瓷砖排列", "Tile") },
        { type: "divider" },
        { key: "paneMerge", label: t("合并所有排列", "Merge All") },
      ],
    });
    items.push({ type: "divider" });
    items.push({ key: "close", label: t("关闭标签", "Close tab"), danger: true });
    return items;
  };

  const reorderTab = useCallback((fromId: string, toId: string) => {
    if (fromId === toId) return;
    setTabs((prev) => {
      const from = prev.findIndex((t) => t.id === fromId);
      const to = prev.findIndex((t) => t.id === toId);
      if (from < 0 || to < 0 || from === to) return prev;
      const next = [...prev];
      const [moved] = next.splice(from, 1);
      next.splice(to, 0, moved);
      return next;
    });
  }, []);

  const handleTabMenu = (tabId: string, key: string) => {
    if (key === "paneVertical") applyPaneLayout("vertical");
    else if (key === "paneHorizontal") applyPaneLayout("horizontal");
    else if (key === "paneTile") applyPaneLayout("tile");
    else if (key === "paneMerge") applyPaneLayout("merge");
    else if (key === "disconnect") void disconnectTab(tabId);
    else if (key === "reconnect") void reconnectTab(tabId);
    else if (key === "duplicate") void duplicateTab(tabId);
    else if (key === "detach") {
      const target = tabsRef.current.find((t) => t.id === tabId);
      if (target?.sessionId) {
        void detachSessionWindow(target.sessionId)
          .then(() => msg.info(t("正在新窗口中打开会话…", "Opening session in a new window…")))
          .catch((e) => msg.error(toErr(e).message));
      }
    } else if (key === "save") { openSaveProfile(tabId); }
    else if (key === "close") closeTab(tabId);
    else if (key === "closeOthers") {
      for (const other of [...tabsRef.current]) {
        if (other.id !== tabId) closeTab(other.id);
      }
    } else if (key === "closeRight") {
      const idx = tabsRef.current.findIndex((t) => t.id === tabId);
      if (idx >= 0) {
        for (const other of [...tabsRef.current].slice(idx + 1)) closeTab(other.id);
      }
    }
  };

  // ---------- 长按拖拽：同窗重排/分屏、跨窗口加入/排列、拖出新建窗口 ----------
  const computeTabDropTarget = (x: number, y: number, sourceTabId: string | null): TabDropTarget | null => {
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
    if (x < 0 || y < 0 || x > window.innerWidth || y > window.innerHeight) return null;
    const elAt = document.elementFromPoint(x, y) as HTMLElement | null;
    if (!elAt) return null;
    let tabEl = elAt.closest(".main-tab-label[data-tab-id], .main-pane-titlebar[data-tab-id]") as HTMLElement | null;
    if (!tabEl) {
      const antTab = elAt.closest(".ant-tabs-tab") as HTMLElement | null;
      if (antTab) tabEl = antTab.querySelector(".main-tab-label[data-tab-id]") as HTMLElement | null;
    }
    if (tabEl) {
      const tabId = tabEl.getAttribute("data-tab-id") || "";
      if (!tabId || (sourceTabId && tabId === sourceTabId)) return null;
      const r = tabEl.getBoundingClientRect();
      const rect = { left: r.left, top: r.top, width: r.width, height: r.height };
      return { kind: "tab", tabId, edge: detectTabDropEdge(rect, x, y), rect };
    }
    const tabsBar = elAt.closest(".main-tabs") as HTMLElement | null;
    if (tabsBar) {
      const barRect = tabsBar.getBoundingClientRect();
      const labels = Array.from(document.querySelectorAll(".main-tabs .main-tab-label[data-tab-id]")) as HTMLElement[];
      let insertBeforeId: string | null = null;
      let markerX = barRect.left + 8;
      let found = false;
      for (const lbl of labels) {
        const id = lbl.getAttribute("data-tab-id") || "";
        if (!id || id === sourceTabId) continue;
        const r = lbl.getBoundingClientRect();
        if (x < r.left + r.width / 2) {
          insertBeforeId = id;
          markerX = r.left - 2;
          found = true;
          break;
        }
        markerX = r.right + 2;
      }
      if (!found) {
        const others = labels.filter((l) => {
          const id = l.getAttribute("data-tab-id") || "";
          return Boolean(id) && id !== sourceTabId;
        });
        const last = others[others.length - 1];
        markerX = last ? last.getBoundingClientRect().right + 2 : barRect.left + 8;
      }
      return {
        kind: "tabsBar",
        insertBeforeId,
        markerX,
        rect: { left: barRect.left, top: barRect.top, width: barRect.width, height: barRect.height },
      };
    }
    const pane = elAt.closest(".main-tab-pane") as HTMLElement | null;
    if (pane) {
      const host = (pane.querySelector(".main-term-host") || pane) as HTMLElement;
      const r = host.getBoundingClientRect();
      return { kind: "terminal", rect: { left: r.left, top: r.top, width: r.width, height: r.height } };
    }
    return null;
  };

  const performLocalDrop = (target: TabDropTarget | null, sourceId: string) => {
    if (!target || target.kind === "terminal") return;
    if (target.kind === "tab") {
      if (target.tabId === sourceId) return;
      if (target.edge === "center") {
        setTabs((prev) => reorderTabsArray(prev, sourceId, target.tabId));
        setActiveId(sourceId);
        return;
      }
      const layout: PaneLayout = target.edge === "top" || target.edge === "bottom" ? "horizontal" : "vertical";
      const before = target.edge === "top" || target.edge === "left";
      setTabs((prev) => moveTabAdjacentInList(prev, sourceId, target.tabId, before));
      if (tabsRef.current.length >= 2) setPaneLayout(layout);
      setActiveId(sourceId);
      return;
    }
    if (target.kind === "tabsBar") {
      setTabs((prev) => {
        const source = prev.find((t) => t.id === sourceId);
        if (!source) return prev;
        const without = prev.filter((t) => t.id !== sourceId);
        if (target.insertBeforeId) {
          const idx = without.findIndex((t) => t.id === target.insertBeforeId);
          if (idx >= 0) {
            const next = [...without];
            next.splice(idx, 0, source);
            return next;
          }
        }
        return [...without, source];
      });
      setActiveId(sourceId);
    }
  };

  const notifyHoverLeave = (sourceWindowId: string, targetWindowId: string | null, sessionId: string | null) => {
    if (!targetWindowId || !sourceWindowId) return;
    void ipcRequest("ui.drag_hover", {
      target_window_id: targetWindowId,
      source_window_id: sourceWindowId,
      session_id: sessionId || "",
      x: 0,
      y: 0,
      active: false,
    }).catch(() => {});
  };

  const cleanupDragSession = (s: any, sendLeave = true) => {
    if (!s || s.finished) return;
    s.finished = true;
    if (s.pollTimer) {
      window.clearInterval(s.pollTimer);
      s.pollTimer = 0;
    }
    try { s.el?.releasePointerCapture?.(s.pointerId); } catch { /* ignore */ }
    try { s.cleanup?.(); } catch { /* ignore */ }
    document.body.classList.remove("tab-dragging");
    if (sendLeave && s.hoverTarget && s.hoverActive) notifyHoverLeave(s.sourceWindowId, s.hoverTarget, s.sessionId);
    if (dragSessionRef.current === s) dragSessionRef.current = null;
    setTabDragUi(null);
    setDropHint(null);
  };

  const cancelPendingPress = () => {
    const p = pendingDragRef.current;
    if (!p) return;
    pendingDragRef.current = null;
    window.clearTimeout(p.timer);
    try { p.cleanup?.(); } catch { /* ignore */ }
  };

  const cancelTabDrag = (s?: any) => {
    const d = s || dragSessionRef.current;
    if (!d) return;
    suppressTabClickUntilRef.current = Date.now() + 300;
    cleanupDragSession(d, true);
  };

  const screenToLocal = (sx: number, sy: number) => {
    const dpr = window.devicePixelRatio || 1;
    return { x: sx / dpr - window.screenX, y: sy / dpr - window.screenY };
  };

  const updateSourceHover = async (s: any, loc: any, probe: any) => {
    const targetWid: string | null = loc?.window_id || null;
    const self = !!targetWid && (targetWid === s.sourceWindowId || !!loc?.is_self);
    s.targetWindowId = targetWid;
    if (self) {
      if (s.hoverTarget && s.hoverActive) {
        notifyHoverLeave(s.sourceWindowId, s.hoverTarget, s.sessionId);
        s.hoverTarget = null;
        s.hoverActive = false;
      }
      const local = screenToLocal(Number(probe?.cursor_x) || 0, Number(probe?.cursor_y) || 0);
      const lx = local.x;
      const ly = local.y;
      const localTarget = computeTabDropTarget(Number.isFinite(lx) ? lx : s.lastClientX, Number.isFinite(ly) ? ly : s.lastClientY, s.tabId);
      s.localTarget = localTarget;
      setDropHint(hintFromDropTarget(localTarget));
      return;
    }
    s.localTarget = null;
    if (!targetWid) {
      if (s.hoverTarget && s.hoverActive) {
        notifyHoverLeave(s.sourceWindowId, s.hoverTarget, s.sessionId);
        s.hoverTarget = null;
        s.hoverActive = false;
      }
      setDropHint(null);
      return;
    }
    if (!s.sessionId) {
      if (s.hoverTarget && s.hoverActive) {
        notifyHoverLeave(s.sourceWindowId, s.hoverTarget, s.sessionId);
        s.hoverTarget = null;
        s.hoverActive = false;
      }
      setDropHint(null);
      return;
    }
    const now = Date.now();
    const x = Number(probe?.cursor_x) || 0;
    const y = Number(probe?.cursor_y) || 0;
    const changed = s.hoverTarget !== targetWid;
    const movedEnough = !s.lastHoverX && !s.lastHoverY ? true : Math.abs((s.lastHoverX || 0) - x) > 1.5 || Math.abs((s.lastHoverY || 0) - y) > 1.5;
    if (!changed && now - (s.lastHoverSentAt || 0) < 55 && !movedEnough) return;
    if (s.hoverTarget && s.hoverTarget !== targetWid && s.hoverActive) {
      notifyHoverLeave(s.sourceWindowId, s.hoverTarget, s.sessionId);
    }
    s.hoverTarget = targetWid;
    s.hoverActive = true;
    s.lastHoverX = x;
    s.lastHoverY = y;
    s.lastHoverSentAt = now;
    try {
      await ipcRequest("ui.drag_hover", {
        target_window_id: targetWid,
        source_window_id: s.sourceWindowId,
        session_id: s.sessionId,
        x,
        y,
        active: true,
      });
    } catch { /* target may have closed */ }
  };

  const finishTabDrag = async (s: any) => {
    if (!s || s.finished) return;
    const sourceWindowId = s.sourceWindowId as string;
    const sessionId = s.sessionId as string | null;
    const tabId = s.tabId as string;
    const prevHover = s.hoverTarget as string | null;
    const prevHoverActive = !!s.hoverActive;
    cleanupDragSession(s, false);
    if (prevHover && prevHoverActive) notifyHoverLeave(sourceWindowId, prevHover, sessionId);
    try {
      const probe = await dragProbe().catch(() => null);
      const loc = probe?.hwnd
        ? await ipcRequest<any>("ui.window_locate", {
            hwnd: probe.hwnd,
            cursor_x: probe.cursor_x,
            cursor_y: probe.cursor_y,
          }).catch(() => null)
        : null;
      const targetWid = loc?.window_id || null;
      if (!targetWid) {
        if (!sessionId) {
          msg.info(tt("该标签没有可移动的活动会话", "This tab has no active session to move"));
          return;
        }
        await detachSessionWindowAt(sessionId, Number(probe?.cursor_x || 0), Number(probe?.cursor_y || 0));
        return;
      }
      const isSelf = targetWid === sourceWindowId || !!loc?.is_self;
      if (isSelf) {
        const local = screenToLocal(Number(probe?.cursor_x) || 0, Number(probe?.cursor_y) || 0);
        const target = computeTabDropTarget(local.x, local.y, tabId);
        performLocalDrop(target, tabId);
        return;
      }
      if (!sessionId) {
        msg.warning(tt("仅可将有活动会话的标签拖到其他窗口", "Only tabs with an active session can be moved to another window"));
        return;
      }
      await ipcRequest("ui.drag_drop", {
        target_window_id: targetWid,
        source_window_id: sourceWindowId,
        session_id: sessionId,
        x: Number(probe?.cursor_x) || 0,
        y: Number(probe?.cursor_y) || 0,
      });
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const probeTabDrag = async (s?: any) => {
    const d = s || dragSessionRef.current;
    if (!d || d.finished || d.probeInFlight) return;
    const now = Date.now();
    if (!s && now - (d.lastProbeAt || 0) < 30) return;
    d.lastProbeAt = now;
    d.probeInFlight = true;
    try {
      const probe = await dragProbe();
      if (dragSessionRef.current !== d || d.finished) return;
      if (probe.button_down) d.sawButtonDown = true;
      else if (d.sawButtonDown) {
        d.probeInFlight = false;
        await finishTabDrag(d);
        return;
      }
      const loc = await ipcRequest<any>("ui.window_locate", {
        hwnd: probe.hwnd,
        cursor_x: probe.cursor_x,
        cursor_y: probe.cursor_y,
      }).catch(() => null);
      if (dragSessionRef.current !== d || d.finished) return;
      await updateSourceHover(d, loc, probe);
    } catch { /* ignore probe errors */ }
    finally {
      d.probeInFlight = false;
    }
  };

  const beginTabDrag = (p: any) => {
    if (pendingDragRef.current !== p) return;
    const tab = tabsRef.current.find((t) => t.id === p.tabId);
    if (!tab) {
      cancelPendingPress();
      return;
    }
    p.timer = 0;
    pendingDragRef.current = null;
    suppressTabClickUntilRef.current = Date.now() + 500;
    const sourceWindowId = startupRef.current?.window_id || "";
    const s: any = {
      tabId: tab.id,
      sessionId: tab.sessionId,
      title: tab.title,
      pointerId: p.pointerId,
      sourceWindowId,
      lastClientX: p.startX,
      lastClientY: p.startY,
      el: p.el,
      cleanup: p.cleanup,
      pollTimer: 0,
      probeInFlight: false,
      sawButtonDown: false,
      finished: false,
      hoverTarget: null,
      hoverActive: false,
      lastHoverSentAt: 0,
      lastHoverX: 0,
      lastHoverY: 0,
      targetWindowId: null,
      localTarget: null,
    };
    dragSessionRef.current = s;
    try { p.el.setPointerCapture?.(p.pointerId); } catch { /* ignore */ }
    document.body.classList.add("tab-dragging");
    setTabDragUi({ tabId: tab.id, title: tab.title, x: p.startX, y: p.startY });
    setDropHint(null);
    s.pollTimer = window.setInterval(() => { void probeTabDrag(); }, 55);
    void probeTabDrag(s);
  };

  const startTabDragPress = (e: React.PointerEvent<HTMLElement>, tabId: string) => {
    if (e.button !== 0) return;
    const targetEl = e.target as HTMLElement;
    if (targetEl.closest("button, .ant-tabs-tab-remove, .main-pane-close, input, textarea, .ant-dropdown-menu")) return;
    clearTabActivity(tabId);
    if (dragSessionRef.current) return;
    if (pendingDragRef.current) cancelPendingPress();
    const el = e.currentTarget as HTMLElement;
    const p: any = {
      tabId,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      el,
      timer: 0,
      cleanup: () => {},
    };
    const onMove = (pe: PointerEvent) => {
      const s = dragSessionRef.current;
      if (s) {
        s.lastClientX = pe.clientX;
        s.lastClientY = pe.clientY;
        setTabDragUi({ tabId: s.tabId, title: s.title, x: pe.clientX, y: pe.clientY });
        void probeTabDrag(s);
        return;
      }
      const cur = pendingDragRef.current;
      if (!cur) return;
      if (Math.hypot(pe.clientX - cur.startX, pe.clientY - cur.startY) > 6) cancelPendingPress();
    };
    const onUp = () => {
      if (dragSessionRef.current) void finishTabDrag(dragSessionRef.current);
      else cancelPendingPress();
    };
    const onCancel = () => {
      if (dragSessionRef.current) cancelTabDrag();
      else cancelPendingPress();
    };
    const onKey = (ke: KeyboardEvent) => {
      if (ke.key === "Escape") {
        if (dragSessionRef.current) cancelTabDrag();
        else cancelPendingPress();
      }
    };
    const onBlur = () => {
      if (dragSessionRef.current) cancelTabDrag();
    };
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", onBlur);
    p.cleanup = () => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", onBlur);
    };
    pendingDragRef.current = p;
    p.timer = window.setTimeout(() => beginTabDrag(p), 400);
  };

  const adoptDraggedSession = async (sessionId: string, targetTabId: string | null, edge: TabDropEdge | null) => {
    const ownWid = startupRef.current?.window_id || "";
    try {
      const moved = await ipcRequest<any>("ui.session_move_window", {
        session_id: sessionId,
        window_id: ownWid,
        target_window_id: ownWid,
      });
      const info = normalizeSessionInfo(moved?.session);
      if (!info.session_id) return;
      await addSessionTab(info, { profile_id: undefined }, undefined);
      if (edge && targetTabId) {
        const layout: PaneLayout = edge === "top" || edge === "bottom" ? "horizontal" : "vertical";
        const before = edge === "top" || edge === "left";
        setTabs((prev) => moveTabAdjacentInList(prev, info.session_id, targetTabId, before));
        setPaneLayout(layout);
        setActiveId(info.session_id);
      }
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    }
  };

  const clearExternalDragUi = () => {
    const cur = externalDragRef.current;
    if (cur?.timer) window.clearTimeout(cur.timer);
    externalDragRef.current = null;
    setDropHint(null);
  };

  const handleExternalDragOver = (p: any) => {
    if (!p || p.active === false) {
      clearExternalDragUi();
      return;
    }
    if (!p.source_window_id || !p.session_id) return;
    const cur = externalDragRef.current;
    if (cur?.timer) window.clearTimeout(cur.timer);
    const timer = window.setTimeout(() => {
      externalDragRef.current = null;
      setDropHint(null);
    }, 900);
    externalDragRef.current = { sourceWindowId: String(p.source_window_id), sessionId: String(p.session_id), timer };
    const splitNow = paneLayoutRef.current !== "single" && tabsRef.current.length > 1;
    if (splitNow) {
      const stage = document.querySelector(".main-stage") as HTMLElement | null;
      const r = stage?.getBoundingClientRect();
      setDropHint(r ? { left: r.left, top: r.top, width: r.width, height: r.height, mode: "area" } : null);
      return;
    }
    const local = screenToLocal(Number(p.x) || 0, Number(p.y) || 0);
    const target = computeTabDropTarget(local.x, local.y, null);
    const hint = hintFromDropTarget(target);
    if (hint) {
      setDropHint(hint);
    } else {
      const stage = document.querySelector(".main-stage") as HTMLElement | null;
      const r = stage?.getBoundingClientRect();
      setDropHint(r ? { left: r.left, top: r.top, width: r.width, height: r.height, mode: "area" } : null);
    }
  };

  const handleExternalDragDrop = (p: any) => {
    clearExternalDragUi();
    const sessionId = String(p?.session_id || "");
    if (!sessionId) return;
    const splitNow = paneLayoutRef.current !== "single" && tabsRef.current.length > 1;
    let targetTabId: string | null = null;
    let edge: TabDropEdge | null = null;
    if (!splitNow) {
      const local = screenToLocal(Number(p.x) || 0, Number(p.y) || 0);
      const target = computeTabDropTarget(local.x, local.y, null);
      if (target?.kind === "tab" && target.edge !== "center") {
        targetTabId = target.tabId;
        edge = target.edge;
      }
    }
    void adoptDraggedSession(sessionId, targetTabId, edge);
  };

  externalDragActionsRef.current = { over: handleExternalDragOver, drop: handleExternalDragDrop };

  const tabItems = tabs.map((tab) => {
    const dotClass = tabStatusDotClass(tab.status);
    return {
      key: tab.id,
      closable: true,
      label: (
        <Dropdown
          trigger={["contextMenu"]}
          menu={{ items: buildTabMenuItems(tab), onClick: ({ key }) => handleTabMenu(tab.id, key) }}
        >
          <span
            className={`main-tab-label${tabDragUi?.tabId === tab.id ? " dragging" : ""}`}
            data-tab-id={tab.id}
            data-session-id={tab.sessionId || ""}
            onPointerDown={(e) => startTabDragPress(e, tab.id)}
            onClick={(e) => {
              if (Date.now() < suppressTabClickUntilRef.current) {
                e.preventDefault();
                e.stopPropagation();
                return;
              }
              clearTabActivity(tab.id);
            }}
          >
            <span className={`status-dot ${dotClass}`} />
            <span className="main-tab-title">{tab.title}</span>
            {activityTabs.has(tab.id) && (
              <span className="tab-activity-badge" title={t("有新输出", "New output")}>!</span>
            )}
            {tab.syncing && <Spin size="small" />}
          </span>
        </Dropdown>
      ),
      children: <span />,
    };
  });

  const onTabEdit = (targetKey: any, action: "add" | "remove") => {
    if (action === "remove") closeTab(String(targetKey));
  };

  const runSearch = (dir: "next" | "prev") => {
    if (!activeTab) return;
    const entry = terminalsRef.current.get(activeTab.id);
    if (!entry) return;
    const opts: SearchOptions = { caseSensitive: searchCase, wholeWord: searchWord, regex: searchRegex };
    if (!searchQuery) return;
    if (dir === "next") entry.searchNext(searchQuery, opts);
    else entry.searchPrevious(searchQuery, opts);
  };

  const handleTerminalContextMenu = (e: React.MouseEvent, tabId: string) => {
    const entry = terminalsRef.current.get(tabId);
    if (!entry) return;
    const behavior = String(settings["terminal.right_click"] || "copy_paste");
    e.preventDefault();
    if (behavior === "menu") {
      openTabContextMenu(tabId, e.clientX, e.clientY);
      return;
    }
    // 选中即复制，右键默认直接粘贴到被点击的终端页签。
    void pasteToActive(tabId);
  };

  const activeTitle = activeTab?.title || startup?.focus_session || "RShell";
  const activeCanSend = !!activeTab?.sessionId && activeTab.status === "connected";
  const saveProfileDisabledReason = !activeTab
    ? t("当前没有会话", "No active session")
    : activeTab.status !== "connected"
      ? t("连接成功后可保存为会话", "Connect first to save this session")
      : !activeTab.connectParams
        ? t("当前会话不支持保存", "This session cannot be saved")
        : activeTab.connectParams.profile_id
          ? t("当前会话已保存，无需重复保存", "This session is already saved")
          : "";
  const activeIsLocal = !!(activeTab?.info as any)?.local || !!(activeTab?.connectParams as any)?.local;

  const submitImport = async () => {
    const paths = importPaths.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
    if (!paths.length) { msg.warning(t("请输入至少一个 .xsh 文件路径", "Enter at least one .xsh path")); return; }
    setImporting(true);
    setImportReport(null);
    try {
      const r = await ipcRequest<any>("import.xshell", { paths, ...(importFolderId ? { targetFolderId: importFolderId } : {}) });
      setImportReport(r);
      await loadTree();
    } catch (e) {
      const er = toErr(e);
      msg.error(`${er.code}: ${er.message}`);
    } finally {
      setImporting(false);
    }
  };

  const saveProfileTab = saveProfileTabId ? tabs.find((t) => t.id === saveProfileTabId) || null : null;
  const saveInfo = saveProfileTab ? analyzeSavableTab(saveProfileTab) : null;

  const submitSaveProfile = async () => {
    if (saveProfileBusy) return;
    const tab = tabsRef.current.find((t) => t.id === saveProfileTabId);
    const info = tab ? analyzeSavableTab(tab) : null;
    if (!tab || !info || !info.kind) {
      msg.warning(t("当前会话无法保存为会话配置", "This session cannot be saved as a profile"));
      return;
    }
    if (info.externalKey) {
      msg.warning(t("外部私钥路径需先导入密钥库并引用 keyId 后再保存", "Import the external private key into the key store and reference its keyId before saving"));
      return;
    }
    let v: any;
    try {
      v = await saveProfileForm.validateFields();
    } catch {
      return;
    }
    const name = String(v.name || "").trim();
    if (!name) {
      msg.warning(t("请输入会话名称", "Enter a session name"));
      return;
    }
    const folderId = v.folderId || defaultFolderId || null;
    setSaveProfileBusy(true);
    let createdId: string | null = null;
    try {
      const cp = tab.connectParams || {};
      let base: any;
      if (info.kind === "local") {
        base = { name, kind: "local", folderId, local: { ...(info.local || {}) } };
      } else {
        const ssh = info.ssh || {};
        const keys: any[] = Array.isArray(ssh.keys) ? ssh.keys : [];
        const firstKey = keys[0] || {};
        const auth: any = {
          methods: info.methods && info.methods.length ? info.methods : [info.useAgent ? "publickey" : "password"],
          useAgent: Boolean(info.useAgent),
          ...(firstKey?.key_id ? { keyId: String(firstKey.key_id) } : {}),
          ...(firstKey?.cert_path ? { certPath: String(firstKey.cert_path) } : {}),
        };
        const term: any = { encoding: cp.encoding || settingsRef.current["terminal.default_encoding"] || "utf-8" };
        if (tab.appearance?.theme) term.theme = tab.appearance.theme;
        if (tab.appearance?.fontSize) term.fontSize = Number(tab.appearance.fontSize);
        base = {
          name,
          kind: "ssh",
          folderId,
          connection: {
            host: String(ssh.host || ""),
            port: Number(ssh.port || 22),
            user: String(ssh.user || ""),
            initialCols: Number(cp.cols || 120),
            initialRows: Number(cp.rows || 30),
            connectTimeoutSecs: 15,
            serverAliveIntervalSecs: 60,
            termType: "xterm-256color",
          },
          auth,
          terminal: term,
          advanced: {},
        };
      }
      const saved = await ipcRequest<any>("config.profile.create", { profile: base });
      createdId = saved?.id ? String(saved.id) : null;
      if (!createdId) throw new Error("missing profile id");
      const savedFolderId = saved?.folderId || folderId || null;
      if (info.kind === "ssh" && saveProfileSavePassword && info.password) {
        const ref = `profile/${createdId}/password`;
        await ipcRequest("creds.set", { ref, secret: info.password });
        await ipcRequest("config.profile.update", {
          profile: { ...base, id: createdId, folderId: savedFolderId, auth: { ...base.auth, passwordCredentialRef: ref } },
        });
      }
      setTabs((prev) =>
        prev.map((item) =>
          item.id === tab.id
            ? { ...item, title: name, connectParams: { ...(item.connectParams || {}), profile_id: createdId as string } }
            : item,
        ),
      );
      await loadTree();
      setSaveProfileOpen(false);
      setSaveProfileTabId(null);
      msg.success(t("已保存为会话", "Saved as session"));
    } catch (e) {
      if (createdId) {
        await ipcRequest("creds.delete", { ref: `profile/${createdId}/password` }).catch(() => {});
        await ipcRequest("config.profile.delete", { id: createdId }).catch(() => {});
      }
      const er = toErr(e);
      msg.error(er.code ? `${er.code}: ${er.message}` : er.message);
    } finally {
      setSaveProfileBusy(false);
    }
  };

  useEffect(() => {
    const timer = window.setTimeout(() => {
      if (activeId) terminalsRef.current.get(activeId)?.fit();
    }, 60);
    return () => window.clearTimeout(timer);
  }, [activeId, rightPanelVisible, rightPanelDock, rightPanelWidth, rightPanelHeight, showSearch]);

  const renderDockPanel = () => (
    <div
      className={`main-dock main-dock-${rightPanelDock}`}
      style={rightPanelDock === "bottom" ? { height: rightPanelHeight } : { width: rightPanelWidth }}
    >
      <div className="main-dock-header">
        <span className="main-dock-title">{t("工具面板 · SFTP 文件", "Tools · SFTP Files")}</span>
        <Space size={4}>
          <Select
            size="small"
            value={rightPanelDock}
            onChange={(v) => setRightPanelDock(v as "left" | "right" | "bottom")}
            style={{ width: 96 }}
            options={[
              { value: "left", label: t("停靠左侧", "Dock Left") },
              { value: "right", label: t("停靠右侧", "Dock Right") },
              { value: "bottom", label: t("停靠底部", "Dock Bottom") },
            ]}
          />
          <Button size="small" onClick={() => setRightPanelVisible(false)} title={t("关闭工具面板", "Close tools panel")}>×</Button>
        </Space>
      </div>
      <SftpPanel
        sessionId={activeTab?.sessionId || null}
        isLocal={activeIsLocal}
        connected={activeTab?.status === "connected"}
        t={t}
      />
    </div>
  );

  return (
    <ConfigProvider
      locale={lang === "en-US" ? enUS : zhCN}
      theme={{
        algorithm: isLight ? antdTheme.defaultAlgorithm : antdTheme.darkAlgorithm,
        token: {
          colorPrimary: isLight ? "#1677ff" : "#38bdf8",
          colorBgBase: isLight ? "#f2f5fa" : "#0b1220",
          colorBgContainer: isLight ? "#ffffff" : "#111a2e",
          colorBorder: isLight ? "#d5deea" : "#24324a",
          borderRadius: 6,
          fontFamily: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif',
        },
      }}
    >
      <div className={`main-root${isLight ? " main-light" : ""}`}>
        <div className="main-menubar">
          <div className="menubar-brand">RShell</div>
          <Menu
            mode="horizontal"
            items={menuItems}
            onClick={onMenuClick as any}
            selectedKeys={toolWindow ? [`nav-${toolWindow}`] : []}
            className="main-menu"
          />
          <div className="menubar-spacer" />
          <span className="menubar-status">
            <span className={`status-dot ${daemonConnected ? "dot-green" : "dot-red"}`} />
            {daemonConnected ? t("后台服务已连接", "Daemon connected") : t("后台服务未连接", "Daemon disconnected")}
          </span>
        </div>

        <div className="main-toolbar">
          <Space wrap size="small">
            <Button size="small" type="primary" onClick={() => setQuickOpen(true)}>{t("快速连接", "Quick Connect")}</Button>
            <Button size="small" onClick={() => void createDefaultLocalTab()}>{t("增加会话", "New Tab")}</Button>
            <Button size="small" type={rightPanelVisible ? "primary" : "default"} onClick={() => setRightPanelVisible((v) => !v)}>{t("工具面板", "Tools")}</Button>
            <Button size="small" type={syncInputEnabled ? "primary" : "default"} onClick={toggleSyncInput}>
              {syncInputEnabled ? t(`同步输入：开 (${syncReceiverCount})`, `Sync Input: On (${syncReceiverCount})`) : t("同步输入", "Sync Input")}
            </Button>
            <Button size="small" onClick={() => setSyncTargetsOpen(true)}>{t(`同步目标 (${syncTargetIds.length})`, `Sync Targets (${syncTargetIds.length})`)}</Button>
            <Button size="small" onClick={openBatchSend}>{t("批量发送", "Batch Send")}</Button>
            <Dropdown
              menu={{
                items: paneLayoutMenuItems,
                onClick: ({ key }) => applyPaneLayout(key as "vertical" | "horizontal" | "tile" | "merge"),
              }}
            >
              <Button size="small">{t("会话排列", "Panes")} ▾</Button>
            </Dropdown>
          </Space>
          <Space wrap size="small">
            <Button size="small" onClick={() => { setShowSearch((v) => !v); setTimeout(() => searchInputRef.current?.focus?.(), 30); }}>{t("搜索", "Find")} (Ctrl+Shift+F)</Button>
            <Tooltip title={saveProfileDisabledReason || undefined}>
              <span>
                <Button size="small" onClick={() => activeTab && openSaveProfile(activeTab.id)} disabled={!activeTab || activeTab.status !== "connected" || !activeTab.connectParams || Boolean(activeTab.connectParams.profile_id)}>{t("保存为会话", "Save as Session")}</Button>
              </span>
            </Tooltip>
            <Button size="small" onClick={async () => {
              if (!activeTab?.sessionId) return;
              try {
                const r = await ipcRequest<any>("logs.session_toggle", { session_id: activeTab.sessionId });
                setLogStatus((prev) => ({ ...prev, [activeTab.sessionId as string]: { enabled: !!r?.enabled, path: r?.path ?? null, error: r?.error ?? null } }));
              } catch (e) { const er = toErr(e); msg.error(`${er.code}: ${er.message}`); }
            }} disabled={!activeCanSend}>{logStatus[activeTab?.sessionId || ""]?.enabled ? t("停止日志", "Stop Log") : t("记录日志", "Log")}</Button>
          </Space>
        </div>

        {daemonError && (
          <Alert
            type="error"
            showIcon
            banner
            message={daemonError}
            action={
              <Button size="small" onClick={async () => {
                try { await reconnectIpc(); setDaemonError(null); await loadAll(); } catch (e) { msg.error(toErr(e).message); }
              }}>{t("重新连接", "Reconnect")}</Button>
            }
          />
        )}
        {connectingCount > 0 && (
          <div className="main-connecting-bar">
            <Spin size="small" /> <span>{t("正在连接", "Connecting")}…</span>
          </div>
        )}

        <div className="main-body">
          <div className="main-workspace">
            {rightPanelVisible && rightPanelDock === "left" && (
              <>
                {renderDockPanel()}
                <div className="dock-resizer-v" onMouseDown={startDockResize} title={t("拖动调整面板宽度", "Drag to resize panel")} />
              </>
            )}
            <div className="main-content">
            {!isPaneSplit && (
              <Tabs
                className="main-tabs"
                type="editable-card"
                hideAdd
                size="small"
                activeKey={activeId ?? undefined}
                onChange={(k) => setActiveId(k)}
                onEdit={onTabEdit}
                items={tabItems}
              />
            )}
            {showSearch && (
              <div className="main-searchbar">
                <Input
                  ref={searchInputRef as any}
                  size="small"
                  value={searchQuery}
                  placeholder={t("在终端中搜索", "Find in terminal")}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  onPressEnter={(e) => runSearch((e as any).shiftKey ? "prev" : "next")}
                  style={{ flex: 1, minWidth: 160 }}
                />
                <Space size={6} wrap>
                  <Checkbox checked={searchCase} onChange={(e) => setSearchCase(e.target.checked)}>{t("区分大小写", "Case")}</Checkbox>
                  <Checkbox checked={searchWord} onChange={(e) => setSearchWord(e.target.checked)}>{t("全词", "Word")}</Checkbox>
                  <Checkbox checked={searchRegex} onChange={(e) => setSearchRegex(e.target.checked)}>{t("正则", "Regex")}</Checkbox>
                  <Button size="small" onClick={() => runSearch("prev")}>↑</Button>
                  <Button size="small" onClick={() => runSearch("next")}>↓</Button>
                  <span className="main-search-count">{searchResult.count > 0 ? `${searchResult.index + 1}/${searchResult.count}` : "0/0"}</span>
                  <Button size="small" onClick={() => { setSearchQuery(""); setShowSearch(false); if (activeTab) terminalsRef.current.get(activeTab.id)?.clearSearch(); }}>{t("关闭", "Close")}</Button>
                </Space>
              </div>
            )}
            <div className={`main-stage${isPaneSplit ? ` is-split layout-${paneLayout}` : ""}`}>
              {tabs.map((tab, tabIndex) => {
                const dotClass = tabStatusDotClass(tab.status);
                return (
                <div
                  key={tab.id}
                  className={`main-tab-pane${tab.id === activeId ? " active" : ""}${isPaneSplit ? " pane-split" : ""}`}
                  style={isPaneSplit ? paneGeometry(tabIndex, tabs.length, paneLayout) : undefined}
                  data-tab-id={tab.id}
                  onMouseDownCapture={() => {
                    if (activeIdRef.current !== tab.id) setActiveId(tab.id);
                  }}
                >
                  {isPaneSplit && (
                    <div
                      className={`main-pane-titlebar${tab.id === activeId ? " active" : ""}`}
                      data-tab-id={tab.id}
                      data-pane-index={tabIndex}
                      title={tab.title}
                    >
                      <Dropdown
                        trigger={["contextMenu"]}
                        menu={{ items: buildTabMenuItems(tab), onClick: ({ key }) => handleTabMenu(tab.id, key) }}
                      >
                        <div
                          className="main-pane-title-wrap"
                          onPointerDown={(e) => startTabDragPress(e, tab.id)}
                          onClick={(e) => {
                            if (Date.now() < suppressTabClickUntilRef.current) {
                              e.preventDefault();
                              e.stopPropagation();
                              return;
                            }
                            clearTabActivity(tab.id);
                          }}
                        >
                          <span className="main-pane-index">{tabIndex + 1}</span>
                          <span className={`status-dot ${dotClass}`} />
                          <span className="main-pane-title">{tab.title}</span>
                          {activityTabs.has(tab.id) && (
                            <span className="tab-activity-badge" title={t("有新输出", "New output")}>!</span>
                          )}
                          {tab.syncing && <Spin size="small" />}
                        </div>
                      </Dropdown>
                      <button
                        type="button"
                        className="main-pane-close"
                        title={t("关闭标签", "Close tab")}
                        aria-label={t("关闭标签", "Close tab")}
                        onMouseDown={(e) => e.stopPropagation()}
                        onClick={(e) => { e.stopPropagation(); closeTab(tab.id); }}
                      >
                        ×
                      </button>
                    </div>
                  )}
                  <div
                    className="main-term-host"
                    ref={(el) => attachHost(tab.id, el)}
                    onContextMenu={(e) => handleTerminalContextMenu(e, tab.id)}
                  />
                  {tab.overlay && (
                    <div className="main-overlay">
                      <div className="main-overlay-box">
                        <div className="main-overlay-title">{tab.overlay.title}</div>
                        <div className="main-overlay-msg">{tab.overlay.message}</div>
                        {tab.overlay.suggestion && <div className="main-overlay-suggestion">{tab.overlay.suggestion}</div>}
                        <Space wrap style={{ marginTop: 12 }}>
                          {tab.connectParams && (
                            <Button type="primary" onClick={() => void reconnectTab(tab.id)}>{t("重连", "Reconnect")}</Button>
                          )}
                          {tab.sessionId && (
                            <Button onClick={() => void disconnectTab(tab.id)}>{t("断开", "Disconnect")}</Button>
                          )}
                          <Button onClick={() => closeTab(tab.id)}>{t("关闭标签", "Close tab")}</Button>
                        </Space>
                      </div>
                    </div>
                  )}
                </div>
                );
              })}
              {tabs.length === 0 && (
                <div className="main-empty">
                  <div className="main-empty-title">{t("欢迎使用 RShell", "Welcome to RShell")}</div>
                  <div className="main-empty-sub">{t("点击“快速连接”，或从顶部“会话”菜单打开会话管理窗口", "Use Quick Connect or open Session Manager from the top menu")}</div>
                  <Space style={{ marginTop: 14 }}>
                    <Button type="primary" onClick={() => setQuickOpen(true)}>{t("快速连接", "Quick Connect")}</Button>
                    <Button onClick={() => openProfileEditor()}>{t("新建会话", "New Session")}</Button>
                    <Button onClick={() => setLocalOpen(true)}>{t("本地终端", "Local Terminal")}</Button>
                  </Space>
                </div>
              )}
            </div>
            {activeTab && (
              <QuickCommandBar
                sessionId={activeTab.sessionId || null}
                canSend={activeCanSend}
                onSend={(text) => { if (activeTab.sessionId) sendInput(activeTab.sessionId, text); }}
                t={t}
              />
            )}
            <div className="main-statusbar">
              <div className="main-status-left">
                <span className={`status-dot ${activeTab ? (activeTab.status === "connected" ? "dot-green" : activeTab.status === "error" || activeTab.status === "disconnected" ? "dot-red" : "dot-yellow") : "dot-yellow"}`} />
                <span>{activeTab ? activeTab.title : t("无活动会话", "No active session")}</span>
                {activeTab?.info && (
                  <>
                    <span className="main-status-sep">|</span>
                    <span>{activeTab.info.local ? t("本地", "Local") : `${activeTab.info.user || ""}@${activeTab.info.host || ""}`}</span>
                    <span className="main-status-sep">|</span>
                    <span>ID: {String(activeTab.sessionId || activeTab.info.session_id || "").slice(0, 8)}</span>
                  </>
                )}
                {activeTab && (
                  <>
                    <span className="main-status-sep">|</span>
                    <span className="main-status-enc">{String(activeEncoding).toUpperCase()}</span>
                    <span className="main-status-sep">|</span>
                    <span>{activeSize.cols}×{activeSize.rows}</span>
                    <span className="main-status-sep">|</span>
                    <span>{t("状态", "Status")}: {activeTab.status}</span>
                    {activeTab.sessionId && logStatus[activeTab.sessionId]?.enabled && (
                      <>
                        <span className="main-status-sep">|</span>
                        <span title={logStatus[activeTab.sessionId]?.path || ""}>{t("日志中", "Logging")}</span>
                      </>
                    )}
                  </>
                )}
              </div>
              <div className="main-status-right">
                {pasteNotice && (
                  <>
                    <span className="main-paste-notice" role="status" aria-live="polite">{pasteNotice}</span>
                    <span className="main-status-sep">|</span>
                  </>
                )}
                <span>{daemonConnected ? t("daemon 在线", "daemon online") : t("daemon 离线", "daemon offline")}</span>
              </div>
            </div>
          </div>
            {rightPanelVisible && rightPanelDock === "bottom" && (
              <>
                <div className="dock-resizer-h" onMouseDown={startDockResize} title={t("拖动调整面板高度", "Drag to resize panel")} />
                {renderDockPanel()}
              </>
            )}
          </div>
          {rightPanelVisible && rightPanelDock === "right" && (
            <>
              <div className="dock-resizer-v" onMouseDown={startDockResize} title={t("拖动调整面板宽度", "Drag to resize panel")} />
              {renderDockPanel()}
            </>
          )}
        </div>

        {/* tab context menu / terminal menu */}
        {termMenu && (termMenu as any).items && (
          <div className="main-context-menu" style={{ left: (termMenu as any).x, top: (termMenu as any).y }} onClick={(e) => e.stopPropagation()}>
            {((termMenu as any).items as any[]).map((it, idx) =>
              it.type === "divider" ? (
                <div key={`d${idx}`} className="main-context-sep" />
              ) : (
                <div
                  key={it.key}
                  className={`main-context-item${it.danger ? " danger" : ""}`}
                  onClick={() => {
                    const tabId = (termMenu as any).tabId;
                    setTermMenu(null as any);
                    handleTabMenu(tabId, it.key);
                  }}
                >
                  {it.label}
                </div>
              ),
            )}
          </div>
        )}

        {toolWindow && (
          <ToolWindow
            key={toolWindow}
            title={toolWindowTitles[toolWindow]}
            width={toolWindowSizes[toolWindow].width}
            height={toolWindowSizes[toolWindow].height}
            onClose={() => setToolWindow(null)}
          >
            {toolWindow === "sessions" && renderSessionsTab()}
            {toolWindow === "keys" && renderKeysTab()}
            {toolWindow === "hosts" && renderHostsTab()}
            {toolWindow === "settings" && renderSettingsTab()}
          </ToolWindow>
        )}

        {/* Quick Connect modal */}
        <Modal
          open={quickOpen}
          title={t("快速连接", "Quick Connect")}
          width={560}
          onCancel={() => setQuickOpen(false)}
          onOk={() => void submitQuick()}
          okText={t("连接", "Connect")}
          cancelText={t("取消", "Cancel")}
          destroyOnHidden
        >
          <Form form={quickForm} layout="vertical" initialValues={{ port: 22, method: "password", encoding: settings["terminal.default_encoding"] || "utf-8" }}>
            <div className="form-grid-2">
              <Form.Item name="host" label={t("主机", "Host")} rules={[{ required: true, message: t("请输入主机地址", "Host is required") }]}>
                <Input placeholder="example.com" />
              </Form.Item>
              <Form.Item name="port" label={t("端口", "Port")}>
                <InputNumber min={1} max={65535} style={{ width: "100%" }} />
              </Form.Item>
              <Form.Item name="user" label={t("用户名", "Username")} rules={[{ required: true, message: t("请输入用户名", "Username is required") }]}>
                <Input placeholder="root" />
              </Form.Item>
              <Form.Item name="method" label={t("认证方式", "Auth method")}>
                <Select options={methodOptions} />
              </Form.Item>
            </div>
            {quickMethod === "password" && (
              <Form.Item name="password" label={t("密码", "Password")}>
                <Input.Password autoComplete="off" />
              </Form.Item>
            )}
            {quickMethod === "publickey" && (
              <>
                <Form.Item name="keyPath" label={t("私钥文件路径", "Private key file")} rules={[{ required: true, message: t("请输入私钥文件路径", "Private key path is required") }]}>
                  <Input placeholder="C:\\Users\\you\\.ssh\\id_ed25519" />
                </Form.Item>
                <div className="form-grid-2">
                  <Form.Item name="passphrase" label={t("私钥口令（可选）", "Passphrase (optional)")}>
                    <Input.Password autoComplete="off" />
                  </Form.Item>
                  <Form.Item name="certPath" label={t("证书路径（可选）", "Certificate path (optional)")}>
                    <Input />
                  </Form.Item>
                </div>
              </>
            )}
            <Form.Item name="encoding" label={t("编码", "Encoding")}>
              <Select options={ENCODINGS.map((e) => ({ value: e, label: e.toUpperCase() }))} />
            </Form.Item>
            {quickMethod === "keyboard-interactive" && <Alert type="info" showIcon message={t("连接后将弹出服务器发起的交互式问题。", "The server will prompt interactively after connecting.")} />}
          </Form>
        </Modal>

        {/* Local terminal modal */}
        <Modal
          open={localOpen}
          title={t("本地终端", "Local Terminal")}
          width={520}
          onCancel={() => setLocalOpen(false)}
          onOk={() => void submitLocal()}
          okText={t("启动", "Start")}
          cancelText={t("取消", "Cancel")}
          destroyOnHidden
        >
          <Form form={localForm} layout="vertical" initialValues={{ shell: settings["local.shell"] || "powershell", distro: "", cwd: settings["local.cwd"] || "" }}>
            <Form.Item name="shell" label={t("Shell", "Shell")}>
              <Select options={[
                { value: "powershell", label: "PowerShell / pwsh" },
                { value: "cmd", label: "cmd.exe" },
                ...(localShells?.wsl ? [{ value: "wsl", label: "WSL" }] : []),
              ]} />
            </Form.Item>
            {localShellSel === "wsl" && (
              <Form.Item name="distro" label={t("WSL 发行版（留空用默认）", "WSL distro (optional)")}>
                <Select allowClear options={(localShells?.wslDistros || []).map((d: string) => ({ value: d, label: d }))} />
              </Form.Item>
            )}
            <Form.Item name="cwd" label={t("起始目录（可选）", "Start directory (optional)")}>
              <Input />
            </Form.Item>
          </Form>
        </Modal>

        <Modal
          open={saveProfileOpen}
          title={t("保存为会话", "Save as Session")}
          width={520}
          onCancel={() => { if (!saveProfileBusy) { setSaveProfileOpen(false); setSaveProfileTabId(null); } }}
          onOk={() => void submitSaveProfile()}
          okText={t("保存", "Save")}
          cancelText={t("取消", "Cancel")}
          confirmLoading={saveProfileBusy}
          cancelButtonProps={{ disabled: saveProfileBusy }}
          destroyOnHidden
        >
          {saveInfo ? (
            <Form form={saveProfileForm} layout="vertical">
              <div className="modal-info-row">
                <Text type="secondary">{t("来源", "Source")}:</Text>
                <Text>{saveInfo.summary}</Text>
              </div>
              {saveInfo.externalKey && (
                <Alert
                  type="warning"
                  showIcon
                  style={{ marginBottom: 12 }}
                  message={t("当前会话使用外部私钥路径", "This session uses an external private key path")}
                  description={t("请先将私钥导入密钥库，再以密钥库中的密钥连接后保存。", "Import the private key into the key store, reconnect using it, and then save this session.")}
                />
              )}
              <Form.Item
                name="name"
                label={t("会话名称", "Session name")}
                rules={[
                  { required: true, whitespace: true, message: t("请输入会话名称", "Enter a session name") },
                  { max: 64, message: t("名称不能超过 64 个字符", "Name must be at most 64 characters") },
                ]}
              >
                <Input autoFocus maxLength={64} />
              </Form.Item>
              <Form.Item name="folderId" label={t("所属文件夹", "Folder")}>
                <Select options={folderOptions} />
              </Form.Item>
              {saveInfo.kind === "ssh" && saveInfo.password && (
                <Form.Item name="savePassword" valuePropName="checked">
                  <Checkbox>{t("同时保存密码到 Windows 凭据管理器", "Also save password to Windows Credential Manager")}</Checkbox>
                </Form.Item>
              )}
            </Form>
          ) : (
            <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("当前会话无法保存", "This session cannot be saved")} />
          )}
        </Modal>

        {/* Profile modal */}
        <Modal
          open={profileOpen}
          title={profileEditing?.id ? t("编辑会话配置", "Edit Profile") : t("新建会话配置", "New Profile")}
          width={Math.round((window.screen.width * 2) / 3)}
          style={{ top: "4vh" }}
          className="profile-modal"
          onCancel={() => setProfileOpen(false)}
          onOk={() => void submitProfile()}
          okText={t("保存", "Save")}
          cancelText={t("取消", "Cancel")}
          destroyOnHidden
        >
          <Form form={profileForm} layout="vertical">
            <div className="form-grid-3">
              <Form.Item name="name" label={t("名称", "Name")} rules={[{ required: true, message: t("请输入名称", "Name is required") }]}>
                <Input />
              </Form.Item>
              <Form.Item name="folderId" label={t("文件夹", "Folder")}>
                <Select options={folderOptions} />
              </Form.Item>
              <Form.Item name="kind" label={t("类型", "Kind")}>
                <Select options={[{ value: "ssh", label: "SSH" }, { value: "local", label: t("本地终端", "Local") }]} />
              </Form.Item>
            </div>
            {profileKind === "local" ? (
              <>
                <div className="form-grid-3">
                  <Form.Item name="localShell" label={t("本地 Shell", "Local shell")}>
                    <Select options={[
                      { value: "powershell", label: "PowerShell / pwsh" },
                      { value: "cmd", label: "cmd.exe" },
                      { value: "wsl", label: "WSL" },
                    ]} />
                  </Form.Item>
                  <Form.Item name="distro" label={t("WSL 发行版", "WSL distro")}>
                    <Select allowClear options={(localShells?.wslDistros || []).map((d: string) => ({ value: d, label: d }))} />
                  </Form.Item>
                  <Form.Item name="localCwd" label={t("起始目录", "Start directory")}>
                    <Input />
                  </Form.Item>
                </div>
              </>
            ) : (
              <>
                <Divider titlePlacement="start" style={{ margin: "4px 0 10px" }}>{t("连接", "Connection")}</Divider>
                <div className="form-grid-4">
                  <Form.Item name="host" label={t("主机", "Host")} rules={[{ required: profileKind !== "local", message: t("请输入主机地址", "Host is required") }]}>
                    <Input />
                  </Form.Item>
                  <Form.Item name="port" label={t("端口", "Port")}>
                    <InputNumber min={1} max={65535} style={{ width: "100%" }} />
                  </Form.Item>
                  <Form.Item name="user" label={t("用户名", "User")} rules={[{ required: profileKind !== "local", message: t("请输入用户名", "User is required") }]}>
                    <Input />
                  </Form.Item>
                  <Form.Item name="termType" label={t("终端类型", "TERM")}>
                    <Input />
                  </Form.Item>
                  <Form.Item name="initialCols" label={t("初始列数", "Initial cols")}>
                    <InputNumber min={2} max={1000} style={{ width: "100%" }} />
                  </Form.Item>
                  <Form.Item name="initialRows" label={t("初始行数", "Initial rows")}>
                    <InputNumber min={2} max={1000} style={{ width: "100%" }} />
                  </Form.Item>
                  <Form.Item name="connectTimeoutSecs" label={t("连接超时（秒）", "Timeout (s)")}>
                    <InputNumber min={1} max={120} style={{ width: "100%" }} />
                  </Form.Item>
                  <Form.Item name="serverAliveIntervalSecs" label={t("保活间隔（秒，0 关闭）", "Keepalive (s, 0 off)")}>
                    <InputNumber min={0} max={3600} style={{ width: "100%" }} />
                  </Form.Item>
                </div>

                <Divider titlePlacement="start" style={{ margin: "4px 0 10px" }}>{t("认证", "Authentication")}</Divider>
                <div className="form-grid-4">
                  <Form.Item name="methods" label={t("认证方式与顺序", "Methods & order")} style={{ gridColumn: "span 2" }}>
                    <Select mode="multiple" options={methodOptions} />
                  </Form.Item>
                  <Form.Item name="keyId" label={t("私钥（密钥库）", "Private key")}>
                    <Select allowClear options={keysList.map((k) => ({ value: k.id, label: `${k.name} (${k.algorithm})` }))} />
                  </Form.Item>
                  <Form.Item name="certPath" label={t("证书文件（可选）", "Certificate file (optional)")}>
                    <Input />
                  </Form.Item>
                </div>
                <div className="form-grid-4">
                  <Form.Item name="password" label={t("密码（留空保持不变）", "Password (leave blank to keep)")}>
                    <Input.Password autoComplete="off" />
                  </Form.Item>
                  <Form.Item name="savePassword" label={t("保存密码到凭据库", "Save password")} valuePropName="checked">
                    <Checkbox />
                  </Form.Item>
                  <Form.Item name="passphrase" label={t("私钥口令（留空保持不变）", "Key passphrase (leave blank to keep)")}>
                    <Input.Password autoComplete="off" />
                  </Form.Item>
                  <Form.Item name="savePassphrase" label={t("保存口令到凭据库", "Save passphrase")} valuePropName="checked">
                    <Checkbox />
                  </Form.Item>
                </div>
                <div className="form-grid-4">
                  {String(profileUser || "").trim() !== "root" && (
                    <>
                      <Form.Item name="rootSwitchMethod" label={t("切换 root 方式（可选）", "Switch to root (optional)")}>
                        <Select
                          allowClear
                          placeholder={t("不切换", "Do not switch")}
                          options={[
                            { value: "su", label: "su" },
                            { value: "sudo su", label: "sudo su" },
                          ]}
                        />
                      </Form.Item>
                      <Form.Item name="rootPassword" label={t("root 密码（可选，留空保持不变）", "Root password (optional, leave blank to keep)")}>
                        <Input.Password
                          autoComplete="off"
                          disabled={!profileRootSwitchMethod}
                          placeholder={profileRootSwitchMethod ? t("留空保持已保存密码", "Leave blank to keep saved password") : t("请先选择切换方式", "Select a method first")}
                        />
                      </Form.Item>
                    </>
                  )}
                  <Form.Item
                    name="loginCommands"
                    label={t("登录后预设命令（可选，每行一条）", "Run commands after login (optional, one per line)")}
                    style={{ gridColumn: String(profileUser || "").trim() !== "root" ? "span 2" : "span 4" }}
                  >
                    <Input.TextArea
                      autoSize={{ minRows: 2, maxRows: 4 }}
                      spellCheck={false}
                      placeholder={t("空行忽略，例如：\ncd /opt/app\necho ready", "Blank lines ignored, e.g.:\ncd /opt/app\necho ready")}
                    />
                  </Form.Item>
                </div>

                <Divider titlePlacement="start" style={{ margin: "4px 0 10px" }}>{t("终端与外观", "Terminal & Appearance")}</Divider>
                <div className="form-grid-3">
                  <Form.Item name="encoding" label={t("编码", "Encoding")}>
                    <Select options={ENCODINGS.map((e) => ({ value: e, label: e.toUpperCase() }))} />
                  </Form.Item>
                  <Form.Item name="appearanceTheme" label={t("终端配色（会话）", "Session theme")}>
                    <Select options={[{ value: "inherit", label: t("继承全局", "Inherit global") }, ...themeOptions]} />
                  </Form.Item>
                  <Form.Item name="appearanceFontSize" label={t("字号（会话，可空）", "Font size (session)")}>
                    <InputNumber min={6} max={72} style={{ width: "100%" }} />
                  </Form.Item>
                </div>

                <Divider titlePlacement="start" style={{ margin: "4px 0 10px" }}>{t("高级", "Advanced")}</Divider>
                <div className="form-grid-3">
                  <Form.Item name="proxyKind" label={t("代理类型", "Proxy kind")}>
                    <Select options={[
                      { value: "none", label: t("无", "None") },
                      { value: "http", label: "HTTP CONNECT" },
                      { value: "socks4", label: "SOCKS4" },
                      { value: "socks5", label: "SOCKS5" },
                    ]} />
                  </Form.Item>
                  {profileProxyKind && profileProxyKind !== "none" && (
                    <>
                      <Form.Item name="proxyHost" label={t("代理主机", "Proxy host")} rules={[{ required: true, message: t("请输入代理主机", "Proxy host is required") }]}>
                        <Input />
                      </Form.Item>
                      <Form.Item name="proxyPort" label={t("代理端口", "Proxy port")}>
                        <InputNumber min={1} max={65535} style={{ width: "100%" }} />
                      </Form.Item>
                      <Form.Item name="proxyUser" label={t("代理用户名（可选）", "Proxy user (optional)")}>
                        <Input />
                      </Form.Item>
                      <Form.Item name="proxyPassword" label={t("代理密码（留空保持不变）", "Proxy password")}>
                        <Input.Password autoComplete="off" />
                      </Form.Item>
                    </>
                  )}
                </div>

                <Form.List name="jumpHops">
                  {(fields, { add, remove }) => (
                    <div>
                      <div className="sidebar-row-between" style={{ marginBottom: 6 }}>
                        <Text>{t("跳板机（按连接顺序）", "Jump hosts (in order)")}</Text>
                        <Button size="small" onClick={() => add({ port: 22, method: "password" })} disabled={fields.length >= 8}>{t("添加跳板", "Add hop")}</Button>
                      </div>
                      {fields.map((field, idx) => (
                        <div key={field.key} className="jump-hop-row">
                          <Text type="secondary" style={{ width: 26 }}>{idx + 1}</Text>
                          <Form.Item name={[field.name, "host"]} rules={[{ required: true, message: t("主机必填", "Host required") }]} style={{ flex: 2 }}>
                            <Input placeholder={t("主机", "Host")} size="small" />
                          </Form.Item>
                          <Form.Item name={[field.name, "port"]} style={{ width: 80 }}>
                            <InputNumber min={1} max={65535} size="small" />
                          </Form.Item>
                          <Form.Item name={[field.name, "user"]} rules={[{ required: true, message: t("用户必填", "User required") }]} style={{ flex: 1.4 }}>
                            <Input placeholder={t("用户名", "User")} size="small" />
                          </Form.Item>
                          <Form.Item name={[field.name, "method"]} style={{ width: 130 }}>
                            <Select size="small" options={[
                              { value: "password", label: t("密码", "Password") },
                              { value: "publickey", label: t("公钥", "Public key") },
                              { value: "keyboard-interactive", label: "Kbd" },
                            ]} />
                          </Form.Item>
                          <Form.Item name={[field.name, "password"]} style={{ flex: 1.3 }}>
                            <Input.Password placeholder={t("密码", "Password")} size="small" autoComplete="off" />
                          </Form.Item>
                          <Button size="small" danger type="text" onClick={() => remove(field.name)}>✕</Button>
                        </div>
                      ))}
                    </div>
                  )}
                </Form.List>
              </>
            )}
          </Form>
        </Modal>

        {/* Folder modal */}
        <Modal
          open={!!folderModal}
          title={folderModal?.mode === "rename" ? t("重命名文件夹", "Rename folder") : t("新建文件夹", "New folder")}
          onCancel={() => setFolderModal(null)}
          onOk={() => void saveFolderModal()}
          okText={t("保存", "Save")}
          cancelText={t("取消", "Cancel")}
        >
          <Input
            value={folderModal?.name || ""}
            onChange={(e) => setFolderModal((f) => (f ? { ...f, name: e.target.value } : f))}
            placeholder={t("文件夹名称", "Folder name")}
            onPressEnter={() => void saveFolderModal()}
          />
        </Modal>

        {/* Auth modal */}
        <Modal
          open={!!authPrompt}
          title={t("需要认证", "Authentication required")}
          onCancel={() => void cancelAuth()}
          onOk={() => void submitAuth()}
          okText={t("确定", "OK")}
          cancelText={t("取消连接", "Cancel")}
          destroyOnHidden
        >
          {authPrompt && (
            <div>
              <div className="modal-info-row"><Text type="secondary">{t("主机", "Host")}:</Text> <Text>{authPrompt.host || "-"}</Text></div>
              <div className="modal-info-row"><Text type="secondary">{t("用户", "User")}:</Text> <Text>{authPrompt.user || "-"}</Text></div>
              <div className="modal-info-row"><Text type="secondary">{t("方式", "Method")}:</Text> <Text>{authPrompt.kind}</Text></div>
              {authPrompt.instruction && <Alert type="info" showIcon message={authPrompt.instruction} style={{ margin: "8px 0" }} />}
              {authPrompt.name && <div className="modal-info-row"><Text type="secondary">{t("名称", "Name")}:</Text> <Text>{authPrompt.name}</Text></div>}
              {(() => {
                const prompts = Array.isArray(authPrompt.prompts) && authPrompt.prompts.length
                  ? authPrompt.prompts
                  : [{ label: authPrompt.prompt || (authPrompt.kind === "password" ? t("密码", "Password") : t("输入", "Input")), echo: authPrompt.echo !== false }];
                return prompts.map((p: any, idx: number) => (
                  <div key={idx} style={{ marginTop: 10 }}>
                    <div style={{ marginBottom: 4 }}>{p.label || (authPrompt.kind === "password" ? t("密码", "Password") : `#${idx + 1}`)}</div>
                    <Input
                      autoFocus={idx === 0}
                      type={p.echo === false ? "password" : "text"}
                      value={authValues[idx] ?? ""}
                      onChange={(e) => setAuthValues((arr) => {
                        const next = [...arr];
                        next[idx] = e.target.value;
                        return next;
                      })}
                      onPressEnter={() => {
                        if (idx === prompts.length - 1) void submitAuth();
                      }}
                    />
                  </div>
                ));
              })()}
            </div>
          )}
        </Modal>

        {/* Host key modal */}
        <Modal
          open={!!hostKeyPrompt}
          title={t("未知主机密钥", "Unknown host key")}
          onCancel={() => void replyHostKey(false)}
          footer={[
            <Button key="reject" danger onClick={() => void replyHostKey(false)}>{t("拒绝", "Reject")}</Button>,
            <Button key="accept" type="primary" onClick={() => void replyHostKey(true)}>{t("接受并继续", "Accept & continue")}</Button>,
          ]}
          destroyOnHidden
        >
          {hostKeyPrompt && (
            <div>
              <Alert
                type="warning"
                showIcon
                message={t("无法验证此主机密钥。请核对指纹后再决定是否信任。", "This host key cannot be verified. Compare the fingerprint before trusting it.")}
                style={{ marginBottom: 10 }}
              />
              <div className="modal-info-row"><Text type="secondary">{t("主机", "Host")}:</Text> <Text>{hostKeyPrompt.host}:{hostKeyPrompt.port}</Text></div>
              <div className="modal-info-row"><Text type="secondary">{t("密钥类型", "Key type")}:</Text> <Text>{hostKeyPrompt.key_type}</Text></div>
              <div className="modal-info-row"><Text type="secondary">{t("SHA256 指纹", "SHA256 fingerprint")}:</Text> <Text code copyable>{hostKeyPrompt.fingerprint_sha256}</Text></div>
            </div>
          )}
        </Modal>

        {/* Key generate */}
        <Modal open={keyGenOpen} title={t("生成密钥", "Generate key")} onCancel={() => setKeyGenOpen(false)} onOk={() => void submitKeyGenerate()} okText={t("生成", "Generate")} cancelText={t("取消", "Cancel")} destroyOnHidden>
          <Form form={keyGenForm} layout="vertical" initialValues={{ algorithm: "ed25519" }}>
            <Form.Item name="name" label={t("名称", "Name")} rules={[{ required: true, message: t("请输入名称", "Name is required") }]}><Input /></Form.Item>
            <Form.Item name="algorithm" label={t("算法", "Algorithm")}>
              <Select options={[
                { value: "ed25519", label: "Ed25519" },
                { value: "rsa-2048", label: "RSA 2048" },
                { value: "rsa-3072", label: "RSA 3072" },
                { value: "rsa-4096", label: "RSA 4096" },
                { value: "ecdsa-p256", label: "ECDSA P-256" },
                { value: "ecdsa-p384", label: "ECDSA P-384" },
                { value: "ecdsa-p521", label: "ECDSA P-521" },
              ]} />
            </Form.Item>
            <Form.Item name="comment" label={t("注释（可选）", "Comment (optional)")}><Input /></Form.Item>
            <Form.Item name="passphrase" label={t("口令（可选）", "Passphrase (optional)")}><Input.Password autoComplete="off" /></Form.Item>
          </Form>
        </Modal>

        {/* Key import */}
        <Modal open={keyImportOpen} title={t("导入密钥", "Import key")} width={640} onCancel={() => setKeyImportOpen(false)} onOk={() => void submitKeyImport()} okText={t("导入", "Import")} cancelText={t("取消", "Cancel")} destroyOnHidden>
          <Form form={keyImportForm} layout="vertical">
            <Form.Item name="name" label={t("名称", "Name")} rules={[{ required: true, message: t("请输入名称", "Name is required") }]}><Input /></Form.Item>
            <Form.Item name="data" label={t("私钥内容（OpenSSH / PEM / PPK）", "Private key data")} rules={[{ required: true, message: t("请粘贴私钥内容", "Private key data is required") }]}>
              <Input.TextArea rows={8} spellCheck={false} placeholder="-----BEGIN OPENSSH PRIVATE KEY-----" />
            </Form.Item>
            <div className="form-grid-2">
              <Form.Item name="passphrase" label={t("原口令（若加密）", "Existing passphrase")}><Input.Password autoComplete="off" /></Form.Item>
              <Form.Item name="newPassphrase" label={t("新口令（可选）", "New passphrase")}><Input.Password autoComplete="off" /></Form.Item>
            </div>
          </Form>
        </Modal>

        {/* Key export */}
        <Modal open={!!keyExport} title={t("导出公钥", "Export public key")} width={600} onCancel={() => setKeyExport(null)} onOk={() => void submitKeyExport()} okText={t("保存到路径", "Save to path")} cancelText={t("关闭", "Close")}>
          {keyExport && (
            <div>
              <div style={{ marginBottom: 6 }}>{t("公钥内容", "Public key")}</div>
              <Input.TextArea rows={4} readOnly value={keyExport.publicKey} />
              <div style={{ margin: "10px 0 4px" }}>{t("保存路径（可留空仅复制内容；目录需存在）", "Save path (optional, directory must exist)")}</div>
              <Input value={keyExport.savePath} onChange={(e) => setKeyExport({ ...keyExport, savePath: e.target.value })} placeholder="C:\\Users\\you\\.ssh\\id_ed25519.pub" />
              <Button size="small" style={{ marginTop: 8 }} onClick={() => { void writeText(keyExport.publicKey).then(() => msg.success(t("已复制", "Copied"))).catch(() => {}); }}>{t("复制公钥", "Copy public key")}</Button>
            </div>
          )}
        </Modal>

        {/* Key change passphrase */}
        <Modal open={!!keyPassModal} title={t("修改私钥口令", "Change key passphrase")} onCancel={() => setKeyPassModal(null)} onOk={() => void submitKeyPass()} okText={t("保存", "Save")} cancelText={t("取消", "Cancel")}>
          {keyPassModal && (
            <div>
              <div className="modal-info-row"><Text type="secondary">{t("密钥", "Key")}:</Text> <Text>{keyPassModal.key.name}</Text></div>
              <div style={{ marginTop: 10 }}>{t("当前口令（未加密则留空）", "Current passphrase (blank if none)")}</div>
              <Input.Password autoComplete="off" value={keyPassModal.oldPass} onChange={(e) => setKeyPassModal({ ...keyPassModal, oldPass: e.target.value })} />
              <div style={{ marginTop: 10 }}>{t("新口令（留空表示移除口令）", "New passphrase (blank removes it)")}</div>
              <Input.Password autoComplete="off" value={keyPassModal.newPass} onChange={(e) => setKeyPassModal({ ...keyPassModal, newPass: e.target.value })} />
            </div>
          )}
        </Modal>

        {/* Key rename */}
        <Modal open={!!keyRenameModal} title={t("重命名密钥", "Rename key")} onCancel={() => setKeyRenameModal(null)} onOk={() => void submitKeyRename()} okText={t("保存", "Save")} cancelText={t("取消", "Cancel")}>
          {keyRenameModal && (
            <Input value={keyRenameModal.name} onChange={(e) => setKeyRenameModal({ ...keyRenameModal, name: e.target.value })} />
          )}
        </Modal>

        {/* Custom theme */}
        <Modal open={customThemeOpen} title={t("新增配色方案", "Add color scheme")} width={620} onCancel={() => setCustomThemeOpen(false)} onOk={() => void submitCustomTheme()} okText={t("保存", "Save")} cancelText={t("取消", "Cancel")} destroyOnHidden>
          <Form form={themeForm} layout="vertical" initialValues={{ dark: true }}>
            <Form.Item name="name" label={t("名称", "Name")} rules={[{ required: true, message: t("请输入名称", "Name is required") }]}><Input /></Form.Item>
            <div className="form-grid-2">
              <Form.Item name="background" label="Background" rules={[{ required: true, message: "#rrggbb" }]}><Input placeholder="#0b1220" /></Form.Item>
              <Form.Item name="foreground" label="Foreground" rules={[{ required: true, message: "#rrggbb" }]}><Input placeholder="#dbe7f3" /></Form.Item>
              <Form.Item name="cursor" label="Cursor"><Input placeholder="#38bdf8" /></Form.Item>
              <Form.Item name="selection" label="Selection"><Input placeholder="#264f78" /></Form.Item>
            </div>
            <Form.Item name="ansi" label={t("16 个 ANSI 颜色（逗号分隔）", "16 ANSI colors (comma separated)")} rules={[{ required: true, message: t("需要 16 个颜色", "16 colors required") }]}>
              <Input.TextArea rows={3} placeholder="#0f172a,#f87171,#4ade80,#facc15,#60a5fa,#c084fc,#22d3ee,#cbd5e1,#64748b,#fca5a5,#86efac,#fde047,#93c5fd,#d8b4fe,#67e8f9,#f8fafc" />
            </Form.Item>
            <Form.Item name="dark" label={t("深色主题", "Dark theme")} valuePropName="checked"><Checkbox /></Form.Item>
          </Form>
        </Modal>

        <RulesModal
          open={rulesModal.open}
          kind={rulesModal.kind}
          onClose={() => { setRulesModal((prev) => ({ ...prev, open: false })); void loadRules(); }}
          t={t}
        />

        <LockSettingsModal
          open={lockSettingsOpen}
          state={lockState}
          onClose={() => setLockSettingsOpen(false)}
          onChanged={(s) => setLockState(s)}
          t={t}
        />

        <Modal
          open={!!zmodemPrompt}
          title={zmodemPrompt?.direction === "download" ? t("Zmodem 接收文件", "Zmodem download") : t("Zmodem 上传文件", "Zmodem upload")}
          width={560}
          onCancel={() => void cancelZmodem()}
          footer={[
            <Button key="cancel" danger onClick={() => void cancelZmodem()}>{t("取消传输", "Cancel")}</Button>,
            <Button key="ok" type="primary" onClick={() => void acceptZmodem()}>{zmodemPrompt?.direction === "download" ? t("接收", "Receive") : t("发送", "Send")}</Button>,
          ]}
          destroyOnHidden
        >
          {zmodemPrompt && zmodemPrompt.direction === "download" ? (
            <div>
              <div style={{ marginBottom: 8 }}>
                {t("远端文件：", "Remote file:")}
                <Text strong>{(zmodemPrompt.files?.[0]?.name) || "download.bin"}</Text>
                {zmodemPrompt.files?.[0]?.size != null && <Text type="secondary">（{Number(zmodemPrompt.files[0].size)} bytes）</Text>}
              </div>
              <div style={{ marginBottom: 4 }}>{t("保存目录（留空使用 Downloads）", "Save folder (blank = Downloads)")}</div>
              <Input value={zmodemDir} onChange={(e) => setZmodemDir(e.target.value)} placeholder="C:\\Users\\you\\Downloads" />
              <div style={{ marginTop: 10, marginBottom: 4 }}>{t("同名文件冲突处理", "Conflict policy")}</div>
              <Select
                style={{ width: "100%" }}
                value={zmodemPolicy}
                onChange={(v) => setZmodemPolicy(v)}
                options={[
                  { value: "rename", label: t("自动重命名", "Rename") },
                  { value: "overwrite", label: t("覆盖", "Overwrite") },
                  { value: "skip", label: t("跳过", "Skip") },
                ]}
              />
            </div>
          ) : (
            <div>
              <div style={{ marginBottom: 4 }}>{t("本地文件路径（每行一个）", "Local file paths (one per line)")}</div>
              <Input.TextArea rows={4} value={zmodemFiles} onChange={(e) => setZmodemFiles(e.target.value)} placeholder="C:\\Users\\you\\file.bin" spellCheck={false} />
            </div>
          )}
        </Modal>

        <Modal
          open={!!zmodemProgress && !zmodemPrompt}
          title={t("Zmodem 传输进行中", "Zmodem transfer in progress")}
          footer={null}
          closable={false}
          maskClosable={false}
        >
          {zmodemProgress && (
            <div>
              <div style={{ marginBottom: 8 }}>
                <Text strong>{zmodemProgress.file_name || (zmodemProgress.direction === "download" ? t("下载", "Download") : t("上传", "Upload"))}</Text>
              </div>
              <Progress
                percent={zmodemProgress.bytes_total > 0 ? Math.min(100, Math.round((Number(zmodemProgress.bytes_done || 0) / Number(zmodemProgress.bytes_total)) * 100)) : 0}
                status={zmodemProgress.status === "failed" ? "exception" : "active"}
              />
              <div style={{ marginTop: 6 }}>
                <Text type="secondary">{Number(zmodemProgress.bytes_done || 0)} / {Number(zmodemProgress.bytes_total || 0)} bytes</Text>
              </div>
            </div>
          )}
        </Modal>

        <Modal
          open={importOpen}
          title={t("导入 Xshell 会话", "Import Xshell sessions")}
          width={620}
          onCancel={() => setImportOpen(false)}
          footer={[
            <Button key="close" onClick={() => setImportOpen(false)}>{t("关闭", "Close")}</Button>,
            <Button key="import" type="primary" loading={importing} onClick={() => void submitImport()}>{t("导入", "Import")}</Button>,
          ]}
          destroyOnHidden
        >
          <div style={{ marginBottom: 6 }}>{t("每个 .xsh 文件路径一行（不导入任何密码或口令）", "One .xsh file path per line (passwords/passphrases are never imported)")}</div>
          <Input.TextArea rows={5} value={importPaths} onChange={(e) => setImportPaths(e.target.value)} placeholder="C:\\Users\\you\\Documents\\NetSarang\\Xshell\\Sessions\\*.xsh" spellCheck={false} />
          <div style={{ marginTop: 10, marginBottom: 6 }}>{t("目标文件夹（可选）", "Target folder (optional)")}</div>
          <Select
            allowClear
            style={{ width: "100%" }}
            value={importFolderId ?? undefined}
            onChange={(v) => setImportFolderId(v ?? null)}
            options={folders.map((f: any) => ({ value: f.id, label: f.name }))}
            placeholder={t("根目录", "Root")}
          />
          {importing && <div style={{ marginTop: 10 }}><Spin size="small" /> {t("正在导入…", "Importing…")}</div>}
          {importReport && (
            <Alert
              style={{ marginTop: 12 }}
              type={Number(importReport.failed || 0) > 0 || Number(importReport.skipped || 0) > 0 ? "warning" : "success"}
              showIcon
              message={t(
                `导入完成：成功 ${importReport.imported ?? 0}，警告 ${importReport.imported_with_warnings ?? 0}，跳过 ${importReport.skipped ?? 0}，失败 ${importReport.failed ?? 0}`,
                `Import finished: imported ${importReport.imported ?? 0}, warnings ${importReport.imported_with_warnings ?? 0}, skipped ${importReport.skipped ?? 0}, failed ${importReport.failed ?? 0}`,
              )}
              description={Array.isArray(importReport.reasons) && importReport.reasons.length ? <div style={{ maxHeight: 140, overflow: "auto", fontSize: 12 }}>{importReport.reasons.slice(0, 30).map((r: any, i: number) => <div key={i}>{typeof r === "string" ? r : JSON.stringify(r)}</div>)}</div> : undefined}
            />
          )}
        </Modal>

        <Modal
          open={syncTargetsOpen}
          title={t("选择同步输入目标", "Sync Input Targets")}
          onCancel={() => setSyncTargetsOpen(false)}
          footer={<Button onClick={() => setSyncTargetsOpen(false)}>{t("完成", "Done")}</Button>}
        >
          <div style={{ marginBottom: 8, color: "var(--rs-muted, #888)" }}>
            {t("当前活跃会话的键盘与粘贴输入会广播到已勾选且已连接的会话；来源会话自动跳过，断线或关闭的会话自动剔除。", "Keyboard and paste input from the active session is broadcast to checked connected sessions; the source is skipped and disconnected/closed tabs are removed automatically.")}
          </div>
          <Space style={{ marginBottom: 8 }}>
            <Button size="small" onClick={() => setSyncTargetIds(connectedTabs.map((tab) => tab.id))}>{t("全选", "Select all")}</Button>
            <Button size="small" onClick={() => setSyncTargetIds([])}>{t("清空", "Clear")}</Button>
          </Space>
          <div style={{ maxHeight: 280, overflow: "auto" }}>
            {connectedTabs.length === 0 && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无已连接的会话", "No connected sessions")} />}
            {connectedTabs.map((tab) => (
              <div key={tab.id} style={{ padding: "4px 0" }}>
                <Checkbox
                  checked={syncTargetIds.includes(tab.id)}
                  onChange={(e) => {
                    setSyncTargetIds((prev) =>
                      e.target.checked ? [...new Set([...prev, tab.id])] : prev.filter((id) => id !== tab.id),
                    );
                  }}
                >
                  {tab.title}{tab.id === activeId ? t("（当前会话）", " (current)") : ""}
                </Checkbox>
              </div>
            ))}
          </div>
        </Modal>

        <Modal
          open={batchOpen}
          title={t("批量发送", "Batch Send")}
          onCancel={() => setBatchOpen(false)}
          onOk={submitBatchSend}
          okText={t("发送", "Send")}
          cancelText={t("取消", "Cancel")}
        >
          <div style={{ marginBottom: 8, color: "var(--rs-muted, #888)" }}>
            {t("将文本一次性发送到所选已连接会话，不改变同步输入开关和后续输入。", "Send text once to the selected connected sessions without changing sync input state or later typing.")}
          </div>
          <Space style={{ marginBottom: 8 }}>
            <Button size="small" onClick={() => setBatchTargetIds(connectedTabs.map((tab) => tab.id))}>{t("全选", "Select all")}</Button>
            <Button size="small" onClick={() => setBatchTargetIds([])}>{t("清空", "Clear")}</Button>
          </Space>
          <div style={{ maxHeight: 180, overflow: "auto", marginBottom: 10 }}>
            {connectedTabs.length === 0 && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无已连接的会话", "No connected sessions")} />}
            {connectedTabs.map((tab) => (
              <div key={tab.id} style={{ padding: "3px 0" }}>
                <Checkbox
                  checked={batchTargetIds.includes(tab.id)}
                  onChange={(e) => {
                    setBatchTargetIds((prev) =>
                      e.target.checked ? [...new Set([...prev, tab.id])] : prev.filter((id) => id !== tab.id),
                    );
                  }}
                >
                  {tab.title}{tab.id === activeId ? t("（当前会话）", " (current)") : ""}
                </Checkbox>
              </div>
            ))}
          </div>
          <Input.TextArea
            rows={4}
            value={batchText}
            onChange={(e) => setBatchText(e.target.value)}
            placeholder={t("输入要发送的文本（多行按 CR 规范化）", "Enter text to send (newlines normalized to CR)")}
            spellCheck={false}
          />
          <div style={{ marginTop: 8 }}>
            <Checkbox checked={batchAutoEnter} onChange={(e) => setBatchAutoEnter(e.target.checked)}>
              {t("末尾自动添加回车", "Append Enter at end")}
            </Checkbox>
          </div>
        </Modal>

        <Modal open={aboutOpen} title={t("关于 RShell", "About RShell")} footer={null} onCancel={() => setAboutOpen(false)}>
          <div style={{ lineHeight: 1.9 }}>
            <div><Text strong>RShell 0.1.0</Text></div>
            <div>{t("基于 Rust + Tauri 2 + React + xterm.js 的 SSH 客户端与 Agent 会话工具。", "SSH client and agent session tool built with Rust, Tauri 2, React and xterm.js.")}</div>
            <div className="modal-info-row"><Text type="secondary">Window ID:</Text> <Text copyable>{startup?.window_id || "-"}</Text></div>
            <div className="modal-info-row"><Text type="secondary">{t("活动会话", "Active sessions")}:</Text> <Text>{tabs.length}</Text></div>
          </div>
        </Modal>

        {dropHint && (
          <div
            className={`tab-drop-hint mode-${dropHint.mode}${dropHint.edge ? ` side-${dropHint.edge}` : ""}`}
            style={{ left: dropHint.left, top: dropHint.top, width: dropHint.width, height: dropHint.height }}
          />
        )}
        {tabDragUi && (
          <div
            className="tab-drag-ghost"
            style={{ left: tabDragUi.x + 12, top: tabDragUi.y + 10 }}
          >
            {tabDragUi.title}
          </div>
        )}
        {lockState.locked && (
          <LockScreen
            state={lockState}
            onUnlocked={(next) => setLockState(next)}
            t={t}
          />
        )}
      </div>
    </ConfigProvider>
  );
}
