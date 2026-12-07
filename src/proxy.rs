//! Yerel DNS vekili: listedeki alan adları DoH ile, diğerleri normal DNS ile çözülür.

use crate::config::{self, Config};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;

const PLAIN_TIMEOUT: Duration = Duration::from_secs(2);

fn parse_servers(list: &[String]) -> Result<Vec<SocketAddr>, String> {
    list.iter()
        .map(|s| {
            let ip: std::net::IpAddr = s.trim().parse().map_err(|_| format!("geçersiz DNS adresi: {s}"))?;
            Ok(SocketAddr::new(ip, 53))
        })
        .collect()
}

pub struct Resolver {
    client: reqwest::Client,
    doh_url: String,
    /// Boş ayar = otomatik: servis bunu bağdaştırıcıların kendi DNS'leriyle günceller.
    plain: std::sync::RwLock<Vec<SocketAddr>>,
    domains: Vec<String>,
    /// Bütün sorgular DoH ile; yalnızca DoH sunucusunun kendi adı normal DNS'e gider (yoksa döngü olur).
    all: bool,
    doh_host: String,
}

impl Resolver {
    pub fn new(cfg: &Config) -> Result<Self, String> {
        let mut plain = parse_servers(&cfg.plain_dns)?;
        if plain.is_empty() {
            plain = parse_servers(&crate::sysdns::network_dns(&crate::sysdns::load_state()))?;
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let domains = cfg.domains.iter().map(|d| d.trim().trim_matches('.').to_ascii_lowercase()).collect();
        let host = cfg.doh_url.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
        let doh_host = host.rsplit_once(':').map_or(host, |(h, _)| h).to_ascii_lowercase();
        Ok(Self { client, doh_url: cfg.doh_url.clone(), plain: std::sync::RwLock::new(plain), domains, all: cfg.doh_all, doh_host })
    }

    pub fn set_plain(&self, servers: &[String]) {
        if let Ok(v) = parse_servers(servers)
            && !v.is_empty()
        {
            *self.plain.write().unwrap() = v;
        }
    }

    fn plain_list(&self) -> Vec<SocketAddr> {
        self.plain.read().unwrap().clone()
    }

    fn is_secure(&self, q: &[u8]) -> bool {
        let Some(name) = qname(q) else { return false };
        if self.all {
            return name != self.doh_host;
        }
        self.domains.iter().any(|d| name == *d || (name.ends_with(d.as_str()) && name[..name.len() - d.len()].ends_with('.')))
    }

    pub async fn resolve(&self, q: &[u8], tcp: bool) -> Option<Vec<u8>> {
        if q.len() < 12 {
            return None;
        }
        let resp = if self.is_secure(q) {
            match self.doh(q).await {
                Ok(r) => Some(r),
                Err(e) => {
                    // Şifresiz DNS'e düşmüyoruz: sorgu sızmasın, SERVFAIL dönülür.
                    config::log(&format!("DoH hatası ({}): {e}", qname(q).unwrap_or_default()));
                    None
                }
            }
        } else if tcp {
            self.plain_tcp(q).await
        } else {
            self.plain_udp(q).await
        };
        Some(resp.unwrap_or_else(|| servfail(q)))
    }

    pub async fn doh(&self, q: &[u8]) -> Result<Vec<u8>, String> {
        let mut body = q.to_vec();
        body[0] = 0; // RFC 8484: önbellek dostu olması için ID 0
        body[1] = 0;
        let resp = self
            .client
            .post(&self.doh_url)
            .header(CONTENT_TYPE, "application/dns-message")
            .header(ACCEPT, "application/dns-message")
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        if resp.len() < 12 || resp[2] & 0x80 == 0 {
            return Err("geçersiz DNS yanıtı".into());
        }
        let mut r = resp.to_vec();
        r[0] = q[0];
        r[1] = q[1];
        Ok(r)
    }

    async fn plain_udp(&self, q: &[u8]) -> Option<Vec<u8>> {
        for up in &self.plain_list() {
            let bind = if up.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
            let Ok(sock) = UdpSocket::bind(bind).await else { continue };
            if sock.connect(up).await.is_err() || sock.send(q).await.is_err() {
                continue;
            }
            let mut buf = vec![0u8; 4096];
            let got = timeout(PLAIN_TIMEOUT, async {
                loop {
                    let n = sock.recv(&mut buf).await.ok()?;
                    if n >= 12 && buf[..2] == q[..2] {
                        return Some(n);
                    }
                }
            })
            .await;
            if let Ok(Some(n)) = got {
                buf.truncate(n);
                return Some(buf);
            }
        }
        None
    }

    async fn plain_tcp(&self, q: &[u8]) -> Option<Vec<u8>> {
        for up in &self.plain_list() {
            let r = timeout(PLAIN_TIMEOUT, async {
                let mut s = TcpStream::connect(up).await.ok()?;
                tcp_exchange(&mut s, q).await
            })
            .await;
            if let Ok(Some(r)) = r {
                return Some(r);
            }
        }
        None
    }
}

async fn tcp_exchange(s: &mut TcpStream, q: &[u8]) -> Option<Vec<u8>> {
    s.write_all(&(q.len() as u16).to_be_bytes()).await.ok()?;
    s.write_all(q).await.ok()?;
    let len = s.read_u16().await.ok()? as usize;
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

/// Sorgudaki ilk sorunun alan adını küçük harfle döndürür.
fn qname(q: &[u8]) -> Option<String> {
    let mut i = 12;
    let mut parts = Vec::new();
    loop {
        let len = *q.get(i)? as usize;
        if len == 0 {
            break;
        }
        if len & 0xC0 != 0 {
            return None; // soruda sıkıştırma beklenmez
        }
        parts.push(String::from_utf8_lossy(q.get(i + 1..i + 1 + len)?).to_ascii_lowercase());
        i += 1 + len;
    }
    Some(parts.join("."))
}

fn servfail(q: &[u8]) -> Vec<u8> {
    let mut r = q.to_vec();
    r[2] = (r[2] | 0x80) & !0x04; // QR=1, AA=0
    r[3] = 0x80 | 2; // RA=1, RCODE=SERVFAIL
    r
}

/// Verilen adreslerde UDP ve TCP dinlemeye başlar. Bağlanma hataları hemen döner,
/// dinleme döngüleri arka planda çalışır.
pub async fn serve(resolver: Arc<Resolver>, addrs: &[SocketAddr]) -> std::io::Result<()> {
    for &addr in addrs {
        let udp = Arc::new(UdpSocket::bind(addr).await?);
        let tcp = TcpListener::bind(addr).await?;

        let r = resolver.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                // Windows'ta ICMP "port erişilemez" sonrası recv_from hata verebilir; yok sayılır.
                let Ok((n, peer)) = udp.recv_from(&mut buf).await else { continue };
                let q = buf[..n].to_vec();
                let (r, udp) = (r.clone(), udp.clone());
                tokio::spawn(async move {
                    if let Some(resp) = r.resolve(&q, false).await {
                        let _ = udp.send_to(&resp, peer).await;
                    }
                });
            }
        });

        let r = resolver.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = tcp.accept().await else { continue };
                let r = r.clone();
                tokio::spawn(async move {
                    loop {
                        let Ok(len) = s.read_u16().await else { break };
                        let mut q = vec![0u8; len as usize];
                        if s.read_exact(&mut q).await.is_err() {
                            break;
                        }
                        let Some(resp) = r.resolve(&q, true).await else { break };
                        if s.write_all(&(resp.len() as u16).to_be_bytes()).await.is_err() || s.write_all(&resp).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
    }
    Ok(())
}

/// Kurulumda DoH sunucusunu denemek için basit bir A sorgusu üretir.
pub fn build_query(name: &str) -> Vec<u8> {
    let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver(domains: &[&str]) -> Resolver {
        Resolver::new(&Config {
            dpi_tool: crate::config::DpiTool::None,
            dpi_level: 1,
            watch_processes: vec![],
            doh_url: "https://1.1.1.1/dns-query".into(),
            plain_dns: vec!["8.8.8.8".into()],
            domains: domains.iter().map(|s| s.to_string()).collect(),
            doh_all: false,
            apps: vec![],
            goodbye_too: false,
        })
        .unwrap()
    }

    #[test]
    fn all_mode_keeps_doh_host_plain() {
        let r = Resolver::new(&Config {
            dpi_tool: crate::config::DpiTool::None,
            dpi_level: 1,
            watch_processes: vec![],
            doh_url: "https://dns.ornek.net:8443/dns-query".into(),
            plain_dns: vec!["8.8.8.8".into()],
            domains: vec!["discord.com".into()],
            doh_all: true,
            apps: vec![],
            goodbye_too: false,
        })
        .unwrap();
        assert!(r.is_secure(&build_query("example.com")));
        assert!(r.is_secure(&build_query("discord.com")));
        assert!(!r.is_secure(&build_query("dns.ornek.net")));
    }

    #[test]
    fn matching() {
        let r = resolver(&["discord.com", "Discord.GG."]);
        assert!(r.is_secure(&build_query("discord.com")));
        assert!(r.is_secure(&build_query("gateway.DISCORD.com")));
        assert!(r.is_secure(&build_query("discord.gg")));
        assert!(!r.is_secure(&build_query("notdiscord.com")));
        assert!(!r.is_secure(&build_query("google.com")));
    }

    #[test]
    fn servfail_keeps_id() {
        let q = build_query("a.b");
        let r = servfail(&q);
        assert_eq!(&r[..2], &q[..2]);
        assert_eq!(r[3] & 0x0F, 2);
        assert_ne!(r[2] & 0x80, 0);
    }
}
