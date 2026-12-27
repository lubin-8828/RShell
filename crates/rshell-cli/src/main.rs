//! `rshell` — headless, agent-friendly CLI for RShell (M0).
//!
//! The CLI is a thin client of the per-user daemon over the local Named Pipe.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use rshell_proto::{EventFrame, IpcClient};
use rshell_types::{
    codes, AuthPromptPayload, HostKeyPolicy, JumpHop, KeyAuth, LocalCreateParams, LocalShellSpec,
    PromptItem, ProxyConfig, RpcError, RpcResult, RunResult, RunStatus, SessionCreateParams,
    SessionCreateResult, SshCreateParams,
};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc::UnboundedReceiver;

const EPIPE_CODE: &str = "__EPIPE__";
const DEFAULT_TIMEOUT: &str = "120s";
const DEFAULT_WAIT_TIMEOUT: &str = "30s";

// ---------------------------------------------------------------------------
// CLI definition
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "rshell",
    version,
    about = "RShell headless CLI（面向 Agent 的 SSH 会话控制）",
    long_about = "RShell headless CLI：面向 Agent 与自动化的 SSH/本地持久会话控制。\n\n核心命令：new / run / send / capture / wait / signal / resize / list / status / show / kill / close / daemon。\n管理与工具能力（配置、凭据、known_hosts、密钥、快速命令、高亮/触发规则、工作区锁定、Xshell 导入，以及自有 Agent 会话的 SFTP）使用 `rshell api <op>` 调用 daemon JSON-RPC 操作。\n会话级操作始终按角色与所有权隔离：CLI 只能访问自己的 Agent 会话，不能访问 GUI 用户会话；Agent 会话不写日志。\n帮助：rshell -help | rshell help [command] | rshell <command> --help",
    after_help = "示例:\n  rshell new user@host --name dev --show --json\n  rshell run -s dev --json -- \"uname -a\"\n  rshell api config.tree.get --json\n  rshell api config.settings.set --params-file settings.json --json\n  rshell api keys.list --json\n  rshell -help\n\n详细 CLI 命令、API 操作目录、权限边界与示例见 skills/rshell/SKILL.md 与 skills/rshell/references/cli-reference.md"
)]
struct Cli {
    /// stdout 只输出一个 JSON 文档（错误也是 JSON）
    #[arg(long, global = true)]
    json: bool,
    /// 目标会话 id 或名称（也可用环境变量 RSHELL_SESSION）
    #[arg(short = 's', long = "session", global = true, value_name = "SESSION")]
    session: Option<String>,
    /// 诊断日志到 stderr
    #[arg(long, global = true)]
    verbose: bool,
    /// 抑制非错误提示
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 创建 Agent 会话（SSH 或 --local 本地会话）
    New(NewArgs),
    /// 在会话中执行命令并等待完成
    Run(RunArgs),
    /// 向会话发送文本或按键
    Send(SendArgs),
    /// 抓取当前屏幕/回滚缓冲
    Capture(CaptureArgs),
    /// 等待输出模式/空闲/run 完成/会话退出
    Wait(WaitArgs),
    /// 向会话注入控制信号
    Signal(SignalArgs),
    /// 调整会话 PTY 尺寸
    Resize(ResizeArgs),
    /// 列出 CLI 可见的 Agent 会话
    List,
    /// 查看单个会话状态
    Status,
    /// 强制打开观察窗口并聚焦（M1 提供）
    Show,
    /// 立即销毁会话（幂等）
    #[command(alias = "close")]
    Kill,
    /// 调用任意 daemon JSON-RPC 操作（配置/密钥/规则/SFTP 等管理能力）
    #[command(
        long_about = "调用任意 daemon JSON-RPC 操作（管理/工具能力，CLI 能力 ≥ GUI）。\n\n用法:\n  rshell api <op> [--params <json> | --params-file <path> | --params-stdin] [--json]\n\n参数必须是 JSON 对象；三种参数来源互斥，省略时为 {}。成功时 stdout 始终输出单个 JSON 结果文档（等价 --json）。会话级操作仍按 owner 校验：CLI 只能操作自己的 Agent 会话，不能访问 GUI 用户会话；Agent 会话 logs.* 返回 LOGGING_NOT_SUPPORTED。\n完整操作目录/参数/示例见 skill references/cli-reference.md。"
    )]
    Api(ApiArgs),
    /// 管理后台 daemon
    Daemon(DaemonArgs),
}

#[derive(Args, Debug)]
struct NewArgs {
    /// [user@]host[:port]
    #[arg(value_name = "SPEC")]
    spec: Option<String>,
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,
    #[arg(long, value_name = "USER")]
    user: Option<String>,
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    #[arg(long, default_value = "auto", value_name = "SHELL")]
    shell: String,
    #[arg(long, default_value_t = 120, value_name = "COLS")]
    cols: u16,
    #[arg(long, default_value_t = 30, value_name = "ROWS")]
    rows: u16,
    #[arg(long, value_name = "DUR")]
    ttl: Option<String>,
    #[arg(long = "accept-new")]
    accept_new: bool,
    #[arg(long = "stdin-answers")]
    stdin_answers: bool,
    #[arg(long, conflicts_with = "no_show")]
    show: bool,
    #[arg(long = "no-show", conflicts_with = "show")]
    no_show: bool,
    #[arg(long)]
    local: bool,
    #[arg(long, value_name = "DIR")]
    cwd: Option<String>,
    #[arg(long, value_name = "LIST")]
    auth: Option<String>,
    #[arg(long = "key", value_name = "PATH")]
    keys: Vec<String>,
    #[arg(long, value_name = "PATH")]
    cert: Option<String>,
    #[arg(long = "key-passphrase-stdin")]
    key_passphrase_stdin: bool,
    #[arg(long = "key-passphrase", value_name = "PASSPHRASE")]
    key_passphrase: Option<String>,
    #[arg(long = "password-stdin")]
    password_stdin: bool,
    #[arg(long, value_name = "PASSWORD")]
    password: Option<String>,
    #[arg(long)]
    agent: bool,
    #[arg(long = "agent-identity", value_name = "ID")]
    agent_identity: Vec<String>,
    #[arg(long, value_name = "URL")]
    proxy: Option<String>,
    #[arg(long = "proxy-user", value_name = "NAME")]
    proxy_user: Option<String>,
    #[arg(long = "proxy-password-env", value_name = "VAR")]
    proxy_password_env: Option<String>,
    #[arg(long = "proxy-password-stdin")]
    proxy_password_stdin: bool,
    #[arg(long = "proxy-password", value_name = "PASSWORD")]
    proxy_password: Option<String>,
    #[arg(long = "jump", value_name = "HOST")]
    jump: Vec<String>,
}

#[derive(Args, Debug)]
struct RunArgs {
    #[arg(long = "command-file", value_name = "PATH")]
    command_file: Option<PathBuf>,
    #[arg(long = "command-stdin")]
    command_stdin: bool,
    #[arg(long, default_value = DEFAULT_TIMEOUT, value_name = "DUR")]
    timeout: String,
    #[arg(long)]
    queue: bool,
    #[arg(long)]
    follow: bool,
    #[arg(long, conflicts_with = "no_show")]
    show: bool,
    #[arg(long = "no-show", conflicts_with = "show")]
    no_show: bool,
    /// 命令参数（用 `--` 分隔，以空格连接为一个字符串）
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Args, Debug)]
struct SendArgs {
    #[arg(long, value_name = "TEXT")]
    text: Option<String>,
    #[arg(long)]
    enter: bool,
    #[arg(long)]
    stdin: bool,
    #[arg(long = "key", value_name = "NAME")]
    keys: Vec<String>,
    #[arg(long, conflicts_with = "no_show")]
    show: bool,
    #[arg(long = "no-show", conflicts_with = "show")]
    no_show: bool,
    #[arg(last = true, value_name = "TEXT")]
    text_parts: Vec<String>,
}

#[derive(Args, Debug)]
struct CaptureArgs {
    #[arg(long, default_value = "screen", value_name = "SCOPE")]
    scope: String,
    #[arg(long)]
    ansi: bool,
    #[arg(long, conflicts_with = "no_show")]
    show: bool,
    #[arg(long = "no-show", conflicts_with = "show")]
    no_show: bool,
}

#[derive(Args, Debug)]
struct WaitArgs {
    #[arg(long, value_name = "REGEX")]
    pattern: Option<String>,
    #[arg(long)]
    include_current: bool,
    #[arg(long, value_name = "DUR")]
    idle: Option<String>,
    #[arg(long, value_name = "RUN_ID")]
    run: Option<String>,
    #[arg(long)]
    exit: bool,
    #[arg(long, default_value = DEFAULT_WAIT_TIMEOUT, value_name = "DUR")]
    timeout: String,
    #[arg(long, conflicts_with = "no_show")]
    show: bool,
    #[arg(long = "no-show", conflicts_with = "show")]
    no_show: bool,
}

#[derive(Args, Debug)]
struct SignalArgs {
    #[arg(value_name = "SIGNAL")]
    signal: String,
}

#[derive(Args, Debug)]
struct ResizeArgs {
    #[arg(long, value_name = "COLS")]
    cols: u16,
    #[arg(long, value_name = "ROWS")]
    rows: u16,
}

#[derive(Args, Debug)]
struct ApiArgs {
    /// daemon JSON-RPC 操作名，如 config.tree.get / keys.list / session.create / sftp.list_remote
    #[arg(value_name = "OP")]
    op: String,
    /// 内联 JSON 参数对象（密码/口令等敏感值请改用 --params-file 或 --params-stdin）
    #[arg(long, value_name = "JSON", conflicts_with_all = ["params_file", "params_stdin"])]
    params: Option<String>,
    /// 从 UTF-8 文件读取 JSON 参数对象
    #[arg(long = "params-file", value_name = "PATH", conflicts_with_all = ["params", "params_stdin"])]
    params_file: Option<PathBuf>,
    /// 从 stdin 读取 JSON 参数对象
    #[arg(long = "params-stdin", conflicts_with_all = ["params", "params_file"])]
    params_stdin: bool,
}

#[derive(Args, Debug)]
struct DaemonArgs {
    #[command(subcommand)]
    cmd: DaemonCmd,
}

#[derive(Subcommand, Debug)]
enum DaemonCmd {
    Start,
    Stop,
    Status,
}

// ---------------------------------------------------------------------------
// Entry point & output helpers
// ---------------------------------------------------------------------------

fn normalize_help_args(mut raw: Vec<String>) -> Vec<String> {
    let mut after_double_dash = false;
    for arg in raw.iter_mut().skip(1) {
        if after_double_dash {
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        if arg == "-help" {
            *arg = "--help".to_string();
        }
    }
    raw
}

fn main() {
    let raw = normalize_help_args(std::env::args().collect());
    let pre_json = raw
        .iter()
        .skip(1)
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--json" || a == "api");
    let cli = match Cli::try_parse_from(&raw) {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            let kind = e.kind();
            if matches!(kind, ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = stdout_write(&e.to_string());
                std::process::exit(0);
            }
            let full = e.to_string();
            let first = full
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("参数错误")
                .trim()
                .trim_start_matches("error:")
                .trim()
                .to_string();
            let err = RpcError::invalid(first);
            if pre_json {
                let _ = print_json(&json!({"error": error_value(&err)}));
            }
            let _ = writeln!(std::io::stderr(), "error[{}]: {}", err.code, err.message);
            std::process::exit(255);
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = rt.block_on(async move { run_cli(cli).await });
    std::process::exit(code);
}

async fn run_cli(cli: Cli) -> i32 {
    let json = cli.json;
    let api_always_json = matches!(&cli.cmd, Cmd::Api(_));
    match execute(cli).await {
        Ok(code) => code,
        Err(e) if e.code == EPIPE_CODE => 0,
        Err(e) => {
            if json || api_always_json {
                let _ = print_json(&json!({"error": error_value(&e)}));
            }
            let _ = writeln!(std::io::stderr(), "error[{}]: {}", e.code, e.message);
            255
        }
    }
}

fn error_value(e: &RpcError) -> Value {
    serde_json::to_value(e).unwrap_or_else(|_| json!({"code": e.code, "message": e.message}))
}

fn stdout_write(s: &str) -> RpcResult<()> {
    let mut out = std::io::stdout().lock();
    match out.write_all(s.as_bytes()).and_then(|_| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
            Err(RpcError::new(EPIPE_CODE, "stdout closed"))
        }
        Err(e) => Err(RpcError::new(
            codes::FILE_IO_ERROR,
            format!("写 stdout 失败: {e}"),
        )),
    }
}

fn print_text(s: &str) -> RpcResult<()> {
    stdout_write(s)
}

fn print_json(v: &Value) -> RpcResult<()> {
    let s = serde_json::to_string(v)
        .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, format!("序列化 JSON 失败: {e}")))?;
    stdout_write(&format!("{s}\n"))
}

fn emit_ndjson(v: &Value) -> RpcResult<()> {
    let s = serde_json::to_string(v)
        .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, format!("序列化 JSON 失败: {e}")))?;
    stdout_write(&format!("{s}\n"))
}

fn invalid(msg: impl Into<String>) -> RpcError {
    RpcError::invalid(msg)
}

// ---------------------------------------------------------------------------
// Top-level command dispatch
// ---------------------------------------------------------------------------

async fn execute(cli: Cli) -> RpcResult<i32> {
    let Cli {
        json,
        session,
        verbose,
        quiet,
        cmd,
    } = cli;
    match cmd {
        Cmd::New(args) => cmd_new(args, json, verbose, quiet).await,
        Cmd::Run(args) => cmd_run(args, json, verbose, quiet, session).await,
        Cmd::Send(args) => cmd_send(args, json, verbose, quiet, session).await,
        Cmd::Capture(args) => cmd_capture(args, json, verbose, quiet, session).await,
        Cmd::Wait(args) => cmd_wait(args, json, verbose, quiet, session).await,
        Cmd::Signal(args) => cmd_signal(args, json, verbose, quiet, session).await,
        Cmd::Resize(args) => cmd_resize(args, json, verbose, quiet, session).await,
        Cmd::List => cmd_list(json, verbose, quiet).await,
        Cmd::Status => cmd_status(json, verbose, quiet, session).await,
        Cmd::Show => cmd_show(json, verbose, quiet, session).await,
        Cmd::Kill => cmd_kill(json, verbose, quiet, session).await,
        Cmd::Api(args) => cmd_api(args, verbose, quiet).await,
        Cmd::Daemon(args) => cmd_daemon(args, json, verbose, quiet).await,
    }
}

fn parse_api_params(args: &ApiArgs) -> RpcResult<Value> {
    let raw = if let Some(inline) = &args.params {
        inline.clone()
    } else if let Some(path) = &args.params_file {
        std::fs::read_to_string(path)
            .map_err(|e| invalid(format!("读取 --params-file 失败：{e}")))?
    } else if args.params_stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| invalid(format!("读取 --params-stdin 失败：{e}")))?;
        buf
    } else {
        "{}".to_string()
    };
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| invalid(format!("API 参数不是合法 JSON：{e}")))?;
    if !value.is_object() {
        return Err(invalid("API 参数必须是 JSON 对象"));
    }
    Ok(value)
}

async fn cmd_api(args: ApiArgs, verbose: bool, quiet: bool) -> RpcResult<i32> {
    let params = parse_api_params(&args)?;
    if verbose {
        let _ = writeln!(
            std::io::stderr(),
            "api: op={} params_bytes={}",
            args.op,
            params.to_string().len()
        );
    }
    let interaction = Interaction::new(false);
    let (client, mut events) = ensure_daemon().await?;
    let result =
        request_with_interaction(&client, &mut events, &args.op, params, &interaction).await?;
    print_json(&result)?;
    let _ = quiet;
    Ok(0)
}

// ---------------------------------------------------------------------------
// New
// ---------------------------------------------------------------------------

async fn cmd_new(args: NewArgs, json: bool, verbose: bool, quiet: bool) -> RpcResult<i32> {
    // Warnings for secrets on the command line are always printed (even --quiet).
    if args.password.is_some() {
        let _ = writeln!(
            std::io::stderr(),
            "warning: --password 会暴露在进程命令行与 shell 历史中，建议改用 --password-stdin 或 RSHELL_PASSWORD_FILE"
        );
    }
    if args.key_passphrase.is_some() {
        let _ = writeln!(
            std::io::stderr(),
            "warning: --key-passphrase 会暴露在进程命令行与 shell 历史中，建议改用 --key-passphrase-stdin 或环境变量"
        );
    }
    if args.proxy_password.is_some() {
        let _ = writeln!(
            std::io::stderr(),
            "warning: --proxy-password 会暴露在进程命令行与 shell 历史中，建议改用 --proxy-password-stdin 或 --proxy-password-env"
        );
    }

    if args.cols == 0 || args.cols > 1000 {
        return Err(invalid("--cols 必须在 1..1000 之间"));
    }
    if args.rows == 0 || args.rows > 1000 {
        return Err(invalid("--rows 必须在 1..1000 之间"));
    }
    let ttl_seconds = validate_ttl(args.ttl.as_deref())?;

    let ssh_args_present = args.spec.is_some()
        || args.host.is_some()
        || args.port.is_some()
        || args.user.is_some()
        || args.auth.is_some()
        || !args.keys.is_empty()
        || args.cert.is_some()
        || args.key_passphrase.is_some()
        || args.key_passphrase_stdin
        || args.password.is_some()
        || args.password_stdin
        || args.agent
        || !args.agent_identity.is_empty()
        || args.accept_new
        || args.proxy.is_some()
        || args.proxy_user.is_some()
        || args.proxy_password_env.is_some()
        || args.proxy_password_stdin
        || args.proxy_password.is_some()
        || !args.jump.is_empty();

    if args.local {
        if ssh_args_present {
            return Err(invalid("--local 不能与主机/SSH/代理/跳板参数同时使用"));
        }
        let shell_spec = parse_local_shell(&args.shell)?;
        if let Some(cwd) = &args.cwd {
            if cwd.trim().is_empty() {
                return Err(invalid("--cwd 不能为空"));
            }
        }
        // `--show` 的显式弹出统一由 finish_new 的 ui.show_session 完成；
        // 这里传 show:false 跳过 session.create 的自动拉起，避免拉起两个观察进程。
        let show_param = if args.no_show || args.show {
            Some(false)
        } else {
            None
        };
        let params = SessionCreateParams {
            name: args.name.clone(),
            ssh: None,
            local: Some(LocalCreateParams {
                shell: shell_spec,
                cwd: args.cwd.as_ref().map(|s| s.trim().to_string()),
            }),
            cols: args.cols,
            rows: args.rows,
            ttl_seconds,
            show: show_param,
            shell: None,
            profile_id: None,
            window_id: None,
            encoding: None,
        };
        return finish_new(&args, params, json, verbose, quiet).await;
    }

    let (host, port, user) = parse_new_target(
        args.spec.as_deref(),
        args.host.as_deref(),
        args.port,
        args.user.as_deref(),
    )?;

    let shell = args.shell.trim().to_ascii_lowercase();
    const SSH_SHELLS: [&str; 7] = ["auto", "bash", "zsh", "sh", "ksh", "powershell", "cmd"];
    if !SSH_SHELLS.contains(&shell.as_str()) {
        return Err(invalid(format!(
            "未知 --shell 值：{}（SSH 允许 auto|bash|zsh|sh|ksh|powershell|cmd）",
            args.shell
        )));
    }

    if args.agent_identity.iter().any(|s| s.trim().is_empty()) {
        return Err(invalid("--agent-identity 不能为空"));
    }
    if [
        args.password_stdin,
        args.key_passphrase_stdin,
        args.proxy_password_stdin,
    ]
    .iter()
    .filter(|x| **x)
    .count()
        > 1
    {
        return Err(invalid(
            "--password-stdin、--key-passphrase-stdin、--proxy-password-stdin 不能同时使用",
        ));
    }

    let auth = parse_auth_list(args.auth.as_deref())?;

    if args.cert.is_some() && args.keys.is_empty() {
        return Err(invalid("--cert 必须配合 --key 使用"));
    }
    if args.key_passphrase_stdin && args.keys.is_empty() {
        return Err(invalid("--key-passphrase-stdin 必须配合 --key 使用"));
    }
    if args.key_passphrase_stdin && args.password_stdin {
        return Err(invalid(
            "不能同时使用 --key-passphrase-stdin 与 --password-stdin",
        ));
    }
    if let Some(cwd) = &args.cwd {
        if cwd.trim().is_empty() {
            return Err(invalid("--cwd 不能为空"));
        }
    }

    // Credential resolution (before any IPC work, as required by design 05 §5.4).
    let password = resolve_password(&args)?;
    let passphrase = resolve_key_passphrase(&args)?;

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut keys: Vec<KeyAuth> = Vec::new();
    let cert_abs = args.cert.as_deref().map(|p| absolutize(&cwd, p));
    for (i, key) in args.keys.iter().enumerate() {
        let key = key.trim();
        if key.is_empty() {
            return Err(invalid("--key 路径不能为空"));
        }
        keys.push(KeyAuth {
            key_path: absolutize(&cwd, key),
            passphrase: passphrase.clone(),
            cert_path: if i == 0 { cert_abs.clone() } else { None },
        });
    }
    if let Some(cert) = args.cert.as_deref() {
        if cert.trim().is_empty() {
            return Err(invalid("--cert 路径不能为空"));
        }
    }

    let proxy = parse_proxy(&args)?;
    let jump_hops = parse_jump_hops(
        &args,
        &host,
        port,
        &user,
        &auth,
        password.as_deref(),
        &keys,
        passphrase.as_deref(),
        cert_abs.as_deref(),
    )?;
    let host_key_policy = if args.accept_new {
        HostKeyPolicy::AcceptNew
    } else {
        HostKeyPolicy::Strict
    };
    let ssh = SshCreateParams {
        host,
        port,
        user,
        auth,
        password,
        keys,
        host_key_policy,
        timeout_ms: None,
        proxy,
        jump_hops,
        use_agent: args.agent,
        keepalive_secs: None,
        term_type: None,
        login_commands: Vec::new(),
        root_switch: None,
    };
    // 同 local 分支：--show 由 finish_new 的 ui.show_session 独占执行，
    // session.create 不再自动拉起观察进程。
    let show_param = if args.no_show || args.show {
        Some(false)
    } else {
        None
    };
    let params = SessionCreateParams {
        name: args.name.clone(),
        ssh: Some(ssh),
        local: None,
        cols: args.cols,
        rows: args.rows,
        ttl_seconds,
        show: show_param,
        shell: Some(shell.clone()),
        profile_id: None,
        window_id: None,
        encoding: None,
    };
    finish_new(&args, params, json, verbose, quiet).await
}

async fn finish_new(
    args: &NewArgs,
    params: SessionCreateParams,
    json: bool,
    verbose: bool,
    quiet: bool,
) -> RpcResult<i32> {
    let params_value = serde_json::to_value(&params)
        .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, format!("构造请求失败: {e}")))?;

    let interaction = Interaction::new(args.stdin_answers);
    let (client, mut events) = ensure_daemon().await?;
    let result_value = request_with_interaction(
        &client,
        &mut events,
        "session.create",
        params_value,
        &interaction,
    )
    .await?;
    let created: SessionCreateResult =
        serde_json::from_value(result_value.clone()).map_err(|e| {
            RpcError::new(
                codes::INTERNAL_ERROR,
                format!("解析 session.create 结果失败: {e}"),
            )
        })?;

    if args.show {
        best_effort_show(&client, &created.session_id).await;
    }

    if json {
        print_json(&result_value)?;
    } else {
        print_text(&format!("session_id: {}\n", created.session_id))?;
        if let Some(name) = &created.name {
            print_text(&format!("name: {name}\n"))?;
        }
        if verbose && !quiet {
            let _ = writeln!(
                std::io::stderr(),
                "connected: {}@{}:{} shell={} cols={} rows={} ttl={}s",
                created.user.as_deref().unwrap_or("-"),
                created.host.as_deref().unwrap_or("-"),
                created.port.unwrap_or(0),
                created.shell,
                created.cols,
                created.rows,
                created.ttl_seconds
            );
        }
    }
    Ok(0)
}

fn parse_local_shell(raw: &str) -> RpcResult<LocalShellSpec> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "auto" => Ok(LocalShellSpec::Auto),
        "powershell" | "pwsh" => Ok(LocalShellSpec::PowerShell),
        "cmd" => Ok(LocalShellSpec::Cmd),
        "wsl" => Ok(LocalShellSpec::Wsl { distro: None }),
        _ => {
            if let Some(distro) = s.strip_prefix("wsl:") {
                let distro = distro.trim();
                if distro.is_empty() {
                    return Err(invalid("--shell wsl:<distro> 缺少发行版名称"));
                }
                Ok(LocalShellSpec::Wsl {
                    distro: Some(distro.to_string()),
                })
            } else {
                Err(invalid(format!(
                    "未知本地 --shell 值：{raw}（允许 auto|powershell|cmd|wsl[:distro]）"
                )))
            }
        }
    }
}

fn parse_proxy(args: &NewArgs) -> RpcResult<Option<ProxyConfig>> {
    let Some(url) = args.proxy.as_deref() else {
        if args.proxy_user.is_some()
            || args.proxy_password_env.is_some()
            || args.proxy_password_stdin
            || args.proxy_password.is_some()
        {
            return Err(invalid(
                "--proxy-user/--proxy-password-* 必须配合 --proxy 使用",
            ));
        }
        return Ok(None);
    };
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(invalid("--proxy 格式应为 http|socks4|socks5://host:port"));
    };
    let kind = scheme.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "http" | "socks4" | "socks5") {
        return Err(invalid(format!(
            "未知 --proxy 协议：{scheme}（允许 http|socks4|socks5）"
        )));
    }
    let rest = rest.trim();
    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('@')
        || rest.chars().any(|c| c.is_whitespace())
    {
        return Err(invalid("--proxy 格式应为 http|socks4|socks5://host:port"));
    }
    let (host, port) = split_host_port(rest)?;
    let Some(port) = port else {
        return Err(invalid("--proxy 缺少端口（格式：scheme://host:port）"));
    };
    if port == 0 || host.trim().is_empty() {
        return Err(invalid("代理主机或端口无效"));
    }
    let username = match args.proxy_user.as_deref() {
        Some(u) => {
            let u = u.trim();
            if u.is_empty() {
                return Err(invalid("--proxy-user 不能为空"));
            }
            Some(u.to_string())
        }
        None => None,
    };
    let wants_password = args.proxy_password_stdin
        || args.proxy_password_env.is_some()
        || args.proxy_password.is_some();
    if wants_password && username.is_none() {
        return Err(invalid("代理密码参数需要同时提供 --proxy-user"));
    }
    let password = if args.proxy_password_stdin {
        let line = read_stdin_line()?;
        match line {
            Some(l) => Some(l),
            None => return Err(invalid("--proxy-password-stdin 未从 stdin 读取到密码")),
        }
    } else if let Some(var) = args.proxy_password_env.as_deref() {
        let var = var.trim();
        if var.is_empty() {
            return Err(invalid("--proxy-password-env 不能为空"));
        }
        let val =
            std::env::var(var).map_err(|_| invalid(format!("环境变量 {var} 未设置或不可读")))?;
        if val.is_empty() {
            return Err(invalid(format!("环境变量 {var} 为空")));
        }
        Some(val)
    } else {
        args.proxy_password.clone()
    };
    Ok(Some(ProxyConfig {
        kind,
        host,
        port,
        username,
        password,
    }))
}

#[allow(clippy::too_many_arguments)]
fn parse_jump_hops(
    args: &NewArgs,
    target_host: &str,
    target_port: u16,
    target_user: &str,
    auth: &[String],
    password: Option<&str>,
    keys: &[KeyAuth],
    passphrase: Option<&str>,
    cert_abs: Option<&str>,
) -> RpcResult<Vec<JumpHop>> {
    let mut raw: Vec<String> = Vec::new();
    for item in &args.jump {
        for part in item.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(invalid("--jump 节点不能为空"));
            }
            raw.push(part.to_string());
        }
    }
    if raw.len() > 8 {
        return Err(invalid("--jump 最多 8 跳"));
    }
    let normalize = |h: &str| h.trim().to_ascii_lowercase();
    let mut seen: HashSet<(String, u16, String)> = HashSet::new();
    seen.insert((normalize(target_host), target_port, target_user.to_string()));
    let mut hops = Vec::with_capacity(raw.len());
    for spec in raw {
        let (user_opt, hostport) = if let Some((u, rest)) = spec.split_once('@') {
            if u.trim().is_empty() || rest.trim().is_empty() {
                return Err(invalid(format!(
                    "--jump 格式应为 [user@]host[:port]：{spec}"
                )));
            }
            (Some(u.trim().to_string()), rest.trim())
        } else {
            (None, spec.as_str())
        };
        let (host, port_opt) = split_host_port(hostport)?;
        let port = port_opt.unwrap_or(22);
        if port == 0 {
            return Err(invalid("--jump 端口必须在 1..65535 之间"));
        }
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid(format!("--jump 主机名非法：{host}")));
        }
        let user = user_opt.unwrap_or_else(|| target_user.to_string());
        if user.chars().any(|c| c.is_control()) {
            return Err(invalid("--jump 用户名包含非法控制字符"));
        }
        if !seen.insert((normalize(&host), port, user.clone())) {
            return Err(invalid(format!(
                "--jump 检测到环路或重复节点：{user}@{host}:{port}"
            )));
        }
        hops.push(JumpHop {
            host,
            port,
            user,
            auth: auth.to_vec(),
            password: password.map(|s| s.to_string()),
            key_path: keys.first().map(|k| k.key_path.clone()),
            key_passphrase: passphrase.map(|s| s.to_string()),
            cert_path: if keys.is_empty() {
                None
            } else {
                cert_abs.map(|s| s.to_string())
            },
            use_agent: args.agent,
        });
    }
    Ok(hops)
}

fn parse_new_target(
    spec: Option<&str>,
    host_opt: Option<&str>,
    port_opt: Option<u16>,
    user_opt: Option<&str>,
) -> RpcResult<(String, u16, String)> {
    let mut spec_host: Option<String> = None;
    let mut spec_port: Option<u16> = None;
    let mut spec_user: Option<String> = None;
    if let Some(spec) = spec {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(invalid("连接目标不能为空"));
        }
        let (u, hostport) = if let Some((u, rest)) = spec.split_once('@') {
            if u.trim().is_empty() || rest.trim().is_empty() {
                return Err(invalid("连接目标格式应为 [user@]host[:port]"));
            }
            (Some(u.trim().to_string()), rest.trim())
        } else {
            (None, spec)
        };
        let (h, p) = split_host_port(hostport)?;
        spec_host = Some(h);
        spec_port = p;
        spec_user = u;
    }

    let host = match host_opt {
        Some(h) => {
            let h = h.trim();
            if h.is_empty() {
                return Err(invalid("--host 不能为空"));
            }
            h.to_string()
        }
        None => match spec_host {
            Some(h) => h,
            None => {
                return Err(invalid(
                    "缺少主机：请提供 [user@]host[:port] 或 --host/--user",
                ))
            }
        },
    };
    let user = match user_opt {
        Some(u) => {
            let u = u.trim();
            if u.is_empty() {
                return Err(invalid("--user 不能为空"));
            }
            u.to_string()
        }
        None => match spec_user {
            Some(u) => u,
            None => return Err(invalid("缺少用户名：请使用 user@host 或 --user")),
        },
    };
    let port = port_opt.or(spec_port).unwrap_or(22);
    if port == 0 {
        return Err(invalid("端口必须在 1..65535 之间"));
    }
    if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("主机名包含非法空白或控制字符"));
    }
    if user.chars().any(|c| c.is_control()) {
        return Err(invalid("用户名包含非法控制字符"));
    }
    Ok((host, port, user))
}

fn split_host_port(hostport: &str) -> RpcResult<(String, Option<u16>)> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err(invalid("IPv6 地址缺少右括号 ]"));
        };
        let host = &rest[..end];
        if host.is_empty() {
            return Err(invalid("IPv6 地址不能为空"));
        }
        let after = &rest[end + 1..];
        if after.is_empty() {
            return Ok((host.to_string(), None));
        }
        let Some(p) = after.strip_prefix(':') else {
            return Err(invalid("目标格式应为 [addr]:port"));
        };
        let port = parse_port(p)?;
        return Ok((host.to_string(), Some(port)));
    }
    let colon_count = hostport.matches(':').count();
    if colon_count == 0 {
        if hostport.is_empty() {
            return Err(invalid("主机不能为空"));
        }
        return Ok((hostport.to_string(), None));
    }
    if colon_count == 1 {
        let (h, p) = hostport.split_once(':').unwrap_or((hostport, ""));
        if h.is_empty() {
            return Err(invalid("主机不能为空"));
        }
        if p.is_empty() {
            return Err(invalid("端口不能为空"));
        }
        let port = parse_port(p)?;
        return Ok((h.to_string(), Some(port)));
    }
    // Multiple colons without brackets: treat as raw IPv6 host (port unsupported unless bracketed).
    Ok((hostport.to_string(), None))
}

fn parse_port(p: &str) -> RpcResult<u16> {
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid(format!("无效端口：{p}")));
    }
    let port: u32 = p.parse().map_err(|_| invalid(format!("无效端口：{p}")))?;
    if port == 0 || port > 65535 {
        return Err(invalid("端口必须在 1..65535 之间"));
    }
    Ok(port as u16)
}

fn parse_auth_list(raw: Option<&str>) -> RpcResult<Vec<String>> {
    const DEFAULT_AUTH: [&str; 5] = [
        "publickey",
        "cert",
        "agent",
        "password",
        "keyboard-interactive",
    ];
    const ALLOWED: [&str; 5] = [
        "publickey",
        "cert",
        "agent",
        "password",
        "keyboard-interactive",
    ];
    match raw {
        None => Ok(DEFAULT_AUTH.iter().map(|s| s.to_string()).collect()),
        Some(s) => {
            let mut out = Vec::new();
            for part in s.split(',') {
                let p = part.trim().to_ascii_lowercase();
                if p.is_empty() {
                    return Err(invalid("--auth 包含空的认证方式"));
                }
                if !ALLOWED.contains(&p.as_str()) {
                    return Err(invalid(format!(
                        "未知 --auth 值：{p}（允许 publickey,cert,agent,password,keyboard-interactive）"
                    )));
                }
                out.push(p);
            }
            if out.is_empty() {
                return Err(invalid("--auth 不能为空"));
            }
            Ok(out)
        }
    }
}

fn resolve_password(args: &NewArgs) -> RpcResult<Option<String>> {
    if args.password_stdin {
        let line = read_stdin_line()?;
        return match line {
            Some(l) => Ok(Some(l)),
            None => Err(invalid("--password-stdin 未从 stdin 读取到密码")),
        };
    }
    if let Some(p) = &args.password {
        return Ok(Some(p.clone()));
    }
    if let Ok(path) = std::env::var("RSHELL_PASSWORD_FILE") {
        if !path.is_empty() {
            return Ok(Some(read_first_line_file(&path, "RSHELL_PASSWORD_FILE")?));
        }
    }
    if let Ok(p) = std::env::var("RSHELL_PASSWORD") {
        return Ok(Some(p));
    }
    Ok(None)
}

fn resolve_key_passphrase(args: &NewArgs) -> RpcResult<Option<String>> {
    if args.key_passphrase_stdin {
        let line = read_stdin_line()?;
        return match line {
            Some(l) => Ok(Some(l)),
            None => Err(invalid("--key-passphrase-stdin 未从 stdin 读取到口令")),
        };
    }
    if let Some(p) = &args.key_passphrase {
        return Ok(Some(p.clone()));
    }
    if let Ok(p) = std::env::var("RSHELL_KEY_PASSPHRASE") {
        return Ok(Some(p));
    }
    if let Ok(path) = std::env::var("RSHELL_KEY_PASSPHRASE_FILE") {
        if !path.is_empty() {
            return Ok(Some(read_first_line_file(
                &path,
                "RSHELL_KEY_PASSPHRASE_FILE",
            )?));
        }
    }
    Ok(None)
}

fn read_first_line_file(path: &str, what: &str) -> RpcResult<String> {
    let file = std::fs::File::open(path)
        .map_err(|e| invalid(format!("{what} 文件不可读（{path}）: {e}")))?;
    let mut reader = std::io::BufReader::new(file);
    let mut buf = String::new();
    let n = reader
        .read_line(&mut buf)
        .map_err(|e| invalid(format!("{what} 读取失败（{path}）: {e}")))?;
    if n == 0 {
        return Err(invalid(format!("{what} 文件为空：{path}")));
    }
    strip_line_ending(&mut buf);
    Ok(buf)
}

fn strip_line_ending(s: &mut String) {
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
}

fn read_stdin_line() -> RpcResult<Option<String>> {
    let mut buf = String::new();
    match std::io::stdin().read_line(&mut buf) {
        Ok(0) => Ok(None),
        Ok(_) => {
            strip_line_ending(&mut buf);
            Ok(Some(buf))
        }
        Err(e) => Err(invalid(format!("读取 stdin 失败: {e}"))),
    }
}

fn absolutize(cwd: &Path, raw: &str) -> String {
    let p = Path::new(raw);
    if p.is_absolute() {
        raw.to_string()
    } else {
        cwd.join(p).to_string_lossy().into_owned()
    }
}

fn validate_ttl(raw: Option<&str>) -> RpcResult<Option<u64>> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let ms = parse_duration_ms(s)?;
            if !(60_000..=604_800_000).contains(&ms) {
                return Err(invalid("--ttl 超出范围（60s–7d）"));
            }
            if ms % 1000 != 0 {
                return Err(invalid("--ttl 必须为整数秒"));
            }
            Ok(Some(ms / 1000))
        }
    }
}

fn parse_duration_ms(raw: &str) -> RpcResult<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(invalid("时长不能为空"));
    }
    let lower = s.to_ascii_lowercase();
    let (num, mult): (&str, u64) = if let Some(n) = lower.strip_suffix("ms") {
        (n, 1)
    } else if let Some(n) = lower.strip_suffix('s') {
        (n, 1_000)
    } else if let Some(n) = lower.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = lower.strip_suffix('h') {
        (n, 3_600_000)
    } else if let Some(n) = lower.strip_suffix('d') {
        (n, 86_400_000)
    } else {
        (lower.as_str(), 1_000)
    };
    let num = num.trim();
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid(format!("无效时长：{raw}")));
    }
    let n: u64 = num
        .parse()
        .map_err(|_| invalid(format!("无效时长：{raw}")))?;
    n.checked_mul(mult)
        .ok_or_else(|| invalid(format!("时长溢出：{raw}")))
}

// ---------------------------------------------------------------------------
// Authentication interaction
// ---------------------------------------------------------------------------

struct Interaction {
    stdin_answers: bool,
    tty: bool,
}

impl Interaction {
    fn new(stdin_answers: bool) -> Self {
        Self {
            stdin_answers,
            tty: console::is_stdin_tty(),
        }
    }
}

fn prompts_for(payload: &AuthPromptPayload) -> Vec<PromptItem> {
    if let Some(items) = &payload.prompts {
        if !items.is_empty() || payload.kind == "keyboard_interactive" {
            return items.clone();
        }
    }
    vec![PromptItem {
        label: payload
            .prompt
            .clone()
            .unwrap_or_else(|| "Password: ".to_string()),
        echo: payload.echo.unwrap_or(false),
    }]
}

fn cancel_details_value(payload: &AuthPromptPayload, remaining: Vec<PromptItem>) -> Value {
    let mut map = Map::new();
    map.insert("request_id".into(), json!(payload.request_id));
    map.insert("kind".into(), json!(payload.kind));
    if let Some(hop) = payload.hop_index {
        map.insert("hop_index".into(), json!(hop));
    }
    if let Some(instruction) = &payload.instruction {
        map.insert("instruction".into(), json!(instruction));
    }
    if let Some(name) = &payload.name {
        map.insert("name".into(), json!(name));
    }
    map.insert("prompts".into(), json!(remaining));
    Value::Object(map)
}

async fn request_with_interaction(
    client: &IpcClient,
    events: &mut UnboundedReceiver<EventFrame>,
    op: &str,
    params: Value,
    interaction: &Interaction,
) -> RpcResult<Value> {
    let mut fut = Box::pin(client.request(op, params));
    let mut cancel_details: Option<Value> = None;
    loop {
        tokio::select! {
            res = &mut fut => {
                return match res {
                    Ok(v) => Ok(v),
                    Err(e) if cancel_details.is_some()
                        && (e.code == codes::AUTH_CANCELLED || e.code == codes::AUTH_FAILED) =>
                    {
                        let details = cancel_details.take().unwrap_or_else(|| json!({}));
                        Err(RpcError::new(
                            codes::AUTH_INTERACTIVE_REQUIRED,
                            "认证需要交互式输入；请提供相应凭据或使用 --stdin-answers",
                        )
                        .with_details(details))
                    }
                    Err(e) => Err(e),
                };
            }
            ev = events.recv() => {
                match ev {
                    None => {
                        return Err(RpcError::new(
                            codes::DAEMON_UNAVAILABLE,
                            "daemon 连接已断开",
                        ));
                    }
                    Some(frame) => {
                        if frame.event != "auth.prompt" {
                            continue;
                        }
                        let payload: AuthPromptPayload = serde_json::from_value(frame.payload)
                            .map_err(|e| {
                                RpcError::new(
                                    codes::PROTOCOL_ERROR,
                                    format!("解析 auth.prompt 失败: {e}"),
                                )
                            })?;
                        let items = prompts_for(&payload);
                        let request_id = payload.request_id.clone();

                        if interaction.stdin_answers {
                            let mut answers: Vec<String> = Vec::with_capacity(items.len());
                            let mut failed_remaining: Option<Vec<PromptItem>> = None;
                            for (idx, _item) in items.iter().enumerate() {
                                match read_stdin_line()? {
                                    Some(line) => answers.push(line),
                                    None => {
                                        failed_remaining = Some(items[idx..].to_vec());
                                        break;
                                    }
                                }
                            }
                            if let Some(rem) = failed_remaining {
                                let _ = client
                                    .request("auth.cancel", json!({ "request_id": request_id }))
                                    .await;
                                cancel_details = Some(cancel_details_value(&payload, rem));
                            } else {
                                client
                                    .request(
                                        "auth.answer",
                                        json!({ "request_id": request_id, "answers": answers }),
                                    )
                                    .await?;
                            }
                        } else if interaction.tty {
                            let mut answers: Vec<String> = Vec::with_capacity(items.len());
                            let mut aborted = false;
                            for item in &items {
                                if item.echo {
                                    let _ = write!(std::io::stderr(), "{}", item.label);
                                    let _ = std::io::stderr().flush();
                                    match read_stdin_line()? {
                                        Some(line) => answers.push(line),
                                        None => {
                                            aborted = true;
                                            break;
                                        }
                                    }
                                } else {
                                    let _ = write!(std::io::stderr(), "{}", item.label);
                                    let _ = std::io::stderr().flush();
                                    match console::read_line_hidden().map_err(|e| {
                                        invalid(format!("读取终端输入失败: {e}"))
                                    })? {
                                        Some(line) => answers.push(line),
                                        None => {
                                            aborted = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            if aborted {
                                let _ = client
                                    .request("auth.cancel", json!({ "request_id": request_id }))
                                    .await;
                                cancel_details = Some(cancel_details_value(&payload, items));
                            } else {
                                client
                                    .request(
                                        "auth.answer",
                                        json!({ "request_id": request_id, "answers": answers }),
                                    )
                                    .await?;
                            }
                        } else {
                            // Non-interactive stdin: cancel immediately and surface the prompts.
                            let _ = client
                                .request("auth.cancel", json!({ "request_id": request_id }))
                                .await;
                            cancel_details = Some(cancel_details_value(&payload, items));
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Daemon connection & auto-start
// ---------------------------------------------------------------------------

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

fn spawn_daemon() -> RpcResult<Child> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = daemon_exe_path();
    let mut cmd = StdCommand::new(&exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    let child = cmd.spawn().map_err(|e| {
        RpcError::new(
            codes::DAEMON_START_FAILED,
            format!("启动 daemon 失败（{}）：{e}", exe.display()),
        )
        .with_details(json!({"daemon_path": exe.display().to_string()}))
    })?;
    Ok(child)
}

async fn ensure_daemon() -> RpcResult<(IpcClient, UnboundedReceiver<EventFrame>)> {
    let first = IpcClient::connect_and_hello("cli", env!("CARGO_PKG_VERSION"), None).await;
    match first {
        Ok(pair) => return Ok(pair),
        Err(e) if e.code != codes::DAEMON_UNAVAILABLE => return Err(e),
        Err(first_err) => {
            let mut child = spawn_daemon()?;
            let exe = daemon_exe_path();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut delay_ms: u64 = 50;
            let mut last_err = first_err;
            let mut child_status: Option<std::process::ExitStatus> = None;

            loop {
                if child_status.is_none() {
                    if let Ok(Some(status)) = child.try_wait() {
                        child_status = Some(status);
                        if !status.success() {
                            return Err(RpcError::new(
                                codes::DAEMON_START_FAILED,
                                format!(
                                    "daemon 进程启动后立即退出（status={}）",
                                    status
                                        .code()
                                        .map(|c| c.to_string())
                                        .unwrap_or_else(|| "signal".into())
                                ),
                            )
                            .with_details(json!({
                                "daemon_path": exe.display().to_string(),
                                "exit_code": status.code(),
                                "log_hint": "%LOCALAPPDATA%\\RShell\\logs\\daemon.log"
                            })));
                        }
                    }
                }

                if Instant::now() >= deadline {
                    return Err(RpcError::new(
                        codes::DAEMON_UNAVAILABLE,
                        format!("等待 daemon 就绪超时（10s）：{}", last_err.message),
                    )
                    .with_details(json!({
                        "daemon_path": exe.display().to_string(),
                        "last_code": last_err.code,
                        "last_error": last_err.message,
                        "log_hint": "%LOCALAPPDATA%\\RShell\\logs\\daemon.log"
                    })));
                }

                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                match IpcClient::connect_and_hello("cli", env!("CARGO_PKG_VERSION"), None).await {
                    Ok(pair) => return Ok(pair),
                    Err(e) => {
                        last_err = e;
                        delay_ms = (delay_ms * 2).min(500);
                    }
                }
            }
        }
    }
}

async fn connect_direct() -> RpcResult<(IpcClient, UnboundedReceiver<EventFrame>)> {
    IpcClient::connect_and_hello("cli", env!("CARGO_PKG_VERSION"), None).await
}

async fn best_effort_show(client: &IpcClient, target: &str) {
    match client
        .request("ui.show_session", json!({"target": target, "force": true}))
        .await
    {
        Ok(_) => {}
        Err(e) => {
            let _ = writeln!(
                std::io::stderr(),
                "warning: 无法显示观察窗口（{}）：{}",
                e.code,
                e.message
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Run
// ---------------------------------------------------------------------------

async fn cmd_run(
    args: RunArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;

    let source_count = (!args.command.is_empty()) as u8
        + args.command_file.is_some() as u8
        + args.command_stdin as u8;
    if source_count == 0 {
        return Err(invalid(
            "缺少命令：使用 `-- <command...>`、`--command-file` 或 `--command-stdin`",
        ));
    }
    if source_count > 1 {
        return Err(invalid(
            "命令来源只能选择一种：`--`、`--command-file`、`--command-stdin` 互斥",
        ));
    }

    let command = if !args.command.is_empty() {
        args.command.join(" ")
    } else if let Some(path) = &args.command_file {
        std::fs::read_to_string(path).map_err(|e| {
            RpcError::new(
                codes::FILE_IO_ERROR,
                format!("读取命令文件失败（{}）: {e}", path.display()),
            )
        })?
    } else {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| invalid(format!("从 stdin 读取命令失败: {e}")))?;
        if buf.contains('\0') {
            return Err(invalid("命令包含 NUL 字节"));
        }
        buf
    };
    if command.is_empty() {
        return Err(invalid("命令不能为空"));
    }

    let timeout_ms = parse_duration_ms(&args.timeout)?;
    if !(1_000..=86_400_000).contains(&timeout_ms) {
        return Err(invalid("--timeout 超出范围（1s–24h）"));
    }

    let (client, mut events) = ensure_daemon().await?;
    if args.show {
        best_effort_show(&client, &target).await;
    }
    if verbose && !quiet {
        let _ = writeln!(
            std::io::stderr(),
            "run: session={} timeout_ms={} queue={} follow={}",
            target,
            timeout_ms,
            args.queue,
            args.follow
        );
    }

    let params = json!({
        "target": target,
        "command": command,
        "timeout_ms": timeout_ms,
        "queue": args.queue,
    });

    if args.follow {
        return run_follow(&client, &mut events, target, params).await;
    }

    let result_value = client.request("run.exec", params).await?;
    let run: RunResult = serde_json::from_value(result_value.clone())
        .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, format!("解析 run 结果失败: {e}")))?;

    if json {
        print_json(&result_value)?;
    } else {
        print_text(&run.output)?;
        if run.truncated && !quiet {
            let _ = writeln!(
                std::io::stderr(),
                "warning: 输出已截断（最多保留末尾 8 MiB）"
            );
        }
        if !quiet {
            let _ = writeln!(
                std::io::stderr(),
                "status: {} exit_code: {} duration_ms: {}",
                run.status.as_str(),
                run.exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "null".to_string()),
                run.duration_ms
            );
        }
    }
    Ok(exit_code_for_run(&run))
}

fn exit_code_for_run(run: &RunResult) -> i32 {
    match run.status {
        RunStatus::Completed => match run.exit_code {
            Some(c) if c == 0 => 0,
            Some(c) if (1..=255).contains(&c) => c,
            Some(_) => 255,
            None => 0,
        },
        RunStatus::Timeout => 124,
        RunStatus::Closed => 255,
    }
}

async fn run_follow(
    client: &IpcClient,
    events: &mut UnboundedReceiver<EventFrame>,
    target: String,
    params: Value,
) -> RpcResult<i32> {
    let sub_value = match client
        .request(
            "session.subscribe",
            json!({"target": target, "include_scrollback": false}),
        )
        .await
    {
        Ok(v) => v,
        Err(e) => {
            emit_ndjson(&json!({"event": "error", "error": error_value(&e)}))?;
            return Ok(255);
        }
    };
    let mut sub_id = match sub_value.get("sub_id").and_then(|v| v.as_u64()) {
        Some(id) => id,
        None => {
            let err = RpcError::new(codes::PROTOCOL_ERROR, "订阅响应缺少 sub_id");
            emit_ndjson(&json!({"event": "error", "error": error_value(&err)}))?;
            return Ok(255);
        }
    };

    let mut run_fut = Box::pin(client.request("run.exec", params));
    let mut resync_warned = false;
    let result_value: RpcResult<Value> = loop {
        tokio::select! {
            res = &mut run_fut => break res,
            ev = events.recv() => {
                match ev {
                    None => {
                        break Err(RpcError::new(codes::DAEMON_UNAVAILABLE, "daemon 连接已断开"));
                    }
                    Some(frame) => {
                        if frame.event == "term.output" {
                            if frame.sub_id == Some(sub_id) {
                                let data = frame
                                    .payload
                                    .get("data")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                emit_ndjson(&json!({"event": "output", "data": data}))?;
                            }
                        } else if frame.event == "sub.resync_required" {
                            if !resync_warned {
                                resync_warned = true;
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "warning: 订阅流被降级，正在重新订阅（可能短暂遗漏实时输出，最终 result 仍完整）"
                                );
                            }
                            match client
                                .request(
                                    "session.subscribe",
                                    json!({"target": target, "include_scrollback": false}),
                                )
                                .await
                            {
                                Ok(v) => {
                                    if let Some(id) = v.get("sub_id").and_then(|x| x.as_u64()) {
                                        sub_id = id;
                                    }
                                }
                                Err(e) => {
                                    let _ = writeln!(
                                        std::io::stderr(),
                                        "warning: 重新订阅失败：{}",
                                        e.message
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    // Give the forwarder a brief moment to deliver trailing output events, then drain queue.
    tokio::time::sleep(Duration::from_millis(15)).await;
    while let Ok(frame) = events.try_recv() {
        if frame.event == "term.output" && frame.sub_id == Some(sub_id) {
            let data = frame
                .payload
                .get("data")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            emit_ndjson(&json!({"event": "output", "data": data}))?;
        }
    }

    match result_value {
        Ok(value) => {
            let mut obj = match value.clone() {
                Value::Object(m) => m,
                other => {
                    let mut m = Map::new();
                    m.insert("result".into(), other);
                    m
                }
            };
            obj.insert("event".into(), json!("result"));
            emit_ndjson(&Value::Object(obj))?;
            let run: RunResult = serde_json::from_value(value).unwrap_or(RunResult {
                session_id: String::new(),
                run_id: String::new(),
                status: RunStatus::Closed,
                exit_code: None,
                output: String::new(),
                truncated: false,
                duration_ms: 0,
            });
            Ok(exit_code_for_run(&run))
        }
        Err(e) => {
            emit_ndjson(&json!({"event": "error", "error": error_value(&e)}))?;
            Ok(255)
        }
    }
}

// ---------------------------------------------------------------------------
// Send / capture / wait / signal / resize
// ---------------------------------------------------------------------------

const KEY_WHITELIST: [&str; 19] = [
    "ctrl-c",
    "ctrl-d",
    "ctrl-z",
    "ctrl-\\",
    "ctrl-l",
    "ctrl-u",
    "ctrl-w",
    "tab",
    "esc",
    "enter",
    "backspace",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];

async fn cmd_send(
    args: SendArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let has_keys = !args.keys.is_empty();
    let text_pos = !args.text_parts.is_empty();
    let text_opt = args.text.is_some();
    let stdin_mode = args.stdin;

    if has_keys {
        if text_pos || text_opt || stdin_mode {
            return Err(invalid("按键模式（--key）与文本模式互斥"));
        }
        if args.enter {
            return Err(invalid("--enter 只能用于文本模式"));
        }
        for k in &args.keys {
            if !KEY_WHITELIST.contains(&k.as_str()) {
                return Err(invalid(format!(
                    "未知按键：{k}（允许 {}）",
                    KEY_WHITELIST.join(",")
                )));
            }
        }
    } else {
        let count = text_pos as u8 + text_opt as u8 + stdin_mode as u8;
        if count != 1 {
            return Err(invalid(
                "文本模式必须且只能指定一种来源：`-- <text...>`、`--text <text>` 或 `--stdin`",
            ));
        }
        if stdin_mode && args.text.is_some() {
            return Err(invalid("--stdin 与 --text 互斥"));
        }
    }

    let (client, _events) = ensure_daemon().await?;
    if args.show {
        best_effort_show(&client, &target).await;
    }

    let params = if has_keys {
        json!({"target": target, "mode": "keys", "keys": args.keys})
    } else {
        let text = if stdin_mode {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| invalid(format!("从 stdin 读取文本失败: {e}")))?;
            buf
        } else if let Some(t) = args.text {
            t
        } else {
            args.text_parts.join(" ")
        };
        if text.is_empty() && !args.enter {
            return Err(invalid("发送文本不能为空（可加 --enter 发送回车）"));
        }
        json!({
            "target": target,
            "mode": "text",
            "data": text,
            "append_newline": args.enter,
        })
    };

    if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "send: session={}", target);
    }
    let res = client.request("session.input", params).await?;
    let bytes = res.get("written").and_then(|v| v.as_u64()).unwrap_or(0);
    if json {
        print_json(&json!({"sent": true, "bytes": bytes}))?;
    } else if !quiet {
        let _ = writeln!(std::io::stderr(), "sent: {bytes} bytes");
    }
    Ok(0)
}

async fn cmd_capture(
    args: CaptureArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let scope = args.scope.trim().to_ascii_lowercase();
    if !matches!(scope.as_str(), "screen" | "scrollback" | "all") {
        return Err(invalid("--scope 只能是 screen|scrollback|all"));
    }
    let (client, _events) = ensure_daemon().await?;
    if args.show {
        best_effort_show(&client, &target).await;
    }
    if verbose && !quiet {
        let _ = writeln!(
            std::io::stderr(),
            "capture: session={} scope={} ansi={}",
            target,
            scope,
            args.ansi
        );
    }

    let session_id = if json {
        let info = client
            .request("session.status", json!({"target": target}))
            .await?;
        info.get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&target)
            .to_string()
    } else {
        target.clone()
    };

    let res = client
        .request(
            "session.capture",
            json!({"target": target, "scope": scope, "ansi": args.ansi}),
        )
        .await?;
    let text = res.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let truncated = res
        .get("truncated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if json {
        print_json(&json!({
            "session_id": session_id,
            "scope": scope,
            "ansi": args.ansi,
            "text": text,
            "truncated": truncated,
        }))?;
    } else {
        print_text(text)?;
        if truncated {
            let _ = writeln!(
                std::io::stderr(),
                "warning: capture 结果已截断（最多 4 MiB）"
            );
        }
    }
    Ok(0)
}

async fn cmd_wait(
    args: WaitArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let modes = args.pattern.is_some() as u8
        + args.idle.is_some() as u8
        + args.run.is_some() as u8
        + args.exit as u8;
    if modes != 1 {
        return Err(invalid(
            "wait 必须且只能选择一种模式：--pattern、--idle、--run、--exit",
        ));
    }
    if args.include_current && args.pattern.is_none() {
        return Err(invalid("--include-current 只能与 --pattern 一起使用"));
    }

    let timeout_ms = parse_duration_ms(&args.timeout)?;
    if !(100..=86_400_000).contains(&timeout_ms) {
        return Err(invalid("--timeout 超出范围（100ms–24h）"));
    }

    let idle_ms = match &args.idle {
        Some(raw) => {
            let ms = parse_duration_ms(raw)?;
            if !(1..=86_400_000).contains(&ms) {
                return Err(invalid("--idle 超出范围（1ms–24h）"));
            }
            Some(ms)
        }
        None => None,
    };

    let (client, _events) = ensure_daemon().await?;
    if args.show {
        best_effort_show(&client, &target).await;
    }

    if verbose && !quiet {
        let _ = writeln!(
            std::io::stderr(),
            "wait: session={} timeout_ms={}",
            target,
            timeout_ms
        );
    }

    if let Some(pattern) = args.pattern.clone() {
        let res = client
            .request(
                "wait.pattern",
                json!({
                    "target": target,
                    "regex": pattern,
                    "timeout_ms": timeout_ms,
                    "include_current": args.include_current,
                }),
            )
            .await?;
        if json {
            print_json(&res)?;
        } else {
            let m = res.get("match").and_then(|v| v.as_str()).unwrap_or("");
            print_text(m)?;
            if !m.ends_with('\n') {
                print_text("\n")?;
            }
        }
        return Ok(0);
    }

    if let Some(ms) = idle_ms {
        let res = client
            .request(
                "wait.idle",
                json!({"target": target, "idle_ms": ms, "timeout_ms": timeout_ms}),
            )
            .await?;
        if json {
            print_json(&res)?;
        } else {
            let got = res.get("idle_ms").and_then(|v| v.as_u64()).unwrap_or(ms);
            print_text(&format!("idle: true (idle_ms: {got})\n"))?;
        }
        return Ok(0);
    }

    if let Some(run_id) = args.run.clone() {
        let res = client
            .request(
                "wait.run",
                json!({"target": target, "run_id": run_id, "timeout_ms": timeout_ms}),
            )
            .await?;
        if json {
            print_json(&res)?;
        } else {
            let run: RunResult = serde_json::from_value(res.clone()).map_err(|e| {
                RpcError::new(
                    codes::INTERNAL_ERROR,
                    format!("解析 wait.run 结果失败: {e}"),
                )
            })?;
            print_text(&run.output)?;
            if !quiet {
                let _ = writeln!(
                    std::io::stderr(),
                    "status: {} exit_code: {} duration_ms: {}",
                    run.status.as_str(),
                    run.exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "null".to_string()),
                    run.duration_ms
                );
            }
        }
        return Ok(0);
    }

    // --exit
    let res = client
        .request(
            "wait.exit",
            json!({"target": target, "timeout_ms": timeout_ms}),
        )
        .await?;
    if json {
        print_json(&res)?;
    } else {
        let reason = res.get("reason").and_then(|v| v.as_str()).unwrap_or("");
        let code = res
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .map(|c| c.to_string())
            .unwrap_or_else(|| "null".to_string());
        print_text(&format!(
            "exited: true reason: {reason} exit_code: {code}\n"
        ))?;
    }
    Ok(0)
}

async fn cmd_signal(
    args: SignalArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let signal = args.signal.trim().to_ascii_lowercase();
    if !matches!(signal.as_str(), "interrupt" | "eof" | "suspend" | "quit") {
        return Err(invalid("SIGNAL 只能是 interrupt|eof|suspend|quit"));
    }
    let (client, _events) = ensure_daemon().await?;
    let res = client
        .request(
            "session.signal",
            json!({"target": target, "signal": signal}),
        )
        .await?;
    if json {
        print_json(&json!({"sent": true, "signal": signal}))?;
    } else if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "signal sent: {signal}");
    }
    let _ = res;
    Ok(0)
}

async fn cmd_resize(
    args: ResizeArgs,
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    if args.cols == 0 || args.cols > 1000 {
        return Err(invalid("--cols 必须在 1..1000 之间"));
    }
    if args.rows == 0 || args.rows > 1000 {
        return Err(invalid("--rows 必须在 1..1000 之间"));
    }
    let (client, _events) = ensure_daemon().await?;
    let res = client
        .request(
            "session.resize",
            json!({"target": target, "cols": args.cols, "rows": args.rows}),
        )
        .await?;
    if json {
        print_json(&res)?;
    } else if verbose && !quiet {
        let _ = writeln!(
            std::io::stderr(),
            "resized: {}x{}",
            res.get("cols")
                .and_then(|v| v.as_u64())
                .unwrap_or(args.cols as u64),
            res.get("rows")
                .and_then(|v| v.as_u64())
                .unwrap_or(args.rows as u64)
        );
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// List / status / show / kill
// ---------------------------------------------------------------------------

async fn cmd_list(json: bool, verbose: bool, quiet: bool) -> RpcResult<i32> {
    let (client, _events) = ensure_daemon().await?;
    let res = client.request("session.list", json!({})).await?;
    if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "list: fetched sessions");
    }
    if json {
        print_json(&res)?;
        return Ok(0);
    }
    let Some(items) = res.as_array() else {
        return Err(RpcError::new(
            codes::PROTOCOL_ERROR,
            "session.list 响应不是数组",
        ));
    };
    if items.is_empty() {
        let _ = writeln!(std::io::stderr(), "(no active sessions)");
        return Ok(0);
    }
    let headers = [
        "SESSION_ID",
        "NAME",
        "STATE",
        "SHELL",
        "LOCAL",
        "HOST",
        "PORT",
        "USER",
        "COLS",
        "ROWS",
        "BUSY",
        "TTL",
    ];
    let mut rows: Vec<Vec<String>> = Vec::new();
    for item in items {
        let get_s = |k: &str| {
            item.get(k)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".to_string())
        };
        let get_num = |k: &str| {
            item.get(k)
                .and_then(|v| v.as_u64())
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".to_string())
        };
        let get_bool = |k: &str| {
            item.get(k)
                .and_then(|v| v.as_bool())
                .map(|b| b.to_string())
                .unwrap_or_else(|| "-".to_string())
        };
        rows.push(vec![
            get_s("session_id"),
            get_s("name"),
            get_s("state"),
            get_s("shell"),
            get_bool("local"),
            get_s("host"),
            get_num("port"),
            get_s("user"),
            get_num("cols"),
            get_num("rows"),
            get_bool("busy"),
            get_num("ttl_seconds"),
        ]);
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let fmt_row = |cells: &[&str]| -> String {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(cell);
                let pad = widths[i].saturating_sub(cell.chars().count());
                line.push_str(&" ".repeat(pad));
            }
        }
        line
    };
    let header_cells: Vec<&str> = headers.to_vec();
    print_text(&format!("{}\n", fmt_row(&header_cells)))?;
    for row in &rows {
        let cells: Vec<&str> = row.iter().map(|s| s.as_str()).collect();
        print_text(&format!("{}\n", fmt_row(&cells)))?;
    }
    Ok(0)
}

async fn cmd_status(
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let (client, _events) = ensure_daemon().await?;
    let res = client
        .request("session.status", json!({"target": target}))
        .await?;
    if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "status: session={target}");
    }
    if json {
        print_json(&res)?;
        return Ok(0);
    }
    let Some(obj) = res.as_object() else {
        return Err(RpcError::new(
            codes::PROTOCOL_ERROR,
            "session.status 响应不是对象",
        ));
    };
    let mut ordered: Vec<String> = Vec::new();
    for key in [
        "session_id",
        "name",
        "state",
        "shell",
        "local",
        "host",
        "port",
        "user",
        "cols",
        "rows",
        "last_activity",
        "ttl_seconds",
        "idle_remaining_seconds",
        "created_at",
        "busy",
        "current_run",
        "cwd",
        "prompt",
        "prompt_confidence",
        "last_exit_code",
        "shell_ready",
    ] {
        ordered.push(key.to_string());
    }
    // Append any fields not in the ordered list (stable order).
    let mut extra: BTreeMap<String, Value> = BTreeMap::new();
    for (k, v) in obj {
        if !ordered.contains(k) {
            extra.insert(k.clone(), v.clone());
        }
    }
    for key in ordered.into_iter().chain(extra.keys().cloned()) {
        if let Some(v) = obj.get(&key) {
            let rendered = match v {
                Value::String(s) => s.clone(),
                Value::Null => "null".to_string(),
                other => other.to_string(),
            };
            print_text(&format!("{key}: {rendered}\n"))?;
        }
    }
    Ok(0)
}

async fn cmd_show(
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let (client, _events) = ensure_daemon().await?;
    if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "show: session={target}");
    }
    let res = client
        .request("ui.show_session", json!({"target": target, "force": true}))
        .await?;
    if json {
        print_json(&res)?;
    }
    Ok(0)
}

async fn cmd_kill(
    json: bool,
    verbose: bool,
    quiet: bool,
    session: Option<String>,
) -> RpcResult<i32> {
    let target = require_target(session)?;
    let (client, _events) = ensure_daemon().await?;
    if verbose && !quiet {
        let _ = writeln!(std::io::stderr(), "kill: session={target}");
    }
    let result = match client
        .request("session.kill", json!({"target": target}))
        .await
    {
        Ok(v) => v,
        Err(e) if e.code == codes::SESSION_NOT_FOUND => {
            let value = json!({"killed": false, "reason": "not_found"});
            if json {
                print_json(&value)?;
            } else {
                print_text("killed: false (not_found)\n")?;
            }
            return Ok(0);
        }
        Err(e) => return Err(e),
    };
    if json {
        print_json(&result)?;
    } else {
        let killed = result
            .get("killed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if killed {
            let sid = result
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or(&target);
            print_text(&format!("killed: {sid}\n"))?;
        } else {
            let reason = result
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("not_found");
            print_text(&format!("killed: false ({reason})\n"))?;
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// Daemon subcommands
// ---------------------------------------------------------------------------

fn status_json_with_running(mut value: Value, running: bool) -> Value {
    if let Value::Object(map) = &mut value {
        map.insert("running".into(), json!(running));
        return value;
    }
    json!({"running": running})
}

async fn cmd_daemon(args: DaemonArgs, json: bool, verbose: bool, quiet: bool) -> RpcResult<i32> {
    match args.cmd {
        DaemonCmd::Status => match connect_direct().await {
            Ok((client, _events)) => {
                let res = client.request("daemon.status", json!({})).await?;
                let out = status_json_with_running(res, true);
                if json {
                    print_json(&out)?;
                } else {
                    print_daemon_status_human(&out)?;
                }
                Ok(0)
            }
            Err(e) if e.code == codes::DAEMON_UNAVAILABLE => {
                if json {
                    print_json(&json!({"running": false}))?;
                } else {
                    print_text("running: false\n")?;
                }
                Ok(0)
            }
            Err(e) => Err(e),
        },
        DaemonCmd::Start => {
            let (client, _events) = ensure_daemon().await?;
            let res = client.request("daemon.status", json!({})).await?;
            let out = status_json_with_running(res, true);
            if json {
                print_json(&out)?;
            } else {
                print_daemon_status_human(&out)?;
            }
            let _ = (verbose, quiet);
            Ok(0)
        }
        DaemonCmd::Stop => {
            let (client, events) = match connect_direct().await {
                Ok(pair) => pair,
                Err(e) if e.code == codes::DAEMON_UNAVAILABLE => {
                    if json {
                        print_json(&json!({"stopped": true, "was_running": false}))?;
                    } else {
                        print_text("daemon: not running\n")?;
                    }
                    return Ok(0);
                }
                Err(e) => return Err(e),
            };
            let _ = verbose;
            let shutdown: RpcResult<Value> = client.request("daemon.stop", json!({})).await;
            drop(events);
            drop(client);
            shutdown?;

            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stopped = false;
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                match connect_direct().await {
                    Ok((c, _)) => {
                        drop(c);
                        if Instant::now() >= deadline {
                            break;
                        }
                    }
                    Err(e) if e.code == codes::DAEMON_UNAVAILABLE => {
                        stopped = true;
                        break;
                    }
                    Err(_) => {
                        if Instant::now() >= deadline {
                            break;
                        }
                    }
                }
            }
            if !stopped {
                return Err(RpcError::new(codes::TIMEOUT, "等待 daemon 停止超时（5s）"));
            }
            if json {
                print_json(&json!({"stopped": true, "was_running": true}))?;
            } else if !quiet {
                print_text("daemon: stopped\n")?;
            }
            Ok(0)
        }
    }
}

fn print_daemon_status_human(value: &Value) -> RpcResult<()> {
    let running = value
        .get("running")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    print_text(&format!("running: {running}\n"))?;
    if running {
        let fields = [
            ("version", "daemon_version"),
            ("protocol_version", "protocol_version"),
            ("pid", "pid"),
            ("started_at", "started_at"),
            ("uptime_seconds", "uptime_seconds"),
            ("sessions", "sessions"),
        ];
        for (label, key) in fields {
            if let Some(v) = value.get(key) {
                let rendered = match v {
                    Value::String(s) => s.clone(),
                    Value::Null => "null".to_string(),
                    other => other.to_string(),
                };
                print_text(&format!("{label}: {rendered}\n"))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Misc helpers
// ---------------------------------------------------------------------------

fn require_target(session: Option<String>) -> RpcResult<String> {
    let env_target = std::env::var("RSHELL_SESSION").ok();
    let target = session
        .or(env_target)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match target {
        Some(t) => Ok(t),
        None => Err(invalid(
            "缺少会话目标：请使用 -s/--session <id|name> 或设置 RSHELL_SESSION",
        )),
    }
}

/// Minimal Windows console helpers for TTY detection and hidden input.
mod console {
    use std::io;

    #[cfg(windows)]
    mod imp {
        use std::ffi::c_void;
        use std::io::{self, Write};

        type Handle = *mut c_void;
        const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
        const ENABLE_ECHO_INPUT: u32 = 0x0004;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(n_std_handle: u32) -> Handle;
            fn GetConsoleMode(h_console: Handle, lp_mode: *mut u32) -> i32;
            fn SetConsoleMode(h_console: Handle, dw_mode: u32) -> i32;
        }

        pub fn is_stdin_tty() -> bool {
            unsafe {
                let h = GetStdHandle(STD_INPUT_HANDLE);
                if h.is_null() || h as isize == -1 {
                    return false;
                }
                let mut mode = 0u32;
                GetConsoleMode(h, &mut mode) != 0
            }
        }

        pub fn read_line_hidden() -> io::Result<Option<String>> {
            unsafe {
                let h = GetStdHandle(STD_INPUT_HANDLE);
                let mut mode_before = 0u32;
                let have_mode =
                    !h.is_null() && h as isize != -1 && GetConsoleMode(h, &mut mode_before) != 0;
                if have_mode {
                    SetConsoleMode(h, mode_before & !ENABLE_ECHO_INPUT);
                }
                let mut buf = String::new();
                let res = std::io::stdin().read_line(&mut buf);
                if have_mode {
                    SetConsoleMode(h, mode_before);
                }
                let _ = writeln!(std::io::stderr());
                let _ = std::io::stderr().flush();
                match res {
                    Ok(0) => Ok(None),
                    Ok(_) => {
                        if buf.ends_with('\n') {
                            buf.pop();
                            if buf.ends_with('\r') {
                                buf.pop();
                            }
                        }
                        Ok(Some(buf))
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }

    #[cfg(not(windows))]
    mod imp {
        use std::io;
        pub fn is_stdin_tty() -> bool {
            false
        }
        pub fn read_line_hidden() -> io::Result<Option<String>> {
            Ok(None)
        }
    }

    pub fn is_stdin_tty() -> bool {
        imp::is_stdin_tty()
    }

    pub fn read_line_hidden() -> io::Result<Option<String>> {
        imp::read_line_hidden()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_alias_is_normalized_except_after_double_dash() {
        let out = normalize_help_args(vec![
            "rshell".into(),
            "new".into(),
            "-help".into(),
            "--".into(),
            "-help".into(),
        ]);
        assert_eq!(out, vec!["rshell", "new", "--help", "--", "-help"]);
    }

    #[test]
    fn help_subcommand_and_help_alias_parse() {
        let help = Cli::try_parse_from(["rshell", "help", "api"]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        let cli = Cli::try_parse_from(normalize_help_args(vec![
            "rshell".into(),
            "api".into(),
            "-help".into(),
        ]));
        let err = cli.unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp);
    }

    #[test]
    fn api_args_and_params_parse() {
        let cli =
            Cli::try_parse_from(["rshell", "api", "config.tree.get", "--params", "{\"k\":1}"])
                .unwrap();
        let Cmd::Api(args) = cli.cmd else {
            panic!("expected api");
        };
        assert_eq!(args.op, "config.tree.get");
        let params = parse_api_params(&args).unwrap();
        assert_eq!(params["k"], 1);

        let cli = Cli::try_parse_from(["rshell", "api", "keys.list"]).unwrap();
        let Cmd::Api(args) = cli.cmd else {
            panic!("expected api");
        };
        assert!(parse_api_params(&args).unwrap().is_object());

        let cli = Cli::try_parse_from(["rshell", "api", "x", "--params", "[]"]).unwrap();
        let Cmd::Api(args) = cli.cmd else {
            panic!("expected api");
        };
        assert_eq!(
            parse_api_params(&args).unwrap_err().code,
            codes::INVALID_ARGUMENT
        );
    }

    #[test]
    fn ttl_cli_default_is_omitted_and_range_enforced() {
        assert_eq!(validate_ttl(None).unwrap(), None);
        assert_eq!(validate_ttl(Some("60s")).unwrap(), Some(60));
        assert!(validate_ttl(Some("0")).is_err());
        assert!(validate_ttl(Some("604801s")).is_err());
    }
}
