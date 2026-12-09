#![windows_subsystem = "windows"]

//! Entry point.
//!
//! Without arguments the GUI starts (that is what the packaged exe is for).
//! Every other mode is a verification harness that exercises the same code
//! paths headlessly, so behaviour can be checked from WSL where there is no
//! Windows desktop:
//!
//! * `--check`      state directory, ports, certificate thumbprint
//! * `--dns HOST`   one multi-source DoH race
//! * `--resolve`    resolve + TCP latency ordering
//! * `--pac`        print the generated PAC
//! * `--recover`    undo a crashed run's leftover system settings
//! * `--run`        start the proxy without a window (Ctrl+C to stop)
//! * `--selftest`   GUI that closes itself, for a real-machine smoke test

use std::sync::Arc;
use std::time::Duration;

use gha::app::engine::{self, Engine, Event};
use gha::cert::certs::CertService;
use gha::core::config::{self, DomainSet, Endpoints};
use gha::net::dns::DnsClient;
use gha::net::proxy::GhxServer;
use gha::net::resolver::DomainResolver;

const USAGE: &str = "\
gha — GitHub 访问加速器（Rust 重写版）

用法：
  gha              启动悬浮球
  gha --spin       悬浮球旋转预览（不接管系统设置，用于检查动画）
  gha --check      打印状态目录、端口占用、根证书指纹
  gha --dns HOST   跑一次多源 DoH 竞速
  gha --resolve HOST
                   解析并按 TCP 时延排序，打印候选地址
  gha --pac        打印当前会生成的 PAC 脚本
  gha --recover    还原上次异常退出遗留的系统设置
  gha --run        不显示窗口直接开始加速（Ctrl+C 停止）
  gha --selftest   启动悬浮球并在 2 秒后自动关闭（自检）
";

/// What the window front end is asked for. On Windows this is the real type
/// from the window module; elsewhere it exists only so the signatures match.
#[cfg(windows)]
type GuiOptions = gha::ui::window::Options;
#[cfg(not(windows))]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct GuiOptions {
    demo: bool,
    selftest: bool,
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str);

    // The binary is a Windows-subsystem app (no console is ever allocated
    // for GUI launches); CLI modes re-attach to the console they were
    // started from so --check / --dns / --run output stays visible.
    if first.is_some() && !matches!(first, Some("--selftest") | Some("--spin")) {
        attach_parent_console();
    }

    match first {
        None | Some("--ui") | Some("--ball") => return run_gui(GuiOptions::default()),
        Some("--selftest") => {
            return run_gui(GuiOptions {
                selftest: true,
                ..Default::default()
            })
        }
        Some("--spin") => {
            return run_gui(GuiOptions {
                demo: true,
                ..Default::default()
            })
        }
        Some("--help") | Some("-h") => {
            print!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        _ => {}
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("gha: 无法创建运行时：{error}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let code = match first {
        Some("--check") => check(),
        Some("--dns") => match args.get(1) {
            Some(host) => runtime.block_on(dns_probe(host)),
            None => usage_error("--dns 需要一个域名"),
        },
        Some("--resolve") => match args.get(1) {
            Some(host) => runtime.block_on(resolve_probe(host)),
            None => usage_error("--resolve 需要一个域名"),
        },
        Some("--pac") => pac_preview(),
        Some("--recover") => {
            let repaired = engine::recover_from_state();
            println!(
                "{}",
                if repaired {
                    "已还原"
                } else {
                    "无需还原"
                }
            );
            0
        }
        Some("--run") => {
            #[cfg(windows)]
            if !gha::system::syscfg::acquire_instance_lock() {
                eprintln!("gha: 已在运行中，请勿重复启动");
                0
            } else {
                runtime.block_on(run_headless())
            }
            #[cfg(not(windows))]
            {
                runtime.block_on(run_headless())
            }
        }
        Some(other) => {
            eprintln!("gha: 未知参数 {other}\n\n{USAGE}");
            2
        }
        None => 0,
    };
    std::process::ExitCode::from(code)
}

fn usage_error(message: &str) -> u8 {
    eprintln!("gha: {message}\n\n{USAGE}");
    2
}

fn check() -> u8 {
    let home = config::home_dir();
    println!("版本        {}", config::VERSION);
    println!("状态目录    {}", home.display());
    println!("端点列表    内置 {} 项", Endpoints::new().hosts().len());
    println!("证书目录    {}", config::ca_dir().display());
    println!("域名提示    {}", config::hints_file().display());
    println!(
        "域名规则    {} 条（接管 {} 个域名）",
        DomainSet::new().patterns().len(),
        config::HOSTS_DOMAINS.len()
    );
    for port in [
        config::HTTPS_PORT_BASE,
        config::HTTP_PORT_BASE,
        config::GIT_PORT_BASE,
        config::SSH_PORT_BASE,
        config::PROXY_PORT_BASE,
    ] {
        let state = if config::can_bind(port) {
            "空闲"
        } else {
            "被占用"
        };
        println!("端口 {port:<6} {state}");
    }
    println!("TLS 后端    ring（rustls）");
    println!(
        "接管支持    {}",
        if gha::system::syscfg::supported() {
            "是"
        } else {
            "否（非 Windows）"
        }
    );
    let certs = CertService::new();
    if config::ca_cert_file().is_file() {
        println!("根证书指纹  {}", certs.thumbprint());
        println!(
            "hosts 状态  {}",
            if gha::system::syscfg::hosts_applied() {
                "已接管"
            } else {
                "未接管"
            }
        );
        println!(
            "hosts 可写  {}",
            if gha::system::syscfg::can_write_hosts() {
                "是"
            } else {
                "否（将使用系统代理）"
            }
        );
    } else {
        println!("根证书      尚未生成（首次启动时创建）");
    }
    0
}

fn pac_preview() -> u8 {
    let resolver = DomainResolver::new(
        Endpoints::new(),
        Arc::new(DomainSet::new()),
        gha::logging::noop_sink(),
        Arc::new(|_host: &str, _ips: &[String]| {}),
    );
    let server = GhxServer::new(
        resolver,
        Arc::new(CertService::new()),
        Arc::new(DomainSet::new()),
        gha::logging::noop_sink(),
    );
    print!("{}", server.pac_text());
    0
}

async fn dns_probe(host: &str) -> u8 {
    let client = Arc::new(DnsClient::new());
    let started = std::time::Instant::now();
    let addresses = client.resolve(host).await;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    println!("{host}: {} 个地址，用时 {elapsed:.0} ms", addresses.len());
    for address in &addresses {
        println!("  {address}");
    }
    if addresses.is_empty() {
        eprintln!("gha: 没有拿到任何地址（网络不可用或全部 DNS 源失败）");
        1
    } else {
        0
    }
}

async fn resolve_probe(host: &str) -> u8 {
    let resolver = DomainResolver::new(
        Endpoints::new(),
        Arc::new(DomainSet::new()),
        gha::logging::stderr_sink(),
        Arc::new(|_host: &str, _ips: &[String]| {}),
    );
    let started = std::time::Instant::now();
    let addresses = resolver.resolve(host, config::HTTPS_PORT_BASE).await;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    println!("{host}: 候选 {} 个，用时 {elapsed:.0} ms", addresses.len());
    for (index, address) in addresses.iter().enumerate() {
        println!("  {}. {address}", index + 1);
    }
    if addresses.is_empty() {
        1
    } else {
        0
    }
}

/// `--run`: the engine without a window. Same start-up order and the same
/// teardown, which makes it the cheapest end-to-end check on a real machine.
async fn run_headless() -> u8 {
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Engine::new(
        events_tx,
        Arc::new(DomainSet::new()),
        gha::logging::stderr_sink(),
    );
    let runner = Arc::clone(&engine);
    tokio::spawn(async move { runner.run().await });

    let monitor = tokio::spawn(async move {
        while let Some(event) = events_rx.recv().await {
            match event {
                Event::State { state, .. } => println!("[状态] {state:?}"),
                Event::Warmup { done, total, .. } => println!("[暖机] {done}/{total}"),
                Event::Takeover { mode, count, .. } => println!("[接管] {mode} {count}"),
                Event::Log { message, .. } => println!("[日志] {message}"),
                Event::Resolved { host, count, .. } => println!("[解析] {host} -> {count}"),
            }
        }
    });

    match tokio::signal::ctrl_c().await {
        Ok(()) => println!("gha: 收到中断，正在恢复系统设置…"),
        Err(error) => eprintln!("gha: 无法监听 Ctrl+C：{error}"),
    }
    engine.stop();
    // Wait for the cleanup path before dropping the engine, so a console user
    // sees "已恢复系统设置" rather than a torn-down task.
    let _ = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if engine.server().is_none() {
                break;
            }
        }
    })
    .await;
    drop(engine);
    monitor.abort();
    0
}

#[cfg(windows)]
fn run_gui(options: GuiOptions) -> std::process::ExitCode {
    hide_own_console();
    if !gha::system::syscfg::acquire_instance_lock() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SYSTEMMODAL,
        };
        // SAFETY: the strings are static; the call is fire-and-forget.
        unsafe {
            let _ = MessageBoxW(
                None,
                w!("gha 已在运行中，请勿重复启动。"),
                w!("gha"),
                MB_OK | MB_ICONINFORMATION | MB_SYSTEMMODAL,
            );
        }
        return std::process::ExitCode::SUCCESS;
    }
    let code = gha::ui::window::run(options);
    if options.selftest {
        println!("GUI SELFTEST OK");
    }
    code
}

/// The window is Windows-only by requirement; on the Linux host the CLI modes
/// are the way in.
#[cfg(not(windows))]
fn run_gui(_options: GuiOptions) -> std::process::ExitCode {
    eprintln!("gha: 界面只在 Windows 下可用，本机请用 --run / --check / --resolve");
    std::process::ExitCode::FAILURE
}

/// CLI modes run from a terminal: the Windows subsystem starts the process
/// console-less, so re-attach to the parent console (the one the user
/// launched gha from) and switch it to UTF-8 so the Chinese log lines
/// render correctly. A no-op when there is no parent console (Explorer
/// launch of a headless mode), which is expected there.
#[cfg(windows)]
fn attach_parent_console() {
    use windows::Win32::System::Console::{
        AttachConsole, SetConsoleOutputCP, ATTACH_PARENT_PROCESS,
    };
    // SAFETY: attaching to the caller's console is always a valid request;
    // SetConsoleOutputCP only touches this process's console state.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let _ = SetConsoleOutputCP(65001);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

/// Hides a console window if one exists (belt-and-braces: the Windows
/// subsystem normally never allocates one for the GUI launch paths).
#[cfg(windows)]
fn hide_own_console() {
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    // SAFETY: both calls accept the handle returned by the kernel and cannot
    // invalidate anything we own.
    unsafe {
        let window = GetConsoleWindow();
        if !window.is_invalid() {
            let _ = ShowWindow(window, SW_HIDE);
        }
    }
}
