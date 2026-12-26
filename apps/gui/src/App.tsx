import { useCallback, useEffect, useRef, useState } from "react";
import { App as AntdApp, Button, Checkbox, Input, Tag, Tooltip } from "antd";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  closeObserver,
  getStartupInfo,
  ipcRequest,
  onCloseRequest,
  onDisconnected,
  onIpcEvent,
  onObserverCommand,
  reconnectIpc,
  toggleObserverFullscreen,
} from "./ipc";
import { TabTerminal } from "./terminal";
import type { EventFrame, ObserverCommand, RpcErr, SessionInfo } from "./types";

interface TabMeta {
  id: string;
  title: string;
  subId?: number;
  syncing: boolean;
  status: "syncing" | "live" | "error";
  info: SessionInfo;
}

interface TerminalEntry {
  tab: TabTerminal;
  layer: HTMLDivElement;
  host: HTMLDivElement;
  info: SessionInfo;
  searchDisp: { dispose: () => void };
}

interface SearchState {
  open: boolean;
  query: string;
  caseSensitive: boolean;
  wholeWord: boolean;
  regex: boolean;
}

const EMPTY_SEARCH: SearchState = {
  open: false,
  query: "",
  caseSensitive: false,
  wholeWord: false,
  regex: false,
};

function rpcCode(e: unknown): string {
  if (e && typeof e === "object" && typeof (e as RpcErr).code === "string") {
    return (e as RpcErr).code;
  }
  return "";
}

function rpcMessage(e: unknown): string {
  if (e && typeof e === "object" && typeof (e as RpcErr).message === "string") {
    return (e as RpcErr).message;
  }
  if (typeof e === "string") return e;
  return "未知错误";
}

function sessionLabel(info: SessionInfo): string {
  if (info.name && info.name.trim()) return info.name;
  if (info.local) return `local:${info.shell || "shell"}`;
  if (info.user && info.host) return `${info.user}@${info.host}`;
  if (info.host) return info.host;
  return info.session_id.slice(0, 8);
}

function describeConnection(info: SessionInfo): string {
  if (info.local) return `本地 ${info.shell}`;
  const host = info.host ?? "";
  const port = info.port ? `:${info.port}` : "";
  const user = info.user ? `${info.user}@` : "";
  return `${user}${host}${port} · ${info.shell}`;
}

function closeReasonText(reason: unknown): string {
  switch (reason) {
    case "idle_timeout":
      return "TTL 到期，会话已结束";
    case "user_kill":
      return "会话已销毁";
    case "ssh_disconnected":
      return "SSH 连接断开，会话已结束";
    case "daemon_shutdown":
      return "daemon 已停止，会话已结束";
    case "local_exit":
      return "本地会话已退出";
    case "gui_disconnected":
      return "GUI 断开，用户会话已结束";
    default:
      return "会话已结束";
  }
}

export default function GuiApp() {
  const { message: msgApi } = AntdApp.useApp();
  const stageRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<any>(null);

  const [tabs, setTabs] = useState<TabMeta[]>([]);
  const tabsRef = useRef<TabMeta[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const activeIdRef = useRef<string | null>(null);
  const [banner, setBanner] = useState<string | null>(null);
  const [reconnecting, setReconnecting] = useState(false);
  const [closing, setClosing] = useState(false);
  const closingRef = useRef(false);

  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [regexMode, setRegexMode] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchResult, setSearchResult] = useState({ index: -1, count: 0 });
  const searchRef = useRef<SearchState>({ ...EMPTY_SEARCH });

  const [menu, setMenu] = useState<{ x: number; y: number; tabId: string } | null>(null);

  const terminals = useRef(new Map<string, TerminalEntry>());
  const sessionSubId = useRef(new Map<string, number>());
  const subMap = useRef(new Map<number, string>());
  const pendingBySub = useRef(new Map<number, EventFrame[]>());
  const ignoredSubIds = useRef(new Set<number>());
  const subGen = useRef(new Map<string, number>());

  const reconnectAttemptRef = useRef(0);
  const reconnectTimerRef = useRef<number | null>(null);
  const scheduleReconnectRef = useRef<() => void>(() => {});

  const getActiveTab = useCallback((): TabTerminal | undefined => {
    const id = activeIdRef.current;
    return id ? terminals.current.get(id)?.tab : undefined;
  }, []);

  const applyTabs = useCallback((updater: (prev: TabMeta[]) => TabMeta[]) => {
    const next = updater(tabsRef.current);
    tabsRef.current = next;
    setTabs(next);
  }, []);

  const setActiveTab = useCallback((id: string | null, focus: boolean) => {
    activeIdRef.current = id;
    setActiveId(id);
    for (const [tid, entry] of terminals.current) {
      const isActive = tid === id;
      entry.layer.classList.toggle("active", isActive);
      if (isActive) {
        entry.tab.refresh();
        if (focus) entry.tab.focus();
      }
    }
  }, []);

  const dropTabLocal = useCallback(
    (id: string) => {
      const entry = terminals.current.get(id);
      if (!entry) return;
      terminals.current.delete(id);
      try {
        entry.searchDisp.dispose();
      } catch {
        // ignore
      }
      entry.tab.dispose();
      entry.layer.remove();
      const current = tabsRef.current;
      const idx = current.findIndex((t) => t.id === id);
      const next = current.filter((t) => t.id !== id);
      tabsRef.current = next;
      setTabs(next);
      if (activeIdRef.current === id) {
        const neighbor = next.length > 0 ? next[Math.min(Math.max(idx, 0), next.length - 1)] : null;
        setActiveTab(neighbor ? neighbor.id : null, false);
      }
    },
    [setActiveTab],
  );

  const removeTab = useCallback(
    (id: string, unsubscribe: boolean) => {
      const subId = sessionSubId.current.get(id);
      sessionSubId.current.delete(id);
      subGen.current.set(id, (subGen.current.get(id) ?? 0) + 1);
      if (subId !== undefined) {
        subMap.current.delete(subId);
        pendingBySub.current.delete(subId);
        ignoredSubIds.current.add(subId);
        if (unsubscribe) {
          void ipcRequest("observer.unsubscribe", { sub_id: subId }).catch(() => {});
        }
      }
      dropTabLocal(id);
    },
    [dropTabLocal],
  );

  const ensureSubscribed = useCallback(
    async (info: SessionInfo) => {
      const id = info.session_id;
      const gen = (subGen.current.get(id) ?? 0) + 1;
      subGen.current.set(id, gen);
      try {
        const res = await ipcRequest<{ sub_id: number }>("observer.subscribe", {
          target: id,
          include_scrollback: true,
        });
        if (!res || typeof res.sub_id !== "number") {
          throw new Error("订阅响应缺少 sub_id");
        }
        if (subGen.current.get(id) !== gen || !terminals.current.has(id)) {
          void ipcRequest("observer.unsubscribe", { sub_id: res.sub_id }).catch(() => {});
          return;
        }
        const old = sessionSubId.current.get(id);
        if (old !== undefined && old !== res.sub_id) {
          subMap.current.delete(old);
          pendingBySub.current.delete(old);
          ignoredSubIds.current.add(old);
          void ipcRequest("observer.unsubscribe", { sub_id: old }).catch(() => {});
        }
        sessionSubId.current.set(id, res.sub_id);
        subMap.current.set(res.sub_id, id);
        applyTabs((prev) => prev.map((t) => (t.id === id ? { ...t, subId: res.sub_id } : t)));
        const buffered = pendingBySub.current.get(res.sub_id);
        pendingBySub.current.delete(res.sub_id);
        if (buffered) {
          const entry = terminals.current.get(id);
          if (entry) {
            for (const ev of buffered) entry.tab.handleEvent(ev);
          }
        }
      } catch (e) {
        if (subGen.current.get(id) !== gen || !terminals.current.has(id)) return;
        const code = rpcCode(e);
        if (code === "SESSION_NOT_FOUND" || code === "PERMISSION_DENIED") {
          removeTab(id, false);
          return;
        }
        applyTabs((prev) =>
          prev.map((t) => (t.id === id ? { ...t, syncing: false, status: "error" } : t)),
        );
        setBanner(`订阅会话失败：${rpcMessage(e)}`);
      }
    },
    [applyTabs, removeTab],
  );

  const resubscribe = useCallback(
    (id: string) => {
      const entry = terminals.current.get(id);
      if (!entry) return;
      entry.tab.resetForResubscribe();
      applyTabs((prev) =>
        prev.map((t) => (t.id === id ? { ...t, syncing: true, status: "syncing" } : t)),
      );
      void ensureSubscribed(entry.info);
    },
    [applyTabs, ensureSubscribed],
  );

  const handleSessionClosed = useCallback(
    (id: string, payload: any) => {
      const meta = tabsRef.current.find((t) => t.id === id);
      msgApi.info({
        content: `${meta?.title ?? id.slice(0, 8)}：${closeReasonText(payload?.reason)}`,
        duration: 3,
      });
      removeTab(id, false);
    },
    [msgApi, removeTab],
  );

  const addTab = useCallback(
    (info: SessionInfo) => {
      const id = info.session_id;
      if (terminals.current.has(id)) return;
      const stage = stageRef.current;
      if (!stage) return;

      const layer = document.createElement("div");
      layer.className = "term-layer";
      layer.dataset.sessionId = id;
      const host = document.createElement("div");
      host.className = "term-host";
      layer.appendChild(host);
      stage.appendChild(layer);

      const isFirst = terminals.current.size === 0;
      const meta: TabMeta = {
        id,
        title: sessionLabel(info),
        syncing: true,
        status: "syncing",
        info,
      };
      const tab = new TabTerminal(host, info, {
        onTitle: (title) => {
          // 设计 06 §6.2.2：有会话名时页签标题固定用名称；无名称时才跟随终端 OSC 标题。
          if (info.name && info.name.trim()) return;
          if (!title) return;
          applyTabs((prev) => prev.map((t) => (t.id === id ? { ...t, title } : t)));
        },
        onClosed: (payload) => handleSessionClosed(id, payload),
        onResync: () => resubscribe(id),
        onSyncState: (syncing) => {
          applyTabs((prev) =>
            prev.map((t) =>
              t.id === id
                ? { ...t, syncing, status: syncing ? "syncing" : "live" }
                : t,
            ),
          );
        },
        onTruncated: () => {
          msgApi.info({
            key: `truncated-${id}`,
            content: "回滚历史超出上限，仅显示最近部分",
          });
        },
      });
      const searchDisp = tab.onSearchResults((ev) => {
        if (activeIdRef.current === id) {
          setSearchResult({ index: ev.resultIndex, count: ev.resultCount });
        }
      });
      terminals.current.set(id, { tab, layer, host, info, searchDisp });
      applyTabs((prev) => [...prev, meta]);
      if (isFirst) {
        setActiveTab(id, false);
      }
      void ensureSubscribed(info);
    },
    [applyTabs, ensureSubscribed, handleSessionClosed, msgApi, resubscribe, setActiveTab],
  );

  const syncSessionList = useCallback(
    async (focusTarget: string | null, _selectFirst: boolean): Promise<boolean> => {
      try {
        const list = await ipcRequest<SessionInfo[]>("session.list", {});
        if (!Array.isArray(list)) {
          throw new Error("session.list 响应不是数组");
        }
        const sorted = [...list].sort(
          (a, b) =>
            String(a.created_at ?? "").localeCompare(String(b.created_at ?? "")) ||
            a.session_id.localeCompare(b.session_id),
        );
        const alive = new Set(sorted.map((s) => s.session_id));
        for (const existing of Array.from(terminals.current.keys())) {
          if (!alive.has(existing)) removeTab(existing, false);
        }
        for (const info of sorted) {
          if (!terminals.current.has(info.session_id)) addTab(info);
        }
        if (focusTarget && terminals.current.has(focusTarget)) {
          setActiveTab(focusTarget, true);
        } else if (!activeIdRef.current && tabsRef.current.length > 0) {
          setActiveTab(tabsRef.current[0].id, false);
        }
        return true;
      } catch (e) {
        if (closingRef.current) return false;
        setBanner(`加载会话失败：${rpcMessage(e)}`);
        if (rpcCode(e) === "DAEMON_UNAVAILABLE") {
          scheduleReconnectRef.current();
        }
        return false;
      }
    },
    [addTab, removeTab, setActiveTab],
  );

  const handleIpcEvent = useCallback((ev: EventFrame) => {
    const sid = ev.sub_id;
    if (sid === undefined || sid === null) return;
    if (ignoredSubIds.current.has(sid)) return;
    const id = subMap.current.get(sid);
    if (!id) {
      const buf = pendingBySub.current.get(sid) ?? [];
      if (buf.length < 8192) buf.push(ev);
      pendingBySub.current.set(sid, buf);
      return;
    }
    const entry = terminals.current.get(id);
    if (entry) entry.tab.handleEvent(ev);
  }, []);

  const clearAllTabsLocal = useCallback(() => {
    for (const id of Array.from(terminals.current.keys())) {
      subGen.current.set(id, (subGen.current.get(id) ?? 0) + 1);
      const entry = terminals.current.get(id);
      if (!entry) continue;
      try {
        entry.searchDisp.dispose();
      } catch {
        // ignore
      }
      entry.tab.dispose();
      entry.layer.remove();
    }
    terminals.current.clear();
    sessionSubId.current.clear();
    subMap.current.clear();
    pendingBySub.current.clear();
    ignoredSubIds.current.clear();
    tabsRef.current = [];
    setTabs([]);
    activeIdRef.current = null;
    setActiveId(null);
  }, []);

  const scheduleReconnect = useCallback(() => {
    if (closingRef.current) return;
    setReconnecting(true);
    setBanner("daemon 连接已断开，正在重连…");
    const attempt = reconnectAttemptRef.current++;
    const delay = [1000, 2000, 4000][Math.min(attempt, 2)] ?? 4000;
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
    }
    reconnectTimerRef.current = window.setTimeout(async () => {
      reconnectTimerRef.current = null;
      try {
        await reconnectIpc();
        reconnectAttemptRef.current = 0;
        setReconnecting(false);
        setBanner(null);
        clearAllTabsLocal();
        await syncSessionList(null, true);
      } catch {
        scheduleReconnectRef.current();
      }
    }, delay);
  }, [clearAllTabsLocal, syncSessionList]);
  scheduleReconnectRef.current = scheduleReconnect;

  const handleDisconnected = useCallback(() => {
    if (closingRef.current) return;
    applyTabs((prev) =>
      prev.map((t) => ({ ...t, syncing: true, status: "error" as const })),
    );
    scheduleReconnectRef.current();
  }, [applyTabs]);

  const handleObserverCommand = useCallback(
    (cmd: ObserverCommand) => {
      if (!cmd || cmd.command !== "ensure_observer") return;
      void (async () => {
        // 新会话通知（focus=false）只增量补页签，不改变当前活动页签；
        // 只有显式 ui.show_session（focus=true）才切换并聚焦目标页签。
        await syncSessionList(cmd.focus ? (cmd.target ?? null) : null, false);
        if (cmd.focus && cmd.target) {
          if (terminals.current.has(cmd.target)) {
            setActiveTab(cmd.target, true);
          } else {
            msgApi.info({ content: "目标会话已结束", duration: 3 });
          }
        }
      })();
    },
    [msgApi, setActiveTab, syncSessionList],
  );

  // ---------------- Search ----------------
  const runSearch = useCallback((direction: "next" | "prev", incremental: boolean) => {
    const s = searchRef.current;
    const tab = getActiveTab();
    if (!tab) return;
    if (!s.open || !s.query) {
      tab.clearSearch();
      setSearchError(null);
      setSearchResult({ index: -1, count: 0 });
      return;
    }
    const opts = {
      caseSensitive: s.caseSensitive,
      wholeWord: s.wholeWord,
      regex: s.regex,
    };
    if (s.regex) {
      try {
        new RegExp(s.query);
      } catch {
        tab.clearSearch();
        setSearchError("正则表达式无效");
        setSearchResult({ index: -1, count: 0 });
        return;
      }
    }
    setSearchError(null);
    const found = direction === "prev" ? tab.searchPrevious(s.query, opts) : tab.searchNext(s.query, opts);
    if (!found) {
      setSearchResult((prev) => (prev.index < 0 ? { index: -1, count: 0 } : prev));
    }
  }, [getActiveTab]);

  const openSearch = useCallback(() => {
    searchRef.current.open = true;
    setSearchOpen(true);
    window.setTimeout(() => {
      searchInputRef.current?.focus?.();
      searchInputRef.current?.select?.();
    }, 0);
  }, []);

  const closeSearch = useCallback(() => {
    searchRef.current.open = false;
    setSearchOpen(false);
    setSearchError(null);
    setSearchResult({ index: -1, count: 0 });
    const tab = getActiveTab();
    if (tab) {
      tab.clearSearch();
      tab.searchVisible(false);
      tab.focus();
    }
  }, [getActiveTab]);

  const onQueryChange = useCallback(
    (value: string) => {
      searchRef.current.query = value;
      setQuery(value);
      runSearch("next", true);
    },
    [runSearch],
  );

  const setSearchOption = useCallback(
    (patch: Partial<Pick<SearchState, "caseSensitive" | "wholeWord" | "regex">>) => {
      Object.assign(searchRef.current, patch);
      if (patch.caseSensitive !== undefined) setCaseSensitive(patch.caseSensitive);
      if (patch.wholeWord !== undefined) setWholeWord(patch.wholeWord);
      if (patch.regex !== undefined) setRegexMode(patch.regex);
      runSearch("next", true);
    },
    [runSearch],
  );

  // 切换页签或打开搜索栏时在新终端中重新执行当前搜索
  useEffect(() => {
    if (!searchOpen || !activeId) return;
    setSearchResult({ index: -1, count: 0 });
    const timer = window.setTimeout(() => {
      runSearch("next", true);
      searchInputRef.current?.focus?.();
      searchInputRef.current?.select?.();
    }, 0);
    return () => window.clearTimeout(timer);
  }, [activeId, searchOpen, runSearch]);

  // ---------------- Clipboard / local actions ----------------
  const copySelection = useCallback(async () => {
    const tab = getActiveTab();
    if (!tab) return;
    const sel = tab.getSelection();
    if (!sel) return;
    try {
      await writeText(sel);
      msgApi.success({ content: "已复制", duration: 1 });
    } catch {
      msgApi.warning({ content: "复制失败", duration: 2 });
    }
  }, [getActiveTab, msgApi]);

  const selectAll = useCallback(() => {
    getActiveTab()?.selectAll();
  }, [getActiveTab]);

  const closeTab = useCallback(
    (id: string) => {
      removeTab(id, true);
    },
    [removeTab],
  );

  const closeTabFromMenu = useCallback(() => {
    if (menu) {
      const id = menu.tabId;
      setMenu(null);
      closeTab(id);
    }
  }, [closeTab, menu]);

  // ---------------- Window close / lifecycle ----------------
  const handleCloseRequest = useCallback(async () => {
    if (closingRef.current) return;
    closingRef.current = true;
    setClosing(true);
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    const subIds = Array.from(sessionSubId.current.values());
    const unsubs = subIds.map((sub) =>
      ipcRequest("observer.unsubscribe", { sub_id: sub }).catch(() => undefined),
    );
    await Promise.race([
      Promise.allSettled(unsubs),
      new Promise((resolve) => window.setTimeout(resolve, 800)),
    ]);
    try {
      await closeObserver();
    } catch {
      // 后端兜底计时器会退出
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlisteners: UnlistenFn[] = [];
    async function init() {
      const [uEvent, uCmd, uClose, uDisconnected] = await Promise.all([
        onIpcEvent(handleIpcEvent),
        onObserverCommand(handleObserverCommand),
        onCloseRequest(() => {
          void handleCloseRequest();
        }),
        onDisconnected(handleDisconnected),
      ]);
      unlisteners = [uEvent, uCmd, uClose, uDisconnected];
      if (cancelled) {
        for (const u of unlisteners) u();
        return;
      }
      try {
        const info = await getStartupInfo();
        if (cancelled) return;
        if (info.connect_error) {
          setBanner(`无法连接 daemon：${info.connect_error}`);
          scheduleReconnectRef.current();
          return;
        }
        await syncSessionList(info.focus_session, true);
      } catch (e) {
        if (cancelled) return;
        setBanner(`初始化失败：${rpcMessage(e)}`);
        scheduleReconnectRef.current();
      }
    }
    void init();
    return () => {
      cancelled = true;
      for (const u of unlisteners) u();
      if (reconnectTimerRef.current !== null) {
        window.clearTimeout(reconnectTimerRef.current);
        reconnectTimerRef.current = null;
      }
    };
  }, [handleCloseRequest, handleDisconnected, handleIpcEvent, handleObserverCommand, syncSessionList]);

  // ---------------- Block local keyboard input / drag&drop / paste ----------------
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.key === "F11") {
        e.preventDefault();
        void toggleObserverFullscreen();
        return;
      }
      const target = e.target as HTMLElement | null;
      const interactive = target?.closest(
        "button, input, textarea:not(.xterm-helper-textarea), .ant-checkbox-wrapper, .search-bar",
      );
      if (interactive) {
        if (e.ctrlKey && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
          e.preventDefault();
          openSearch();
        }
        return;
      }
      if (e.key === "Escape") {
        if (menu) {
          e.preventDefault();
          setMenu(null);
          return;
        }
        if (searchRef.current.open) {
          e.preventDefault();
          closeSearch();
        }
        return;
      }
      if (e.ctrlKey && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        openSearch();
        return;
      }
      const tab = getActiveTab();
      if (!tab) return;
      const k = e.key.toLowerCase();
      if (e.ctrlKey && !e.altKey) {
        const copyCombo =
          (k === "c" && !e.shiftKey) || (k === "c" && e.shiftKey) || e.key === "Insert";
        if (copyCombo) {
          e.preventDefault();
          if (k === "c" || e.key === "Insert") {
            void copySelection();
          }
          return;
        }
        if (k === "a") {
          e.preventDefault();
          selectAll();
          return;
        }
        if (k === "v") {
          e.preventDefault();
          return;
        }
        e.preventDefault();
        return;
      }
      if (!e.ctrlKey && !e.altKey && !e.metaKey) {
        switch (e.key) {
          case "ArrowUp":
            e.preventDefault();
            tab.scrollLines(-1);
            return;
          case "ArrowDown":
            e.preventDefault();
            tab.scrollLines(1);
            return;
          case "PageUp":
            e.preventDefault();
            tab.scrollPages(-1);
            return;
          case "PageDown":
            e.preventDefault();
            tab.scrollPages(1);
            return;
          case "Home":
            e.preventDefault();
            tab.scrollToTop();
            return;
          case "End":
            e.preventDefault();
            tab.scrollToBottom();
            return;
          default:
            break;
        }
      }
      e.preventDefault();
    };
    window.addEventListener("keydown", handler, true);
    return () => window.removeEventListener("keydown", handler, true);
  }, [closeSearch, copySelection, getActiveTab, menu, openSearch, selectAll]);

  useEffect(() => {
    const block = (e: Event) => {
      const t = e.target as HTMLElement | null;
      if (t?.closest?.(".search-bar")) return;
      e.preventDefault();
    };
    document.addEventListener("dragover", block);
    document.addEventListener("drop", block);
    document.addEventListener("paste", block);
    return () => {
      document.removeEventListener("dragover", block);
      document.removeEventListener("drop", block);
      document.removeEventListener("paste", block);
    };
  }, []);

  const activeMeta = tabs.find((t) => t.id === activeId) ?? null;
  const activeEntry = activeId ? terminals.current.get(activeId) : undefined;

  const onTabClick = (id: string) => {
    if (id === activeIdRef.current) {
      if (!searchRef.current.open) getActiveTab()?.focus();
      return;
    }
    setActiveTab(id, !searchRef.current.open);
    if (searchRef.current.open) {
      window.setTimeout(() => {
        searchInputRef.current?.focus?.();
        searchInputRef.current?.select?.();
      }, 0);
    }
  };

  const onStageContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    const id = activeIdRef.current;
    if (!id) return;
    setMenu({ x: Math.min(e.clientX, window.innerWidth - 170), y: Math.min(e.clientY, window.innerHeight - 170), tabId: id });
  };

  return (
    <div className="app-shell">
      <header className="app-header">
        <div className="brand">
          <span className="brand-mark">&gt;_</span>
          <span className="brand-title">RShell 观察窗口</span>
          <Tag color="blue" variant="filled">
            只读
          </Tag>
        </div>
        <div className="header-actions">
          <Button size="small" onClick={openSearch} disabled={!activeId}>
            查找 (Ctrl+F)
          </Button>
          <span className="header-hint">关闭窗口不会结束会话 · F11 切换全屏</span>
        </div>
      </header>

      {banner && (
        <div className={`banner ${reconnecting ? "banner-warn" : "banner-error"}`}>
          <span className="banner-dot" />
          <span>{banner}</span>
        </div>
      )}

      <div className="tab-strip" role="tablist" aria-label="Agent 会话">
        {tabs.length === 0 && <span className="tab-empty-hint">暂无活跃的 Agent 会话</span>}
        {tabs.map((t) => (
          <div
            key={t.id}
            className={`tab-item ${t.id === activeId ? "active" : ""}`}
            role="tab"
            aria-selected={t.id === activeId}
            tabIndex={-1}
            title={`${t.title}\n${t.id}\n${describeConnection(t.info)}`}
            onClick={() => onTabClick(t.id)}
          >
            <span
              className={`status-dot ${
                t.status === "live" ? "dot-green" : t.status === "error" ? "dot-red" : "dot-yellow"
              }`}
            />
            <span className="tab-title">{t.title}</span>
            {t.syncing && <span className="tab-sync">同步中</span>}
            <button
              className="tab-close"
              aria-label="关闭页签"
              title="关闭页签（仅关闭视图，不影响会话）"
              onClick={(e) => {
                e.stopPropagation();
                closeTab(t.id);
              }}
            >
              ×
            </button>
          </div>
        ))}
      </div>

      {searchOpen && (
        <div className="search-bar">
          <Input
            ref={searchInputRef}
            size="small"
            className="search-input"
            placeholder="在回滚缓冲中查找…"
            value={query}
            status={searchError ? "error" : ""}
            allowClear
            onChange={(e) => onQueryChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                runSearch(e.shiftKey ? "prev" : "next", false);
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                closeSearch();
              }
            }}
          />
          <Checkbox
            checked={caseSensitive}
            onChange={(e) => setSearchOption({ caseSensitive: e.target.checked })}
          >
            区分大小写
          </Checkbox>
          <Checkbox
            checked={wholeWord}
            onChange={(e) => setSearchOption({ wholeWord: e.target.checked })}
          >
            全词
          </Checkbox>
          <Checkbox
            checked={regexMode}
            onChange={(e) => setSearchOption({ regex: e.target.checked })}
          >
            正则
          </Checkbox>
          {searchError ? (
            <span className="search-error">{searchError}</span>
          ) : (
            <span className="search-count">
              {query ? `${searchResult.count > 0 ? searchResult.index + 1 : 0}/${searchResult.count}` : ""}
            </span>
          )}
          <Button size="small" onClick={() => runSearch("prev", false)}>
            上一个
          </Button>
          <Button size="small" onClick={() => runSearch("next", false)}>
            下一个
          </Button>
          <Button size="small" type="text" onClick={closeSearch}>
            关闭
          </Button>
        </div>
      )}

      <main className="stage-wrap">
        <div
          ref={stageRef}
          className="term-stage"
          onMouseDown={(e) => {
            if (e.button === 1) e.preventDefault();
          }}
          onAuxClick={(e) => e.preventDefault()}
          onContextMenu={onStageContextMenu}
          onPaste={(e) => e.preventDefault()}
        />
        {tabs.length === 0 && (
          <div className="empty-state">
            <div className="empty-icon">&gt;_</div>
            <div className="empty-title">暂无活跃的 Agent 会话</div>
            <div className="empty-sub">观察窗口只读；关闭窗口不会结束会话</div>
          </div>
        )}
      </main>

      <footer className="status-bar">
        {activeMeta ? (
          <>
            <span className="status-item">
              <span className="status-dot dot-green" />
              {activeMeta.title}
            </span>
            <span className="status-item">ID：{activeMeta.id.slice(0, 8)}</span>
            <span className="status-item">{describeConnection(activeMeta.info)}</span>
            {activeEntry && (
              <span className="status-item">
                {activeEntry.tab.term.cols}×{activeEntry.tab.term.rows}
              </span>
            )}
            <span className="status-item">{activeMeta.info.busy ? "忙碌" : "空闲"}</span>
          </>
        ) : (
          <span className="status-item">无活跃 Agent 会话</span>
        )}
        <span className="status-spacer" />
        <span className="status-item status-muted">只读 · 仅本地查看</span>
      </footer>

      {menu && (
        <>
          <div
            className="menu-backdrop"
            onMouseDown={() => setMenu(null)}
            onContextMenu={(e) => {
              e.preventDefault();
              setMenu(null);
            }}
          />
          <div
            className="context-menu"
            style={{ left: menu.x, top: menu.y }}
            role="menu"
            onMouseDown={(e) => e.stopPropagation()}
          >
            <button
              className="menu-item"
              role="menuitem"
              onClick={() => {
                setMenu(null);
                void copySelection();
              }}
            >
              复制选中
            </button>
            <button
              className="menu-item"
              role="menuitem"
              onClick={() => {
                setMenu(null);
                selectAll();
              }}
            >
              全选
            </button>
            <button
              className="menu-item"
              role="menuitem"
              onClick={() => {
                setMenu(null);
                openSearch();
              }}
            >
              查找
            </button>
            <div className="menu-sep" />
            <button className="menu-item menu-danger" role="menuitem" onClick={closeTabFromMenu}>
              关闭页签
            </button>
          </div>
        </>
      )}

      {closing && (
        <div className="closing-overlay">
          <div className="closing-box">正在关闭观察窗口…</div>
        </div>
      )}
    </div>
  );
}
