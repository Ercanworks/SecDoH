# SecDoH

Windows 10/11 için tek tıkla Discord erişimi. Discord'un ve eklediğin sitelerin DNS sorgularını
DNS-over-HTTPS ile şifreler, gerekirse bir DPI aşma yöntemini kurup yönetir. Diğer sitelerin
DNS'ine dokunmaz.

![SecDoH arayüzü](docs/screenshot.png)

## Kullanım

1. [Releases](../../releases) sayfasından zip'i indir, bir klasöre aç.
2. `secdoh.exe`'yi çalıştır (yönetici izni ister).
3. **Otomatik kurulum**'a bas, önerilen ayarı onayla, Discord'u yeniden başlat.

Kurduktan sonra klasörü taşıma ya da silme. Kaldırmak için **Kaldır** düğmesi yeterli: kurulan her
şey silinir, DNS ayarı kurulumdan önceki haline döner.

İmzasız olduğu için SmartScreen ya da Defender uyarı gösterebilir. Windows 11'de
**Akıllı Uygulama Denetimi** açıksa program açılmaz.

## Yöntemler

- **ByeDPI + Discord DLL** (önerilen): sürücü kurmaz, yalnızca Discord'u etkiler.
- **GoodbyeDPI**: listedeki siteler için bütün programlarda çalışır.
- **ByeDPI + ProxiFyre**: Discord'u, tarayıcıları ve eklediğin programları yönlendirir.
- **WireGuard tüneli**: Discord'u ücretsiz Cloudflare WARP'a ya da kendi profiline (ProtonVPN,
  Mullvad) sokar; IP engelinde de çalışır. Sesli sohbet tünele girmez.
- **Yalnızca DoH**: yalnızca DNS engelini aşar.

Discord DLL ve ProxiFyre seçilirse gereken dosyalar (Discord Drover, Windows Packet Filter sürücüsü)
kurulumda üreticilerinin GitHub sayfasından indirilip SHA256 ile doğrulanır. WARP kaydı, Cloudflare'in
WARP kullanım koşullarını kabul etmek demektir. WireGuard profili özel anahtarla birlikte exe'nin
yanındaki `wireguard.json` dosyasında durur; bu dosyayı kimseyle paylaşma.

## Derleme

```powershell
cargo build --release
```

## Üçüncü taraf yazılımlar

GoodbyeDPI (Apache-2.0), WinDivert (LGPL-3.0), ByeDPI (MIT), ProxiFyre (AGPL-3.0) ve ProxiFyre'ın
kütüphaneleri değiştirilmeden, kendi lisanslarıyla dağıtılır. Ayrıntılar ve kaynak kodu adresleri:
[vendor/licenses/NOTICE.txt](vendor/licenses/NOTICE.txt).

## Lisans

SecDoH'un kendi kodu [MIT](LICENSE) lisanslıdır.
