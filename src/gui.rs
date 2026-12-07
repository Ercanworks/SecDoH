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

const TOOLS: &[(DpiTool, &str)] = &[
    (DpiTool::Drover, "ByeDPI + Discord DLL (önerilen, sürücüsüz)"),
    (DpiTool::GoodbyeDpi, "GoodbyeDPI"),
    (DpiTool::ByeDpi, "ByeDPI + ProxiFyre"),
    (DpiTool::None, "Yok, yalnızca DoH"),
    (DpiTool::Warp, "WireGuard tüneli + Discord DLL (WARP)"),
    (DpiTool::External, "Kendi aracım (açıkken devreye gir)"),
];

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
        }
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
                self.cfg.dpi_tool = DpiTool::Warp;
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
        .inner_margin(16)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).color(INK).size(15.0).strong());
                ui.add_space(4.0);
            }
            add(ui);
        });
    ui.add_space(12.0);
}

/// Silinebilir öğe listesi ve ekleme kutusu. Dönüş: (silinecek sıra, eklenmek istendi mi).
fn list_editor(ui: &mut egui::Ui, id: &str, items: &[String], new: &mut String, placeholder: &str, max_h: f32) -> (Option<usize>, bool) {
    let mut remove = None;
    egui::ScrollArea::vertical().id_salt(id).max_height(max_h).show(ui, |ui| {
        for (i, d) in items.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.small_button("Sil").clicked() {
                    remove = Some(i);
                }
                ui.label(RichText::new(d).color(INK));
            });
        }
    });
    let mut add = false;
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(new).desired_width(260.0).hint_text(placeholder));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let has = !new.trim().is_empty();
        if (ui.add_enabled(has, egui::Button::new("Ekle")).clicked() || enter) && has {
            add = true;
            r.request_focus();
        }
    });
    (remove, add)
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
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (text, color) = match self.status {
                        Some(ServiceState::Running) => ("● Çalışıyor", SUCCESS),
                        Some(_) => ("● Kurulu, durdu", INK_SUBTLE),
                        None => ("● Kurulu değil", INK_SUBTLE),
                    };
                    ui.label(RichText::new(text).color(color));
                });
            });
            hint(ui, "Discord ve seçtiğin sitelerin engelini aşar: DNS sorgularını şifreler, gerekirse DPI aracı çalıştırır.");
            ui.add_space(4.0);

            // 2x2 ızgara: üst sıra kartları eşit yükseklikte, alt sıra kartları pencerenin altına kadar uzanır.
            let row_h = self.row_h;
            let (mut nat_l, mut nat_r) = (0.0f32, 0.0f32);
            ui.columns(2, |cols| {
                {
                    let ui = &mut cols[0];
                    card(ui, "DPI yöntemi", |ui| {
                        let current = TOOLS.iter().find(|(t, _)| *t == self.cfg.dpi_tool).map(|(_, n)| *n).unwrap_or("");
                        egui::ComboBox::from_id_salt("tool").selected_text(current).width(300.0).show_ui(ui, |ui| {
                            for (t, n) in TOOLS {
                                ui.selectable_value(&mut self.cfg.dpi_tool, *t, *n);
                            }
                        });
                        match self.cfg.dpi_tool {
                            DpiTool::GoodbyeDpi | DpiTool::ByeDpi | DpiTool::Drover => {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().slider_width = 180.0;
                                    ui.add(egui::Slider::new(&mut self.cfg.dpi_level, 1..=dpi::LEVELS).text("Güç"));
                                    // Teknik ayrıntı yer kaplamasın: araç parametreleri üzerine gelince görünür.
                                    ui.label(RichText::new(dpi::level_name(self.cfg.dpi_level)).color(INK))
                                        .on_hover_text(RichText::new(dpi::level_args(self.cfg.dpi_tool, self.cfg.dpi_level)).monospace());
                                });
                                if self.cfg.dpi_tool == DpiTool::ByeDpi {
                                    hint(ui, "Discord ve tarayıcılar ProxiFyre ile ByeDPI'den geçirilir. Gerekirse Windows Packet Filter sürücüsü üreticisinden indirilip kurulur.");
                                }
                                if self.cfg.dpi_tool == DpiTool::Drover {
                                    hint(ui, "Yalnızca Discord, sürücü gerekmez. Discord güncellenince DLL kendiliğinden yeniden kopyalanır. Kurduktan sonra Discord'u yeniden başlat.");
                                }
                            }
                            DpiTool::External => {
                                hint(ui, "Bu süreçlerden biri açıkken DNS yönlendirilir:");
                                ui.text_edit_singleline(&mut self.watch_text);
                            }
                            DpiTool::None => hint(ui, "Yalnızca DNS engelini aşar. Sağlayıcın SNI/DPI ile engelliyorsa yetmez."),
                            DpiTool::Warp => {
                                let text = match self.wg_name.as_deref() {
                                    Some(warp::WARP_NAME) => "Profil: Cloudflare WARP (hesapsız)".to_string(),
                                    Some(n) => format!("Profil: {n} (WireGuard)"),
                                    None => "Profil yok: Kur'a basınca ücretsiz WARP kaydı alınır".to_string(),
                                };
                                ui.label(RichText::new(text).color(INK)).on_hover_text("Sesli sohbet tünele girmez, Discord DLL'inin UDP hilesiyle doğrudan gider.");
                                ui.horizontal(|ui| {
                                    if ui.add_enabled(!busy, egui::Button::new("WireGuard profili yükle")).on_hover_text(".conf dosyası (ProtonVPN, Mullvad...). Dosyayı pencereye sürükleyip de bırakabilirsin.").clicked()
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
                                hint(ui, "Yalnızca Discord şifreli WireGuard tüneliyle gider; sürücü gerekmez, IP engelinde de çalışır. WARP kaydı Cloudflare WARP koşullarının kabulü demektir.");
                            }
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let probing = busy && self.probing.load(Ordering::SeqCst);
                            if probing {
                                if ui.add_enabled(!self.cancel.load(Ordering::SeqCst), egui::Button::new("Durdur")).clicked() {
                                    self.cancel.store(true, Ordering::SeqCst);
                                }
                            } else if ui.add_enabled(!busy && self.cfg.dpi_tool != DpiTool::External, egui::Button::new("Otomatik bul")).clicked() {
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
                                            } else if tool == DpiTool::Warp {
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
                            hint(ui, if self.cfg.dpi_tool == DpiTool::External {
                                "Kendi aracınla otomatik bul kullanılamaz."
                            } else {
                                if self.cfg.dpi_tool == DpiTool::Warp {
                                    "Tünel üzerinden Discord'a ulaşılıyor mu dener."
                                } else {
                                    "Seçili yöntemi bütün güç seviyelerinde dener (1-2 dk), çalışanları listeler."
                                }
                            });
                        });
                        nat_l = ui.min_rect().height();
                        ui.expand_to_include_y(ui.min_rect().top() + row_h);
                    });

                    card(ui, "", |ui| {
                        let open = self.doh_choice != 0 || !self.plain_text.trim().is_empty() || self.cfg.doh_all;
                        egui::CollapsingHeader::new(RichText::new("DNS ayarları").color(INK).size(15.0).strong()).default_open(open).show(ui, |ui| {
                            // Etiket solda, alan sağda: dikeyde yer kazandırır.
                            egui::Grid::new("dns").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                                ui.label("DoH");
                                let names: Vec<String> = DOH_PRESETS.iter().map(|(n, u)| format!("{n}  {u}")).chain(["Özel adres".into()]).collect();
                                egui::ComboBox::from_id_salt("doh").selected_text(names[self.doh_choice].clone()).width(260.0).show_ui(ui, |ui| {
                                    for (i, n) in names.iter().enumerate() {
                                        ui.selectable_value(&mut self.doh_choice, i, n);
                                    }
                                });
                                ui.end_row();
                                if self.doh_choice == DOH_PRESETS.len() {
                                    ui.label("");
                                    ui.add(egui::TextEdit::singleline(&mut self.custom_doh).desired_width(260.0).hint_text("https://.../dns-query"));
                                    ui.end_row();
                                }
                                ui.label("");
                                ui.checkbox(&mut self.cfg.doh_all, "Tüm cihaz: bütün siteleri DoH ile çöz").on_hover_text(
                                    "Yalnızca Discord ve eklediğin siteler değil, bilgisayardaki bütün DNS sorguları şifrelenir. DoH sunucusuna ulaşılamazsa hiçbir site açılmaz. DPI yöntemi yine yalnızca listedeki sitelere uygulanır.",
                                );
                                ui.end_row();
                                ui.label("Normal DNS").on_hover_text(if self.cfg.doh_all {
                                    "Tüm cihaz modunda yalnızca DoH sunucusunun adını çözmek için kullanılır"
                                } else {
                                    "Discord ve eklediğin siteler dışındaki sorgular için"
                                });
                                ui.add(egui::TextEdit::singleline(&mut self.plain_text).desired_width(260.0).hint_text("Otomatik (ağın kendi DNS'i)"));
                                ui.end_row();
                            });
                        });
                        ui.expand_to_include_y(ui.max_rect().bottom());
                    });
                }

                let ui = &mut cols[1];
                card(ui, "Ek siteler ve uygulamalar", |ui| {
                    hint(ui, "Discord ekli. Eklediğin sitelere de DoH ve DPI uygulanır.");
                    let (remove, add) = list_editor(ui, "sites", &self.sites, &mut self.new_site, "ornek.com", 66.0);
                    if let Some(i) = remove {
                        self.sites.remove(i);
                        self.save_sites();
                    }
                    if add {
                        self.add_sites();
                    }
                    ui.add_space(6.0);
                    // Uygulama listesi yalnızca ProxiFyre'da işe yarar; diğer yöntemlerde yer kaplamasın.
                    if self.cfg.dpi_tool == DpiTool::ByeDpi {
                        ui.label(RichText::new("Uygulamalar").color(INK));
                        hint(ui, "Exe adını yaz (ör. RobloxPlayerBeta.exe); bağlantıları da ByeDPI'den geçer.");
                        let (remove, add) = list_editor(ui, "apps", &self.apps, &mut self.new_app, "Oyun.exe", 48.0);
                        if let Some(i) = remove {
                            self.apps.remove(i);
                            self.save_sites();
                        }
                        if add {
                            self.add_apps();
                        }
                    } else {
                        let n = if self.apps.is_empty() { String::new() } else { format!(" ({} kayıtlı)", self.apps.len()) };
                        hint(ui, &format!("Uygulama eklemek yalnızca ByeDPI + ProxiFyre yönteminde var{n}. Diğer yöntemlerde programın alan adlarını yukarıya ekle."));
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
