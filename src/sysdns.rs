//! Ağ bağdaştırıcılarının DNS ayarını yerel vekile çevirme ve geri yükleme,
//! DPI süreçlerini izleme.

use crate::config::{self, data_dir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use windows::Win32::Foundation::{CloseHandle, ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::core::{GUID, PWSTR};

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const LOCAL_V4: &str = "127.0.0.1";
const LOCAL_V6: &str = "::1";

/// Değiştirdiğimiz bağdaştırıcıların özgün ayarları (boş = DHCP/otomatik).
/// Çökme sonrası geri yükleyebilmek için diske yazılır.
#[derive(Serialize, Deserialize, Default)]
pub struct Saved {
    pub adapters: BTreeMap<String, (String, String)>,
    /// Her 3 sn'de yeniden denenen hataların günlüğe bir kez yazılması için.
    #[serde(skip)]
    warned: std::collections::BTreeSet<String>,
}

impl Saved {
    fn warn_once(&mut self, key: &str, msg: &str) {
        if self.warned.insert(key.to_string()) {
            config::log(msg);
        }
    }
}

struct Adapter {
    guid: String,
    dns_v4: Vec<String>,
}

fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe { GetAdaptersAddresses(0, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_INCLUDE_GATEWAYS, None, Some(buf.as_mut_ptr().cast()), &mut size) };
        if r == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        ok = r == NO_ERROR.0;
        break;
    }
    if !ok {
        return out;
    }
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        // Yalnızca ağ geçidi olan (internete çıkan) bağdaştırıcılar; VMware/VirtualBox
        // host-only ve Tailscale gibi sanal bağdaştırıcılara dokunulmaz.
        if a.OperStatus == IfOperStatusUp && a.IfType != IF_TYPE_SOFTWARE_LOOPBACK && !a.FirstGatewayAddress.is_null() {
            let name = unsafe { a.AdapterName.to_string() }.unwrap_or_default();
            let mut dns_v4 = Vec::new();
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                let da = unsafe { &*d };
                let sa = da.Address.lpSockaddr as *const u8;
                // sockaddr_in: aile (u16) = 2, adres 4..8. baytlarda
                if !sa.is_null() && da.Address.iSockaddrLength >= 8 && unsafe { *(sa as *const u16) } == 2 {
                    let b = unsafe { std::slice::from_raw_parts(sa.add(4), 4) };
                    let ip = std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]);
                    if !ip.is_loopback() {
                        dns_v4.push(ip.to_string());
                    }
                }
                d = da.Next;
            }
            out.push(Adapter { guid: name.trim_matches(|c| c == '{' || c == '}').to_string(), dns_v4 });
        }
        p = a.Next;
    }
    out
}

fn get_ns(guid: &str, v6: bool) -> Option<String> {
    let g = GUID::try_from(guid).ok()?;
    let mut s = DNS_INTERFACE_SETTINGS { Version: DNS_INTERFACE_SETTINGS_VERSION1, ..Default::default() };
    if v6 {
        s.Flags = DNS_SETTING_IPV6 as u64;
    }
    if unsafe { GetInterfaceDnsSettings(g, &mut s) } != NO_ERROR {
        return None;
    }
    let ns = if s.NameServer.is_null() { String::new() } else { unsafe { s.NameServer.to_string() }.unwrap_or_default() };
    unsafe { FreeInterfaceDnsSettings(&mut s) };
    Some(ns)
}

fn set_ns(guid: &str, v6: bool, value: &str) -> Result<(), String> {
    let g = GUID::try_from(guid).map_err(|e| e.to_string())?;
    let mut wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut flags = DNS_SETTING_NAMESERVER as u64;
    if v6 {
        flags |= DNS_SETTING_IPV6 as u64;
    }
    let s = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: flags,
        NameServer: PWSTR(wide.as_mut_ptr()),
        ..Default::default()
    };
    let r = unsafe { SetInterfaceDnsSettings(g, &s) };
    if r == NO_ERROR { Ok(()) } else { Err(format!("SetInterfaceDnsSettings hata {}", r.0)) }
}

fn state_path() -> std::path::PathBuf {
    data_dir().join("state.toml")
}

pub fn load_state() -> Saved {
    std::fs::read_to_string(state_path()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
}

/// Durumu diske yazar; yazılamadıysa false (ör. salt okunur klasör).
fn persist(state: &Saved) -> bool {
    if state.adapters.is_empty() {
        let _ = std::fs::remove_file(state_path());
        return true;
    }
    let Ok(t) = toml::to_string(state) else { return false };
    let _ = std::fs::create_dir_all(data_dir());
    std::fs::write(state_path(), t).is_ok()
}

/// Henüz yönlendirilmemiş etkin bağdaştırıcıları yerel vekile çevirir.
/// Bir şey değiştiyse true döner.
pub fn apply(state: &mut Saved) -> bool {
    let mut changed = false;
    for a in adapters() {
        if state.adapters.contains_key(&a.guid) {
            continue;
        }
        let (Some(v4), Some(v6)) = (get_ns(&a.guid, false), get_ns(&a.guid, true)) else { continue };
        // Önce diske yaz, sonra değiştir: arada çökerse geri yüklenebilsin.
        // Eski ayar zaten bizimkiyse (kayıp durum dosyası) otomatiğe dönülecek şekilde kaydedilir.
        let v4 = if v4 == LOCAL_V4 { String::new() } else { v4 };
        let v6 = if v6 == LOCAL_V6 { String::new() } else { v6 };
        state.adapters.insert(a.guid.clone(), (v4, v6));
        if !persist(state) {
            // Özgün ayar kaydedilemezse dokunma: geri yükleyemeyeceğimiz bir değişiklik yapmayalım.
            state.adapters.remove(&a.guid);
            let msg = format!("{} yazılamadı, DNS değiştirilmedi", state_path().display());
            state.warn_once("persist", &msg);
            continue;
        }
        // IPv4 ayarlanamazsa bağdaştırıcı yönlendirilmiş sayılmaz (bir sonraki turda yeniden denenir).
        if let Err(e) = set_ns(&a.guid, false, LOCAL_V4) {
            state.adapters.remove(&a.guid);
            persist(state);
            state.warn_once(&a.guid, &format!("{} IPv4 DNS ayarlanamadı, bu bağdaştırıcı yönlendirilmedi: {e}", a.guid));
            continue;
        }
        if let Err(e) = set_ns(&a.guid, true, LOCAL_V6) {
            state.warn_once(&format!("{}-v6", a.guid), &format!("{} IPv6 DNS ayarlanamadı: {e}", a.guid));
        }
        changed = true;
    }
    changed
}

/// Kaydedilen özgün DNS ayarlarını geri yükler. Geri yüklenemeyenler
/// durum dosyasında kalır, bir sonraki denemede tekrar denenir. Hepsi geri yüklendiyse true.
pub fn restore(state: &mut Saved) -> bool {
    let mut failed = Vec::new();
    state.adapters.retain(|guid, (v4, v6)| {
        let r4 = set_ns(guid, false, v4);
        let r6 = set_ns(guid, true, v6);
        if let Err(e) = r4.as_ref().and(r6.as_ref()) {
            failed.push((guid.clone(), e.clone()));
        }
        r4.is_err() || r6.is_err()
    });
    for (guid, e) in failed {
        state.warn_once(&format!("{guid}-geri"), &format!("{guid} geri yüklenemedi: {e}"));
    }
    persist(state);
    state.adapters.is_empty()
}

/// Bağdaştırıcının DHCP'den aldığı IPv4 DNS sunucuları (kayıt defterinden).
fn dhcp_dns(guid: &str) -> Vec<String> {
    use windows::Win32::System::Registry::*;
    use windows::core::HSTRING;
    let key = HSTRING::from(format!(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{{{guid}}}"));
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("DhcpNameServer"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    if r != NO_ERROR {
        return Vec::new();
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n]).split([' ', ',']).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Ağın kendi DNS sunucuları: yönlendirdiğimiz bağdaştırıcılar için özgün (elle girilmiş ya da
/// DHCP) ayar, diğerleri için şu anki ayar. Ağ değişince (ör. dizüstü başka Wi-Fi'da) güncellenir.
/// Hiçbiri bulunamazsa genel sunuculara düşer.
pub fn network_dns(state: &Saved) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for a in adapters() {
        let list = match state.adapters.get(&a.guid) {
            Some((v4, _)) if !v4.is_empty() => v4.split([' ', ',']).filter(|s| !s.is_empty()).map(String::from).collect(),
            Some(_) => dhcp_dns(&a.guid),
            None => a.dns_v4,
        };
        for s in list {
            if s.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| !ip.is_loopback()) && !v.contains(&s) {
                v.push(s);
            }
        }
    }
    if v.is_empty() {
        v = vec!["1.1.1.1".into(), "8.8.8.8".into()];
    }
    v
}

pub fn flush_cache() {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("ipconfig").arg("/flushdns").creation_flags(CREATE_NO_WINDOW).output();
}

/// Verilen süreç adlarından (büyük/küçük harf duyarsız) biri çalışıyor mu?
pub fn any_running(names: &[String]) -> bool {
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return false };
    let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut found = false;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) }.is_ok();
    while ok {
        let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        let exe = String::from_utf16_lossy(&e.szExeFile[..len]);
        if names.iter().any(|n| n.eq_ignore_ascii_case(&exe)) {
            found = true;
            break;
        }
        ok = unsafe { Process32NextW(snap, &mut e) }.is_ok();
    }
    unsafe {
        let _ = CloseHandle(snap);
    }
    found
}
