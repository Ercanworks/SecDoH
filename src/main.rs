#![windows_subsystem = "windows"]

mod config;
mod dpi;
mod drover;
mod gui;
mod install;
mod probe;
mod warp;
mod proxy;
mod service;
mod sysdns;

use std::sync::Arc;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

const HELP: &str = "\
SecDoH - Discord ve seçili sitelerin DNS sorgularını DoH ile şifreler.

Kullanım:
  secdoh               ayar ve kurulum penceresi (yönetici izni ister)
  secdoh install       exe'nin yanındaki config.toml ile kur (yönetici)
  secdoh uninstall     kaldır ve DNS ayarlarını geri yükle
  secdoh probe [--all] ayardaki yöntemi bütün güç seviyelerinde dener (--all: bütün yöntemleri)
  secdoh run           servis kurmadan ön planda çalıştır (yönetici, Ctrl+C ile dur)
  secdoh test-proxy P  sistem DNS'ine dokunmadan vekili 127.0.0.1:P üzerinde aç";

fn is_admin() -> bool {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CREATE_SERVICE).is_ok()
}

/// Aynı komutu yönetici olarak yeniden başlatır (UAC penceresi).
fn relaunch_elevated(arg: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let r = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(exe.as_os_str()), &HSTRING::from(arg), None, SW_SHOWNORMAL) };
    r.0 as isize > 32
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if cmd != "service" && !cmd.is_empty() {
        // Pencere uygulaması olarak derlendiği için komut satırında çıktıyı görmek üzere konsola bağlan.
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
        }
    }

    let result = match cmd {
        "service" => service::start_dispatcher(),
        "" | "install" | "uninstall" | "probe" if !is_admin() => {
            if relaunch_elevated(cmd) { Ok(()) } else { Err("Yönetici izni verilmedi.".into()) }
        }
        // Yönetici olmadan DNS değiştirilemez; yarım çalışıp başarılı görünmesin.
        "run" if !is_admin() => Err("run komutu yönetici olarak çalıştırılmalı.".into()),
        "" => gui::run(),
        "install" => config::load().and_then(|cfg| install::install(&cfg, &|m| config::out(&m, false))),
        "uninstall" => install::uninstall().map(|m| config::out(&m, false)),
        "probe" => config::load().and_then(|cfg| {
            install::stop()?;
            let tools = if args.get(1).is_some_and(|a| a == "--all") {
                vec![config::DpiTool::None, config::DpiTool::GoodbyeDpi, config::DpiTool::ByeDpi]
            } else {
                vec![cfg.dpi_tool]
            };
            let found = probe::run(&cfg, &tools, false, &std::sync::atomic::AtomicBool::new(false), &|m| config::out(&m, false))?;
            config::out(&if found.is_empty() { "Hiçbir ayar çalışmadı".into() } else { format!("Çalışanlar: {}", probe::summary(&found)) }, false);
            Ok(())
        }),
        "run" => config::load().and_then(|cfg| {
            let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            rt.block_on(async {
                let (tx, rx) = tokio::sync::watch::channel(false);
                tokio::spawn(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    let _ = tx.send(true);
                });
                service::run(cfg, rx).await
            })
        }),
        "test-proxy" => test_proxy(args.get(1).and_then(|p| p.parse().ok()).unwrap_or(15353)),
        _ => {
            config::out(HELP, false);
            Ok(())
        }
    };
    if let Err(e) = result {
        config::out(&format!("Hata: {e}"), true);
        std::process::exit(1);
    }
}

fn test_proxy(port: u16) -> Result<(), String> {
    let cfg = config::load()?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let resolver = Arc::new(proxy::Resolver::new(&cfg)?);
        let addr = format!("127.0.0.1:{port}").parse().unwrap();
        proxy::serve(resolver, &[addr]).await.map_err(|e| e.to_string())?;
        config::out(&format!("Vekil 127.0.0.1:{port} üzerinde (Ctrl+C ile dur)"), false);
        let _ = tokio::signal::ctrl_c().await;
        Ok(())
    })
}
