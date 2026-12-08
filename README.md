# SecDoH

Windows 10/11 için tek tıkla Discord erişimi. Discord'un (ve istediğin sitelerin) DNS sorgularını
DNS-over-HTTPS ile şifreler, gerekirse bir DPI aşma aracını kurup yönetir. Diğer sitelerin
DNS sorguları ağının normal DNS'iyle devam eder.

Kurulum gerektirmeyen tek bir exe'dir: GoodbyeDPI, ByeDPI ve ProxiFyre içinde gelir, ayrıca bir
şey indirmen ya da bilmen gerekmez.

![SecDoH arayüzü](docs/screenshot.png)

## Kullanım

1. [Releases](../../releases) sayfasından zip'i indir, bir klasöre aç.
2. `secdoh.exe`'yi aç (yönetici izni ister).
3. Ne seçeceğini bilmiyorsan sağ üstteki **Otomatik kurulum**'a bas. Yöntemleri en hafifinden
   başlayarak bu bağlantıda dener (yalnızca DoH, Discord DLL + ByeDPI, GoodbyeDPI), çalışan ilk
   ayarı gösterir ve onaylarsan kurar. Discord'u yeniden başlat.
4. Elle seçmek istersen yöntemi seç, istersen **Yöntemi test et** ile güç seviyelerini dene,
   sonra **Kur / Güncelle**'ye bas. **Durdur** ile testi istediğin an kesebilirsin.

Kurulumdan sonra exe'nin klasörünü taşıma ya da silme: servis o exe'yi kullanır.
Kaldırmak için arayüzdeki **Kaldır** butonu ya da `Kaldir.cmd` yeterlidir; DNS ayarları eski
haline döner, kurulan her şey silinir.

## Yöntemler

Arayüzde iki seçim yapılır: **Programlar** (yalnızca Discord: DLL, ya da Discord + tarayıcılar +
eklediğin uygulamalar: ProxiFyre) ve **Engel aşma** (ByeDPI, WireGuard tüneli ya da GoodbyeDPI).
ByeDPI ve tünel iki program seçeneğiyle de birleşir. GoodbyeDPI programa göre ayıramadığı için
yalnızca sistem genelinde çalışır. DPI kartındaki **Yalnızca DoH** kutusu DPI yöntemini kapatır.

| Yöntem | Ne yapar | Kapsam |
|---|---|---|
| ByeDPI + Discord DLL (önerilen, sürücüsüz) | Discord Drover ile Discord'u ByeDPI'ye yönlendirir; Discord güncellenince DLL yeni sürüme kendiliğinden kopyalanır | Yalnızca Discord |
| GoodbyeDPI | Paket bölme ve sahte paketlerle SNI engelini aşar | Listedeki alan adları, bütün programlar |
| ByeDPI + ProxiFyre | Discord'u, tarayıcıları ve "Uygulamalar" listesine eklediğin programları (exe adıyla) yerel ByeDPI vekiline yönlendirir (Windows Packet Filter sürücüsü gerekir, gerekirse indirilir) | Discord, tarayıcılar ve eklediğin uygulamalar |
| WireGuard tüneli + Discord DLL (WARP) | Discord'u exe'nin içinde çalışan WireGuard tüneline sokar: ücretsiz Cloudflare WARP (hesapsız) ya da kendi profilin (ProtonVPN, Mullvad .conf). Sürücü yok, diğer trafik tünele girmez; IP engelinde de çalışır | Yalnızca Discord (sesli sohbet tünele girmez) |
| WireGuard tüneli + ProxiFyre | Discord'u, tarayıcıları ve eklediğin uygulamaları WireGuard tüneline sokar (Windows Packet Filter sürücüsü gerekir). Tünel yalnızca TCP taşır | Discord, tarayıcılar ve eklediğin uygulamalar (UDP doğrudan gider) |
| Yalnızca DoH | Yalnızca DNS engelini aşar | Listedeki alan adları |

**Güç** kaydırıcısı (1-6) hafif paket bölmeden sahte paketli güçlü yöntemlere kadar ayarları
değiştirir. Daha güçlü ayar bazı siteleri bozabilir; **Yöntemi test et** çalışan seviyeleri gösterir.

## Nasıl çalışır

- `127.0.0.1:53` üzerinde yerel bir DNS vekili çalışır. Listedeki alan adları (Discord ve
  eklediklerin) DoH ile çözülür; DoH çalışmazsa sorgu şifresiz DNS'e **düşmez**.
- DNS ayarlarındaki **Tüm cihaz** seçeneğiyle bilgisayarın bütün DNS sorguları DoH ile çözülür
  (yalnızca DoH sunucusunun kendi adı normal DNS'e gider). DPI yöntemi yine listedeki sitelere uygulanır.
- Yalnızca internete çıkan ağ bağdaştırıcılarının DNS'i vekile çevrilir; özgün ayar kaydedilir ve
  servis durunca, çökünce ya da kaldırılınca geri yüklenir.
- WireGuard yönteminde profil exe'nin yanındaki `wireguard.json` dosyasında durur (özel anahtar içerir,
  kimseyle paylaşma). Profil yoksa **Kur** ücretsiz bir Cloudflare WARP kaydı alır; bu, Cloudflare'in
  WARP kullanım koşullarını kabul etmek demektir. Kendi `.conf` dosyanı butonla ya da pencereye
  sürükleyerek yükleyebilirsin.
- Servis çökerse Windows onu birkaç saniyede yeniden başlatır; DPI araçları servisle birlikte kapanır.
- Ayar, günlük ve durum dosyaları exe'nin yanında tutulur (taşınabilir).

## Derleme

```powershell
cargo build --release
```

Rust 2024 sürümü gerekir. Proje klasörünün yolu uzunsa Windows'un 260 karakter sınırı yüzünden
derleme hata verebilir; o zaman `CARGO_TARGET_DIR`'i kısa bir klasöre yönlendir.

Komut satırı: `secdoh install | uninstall | probe [--all] | run | test-proxy [port]`.

## Üçüncü taraf yazılımlar

`vendor/` klasöründeki programlar değiştirilmeden, kendi lisanslarıyla dağıtılır:
GoodbyeDPI (Apache-2.0), WinDivert (LGPL-3.0), ByeDPI (MIT), ProxiFyre (AGPL-3.0) ve
ProxiFyre'ın kütüphaneleri. Ayrıntılar ve kaynak kodu adresleri:
[vendor/licenses/NOTICE.txt](vendor/licenses/NOTICE.txt).

Windows Packet Filter sürücüsü ve Discord Drover SecDoH ile dağıtılmaz; yalnızca o yöntem
seçilirse kurulum sırasında üreticisinin GitHub sayfasından indirilip SHA256 ile doğrulanır.

## Lisans

SecDoH'un kendi kodu [MIT](LICENSE) lisanslıdır.
