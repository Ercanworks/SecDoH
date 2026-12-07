//! Kurulum ve ayar penceresi (egui).

use crate::config::{self, Config, DpiTool, DISCORD_DOMAINS, DOH_PRESETS};
use crate::{dpi, install, probe, sysdns, warp};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_service::service::ServiceState;

// Klasik Windows aracı görünümü: düz gri yüzeyler, Windows mavisi vurgu
const CANVAS: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
const SURFACE1: Color32 = Color32::from_rgb(0x19, 0x19, 0x19);
const SURFACE2: Color32 = Color32::from_rgb(0x2b, 0x2b, 0x2b);
const SURFACE3: Color32 = Color32::from_rgb(0x33, 0x33, 0x33);
const HAIRLINE: Color32 = Color32::from_rgb(0x45, 0x45, 0x45);
const HAIRLINE_STRONG: Color32 = Color32::from_rgb(0x5a, 0x5a, 0x5a);
const INK: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
const INK_MUTED: Color32 = Color32::from_rgb(0xd6, 0xd6, 0xd6);
const INK_SUBTLE: Color32 = Color32::from_rgb(0x8f, 0x8f, 0x8f);
const PRIMARY: Color32 = Color32::from_rgb(0x00, 0x78, 0xd4);
const PRIMARY_HOVER: Color32 = Color32::from_rgb(0x1a, 0x8a, 0xe0);
/// Mavi düğmelerin üzerindeki yazı
const ON_PRIMARY: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
const SUCCESS: Color32 = Color32::from_rgb(0x6c, 0xcb, 0x5f);

const HELP_DOH_ONLY: &str = "DPI yöntemi çalışmaz, yalnızca DNS şifrelenir. Sağlayıcın siteleri DNS ile engelliyorsa yeter, daha güçlü engellerde yetmez. Yetip yetmediğini Yöntemi test et ile dene.";
const HELP_PROGRAMS: &str = "Yalnızca Discord (DLL): Discord'un klasörüne bir DLL koyar, sürücü gerekmez. Kurduktan sonra Discord'u yeniden başlat.\nDiscord + uygulamalar (ProxiFyre): Discord'u, tarayıcıları ve Uygulamalar listesindeki programları yönlendirir. Windows Packet Filter sürücüsü gerekir, yoksa Kur sırasında indirilir.";
const HELP_TRANSPORT: &str = "ByeDPI: bağlantıyı parçalayarak engeli aşar. Yalnızca Siteler listesindeki adreslere uygulanır.\nWireGuard tüneli: trafiği şifreli bir tünelden geçirir, IP engelinde de çalışır. Profil yüklemezsen Kur sırasında ücretsiz Cloudflare WARP hesabı açılır (WARP kullanım koşulları geçerlidir). Sesli sohbet (UDP) tünele girmez.\nGoodbyeDPI: Siteler listesindeki adreslere bütün programlarda uygulanır. Bu yöntemde Programlar seçimi kullanılmaz.";
const HELP_PROFILE: &str = "ProtonVPN, Mullvad gibi bir servisten aldığın WireGuard .conf dosyası. Dosyayı pencereye sürükleyerek de yükleyebilirsin. WARP'a dön, yüklediğin profili silip WARP'a geçer.";
const HELP_SITES: &str = "Discord'un adresleri zaten ekli. Buraya eklediğin sitelere de DoH ve DPI yöntemi uygulanır. Birden fazla adresi virgülle ayırıp tek seferde ekleyebilirsin.";
const HELP_APPS: &str = "Yalnızca Programlar'da ProxiFyre seçiliyken çalışır. Exe adını yaz ya da Seç ile dosyayı göster.\nByeDPI yalnızca Siteler listesindeki adreslere uygulanır: programın bağlandığı alan adlarını Siteler'e de ekle. WireGuard tünelinde programın bütün TCP trafiği tünelden geçer, UDP geçmez.";
const HELP_ALL: &str = "Yalnızca listedekiler değil, bilgisayardaki bütün DNS sorguları DoH ile gönderilir. DoH sunucusuna ulaşılamazsa hiçbir site açılmaz. DPI yöntemini etkilemez.";
const HELP_AUTO: &str = "Ne seçeceğini bilmiyorsan bunu kullan. Yöntemleri en hafifinden başlayarak bu internet bağlantısında dener: önce yalnızca DoH, sonra Discord DLL + ByeDPI, sonra GoodbyeDPI. Çalışan ilk ayarı gösterir, onaylarsan kurar. Birkaç dakika sürebilir; bu sırada servis durur.";
const HELP_APP: &str = "Discord'un ve eklediğin sitelerin DNS sorgularını şifreli (DoH) gönderir, seçilen DPI yöntemiyle engeli aşar. Diğer sitelere dokunmaz.";

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SecDoH")
            .with_inner_size([900.0, 640.0])
            .with_min_inner_size([860.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native("SecDoH", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx))))).map_err(|e| e.to_string())
}

fn split_list(s: &str) -> Vec<String> {
    s.split([',', ' ', ';', '\n', '\r']).map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// Uygulama kutusundaki adlar: boşluk içerebilir ("Riot Client.exe", tam yol), bu yüzden yalnızca
/// virgül/noktalı virgül/satırla bölünür; klasör ve ".exe" atılır, küçük harfe çevrilir.
fn app_names(s: &str) -> Vec<String> {
    s.split([',', ';', '\n', '\r'])
        .map(|a| a.trim().trim_matches('"').rsplit(['\\', '/']).next().unwrap_or("").trim().to_ascii_lowercase())
        .map(|a| a.strip_suffix(".exe").map(str::to_string).unwrap_or(a))
        .filter(|a| !a.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_names_normalized() {
        assert_eq!(
            super::app_names("RobloxPlayerBeta.exe, C:\\Program Files\\Riot Games\\Riot Client.exe;\n \"Steam.EXE\" ,,"),
            ["robloxplayerbeta", "riot client", "steam"]
        );
    }
}

struct App {
    cfg: Config,
    doh_choice: usize,
    custom_doh: String,
    plain_text: String,
    /// Discord dışındaki siteler; her değişiklik hemen ayar dosyasına yazılır.
    sites: Vec<String>,
    new_site: String,
    /// ByeDPI + ProxiFyre'da Discord dışında yönlendirilecek uygulamalar (exe adı, uzantısız)
    apps: Vec<String>,
    new_app: String,
    /// Siteler/uygulamalar değişti ama kurulu servise henüz uygulanmadı
    sites_dirty: bool,
    busy: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    found: Arc<Mutex<Option<probe::Outcome>>>,
    /// Test ya da otomatik kurulum çalışıyor mu, durdurulması istendi mi
    probing: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    status: Option<ServiceState>,
    status_at: Instant,
    /// Üst sıradaki iki kartın ortak yüksekliği (bir önceki karedeki en uzun içerik)
    row_h: f32,
    /// Kayıtlı WireGuard profilinin adı (yoksa kurulumda WARP alınır)
    wg_name: Option<String>,
    /// "Yalnızca DoH" kapatılınca geri gelecek son DPI yöntemi
    last_sel: DpiTool,
    /// GoodbyeDPI'dan geri dönülünce Programlar seçimi (ProxiFyre mi) korunsun
    last_pf: bool,
    /// Otomatik kurulumun iş parçacığından gelen öneri ve ekranda onay bekleyen öneri
    proposal: Arc<Mutex<Option<Proposal>>>,
    pending: Option<Proposal>,
    /// Kuruluyken Otomatik kurulum'a basıldı: kurulu yöntem, soru penceresi için
    ask_installed: Option<DpiTool>,
}

/// Otomatik kurulumun bulduğu, onay bekleyen ayar.
struct Proposal {
    tool: DpiTool,
    level: u8,
    /// false: hiçbir yöntem çalışmadı, tünel denenmeden öneriliyor
    tested: bool,
    /// "Başka yöntem dene"de atlanacaklar: önerilen ve ondan önce denenip çalışmayanlar
    skip: Vec<DpiTool>,
    /// Denenecek başka yöntem kaldı mı
    more: bool,
}

/// Onay penceresinde basılan düğme
enum Pick {
    Install,
    Other,
    Cancel,
}

/// Bir yöntemin arayüzdeki iki seçimle karşılığı: (Programlar, Engel aşma).
fn describe(t: DpiTool) -> (&'static str, &'static str) {
    let prog = if t == DpiTool::GoodbyeDpi { "Bütün programlar (sistem geneli)" } else if t.uses_proxifyre() { "Discord + uygulamalar (ProxiFyre)" } else { "Yalnızca Discord (DLL)" };
    let how = if t == DpiTool::GoodbyeDpi { "GoodbyeDPI" } else if t.uses_tunnel() { "WireGuard tüneli" } else { "ByeDPI" };
    (prog, how)
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        let mut cfg = config::load().unwrap_or_else(|_| {
            // Boş = otomatik: ağın kendi DNS'i kullanılır, ağ değişince de çalışır.
            Config::default_with(Vec::new())
        });
        // "Kendi aracım" arayüzden kalktı: eski ayarda seçiliyse önerilen yöntem gösterilir.
        if cfg.dpi_tool == DpiTool::External {
            cfg.dpi_tool = DpiTool::Drover;
        }
        let doh_choice = DOH_PRESETS.iter().position(|(_, u)| *u == cfg.doh_url).unwrap_or(DOH_PRESETS.len());
        App {
            doh_choice,
            custom_doh: if doh_choice == DOH_PRESETS.len() { cfg.doh_url.clone() } else { String::new() },
            plain_text: cfg.plain_dns.join(", "),
            sites: cfg.domains.iter().filter(|d| !DISCORD_DOMAINS.contains(&d.as_str())).cloned().collect(),
            new_site: String::new(),
            apps: cfg.apps.clone(),
            new_app: String::new(),
            sites_dirty: false,
            cfg,
            busy: Arc::default(),
            log: Arc::default(),
            found: Arc::default(),
            probing: Arc::default(),
            cancel: Arc::default(),
            status: install::status(),
            status_at: Instant::now(),
            row_h: 0.0,
            wg_name: warp::load().map(|p| p.name),
            last_sel: DpiTool::Drover,
            last_pf: false,
            proposal: Arc::default(),
            pending: None,
            ask_installed: None,
        }
        .with_last_sel()
    }

    fn with_last_sel(mut self) -> Self {
        if self.cfg.dpi_tool != DpiTool::None {
            self.last_sel = self.cfg.dpi_tool;
        }
        self.last_pf = self.cfg.dpi_tool.uses_proxifyre();
        self
    }

    /// Penceredeki alanlardan ayar dosyasını oluşturur.
    fn build_config(&self) -> Config {
        let mut c = self.cfg.clone();
        c.doh_url = if self.doh_choice < DOH_PRESETS.len() { DOH_PRESETS[self.doh_choice].1.into() } else { self.custom_doh.trim().into() };
        c.plain_dns = split_list(&self.plain_text);
        c.domains = DISCORD_DOMAINS.iter().map(|s| s.to_string()).chain(self.sites.iter().cloned()).collect();
        c.apps = self.apps.clone();
        c
    }

    /// Kutudaki adresleri (virgül/satır ile ayrılmış olabilir) listeye ekler.
    fn add_sites(&mut self) {
        for d in split_list(&self.new_site) {
            let d = d.trim_start_matches("https://").trim_start_matches("http://");
            let d = d.split('/').next().unwrap_or("").trim_matches('.').to_ascii_lowercase();
            if !d.is_empty() && !DISCORD_DOMAINS.contains(&d.as_str()) && !self.sites.contains(&d) {
                self.sites.push(d);
            }
        }
        self.new_site.clear();
        self.save_sites();
    }

    /// Kutudaki uygulama adlarını listeye ekler. Tam yol ya da "Oyun.exe" yazılabilir; ProxiFyre
    /// için yalnızca küçük harfli, uzantısız exe adı saklanır.
    fn add_apps(&mut self) {
        for a in app_names(&self.new_app) {
            if a != "discord" && !self.apps.contains(&a) {
                self.apps.push(a);
            }
        }
        self.new_app.clear();
        self.save_sites();
    }

    /// WireGuard .conf dosyasını okuyup profil olarak kaydeder.
    fn import_profile(&mut self, path: &std::path::Path) {
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "WireGuard".into());
        let r = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| warp::parse_conf(&name, &t)).and_then(|p| warp::save(&p));
        let msg = match r {
            Ok(()) => {
                self.wg_name = Some(name.clone());
                if !self.cfg.dpi_tool.uses_tunnel() {
                    let t = if self.cfg.dpi_tool.uses_proxifyre() { DpiTool::ProxifyreWarp } else { DpiTool::Warp };
                    self.cfg.dpi_tool = t;
                    self.last_sel = t;
                }
                format!("Profil yüklendi: {name}. Uygulamak için Kur / Güncelle'ye bas.")
            }
            Err(e) => format!("Profil yüklenemedi: {e}"),
        };
        self.log.lock().unwrap().push(msg);
    }

    /// Yalnızca site ve uygulama listelerini ayar dosyasına yazar (diğer ayarlar dosyadaki gibi kalır).
    fn save_sites(&mut self) {
        let mut c = config::load().unwrap_or_else(|_| self.build_config());
        let b = self.build_config();
        c.domains = b.domains;
        c.apps = b.apps;
        if let Err(e) = config::save(&c) {
            self.log.lock().unwrap().push(format!("Siteler kaydedilemedi: {e}"));
        }
        self.sites_dirty = self.status.is_some();
    }

    /// İşi arka planda çalıştırır; ilerleme ve sonuç günlük alanına yazılır.
    fn install_job(&mut self, ctx: &egui::Context) {
        self.sites_dirty = false;
        let cfg = self.build_config();
        self.job(ctx, move |log| install::install(&cfg, log).map(|_| "Tamam. Discord'u yeniden başlat.".into()));
    }

    /// En hafiften ağıra yöntemleri dener (skip'tekiler hariç); ilk çalışanı onaya sunar.
    fn auto_job(&self, ctx: &egui::Context, skip: Vec<DpiTool>) {
        let cfg = self.build_config();
        // Uygulama eklenmişse onlar da yönlendirilsin diye ProxiFyre seçilir.
        let pf = !cfg.apps.is_empty();
        let tunnel = if pf { DpiTool::ProxifyreWarp } else { DpiTool::Warp };
        let mut tools = vec![DpiTool::None, if pf { DpiTool::ByeDpi } else { DpiTool::Drover }, DpiTool::GoodbyeDpi];
        // Tünel yalnızca kayıtlı profil varsa denenir: test sırasında habersiz WARP hesabı açılmasın.
        if warp::load().is_some() {
            tools.push(tunnel);
        }
        tools.retain(|t| !skip.contains(t));
        let (proposal, probing, cancel) = (self.proposal.clone(), self.probing.clone(), self.cancel.clone());
        let installed = self.status.is_some();
        probing.store(true, Ordering::SeqCst);
        cancel.store(false, Ordering::SeqCst);
        self.job(ctx, move |log| {
            let r = (|| {
                log("Otomatik kurulum: servis durduruluyor, yöntemler en hafifinden başlayarak deneniyor...".into());
                install::stop()?;
                probe::run(&cfg, &tools, true, &cancel, log)
            })();
            probing.store(false, Ordering::SeqCst);
            let list = r?;
            if cancel.load(Ordering::SeqCst) {
                return Ok(if installed { "Durduruldu, ayarlar değiştirilmedi. Servis test için durduruldu; eski ayarla açmak için Kur / Güncelle'ye bas." } else { "Durduruldu, ayarlar değiştirilmedi." }.into());
            }
            let mut skip = skip;
            let p = match list.first() {
                Some(o) => {
                    let i = tools.iter().position(|t| *t == o.tool).unwrap_or(0);
                    skip.extend_from_slice(&tools[..=i]);
                    // Sonrasında denenmemiş yöntem ya da denenmeden önerilebilecek tünel kaldıysa
                    let more = i + 1 < tools.len() || !skip.contains(&tunnel);
                    Proposal { tool: o.tool, level: o.level, tested: true, skip, more }
                }
                // Tünel denenmediyse (profil yok) denenmeden önerilir; denenip çalışmadıysa önerilmez.
                None if !skip.contains(&tunnel) && !tools.contains(&tunnel) => Proposal { tool: tunnel, level: cfg.dpi_level, tested: false, skip, more: false },
                None => {
                    return Ok(if installed { "Çalışan yöntem bulunamadı, ayarlar değiştirilmedi. Servis test için durduruldu; eski ayarla açmak için Kur / Güncelle'ye bas." } else { "Çalışan yöntem bulunamadı, ayarlar değiştirilmedi." }.into());
                }
            };
            let msg = if p.tested { format!("Çalışan ayar bulundu: {}. Onayını bekliyor.", probe::tool_name(p.tool)) } else { "Denenen yöntemlerin hiçbiri çalışmadı. Onayını bekliyor.".into() };
            *proposal.lock().unwrap() = Some(p);
            Ok(msg)
        });
    }

    /// Onay penceresi. Kur'a basılırsa ayarı uygular ve kurar.
    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        if self.pending.is_none() {
            self.pending = self.proposal.lock().unwrap().take();
        }
        let Some(p) = &self.pending else { return };
        let (tool, level, tested, more, first) = (p.tool, p.level, p.tested, p.more, p.skip.is_empty());
        let (prog, how) = describe(tool);
        let mut choice = None;
        let r = egui::Modal::new(egui::Id::unique("auto_confirm")).frame(egui::Frame::new().fill(SURFACE2).stroke(Stroke::new(1.0, HAIRLINE_STRONG)).inner_margin(20)).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Otomatik kurulum").color(INK).size(16.0));
            ui.add_space(6.0);
            if tested {
                ui.label(RichText::new(if tool == DpiTool::None { "Bu bağlantıda DPI yöntemi gerekmiyor, yalnızca DoH yetiyor:" } else { "Bu bağlantıda çalışan en hafif ayar:" }).color(INK_MUTED));
            } else {
                ui.label(RichText::new(if first { "DoH, ByeDPI ve GoodbyeDPI bu bağlantıda Discord'u açamadı. Sağlayıcın büyük ihtimalle IP engeli uyguluyor. Önerilen ayar:" } else { "Kalan yöntemler bu bağlantıda Discord'u açamadı. Geriye tünel kalıyor:" }).color(INK_MUTED));
            }
            ui.add_space(6.0);
            egui::Grid::new("auto_grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                if tool == DpiTool::None {
                    ui.label("DPI yöntemi");
                    ui.label(RichText::new("Yok (yalnızca DoH)").color(INK).strong());
                    ui.end_row();
                } else {
                    ui.label("Programlar");
                    ui.label(RichText::new(prog).color(INK).strong());
                    ui.end_row();
                    ui.label("Engel aşma");
                    ui.label(RichText::new(how).color(INK).strong());
                    ui.end_row();
                    if tool.uses_byedpi() || tool == DpiTool::GoodbyeDpi {
                        ui.label("Güç");
                        ui.label(RichText::new(format!("{level} ({})", dpi::level_name(level))).color(INK).strong());
                        ui.end_row();
                    }
                }
            });
            ui.add_space(6.0);
            let mut notes: Vec<&str> = Vec::new();
            if !tested {
                notes.push("Bu ayar test edilmedi.");
            }
            if tool.uses_tunnel() && self.wg_name.is_none() {
                notes.push("Kur sırasında ücretsiz Cloudflare WARP hesabı açılır (WARP kullanım koşulları geçerlidir).");
            }
            if tool.uses_proxifyre() && !dpi::driver_installed() {
                notes.push("Windows Packet Filter sürücüsü indirilip kurulur.");
            }
            if tool.uses_dll() {
                notes.push("Kurduktan sonra Discord'u yeniden başlat.");
            }
            if tool == DpiTool::GoodbyeDpi {
                notes.push("GoodbyeDPI listedeki sitelere bütün programlarda uygulanır.");
            }
            for n in notes {
                hint(ui, n);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Kur", true) {
                    choice = Some(Pick::Install);
                }
                if more && ui.button("Başka yöntem dene").on_hover_text("Bu ayarı atlayıp sıradaki yöntemleri dener.").clicked() {
                    choice = Some(Pick::Other);
                }
                if ui.button("Vazgeç").clicked() {
                    choice = Some(Pick::Cancel);
                }
            });
        });
        if choice.is_none() && r.should_close() {
            choice = Some(Pick::Cancel);
        }
        match choice {
            Some(Pick::Other) => {
                let skip = self.pending.take().map(|p| p.skip).unwrap_or_default();
                self.auto_job(ctx, skip);
            }
            Some(Pick::Install) => {
                self.pending = None;
                self.cfg.dpi_tool = tool;
                self.cfg.dpi_level = level;
                if tool != DpiTool::None {
                    self.last_sel = tool;
                }
                if tool != DpiTool::GoodbyeDpi {
                    self.last_pf = tool.uses_proxifyre();
                }
                self.install_job(ctx);
            }
            Some(Pick::Cancel) => {
                self.pending = None;
                let msg = if self.status.is_some() { "Vazgeçildi, ayarlar değiştirilmedi. Servis test için durduruldu; eski ayarla açmak için Kur / Güncelle'ye bas." } else { "Vazgeçildi, ayarlar değiştirilmedi." };
                self.log.lock().unwrap().push(msg.into());
            }
            None => {}
        }
    }

    /// Zaten kuruluyken Otomatik kurulum'a basıldı: kurulu yöntemi atlayıp başkasını mı arasın?
    fn installed_dialog(&mut self, ctx: &egui::Context) {
        let Some(cur) = self.ask_installed else { return };
        let (prog, how) = describe(cur);
        let mut choice = None;
        let r = egui::Modal::new(egui::Id::unique("auto_installed")).frame(egui::Frame::new().fill(SURFACE2).stroke(Stroke::new(1.0, HAIRLINE_STRONG)).inner_margin(20)).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Otomatik kurulum").color(INK).size(16.0));
            ui.add_space(6.0);
            ui.label(RichText::new("SecDoH zaten kurulu. Kurulu ayar:").color(INK_MUTED));
            ui.label(RichText::new(if cur == DpiTool::None { "Yalnızca DoH".to_string() } else { format!("{prog}, {how}") }).color(INK).strong());
            ui.add_space(6.0);
            ui.label(RichText::new("Bu ayarla Discord açılmıyorsa Başka yöntem bul'a bas: kurulu yöntemi atlayıp diğerlerini dener.").color(INK_MUTED));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Başka yöntem bul", true) {
                    choice = Some(vec![cur]);
                }
                if ui.button("Hepsini dene").on_hover_text("Kurulu yöntem dahil hepsini en hafifinden başlayarak dener.").clicked() {
                    choice = Some(Vec::new());
                }
                if ui.button("Vazgeç").clicked() {
                    self.ask_installed = None;
                }
            });
        });
        if r.should_close() {
            self.ask_installed = None;
        }
        if let Some(skip) = choice {
            self.ask_installed = None;
            self.auto_job(ctx, skip);
        }
    }

    fn job(&self, ctx: &egui::Context, f: impl FnOnce(&dyn Fn(String)) -> Result<String, String> + Send + 'static) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (busy, log, ctx) = (self.busy.clone(), self.log.clone(), ctx.clone());
        log.lock().unwrap().clear();
        std::thread::spawn(move || {
            let push = |m: String| {
                log.lock().unwrap().push(m);
                ctx.request_repaint();
            };
            match f(&push) {
                Ok(m) => push(m),
                Err(e) => push(format!("Hata: {e}")),
            }
            busy.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }
}

fn style(ctx: &egui::Context) {
    // Segoe UI: Türkçe karakterler ve Windows'a uygun görünüm için.
    if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        ctx.add_font(egui::epaint::text::FontInsert {
            name: "segoe".into(),
            data: egui::FontData::from_owned(data),
            families: vec![egui::epaint::text::InsertFontFamily {
                family: egui::FontFamily::Proportional,
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        });
    }
    let mut v = egui::Visuals::dark();
    v.panel_fill = CANVAS;
    v.window_fill = SURFACE2;
    // Metin kutuları ve listeler zeminden biraz koyu (Windows'taki gibi)
    v.extreme_bg_color = SURFACE1;
    v.faint_bg_color = SURFACE2;
    v.override_text_color = Some(INK_MUTED);
    v.selection.bg_fill = PRIMARY;
    v.selection.stroke = Stroke::new(1.0, INK);
    v.hyperlink_color = PRIMARY_HOVER;
    let r = CornerRadius::same(2);
    let hover = Color32::from_rgb(0x3d, 0x3d, 0x3d);
    for (w, fill, stroke) in [
        (&mut v.widgets.noninteractive, SURFACE2, HAIRLINE),
        (&mut v.widgets.inactive, SURFACE3, HAIRLINE_STRONG),
        (&mut v.widgets.hovered, hover, Color32::from_rgb(0x78, 0x78, 0x78)),
        (&mut v.widgets.active, SURFACE2, PRIMARY),
        (&mut v.widgets.open, SURFACE2, PRIMARY),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.corner_radius = r;
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_MUTED);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, INK_MUTED);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.active.fg_stroke = Stroke::new(1.0, INK);
    // Windows açık temadayken egui açık temaya geçip koyu renklerle karışmasın: hep koyu.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.global_style_mut(|s| {
        use egui::{FontId, TextStyle};
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.slider_width = 260.0;
    });
}

/// Klasik Windows grup kutusu: kare çerçeve, başlık üst çizginin üzerinde.
fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(8.0);
    let r = egui::Frame::new()
        .stroke(Stroke::new(1.0, HAIRLINE))
        .inner_margin(egui::Margin { left: 12, right: 12, top: 14, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    let g = ui.painter().layout_no_wrap(title.to_string(), egui::FontId::proportional(14.0), INK);
    let pos = r.response.rect.left_top() + egui::vec2(10.0, -g.size().y / 2.0);
    ui.painter().rect_filled(egui::Rect::from_min_size(pos - egui::vec2(4.0, 0.0), g.size() + egui::vec2(8.0, 0.0)), 0.0, CANVAS);
    ui.painter().galley(pos, g, INK);
    ui.add_space(4.0);
}

/// Etiketin üzerine gelince açıklama; imleç yardım okuna döner ki açıklama olduğu anlaşılsın.
fn tip(r: egui::Response, text: &str) -> egui::Response {
    r.on_hover_cursor(egui::CursorIcon::Help).on_hover_text(text)
}

/// Silinebilir öğe listesi ve ekleme kutusu. `picker`: yanına "Seç…" düğmesi koyar.
/// Dönüş: (silinecek sıra, eklenmek istendi mi, Seç'e basıldı mı).
fn list_editor(ui: &mut egui::Ui, id: &str, items: &[String], new: &mut String, placeholder: &str, max_h: f32, picker: bool) -> (Option<usize>, bool, bool) {
    let mut remove = None;
    // Öğeler satır satır değil, yan yana sarılan küçük etiketler: aynı yükseklikte çok daha fazlası sığar.
    egui::ScrollArea::vertical().id_salt(id).max_height(max_h).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for (i, d) in items.iter().enumerate() {
                egui::Frame::new().fill(SURFACE3).stroke(Stroke::new(1.0, HAIRLINE)).corner_radius(CornerRadius::same(2)).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(d).color(INK));
                    if ui.add(egui::Button::new(RichText::new("×").color(INK_SUBTLE)).frame(false).small()).on_hover_text("Sil").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
    });
    let (mut add, mut pick) = (false, false);
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(new).desired_width(if picker { 200.0 } else { 260.0 }).hint_text(placeholder));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let has = !new.trim().is_empty();
        if (ui.add_enabled(has, egui::Button::new("Ekle")).clicked() || enter) && has {
            add = true;
            r.request_focus();
        }
        if picker && ui.button("Seç…").clicked() {
            pick = true;
        }
    });
    (remove, add, pick)
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(INK_SUBTLE).small());
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(ON_PRIMARY).strong()).fill(PRIMARY).stroke(Stroke::NONE)
}

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, primary(text)).clicked()
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let busy = self.busy.load(Ordering::SeqCst);
        if self.status_at.elapsed() > Duration::from_secs(2) {
            self.status = install::status();
            self.wg_name = warp::load().map(|p| p.name);
            self.status_at = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for f in dropped.iter().filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("conf"))) {
            if !busy {
                self.import_profile(f);
            }
        }
        if let Some(o) = self.found.lock().unwrap().take() {
            self.cfg.dpi_tool = o.tool;
            self.cfg.dpi_level = o.level;
            if o.tool != DpiTool::None {
                self.last_sel = o.tool;
            }
        }

        self.confirm_dialog(&ctx);
        self.installed_dialog(&ctx);

        // Ana butonlar her zaman görünsün diye alta sabit.
        egui::Panel::bottom("actions")
            .frame(egui::Frame::new().fill(CANVAS).inner_margin(egui::Margin { left: 16, right: 16, top: 10, bottom: 14 }).stroke(egui::Stroke::new(1.0, HAIRLINE)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Kur / Güncelle")).on_hover_text("Bu penceredeki ayarlarla kurar ya da kurulu servisi günceller.").clicked() {
                        self.install_job(&ctx);
                    }
                    let leftovers = self.status.is_some() || dpi::bin_dir().exists() || !sysdns::load_state().adapters.is_empty();
                    if ui.add_enabled(!busy && leftovers, egui::Button::new("Kaldır")).clicked() {
                        self.job(&ctx, |_| install::uninstall());
                    }
                });
                hint(ui, "Servis bu klasördeki exe'yi kullanır. Kurduktan sonra klasörü taşıma ya da silme.");
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS).inner_margin(16)).show(ui, |ui| {
            ui.horizontal(|ui| {
                tip(ui.heading(RichText::new("SecDoH").color(INK)), HELP_APP);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if busy && self.probing.load(Ordering::SeqCst) {
                        if ui.add_enabled(!self.cancel.load(Ordering::SeqCst), egui::Button::new("Durdur").min_size(egui::vec2(0.0, 32.0))).clicked() {
                            self.cancel.store(true, Ordering::SeqCst);
                        }
                    } else if ui.add_enabled(!busy, primary("Otomatik kurulum").min_size(egui::vec2(150.0, 32.0))).on_hover_text(HELP_AUTO).clicked() {
                        if self.status.is_some() {
                            self.ask_installed = Some(config::load().map(|c| c.dpi_tool).unwrap_or(self.cfg.dpi_tool));
                        } else {
                            self.auto_job(&ctx, Vec::new());
                        }
                    }
                    ui.add_space(12.0);
                    let (text, color) = match self.status {
                        Some(ServiceState::Running) => ("● Çalışıyor", SUCCESS),
                        Some(_) => ("● Kurulu, durdu", INK_SUBTLE),
                        None => ("● Kurulu değil", INK_SUBTLE),
                    };
                    ui.label(RichText::new(text).color(color));
                });
            });
            ui.add_space(4.0);

            // 2x2 ızgara: üst sıra kartları eşit yükseklikte, alt sıra kartları pencerenin altına kadar uzanır.
            let row_h = self.row_h;
            let (mut nat_l, mut nat_r) = (0.0f32, 0.0f32);
            ui.columns(2, |cols| {
                {
                    let ui = &mut cols[0];
                    card(ui, "DPI yöntemi", |ui| {
                        // "Yalnızca DoH" açıkken aşağıdaki seçimler griye döner ama yerinde kalır.
                        let mut only = self.cfg.dpi_tool == DpiTool::None;
                        if ui.checkbox(&mut only, "Yalnızca DoH kullan (DPI yöntemi çalışmaz)").on_hover_text(HELP_DOH_ONLY).changed() {
                            self.cfg.dpi_tool = if only { DpiTool::None } else { self.last_sel };
                        }
                        let on = self.cfg.dpi_tool != DpiTool::None;
                        // Yalnızca DoH açıkken seçimler son DPI yöntemini gösterir.
                        let shown = if on { self.cfg.dpi_tool } else { self.last_sel };
                        ui.add_enabled_ui(on, |ui| {
                            const DLL: &str = "Yalnızca Discord: DLL (önerilen)";
                            const PF: &str = "Discord + uygulamalar: ProxiFyre";
                            const ALL: &str = "Bütün programlar (sistem geneli)";
                            const BYE: &str = "ByeDPI (önerilen)";
                            const TUN: &str = "WireGuard tüneli (WARP / profil)";
                            const GDPI: &str = "GoodbyeDPI (sistem geneli)";
                            let gdpi = shown == DpiTool::GoodbyeDpi;
                            let mut pf = if gdpi { self.last_pf } else { shown.uses_proxifyre() };
                            // 0: ByeDPI, 1: WireGuard tüneli, 2: GoodbyeDPI
                            let mut how = if gdpi { 2 } else if shown.uses_tunnel() { 1 } else { 0 };
                            egui::Grid::new("sel").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                                tip(ui.label("Programlar"), HELP_PROGRAMS);
                                // GoodbyeDPI programa göre ayıramaz: seçim kilitlenir.
                                ui.add_enabled_ui(!gdpi, |ui| {
                                    egui::ComboBox::from_id_salt("prog").selected_text(if gdpi { ALL } else if pf { PF } else { DLL }).width(220.0).show_ui(ui, |ui| {
                                        ui.selectable_value(&mut pf, false, DLL);
                                        ui.selectable_value(&mut pf, true, PF);
                                    });
                                });
                                ui.end_row();
                                tip(ui.label("Engel aşma"), HELP_TRANSPORT);
                                egui::ComboBox::from_id_salt("tun").selected_text([BYE, TUN, GDPI][how]).width(220.0).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut how, 0, BYE);
                                    ui.selectable_value(&mut how, 1, TUN);
                                    ui.selectable_value(&mut how, 2, GDPI);
                                });
                                ui.end_row();
                            });
                            if on {
                                let nt = match (how, pf) {
                                    (2, _) => DpiTool::GoodbyeDpi,
                                    (1, false) => DpiTool::Warp,
                                    (1, true) => DpiTool::ProxifyreWarp,
                                    (_, false) => DpiTool::Drover,
                                    (_, true) => DpiTool::ByeDpi,
                                };
                                self.cfg.dpi_tool = nt;
                                self.last_sel = nt;
                                if nt != DpiTool::GoodbyeDpi {
                                    self.last_pf = pf;
                                }
                            }

                            // Güç: ByeDPI'ya ve GoodbyeDPI'ya uygulanır.
                            if shown.uses_byedpi() || shown == DpiTool::GoodbyeDpi {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().slider_width = 180.0;
                                    ui.add(egui::Slider::new(&mut self.cfg.dpi_level, 1..=dpi::LEVELS).text("Güç"));
                                    // Teknik ayrıntı yer kaplamasın: araç parametreleri üzerine gelince görünür.
                                    ui.label(RichText::new(dpi::level_name(self.cfg.dpi_level)).color(INK))
                                        .on_hover_text(RichText::new(dpi::level_args(shown, self.cfg.dpi_level)).monospace());
                                });
                            }
                        });

                        let t = self.cfg.dpi_tool;
                        if t.uses_tunnel() {
                            let text = match self.wg_name.as_deref() {
                                Some(warp::WARP_NAME) => "Profil: Cloudflare WARP (hesapsız)".to_string(),
                                Some(n) => format!("Profil: {n} (WireGuard)"),
                                None => "Profil yok: Kur'da WARP alınır".to_string(),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(text).color(INK));
                                if ui.add_enabled(!busy, egui::Button::new("Profil yükle")).on_hover_text(HELP_PROFILE).clicked()
                                    && let Some(f) = rfd::FileDialog::new().add_filter("WireGuard", &["conf"]).pick_file()
                                {
                                    self.import_profile(&f);
                                }
                                if self.wg_name.as_deref().is_some_and(|n| n != warp::WARP_NAME)
                                    && ui.add_enabled(!busy, egui::Button::new("WARP'a dön")).clicked()
                                {
                                    let _ = std::fs::remove_file(warp::profile_path());
                                    self.wg_name = None;
                                    self.log.lock().unwrap().push("Profil silindi. Kur / Güncelle'ye basınca ücretsiz WARP kaydı alınır.".into());
                                }
                            });
                        }

                        ui.add_space(4.0);
                        let test_tip = if t == DpiTool::None {
                            "Yalnızca DoH ile Discord'a ulaşılıp ulaşılamadığını dener."
                        } else if t.uses_tunnel() {
                            "Tünelden Discord'a ulaşılıp ulaşılamadığını dener."
                        } else {
                            "Seçili yöntemi her güç seviyesinde dener (1-2 dk) ve çalışan en hafif seviyeyi seçer."
                        };
                        ui.horizontal(|ui| {
                            let probing = busy && self.probing.load(Ordering::SeqCst);
                            if probing {
                                if ui.add_enabled(!self.cancel.load(Ordering::SeqCst), egui::Button::new("Durdur")).clicked() {
                                    self.cancel.store(true, Ordering::SeqCst);
                                }
                            } else if ui.add_enabled(!busy, egui::Button::new("Yöntemi test et")).on_hover_text(test_tip).clicked() {
                                let cfg = self.build_config();
                                let tool = cfg.dpi_tool;
                                let (found, probing, cancel) = (self.found.clone(), self.probing.clone(), self.cancel.clone());
                                probing.store(true, Ordering::SeqCst);
                                cancel.store(false, Ordering::SeqCst);
                                self.job(&ctx, move |log| {
                                    let r = (|| {
                                        log(format!("Servis durduruluyor, {} deneniyor...", probe::tool_name(tool)));
                                        install::stop()?;
                                        probe::run(&cfg, &[tool], false, &cancel, log)
                                    })();
                                    probing.store(false, Ordering::SeqCst);
                                    let list = r?;
                                    let stopped = cancel.load(Ordering::SeqCst);
                                    match list.first() {
                                        None if stopped => Ok("Çalışan bir güç seviyesi bulunamadan durduruldu.".into()),
                                        None => Err("Bu yöntem hiçbir güç seviyesinde bütün adresleri açamadı. Başka bir yöntem seç; hiçbiri olmuyorsa sağlayıcın IP engeli uyguluyor olabilir.".into()),
                                        Some(o) => {
                                            let msg = if tool == DpiTool::None {
                                                "Çalıştı: yalnızca DoH yeterli.".to_string()
                                            } else if tool.uses_tunnel() {
                                                "Çalıştı: Discord tünel üzerinden açılıyor. Kur'a bas.".to_string()
                                            } else {
                                                format!("Çalışanlar: {}. En hafifi (güç {}) seçildi, Kur'a bas.", probe::summary(&list), o.level)
                                            };
                                            *found.lock().unwrap() = Some(probe::Outcome { tool: o.tool, level: o.level });
                                            Ok(msg)
                                        }
                                    }
                                });
                            }
                        });
                        nat_l = ui.min_rect().height();
                        ui.expand_to_include_y(ui.min_rect().top() + row_h);
                    });

                    card(ui, "DNS ayarları", |ui| {
                        // Etiket solda, alan sağda: dikeyde yer kazandırır.
                        egui::Grid::new("dns").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                            tip(ui.label("DoH"), "DNS sorgularının şifreli gönderileceği sunucu.");
                            let names: Vec<String> = DOH_PRESETS.iter().map(|(n, u)| format!("{n}  {u}")).chain(["Özel adres".into()]).collect();
                            egui::ComboBox::from_id_salt("doh").selected_text(names[self.doh_choice].clone()).width(230.0).show_ui(ui, |ui| {
                                for (i, n) in names.iter().enumerate() {
                                    ui.selectable_value(&mut self.doh_choice, i, n);
                                }
                            });
                            ui.end_row();
                            if self.doh_choice == DOH_PRESETS.len() {
                                ui.label("");
                                ui.add(egui::TextEdit::singleline(&mut self.custom_doh).desired_width(230.0).hint_text("https://.../dns-query"));
                                ui.end_row();
                            }
                            ui.label("");
                            ui.checkbox(&mut self.cfg.doh_all, "Tüm cihaz: bütün siteleri DoH ile çöz").on_hover_text(HELP_ALL);
                            ui.end_row();
                            let plain_tip = if self.cfg.doh_all {
                                "Yalnızca DoH sunucusunun adresini bulmak için kullanılır. Boşsa ağın DNS'i kullanılır."
                            } else {
                                "Listede olmayan sitelerin DNS'i. Boşsa ağın DNS'i kullanılır."
                            };
                            tip(ui.label("Normal DNS"), plain_tip);
                            ui.add(egui::TextEdit::singleline(&mut self.plain_text).desired_width(230.0).hint_text("Otomatik (ağın kendi DNS'i)"));
                            ui.end_row();
                        });
                        ui.expand_to_include_y(ui.max_rect().bottom());
                    });
                }

                let ui = &mut cols[1];
                card(ui, "Ek siteler ve uygulamalar", |ui| {
                    ui.horizontal(|ui| {
                        tip(ui.label(RichText::new("Siteler").color(INK)), HELP_SITES);
                    });
                    let (remove, add, _) = list_editor(ui, "sites", &self.sites, &mut self.new_site, "ornek.com", 58.0, false);
                    if let Some(i) = remove {
                        self.sites.remove(i);
                        self.save_sites();
                    }
                    if add {
                        self.add_sites();
                    }
                    ui.add_space(6.0);
                    // Uygulamalar hep görünür; ProxiFyre seçili değilse tıklanamaz.
                    let pf = self.cfg.dpi_tool.uses_proxifyre();
                    ui.horizontal(|ui| {
                        tip(ui.label(RichText::new("Uygulamalar").color(if pf { INK } else { INK_SUBTLE })), HELP_APPS);
                        if !pf {
                            hint(ui, "yalnızca ProxiFyre ile");
                        }
                    });
                    let r = ui.add_enabled_ui(pf, |ui| list_editor(ui, "apps", &self.apps, &mut self.new_app, "Oyun.exe", 58.0, true));
                    let (remove, add, pick) = r.inner;
                    if let Some(i) = remove {
                        self.apps.remove(i);
                        self.save_sites();
                    }
                    if add {
                        self.add_apps();
                    }
                    if pick && let Some(files) = rfd::FileDialog::new().add_filter("Program", &["exe"]).pick_files() {
                        self.new_app = files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(";");
                        self.add_apps();
                    }
                    if self.sites_dirty {
                        hint(ui, "Kaydedildi. Çalışan servise uygulamak için Kur / Güncelle'ye bas.");
                    }
                    nat_r = ui.min_rect().height();
                    ui.expand_to_include_y(ui.min_rect().top() + row_h);
                });

                // Durum sağ sütunun kalanını doldurur, her zaman görünür.
                let lines = self.log.lock().unwrap().clone();
                card(ui, "Durum", |ui| {
                    egui::ScrollArea::vertical().id_salt("log").max_height(ui.available_height()).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                        if lines.is_empty() && !busy {
                            hint(ui, "Test ve kurulum adımları burada görünür.");
                        }
                        for l in &lines {
                            ui.label(RichText::new(l).monospace());
                        }
                        if busy {
                            ui.spinner();
                        }
                    });
                });
            });
            let h = nat_l.max(nat_r);
            if (h - self.row_h).abs() > 0.5 {
                self.row_h = h;
                ctx.request_repaint();
            }
        });
    }
}
