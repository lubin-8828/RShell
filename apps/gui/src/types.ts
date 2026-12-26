export interface EventFrame {
  v: number;
  event: string;
  sub_id?: number;
  payload: any;
}

export interface SessionInfo {
  session_id: string;
  name?: string | null;
  state: string;
  shell: string;
  local: boolean;
  host?: string | null;
  port?: number | null;
  user?: string | null;
  cols: number;
  rows: number;
  last_activity: string;
  ttl_seconds: number;
  idle_remaining_seconds: number;
  created_at: string;
  busy: boolean;
  [key: string]: any;
}

export interface StartupInfo {
  mode: "main" | "observer" | string;
  window_id: string;
  focus_session: string | null;
  connect_error: string | null;
  owned_sessions?: any[];
  attach_session?: string | null;
  primary?: boolean;
}

export interface RpcErr {
  code: string;
  message: string;
  details?: any;
}

export interface SnapshotBegin {
  snapshot_id: string;
  seq: number;
  cols: number;
  rows: number;
  title: string | null;
  cursor: { row: number; col: number; visible: boolean; shape: string };
  modes: Record<string, boolean>;
  history_lines: number;
  truncated: boolean;
}

export interface ObserverCommand {
  command: string;
  target?: string | null;
  focus?: boolean;
  reason?: string;
}
