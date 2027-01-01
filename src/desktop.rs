#![cfg(windows)]

use crate::config::Config;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use std::time::Duration;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE,
};
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows};

use crate::lifecycle::{self, InstanceDecision, LaunchFlags};

const MUTEX_NAME: &str = "Local\\LinkLinkPreviewDesktopWindowMutex\0";
static SINGLETON_HANDLE: AtomicIsize = AtomicIsize::new(0);
const FOCUS_EVENT_NAME: &str = "Local\\LinkLinkPreviewFocusWindowEvent\0";

#[derive(Debug)]
enum UserEvent {
    FocusWindow,
    TrayOpen,
    TrayQuit,
    /// The backend answered again; load the app.
    BackendUp,
    /// The backend is unreachable; show the built-in offline page.
    BackendDown,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Try to become the single desktop instance.
/// Returns Ok(handle) when acquired, Err(()) when another process holds the mutex.
fn try_acquire_window_singleton() -> Result<isize, ()> {
    unsafe {
        let name = to_wide(MUTEX_NAME);
        let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if handle.is_null() {
            return Ok(0);
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return Err(());
        }
        SINGLETON_HANDLE.store(handle as isize, Ordering::SeqCst);
        Ok(handle as isize)
    }
}

fn signal_focus_existing() {
    unsafe {
        let ev_name = to_wide(FOCUS_EVENT_NAME);
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
        if !ev.is_null() {
            SetEvent(ev);
            CloseHandle(ev);
        }
    }
}

#[allow(dead_code)]
pub fn release_window_singleton() {
    let h = SINGLETON_HANDLE.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            CloseHandle(h as _);
        }
    }
}

fn create_tray_icon_rgba() -> Icon {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
    let system_size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let size = match system_size {
        ..=16 => 16,
        17..=20 => 20,
        21..=24 => 24,
        _ => 32,
    };
    let (rgba, w, h) = crate::app_icon::tray_icon_rgba(size)
        .expect("embedded tray icon must be valid");
    Icon::from_rgba(rgba, w, h).expect("valid tray icon")
}

fn is_server_alive(base_url: &str) -> bool {
    probe_health(base_url).0
}

fn probe_health(base_url: &str) -> (bool, u128, String) {
    let url = format!("{}/api/health", base_url);
    let started = Instant::now();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(_) => return (false, started.elapsed().as_millis(), "runtime".into()),
    };
    let result = rt.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(1500))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {}", resp.status().as_u16()))
        }
    });
    let ms = started.elapsed().as_millis();
    match result {
        Ok(()) => (true, ms, String::new()),
        Err(err) => (false, ms, err),
    }
}


fn show_native_error(msg: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let text = to_wide(&format!("{msg}\0"));
    let caption = to_wide("连连看 · Codex + Dreaming Preview\0");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Built-in page shown instead of the raw WebView2 error page when the local
/// backend cannot be reached. The watchdog reloads the app automatically once
/// the backend answers again; the button asks the watchdog to retry now.
fn offline_page_html(base_url: &str, _ok: bool) -> String {
    let log = lifecycle::log_path_display();
    format!(
        r##"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>连连看 · Codex + Dreaming Preview</title>
<style>
  :root {{ color-scheme: light dark; }}
  body {{ margin:0; min-height:100vh; display:flex; align-items:center; justify-content:center;
         font-family:"Segoe UI","Microsoft YaHei",system-ui,sans-serif; background:#f6f5f2; color:#1f2330; }}
  @media (prefers-color-scheme: dark) {{ body {{ background:#08080c; color:#e6e8f0; }} .card {{ background:#12131a !important; border-color:#262838 !important; }} }}
  .card {{ width:min(460px,88vw); padding:32px 34px; border-radius:20px; background:#fff; border:1px solid #e6e4de;
          box-shadow:0 18px 50px rgba(20,20,40,.10); text-align:center; }}
  .spin {{ width:34px; height:34px; margin:0 auto 18px; border-radius:50%; border:3px solid rgba(99,102,241,.2);
          border-top-color:#6366f1; animation:r 0.9s linear infinite; }}
  @keyframes r {{ to {{ transform:rotate(360deg); }} }}
  h1 {{ font-size:19px; margin:0 0 10px; }}
  p {{ font-size:13.5px; line-height:1.7; margin:6px 0; opacity:.8; }}
  code {{ font-family:Consolas,monospace; font-size:12.5px; }}
  button {{ margin-top:18px; padding:9px 26px; border:0; border-radius:12px; background:#6366f1; color:#fff;
           font-size:14px; cursor:pointer; }}
  button:hover {{ background:#4f46e5; }}
</style></head><body><div class="card">
  <div class="spin"></div>
  <h1>正在重新连接本地服务…</h1>
  <p>连连看的本地服务（<code>{base_url}</code>）暂时无法访问，正在自动重试。</p>
  <p>如果刚刚进行了更新，新版本启动可能需要几秒钟。</p>
  <button onclick="try{{window.ipc.postMessage('retry')}}catch(e){{}}">重试</button>
  <p style="margin-top:18px;font-size:12px;opacity:.6">若长时间未恢复，请查看日志：<code>{log}</code></p>
</div></body></html>"##
    )
}

fn open_in_browser(url: &str) {
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

/// Owns the embedded HTTP server thread and knows whether the backend we are
/// showing belongs to another process (e.g. linklink serve started by the MCP plugin).
struct ServerSupervisor {
    port_override: Option<u16>,
    base_url: String,
    thread_running: AtomicBool,
    external: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl ServerSupervisor {
    fn new(port_override: Option<u16>, base_url: String) -> Self {
        Self {
            port_override,
            base_url,
            thread_running: AtomicBool::new(false),
            external: AtomicBool::new(false),
            last_error: Mutex::new(None),
        }
    }

    fn alive(&self) -> bool {
        is_server_alive(&self.base_url)
    }

    fn spawn_server(self: &Arc<Self>) {
        if self.thread_running.swap(true, Ordering::SeqCst) {
            return;
        }
        lifecycle::log_event("启动内置 HTTP 服务线程");
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            let port_override = me.port_override;
            let res = rt.block_on(async move { crate::run_serve_fallible(port_override, false, false).await });
            if let Err(e) = res {
                lifecycle::log_event(&format!("内置 HTTP 服务结束: {e}"));
                *me.last_error.lock().unwrap() = Some(e);
            }
            me.thread_running.store(false, Ordering::SeqCst);
        });
    }

    /// Make sure a backend answers on base_url. Returns false if none could be started.
    fn ensure_ready(self: &Arc<Self>, after_update: bool) -> bool {
        if self.alive() {
            if after_update {
                // We already waited for the old process; a responding server is a
                // separate background daemon. Use it.
                self.external.store(true, Ordering::SeqCst);
                return true;
            }
            // Normal launch (also the path taken when an OLD updater relaunched us
            // while it was still shutting down): the responding server may belong to
            // the previous version that is about to exit. Watch it for a moment.
            let watch = Instant::now();
            while watch.elapsed() < Duration::from_millis(2500) {
                std::thread::sleep(Duration::from_millis(150));
                if !self.alive() {
                    lifecycle::log_event("启动时检测到的后端已停止（旧版本正在退出），改为启动内置服务");
                    break;
                }
            }
            if self.alive() {
                self.external.store(true, Ordering::SeqCst);
                lifecycle::log_event("复用已在运行的后台服务");
                return true;
            }
        } else {
            lifecycle::log_event("启动时后端未运行，启动内置服务");
        }
        self.external.store(false, Ordering::SeqCst);
        self.start_and_wait(Duration::from_secs(15))
    }

    fn start_and_wait(self: &Arc<Self>, timeout: Duration) -> bool {
        let start = Instant::now();
        self.spawn_server();
        let mut last_spawn = Instant::now();
        while start.elapsed() < timeout {
            if self.alive() {
                return true;
            }
            // If our server thread died (port busy / db locked by the exiting old
            // process), retry with backoff.
            if !self.thread_running.load(Ordering::SeqCst)
                && last_spawn.elapsed() > Duration::from_millis(500)
            {
                self.spawn_server();
                last_spawn = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        self.alive()
    }

    /// Called by the watchdog when the backend stopped answering.
    fn recover(self: &Arc<Self>) -> bool {
        if self.alive() {
            return true;
        }
        if self.external.load(Ordering::SeqCst) {
            // Give an external daemon a moment; if it is gone, become the server.
            std::thread::sleep(Duration::from_millis(800));
            if self.alive() {
                return true;
            }
            lifecycle::log_event("外部后台服务已停止，切换为内置服务");
            self.external.store(false, Ordering::SeqCst);
        }
        self.start_and_wait(Duration::from_secs(5))
    }
}

pub fn run_desktop_app(port_override: Option<u16>, launch: LaunchFlags) {
    let data_dir = Config::data_dir();
    let _ = Config::ensure_default_config_file(&data_dir);
    let mut config = Config::load(&data_dir);
    if let Some(p) = port_override {
        config.port = p;
    }
    let base_url = config.base_url();

    // ---- Single instance, with retry/take-over for stale or dying owners. ----
    let started = Instant::now();
    let deadline = Duration::from_secs(if launch.after_update { 15 } else { 10 });
    let unresponsive_grace = Duration::from_secs(6);
    let mut signalled = false;
    let mut took_over = false;
    let _singleton_guard = loop {
        let acquired = try_acquire_window_singleton();
        let owner_responded = if acquired.is_err() {
            is_server_alive(&base_url)
        } else {
            false
        };
        match lifecycle::decide_instance(
            acquired.is_ok(),
            owner_responded,
            started.elapsed(),
            deadline,
            unresponsive_grace,
            launch.after_update,
        ) {
            InstanceDecision::Acquired => break acquired.unwrap_or(0),
            InstanceDecision::OtherInstanceAlive => {
                signal_focus_existing();
                lifecycle::log_event("已有实例在运行，已请求其显示窗口，本进程退出");
                return;
            }
            InstanceDecision::KeepWaiting => {
                if !signalled && !launch.after_update {
                    signal_focus_existing();
                    signalled = true;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            InstanceDecision::TakeOver => {
                took_over = true;
                lifecycle::log_event(
                    "单实例锁被无响应的进程占用超过等待时间，继续启动（接管）",
                );
                break 0;
            }
        }
    };
    lifecycle::log_event(&format!(
        "桌面启动：after_update={} wait_pid={:?} takeover={} url={}",
        launch.after_update, launch.wait_pid, took_over, base_url
    ));

    // ---- Backend. ----
    let server = Arc::new(ServerSupervisor::new(port_override, base_url.clone()));
    let backend_ok = server.ensure_ready(launch.after_update);
    lifecycle::log_event(&format!("后端就绪={backend_ok}"));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy_focus = event_loop.create_proxy();

    std::thread::spawn(move || unsafe {
        let ev_name = to_wide(FOCUS_EVENT_NAME);
        let ev = CreateEventW(std::ptr::null(), 0, 0, ev_name.as_ptr());
        if ev.is_null() {
            return;
        }
        loop {
            WaitForSingleObject(ev, INFINITE);
            let _ = proxy_focus.send_event(UserEvent::FocusWindow);
        }
    });

    let tray_menu = Menu::new();
    let open_item = MenuItem::new("打开", true, None);
    let quit_item = MenuItem::new("退出", true, None);
    let open_id = open_item.id().clone();
    let quit_id = quit_item.id().clone();
    let _ = tray_menu.append(&open_item);
    let _ = tray_menu.append(&quit_item);

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("连连看 (Preview) — 本地 Agent 记忆图谱")
        .with_icon(create_tray_icon_rgba())
        .build()
        .ok();

    let proxy_menu = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = proxy_menu.send_event(UserEvent::TrayOpen);
        } else if event.id == quit_id {
            let _ = proxy_menu.send_event(UserEvent::TrayQuit);
        }
    }));

    let proxy_tray = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = proxy_tray.send_event(UserEvent::TrayOpen);
        }
    }));

    let mut window_builder = WindowBuilder::new()
        .with_title("连连看 · Codex + Dreaming Preview")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(900.0, 620.0))
        .with_visible(true);
    if let Some((rgba, w, h)) = crate::app_icon::icon_rgba(128) {
        if let Ok(icon) = tao::window::Icon::from_rgba(rgba, w, h) {
            window_builder = window_builder.with_window_icon(Some(icon));
        }
    }
    if let Some((rgba, w, h)) = crate::app_icon::icon_rgba(128) {
        if let Ok(icon) = tao::window::Icon::from_rgba(rgba, w, h) {
            use tao::platform::windows::WindowBuilderExtWindows;
            window_builder = window_builder.with_taskbar_icon(Some(icon));
        }
    }
    let window = window_builder
        .build(&event_loop)
        .expect("failed to build desktop window");

    let webview_data_dir: PathBuf = data_dir.join("webview2");
    let _ = std::fs::create_dir_all(&webview_data_dir);
    let mut web_context = WebContext::new(Some(webview_data_dir));

    // Match the WebView background to the saved theme so dark mode does not flash white.
    let saved_theme = std::fs::read_to_string(data_dir.join("ui-theme")).unwrap_or_default();
    let dark_startup = saved_theme.lines().nth(1).map(|l| l.trim() == "dark").unwrap_or(false)
        || (saved_theme.lines().next().map(|l| l.trim() == "dark").unwrap_or(false)
            && saved_theme.lines().nth(1).is_none());
    let bg = if dark_startup { (8, 8, 12, 255) } else { (246, 245, 242, 255) };

    let offline_html = offline_page_html(&base_url, backend_ok);
    let ipc_proxy = event_loop.create_proxy();
    let mut builder = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color(bg)
        .with_additional_browser_args(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --enable-features=RemoveRedirectionBitmap --proxy-bypass-list=127.0.0.1;localhost;[::1];<local>",
        )
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |req: wry::http::Request<String>| {
            if req.body().trim() == "retry" {
                let _ = ipc_proxy.send_event(UserEvent::BackendDown);
            }
        });
    builder = if backend_ok {
        builder.with_url(&base_url)
    } else {
        builder.with_html(offline_html.clone())
    };
    let webview = builder.build(&window);

    let _webview_guard = match webview {
        Ok(wv) => Some(wv),
        Err(err) => {
            tracing::warn!("WebView2 初始化失败（{}），降级使用系统浏览器打开", err);
            lifecycle::log_event(&format!("WebView2 初始化失败: {err}"));
            window.set_visible(false);
            open_in_browser(&base_url);
            None
        }
    };

    if !backend_ok {
        let detail = server
            .last_error
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "本地服务在等待时间内没有响应".to_string());
        lifecycle::log_event(&format!("后端启动失败，显示错误提示: {detail}"));
        show_native_error(&format!(
            "连连看的本地服务没能启动。\n\n原因：{detail}\n\n窗口中可以点击“重试”。如果端口被其他程序占用，请关闭该程序后重试。\n日志文件：{}",
            lifecycle::log_path_display()
        ));
    }

    // Backend watchdog: if the local server disappears, show the built-in offline
    // page (never the raw WebView2 error page) and try to bring the server back.
    if _webview_guard.is_some() {
        let proxy = event_loop.create_proxy();
        let sup = Arc::clone(&server);
        let _initially_ok = backend_ok;
        std::thread::spawn(move || {
            let mut detector = lifecycle::OfflineDetector::new(3, Duration::from_secs(9));
            loop {
                std::thread::sleep(Duration::from_millis(if detector.is_down() { 1500 } else { 1000 }));
                let (ok, ms, err) = probe_health(&sup.base_url);
                if !ok {
                    lifecycle::log_event(&format!("健康检查失败 耗时={}ms {}", ms, err));
                } else if ms > 1000 {
                    lifecycle::log_event(&format!("健康检查偏慢 耗时={}ms", ms));
                }
                match detector.observe(ok, Instant::now()) {
                    lifecycle::HealthTransition::WentDown => {
                        lifecycle::log_event("后端无法访问，显示重连提示并尝试恢复");
                        let _ = proxy.send_event(UserEvent::BackendDown);
                    }
                    lifecycle::HealthTransition::Recovered => {
                        lifecycle::log_event("后端恢复，保留当前界面");
                        let _ = proxy.send_event(UserEvent::BackendUp);
                    }
                    lifecycle::HealthTransition::None => {}
                }
                if detector.is_down() && !ok {
                    let _ = sup.recover();
                }
            }
        });
    }

    let showing_offline = Arc::new(AtomicBool::new(!backend_ok));
    let url_for_fallback = base_url.clone();

    let has_webview = _webview_guard.is_some();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {}
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                window.set_visible(false);
            }
            Event::UserEvent(UserEvent::FocusWindow) | Event::UserEvent(UserEvent::TrayOpen) => {
                if has_webview {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                } else {
                    open_in_browser(&url_for_fallback);
                }
            }
            Event::UserEvent(UserEvent::TrayQuit) => {
                lifecycle::log_event("用户从托盘退出");
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::BackendDown) => {
                if let Some(wv) = _webview_guard.as_ref() {
                    if server.alive() {
                        if showing_offline.load(Ordering::SeqCst) {
                            showing_offline.store(false, Ordering::SeqCst);
                            let _ = wv.load_url(&url_for_fallback);
                        } else {
                            let _ = wv.evaluate_script(
                                "window.__linklinkBackendDown=false;window.dispatchEvent(new CustomEvent('linklink-backend',{detail:{down:false}}));",
                            );
                        }
                    } else {
                        // Keep the current page and state. The UI shows an overlay.
                        // Only fall back to the built-in page if the app never loaded.
                        let _ = wv.evaluate_script(
                            "window.__linklinkBackendDown=true;window.dispatchEvent(new CustomEvent('linklink-backend',{detail:{down:true}}));",
                        );
                    }
                }
            }
            Event::UserEvent(UserEvent::BackendUp) => {
                if let Some(wv) = _webview_guard.as_ref() {
                    if showing_offline.load(Ordering::SeqCst) {
                        showing_offline.store(false, Ordering::SeqCst);
                        let _ = wv.load_url(&url_for_fallback);
                    } else {
                        let _ = wv.evaluate_script(
                            "window.__linklinkBackendDown=false;window.dispatchEvent(new CustomEvent('linklink-backend',{detail:{down:false}}));",
                        );
                    }
                }
            }
            _ => {}
        }
    });
}
