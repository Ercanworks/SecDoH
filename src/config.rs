use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

pub const DISCORD_DOMAINS: &[&str] = &[
    "discord.com",
    "discord.gg",
    "discord.co",
    "discord.media",
    "discord.new",
    "discord.gift",
    "discordapp.com",
    "discordapp.net",
    "discordcdn.com",
    "discordstatus.com",
];

/// Kullanıcının kendi kurduğu DPI araçlarının süreç adları ("Kendi aracım" modu).
pub const DPI_PROCESSES: &[&str] = &["goodbyedpi.exe", "ciadpi.exe", "winws.exe"];

pub const DOH_PRESETS: &[(&str, &str)] = &[
    ("Cloudflare", "https://1.1.1.1/dns-query"),
    ("Google", "https://8.8.8.8/dns-query"),
    ("Quad9", "https://9.9.9.9/dns-query"),
];

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum DpiTool {
    /// DPI aracı yok, yalnızca DoH.
    None,
    /// Gömülü GoodbyeDPI.
    GoodbyeDpi,
    /// Gömülü ByeDPI + ProxiFyre.
    ByeDpi,
    /// Gömülü ByeDPI + Discord Drover DLL'i (sürücüsüz, yalnızca Discord).
    Drover,
    /// Discord DLL'i + exe içindeki WireGuard tüneli (Cloudflare WARP ya da kullanıcının profili).
    Warp,
    /// ProxiFyre (Discord, tarayıcılar, eklenen uygulamalar) + WireGuard tüneli. Tünel yalnızca TCP taşır.
    ProxifyreWarp,
    /// Kullanıcının kendi aracı: o açıkken DNS yönlendirilir.
    External,
}

impl DpiTool {
    /// Programları ProxiFyre sürücüsüyle yerel SOCKS vekiline yönlendirir.
    pub fn uses_proxifyre(self) -> bool {
        matches!(self, DpiTool::ByeDpi | DpiTool::ProxifyreWarp)
    }
    /// Discord'u Drover DLL'iyle yerel SOCKS vekiline yönlendirir.
    pub fn uses_dll(self) -> bool {
        matches!(self, DpiTool::Drover | DpiTool::Warp)
    }
    /// SOCKS vekili exe içindeki WireGuard tünelidir.
    pub fn uses_tunnel(self) -> bool {
        matches!(self, DpiTool::Warp | DpiTool::ProxifyreWarp)
    }
    /// SOCKS vekili gömülü ByeDPI'dır.
    pub fn uses_byedpi(self) -> bool {
        matches!(self, DpiTool::ByeDpi | DpiTool::Drover)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    pub dpi_tool: DpiTool,
    /// 1 (hafif) ... dpi::LEVELS (en güçlü)
    pub dpi_level: u8,
    pub watch_processes: Vec<String>,
    pub doh_url: String,
    /// Listede olmayan alan adlarının gönderileceği normal DNS sunucuları.
    pub plain_dns: Vec<String>,
    /// Bu alan adları ve alt alan adları DoH ile çözülür, DPI aracı da yalnızca bunlara uygulanır.
    pub domains: Vec<String>,
    /// true: listedekiler değil bütün DNS sorguları DoH ile çözülür (tüm cihaz).
    #[serde(default)]
    pub doh_all: bool,
    /// Discord dışında yönlendirilecek uygulamalar (exe adı, uzantısız). Yalnızca ProxiFyre yöntemleri.
    #[serde(default)]
    pub apps: Vec<String>,
    /// ProxiFyre yöntemlerinde GoodbyeDPI de (listedeki alan adlarına, bütün programlarda) çalışır.
    #[serde(default)]
    pub goodbye_too: bool,
}

impl Config {
    pub fn default_with(plain_dns: Vec<String>) -> Self {
        Config {
            dpi_tool: DpiTool::Drover,
            dpi_level: 3,
            watch_processes: DPI_PROCESSES.iter().map(|s| s.to_string()).collect(),
            doh_url: DOH_PRESETS[0].1.to_string(),
            plain_dns,
            domains: DISCORD_DOMAINS.iter().map(|s| s.to_string()).collect(),
            doh_all: false,
            apps: Vec::new(),
            goodbye_too: false,
        }
    }

    /// GoodbyeDPI, seçili ProxiFyre yönteminin yanında da çalışacak mı?
    pub fn goodbye_combo(&self) -> bool {
        self.goodbye_too && self.dpi_tool.uses_proxifyre()
    }
}

/// Portable: ayar, günlük ve durum dosyaları exe'nin yanında tutulur.
pub fn data_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn load() -> Result<Config, String> {
    let p = config_path();
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{} okunamadı: {e}", p.display()))?;
    toml::from_str(&text).map_err(|e| format!("{} hatalı: {e}", p.display()))
}

pub fn save(cfg: &Config) -> Result<(), String> {
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let text = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(config_path(), text).map_err(|e| e.to_string())
}

/// Konsola bir satır yazar. Çıktı yönlendirilmişse (pipe, betik) konsolun kod sayfasına
/// çevrilir; yoksa PowerShell UTF-8'i Türkçe kod sayfası (857) sanıp karakterleri bozar.
pub fn out(msg: &str, err: bool) {
    use std::io::IsTerminal;
    let line = format!("{msg}
");
    let terminal = if err { std::io::stderr().is_terminal() } else { std::io::stdout().is_terminal() };
    let cp = unsafe { windows::Win32::System::Console::GetConsoleOutputCP() };
    let bytes = if terminal || cp == 0 || cp == 65001 {
        line.into_bytes()
    } else {
        use windows::Win32::Globalization::{WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
        let wide: Vec<u16> = line.encode_utf16().collect();
        let n = unsafe { WideCharToMultiByte(cp, WC_NO_BEST_FIT_CHARS, &wide, None, None, None) };
        let mut buf = vec![0u8; n.max(0) as usize];
        unsafe { WideCharToMultiByte(cp, WC_NO_BEST_FIT_CHARS, &wide, Some(&mut buf), None, None) };
        buf
    };
    let _ = if err { std::io::stderr().write_all(&bytes) } else { std::io::stdout().write_all(&bytes) };
}

pub fn log(msg: &str) {
    out(msg, false);
    let _ = std::fs::create_dir_all(data_dir());
    let path = data_dir().join("secdoh.log");
    // BOM'suz UTF-8'i Windows PowerShell 5.1 ve eski araçlar ANSI sanıp Türkçe harfleri bozar.
    const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
    let mut head = [0u8; 3];
    let has_bom = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && head == BOM;
    if !has_bom {
        let old = std::fs::read(&path).unwrap_or_default();
        let _ = std::fs::write(&path, [&BOM[..], &old].concat());
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let _ = writeln!(f, "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}] {msg}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}
