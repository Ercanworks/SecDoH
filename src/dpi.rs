//! Gömülü DPI araçları (GoodbyeDPI, ByeDPI + ProxiFyre): dosyaları çıkarma,
//! güç seviyeleri ve süreçleri başlatma.

use crate::config::DpiTool;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

pub const LEVELS: u8 = 6;
/// Servisin ByeDPI'yi çalıştırdığı port; otomatik test başka port kullanır.
pub const SOCKS_PORT: u16 = 1080;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

macro_rules! vendor {
    ($($rel:literal),* $(,)?) => { &[$(($rel, include_bytes!(concat!("../vendor/", $rel)) as &[u8])),*] };
}

const FILES: &[(&str, &[u8])] = vendor![
    "goodbyedpi/goodbyedpi.exe",
    "goodbyedpi/WinDivert.dll",
    "goodbyedpi/WinDivert64.sys",
    "byedpi/ciadpi.exe",
    "proxifyre/ProxiFyre.exe",
    "proxifyre/ProxiFyre.exe.config",
    "proxifyre/ProxiFyre.Configuration.dll",
    "proxifyre/socksify.dll",
    "proxifyre/Newtonsoft.Json.dll",
    "proxifyre/NLog.dll",
    "proxifyre/NLog.config",
    "proxifyre/Topshelf.dll",
    "licenses/NOTICE.txt",
    "licenses/LICENSE-goodbyedpi.txt",
    "licenses/LICENSE-windivert.txt",
    "licenses/LICENSE-getline.txt",
    "licenses/LICENSE-uthash.txt",
    "licenses/LICENSE-byedpi.txt",
    "licenses/LICENSE-proxifyre.txt",
    "licenses/LICENSE-nlog.txt",
    "licenses/LICENSE-newtonsoft-json.txt",
    "licenses/LICENSE-topshelf.txt",
    "licenses/LICENSE-boringtun.txt",
];

/// Gömülü araçlar korumalı Program Files altına çıkarılır: SYSTEM olarak çalışan bu dosyalar
/// normal kullanıcı tarafından değiştirilemesin (ProxiFyre başka yerden servis olarak çalışmayı reddeder).
pub fn bin_dir() -> PathBuf {
    PathBuf::from(std::env::var("PROGRAMFILES").unwrap_or_else(|_| r"C:\Program Files".into())).join("SecDoH").join("bin")
}

/// Gömülü dosyaları bin klasörüne yazar. Değişmiş ya da eksik olanlar exe'nin içinden
/// yeniden yazılır; böylece servisin çalıştırdığı dosyalar dışarıdan değiştirilemez.
pub fn extract() -> Result<(), String> {
    for (rel, data) in FILES {
        let p = bin_dir().join(rel);
        if std::fs::read(&p).ok().as_deref() == Some(*data) {
            continue;
        }
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, data).map_err(|e| format!("{} yazılamadı: {e}", p.display()))?;
    }
    Ok(())
}

pub fn level_name(level: u8) -> &'static str {
    match level {
        1 => "Çok hafif",
        2 => "Hafif",
        3 => "Orta",
        4 => "Güçlü",
        5 => "Çok güçlü",
        _ => "En güçlü (bazı siteleri bozabilir)",
    }
}

/// Seviyeye göre araç parametreleri. Hafiften güçlüye: önce yalnızca paket bölme,
/// sonra sahte paketler. -9 yerine -8 kullanılır, çünkü -9 QUIC'i bütün sitelerde kapatır.
pub fn level_args(tool: DpiTool, level: u8) -> &'static str {
    match (tool, level) {
        (DpiTool::GoodbyeDpi, 1) => "-p -r -s -e 40",
        (DpiTool::GoodbyeDpi, 2) => "-p -r -s -f 2 -k 2 -n -e 2 --frag-by-sni",
        (DpiTool::GoodbyeDpi, 3) => "-5",
        (DpiTool::GoodbyeDpi, 4) => "-8",
        (DpiTool::GoodbyeDpi, 5) => "-8 --fake-gen=5 --fake-resend=2",
        (DpiTool::GoodbyeDpi, _) => "-8 --set-ttl 3 --fake-gen=10 --fake-resend=3",
        (DpiTool::ByeDpi, 1) => "-s 1+s",
        (DpiTool::ByeDpi, 2) => "-s 1 -d 3+s",
        (DpiTool::ByeDpi, 3) => "-s 1 -d 3+s -r 1+s",
        (DpiTool::ByeDpi, 4) => "-s 1 -d 3+s -M h,d -A torst -r 1+s",
        (DpiTool::ByeDpi, 5) => "-d 1 -f -1 -t 6 -r 1+s",
        (DpiTool::ByeDpi, _) => "-o 1 -d 1+s -f -1 -t 5 -r 1+s -A torst,ssl_err -f -1 -t 3 -d 1+s",
        // DLL modu aynı ByeDPI ayarlarını kullanır.
        (DpiTool::Drover, l) => level_args(DpiTool::ByeDpi, l),
        _ => "",
    }
}

fn hosts_file(domains: &[String]) -> Result<PathBuf, String> {
    let p = bin_dir().join("hosts.txt");
    std::fs::write(&p, domains.join("\n") + "\n").map_err(|e| e.to_string())?;
    Ok(p)
}

/// Başlatılan araçlar bu iş nesnesine bağlanır: servis (ya da arayüz) çökse bile
/// Windows onları kapatır, sahipsiz GoodbyeDPI/ByeDPI kalmaz.
fn job() -> Option<isize> {
    use windows::Win32::System::JobObjects::*;
    static JOB: std::sync::OnceLock<Option<isize>> = std::sync::OnceLock::new();
    *JOB.get_or_init(|| unsafe {
        let h = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(h, JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of_val(&info) as u32).ok()?;
        Some(h.0 as isize)
    })
}

fn spawn(exe: PathBuf, args: Vec<String>) -> Result<Child, String> {
    let child = Command::new(&exe)
        .args(&args)
        .current_dir(exe.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("{} başlatılamadı: {e}", exe.display()))?;
    if let Some(j) = job() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        if let Err(e) = unsafe { windows::Win32::System::JobObjects::AssignProcessToJobObject(HANDLE(j as _), HANDLE(child.as_raw_handle())) } {
            crate::config::log(&format!("{} iş nesnesine bağlanamadı: {e}", exe.display()));
        }
    }
    Ok(child)
}

/// DPI aracını başlatır. ByeDPI için `port` SOCKS portudur.
pub fn start_tool(tool: DpiTool, level: u8, domains: &[String], port: u16) -> Result<Child, String> {
    let hosts = hosts_file(domains)?.display().to_string();
    let mut args: Vec<String> = Vec::new();
    let exe = match tool {
        DpiTool::GoodbyeDpi => {
            args.extend(level_args(tool, level).split_whitespace().map(String::from));
            args.extend(["--blacklist".into(), hosts]);
            bin_dir().join("goodbyedpi/goodbyedpi.exe")
        }
        DpiTool::ByeDpi | DpiTool::Drover => {
            args.extend(["-i".into(), "127.0.0.1".into(), "-p".into(), port.to_string(), "-H".into(), hosts]);
            args.extend(level_args(tool, level).split_whitespace().map(String::from));
            bin_dir().join("byedpi/ciadpi.exe")
        }
        _ => return Err("bu araç başlatılamaz".into()),
    };
    spawn(exe, args)
}

const PF_SERVICE: &str = "ProxiFyreService";

fn proxifyre_exe() -> PathBuf {
    bin_dir().join("proxifyre").join("ProxiFyre.exe")
}

/// ProxiFyre servisi varsa ve bizim kopyamızı çalıştırıyorsa açar.
fn our_proxifyre(access: ServiceAccess) -> Option<windows_service::service::Service> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let svc = mgr.open_service(PF_SERVICE, access | ServiceAccess::QUERY_CONFIG).ok()?;
    let path = svc.query_config().ok()?.executable_path.to_string_lossy().to_lowercase();
    path.contains(&bin_dir().to_string_lossy().to_lowercase()).then_some(svc)
}

/// ProxiFyre'ı Discord (TCP+UDP) ve tarayıcıları (TCP) ByeDPI'ye yönlendirecek şekilde ayarlar
/// ve kendi servisi olarak kaydeder. ProxiFyre Topshelf kullanır: başka bir servisin altında
/// çalıştırılırsa kendini servis sanıp kapanır, bu yüzden ayrı servis olur. Kayıt da etkileşimli
/// oturum ister; bu yüzden servisin içinden değil, kurulum sırasında yapılır.
/// ProxiFyre'ın app-config.json içeriği. `apps`: kullanıcının eklediği uygulamalar.
/// `tcp_only`: vekil WireGuard tüneliyse UDP yönlendirilmez (tünelin SOCKS'u yalnızca CONNECT bilir);
/// Discord'un sesi ve oyunların UDP'si o zaman doğrudan gider.
fn proxifyre_config(apps: &[String], tcp_only: bool) -> String {
    let ep = format!("127.0.0.1:{SOCKS_PORT}");
    let both: &[&str] = if tcp_only { &["TCP"] } else { &["TCP", "UDP"] };
    let mut proxies = vec![
        serde_json::json!({ "id": "discord", "appNames": ["discord"], "socks5ProxyEndpoint": ep, "supportedProtocols": both }),
        serde_json::json!({ "id": "browsers", "appNames": ["chrome", "msedge", "firefox", "opera", "brave", "yandex"], "socks5ProxyEndpoint": ep, "supportedProtocols": ["TCP"] }),
    ];
    if !apps.is_empty() {
        proxies.push(serde_json::json!({ "id": "apps", "appNames": apps, "socks5ProxyEndpoint": ep, "supportedProtocols": both }));
    }
    serde_json::to_string_pretty(&serde_json::json!({ "logLevel": "Error", "bypassLan": true, "proxies": proxies })).unwrap_or_default()
}

pub fn register_proxifyre(apps: &[String], tcp_only: bool) -> Result<(), String> {
    std::fs::write(bin_dir().join("proxifyre").join("app-config.json"), proxifyre_config(apps, tcp_only)).map_err(|e| e.to_string())?;
    if !firewall(true) {
        return Err("ProxiFyre için güvenlik duvarı kuralı eklenemedi (netsh). Başka bir güvenlik duvarı yazılımı engelliyor olabilir.".into());
    }
    if our_proxifyre(ServiceAccess::QUERY_STATUS).is_some() {
        return Ok(());
    }
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).map_err(|e| e.to_string())?;
    if mgr.open_service(PF_SERVICE, ServiceAccess::QUERY_STATUS).is_ok() {
        return Err("Bilgisayarda başka bir ProxiFyre servisi kurulu; önce onu kaldır.".into());
    }
    let st = Command::new(proxifyre_exe())
        .args(["install", "--manual"])
        .current_dir(bin_dir().join("proxifyre"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| e.to_string())?;
    our_proxifyre(ServiceAccess::QUERY_STATUS)
        .map(|_| ())
        .ok_or_else(|| format!("ProxiFyre servisi kurulamadı (çıkış kodu {:?})", st.code()))
}

const FW_RULE: &str = "SecDoH ProxiFyre";

/// ProxiFyre yönlendirdiği bağlantıları kendi dinleyicilerine (rastgele port) aldığı için gelen
/// bağlantı izni ister. Yalnızca ProxiFyre.exe'ye özel iki kural (TCP, UDP); önce eskisi silinir.
/// Eklenecek kurallar eklenemediyse false.
fn firewall(add: bool) -> bool {
    let netsh = |args: &[String]| {
        Command::new("netsh").args(args).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).status().is_ok_and(|s| s.success())
    };
    let base = ["advfirewall", "firewall"].map(String::from);
    // Kural yoksa silme komutu hata döner; önemsiz.
    netsh(&[&base[..], &["delete".into(), "rule".into(), format!("name={FW_RULE}")]].concat());
    let mut ok = true;
    if add {
        for proto in ["TCP", "UDP"] {
            ok &= netsh(&[
                &base[..],
                &[
                    "add".into(),
                    "rule".into(),
                    format!("name={FW_RULE}"),
                    "dir=in".into(),
                    "action=allow".into(),
                    format!("program={}", proxifyre_exe().display()),
                    format!("protocol={proto}"),
                    "edge=no".into(),
                    "enable=yes".into(),
                ],
            ]
            .concat());
        }
    }
    ok
}

/// Kayıtlı ProxiFyre servisini başlatır.
pub fn start_proxifyre() -> Result<(), String> {
    let svc = our_proxifyre(ServiceAccess::QUERY_STATUS | ServiceAccess::START).ok_or("ProxiFyre servisi kurulu değil; SecDoH'u yeniden kur.")?;
    if svc.query_status().map(|s| s.current_state != ServiceState::Running).unwrap_or(true) {
        svc.start::<&str>(&[]).map_err(|e| format!("ProxiFyre başlatılamadı: {e:?}"))?;
    }
    Ok(())
}

pub fn proxifyre_running() -> bool {
    our_proxifyre(ServiceAccess::QUERY_STATUS)
        .and_then(|s| s.query_status().ok())
        .is_some_and(|s| matches!(s.current_state, ServiceState::Running | ServiceState::StartPending))
}

pub fn stop_proxifyre() {
    if let Some(s) = our_proxifyre(ServiceAccess::STOP | ServiceAccess::QUERY_STATUS) {
        let _ = s.stop();
        for _ in 0..20 {
            if s.query_status().map(|x| x.current_state == ServiceState::Stopped).unwrap_or(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
}

/// Bizim kurduğumuz ProxiFyre servisini durdurup siler. Servis kaldıysa (silinemediyse) false.
pub fn remove_proxifyre() -> bool {
    stop_proxifyre();
    let removed = our_proxifyre(ServiceAccess::DELETE).is_none_or(|s| s.delete().is_ok());
    firewall(false);
    removed
}

/// GoodbyeDPI'ın yüklediği WinDivert sürücüsünü, bizim kopyamızsa bellekten kaldırır.
/// GoodbyeDPI kapanınca sürücü yüklü kalır (hızlı başlatmada kapat/aç da onu silmez);
/// ExitLag gibi programlar onu çakışma sayar. Eski sürümlerin bıraktığı sürücüyü de tanımak için
/// tam yol değil, bizim klasör düzenimiz (`bin\goodbyedpi\WinDivert64.sys`) aranır.
/// Sürücü kaldıysa false.
pub fn unload_windivert() -> bool {
    let Ok(mgr) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else { return true };
    let Ok(svc) = mgr.open_service("WinDivert", ServiceAccess::QUERY_CONFIG | ServiceAccess::QUERY_STATUS | ServiceAccess::STOP) else { return true };
    let ours = svc
        .query_config()
        .is_ok_and(|c| c.executable_path.to_string_lossy().to_lowercase().ends_with(r"\bin\goodbyedpi\windivert64.sys"));
    // Başka bir programın WinDivert'i ya da hâlâ çalışan bir GoodbyeDPI (sürücüyü kullanıyor): dokunma.
    if !ours || crate::sysdns::any_running(&["goodbyedpi.exe".to_string()]) {
        return true;
    }
    let _ = svc.stop();
    for _ in 0..20 {
        if svc.query_status().map(|s| s.current_state == ServiceState::Stopped).unwrap_or(true) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    false
}

pub fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// ProxiFyre'ın ihtiyaç duyduğu Windows Packet Filter sürücüsü kurulu mu?
pub fn driver_installed() -> bool {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .and_then(|m| m.open_service("ndisrd", ServiceAccess::QUERY_STATUS))
        .is_ok()
}

const DRIVER_URL: &str = "https://github.com/wiresock/ndisapi/releases/download/v3.6.2/Windows.Packet.Filter.3.6.2.1.x64.msi";
const DRIVER_SHA256: &str = "9c388c0b7f189f7fa98720bae2caecf7d64f30910838b80b438ecf8956b8502c";

/// Sürücünün resmi MSI'ını üreticinin GitHub sayfasından indirip sessizce kurar.
pub fn install_driver() -> Result<(), String> {
    let msi = bin_dir().join("Windows.Packet.Filter.x64.msi");
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let bytes = rt.block_on(async {
        let r = reqwest::get(DRIVER_URL).await.map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?;
        r.bytes().await.map_err(|e| e.to_string())
    })?;
    use sha2::Digest;
    let hash: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if hash != DRIVER_SHA256 {
        return Err("İndirilen sürücü dosyası doğrulanamadı (SHA256 uyuşmuyor)".into());
    }
    std::fs::create_dir_all(bin_dir()).map_err(|e| e.to_string())?;
    std::fs::write(&msi, &bytes).map_err(|e| e.to_string())?;
    let status = Command::new("msiexec")
        .args(["/i", &msi.display().to_string(), "/qn", "/norestart"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&msi);
    // 3010 = kuruldu, yeniden başlatma öneriliyor
    match status.code() {
        Some(0) | Some(3010) => Ok(()),
        c => Err(format!("Sürücü kurulamadı (msiexec çıkış kodu {c:?})")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn proxifyre_config_apps() {
        let v: serde_json::Value = serde_json::from_str(&super::proxifyre_config(&[], false)).unwrap();
        assert_eq!(v["proxies"].as_array().unwrap().len(), 2);
        let v: serde_json::Value = serde_json::from_str(&super::proxifyre_config(&["robloxplayerbeta".into(), "a\"b".into()], false)).unwrap();
        let p = &v["proxies"][2];
        assert_eq!(p["appNames"], serde_json::json!(["robloxplayerbeta", "a\"b"]));
        assert_eq!(p["supportedProtocols"], serde_json::json!(["TCP", "UDP"]));
        assert_eq!(p["socks5ProxyEndpoint"], format!("127.0.0.1:{}", super::SOCKS_PORT));
        // Tünelde hiçbir kural UDP istemez.
        let v: serde_json::Value = serde_json::from_str(&super::proxifyre_config(&["oyun".into()], true)).unwrap();
        for p in v["proxies"].as_array().unwrap() {
            assert_eq!(p["supportedProtocols"], serde_json::json!(["TCP"]));
        }
    }
}
