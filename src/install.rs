//! Servisi kurma, durdurma ve kaldırma.

use crate::config::{self, Config, DpiTool};
use crate::service::SERVICE_NAME;
use crate::{dpi, proxy, sysdns};
use std::ffi::OsString;
use std::time::Duration;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType,
    ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

fn manager() -> Result<ServiceManager, String> {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .map_err(|e| format!("Servis yöneticisi açılamadı (yönetici izni gerekli): {e}"))
}

/// Servisin durumu; kurulu değilse None.
pub fn status() -> Option<ServiceState> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS).ok()?;
    svc.query_status().ok().map(|s| s.current_state)
}

/// Servis çalışıyorsa durdurur ve durana kadar (en fazla 10 sn) bekler.
/// Durunca servis DNS ayarlarını ve DPI aracını kendisi geri alır.
pub fn stop() -> Result<(), String> {
    let mgr = manager()?;
    let Ok(svc) = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP) else { return Ok(()) };
    if svc.query_status().map(|s| s.current_state == ServiceState::Stopped).unwrap_or(true) {
        return Ok(());
    }
    let _ = svc.stop();
    for _ in 0..40 {
        if svc.query_status().map(|s| s.current_state == ServiceState::Stopped).unwrap_or(true) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("Servis 10 saniyede durmadı; bilgisayarı yeniden başlatıp tekrar dene.".into())
}

fn remove(mgr: &ServiceManager) -> Result<bool, String> {
    stop()?;
    let Ok(svc) = mgr.open_service(SERVICE_NAME, ServiceAccess::DELETE) else { return Ok(false) };
    svc.delete().map_err(|e| format!("Servis silinemedi: {e}"))?;
    // Silme, servis tutamacı kapanınca tamamlanır; aynı adla hemen yeniden oluşturmak için kısa bekleme.
    drop(svc);
    std::thread::sleep(Duration::from_millis(500));
    Ok(true)
}

/// Ayarları kaydeder ve servisi (yeniden) kurup başlatır. `log` ilerleme yazısı alır.
pub fn install(cfg: &Config, log: &dyn Fn(String)) -> Result<(), String> {
    let mgr = manager()?;

    log("DoH sunucusu deneniyor...".into());
    let resolver = proxy::Resolver::new(cfg)?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(resolver.doh(&proxy::build_query("discord.com"))).map_err(|e| format!("DoH sunucusuna ulaşılamadı: {e}"))?;

    if cfg.dpi_tool == DpiTool::ByeDpi && !dpi::driver_installed() {
        log("Windows Packet Filter sürücüsü indirilip kuruluyor...".into());
        dpi::install_driver()?;
    }

    remove(&mgr)?;
    // Servis durduktan sonra 53. port boş olmalı; doluysa başka bir DNS aracı çalışıyordur.
    if std::net::UdpSocket::bind("127.0.0.1:53").is_err() || std::net::TcpListener::bind("127.0.0.1:53").is_err() {
        return Err("53. port başka bir program tarafından kullanılıyor (ör. DNSCrypt, SplitWire, AdGuard). Onu kapatıp tekrar dene.".into());
    }
    if cfg.dpi_tool != DpiTool::ByeDpi {
        dpi::remove_proxifyre();
    }
    if !matches!(cfg.dpi_tool, DpiTool::Drover | DpiTool::Warp) {
        crate::drover::remove();
    }
    config::save(cfg)?;
    if matches!(cfg.dpi_tool, DpiTool::GoodbyeDpi | DpiTool::ByeDpi | DpiTool::Drover) {
        dpi::extract()?;
    }
    if matches!(cfg.dpi_tool, DpiTool::Drover | DpiTool::Warp) {
        log("Discord Drover indiriliyor ve doğrulanıyor...".into());
        crate::drover::prepare()?;
    }
    if cfg.dpi_tool == DpiTool::Warp && crate::warp::load().is_none() {
        log("Cloudflare WARP kaydı alınıyor...".into());
        crate::warp::save(&crate::warp::register()?)?;
    }
    if cfg.dpi_tool == DpiTool::ByeDpi {
        dpi::register_proxifyre()?;
    }

    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from("SecDoH - seçici DNS-over-HTTPS"),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        // Portable: servis exe'yi bulunduğu klasörden çalıştırır.
        executable_path: std::env::current_exe().map_err(|e| e.to_string())?,
        launch_arguments: vec![OsString::from("service")],
        dependencies: vec![],
        account_name: None,
        account_password: None,
    };
    let svc = mgr
        .create_service(&info, ServiceAccess::START | ServiceAccess::CHANGE_CONFIG)
        .map_err(|e| format!("Servis oluşturulamadı: {e}"))?;
    let _ = svc.set_description("Discord ve seçili sitelerin DNS sorgularını DoH ile şifreler, DPI aracını yönetir.");
    // Servis çökerse kendiliğinden yeniden başlasın: açılışta kalan DNS ayarını geri alır.
    let restart = |s| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(s) };
    let fa = svc.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86400)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(2), restart(5), restart(30)]),
    });
    // Hata koduyla kapanınca da (ör. açılışta 53. port geçici olarak doluysa) yeniden dene.
    if let Err(e) = fa.and_then(|_| svc.set_failure_actions_on_non_crash_failures(true)) {
        log(format!("Uyarı: servisin çökünce yeniden başlama ayarı yapılamadı: {e}"));
    }
    svc.start::<&str>(&[]).map_err(|e| format!("Servis başlatılamadı: {e}"))?;
    log("Kuruldu, servis çalışıyor.".into());
    Ok(())
}

pub fn uninstall() -> Result<String, String> {
    let mgr = manager()?;
    let removed = remove(&mgr)?;
    // Servis düzgün durmadıysa kalan ayarları burada geri yükle.
    let mut state = sysdns::load_state();
    if !state.adapters.is_empty() {
        sysdns::restore(&mut state);
        sysdns::flush_cache();
    }
    dpi::remove_proxifyre();
    let discord_locked = crate::drover::remove();
    let mut msg = String::from(if removed { "SecDoH kaldırıldı." } else { "Kurulu servis bulunamadı, kalanlar temizlendi." });
    if state.adapters.is_empty() {
        msg.push_str(" DNS ayarları eski haline döndü.");
    } else {
        msg.push_str(" Bazı bağdaştırıcıların DNS ayarı geri yüklenemedi; Kaldır'a tekrar bas ya da ağ ayarlarından DNS'i otomatiğe al.");
    }
    if discord_locked {
        msg.push_str(" Discord açık: DLL devre dışı bırakıldı, Discord'u yeniden başlat.");
    }
    if dpi::bin_dir().exists() && std::fs::remove_dir_all(dpi::bin_dir()).is_err() {
        // WinDivert sürücüsü kapanıştan sonra bir süre dosyayı tutabilir.
        msg.push_str(&format!(" {} şu an silinemedi; bilgisayarı yeniden başlattıktan sonra elle silebilirsin.", dpi::bin_dir().display()));
    }
    if let Some(parent) = dpi::bin_dir().parent() {
        let _ = std::fs::remove_dir(parent); // boşsa
    }
    Ok(msg)
}
