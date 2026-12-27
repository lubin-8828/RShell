import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Alert,
  App as AntdApp,
  Button,
  Checkbox,
  Divider,
  Dropdown,
  Empty,
  Input,
  InputNumber,
  Modal,
  Select,
  Space,
  Switch,
  Tabs,
  Tag,
  Tree,
  Typography,
} from "antd";
import { ipcRequest } from "./ipc";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { getCurrentWebview } from "@tauri-apps/api/webview";

const { Text } = Typography;

function toErr(e: any): { code?: string; message?: string } {
  if (e && typeof e === "object") {
    if (e.code || e.message) return { code: e.code, message: e.message || String(e.code) };
    if (e.error && typeof e.error === "object") return e.error;
  }
  return { message: String(e) };
}

function errText(e: any): string {
  const er = toErr(e);
  return er.code ? `${er.code}: ${er.message || ""}` : er.message || "error";
}

/* ------------------------------------------------------------------ */
/* Quick command bar (bottom of session window)                        */
/* ------------------------------------------------------------------ */

export function QuickCommandBar({
  sessionId,
  canSend,
  onSend,
  t,
}: {
  sessionId: string | null;
  canSend: boolean;
  onSend: (data: string) => void;
  t: (zh: string, en: string) => string;
}) {
  const { message: msg } = AntdApp.useApp();
  const [groups, setGroups] = useState<any[]>([]);
  const [commands, setCommands] = useState<any[]>([]);
  const [groupId, setGroupId] = useState<string>("");
  const [collapsed, setCollapsed] = useState(false);
  const [manageOpen, setManageOpen] = useState(false);
  const [newGroup, setNewGroup] = useState("");
  const [cmdLabel, setCmdLabel] = useState("");
  const [cmdText, setCmdText] = useState("");
  const [cmdEnter, setCmdEnter] = useState(true);
  const [editingCommandId, setEditingCommandId] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const r = await ipcRequest("quickcmd.list", {});
      const gs = Array.isArray(r.groups) ? r.groups : [];
      const cs = Array.isArray(r.commands) ? r.commands : [];
      setGroups(gs);
      setCommands(cs);
      setGroupId((cur) => (cur && gs.some((g: any) => g.id === cur) ? cur : gs[0]?.id || ""));
    } catch (e) {
      msg.error(errText(e));
    }
  }, [msg]);

  useEffect(() => { void load(); }, [load]);

  const visible = useMemo(
    () => commands.filter((c) => !groupId || c.groupId === groupId),
    [commands, groupId],
  );

  const fire = (c: any) => {
    if (!canSend) return;
    const text = String(c.text ?? "");
    if (!text) return;
    onSend(`${text}${c.sendEnter !== false ? "\r" : ""}`);
  };

  const addGroup = async () => {
    if (!newGroup.trim()) return;
    try {
      const r = await ipcRequest("quickcmd.group.create", { name: newGroup.trim() });
      setNewGroup("");
      await load();
      if (r?.id) setGroupId(r.id);
    } catch (e) { msg.error(errText(e)); }
  };

  const renameGroup = async () => {
    if (!groupId || !newGroup.trim()) return;
    try {
      await ipcRequest("quickcmd.group.update", { id: groupId, name: newGroup.trim() });
      setNewGroup("");
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const moveGroup = async (idx: number, delta: number) => {
    const next = [...groups];
    const j = idx + delta;
    if (j < 0 || j >= next.length) return;
    [next[idx], next[j]] = [next[j], next[idx]];
    try {
      await ipcRequest("quickcmd.group.reorder", { ids: next.map((g: any) => g.id) });
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const deleteGroup = async (id: string) => {
    try {
      await ipcRequest("quickcmd.group.delete", { id });
      if (groupId === id) setGroupId("");
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const resetCommandForm = () => {
    setEditingCommandId(null);
    setCmdLabel("");
    setCmdText("");
    setCmdEnter(true);
  };

  const startEditCommand = (c: any) => {
    setEditingCommandId(c.id);
    setCmdLabel(c.label || "");
    setCmdText(c.text || "");
    setCmdEnter(c.sendEnter !== false);
  };

  const saveCommand = async () => {
    if (!cmdText.trim()) return;
    try {
      if (editingCommandId) {
        await ipcRequest("quickcmd.command.update", {
          id: editingCommandId,
          label: cmdLabel.trim() || cmdText.trim(),
          text: cmdText.trim(),
          sendEnter: cmdEnter,
        });
      } else {
        await ipcRequest("quickcmd.command.create", {
          groupId: groupId || undefined,
          label: cmdLabel.trim() || cmdText.trim(),
          text: cmdText.trim(),
          sendEnter: cmdEnter,
        });
      }
      resetCommandForm();
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const moveCommand = async (id: string, delta: number) => {
    const list = commands.filter((c) => !groupId || c.groupId === groupId);
    const idx = list.findIndex((c) => c.id === id);
    const j = idx + delta;
    if (idx < 0 || j < 0 || j >= list.length) return;
    [list[idx], list[j]] = [list[j], list[idx]];
    try {
      await ipcRequest("quickcmd.command.reorder", { ids: list.map((c: any) => c.id) });
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const deleteCommand = async (id: string) => {
    try {
      await ipcRequest("quickcmd.command.delete", { id });
      if (editingCommandId === id) resetCommandForm();
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  if (!sessionId) return null;
  return (
    <div className="quickcmd-bar" aria-label={t("快速命令栏", "Quick command bar")}>
      <Button
        size="small"
        type="text"
        className="quickcmd-collapse"
        title={collapsed ? t("展开快速命令", "Expand quick commands") : t("收起快速命令", "Collapse quick commands")}
        onClick={() => setCollapsed((v) => !v)}
      >
        {collapsed ? "▸" : "▾"} {t("快速命令", "Quick Commands")}
      </Button>
      <Select
        size="small"
        className="quickcmd-group"
        value={groupId || undefined}
        placeholder={t("分组", "Group")}
        options={groups.map((g) => ({ value: g.id, label: g.name }))}
        onChange={setGroupId}
      />
      {!collapsed && (
        <div className="quickcmd-buttons">
          {visible.length === 0 && (
            <span className="quickcmd-empty">{t("暂无快速命令，点击“管理”添加", "No quick commands. Click Manage to add.")}</span>
          )}
          {visible.map((c) => (
            <Button
              key={c.id}
              size="small"
              className="quickcmd-btn"
              disabled={!canSend}
              title={canSend ? c.text : t("当前会话不可发送输入", "Input is not allowed in this session")}
              onClick={() => fire(c)}
            >
              {c.label || c.text}
            </Button>
          ))}
        </div>
      )}
      <Button size="small" className="quickcmd-manage" onClick={() => setManageOpen(true)}>
        {t("管理", "Manage")}
      </Button>
      <Modal
        open={manageOpen}
        title={t("管理快速命令", "Manage Quick Commands")}
        width={720}
        footer={null}
        onCancel={() => setManageOpen(false)}
      >
        <Space direction="vertical" style={{ width: "100%" }} size="middle">
          <Space wrap>
            <Input
              placeholder={t("分组名称（用于新建或重命名）", "Group name (new or rename)")}
              value={newGroup}
              onChange={(e) => setNewGroup(e.target.value)}
              style={{ width: 240 }}
              onPressEnter={() => void (groupId ? renameGroup() : addGroup())}
            />
            <Button type="primary" onClick={() => void addGroup()} disabled={!newGroup.trim()}>
              {t("新建分组", "New group")}
            </Button>
            {groupId && (
              <Button size="small" onClick={() => void renameGroup()} disabled={!newGroup.trim()}>
                {t("重命名当前分组", "Rename group")}
              </Button>
            )}
            <span className="quickcmd-hint">{t("当前分组：", "Current group: ")}</span>
            <Select
              size="small"
              style={{ width: 180 }}
              value={groupId || undefined}
              options={groups.map((g) => ({ value: g.id, label: g.name }))}
              onChange={setGroupId}
            />
            {groupId && (
              <>
                <Button size="small" disabled={groups.findIndex((g: any) => g.id === groupId) <= 0}
                  onClick={() => void moveGroup(groups.findIndex((g: any) => g.id === groupId), -1)}>↑</Button>
                <Button size="small" disabled={groups.findIndex((g: any) => g.id === groupId) >= groups.length - 1}
                  onClick={() => void moveGroup(groups.findIndex((g: any) => g.id === groupId), 1)}>↓</Button>
                <Button size="small" danger onClick={() => void deleteGroup(groupId)}>
                  {t("删除分组", "Delete group")}
                </Button>
              </>
            )}
          </Space>
          <div className="quickcmd-manage-list">
            {commands.filter((c) => !groupId || c.groupId === groupId).map((c, idx, arr) => (
              <div key={c.id} className="quickcmd-manage-row">
                <span className="quickcmd-manage-name">{c.label || c.text}</span>
                <code>{c.text}</code>
                <Button size="small" disabled={idx === 0} onClick={() => void moveCommand(c.id, -1)}>↑</Button>
                <Button size="small" disabled={idx === arr.length - 1} onClick={() => void moveCommand(c.id, 1)}>↓</Button>
                <Button size="small" onClick={() => startEditCommand(c)}>
                  {t("编辑", "Edit")}
                </Button>
                <Button size="small" danger onClick={() => void deleteCommand(c.id)}>
                  {t("删除", "Delete")}
                </Button>
              </div>
            ))}
            {commands.filter((c) => !groupId || c.groupId === groupId).length === 0 && (
              <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("当前分组暂无命令", "No commands in this group")} />
            )}
          </div>
          <Divider style={{ margin: "4px 0" }} />
          <Space wrap>
            <Input
              placeholder={t("按钮名称", "Button label")}
              value={cmdLabel}
              onChange={(e) => setCmdLabel(e.target.value)}
              style={{ width: 160 }}
            />
            <Input
              placeholder={t("命令文本", "Command text")}
              value={cmdText}
              onChange={(e) => setCmdText(e.target.value)}
              style={{ width: 280 }}
              onPressEnter={() => void saveCommand()}
            />
            <Checkbox checked={cmdEnter} onChange={(e) => setCmdEnter(e.target.checked)}>
              {t("回车", "Enter")}
            </Checkbox>
            <Button type="primary" onClick={() => void saveCommand()} disabled={!cmdText.trim()}>
              {editingCommandId ? t("保存修改", "Save changes") : t("添加命令", "Add command")}
            </Button>
            {editingCommandId && (
              <Button onClick={resetCommandForm}>{t("取消编辑", "Cancel")}</Button>
            )}
          </Space>
        </Space>
      </Modal>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* SFTP tree browser                                                   */
/* ------------------------------------------------------------------ */

type SftpEntry = {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  mode: number;
  permissions?: string;
  mtime?: number;
};

function joinRemote(dir: string, name: string): string {
  if (!dir) return "/" + name;
  return dir.replace(/\/+$/, "") + "/" + name;
}

function joinLocal(dir: string, name: string): string {
  if (!dir) return name;
  return dir.replace(/[\\/]+$/, "") + (dir.includes("\\") ? "\\" : "/") + name;
}

function formatSize(n: any): string {
  const num = Number(n || 0);
  if (num < 1024) return `${num} B`;
  if (num < 1024 * 1024) return `${(num / 1024).toFixed(1)} KB`;
  return `${(num / 1024 / 1024).toFixed(2)} MB`;
}

const EDITOR_ENCODINGS = [
  { value: "utf-8", label: "UTF-8" },
  { value: "gbk", label: "GBK" },
  { value: "gb18030", label: "GB18030" },
  { value: "big5", label: "Big5" },
  { value: "shift_jis", label: "Shift_JIS" },
  { value: "utf-16le", label: "UTF-16LE" },
];

export function SftpPanel({
  sessionId,
  isLocal,
  connected,
  t,
}: {
  sessionId: string | null;
  isLocal: boolean;
  connected: boolean;
  t: (zh: string, en: string) => string;
}) {
  const { message: msg } = AntdApp.useApp();
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [remoteRoot, setRemoteRoot] = useState("");
  const [localRoot, setLocalRoot] = useState("");
  const [remotePathInput, setRemotePathInput] = useState("");
  const [localPathInput, setLocalPathInput] = useState("");
  const [remoteCwd, setRemoteCwd] = useState("/");
  const [localCwd, setLocalCwd] = useState("");
  const [remoteChildren, setRemoteChildren] = useState<Record<string, SftpEntry[]>>({});
  const [localChildren, setLocalChildren] = useState<Record<string, SftpEntry[]>>({});
  const [remoteIndex, setRemoteIndex] = useState<Record<string, SftpEntry>>({});
  const [localIndex, setLocalIndex] = useState<Record<string, SftpEntry>>({});
  const [remoteExpanded, setRemoteExpanded] = useState<string[]>([]);
  const [localExpanded, setLocalExpanded] = useState<string[]>([]);
  const [selectedRemote, setSelectedRemote] = useState<SftpEntry | null>(null);
  const [selectedLocal, setSelectedLocal] = useState<SftpEntry | null>(null);
  const [transfers, setTransfers] = useState<any[]>([]);
  const [dragHover, setDragHover] = useState(false);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const clearingRef = useRef(false);
  const dropInfoRef = useRef<{ remoteCwd: string; targetDir: string; conflict: string }>({ remoteCwd: "/", targetDir: "/", conflict: "ask" });
  const [conflict, setConflict] = useState("ask");
  const [newDirOpen, setNewDirOpen] = useState(false);
  const [newDirPath, setNewDirPath] = useState("");
  const [newDirParent, setNewDirParent] = useState("");
  const [renameEntry, setRenameEntry] = useState<{ entry: SftpEntry; side: "local" | "remote" } | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [chmodEntry, setChmodEntry] = useState<SftpEntry | null>(null);
  const [chmodValue, setChmodValue] = useState("644");
  const [editorOpen, setEditorOpen] = useState(false);
  const [editorPath, setEditorPath] = useState("");
  const [editorText, setEditorText] = useState("");
  const [editorEncoding, setEditorEncoding] = useState("utf-8");
  const [editorNewline, setEditorNewline] = useState("lf");
  const [editorMtime, setEditorMtime] = useState<number | undefined>(undefined);
  const [editorSize, setEditorSize] = useState<number | undefined>(undefined);
  const [saving, setSaving] = useState(false);
  const refreshTimer = useRef<number | null>(null);

  const refreshTransfers = useCallback(async () => {
    if (!sessionId) return;
    try {
      let r = await ipcRequest("sftp.transfer.list", { sessionId });
      let items: any[] = Array.isArray(r.items) ? r.items : [];
      if (!clearingRef.current && items.some((x) => ["completed", "cancelled"].includes(String(x.state)))) {
        clearingRef.current = true;
        try {
          await ipcRequest("sftp.transfer.clear_finished", { sessionId, keepFailed: true });
          r = await ipcRequest("sftp.transfer.list", { sessionId });
          items = Array.isArray(r.items) ? r.items : [];
        } finally {
          clearingRef.current = false;
        }
      }
      setTransfers(items);
    } catch { /* ignore polling errors */ }
  }, [sessionId]);

  const loadRemoteChildren = useCallback(async (path: string) => {
    if (!sessionId) return [] as SftpEntry[];
    const r = await ipcRequest("sftp.list_remote", { sessionId, path });
    const entries: SftpEntry[] = Array.isArray(r.entries) ? r.entries : [];
    setRemoteChildren((prev) => ({ ...prev, [r.path || path]: entries }));
    setRemoteIndex((prev) => {
      const next = { ...prev };
      next[r.path || path] = { name: r.path || path, path: r.path || path, isDir: true, size: 0, mode: 0o755 };
      entries.forEach((e) => { next[e.path] = e; });
      return next;
    });
    return entries;
  }, [sessionId]);

  const loadLocalChildren = useCallback(async (path: string) => {
    const r = await ipcRequest("sftp.list_local", { path });
    const entries: SftpEntry[] = Array.isArray(r.entries) ? r.entries : [];
    const resolved = r.path || path;
    setLocalChildren((prev) => ({ ...prev, [resolved]: entries }));
    setLocalIndex((prev) => {
      const next = { ...prev };
      next[resolved] = { name: resolved, path: resolved, isDir: true, size: 0, mode: 0o755 };
      entries.forEach((e) => { next[e.path] = e; });
      return next;
    });
    return entries;
  }, []);

  const resetRemote = useCallback(async (path: string) => {
    try {
      const r = await ipcRequest("sftp.list_remote", { sessionId, path });
      const resolved = r.path || path || "/";
      const entries: SftpEntry[] = Array.isArray(r.entries) ? r.entries : [];
      setRemoteRoot(resolved);
      setRemoteCwd(resolved);
      setRemotePathInput(resolved);
      setRemoteChildren({ [resolved]: entries });
      const idx: Record<string, SftpEntry> = {
        [resolved]: { name: resolved, path: resolved, isDir: true, size: 0, mode: 0o755 },
      };
      entries.forEach((e) => { idx[e.path] = e; });
      setRemoteIndex(idx);
      setRemoteExpanded([resolved]);
      setSelectedRemote(null);
    } catch (e) {
      setError(errText(e));
    }
  }, [sessionId]);

  const resetLocal = useCallback(async (path: string) => {
    try {
      const r = await ipcRequest("sftp.list_local", { path });
      const resolved = r.path || path || "";
      const entries: SftpEntry[] = Array.isArray(r.entries) ? r.entries : [];
      setLocalRoot(resolved);
      setLocalCwd(resolved);
      setLocalPathInput(resolved);
      setLocalChildren({ [resolved]: entries });
      const idx: Record<string, SftpEntry> = {
        [resolved]: { name: resolved, path: resolved, isDir: true, size: 0, mode: 0o755 },
      };
      entries.forEach((e) => { idx[e.path] = e; });
      setLocalIndex(idx);
      setLocalExpanded([resolved]);
      setSelectedLocal(null);
    } catch (e) {
      setError(errText(e));
    }
  }, []);

  useEffect(() => {
    if (!sessionId || !connected) return;
    if (isLocal) {
      setError(t("本地终端会话不提供 SFTP 文件传输", "SFTP is not available for local terminal sessions"));
      return;
    }
    let cancelled = false;
    (async () => {
      setOpening(true);
      setError(null);
      try {
        const r = await ipcRequest("sftp.open", { sessionId });
        if (cancelled) return;
        const home = r.home || r.cwd || "/";
        await resetRemote(home);
        await resetLocal("");
        await refreshTransfers();
      } catch (e) {
        if (!cancelled) setError(errText(e));
      } finally {
        if (!cancelled) setOpening(false);
      }
    })();
    return () => {
      cancelled = true;
      if (refreshTimer.current) window.clearInterval(refreshTimer.current);
    };
  }, [sessionId, connected, isLocal, refreshTransfers, resetLocal, resetRemote, t]);

  useEffect(() => {
    if (!sessionId || isLocal || !connected) return;
    const h = window.setInterval(() => { void refreshTransfers(); }, 800);
    refreshTimer.current = h;
    return () => window.clearInterval(h);
  }, [sessionId, isLocal, connected, refreshTransfers]);

  const expandRemote = async (entry: SftpEntry) => {
    if (!entry.isDir) return;
    setRemoteExpanded((prev) => (prev.includes(entry.path) ? prev : [...prev, entry.path]));
    if (!remoteChildren[entry.path]) {
      try {
        await loadRemoteChildren(entry.path);
        setRemoteExpanded((prev) => (prev.includes(entry.path) ? prev : [...prev, entry.path]));
      } catch (e) { msg.error(errText(e)); }
    }
  };

  const expandLocal = async (entry: SftpEntry) => {
    if (!entry.isDir) return;
    setLocalExpanded((prev) => (prev.includes(entry.path) ? prev : [...prev, entry.path]));
    if (!localChildren[entry.path]) {
      try {
        await loadLocalChildren(entry.path);
        setLocalExpanded((prev) => (prev.includes(entry.path) ? prev : [...prev, entry.path]));
      } catch (e) { msg.error(errText(e)); }
    }
  };

  const onRemoteLoad = async (node: any) => {
    try { await loadRemoteChildren(String(node.key)); } catch (e) { msg.error(errText(e)); }
  };

  const onLocalLoad = async (node: any) => {
    try { await loadLocalChildren(String(node.key)); } catch (e) { msg.error(errText(e)); }
  };

  const startDownload = async (file: SftpEntry) => {
    if (!sessionId) return;
    if (file.isDir) { msg.warning(t("目录递归下载暂不支持", "Recursive directory download is not supported")); return; }
    const targetDir = selectedLocal?.isDir ? selectedLocal.path : localRoot;
    try {
      await ipcRequest("sftp.transfer.start", {
        sessionId, direction: "download",
        localPath: joinLocal(targetDir, file.name), remotePath: file.path, conflict,
      });
      await refreshTransfers();
    } catch (e) { msg.error(errText(e)); }
  };

  const startUpload = async (file: SftpEntry, remoteDir?: string) => {
    if (!sessionId) return;
    if (file.isDir) { msg.warning(t("目录递归上传暂不支持", "Recursive directory upload is not supported")); return; }
    const targetDir = remoteDir || (selectedRemote?.isDir ? selectedRemote.path : remoteCwd);
    try {
      await ipcRequest("sftp.transfer.start", {
        sessionId, direction: "upload",
        localPath: file.path, remotePath: joinRemote(targetDir, file.name), conflict,
      });
      await refreshTransfers();
    } catch (e) { msg.error(errText(e)); }
  };

  const openEditor = async (entry: SftpEntry) => {
    if (!sessionId) return;
    try {
      const r = await ipcRequest("sftp.file.read", { sessionId, path: entry.path });
      setEditorPath(r.path || entry.path);
      setEditorText(String(r.content ?? ""));
      setEditorEncoding(String(r.encoding || "utf-8"));
      setEditorNewline(String(r.newline || "lf"));
      setEditorMtime(Number(r.mtime || 0));
      setEditorSize(Number(r.size || 0));
      setEditorOpen(true);
    } catch (e) { msg.error(errText(e)); }
  };

  const saveEditor = async () => {
    if (!sessionId) return;
    setSaving(true);
    try {
      await ipcRequest("sftp.file.save", {
        sessionId, path: editorPath, content: editorText,
        encoding: editorEncoding, newline: editorNewline,
        expectedMtime: editorMtime, expectedSize: editorSize,
      });
      msg.success(t("已保存", "Saved"));
      setEditorOpen(false);
      const parent = editorPath.replace(/[\\/][^\\/]*$/, "") || "/";
      if (remoteChildren[parent]) void loadRemoteChildren(parent).catch(() => {});
    } catch (e) { msg.error(errText(e)); }
    finally { setSaving(false); }
  };

  const createRemoteDir = async () => {
    if (!sessionId || !newDirPath.trim()) return;
    try {
      const target = newDirPath.includes("/") || newDirPath.includes("\\")
        ? newDirPath.trim()
        : joinRemote(newDirParent, newDirPath.trim());
      await ipcRequest("sftp.mkdir", { sessionId, path: target });
      setNewDirOpen(false);
      setNewDirPath("");
      await loadRemoteChildren(newDirParent);
    } catch (e) { msg.error(errText(e)); }
  };

  const submitRename = async () => {
    if (!sessionId || !renameEntry || !renameValue.trim()) return;
    try {
      if (renameEntry.side === "remote") {
        const oldPath = renameEntry.entry.path;
        const newPath = joinRemote(oldPath.replace(/[\\/][^\\/]*$/, "") || "/", renameValue.trim());
        await ipcRequest("sftp.rename", { sessionId, oldPath, newPath });
        const parent = oldPath.replace(/[\\/][^\\/]*$/, "") || "/";
        setRenameEntry(null);
        await loadRemoteChildren(parent);
      } else {
        msg.warning(t("本地文件重命名请在资源管理器中操作", "Rename local files in Explorer"));
        setRenameEntry(null);
      }
    } catch (e) { msg.error(errText(e)); }
  };

  const submitChmod = async () => {
    if (!sessionId || !chmodEntry) return;
    try {
      await ipcRequest("sftp.chmod", { sessionId, path: chmodEntry.path, mode: chmodValue });
      setChmodEntry(null);
    } catch (e) { msg.error(errText(e)); }
  };

  const deleteRemote = (entry: SftpEntry) => {
    if (!sessionId) return;
    Modal.confirm({
      title: t("删除确认", "Confirm delete"),
      content: t(`确定删除 ${entry.path} 吗？目录将递归删除。`, `Delete ${entry.path}? Directories are removed recursively.`),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await ipcRequest("sftp.delete", { sessionId, path: entry.path });
          const parent = entry.path.replace(/[\\/][^\\/]*$/, "") || "/";
          await loadRemoteChildren(parent);
        } catch (e) { msg.error(errText(e)); }
      },
    });
  };

  const copyPath = async (p: string) => {
    try {
      
      await writeText(p);
      msg.success(t("已复制路径", "Path copied"));
    } catch (e) { msg.error(errText(e)); }
  };

  const remoteMenu = (entry: SftpEntry, isRoot: boolean) => {
    const items: any[] = [];
    if (entry.isDir) {
      items.push({ key: "open", label: t("打开", "Open") });
      items.push({ key: "mkdir", label: t("新建子目录", "New folder") });
      if (selectedLocal && !selectedLocal.isDir) {
        items.push({ key: "upload", label: t(`上传 ${selectedLocal.name}`, `Upload ${selectedLocal.name}`) });
      }
      if (!isRoot) {
        items.push({ key: "rename", label: t("重命名", "Rename") });
        items.push({ key: "chmod", label: t("修改权限", "Permissions") });
        items.push({ key: "delete", label: t("删除", "Delete"), danger: true });
      }
      items.push({ key: "refresh", label: t("刷新", "Refresh") });
      if (!isRoot) items.push({ key: "copy", label: t("复制路径", "Copy path") });
    } else {
      items.push({ key: "download", label: t("下载", "Download") });
      items.push({ key: "edit", label: t("编辑", "Edit") });
      items.push({ key: "rename", label: t("重命名", "Rename") });
      items.push({ key: "chmod", label: t("修改权限", "Permissions") });
      items.push({ key: "delete", label: t("删除", "Delete"), danger: true });
      items.push({ key: "copy", label: t("复制路径", "Copy path") });
    }
    return (
      <Dropdown
        trigger={["contextMenu"]}
        menu={{
          items,
          onClick: ({ key, domEvent }) => {
            domEvent.stopPropagation();
            if (key === "open") void expandRemote(entry);
            else if (key === "mkdir") { setNewDirParent(entry.path); setNewDirPath(""); setNewDirOpen(true); }
            else if (key === "upload" && selectedLocal) void startUpload(selectedLocal, entry.path);
            else if (key === "download") void startDownload(entry);
            else if (key === "edit") void openEditor(entry);
            else if (key === "rename") { setRenameEntry({ entry, side: "remote" }); setRenameValue(entry.name); }
            else if (key === "chmod") { setChmodEntry(entry); setChmodValue((entry.mode ? entry.mode & 0o777 : 0o644).toString(8)); }
            else if (key === "delete") deleteRemote(entry);
            else if (key === "refresh") void loadRemoteChildren(entry.path).catch((e) => msg.error(errText(e)));
            else if (key === "copy") void copyPath(entry.path);
          },
        }}
      >
        <span
          className={`m3-sftp-node ${selectedRemote?.path === entry.path ? "selected" : ""}`}
          onClick={(e) => { e.stopPropagation(); setSelectedRemote(entry); }}
          onDoubleClick={() => { if (entry.isDir) void expandRemote(entry); else void openEditor(entry); }}
        >
          <span className="m3-sftp-icon">{entry.isDir ? "📁" : "📄"}</span>
          <span className="m3-sftp-name">{isRoot ? entry.path : entry.name}</span>
          {!entry.isDir && <span className="m3-sftp-size">{formatSize(entry.size)}</span>}
        </span>
      </Dropdown>
    );
  };

  const localMenu = (entry: SftpEntry, isRoot: boolean) => {
    const items: any[] = [];
    if (entry.isDir) {
      items.push({ key: "open", label: t("打开", "Open") });
      items.push({ key: "refresh", label: t("刷新", "Refresh") });
      if (selectedLocal && !selectedLocal.isDir) {
        items.push({ key: "upload", label: t(`上传 ${selectedLocal.name}`, `Upload ${selectedLocal.name}`) });
      }
      items.push({ key: "copy", label: t("复制路径", "Copy path") });
    } else {
      items.push({ key: "upload", label: t("上传到远端当前目录", "Upload to remote current folder") });
      items.push({ key: "copy", label: t("复制路径", "Copy path") });
    }
    return (
      <Dropdown
        trigger={["contextMenu"]}
        menu={{
          items,
          onClick: ({ key, domEvent }) => {
            domEvent.stopPropagation();
            if (key === "open") void expandLocal(entry);
            else if (key === "refresh") void loadLocalChildren(entry.path).catch((e) => msg.error(errText(e)));
            else if (key === "upload") {
              if (entry.isDir && selectedLocal) void startUpload(selectedLocal, remoteCwd);
              else void startUpload(entry, remoteCwd);
            }
            else if (key === "copy") void copyPath(entry.path);
          },
        }}
      >
        <span
          className={`m3-sftp-node ${selectedLocal?.path === entry.path ? "selected" : ""}`}
          onClick={(e) => { e.stopPropagation(); setSelectedLocal(entry); }}
          onDoubleClick={() => { if (entry.isDir) void expandLocal(entry); }}
        >
          <span className="m3-sftp-icon">{entry.isDir ? "📁" : "📄"}</span>
          <span className="m3-sftp-name">{isRoot ? entry.path : entry.name}</span>
          {!entry.isDir && <span className="m3-sftp-size">{formatSize(entry.size)}</span>}
        </span>
      </Dropdown>
    );
  };

  const buildTree = (
    root: string,
    children: Record<string, SftpEntry[]>,
    index: Record<string, SftpEntry>,
    renderNode: (entry: SftpEntry, isRoot: boolean) => React.ReactNode,
  ): any[] => {
    const toNode = (e: SftpEntry): any => ({
      key: e.path,
      title: renderNode(e, false),
      isLeaf: !e.isDir,
      children: e.isDir && children[e.path] ? children[e.path].map(toNode) : undefined,
    });
    const rootEntry = index[root];
    if (!rootEntry) return [];
    return [{
      key: root,
      title: renderNode(rootEntry, true),
      isLeaf: false,
      children: (children[root] || []).map(toNode),
    }];
  };

  const remoteTreeData = useMemo(
    () => buildTree(remoteRoot, remoteChildren, remoteIndex, (e, r) => remoteMenu(e, r)),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [remoteRoot, remoteChildren, remoteIndex, selectedRemote, selectedLocal, remoteCwd, t],
  );
  const localTreeData = useMemo(
    () => buildTree(localRoot, localChildren, localIndex, (e, r) => localMenu(e, r)),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [localRoot, localChildren, localIndex, selectedLocal, t],
  );

  const visibleTransfers = transfers.filter((x) => ["queued", "running", "failed"].includes(String(x.state)));
  const failedTransfers = transfers.filter((x) => String(x.state) === "failed");
  dropInfoRef.current = {
    remoteCwd,
    targetDir: selectedRemote?.isDir ? selectedRemote.path : remoteCwd,
    conflict,
  };

  useEffect(() => {
    if (isLocal || !connected || !sessionId) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    const insidePanel = (pos?: { x: number; y: number }) => {
      const el = panelRef.current;
      if (!el || !pos) return false;
      const rect = el.getBoundingClientRect();
      const scale = window.devicePixelRatio || 1;
      const x = pos.x / scale;
      const y = pos.y / scale;
      return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
    };
    const uploadPaths = async (paths: string[]) => {
      const info = dropInfoRef.current;
      for (const localPath of paths) {
        const name = localPath.split(/[\\/]/).filter(Boolean).pop() || localPath;
        try {
          await ipcRequest("sftp.transfer.start", {
            sessionId,
            direction: "upload",
            localPath,
            remotePath: joinRemote(info.targetDir, name),
            conflict: info.conflict,
          });
        } catch (e) { msg.error(errText(e)); }
      }
      await refreshTransfers();
    };
    void getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload as any;
      if (payload.type === "leave") {
        setDragHover(false);
        return;
      }
      const inside = insidePanel(payload.position);
      if (payload.type === "enter" || payload.type === "over") {
        setDragHover(inside);
        return;
      }
      if (payload.type === "drop") {
        setDragHover(false);
        if (inside && Array.isArray(payload.paths) && payload.paths.length > 0) {
          void uploadPaths(payload.paths);
        }
      }
    }).then((fn) => {
      if (disposed) fn(); else unlisten = fn;
    }).catch(() => { /* drag-drop unavailable */ });
    return () => {
      disposed = true;
      setDragHover(false);
      unlisten?.();
    };
  }, [sessionId, isLocal, connected, refreshTransfers, msg]);

  return (
    <div className={"m3-panel m3-sftp" + (dragHover ? " m3-sftp-dragover" : "")} ref={panelRef}>
      <div className="m3-panel-head">
        <span>{t("SFTP 文件", "SFTP Files")}</span>
        <Space size="small">
          <span>{t("冲突处理", "On conflict")}</span>
          <Select
            size="small"
            value={conflict}
            style={{ width: 100 }}
            options={[
              { value: "ask", label: t("询问", "Ask") },
              { value: "overwrite", label: t("覆盖", "Overwrite") },
              { value: "skip", label: t("跳过", "Skip") },
              { value: "rename", label: t("重命名", "Rename") },
            ]}
            onChange={setConflict}
          />
        </Space>
      </div>
      {isLocal ? (
        <Alert type="info" showIcon message={t("本地终端会话不提供 SFTP 文件传输", "SFTP is not available for local terminal sessions")} />
      ) : error ? (
        <Alert type="error" showIcon message={error} action={<Button size="small" onClick={() => setError(null)}>{t("关闭", "Close")}</Button>} />
      ) : opening ? (
        <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("正在打开 SFTP…", "Opening SFTP…")} />
      ) : (
        <>
          <div className="m3-sftp-cols">
            <div className="m3-sftp-col">
              <div className="m3-sftp-col-head">
                <span>{t("本地", "Local")}</span>
                <Input
                  size="small"
                  value={localPathInput}
                  onChange={(e) => setLocalPathInput(e.target.value)}
                  onPressEnter={() => void resetLocal(localPathInput)}
                  placeholder={t("本地路径", "Local path")}
                />
                <Button size="small" onClick={() => void resetLocal(localPathInput)}>{t("前往", "Go")}</Button>
              </div>
              <div className="m3-sftp-tree">
                <Tree
                  blockNode
                  showIcon={false}
                  treeData={localTreeData}
                  expandedKeys={localExpanded}
                  onExpand={(keys) => setLocalExpanded(keys as string[])}
                  loadData={onLocalLoad}
                  selectedKeys={selectedLocal ? [selectedLocal.path] : []}
                />
              </div>
            </div>
            <div className="m3-sftp-col">
              <div className="m3-sftp-col-head">
                <span>{t("远端", "Remote")}</span>
                <Input
                  size="small"
                  value={remotePathInput}
                  onChange={(e) => setRemotePathInput(e.target.value)}
                  onPressEnter={() => void resetRemote(remotePathInput)}
                  placeholder={t("远端路径", "Remote path")}
                />
                <Button size="small" onClick={() => void resetRemote(remotePathInput)}>{t("前往", "Go")}</Button>
              </div>
              <div className="m3-sftp-tree">
                <Tree
                  blockNode
                  showIcon={false}
                  treeData={remoteTreeData}
                  expandedKeys={remoteExpanded}
                  onExpand={(keys) => setRemoteExpanded(keys as string[])}
                  loadData={onRemoteLoad}
                  selectedKeys={selectedRemote ? [selectedRemote.path] : []}
                />
              </div>
            </div>
          </div>
          <div className="m3-sftp-transfer-bar">
            <Space size="small" wrap>
              <Button
                size="small"
                disabled={!selectedLocal || selectedLocal.isDir}
                onClick={() => { if (selectedLocal) void startUpload(selectedLocal, remoteCwd); }}
              >
                {t("上传选中", "Upload selected")}
              </Button>
              <Button
                size="small"
                disabled={!selectedRemote || selectedRemote.isDir}
                onClick={() => { if (selectedRemote) void startDownload(selectedRemote); }}
              >
                {t("下载选中", "Download selected")}
              </Button>
              <Button
                size="small"
                disabled={!selectedRemote?.isDir}
                onClick={() => { if (selectedRemote?.isDir) { setNewDirParent(selectedRemote.path); setNewDirPath(""); setNewDirOpen(true); } }}
              >
                {t("新建目录", "New folder")}
              </Button>
              <span className="m3-sftp-cwd">{t("远端当前目录：", "Remote folder: ")}{remoteCwd}</span>
            </Space>
          </div>
          <div className="m3-sftp-transfers">
            {visibleTransfers.length === 0 && (
              <div className="m3-sftp-transfers-empty">{t("暂无传输任务", "No transfers")}</div>
            )}
            {visibleTransfers.map((tr) => {
              const total = Number(tr.total || 0);
              const done = Number(tr.transferred || 0);
              const pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
              const active = tr.state === "queued" || tr.state === "running";
              return (
                <div key={tr.id} className="m3-transfer-row">
                  <span className="m3-transfer-name" title={tr.remote_path || tr.remotePath}>
                    {tr.direction === "upload" ? "↑ " : "↓ "}{tr.remote_path || tr.remotePath}
                  </span>
                  <span className="m3-transfer-state">{tr.state} {total > 0 ? `${pct}%` : ""}{tr.error ? ` - ${tr.error}` : ""}</span>
                  <span className="m3-transfer-size">{formatSize(done)} / {formatSize(total)}</span>
                  {active && (
                    <Button size="small" danger onClick={() => void ipcRequest("sftp.transfer.cancel", { sessionId, transferId: tr.id }).then(refreshTransfers).catch((e) => msg.error(errText(e)))}>
                      {t("取消", "Cancel")}
                    </Button>
                  )}
                </div>
              );
            })}
            {failedTransfers.length > 0 && (
              <Button size="small" type="link" onClick={() => void ipcRequest("sftp.transfer.clear_finished", { sessionId, keepFailed: false }).then(refreshTransfers).catch((e) => msg.error(errText(e)))}>
                {t("清除失败记录", "Clear failed")}
              </Button>
            )}
          </div>
        </>
      )}
      <Modal open={newDirOpen} title={t("新建远端目录", "New remote folder")} onOk={() => void createRemoteDir()} onCancel={() => setNewDirOpen(false)}>
        <Input placeholder={t("目录名称或绝对路径", "Folder name or absolute path")} value={newDirPath} onChange={(e) => setNewDirPath(e.target.value)} onPressEnter={() => void createRemoteDir()} />
      </Modal>
      <Modal open={!!renameEntry} title={t("重命名", "Rename")} onOk={() => void submitRename()} onCancel={() => setRenameEntry(null)}>
        <Input value={renameValue} onChange={(e) => setRenameValue(e.target.value)} onPressEnter={() => void submitRename()} />
      </Modal>
      <Modal open={!!chmodEntry} title={t("修改权限", "Permissions")} onOk={() => void submitChmod()} onCancel={() => setChmodEntry(null)}>
        <Input value={chmodValue} onChange={(e) => setChmodValue(e.target.value)} placeholder="e.g. 644" />
      </Modal>
      <Modal
        open={editorOpen}
        title={`${t("编辑", "Edit")} ${editorPath}`}
        width={860}
        onCancel={() => setEditorOpen(false)}
        footer={[
          <Button key="cancel" onClick={() => setEditorOpen(false)}>{t("取消", "Cancel")}</Button>,
          <Button key="save" type="primary" loading={saving} onClick={() => void saveEditor()}>{t("保存", "Save")}</Button>,
        ]}
      >
        <Space style={{ marginBottom: 8 }} wrap>
          <Select size="small" value={editorEncoding} style={{ width: 130 }} options={EDITOR_ENCODINGS} onChange={setEditorEncoding} />
          <Select
            size="small"
            value={editorNewline}
            style={{ width: 110 }}
            options={[
              { value: "lf", label: "LF" },
              { value: "crlf", label: "CRLF" },
              { value: "cr", label: "CR" },
            ]}
            onChange={setEditorNewline}
          />
        </Space>
        <Input.TextArea rows={18} value={editorText} onChange={(e) => setEditorText(e.target.value)} />
      </Modal>
      {dragHover && (
        <div className="m3-sftp-drop-overlay">
          <div>{t("松手上传到当前远端目录", "Drop to upload to the current remote folder")}</div>
        </div>
      )}
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Rules center (highlight / trigger)                                  */
/* ------------------------------------------------------------------ */

export function RulesModal({
  open,
  kind,
  onClose,
  t,
}: {
  open: boolean;
  kind: "highlight" | "trigger";
  onClose: () => void;
  t: (zh: string, en: string) => string;
}) {
  const { message: msg } = AntdApp.useApp();
  const [items, setItems] = useState<any[]>([]);
  const [pattern, setPattern] = useState("");
  const [isRegex, setIsRegex] = useState(true);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [foreground, setForeground] = useState("#ffd666");
  const [background, setBackground] = useState("");
  const [bold, setBold] = useState(false);
  const [name, setName] = useState("");
  const [once, setOnce] = useState(false);
  const [cooldown, setCooldown] = useState(1000);
  const [sendText, setSendText] = useState("");
  const [notifyOn, setNotifyOn] = useState(false);
  const [notifyTitle, setNotifyTitle] = useState("");
  const [notifyMessage, setNotifyMessage] = useState("");
  const [soundOn, setSoundOn] = useState(false);

  const load = useCallback(async () => {
    try {
      const r = await ipcRequest<any>(`${kind}.list`, {});
      setItems(Array.isArray(r?.items) ? r.items : []);
    } catch (e) { msg.error(errText(e)); }
  }, [kind, msg]);

  useEffect(() => { if (open) void load(); }, [open, load]);

  const create = async () => {
    if (!pattern.trim()) { msg.warning(t("请输入匹配模式", "Pattern is required")); return; }
    try {
      if (kind === "highlight") {
        await ipcRequest("highlight.create", { pattern, isRegex, caseSensitive, foreground, background, bold, enabled: true });
      } else {
        await ipcRequest("trigger.create", {
          name: name.trim() || pattern,
          pattern,
          isRegex,
          caseSensitive,
          enabled: true,
          oncePerSession: once,
          cooldownMs: Number(cooldown || 0),
          actions: { send: sendText, notify: notifyOn, sound: soundOn, title: notifyTitle, message: notifyMessage },
        });
      }
      setPattern(""); setName(""); setSendText(""); setNotifyTitle(""); setNotifyMessage("");
      setNotifyOn(false); setSoundOn(false); setOnce(false);
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const toggle = async (it: any, enabled: boolean) => {
    try {
      await ipcRequest(`${kind}.update`, { id: it.id, enabled });
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  const remove = async (id: string) => {
    try {
      await ipcRequest(`${kind}.delete`, { id });
      await load();
    } catch (e) { msg.error(errText(e)); }
  };

  return (
    <Modal open={open} onCancel={onClose} footer={null} width={780}
      title={kind === "highlight" ? t("高亮规则", "Highlight Rules") : t("触发规则", "Trigger Rules")}>
      {kind === "trigger" && (
        <Alert type="warning" showIcon style={{ marginBottom: 8 }}
          message={t("发送文本会明文保存在配置中，请勿填写密码；仅用户交互会话生效，Agent 会话永不触发。",
            "Send text is stored in plain configuration; never put passwords there. Applies to interactive user sessions only.")} />
      )}
      <div className="m3-ruleform">
        {kind === "trigger" && (
          <Input size="small" style={{ width: 160 }} value={name} onChange={(e) => setName(e.target.value)} placeholder={t("规则名称", "Rule name")} />
        )}
        <Input size="small" style={{ flex: 1, minWidth: 160 }} value={pattern} onChange={(e) => setPattern(e.target.value)}
          placeholder={kind === "highlight" ? t("高亮匹配（关键词/正则）", "Pattern (keyword/regex)") : t("触发匹配（关键词/正则）", "Trigger pattern (keyword/regex)")} />
        <Checkbox checked={isRegex} onChange={(e) => setIsRegex(e.target.checked)}>{t("正则", "Regex")}</Checkbox>
        <Checkbox checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)}>{t("区分大小写", "Case")}</Checkbox>
        {kind === "highlight" ? (
          <>
            <Input size="small" style={{ width: 100 }} value={foreground} onChange={(e) => setForeground(e.target.value)} placeholder="#ffd666" />
            <Input size="small" style={{ width: 100 }} value={background} onChange={(e) => setBackground(e.target.value)} placeholder={t("背景色", "Background")} />
            <Checkbox checked={bold} onChange={(e) => setBold(e.target.checked)}>{t("加粗", "Bold")}</Checkbox>
            <Button size="small" type="primary" onClick={() => void create()}>{t("添加", "Add")}</Button>
          </>
        ) : (
          <Button size="small" type="primary" onClick={() => void create()}>{t("添加", "Add")}</Button>
        )}
      </div>
      {kind === "trigger" && (
        <div className="m3-ruleform" style={{ marginTop: 6 }}>
          <Checkbox checked={once} onChange={(e) => setOnce(e.target.checked)}>{t("每会话仅一次", "Once per session")}</Checkbox>
          <span>{t("冷却(ms)", "Cooldown (ms)")}</span>
          <InputNumber size="small" min={0} max={600000} value={cooldown} onChange={(v) => setCooldown(Number(v ?? 0))} style={{ width: 110 }} />
          <Input size="small" style={{ width: 170 }} value={sendText} onChange={(e) => setSendText(e.target.value)} placeholder={t("自动发送文本（可空）", "Send text (optional)")} />
          <Checkbox checked={notifyOn} onChange={(e) => setNotifyOn(e.target.checked)}>{t("通知", "Notify")}</Checkbox>
          <Checkbox checked={soundOn} onChange={(e) => setSoundOn(e.target.checked)}>{t("提示音", "Sound")}</Checkbox>
          {notifyOn && (
            <>
              <Input size="small" style={{ width: 130 }} value={notifyTitle} onChange={(e) => setNotifyTitle(e.target.value)} placeholder={t("标题", "Title")} />
              <Input size="small" style={{ width: 150 }} value={notifyMessage} onChange={(e) => setNotifyMessage(e.target.value)} placeholder={t("正文", "Message")} />
            </>
          )}
        </div>
      )}
      <Divider style={{ margin: "10px 0" }} />
      <div className="m3-list" style={{ maxHeight: 330 }}>
        {items.length === 0 && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("暂无规则", "No rules yet")} />}
        {items.map((it) => (
          <div className="m3-item" key={it.id}>
            <Switch size="small" checked={it.enabled !== false} onChange={(v) => void toggle(it, v)} />
            <div className="m3-item-main">
              <div className="m3-item-title">{it.name || it.pattern}</div>
              <div className="m3-item-sub">
                {it.pattern} {it.isRegex !== false ? "· regex" : ""} {it.caseSensitive ? "· Aa" : ""}
                {kind === "highlight" ? ` · fg=${it.foreground || ""} bg=${it.background || ""}` : ` · cooldown=${it.cooldownMs ?? 1000}ms${it.oncePerSession ? " · once" : ""}`}
              </div>
            </div>
            <Button size="small" onClick={() => void remove(it.id)}>×</Button>
          </div>
        ))}
      </div>
    </Modal>
  );
}

/* ------------------------------------------------------------------ */
/* Workspace lock                                                      */
/* ------------------------------------------------------------------ */

export interface LockState {
  locked: boolean;
  has_master_password: boolean;
  auto_lock_minutes: number;
}

export function LockScreen({
  state,
  onUnlocked,
  t,
}: {
  state: LockState;
  onUnlocked: (next: LockState) => void;
  t: (zh: string, en: string) => string;
}) {
  const { message: msg } = AntdApp.useApp();
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);

  const unlock = async () => {
    if (!password) { msg.warning(t("请输入主密码", "Enter master password")); return; }
    setBusy(true);
    try {
      const r = await ipcRequest<any>("lock.unlock", { password });
      setPassword("");
      onUnlocked({ locked: false, has_master_password: true, auto_lock_minutes: Number(r?.auto_lock_minutes || state.auto_lock_minutes || 0) });
    } catch (e) { msg.error(errText(e)); }
    finally { setBusy(false); }
  };

  const reset = async () => {
    try {
      const r = await ipcRequest<any>("lock.reset", {});
      setPassword("");
      onUnlocked({ locked: false, has_master_password: false, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
      msg.success(t("已重置主密码并解锁", "Master password reset; workspace unlocked"));
    } catch (e) { msg.error(errText(e)); }
  };

  return (
    <div className="m3-lock-overlay">
      <div className="m3-lock-card">
        <div className="m3-lock-logo">RShell</div>
        <div className="m3-lock-title">{t("工作区已锁定", "Workspace Locked")}</div>
        <div className="m3-lock-sub">{t("会话仍在后台运行。输入主密码以继续。", "Sessions keep running in the background. Enter the master password to continue.")}</div>
        <Input.Password
          autoFocus
          size="large"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          onPressEnter={() => void unlock()}
          placeholder={t("主密码", "Master password")}
        />
        <Button type="primary" size="large" block loading={busy} onClick={() => void unlock()}>{t("解锁", "Unlock")}</Button>
        <Button type="link" onClick={() => {
          Modal.confirm({
            title: t("忘记主密码？", "Forgot master password?"),
            content: t("重置会清除主密码与自动锁定设置，并解锁工作区；已保存的连接凭据不受影响。",
              "Reset clears the master password and auto-lock setting and unlocks the workspace. Saved connection credentials are unaffected."),
            okText: t("重置并解锁", "Reset & Unlock"),
            cancelText: t("取消", "Cancel"),
            onOk: () => void reset(),
          });
        }}>{t("忘记主密码？", "Forgot master password?")}</Button>
      </div>
    </div>
  );
}

export function LockSettingsModal({
  open,
  state,
  onClose,
  onChanged,
  t,
}: {
  open: boolean;
  state: LockState;
  onClose: () => void;
  onChanged: (s: LockState) => void;
  t: (zh: string, en: string) => string;
}) {
  const { message: msg } = AntdApp.useApp();
  const [pwd, setPwd] = useState("");
  const [confirm, setConfirm] = useState("");
  const [minutes, setMinutes] = useState<number>(state.auto_lock_minutes || 0);
  const [busy, setBusy] = useState(false);

  useEffect(() => { if (open) setMinutes(Number(state.auto_lock_minutes || 0)); }, [open, state.auto_lock_minutes]);

  const savePassword = async () => {
    if (pwd.length < 8) { msg.warning(t("主密码至少 8 个字符", "Master password must be at least 8 characters")); return; }
    if (pwd !== confirm) { msg.warning(t("两次输入不一致", "Passwords do not match")); return; }
    setBusy(true);
    try {
      const r = await ipcRequest<any>("lock.set_password", { password: pwd });
      setPwd(""); setConfirm("");
      onChanged({ locked: false, has_master_password: true, auto_lock_minutes: Number(r?.auto_lock_minutes || minutes) });
      msg.success(t("主密码已设置", "Master password set"));
    } catch (e) { msg.error(errText(e)); }
    finally { setBusy(false); }
  };

  const saveAuto = async () => {
    try {
      const r = await ipcRequest<any>("lock.configure", { autoLockMinutes: Number(minutes || 0) });
      onChanged({ locked: !!r?.locked, has_master_password: !!r?.has_master_password, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
      msg.success(t("自动锁定设置已保存", "Auto-lock setting saved"));
    } catch (e) { msg.error(errText(e)); }
  };

  const lockNow = async () => {
    try {
      const r = await ipcRequest<any>("lock.lock", {});
      onChanged({ locked: !!r?.locked, has_master_password: !!r?.has_master_password, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
      onClose();
    } catch (e) { msg.error(errText(e)); }
  };

  const removePassword = async () => {
    if (!pwd) { msg.warning(t("输入当前主密码以移除", "Enter current master password to remove")); return; }
    try {
      const r = await ipcRequest<any>("lock.remove_password", { password: pwd });
      setPwd(""); setConfirm("");
      onChanged({ locked: false, has_master_password: !!r?.has_master_password, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
      msg.success(t("主密码已移除", "Master password removed"));
    } catch (e) { msg.error(errText(e)); }
  };

  return (
    <Modal open={open} onCancel={onClose} footer={null} title={t("工作区锁定", "Workspace Lock")} width={520}>
      <Space direction="vertical" style={{ width: "100%" }} size="middle">
        <Alert type="info" showIcon
          message={t("锁屏只阻止界面查看与操作，不会断开用户/Agent 会话或 SFTP。",
            "Locking hides the UI; user/agent sessions and SFTP transfers keep running.")} />
        <div>
          <Text strong>{state.has_master_password ? t("修改主密码", "Change master password") : t("设置主密码", "Set master password")}</Text>
          <div className="m3-row" style={{ marginTop: 6 }}>
            <Input.Password value={pwd} onChange={(e) => setPwd(e.target.value)} placeholder={t("主密码（至少 8 字符）", "Master password (min 8 chars)")} />
            <Input.Password value={confirm} onChange={(e) => setConfirm(e.target.value)} placeholder={t("确认主密码", "Confirm password")} />
            <Button type="primary" loading={busy} onClick={() => void savePassword()}>{t("保存", "Save")}</Button>
          </div>
        </div>
        <div className="m3-row">
          <Text>{t("空闲自动锁定（分钟，0 关闭）", "Auto-lock after idle (minutes, 0 = off)")}</Text>
          <InputNumber min={0} max={1440} value={minutes} onChange={(v) => setMinutes(Number(v ?? 0))} style={{ width: 100 }} />
          <Button onClick={() => void saveAuto()}>{t("保存自动锁定", "Save auto-lock")}</Button>
        </div>
        <Divider style={{ margin: "4px 0" }} />
        <Space wrap>
          <Button type="primary" danger disabled={!state.has_master_password} onClick={() => void lockNow()}>{t("立即锁定", "Lock now")}</Button>
          <Button disabled={!state.has_master_password} onClick={() => void removePassword()}>{t("移除主密码", "Remove password")}</Button>
          <Button onClick={() => {
            Modal.confirm({
              title: t("重置主密码？", "Reset master password?"),
              content: t("重置无需旧密码，会清除主密码并解除锁定。", "Reset clears the master password without the old one and unlocks."),
              okText: t("重置", "Reset"),
              onOk: async () => {
                try {
                  const r = await ipcRequest<any>("lock.reset", {});
                  onChanged({ locked: false, has_master_password: false, auto_lock_minutes: Number(r?.auto_lock_minutes || 0) });
                } catch (e) { msg.error(errText(e)); }
              },
            });
          }}>{t("忘记主密码并重置", "Forgot password: reset")}</Button>
        </Space>
      </Space>
    </Modal>
  );
}
