//! "ByeDPI + Discord DLL" modu: Discord Drover (github.com/hdrover/discord-drover) Discord'un
//! klasörüne konan version.dll ile Discord'u yerel ByeDPI vekiline yönlendirir; sürücü gerekmez.
//! Drover'ın lisansı olmadığı için exe'ye gömülmez, kurulumda yazarın sürüm sayfasından indirilip
//! SHA256 ile doğrulanır. Discord her güncellemede yeni bir app-x.y.z klasörü açtığı için servis
//! klasörleri düzenli tarar ve eksik DLL'i yeniden kopyalar.

use crate::{config, dpi};
use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;

const ZIP_URL: &str = "https://github.com/hdrover/discord-drover/releases/download/v0.9/drover-v0.9.zip";
const ZIP_SHA256: &str = "9bd4f5e27ccd0e195ea0ffc5822d3057d8aad700b44b97067ab91fdb67c861a1";
const DLL_SHA256: &str = "4ec839f1ecb25e7befb3a52d6ce521b0ec946da860002efeb527def045bd31c8";
const PACKET_SHA256: &str = "f4589c57749f956bb30538197a521d7005f8b0a8723b4707e72405e51ddac50a";
const DLL: &str = "version.dll";
const PACKET: &str = "drover-packet.bin";
const INI: &str = "drover.ini";
/// Silinemeyen (Discord açıkken yüklü) DLL bu adla devre dışı bırakılır, yeniden başlatmada silinir.
const DISABLED: &str = "version.dll.secdoh-sil";

fn sha(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn store() -> PathBuf {
    dpi::bin_dir().join("drover")
}

fn ini() -> Vec<u8> {
    format!("[drover]\r\nproxy = socks5://127.0.0.1:{}\r\n", dpi::SOCKS_PORT).into_bytes()
}

fn stored(name: &str, hash: &str) -> Option<Vec<u8>> {
    std::fs::read(store().join(name)).ok().filter(|b| sha(b) == hash)
}

/// Drover dosyalarını indirir, doğrular ve bin klasörüne açar (zaten varsa bir şey yapmaz).
pub fn prepare() -> Result<(), String> {
    if stored(DLL, DLL_SHA256).is_some() && stored(PACKET, PACKET_SHA256).is_some() {
        return Ok(());
    }
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let bytes = rt.block_on(async {
        let r = reqwest::get(ZIP_URL).await.map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?;
        r.bytes().await.map_err(|e| e.to_string())
    })?;
    if sha(&bytes) != ZIP_SHA256 {
        return Err("İndirilen Discord Drover dosyası doğrulanamadı (SHA256 uyuşmuyor)".into());
    }
    let dir = store();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("drover.zip");
    std::fs::write(&zip, &bytes).map_err(|e| e.to_string())?;
    // Windows 10'un kendi tar'ı zip açabilir; yalnızca gereken iki dosya çıkarılır.
    let st = std::process::Command::new("tar")
        .args(["-xf", &zip.display().to_string(), "-C", &dir.display().to_string(), "--strip-components=1", "drover/version.dll", "drover/drover-packet.bin"])
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&zip);
    if !st.success() || stored(DLL, DLL_SHA256).is_none() || stored(PACKET, PACKET_SHA256).is_none() {
        return Err("Discord Drover dosyaları açılamadı".into());
    }
    Ok(())
}

/// Yol bir bağlantı (junction/symlink) üzerinden başka yere gidiyor mu? SYSTEM olarak kullanıcının
/// yazabildiği klasörlere yazdığımız için, yönlendirilmiş yollara hiç dokunulmaz.
fn redirected(p: &std::path::Path) -> bool {
    match std::fs::canonicalize(p) {
        Ok(c) => !c.to_string_lossy().trim_start_matches(r"\\?\").eq_ignore_ascii_case(&p.to_string_lossy()),
        Err(_) => true,
    }
}

/// Dosya yoksa ya da sıradan bir dosyaysa true; bağlantı/özel dosyaysa false.
fn plain_file(p: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    match std::fs::symlink_metadata(p) {
        Ok(m) => m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        Err(_) => true,
    }
}

/// Bütün kullanıcıların Discord (Stable, PTB, Canary) uygulama klasörleri.
fn app_dirs() -> Vec<PathBuf> {
    let users = std::env::var("PUBLIC").ok().and_then(|p| PathBuf::from(p).parent().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from(r"C:\Users"));
    let mut out = Vec::new();
    for user in std::fs::read_dir(users).into_iter().flatten().flatten() {
        for (name, exe) in [("Discord", "Discord.exe"), ("DiscordPTB", "DiscordPTB.exe"), ("DiscordCanary", "DiscordCanary.exe")] {
            let base = user.path().join(r"AppData\Local").join(name);
            for app in std::fs::read_dir(base).into_iter().flatten().flatten() {
                let p = app.path();
                // Eski düzen app-1.0.x, yeni düzen (2026 sonu) phoenix-2.0.x; yenisinde exe adı Discord.exe olabilir
                let n = app.file_name().to_string_lossy().into_owned();
                if (n.starts_with("app-") || n.starts_with("phoenix-")) && (p.join(exe).exists() || p.join("Discord.exe").exists()) && !redirected(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Eksik ya da eski drover dosyalarını Discord klasörlerine kopyalar. Başka bir programa ait
/// version.dll'e (yanında drover.ini yoksa) dokunmaz; `warned` aynı uyarının tekrarını önler,
/// `known` bizim olduğu doğrulanan DLL'lerin boyut/zamanını tutar (her saniye yeniden özet almamak için).
pub fn sync(warned: &mut HashSet<PathBuf>, known: &mut HashMap<PathBuf, (u64, std::time::SystemTime)>) {
    let (Some(dll), Some(packet)) = (stored(DLL, DLL_SHA256), stored(PACKET, PACKET_SHA256)) else { return };
    let ini = ini();
    for dir in app_dirs() {
        let v = dir.join(DLL);
        if ![DLL, PACKET, INI].iter().all(|n| plain_file(&dir.join(n))) {
            if warned.insert(dir.clone()) {
                config::log(&format!("{} içinde bağlantı (link) dosyası var, Discord DLL modu bu klasöre uygulanmadı", dir.display()));
            }
            continue;
        }
        let stamp = std::fs::metadata(&v).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
        let ours = match stamp {
            Some(s) if known.get(&v) == Some(&s) => true,
            Some(s) if std::fs::read(&v).is_ok_and(|b| sha(&b) == DLL_SHA256) => {
                known.insert(v.clone(), s);
                true
            }
            _ => false,
        };
        let dll_ok = match stamp {
            Some(_) if ours => true,
            Some(_) if !dir.join(INI).exists() => {
                if warned.insert(dir.clone()) {
                    config::log(&format!("{} içinde başka bir programın version.dll'i var, Discord DLL modu bu klasöre uygulanmadı", dir.display()));
                }
                continue;
            }
            _ => false,
        };
        let mut wrote = Vec::new();
        for (name, data, ok) in [
            (DLL, &dll, dll_ok),
            (PACKET, &packet, std::fs::read(dir.join(PACKET)).ok().as_ref() == Some(&packet)),
            (INI, &ini, std::fs::read(dir.join(INI)).ok().as_ref() == Some(&ini)),
        ] {
            if ok {
                continue;
            }
            match std::fs::write(dir.join(name), data) {
                Ok(()) => wrote.push(name),
                Err(e) => {
                    if warned.insert(dir.join(name)) {
                        config::log(&format!("{} yazılamadı: {e}", dir.join(name).display()));
                    }
                }
            }
        }
        if wrote.contains(&DLL) {
            config::log(&format!("Discord DLL'i kopyalandı (yeni sürüm ya da ilk kurulum): {}", dir.display()));
        } else if !wrote.is_empty() {
            config::log(&format!("Discord DLL ayarı yenilendi: {}", dir.display()));
        }
    }
}

/// Bizim koyduğumuz drover dosyalarını bütün Discord klasörlerinden kaldırır. Discord açıkken
/// yüklü DLL silinemez; adı değiştirilir (Discord bir sonraki açılışta yüklemez) ve yeniden
/// başlatmada silinmek üzere işaretlenir. Böyle bir dosya kaldıysa true döner.
pub fn remove() -> bool {
    let mut locked = false;
    let ini = ini();
    for dir in app_dirs() {
        if ![DLL, PACKET, INI, DISABLED].iter().all(|n| plain_file(&dir.join(n))) {
            continue;
        }
        let v = dir.join(DLL);
        if std::fs::read(&v).is_ok_and(|b| sha(&b) == DLL_SHA256) && std::fs::remove_file(&v).is_err() {
            let d = dir.join(DISABLED);
            let _ = std::fs::remove_file(&d);
            if std::fs::rename(&v, &d).is_ok() {
                delete_on_reboot(&d);
            }
            locked = true;
        }
        if std::fs::read(dir.join(PACKET)).is_ok_and(|b| sha(&b) == PACKET_SHA256) {
            let _ = std::fs::remove_file(dir.join(PACKET));
        }
        if std::fs::read(dir.join(INI)).ok() == Some(ini.clone()) {
            let _ = std::fs::remove_file(dir.join(INI));
        }
        // Önceden devre dışı bırakılmış ve artık kilitli olmayan kopyalar (yalnızca bizimkiyse)
        if std::fs::read(dir.join(DISABLED)).is_ok_and(|b| sha(&b) == DLL_SHA256) {
            let _ = std::fs::remove_file(dir.join(DISABLED));
        }
    }
    locked
}

fn delete_on_reboot(p: &std::path::Path) {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    let _ = unsafe { MoveFileExW(&windows::core::HSTRING::from(p.as_os_str()), windows::core::PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junction_is_detected() {
        let base = std::env::temp_dir().join(format!("secdoh_jt_{}", std::process::id()));
        let real = base.join("gercek");
        let link = base.join("baglanti");
        std::fs::create_dir_all(&real).unwrap();
        let st = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
        assert!(st.status.success());
        assert!(!redirected(&real));
        assert!(redirected(&link));
        assert!(plain_file(&real.join("yok.txt")));
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&base);
    }
}
