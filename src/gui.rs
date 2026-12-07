//! Kurulum ve ayar penceresi (egui).

use crate::config::{self, Config, DpiTool, DISCORD_DOMAINS, DOH_PRESETS};
use crate::{dpi, install, probe, sysdns, warp};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_service::service::ServiceState;

// DESIGN.md renkleri
const CANVAS: Color32 = Color32::from_rgb(0x01, 0x01, 0x02);
const SURFACE1: Color32 = Color32::from_rgb(0x0f, 0x10, 0x11);
const SURFACE2: Color32 = Color32::from_rgb(0x14, 0x15, 0x16);
const SURFACE3: Color32 = Color32::from_rgb(0x18, 0x19, 0x1a);
const HAIRLINE: Color32 = Color32::from_rgb(0x23, 0x25, 0x2a);
const HAIRLINE_STRONG: Color32 = Color32::from_rgb(0x34, 0x34, 0x3a);
const INK: Color32 = Color32::from_rgb(0xf7, 0xf8, 0xf8);
const INK_MUTED: Color32 = Color32::from_rgb(0xd0, 0xd6, 0xe0);
const INK_SUBTLE: Color32 = Color32::from_rgb(0x8a, 0x8f, 0x98);
const PRIMARY: Color32 = Color32::from_rgb(0x5e, 0x6a, 0xd2);
const PRIMARY_HOVER: Color32 = Color32::from_rgb(0x82, 0x8f, 0xff);
const SUCCESS: Color32 = Color32::from_rgb(0x27, 0xa6, 0x44);

const HELP_MODE: &str = "Seçici: yalnızca Discord'u (istersen seçtiğin uygulamaları da) ByeDPI ya da WireGuard tüneliyle geçirir, diğer trafiğe dokunmaz.\nGoodbyeDPI: listedeki sitelere bütün programlarda uygulanır (WinDivert sürücüsü).\nYalnızca DoH: sadece DNS engelini aşar; sağlayıcın SNI/DPI ile engelliyorsa yetmez.\nKendi aracım: kendi açtığın GoodbyeDPI/ByeDPI/zapret açıkken DNS'i devreye alır.";
const HELP_PROGRAMS: &str = "Yalnızca Discord (DLL): sürücü gerekmez. Discord güncellenince DLL kendiliğinden yeniden kopyalanır. Kurduktan sonra Discord'u yeniden başlat.\nDiscord + uygulamalar (ProxiFyre): Discord, tarayıcılar ve Uygulamalar listesindeki programlar yönlendirilir. Windows Packet Filter sürücüsü gerekir; yoksa üreticisinden indirilip kurulur.";
const HELP_TRANSPORT: &str = "ByeDPI: bağlantıyı parçalayarak SNI engelini aşar; güç seviyesini Otomatik bul ile seçebilirsin.\nWireGuard tüneli: trafik şifreli tünelden gider, IP engelinde de çalışır. Profil yoksa Kur'a basınca ücretsiz Cloudflare WARP kaydı alınır (WARP koşullarının kabulü demektir). Sesli sohbet ve diğer UDP trafiği tünele girmez, doğrudan gider.";
const HELP_GOODBYE: &str = "ProxiFyre'ın yanında GoodbyeDPI de çalışır ve listedeki sitelere bütün programlarda uygulanır. ByeDPI ile aynı bağlantıya iki kez uygulanıp sorun çıkarabilir; çalışmazsa kapat.";
const HELP_PROFILE: &str = "WireGuard profili: .conf dosyası (ProtonVPN, Mullvad...). Dosyayı pencereye sürükleyip de bırakabilirsin. WARP'a dön, kendi profilini silip ücretsiz WARP'a geri döner.";
const HELP_SITES: &str = "Discord kendiliğinden ekli. Eklediğin sitelere de DoH ve DPI yöntemi uygulanır. Birden fazla adresi virgülle ayırıp yapıştırabilirsin.";
const HELP_APPS: &str = "Yalnızca \"Discord + uygulamalar (ProxiFyre)\" seçiliyken çalışır. Exe adını yaz ya da Seç ile programı göster (ör. RobloxPlayerBeta.exe). Bu programların bağlantıları da seçili yöntemden geçer; WireGuard tünelinde yalnızca TCP. Diğer yöntemlerde programın alan adlarını Siteler'e ekle.";
const HELP_ALL: &str = "Yalnızca Discord ve eklediğin siteler değil, bilgisayardaki bütün DNS sorguları şifrelenir. DoH sunucusuna ulaşılamazsa hiçbir site açılmaz. DPI yöntemi yine yalnızca listedeki sitelere uygulanır.";
const HELP_APP: &str = "Discord ve seçtiğin sitelerin engelini aşar: DNS sorgularını DoH ile şifreler, gerekirse bir DPI yöntemi çalıştırır. Diğer sitelerin DNS'i ağın normal DNS'iyle devam eder.";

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
    watch_text: String,
    busy: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    found: Arc<Mutex<Option<probe::Outcome>>>,
    /// Otomatik bul çalışıyor mu, durdurulması istendi mi
    probing: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    status: Option<ServiceState>,
    status_at: Instant,
    /// Üst sıradaki iki kartın ortak yüksekliği (bir önceki karedeki en uzun içerik)
    row_h: f32,
    /// Kayıtlı WireGuard profilinin adı (yoksa kurulumda WARP alınır)
    wg_name: Option<String>,
    /// "Seçici" kipine dönülünce geri gelecek son seçici yöntem
    last_sel: DpiTool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        let cfg = config::load().unwrap_or_else(|_| {
            // Boş = otomatik: ağın kendi DNS'i kullanılır, ağ değişince de çalışır.
            Config::default_with(Vec::new())
        });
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
            watch_text: cfg.watch_processes.join(", "),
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
        }
        .with_last_sel()
    }

    fn with_last_sel(mut self) -> Self {
        if is_selective(self.cfg.dpi_tool) {
            self.last_sel = self.cfg.dpi_tool;
        }
        self
    }

    /// Penceredeki alanlardan ayar dosyasını oluşturur.
    fn build_config(&self) -> Config {
        let mut c = self.cfg.clone();
        c.doh_url = if self.doh_choice < DOH_PRESETS.len() { DOH_PRESETS[self.doh_choice].1.into() } else { self.custom_doh.trim().into() };
        c.plain_dns = split_list(&self.plain_text);
        c.watch_processes = split_list(&self.watch_text);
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
    v.window_fill = SURFACE1;
    v.extreme_bg_color = SURFACE1;
    v.faint_bg_color = SURFACE2;
    v.override_text_color = Some(INK_MUTED);
    v.selection.bg_fill = PRIMARY;
    v.selection.stroke = Stroke::new(1.0, INK);
    v.hyperlink_color = PRIMARY_HOVER;
    let r = CornerRadius::same(6);
    for (w, fill, stroke) in [
        (&mut v.widgets.noninteractive, SURFACE2, HAIRLINE),
        (&mut v.widgets.inactive, SURFACE3, HAIRLINE_STRONG),
        (&mut v.widgets.hovered, SURFACE3, PRIMARY_HOVER),
        (&mut v.widgets.active, SURFACE3, PRIMARY),
        (&mut v.widgets.open, SURFACE3, PRIMARY),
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
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        use egui::{FontId, TextStyle};
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 6.0);
        s.spacing.slider_width = 260.0;
    });
}

fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(SURFACE1)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).color(INK).size(15.0).strong());
                ui.add_space(2.0);
            }
            add(ui);
        });
    ui.add_space(10.0);
}

/// Seçici kip: Discord DLL'i ya da ProxiFyre ile ByeDPI/tünel birleşimleri.
fn is_selective(t: DpiTool) -> bool {
    t.uses_dll() || t.uses_proxifyre()
}

/// Küçük "?" düğmesi: üzerine gelince ipucu, tıklayınca dışarı tıklanana kadar açık kalan kutu.
fn help(ui: &mut egui::Ui, text: &str) {
    let r = ui.add(egui::Button::new(RichText::new("?").small().color(INK_MUTED)).small().corner_radius(CornerRadius::same(9)).min_size(egui::vec2(18.0, 18.0)));
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r));
    let r = if open { r } else { r.on_hover_text(text) };
    egui::Popup::from_toggle_button_response(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(320.0).show(|ui| {
        ui.label(RichText::new(text).color(INK_MUTED));
    });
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
                egui::Frame::new().fill(SURFACE3).stroke(Stroke::new(1.0, HAIRLINE)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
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

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let b = egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(PRIMARY).stroke(Stroke::NONE);
    ui.add_enabled(enabled, b).clicked()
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
            if is_selective(o.tool) {
                self.last_sel = o.tool;
            }
        }

        // Ana butonlar her zaman görünsün diye alta sabit.
        egui::Panel::bottom("actions")
            .frame(egui::Frame::new().fill(CANVAS).inner_margin(egui::Margin { left: 16, right: 16, top: 10, bottom: 14 }).stroke(egui::Stroke::new(1.0, HAIRLINE)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if primary_button(ui, "Kur / Güncelle", !busy) {
                        self.sites_dirty = false;
                        let cfg = self.build_config();
                        self.job(&ctx, move |log| install::install(&cfg, log).map(|_| "Tamam. Discord'u yeniden başlat.".into()));
                    }
                    let leftovers = self.status.is_some() || dpi::bin_dir().exists() || !sysdns::load_state().adapters.is_empty();
                    if ui.add_enabled(!busy && leftovers, egui::Button::new("Kaldır")).clicked() {
                        self.job(&ctx, |_| install::uninstall());
                    }
                });
                hint(ui, "Servis bu klasördeki exe'yi kullanır: kurduktan sonra klasörü taşıma ya da silme.");
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS).inner_margin(16)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new("SecDoH").color(INK));
                help(ui, HELP_APP);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                        let t = self.cfg.dpi_tool;
                        ui.horizontal(|ui| {
                            let mut m = if is_selective(t) { 0 } else { match t { DpiTool::GoodbyeDpi => 1, DpiTool::None => 2, _ => 3 } };
                            let before = m;
                            ui.radio_value(&mut m, 0, "Seçici");
                            ui.radio_value(&mut m, 1, "GoodbyeDPI");
                            ui.radio_value(&mut m, 2, "Yalnızca DoH");
                            ui.radio_value(&mut m, 3, "Kendi aracım");
                            help(ui, HELP_MODE);
                            if m != before {
                                self.cfg.dpi_tool = match m { 0 => self.last_sel, 1 => DpiTool::GoodbyeDpi, 2 => DpiTool::None, _ => DpiTool::External };
                            }
                        });
                        ui.add_space(4.0);
                        let t = self.cfg.dpi_tool;
                        if is_selective(t) {
                            const DLL: &str = "Yalnızca Discord: DLL (önerilen)";
                            const PF: &str = "Discord + uygulamalar: ProxiFyre";
                            const BYE: &str = "ByeDPI (önerilen)";
                            const TUN: &str = "WireGuard tüneli (WARP / profil)";
                            let (mut pf, mut tun) = (t.uses_proxifyre(), t.uses_tunnel());
                            egui::Grid::new("sel").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                                ui.label("Programlar");
                                egui::ComboBox::from_id_salt("prog").selected_text(if pf { PF } else { DLL }).width(220.0).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut pf, false, DLL);
                                    ui.selectable_value(&mut pf, true, PF);
                                });
                                help(ui, HELP_PROGRAMS);
                                ui.end_row();
                                ui.label("Engel aşma");
                                egui::ComboBox::from_id_salt("tun").selected_text(if tun { TUN } else { BYE }).width(220.0).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut tun, false, BYE);
                                    ui.selectable_value(&mut tun, true, TUN);
                                });
                                help(ui, HELP_TRANSPORT);
                                ui.end_row();
                            });
                            let nt = match (pf, tun) {
                                (false, false) => DpiTool::Drover,
                                (false, true) => DpiTool::Warp,
                                (true, false) => DpiTool::ByeDpi,
                                (true, true) => DpiTool::ProxifyreWarp,
                            };
                            self.cfg.dpi_tool = nt;
                            self.last_sel = nt;
                            ui.horizontal(|ui| {
                                ui.add_enabled(pf, egui::Checkbox::new(&mut self.cfg.goodbye_too, "GoodbyeDPI de çalışsın"))
                                    .on_disabled_hover_text("Yalnızca ProxiFyre ile birleştirilebilir");
                                help(ui, HELP_GOODBYE);
                            });
                        } else if t == DpiTool::External {
                            ui.horizontal(|ui| {
                                ui.label("Süreçler");
                                ui.add(egui::TextEdit::singleline(&mut self.watch_text).desired_width(250.0));
                                help(ui, "Bu süreçlerden biri açıkken DNS yerel vekile yönlendirilir, kapanınca eski haline döner.");
                            });
                        }

                        // Güç: ByeDPI'ya ve GoodbyeDPI'ya uygulanır (birlikte çalışıyorlarsa ikisine de).
                        let t = self.cfg.dpi_tool;
                        let mut tools: Vec<DpiTool> = Vec::new();
                        if t.uses_byedpi() || t == DpiTool::GoodbyeDpi {
                            tools.push(t);
                        }
                        if self.cfg.goodbye_combo() {
                            tools.push(DpiTool::GoodbyeDpi);
                        }
                        if !tools.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().slider_width = 180.0;
                                ui.add(egui::Slider::new(&mut self.cfg.dpi_level, 1..=dpi::LEVELS).text("Güç"));
                                // Teknik ayrıntı yer kaplamasın: araç parametreleri üzerine gelince görünür.
                                let args: Vec<String> = tools.iter().map(|&x| format!("{}: {}", probe::tool_name(x), dpi::level_args(x, self.cfg.dpi_level))).collect();
                                ui.label(RichText::new(dpi::level_name(self.cfg.dpi_level)).color(INK)).on_hover_text(RichText::new(args.join("\n")).monospace());
                            });
                        }

                        if t.uses_tunnel() {
                            let text = match self.wg_name.as_deref() {
                                Some(warp::WARP_NAME) => "Profil: Cloudflare WARP (hesapsız)".to_string(),
                                Some(n) => format!("Profil: {n} (WireGuard)"),
                                None => "Profil yok: Kur'da WARP alınır".to_string(),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(text).color(INK));
                                if ui.add_enabled(!busy, egui::Button::new("Profil yükle")).clicked()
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
                                help(ui, HELP_PROFILE);
                            });
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let probing = busy && self.probing.load(Ordering::SeqCst);
                            if probing {
                                if ui.add_enabled(!self.cancel.load(Ordering::SeqCst), egui::Button::new("Durdur")).clicked() {
                                    self.cancel.store(true, Ordering::SeqCst);
                                }
                            } else if ui.add_enabled(!busy && t != DpiTool::External, egui::Button::new("Otomatik bul")).clicked() {
                                let cfg = self.build_config();
                                let tool = cfg.dpi_tool;
                                let (found, probing, cancel) = (self.found.clone(), self.probing.clone(), self.cancel.clone());
                                probing.store(true, Ordering::SeqCst);
                                cancel.store(false, Ordering::SeqCst);
                                self.job(&ctx, move |log| {
                                    let r = (|| {
                                        log(format!("Servis durduruluyor, {} deneniyor...", probe::tool_name(tool)));
                                        install::stop()?;
                                        probe::run(&cfg, &[tool], &cancel, log)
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
                            help(ui, if t == DpiTool::External {
                                "Kendi aracınla otomatik bul kullanılamaz."
                            } else if t.uses_tunnel() {
                                "Tünel üzerinden Discord'a ulaşılıyor mu dener."
                            } else if self.cfg.goodbye_combo() {
                                "Seçili yöntemi (GoodbyeDPI'sız) bütün güç seviyelerinde dener (1-2 dk), çalışanları listeler."
                            } else {
                                "Seçili yöntemi bütün güç seviyelerinde dener (1-2 dk), çalışanları listeler."
                            });
                        });
                        nat_l = ui.min_rect().height();
                        ui.expand_to_include_y(ui.min_rect().top() + row_h);
                    });

                    card(ui, "DNS ayarları", |ui| {
                        // Etiket solda, alan sağda: dikeyde yer kazandırır.
                        egui::Grid::new("dns").num_columns(3).spacing([8.0, 4.0]).show(ui, |ui| {
                            ui.label("DoH");
                            let names: Vec<String> = DOH_PRESETS.iter().map(|(n, u)| format!("{n}  {u}")).chain(["Özel adres".into()]).collect();
                            egui::ComboBox::from_id_salt("doh").selected_text(names[self.doh_choice].clone()).width(230.0).show_ui(ui, |ui| {
                                for (i, n) in names.iter().enumerate() {
                                    ui.selectable_value(&mut self.doh_choice, i, n);
                                }
                            });
                            help(ui, "Discord ve eklediğin sitelerin DNS sorgularının şifreli gönderileceği sunucu.");
                            ui.end_row();
                            if self.doh_choice == DOH_PRESETS.len() {
                                ui.label("");
                                ui.add(egui::TextEdit::singleline(&mut self.custom_doh).desired_width(230.0).hint_text("https://.../dns-query"));
                                ui.end_row();
                            }
                            ui.label("");
                            ui.checkbox(&mut self.cfg.doh_all, "Tüm cihaz: bütün siteleri DoH ile çöz");
                            help(ui, HELP_ALL);
                            ui.end_row();
                            ui.label("Normal DNS");
                            ui.add(egui::TextEdit::singleline(&mut self.plain_text).desired_width(230.0).hint_text("Otomatik (ağın kendi DNS'i)"));
                            help(ui, if self.cfg.doh_all {
                                "Tüm cihaz modunda yalnızca DoH sunucusunun adını çözmek için kullanılır. Boş bırakırsan ağın kendi DNS'i kullanılır."
                            } else {
                                "Discord ve eklediğin siteler dışındaki sorgular için. Boş bırakırsan ağın kendi DNS'i kullanılır; ağ değişince de çalışır."
                            });
                            ui.end_row();
                        });
                        ui.expand_to_include_y(ui.max_rect().bottom());
                    });
                }

                let ui = &mut cols[1];
                card(ui, "Ek siteler ve uygulamalar", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Siteler").color(INK));
                        help(ui, HELP_SITES);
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
                        ui.label(RichText::new("Uygulamalar").color(if pf { INK } else { INK_SUBTLE }));
                        help(ui, HELP_APPS);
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
                            hint(ui, "Otomatik bul ve kurulum adımları burada görünür.");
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
