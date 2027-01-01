#![cfg_attr(windows, windows_subsystem = "windows")]

mod app_icon;
mod config;
mod demo;
#[cfg(windows)]
mod desktop;
mod extractor;
mod graph;
mod http;
mod import;
mod install;
mod lifecycle;
mod llm;
mod mcp;
mod model;
mod proxy;
mod redact;
mod search;
mod semantic;
#[cfg(test)]
mod semantic_tests;
mod store;
mod updater;
mod vectors;

use clap::{Parser, Subcommand};
use config::Config;
use extractor::AppState;
use import::{ImportManager, ScanFilter};
use search::SearchIndex;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use store::Store;
use tokio::sync::{broadcast, Notify};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "linklink",
    version,
    about = "连连看 (linklink) — 纯 Rust 本地 Agent 记忆服务与关系图谱桌面应用"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动本地记忆守护进程（无界面后台模式，供插件与 MCP 调用）
    Serve {
        /// 覆盖监听端口（默认读取 config.toml 或 13320）
        #[arg(short, long)]
        port: Option<u16>,
    },
    /// 启动 stdio MCP 服务（供 Agent 调用，自动拉起后台守护进程）
    Mcp {
        /// 仅提供会话全文搜索和分段阅读，不开放记忆写入
        #[arg(long)]
        history_only: bool,
        /// 限定只读查询可访问的项目名
        #[arg(long, requires = "history_only")]
        project: Option<String>,
    },
    /// 安装 OpenCode v2 插件并在 opencode.json 中注册 MCP 服务
    Install,
    /// 从 OpenCode 卸载插件与 MCP 注册（保留本地记忆数据）
    Uninstall,
    /// 从本机历史会话（OpenCode v2 / Grok Build / Codex / 通用 JSON）只读导入
    Import {
        /// 来源：all | opencode | grok_build | codex | json
        #[arg(short, long, default_value = "all")]
        source: String,
        /// 仅导入最近 N 天内更新的会话（不填表示全部）
        #[arg(long)]
        since_days: Option<i64>,
        /// 通用 JSON 导入文件路径（当 source=json 时必填）
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// 自定义 OpenCode opencode.db 路径
        #[arg(long)]
        opencode_db: Option<String>,
        /// 自定义 Grok Build 目录（默认 ~/.grok）
        #[arg(long)]
        grok_home: Option<String>,
        /// Codex 数据目录（默认 CODEX_HOME 或 ~/.codex）
        #[arg(long)]
        codex_home: Option<String>,
        /// 仅扫描展示数量，不写入数据库
        #[arg(long)]
        dry_run: bool,
    },
}

#[cfg(windows)]
fn attach_parent_console_if_cli() {
    // Only attach when running CLI subcommands or --help/--version; never attach for mcp (uses stdio pipes)
    let args: Vec<String> = std::env::args().collect();
    if args.len() <= 1 {
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("mcp") {
        return;
    }
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    let launch = lifecycle::parse_launch_flags(raw_args.iter().skip(1));
    lifecycle::log_event(&format!(
        "启动 v{} 参数={:?}",
        env!("CARGO_PKG_VERSION"),
        raw_args.iter().skip(1).collect::<Vec<_>>()
    ));
    if launch.after_update {
        if let Some(pid) = launch.wait_pid {
            let exited = lifecycle::wait_for_pid_exit(
                pid,
                lifecycle::AFTER_UPDATE_WAIT,
                std::time::Duration::from_millis(100),
            );
            lifecycle::log_event(&format!("更新后启动：等待旧进程 {pid} 退出，结果 exited={exited}"));
        }
    }
    updater::cleanup_old_exe();
    #[cfg(windows)]
    attach_parent_console_if_cli();

    // Strip updater hand-off flags so clap does not reject them.
    let mut clap_args: Vec<String> = lifecycle::relaunch_args(raw_args.iter().skip(1));
    clap_args.insert(0, raw_args.first().cloned().unwrap_or_else(|| "linklink".to_string()));
    let cli = Cli::parse_from(clap_args);

    match cli.command {
        None => {
            #[cfg(windows)]
            {
                desktop::run_desktop_app(None, launch);
            }
            #[cfg(not(windows))]
            {
                let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
                rt.block_on(run_serve_internal(None, true));
            }
        }
        Some(Commands::Serve { port }) => {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(run_serve_internal(port, true));
        }
        Some(Commands::Install) => {
            if let Err(e) = install::run_install() {
                eprintln!("安装失败: {}", e);
                std::process::exit(1);
            }
        }
        Some(Commands::Uninstall) => {
            if let Err(e) = install::run_uninstall() {
                eprintln!("卸载失败: {}", e);
                std::process::exit(1);
            }
        }
        Some(Commands::Mcp { history_only, project }) => {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(async {
                let data_dir = Config::data_dir();
                let config = Config::load(&data_dir);
                if let Err(e) = mcp::run_stdio_mcp(&config, history_only, project.as_deref()).await {
                    eprintln!("MCP 服务错误: {}", e);
                    std::process::exit(1);
                }
            });
        }
        Some(Commands::Import {
            source,
            since_days,
            file,
            opencode_db,
            grok_home,
            codex_home,
            dry_run,
        }) => {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(run_import_cli(
                source,
                since_days,
                file,
                opencode_db,
                grok_home,
                codex_home,
                dry_run,
            ));
        }
    }
}

pub async fn run_serve_internal(port_override: Option<u16>, init_tracing: bool) {
    let _ = run_serve_fallible(port_override, init_tracing, true).await;
}

/// Returns Err instead of exiting the process when fatal is false (desktop mode),
/// so the window can show a friendly error instead of dying silently.
pub async fn run_serve_fallible(
    port_override: Option<u16>,
    init_tracing: bool,
    fatal: bool,
) -> Result<(), String> {
    if init_tracing {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_target(false)
            .try_init();
    }

    let data_dir = Config::data_dir();
    let _ = Config::ensure_default_config_file(&data_dir);
    let mut config = Config::load(&data_dir);
    if let Some(p) = port_override {
        config.port = p;
    }

    let db_path = data_dir.join("data.redb");
    let store = match Store::open(&db_path) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            tracing::error!("打开数据库失败: {}", e);
            lifecycle::log_event(&format!("打开数据库失败: {e}"));
            if fatal {
                std::process::exit(1);
            }
            return Err(format!("打开数据库失败: {e}"));
        }
    };

    store.check_provider(&config)?;
    let memories = store.list_memories().unwrap_or_default();
    let sessions = store.list_sessions().unwrap_or_default();
    let mut index = SearchIndex::rebuild(memories, sessions);
    index.hidden = store::dream::hidden(&store.read()?)?;
    let search = Arc::new(RwLock::new(index));
    let (events, _) = broadcast::channel(256);
    let worker_notify = Arc::new(Notify::new());
    let import_manager = Arc::new(ImportManager::new());
    let last_checked = updater::load_last_checked_at(&data_dir);
    let update_state = Arc::new(RwLock::new(updater::UpdateState::new(
        config.auto_check_updates,
        last_checked,
    )));

    let addr = format!("{}:{}", config.host, config.port);
    let state = AppState {
        vectors: Arc::new(vectors::Runtime::from_settings(&config)),
        config: Arc::new(RwLock::new(config)),
        data_dir: data_dir.clone(),
        store,
        search,
        events,
        worker_notify,
        import_manager,
        update_state: update_state.clone(),
    };

    {
        let us = update_state.clone();
        let dd = data_dir.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let _ = updater::check_for_updates(us, dd, false).await;
        });
    }

    state.store.refresh_counts_cache();
    {
        let store = state.store.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            store.refresh_counts_cache();
        });
    }

    extractor::spawn_worker(state.clone());
    store::dream::spawn(state.clone());

    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("监听 {} 失败: {}", addr, e);
            lifecycle::log_event(&format!("监听 {addr} 失败: {e}"));
            if fatal {
                std::process::exit(1);
            }
            return Err(format!("监听 {addr} 失败: {e}"));
        }
    };
    lifecycle::log_event(&format!("HTTP 服务已监听 {addr}"));

    tracing::info!(
        "✨ 连连看 (linklink) v{} 已启动: http://{} (数据目录: {})",
        env!("CARGO_PKG_VERSION"),
        addr,
        data_dir.display()
    );

    state.vectors.attach_persist(state.config.clone(), state.data_dir.clone());
    vectors::spawn(state.vectors.clone(), state.store.clone(), state.events.clone());
    let app = http::build_router(state);
    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!("HTTP 服务异常退出: {}", e);
        lifecycle::log_event(&format!("HTTP 服务异常退出: {e}"));
        if fatal {
            std::process::exit(1);
        }
        return Err(format!("HTTP 服务异常退出: {e}"));
    }
    Ok(())
}

async fn run_import_cli(
    source: String,
    since_days: Option<i64>,
    file: Option<PathBuf>,
    opencode_db: Option<String>,
    grok_home: Option<String>,
    codex_home: Option<String>,
    dry_run: bool,
) {
    let data_dir = Config::data_dir();
    let _ = Config::ensure_default_config_file(&data_dir);
    let db_path = data_dir.join("data.redb");
    let store = Arc::new(Store::open(&db_path).unwrap_or_else(|e| {
        eprintln!("打开数据库失败: {}", e);
        std::process::exit(1);
    }));
    let memories = store.list_memories().unwrap_or_default();
    let sessions = store.list_sessions().unwrap_or_default();
    let search = Arc::new(RwLock::new(SearchIndex::rebuild(memories, sessions)));
    let (events, _) = broadcast::channel(64);
    let mgr = ImportManager::new();

    let since_ms = since_days
        .filter(|&d| d > 0)
        .map(|d| model::now_ms() - d * 86_400_000);
    let filter = ScanFilter {
        since_ms,
        opencode_db_path: opencode_db,
        grok_home,
        codex_home,
        opencode_url: None,
    };

    if source == "json" {
        let Some(path) = file else {
            eprintln!("当 --source json 时必须通过 --file 指定 JSON 文件路径");
            std::process::exit(1);
        };
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("读取 {} 失败: {}", path.display(), e);
            std::process::exit(1);
        });
        let items = import::generic_json::parse_generic_json(&raw).unwrap_or_else(|e| {
            eprintln!("解析 JSON 失败: {}", e);
            std::process::exit(1);
        });
        println!("解析到 {} 条会话记录", items.len());
        if dry_run {
            return;
        }
        let mut imported = 0usize;
        let mut skipped = 0usize;
        for (idx, norm) in items.into_iter().enumerate() {
            match ImportManager::ingest_normalized(
                &store,
                &search,
                &events,
                norm,
                None,
                (idx as i64) * 2500,
                true,
            ) {
                Ok(true) => imported += 1,
                Ok(false) => skipped += 1,
                Err(e) => eprintln!("导入失败: {}", e),
            }
        }
        println!("完成：新导入 {} 条，跳过已存在 {} 条（记忆整理任务已入队）", imported, skipped);
        return;
    }

    let scan = mgr.scan(&store, &filter, &source);
    for s in &scan.sources {
        println!(
            "- {} ({}): 发现 {} 条，新增 {} 条，已导入 {} 条 {}",
            s.display_name,
            s.source,
            s.total_found,
            s.new_count,
            s.already_imported_count,
            s.detected_path.as_deref().unwrap_or("")
        );
    }
    if dry_run {
        println!("--dry-run 模式，未写入任何数据。");
        return;
    }

    let selected: Vec<String> = match source.as_str() {
        "all" => vec!["opencode".to_string(), "grok_build".to_string(), "codex".to_string()],
        other => vec![other.to_string()],
    };

    let oc = import::opencode::OpenCodeAdapter::new(
        filter.opencode_db_path.as_ref().map(PathBuf::from),
        None,
    );
    let gb = import::grok_build::GrokBuildAdapter::new(
        filter.grok_home.as_ref().map(PathBuf::from),
    );

    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let cx = import::codex::CodexAdapter::new(&filter);
    for src in selected {
        let items = match src.as_str() {
            "opencode" => import::SessionAdapter::discover(&oc, &filter).unwrap_or_default(),
            "codex" => import::SessionAdapter::discover(&cx, &filter).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1);
            }),
            "grok_build" => import::SessionAdapter::discover(&gb, &filter).unwrap_or_default(),
            _ => vec![],
        };
        for item in items {
            let norm = match item.source.as_str() {
                "opencode" => import::SessionAdapter::read_session(&oc, &item),
                "codex" => import::SessionAdapter::read_session(&cx, &item),
                "grok_build" => import::SessionAdapter::read_session(&gb, &item),
                _ => continue,
            };
            match norm {
                Ok(n) => {
                    match ImportManager::ingest_normalized(
                        &store,
                        &search,
                        &events,
                        n,
                        Some(&item),
                        (imported as i64) * 2500,
                        true,
                    ) {
                        Ok(true) => imported += 1,
                        Ok(false) => skipped += 1,
                        Err(e) => {
                            failed += 1;
                            eprintln!("写入失败: {}", e);
                        }
                    }
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("读取失败 ({}): {}", item.external_id, e);
                }
            }
        }
    }
    println!(
        "导入完成：新导入 {} 条，跳过 {} 条，失败 {} 条（记忆整理将在后台服务运行时自动处理）",
        imported, skipped, failed
    );
}
