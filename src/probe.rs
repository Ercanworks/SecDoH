//! Otomatik bulma: bu bilgisayarda hangi DPI aracının hangi seviyede çalıştığını dener.

use crate::config::{Config, DpiTool, DISCORD_DOMAINS, DPI_PROCESSES};
use crate::{dpi, proxy, sysdns};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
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
fn first_a(r: &[u8]) -> Option<Ipv4Addr> {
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
/// `socks` verilirse istekler o porttaki ByeDPI üzerinden gider.
async fn check(addrs: &[(String, IpAddr)], socks: Option<u16>) -> usize {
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

/// Araç ve seviyeleri dener, çalışan en hafif ayarı döndürür. `full` ise ilk başarıda
/// durmadan hepsini dener (karşılaştırma için). `log` her adımda ilerleme yazısı alır.
pub fn run(cfg: &Config, full: bool, log: &dyn Fn(String)) -> Result<Option<Outcome>, String> {
    let others: Vec<String> = DPI_PROCESSES.iter().map(|s| s.to_string()).collect();
    if sysdns::any_running(&others) {
        return Err("Başka bir DPI aracı (GoodbyeDPI, ByeDPI ya da zapret) çalışıyor. Kapatıp tekrar dene.".into());
    }
    dpi::extract()?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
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

        let mut best: Option<Outcome> = None;
        let ok = check(&addrs, None).await;
        report("Araçsız (yalnızca DoH)", ok);
        if ok == total {
            if !full {
                return Ok(Some(Outcome { tool: DpiTool::None, level: 1 }));
            }
            best = Some(Outcome { tool: DpiTool::None, level: 1 });
        }

        for (tool, name, port) in [(DpiTool::GoodbyeDpi, "GoodbyeDPI", 0), (DpiTool::ByeDpi, "ByeDPI", TEST_PORT)] {
            for level in 1..=dpi::LEVELS {
                let mut child = match dpi::start_tool(tool, level, &cfg.domains, port) {
                    Ok(c) => c,
                    Err(e) => {
                        log(format!("{name}: {e}"));
                        break;
                    }
                };
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let ok = if child.try_wait().ok().flatten().is_some() {
                    log(format!("{name} seviye {level}: araç hemen kapandı"));
                    0
                } else {
                    check(&addrs, (port != 0).then_some(port)).await
                };
                dpi::stop(&mut child);
                report(&format!("{name} seviye {level}"), ok);
                if ok == total {
                    if !full {
                        return Ok(Some(Outcome { tool, level }));
                    }
                    best.get_or_insert(Outcome { tool, level });
                }
            }
        }
        Ok(best)
    })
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
