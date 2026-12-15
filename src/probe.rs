//! Yöntem testi ve otomatik kurulum: DPI yöntemlerinin bu bağlantıda hangi güç seviyelerinde çalıştığını dener.

use crate::config::{Config, DpiTool, DISCORD_DOMAINS, DPI_PROCESSES};
use crate::{dpi, proxy, sysdns, warp};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const TEST_PORT: u16 = 10801;
const DISCORD_TARGETS: &[&str] = &["discord.com", "gateway.discord.gg", "cdn.discordapp.com"];

/// Test edilecek adresler: Discord'un ana adresleri ve kullanıcının eklediği siteler.
fn targets(cfg: &Config) -> Vec<String> {
    let mut t: Vec<String> = DISCORD_TARGETS.iter().map(|s| s.to_string()).collect();
    t.extend(cfg.domains.iter().filter(|d| !DISCORD_DOMAINS.contains(&d.as_str())).cloned());
    t
}

/// DNS yanıtındaki ilk A kaydını döndürür.
pub(crate) fn first_a(r: &[u8]) -> Option<Ipv4Addr> {
    fn skip_name(r: &[u8], mut i: usize) -> Option<usize> {
        loop {
            let l = *r.get(i)? as usize;
            if l == 0 {
                return Some(i + 1);
            }
            if l & 0xC0 == 0xC0 {
                return Some(i + 2);
            }
            i += 1 + l;
        }
    }
    let qd = u16::from_be_bytes([*r.get(4)?, *r.get(5)?]);
    let an = u16::from_be_bytes([*r.get(6)?, *r.get(7)?]);
    let mut i = 12;
    for _ in 0..qd {
        i = skip_name(r, i)? + 4;
    }
    for _ in 0..an {
        i = skip_name(r, i)?;
        let typ = u16::from_be_bytes([*r.get(i)?, *r.get(i + 1)?]);
        let len = u16::from_be_bytes([*r.get(i + 8)?, *r.get(i + 9)?]) as usize;
        let data = r.get(i + 10..i + 10 + len)?;
        if typ == 1 && len == 4 {
            return Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        i += 10 + len;
    }
    None
}

/// Adresler HTTPS ile açılabiliyor mu? Herhangi bir HTTP yanıtı = bağlantı kuruldu.
/// `socks` verilirse istekler o porttaki ByeDPI üzerinden gider. Durdurulursa yarıda keser.
async fn check(addrs: &[(String, IpAddr)], socks: Option<u16>, cancel: &AtomicBool) -> usize {
    let mut b = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(6));
    for (host, ip) in addrs {
        b = b.resolve(host, SocketAddr::new(*ip, 443));
    }
    if let Some(port) = socks {
        match reqwest::Proxy::all(format!("socks5://127.0.0.1:{port}")) {
            Ok(p) => b = b.proxy(p),
            Err(_) => return 0,
        }
    }
    let Ok(client) = b.build() else { return 0 };
    let mut ok = 0;
    for (host, _) in addrs {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        if client.get(format!("https://{host}/")).send().await.is_ok() {
            ok += 1;
        }
    }
    ok
}

pub struct Outcome {
    pub tool: DpiTool,
    pub level: u8,
}

pub fn tool_name(tool: DpiTool) -> &'static str {
    match tool {
        DpiTool::GoodbyeDpi => "GoodbyeDPI",
        DpiTool::ByeDpi => "ByeDPI + ProxiFyre",
        DpiTool::Drover => "ByeDPI + Discord DLL",
        DpiTool::None => "Yalnızca DoH",
        DpiTool::Warp => "WireGuard tüneli + Discord DLL",
        DpiTool::ProxifyreWarp => "WireGuard tüneli + ProxiFyre",
        DpiTool::External => "Kendi aracım",
    }
}

/// Verilen yöntemleri sırayla, her birini güç 1'den başlayarak dener ve bütün adresleri açan ayarları
/// döndürür. `first`: ilk çalışan ayarda durur (otomatik kurulum en hafif ayarı arar).
/// `cancel` kurulunca o ana kadar bulunanlarla döner.
/// ProxiFyre ve DLL yöntemleri de ByeDPI'yi kullandığı için ByeDPI vekiliyle test edilir.
pub fn run(cfg: &Config, tools: &[DpiTool], first: bool, cancel: &AtomicBool, log: &dyn Fn(String)) -> Result<Vec<Outcome>, String> {
    let others: Vec<String> = DPI_PROCESSES.iter().map(|s| s.to_string()).collect();
    if sysdns::any_running(&others) {
        return Err("Başka bir DPI aracı (GoodbyeDPI, ByeDPI ya da zapret) çalışıyor. Kapatıp tekrar dene.".into());
    }
    dpi::extract()?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let result = rt.block_on(async {
        // Adresler bir kez DoH ile çözülüp sabitlenir; böylece DNS engeli sonucu etkilemez.
        let resolver = proxy::Resolver::new(cfg)?;
        let mut addrs = Vec::new();
        for t in targets(cfg) {
            let r = resolver.doh(&proxy::build_query(&t)).await.map_err(|e| format!("DoH çalışmıyor: {e}"))?;
            match first_a(&r) {
                Some(ip) => addrs.push((t, IpAddr::V4(ip))),
                None => log(format!("{t} çözülemedi, test dışı bırakıldı")),
            }
        }
        if addrs.is_empty() {
            return Err("Test edilecek adres çözülemedi".into());
        }
        let total = addrs.len();
        let report = |name: &str, ok: usize| log(format!("{name}: {ok}/{total} {}", if ok == total { "açıldı" } else { "olmadı" }));

        let mut found = Vec::new();
        'tools: for &tool in tools {
            let name = tool_name(tool);
            let (levels, port) = match tool {
                DpiTool::None => (1, None),
                DpiTool::GoodbyeDpi => (dpi::LEVELS, Some(0)),
                DpiTool::ByeDpi | DpiTool::Drover => (dpi::LEVELS, Some(TEST_PORT)),
                DpiTool::Warp | DpiTool::ProxifyreWarp => (1, Some(TEST_PORT)),
                DpiTool::External => continue,
            };
            for level in 1..=levels {
                if cancel.load(Ordering::SeqCst) {
                    break 'tools;
                }
                let ok = match port {
                    None => check(&addrs, None, cancel).await,
                    Some(port) if tool.uses_tunnel() => match warp_probe(cfg, &addrs, port, cancel, log).await {
                        Ok(ok) => ok,
                        Err(e) => {
                            log(format!("{name}: {e}"));
                            break;
                        }
                    },
                    Some(port) => {
                        let mut child = match dpi::start_tool(tool, level, &cfg.domains, port) {
                            Ok(c) => c,
                            Err(e) => {
                                log(format!("{name}: {e}"));
                                break;
                            }
                        };
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        let ok = if child.try_wait().ok().flatten().is_some() {
                            log(format!("{name} güç {level}: araç hemen kapandı"));
                            0
                        } else {
                            check(&addrs, (port != 0).then_some(port), cancel).await
                        };
                        dpi::stop(&mut child);
                        ok
                    }
                };
                if cancel.load(Ordering::SeqCst) {
                    break 'tools; // yarım kalan deneme sayılmaz
                }
                report(&if levels > 1 { format!("{name} güç {level}") } else { name.to_string() }, ok);
                if ok == total {
                    found.push(Outcome { tool, level });
                    if first {
                        break 'tools;
                    }
                }
            }
        }
        if cancel.load(Ordering::SeqCst) {
            log("Durduruldu.".into());
        }
        Ok(found)
    });
    // GoodbyeDPI denendiyse yüklediği sürücü bellekte kalmasın.
    if tools.contains(&DpiTool::GoodbyeDpi) {
        dpi::unload_windivert();
    }
    result
}

/// WireGuard tünelini geçici olarak açıp adresleri onun üzerinden dener. Profil yoksa WARP kaydı alınır.
async fn warp_probe(cfg: &Config, addrs: &[(String, IpAddr)], port: u16, cancel: &AtomicBool, log: &dyn Fn(String)) -> Result<usize, String> {
    let profile = match warp::load() {
        Some(p) => p,
        None => {
            log("Cloudflare WARP kaydı alınıyor...".into());
            let p = warp::register_async().await?;
            warp::save(&p)?;
            p
        }
    };
    let _tunnel = warp::start(profile, port, std::sync::Arc::new(proxy::Resolver::new(cfg)?)).await?;
    Ok(check(addrs, Some(port), cancel).await)
}

/// Bulunan ayarların okunur özeti, ör. "GoodbyeDPI: güç 2, 3, 5".
pub fn summary(found: &[Outcome]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for tool in [DpiTool::None, DpiTool::GoodbyeDpi, DpiTool::ByeDpi, DpiTool::Drover, DpiTool::Warp, DpiTool::ProxifyreWarp] {
        let levels: Vec<String> = found.iter().filter(|o| o.tool == tool).map(|o| o.level.to_string()).collect();
        if !levels.is_empty() {
            parts.push(if tool == DpiTool::None || tool.uses_tunnel() { tool_name(tool).into() } else { format!("{}: güç {}", tool_name(tool), levels.join(", ")) });
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_record_with_compression() {
        // Soru: a.b A IN; yanıt: sıkıştırılmış ad (c00c), A, IN, TTL, 4 bayt
        let mut r = vec![0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        r.extend_from_slice(&[1, b'a', 1, b'b', 0, 0, 1, 0, 1]);
        r.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4]);
        assert_eq!(first_a(&r), Some(Ipv4Addr::new(1, 2, 3, 4)));
    }
}
