# DODPI

[English](README.md) | **Türkçe**

İnternet sağlayıcınızın engellediği Discord'a erişmenizi sağlar, diğer tüm
trafiğe dokunmaz.

[GoodbyeDPI-Turkey](https://github.com/cagritaskn/GoodbyeDPI-Turkey) projesinden
esinlenmiştir, ancak çekirdek sürücüsü yüklemez, proxy ayarlarını değiştirmez ve
diğer programların bağlantılarına bakmaz. Bazı oyunlar, bunları yapan araçlar
açıkken çalışmayı reddeder.

## Kullanım

Windows 11, 64 bit. Windows 10'da da çalışması beklenir ancak test edilmedi.

1. `dodpi.exe` dosyasını
   [son sürüm](https://github.com/kureysalp/DODPI/releases/latest) sayfasından
   indirin. İhtiyacınız olan tek dosya budur.
2. Dosyayı açın ve **Start** düğmesine basın. Windows, hizmeti kurmak için ilk
   seferde yönetici izni ister. Sonrasında başlatmak ve durdurmak için izin
   gerekmez.
3. Discord zaten açıksa yeniden başlatın.
4. Discord'u tarayıcıda kullanıyorsanız tarayıcının Windows'un DNS ayarını
   kullandığından emin olun. Chrome'da: Ayarlar > Gizlilik ve güvenlik >
   Güvenlik > Güvenli DNS kullan; burada "İşletim sistemi varsayılanı
   (kullanılabilir olduğunda)" seçeneğini seçin ya da ayarı kapatın. Diğer
   seçeneklerde tarayıcı DODPI'yi kullanmaz.

Pencere şimdilik yalnızca İngilizce.

| Pencerede | |
| --- | --- |
| Durum | Hizmet şu anda çalışıyorsa **Active**, çalışmıyorsa **Inactive** |
| **Start** / **Stop** | Hizmeti açar veya kapatır. Pencereyi kapatabilirsiniz; hizmet çalışmaya devam eder |
| **Start with Windows** | Hizmeti bilgisayarla birlikte başlatır. Değiştirmek için yönetici izni gerekir |

Program imzalı olmadığı için Windows SmartScreen uyarı verebilir: önce "Ek bilgi",
sonra "Yine de çalıştır" seçeneğine tıklayın. İndirdiğiniz dosyayı önce kontrol
etmek isterseniz `Get-FileHash dodpi.exe` komutunun çıktısını aynı sürümdeki
`SHA256SUMS.txt` dosyasıyla karşılaştırın.

Güncellemek için yeni `dodpi.exe` dosyasını indirip açın, ardından önce **Stop**,
sonra **Start** düğmesine basın.

DODPI, Discord tarafından yapılmamıştır ve Discord ile bir bağlantısı yoktur.

### Kaldırma

Yönetici olarak açılmış bir terminalde:

```
& "$env:ProgramFiles\DODPI\dodpi-service.exe" uninstall
```

Bu komut hizmeti, DNS kuralını ve dosyalarını kaldırır.

## Discord hâlâ açılmıyorsa

* **Tarayıcıda:** yukarıdaki 4. adımı kontrol edin, ardından tarayıcıyı yeniden
  başlatın.
* **Start, bir port kullanımda olduğu için başarısız oluyorsa:** başka bir program
  `127.77.0.1` adresini ya da tüm adreslerde 443 veya 53 numaralı portu dinliyor.
* **Diğer durumlarda:** log kayıtları `C:\Program Files\DODPI\logs` klasöründedir.

## Nasıl çalışır

Hizmet çalışırken bir Windows DNS kuralı, yalnızca Discord'un alan adlarına ait
sorguları bu bilgisayardaki küçük bir aktarıcıya yönlendirir. Aktarıcı gerçek
adresi şifreli DNS üzerinden bulur ve bağlantıyı, ilk mesajı parçalara bölerek
iletir; böylece sağlayıcının filtresi adı tanıyamaz. Bağlantı Discord ile sizin
aranızda şifreli kalır; aktarıcı içeriğini okuyamaz. Sesli görüşmeler doğrudan
Discord'a gider.

Ayrıntılar, ölçümler ve bilinen sınırlamalar [docs/DESIGN.md](docs/DESIGN.md)
dosyasındadır (İngilizce).

## Derleme

Rust 1.92 veya daha yeni bir sürüm ve Visual C++ derleme araçları gerekir.

```
cargo build --release
cargo test --workspace
```

Programlar `target\release` klasöründe oluşur. Hiçbir şey kurmadan motoru denemek
için: `dodpi-service run`. Pencereyi hizmet olmadan denemek için:
`cargo run -p dodpi-gui --example mock`.

`scripts\release.ps1`, bir sürümün dosyalarını `dist` klasörüne hazırlar: hizmeti
içinde barındıran `dodpi.exe`, lisanslar ve sağlama toplamları.

`scripts\elevated-smoke.ps1` kurulu hizmeti test eder. Yönetici yetkisi gerektirir;
DODPI'yi kurar ve ardından tekrar kaldırır.

## Lisans

[MIT](LICENSE). `dodpi.exe` içindeki paketlerin kendi lisansları vardır; bunlar
her sürümle birlikte yayımlanan `THIRD-PARTY-LICENSES.txt` dosyasında listelenir.

## Sorumluluk reddi

**DODPI'yi kullanmanın riski size aittir.** Bu proje ve sahibi, yasaklanan veya
askıya alınan hesaplardan ya da programın kullanımından doğan başka herhangi bir
kayıp veya zarardan sorumlu değildir.

DODPI, GoodbyeDPI ve benzeri araçların kullandığı ve oyuncu bildirimlerinin
anti-cheat tespitleriyle ilişkilendirdiği ağ sürücüsü WinDivert'i kullanmaz. Hiçbir
sürücü yüklemez ve oyunların trafiğine dokunmaz. Bu, her oyunun onu kabul
edeceğine dair bir söz değildir: anti-cheat yazılımları neye baktıklarını
açıklamaz ve DODPI bunlarla test edilmedi. Güvende olmak için çevrimiçi oyun
oynamadan önce **Stop** düğmesine basın.
