//! "WireGuard tüneli + Discord DLL" yöntemi. Discord'un TCP bağlantıları Drover DLL'i ile yerel
//! SOCKS5 vekiline, oradan da exe'nin içinde çalışan WireGuard tüneline (boringtun + smoltcp TCP
//! yığını) girer. Sürücü, sanal ağ bağdaştırıcısı ya da sistem VPN'i yoktur; diğer trafik tünele
//! hiç girmez. Profil ya Cloudflare WARP'tan hesapsız alınır ya da kullanıcının WireGuard .conf
//! dosyasından (ProtonVPN, Mullvad vb.) okunur. Sesli sohbet (UDP) tünele girmez, Drover'ın UDP
//! hilesiyle doğrudan gider.

use crate::{config, probe, proxy};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};
use smoltcp::iface::{Config as IfConfig, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, Ipv4Address};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc, oneshot};

const WARP_API: &str = "https://api.cloudflareclient.com/v0a5641/reg";
pub const WARP_NAME: &str = "Cloudflare WARP";
/// WARP'ın kabul ettiği UDP portları: biri engelliyse sıradaki denenir.
const WARP_PORTS: &[u16] = &[2408, 500, 1701, 4500];
const MTU: usize = 1280;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Profile {
    /// "Cloudflare WARP" ya da yüklenen dosyanın adı
    pub name: String,
    private_key: String,
    peer_public_key: String,
    #[serde(default)]
    preshared_key: Option<String>,
    endpoint: String,
    address_v4: String,
    /// Yalnızca WARP: WireGuard başlığındaki 3 ayrılmış bayt
    #[serde(default)]
    client_id: String,
}

pub fn profile_path() -> std::path::PathBuf {
    config::data_dir().join("wireguard.json")
}

pub fn load() -> Option<Profile> {
    serde_json::from_str(&std::fs::read_to_string(profile_path()).ok()?).ok()
}

pub fn save(p: &Profile) -> Result<(), String> {
    std::fs::write(profile_path(), serde_json::to_string_pretty(p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// RFC 3339 zaman damgası.
fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Howard Hinnant'ın civil_from_days algoritması
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Cloudflare WARP'a hesapsız bir cihaz kaydı açar (wgcf'nin kullandığı uygulama API'si).
pub fn register() -> Result<Profile, String> {
    tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(register_async())
}

pub async fn register_async() -> Result<Profile, String> {
    let secret = StaticSecret::random_from_rng(rand_core::OsRng);
    let public = PublicKey::from(&secret);
    let body = serde_json::json!({
        "fcm_token": "", "install_id": "", "key": B64.encode(public.as_bytes()), "locale": "en_US",
        "model": "PC", "tos": now_rfc3339(), "serial_number": "", "os_version": "16.0.0",
        "key_type": "curve25519", "tunnel_type": "wireguard",
    });
    let text = async {
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
        let r = client
            .post(WARP_API)
            .header("User-Agent", "1.1.1.1/6.38.9-5641 (Android 16.0.0)")
            .header("CF-Client-Version", "a-6.38.9-5641")
            .header("Content-Type", "application/json; charset=UTF-8")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| format!("WARP'a bağlanılamadı: {e}"))?;
        let status = r.status();
        let text = r.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("WARP kaydı reddedildi ({status})"));
        }
        Ok::<_, String>(text)
    }
    .await?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let c = &v["config"];
    let peer = &c["peers"][0];
    let host = peer["endpoint"]["v4"].as_str().unwrap_or("162.159.192.1:0");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    Ok(Profile {
        name: WARP_NAME.into(),
        private_key: B64.encode(secret.to_bytes()),
        peer_public_key: peer["public_key"].as_str().ok_or("WARP yanıtında eş anahtarı yok")?.into(),
        preshared_key: None,
        endpoint: format!("{host}:{}", WARP_PORTS[0]),
        address_v4: c["interface"]["addresses"]["v4"].as_str().ok_or("WARP yanıtında adres yok")?.into(),
        client_id: c["client_id"].as_str().unwrap_or("").into(),
    })
}

/// Standart WireGuard .conf dosyasını okur. Yalnızca ilk eş kullanılır; AllowedIPs ve DNS yok
/// sayılır, çünkü tünele yalnızca Discord'un bağlantıları girer.
pub fn parse_conf(name: &str, text: &str) -> Result<Profile, String> {
    let (mut sec, mut pk, mut addr, mut peer, mut psk, mut ep) = (String::new(), None, None, None, None, None);
    for line in text.lines() {
        let l = line.split('#').next().unwrap_or("").trim();
        if l.starts_with('[') {
            sec = l.to_ascii_lowercase();
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
        match (sec.as_str(), k.as_str()) {
            ("[interface]", "privatekey") => pk = Some(v),
            ("[interface]", "address") => addr = v.split(',').map(|a| a.trim().split('/').next().unwrap_or("").to_string()).find(|a| a.parse::<Ipv4Addr>().is_ok()),
            ("[peer]", "publickey") if peer.is_none() => peer = Some(v),
            ("[peer]", "presharedkey") if psk.is_none() => psk = Some(v),
            ("[peer]", "endpoint") if ep.is_none() => ep = Some(v),
            _ => {}
        }
    }
    let p = Profile {
        name: name.into(),
        private_key: pk.ok_or("[Interface] PrivateKey yok")?,
        peer_public_key: peer.ok_or("[Peer] PublicKey yok")?,
        preshared_key: psk,
        endpoint: ep.ok_or("[Peer] Endpoint yok")?,
        address_v4: addr.ok_or("[Interface] Address içinde IPv4 adresi yok")?,
        client_id: String::new(),
    };
    for k in [Some(&p.private_key), Some(&p.peer_public_key), p.preshared_key.as_ref()].into_iter().flatten() {
        key(k)?;
    }
    Ok(p)
}

fn key(s: &str) -> Result<[u8; 32], String> {
    B64.decode(s.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| "geçersiz WireGuard anahtarı".to_string())
}

// --- smoltcp aygıtı: IP paketleri kuyruklarla WireGuard tarafına taşınır ---
struct Dev {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);
impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}
impl Device for Dev {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(Rx, Tx<'_>)> {
        let p = self.rx.pop_front()?;
        Some((Rx(p), Tx(&mut self.tx)))
    }
    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = MTU;
        c
    }
}

struct Open {
    dst: SocketAddrV4,
    to_client: mpsc::Sender<Vec<u8>>,
    from_client: mpsc::Receiver<Vec<u8>>,
    ready: oneshot::Sender<bool>,
}

struct Conn {
    h: SocketHandle,
    to_client: Option<mpsc::Sender<Vec<u8>>>,
    from_client: mpsc::Receiver<Vec<u8>>,
    ready: Option<oneshot::Sender<bool>>,
    out: Vec<u8>,
    inbound: Option<Vec<u8>>,
    client_done: bool,
}

/// Tünelin kalbi: tek görevde WireGuard + TCP yığını + bağlantılar.
async fn core(p: Profile, mut cmds: mpsc::Receiver<Open>, wake: Arc<Notify>) -> Result<(), String> {
    let psk = p.preshared_key.as_deref().map(key).transpose()?;
    let index = rand_core::RngCore::next_u32(&mut rand_core::OsRng) >> 8;
    let mut tunn = Tunn::new(StaticSecret::from(key(&p.private_key)?), PublicKey::from(key(&p.peer_public_key)?), psk, Some(25), index, None)?;
    let mut reserved = [0u8; 3];
    if let Ok(b) = B64.decode(&p.client_id)
        && b.len() == 3
    {
        reserved.copy_from_slice(&b);
    }
    // Uç nokta ad olabilir (ör. ProtonVPN); IPv4 adresine çözülür.
    let ep = tokio::net::lookup_host(p.endpoint.as_str())
        .await
        .map_err(|e| format!("WireGuard sunucusu çözülemedi: {e}"))?
        .find(SocketAddr::is_ipv4)
        .ok_or("WireGuard sunucusunun IPv4 adresi yok")?;
    // WARP'ta el sıkışma gelmezse aynı adresin diğer portları sırayla denenir.
    let ports: Vec<u16> = if p.client_id.is_empty() { vec![ep.port()] } else { WARP_PORTS.to_vec() };
    let mut port_i = ports.iter().position(|&x| x == ep.port()).unwrap_or(0);
    let udp = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?;
    udp.connect(SocketAddr::new(ep.ip(), ports[port_i])).await.map_err(|e| e.to_string())?;

    let addr: Ipv4Addr = p.address_v4.parse().map_err(|_| "profildeki adres geçersiz".to_string())?;
    let mut dev = Dev { rx: VecDeque::new(), tx: VecDeque::new() };
    let mut iface = Interface::new(IfConfig::new(HardwareAddress::Ip), &mut dev, smoltcp::time::Instant::now());
    iface.update_ip_addrs(|a| {
        let _ = a.push(IpCidr::new(IpAddress::Ipv4(addr), 32));
    });
    // Medium::Ip'de ağ geçidi yalnızca yönlendirme kararı içindir, adresin bir önemi yok.
    iface.routes_mut().add_default_ipv4_route(Ipv4Address::new(10, 0, 0, 1)).map_err(|e| format!("{e:?}"))?;
    let mut sockets = SocketSet::new(vec![]);
    let mut conns: Vec<Conn> = Vec::new();
    let mut next_port: u16 = 20000;

    let mut buf = vec![0u8; 65536];
    let mut rbuf = vec![0u8; 65536];
    let send = |udp: &UdpSocket, d: &mut [u8], reserved: &[u8; 3]| {
        if d.len() >= 4 {
            d[1..4].copy_from_slice(reserved);
        }
        let _ = udp.try_send(d);
    };
    if let TunnResult::WriteToNetwork(d) = tunn.format_handshake_initiation(&mut buf, false) {
        send(&udp, d, &reserved);
    }
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    let (mut up, mut tried_at) = (false, Instant::now());

    loop {
        // 1) TCP yığınını çalıştır, çıkan IP paketlerini şifreleyip gönder; bağlantılarla veri taşı
        for _ in 0..2 {
            iface.poll(smoltcp::time::Instant::now(), &mut dev, &mut sockets);
            while let Some(pkt) = dev.tx.pop_front() {
                if let TunnResult::WriteToNetwork(d) = tunn.encapsulate(&pkt, &mut buf) {
                    send(&udp, d, &reserved);
                }
            }
            conns.retain_mut(|c| pump(c, &mut sockets));
        }

        // 2) Bir olay bekle
        let delay = iface
            .poll_delay(smoltcp::time::Instant::now(), &sockets)
            .map(|d| Duration::from_micros(d.total_micros()))
            .unwrap_or(Duration::from_millis(100))
            .min(Duration::from_millis(100));
        tokio::select! {
            r = udp.recv(&mut rbuf) => {
                let Ok(n) = r else { continue };
                let pkt = &mut rbuf[..n];
                if n >= 4 {
                    pkt[1..4].fill(0);
                }
                let mut res = tunn.decapsulate(None, pkt, &mut buf);
                loop {
                    match res {
                        TunnResult::WriteToNetwork(d) => {
                            send(&udp, d, &reserved);
                            res = tunn.decapsulate(None, &[], &mut buf);
                        }
                        TunnResult::WriteToTunnelV4(d, _) => {
                            dev.rx.push_back(d.to_vec());
                            break;
                        }
                        _ => break,
                    }
                }
                if !up && tunn.stats().0.is_some() {
                    up = true;
                    config::log(&format!("WireGuard tüneli bağlandı ({}, port {})", p.name, ports[port_i]));
                }
            }
            Some(o) = cmds.recv() => {
                let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; 262144]), tcp::SocketBuffer::new(vec![0; 262144]));
                next_port = if next_port >= 60000 { 20000 } else { next_port + 1 };
                if s.connect(iface.context(), (IpAddress::Ipv4(*o.dst.ip()), o.dst.port()), next_port).is_err() {
                    let _ = o.ready.send(false);
                    continue;
                }
                let h = sockets.add(s);
                conns.push(Conn { h, to_client: Some(o.to_client), from_client: o.from_client, ready: Some(o.ready), out: Vec::new(), inbound: None, client_done: false });
            }
            _ = wake.notified() => {}
            _ = timer.tick() => {
                if let TunnResult::WriteToNetwork(d) = tunn.update_timers(&mut buf) {
                    send(&udp, d, &reserved);
                }
                if !up && ports.len() > 1 && tried_at.elapsed() > Duration::from_secs(6) {
                    port_i = (port_i + 1) % ports.len();
                    tried_at = Instant::now();
                    config::log(&format!("WireGuard yanıt vermedi, port {} deneniyor", ports[port_i]));
                    let _ = udp.connect(SocketAddr::new(ep.ip(), ports[port_i])).await;
                    if let TunnResult::WriteToNetwork(d) = tunn.format_handshake_initiation(&mut buf, true) {
                        send(&udp, d, &reserved);
                    }
                }
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

/// Bir bağlantı için tünel ile yerel istemci arasında veri taşır. false = bağlantı bitti.
fn pump(c: &mut Conn, sockets: &mut SocketSet) -> bool {
    let s = sockets.get_mut::<tcp::Socket>(c.h);
    if c.ready.is_some() {
        match s.state() {
            tcp::State::Established => {
                let _ = c.ready.take().map(|r| r.send(true));
            }
            tcp::State::Closed => {
                let _ = c.ready.take().map(|r| r.send(false));
                sockets.remove(c.h);
                return false;
            }
            _ => return true,
        }
    }
    // tünel -> istemci (istemci yavaşsa veri soket arabelleğinde bekler)
    loop {
        if c.inbound.is_none() && s.can_recv() {
            let mut v = vec![0u8; 16384];
            if let Ok(n) = s.recv_slice(&mut v) {
                v.truncate(n);
                c.inbound = Some(v);
            }
        }
        let Some(v) = c.inbound.take() else { break };
        match c.to_client.as_ref().map(|t| t.try_send(v)) {
            Some(Ok(())) => {}
            Some(Err(mpsc::error::TrySendError::Full(v))) => {
                c.inbound = Some(v);
                break;
            }
            _ => {
                // yerel istemci gitti: bağlantıyı kes ve temizlenmesine izin ver
                s.abort();
                c.to_client = None;
                break;
            }
        }
    }
    if c.inbound.is_none() && !s.may_recv() && !s.can_recv() {
        c.to_client = None; // karşı taraf kapattı: istemciye EOF
    }
    // istemci -> tünel
    loop {
        if c.out.is_empty() && !c.client_done {
            match c.from_client.try_recv() {
                Ok(d) => c.out = d,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    c.client_done = true;
                    break;
                }
            }
        }
        if c.out.is_empty() || !s.can_send() {
            break;
        }
        match s.send_slice(&c.out) {
            Ok(n) => {
                c.out.drain(..n);
            }
            Err(_) => break,
        }
    }
    // İstemci yazmayı bitirdi: bekleyen veri gönderildikten sonra FIN (yarım kapatma)
    if c.client_done && c.out.is_empty() && s.may_send() {
        s.close();
    }
    let gone = matches!(s.state(), tcp::State::Closed | tcp::State::TimeWait) && c.to_client.is_none();
    if gone {
        sockets.remove(c.h);
    }
    !gone
}

/// Ad, DoH ile çözülür (sağlayıcının DNS engeli etkilemez); olmazsa sistem DNS'i denenir.
async fn resolve(resolver: &proxy::Resolver, name: &str, port: u16) -> Option<SocketAddrV4> {
    if let Ok(ip) = name.parse::<Ipv4Addr>() {
        return Some(SocketAddrV4::new(ip, port));
    }
    if let Ok(r) = resolver.doh(&proxy::build_query(name)).await
        && let Some(ip) = probe::first_a(&r)
    {
        return Some(SocketAddrV4::new(ip, port));
    }
    tokio::net::lookup_host((name, port)).await.ok()?.find_map(|a| match a {
        SocketAddr::V4(v) => Some(v),
        _ => None,
    })
}

/// Tek bir SOCKS5 istemcisi (yalnızca CONNECT, kimlik doğrulamasız).
async fn socks(mut st: TcpStream, cmds: mpsc::Sender<Open>, wake: Arc<Notify>, resolver: Arc<proxy::Resolver>) -> std::io::Result<()> {
    let mut h = [0u8; 2];
    st.read_exact(&mut h).await?;
    let mut m = vec![0u8; h[1] as usize];
    st.read_exact(&mut m).await?;
    if h[0] != 5 || !m.contains(&0) {
        // SOCKS5 değil ya da kimlik doğrulamasız yöntem sunulmadı
        let _ = st.write_all(&[5, 0xff]).await;
        return Ok(());
    }
    st.write_all(&[5, 0]).await?;
    let mut r = [0u8; 4];
    st.read_exact(&mut r).await?;
    if r[1] != 1 {
        // Yalnızca CONNECT desteklenir
        st.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }
    let dst = match r[3] {
        1 => {
            let mut a = [0u8; 6];
            st.read_exact(&mut a).await?;
            Some(SocketAddrV4::new(Ipv4Addr::new(a[0], a[1], a[2], a[3]), u16::from_be_bytes([a[4], a[5]])))
        }
        3 => {
            let mut l = [0u8; 1];
            st.read_exact(&mut l).await?;
            let mut n = vec![0u8; l[0] as usize + 2];
            st.read_exact(&mut n).await?;
            let port = u16::from_be_bytes([n[n.len() - 2], n[n.len() - 1]]);
            resolve(&resolver, &String::from_utf8_lossy(&n[..n.len() - 2]), port).await
        }
        _ => None,
    };
    let Some(dst) = dst else {
        // IPv6 ya da çözülemeyen ad
        st.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    };
    let (to_client, mut from_core) = mpsc::channel::<Vec<u8>>(64);
    let (to_core, from_client) = mpsc::channel::<Vec<u8>>(64);
    let (ready_tx, ready_rx) = oneshot::channel();
    if cmds.send(Open { dst, to_client, from_client, ready: ready_tx }).await.is_err() {
        return Ok(());
    }
    wake.notify_one();
    let ok = tokio::time::timeout(Duration::from_secs(10), ready_rx).await.ok().and_then(|r| r.ok()).unwrap_or(false);
    if !ok {
        st.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }
    st.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let (mut rd, mut wr) = st.into_split();
    let w2 = wake.clone();
    let upload = tokio::spawn(async move {
        let mut b = vec![0u8; 16384];
        loop {
            match rd.read(&mut b).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to_core.send(b[..n].to_vec()).await.is_err() {
                        break;
                    }
                    w2.notify_one();
                }
            }
        }
        drop(to_core);
        w2.notify_one();
    });
    while let Some(d) = from_core.recv().await {
        wake.notify_one();
        if wr.write_all(&d).await.is_err() {
            break;
        }
    }
    let _ = wr.shutdown().await;
    upload.abort();
    Ok(())
}

/// Çalışan tünel; bırakılınca (drop) bütün görevleri durur.
pub struct Tunnel(Vec<tokio::task::JoinHandle<()>>);

impl Drop for Tunnel {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

/// Tüneli ve 127.0.0.1:`port` üzerindeki SOCKS5 vekilini başlatır.
pub async fn start(p: Profile, port: u16, resolver: Arc<proxy::Resolver>) -> Result<Tunnel, String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| format!("{port}. port açılamadı: {e}"))?;
    let (tx, rx) = mpsc::channel(64);
    let wake = Arc::new(Notify::new());
    let core_wake = wake.clone();
    let core_task = tokio::spawn(async move {
        if let Err(e) = core(p, rx, core_wake).await {
            config::log(&format!("WireGuard tüneli durdu: {e}"));
        }
    });
    let accept = tokio::spawn(async move {
        while let Ok((st, _)) = listener.accept().await {
            let (tx, wake, resolver) = (tx.clone(), wake.clone(), resolver.clone());
            tokio::spawn(async move {
                let _ = socks(st, tx, wake, resolver).await;
            });
        }
    });
    Ok(Tunnel(vec![core_task, accept]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proton_style_conf() {
        let conf = "[Interface]\n# Key for test\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\nAddress = 10.2.0.2/32, fd00::2/128\nDNS = 10.2.0.1\n\n[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = 185.159.158.1:51820\n";
        let p = parse_conf("proton-tr", conf).unwrap();
        assert_eq!(p.address_v4, "10.2.0.2");
        assert_eq!(p.endpoint, "185.159.158.1:51820");
        assert_eq!(p.name, "proton-tr");
        assert!(p.preshared_key.is_none());
        assert!(parse_conf("x", "[Interface]\nPrivateKey = kisa\n").is_err());
    }

    #[test]
    fn timestamp_format() {
        let t = now_rfc3339();
        assert_eq!(t.len(), 24);
        assert!(t.ends_with(".000Z") && t.as_bytes()[10] == b'T');
    }
}
