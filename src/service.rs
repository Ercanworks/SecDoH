//! Windows servisi ve çalışma döngüsü.

use crate::config::{self, Config, DpiTool};
use crate::{dpi, proxy, sysdns};
use std::process::Child;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use windows_service::service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

pub const SERVICE_NAME: &str = "SecDoH";

/// Windows kapanıyor: Discord DLL'leri yerinde kalsın, açılışta servis kaldığı yerden devam eder.
static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// DPI aracını (ve ByeDPI için ProxiFyre servisini) çalışır durumda tutar.
fn ensure_dpi(cfg: &Config, child: &mut Option<Child>, goodbye: &mut Option<Child>) {
    if cfg.dpi_tool == DpiTool::GoodbyeDpi || cfg.dpi_tool.uses_byedpi() {
        ensure_tool(cfg, cfg.dpi_tool, child);
    }
    if cfg.goodbye_combo() {
        ensure_tool(cfg, DpiTool::GoodbyeDpi, goodbye);
    }
    if cfg.dpi_tool.uses_proxifyre() && !dpi::proxifyre_running() {
        match dpi::start_proxifyre() {
            Ok(()) => config::log("ProxiFyre başlatıldı"),
            Err(e) => config::log(&format!("ProxiFyre: {e}")),
        }
    }
}

/// Gömülü bir aracı (GoodbyeDPI ya da ByeDPI) çalışır durumda tutar; kapanmışsa yeniden başlatır.
fn ensure_tool(cfg: &Config, tool: DpiTool, child: &mut Option<Child>) {
    let alive = child.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_none());
    if !alive {
        if let Some(c) = child.as_mut() {
            config::log("DPI aracı kapanmış, yeniden başlatılıyor");
            dpi::stop(c);
        }
        *child = None;
        match dpi::start_tool(tool, cfg.dpi_level, &cfg.domains, dpi::SOCKS_PORT) {
            Ok(c) => {
                *child = Some(c);
                config::log(&format!("{tool:?} başlatıldı, seviye {}", cfg.dpi_level));
            }
            Err(e) => config::log(&format!("DPI aracı başlatılamadı: {e}")),
        }
    }
}

/// Vekili ve seçilen DPI aracını başlatır, durdurulana kadar sistem DNS'ini yönetir.
pub async fn run(cfg: Config, mut stop: watch::Receiver<bool>) -> Result<(), String> {
    // Önceki çalışma çöktüyse DNS hâlâ 127.0.0.1'de olabilir: vekil açılamasa bile önce geri al.
    let mut state = sysdns::load_state();
    if !state.adapters.is_empty() {
        config::log("Önceki çalışmadan kalan DNS ayarları geri yükleniyor");
        sysdns::restore(&mut state);
        sysdns::flush_cache();
    }

    let resolver = Arc::new(proxy::Resolver::new(&cfg)?);
    let addrs = ["127.0.0.1:53".parse().unwrap(), "[::1]:53".parse().unwrap()];
    proxy::serve(resolver.clone(), &addrs).await.map_err(|e| format!("53. port dinlenemedi (başka bir DNS aracı açık olabilir): {e}"))?;
    config::log(&format!("Vekil çalışıyor, DPI aracı: {:?}", cfg.dpi_tool));

    // Tünelli yöntemlerde DLL'in/ProxiFyre'ın bağlandığı SOCKS5 vekili bu süreçteki tüneldir.
    // Açılamazsa ölü vekile yönlendirme yapılmasın: servis hatayla durur, sebep günlüğe yazılır.
    let _tunnel = if cfg.dpi_tool.uses_tunnel() {
        let p = crate::warp::load().ok_or("WireGuard profili yok: Kur / Güncelle ile WARP kaydı al ya da profil yükle")?;
        Some(crate::warp::start(p, dpi::SOCKS_PORT, resolver.clone()).await.map_err(|e| format!("WireGuard tüneli başlatılamadı: {e}"))?)
    } else {
        None
    };
    let embedded = cfg.dpi_tool == DpiTool::GoodbyeDpi || cfg.dpi_tool.uses_byedpi() || cfg.goodbye_combo();
    // Discord güncellenince yeni app-x.y.z klasörünü açar açmaz yeni sürümü başlatır; DLL'in ondan
    // önce yerinde olması için klasörler ayrı bir iş parçacığında her saniye denetlenir.
    let drover_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dll = cfg.dpi_tool.uses_dll();
    let drover_thread = dll.then(|| {
        let stop = drover_stop.clone();
        std::thread::spawn(move || {
            let (mut warned, mut known) = (std::collections::HashSet::new(), std::collections::HashMap::new());
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                crate::drover::sync(&mut warned, &mut known);
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    });
    if embedded {
        dpi::extract()?;
    }
    let (mut child, mut goodbye): (Option<Child>, Option<Child>) = (None, None);
    let auto_plain = cfg.plain_dns.is_empty();

    loop {
        ensure_dpi(&cfg, &mut child, &mut goodbye);
        if auto_plain {
            resolver.set_plain(&sysdns::network_dns(&state));
        }
        let want = cfg.dpi_tool != DpiTool::External || sysdns::any_running(&cfg.watch_processes);
        if want {
            if sysdns::apply(&mut state) {
                sysdns::flush_cache();
                config::log("Sistem DNS'i yerel vekile yönlendirildi");
            }
        } else if !state.adapters.is_empty() {
            let ok = sysdns::restore(&mut state);
            sysdns::flush_cache();
            if ok {
                config::log("DPI aracı kapandı, DNS ayarları geri yüklendi");
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            _ = stop.changed() => break,
        }
    }

    for c in [child.as_mut(), goodbye.as_mut()].into_iter().flatten() {
        dpi::stop(c);
    }
    if cfg.dpi_tool.uses_proxifyre() {
        dpi::stop_proxifyre();
    }
    drover_stop.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(t) = drover_thread {
        let _ = t.join();
    }
    // Vekil kapanınca DLL kalırsa Discord ölü vekile bağlanmaya çalışıp açılamaz.
    if dll && !SHUTTING_DOWN.load(std::sync::atomic::Ordering::SeqCst) && crate::drover::remove() {
        config::log("Discord açık: DLL devre dışı bırakıldı, Discord'u yeniden başlatınca vekilsiz çalışır");
    }
    let ok = sysdns::restore(&mut state);
    sysdns::flush_cache();
    config::log(if ok {
        "Durduruldu, DNS ayarları geri yüklendi"
    } else {
        "Durduruldu, ama bazı DNS ayarları geri yüklenemedi (bir sonraki açılışta yeniden denenecek; hemen düzeltmek için Kaldır'a bas)"
    });
    Ok(())
}

define_windows_service!(ffi_service_main, service_main);

pub fn start_dispatcher() -> Result<(), String> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|e| e.to_string())
}

fn service_main(_args: Vec<OsString>) {
    // run'daki hatalar run_service içinde yazılır; buraya yalnızca SCM kayıt hataları düşer.
    if let Err(e) = run_service() {
        config::log(&format!("Servis başlatılamadı: {e}"));
    }
}

fn status(state: ServiceState, accept: ServiceControlAccept, code: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(code),
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    }
}

fn run_service() -> Result<(), String> {
    let (tx, rx) = watch::channel(false);
    let handler = move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if c == ServiceControl::Shutdown {
                SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            let _ = tx.send(true);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let h = service_control_handler::register(SERVICE_NAME, handler).map_err(|e| e.to_string())?;
    h.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN, 0))
        .map_err(|e| e.to_string())?;

    let result = config::load().and_then(|cfg| {
        let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        rt.block_on(run(cfg, rx))
    });
    // Durdu bildirilince SCM süreci hemen sonlandırabilir: hata ondan önce yazılmalı.
    if let Err(e) = &result {
        config::log(&format!("Servis hatası: {e}"));
    }
    let code = if result.is_ok() { 0 } else { 1 };
    let _ = h.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), code));
    Ok(()) // hata yukarıda günlüğe yazıldı
}
