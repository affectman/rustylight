# Rustylight

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [Español](README.es.md) · **Deutsch**

Rustylight ist ein GameStream-Client für Remote-Desktop und Spiele. Er verbindet sich mit [Rustyshine](https://github.com/affectman/rustyshine) und mit Sunshine und läuft auf Windows, macOS, Linux, Android, Android TV und LG-Fernsehern. Netzwerkprotokoll, Kopplung und Sitzung sind in Rust geschrieben; ein gemeinsamer Slint-Launcher bedient alle Plattformen.

![Rustylight: der Startbildschirm mit dem letzten Spiel und den Apps zweier Computer](../images/hero.png)

Die Grundprofile von Rustyshine sind H.264 1920×1080 mit 60 FPS und HEVC 2560×1600 mit 120 FPS, beide in SDR mit Stereoton. Weitere Modi hängen von Host, Decoder, Bildschirm und Audioausgang ab.

Diese Übersetzung wurde mit KI erstellt; Korrekturen sind willkommen. Die Oberfläche des Clients gibt es vorerst nur auf Englisch und Russisch, deshalb stehen die Namen der Oberfläche auf Englisch.

## Download

Lade die Datei für dein Gerät unter [Releases](https://github.com/affectman/rustylight/releases) herunter:

| Gerät | Datei |
|---|---|
| Windows 11 x64 | `Rustylight-windows-x64.msi` oder `Rustylight-windows-x64-portable.zip` ohne Installation |
| macOS 13+ auf Apple Silicon | `Rustylight-macos-arm64.dmg` |
| Linux x64: SteamOS 3, Ubuntu 22.04+, Debian 12+, Fedora, Arch | `Rustylight-linux-x64.AppImage` — siehe [Linux und Steam Deck](#linux-und-steam-deck) |
| Android und Android TV 10+ | Das `arm64-v8a`-APK für die meisten Telefone; viele Fernseher haben ein 32-Bit-System und brauchen `armeabi-v7a` (siehe [Android TV](#android-tv)); `x86_64` ist für Emulatoren |
| LG-Fernseher mit webOS 22+ | Das IPK, im Entwicklermodus installiert — siehe [LG-Fernseher](#lg-fernseher) |

## Erste Verbindung

1. Starte Rustylight. Computer im lokalen Netzwerk erscheinen in Reihen auf dem Startbildschirm. Über ein VPN wähle **Add computer → Enter address**, zum Beispiel `192.168.1.50:47989`.
2. Klicke auf der Kachel des Computers auf **Connect**: Rustylight zeigt sofort eine PIN. Im Rustyshine-Panel öffnet sich die Anfrage unter **Home**: Gib die vier Ziffern ein und klicke auf **Confirm PIN**. In Sunshine nimm den Tab **PIN**. Danach zeigt die Reihe des Computers seine Apps.
3. Wähle den Desktop oder ein Spiel. Die Qualität stellst du auf der Seite **Stream profiles** ein: **Work** (1080p60), **Game 120**, **Economy** oder eigene Werte. Die letzte Sitzung ist immer die erste Schaltfläche auf dem Startbildschirm.
4. **Alt+Enter** schaltet unter Windows, macOS und Linux den Vollbildmodus um; unter macOS geht auch **Ctrl+Cmd+F**. Für einen eigenen Space auf dem Mac, wie ihn der grüne Knopf des Fensters gibt, wähle **Settings → Display → Stream window → macOS full screen**. **Ctrl+Alt+Shift+Q** schließt den Stream und gibt die Eingabe frei. **End the game on the host** beendet die App auf dem entfernten Computer. Unter Android dient der Bildschirm als Touchpad, mit der Systemtastatur und physischen Controllern.

Die Oberfläche folgt der Systemsprache: Russisch, Englisch, Deutsch, Spanisch, Japanisch oder Chinesisch (vereinfacht), auf jedem anderen System Englisch. Ändern lässt sie sich unter **Einstellungen**. Die Sprachen außer Russisch und Englisch sind maschinell übersetzt.

Der Client merkt sich das Zertifikat des Hosts. Hast du Rustyshine neu installiert und siehst eine Meldung über ein geändertes Zertifikat, prüfe zuerst den Computer, entferne dann die alte Kopplung und hol dir eine neue PIN. Nach einem kurzen Abbruch versucht Rustylight 60 Sekunden lang, die Sitzung fortzusetzen; danach startest du die App erneut aus dem Katalog.

Eine geprüfte Computeradresse wird direkt nach dem Hinzufügen gespeichert, auch wenn die Kopplung nicht abgeschlossen ist. Die automatische Suche nutzt mDNS im lokalen Netzwerk; leitet ein VPN kein Multicast weiter, füge die Adresse von Hand hinzu.

Unter Android überträgt ein Stift Schweben, Berührung, Druck, Neigung und Radierer an Hosts mit nativer Eingabe. Für kabelgebundene Xbox-360-, One- und Series-Controller schalte **Settings → Direct Xbox control over USB** ein: Android fragt beim Start der Sitzung nach der Erlaubnis, und beim Verlassen bekommt der Systemtreiber das Gerät zurück.

Unter Windows und macOS behält ein DualSense seine adaptiven Trigger: Zeigt der Host den Spielen einen virtuellen DualSense, wie Rustyshine es tut, leisten die Trigger den Widerstand, den das Spiel verlangt.

Die vollständige Anleitung steht auf der Rustyshine-Website: [Rustylight](https://affectman.github.io/rustyshine/de/guides/rustylight/) und [der Mac-Client](https://affectman.github.io/rustyshine/de/guides/mac-client/).

Kein Ton auf dem Fernseher, das falsche APK, ein schwarzer Bildschirm: siehe [Fragen und Antworten](https://affectman.github.io/rustyshine/de/start/faq/).

## Mit einem Rustyshine-Host

Zusatzfunktionen wählst du unter **Settings → Rustyshine features**, und der Host erlaubt sie in seinem Panel. Mit Sunshine bleibt der Stream Standard.

- **Adaptive Bitrate.** Zweimal pro Sekunde meldet der Client dem Host Paketverlust, RTT und Jitter. Die aktuelle Bitrate des Hosts steht in den Messwerten.
- **Gemeinsame Zwischenablage.** Kopierter Text geht in beide Richtungen; unter Windows und macOS auch Bilder bis 32 MiB als PNG. **Ctrl+Shift+Alt+V** tippt die Zwischenablage weiterhin als Text, für Sunshine.
- **Dateiübertragung.** **Ctrl+Shift+Alt+B** unter Windows, **Ctrl+Shift+Option+B** unter macOS. Biete eine Datei bis 256 MiB an oder wähle eine eingehende; der Empfänger bestätigt jede Übertragung und wählt den Speicherort.
- **Latenzmessung.** Die Messwerte zeigen `Input → frame`: vom Druck einer Taste oder Maustaste bis zum Zusammensetzen des ersten geänderten Bildes. `submit` rechnet Warteschlange und Dekodierung hinzu.
- **Sitzungsübergabe.** Läuft ein Spiel auf einem anderen Gerät, bietet die Kachel **Continue here** an; das Spiel auf dem Host startet nicht neu.
- **Host-Bildschirm.** **Ctrl+Shift+Alt+N** schaltet die Aufnahme auf den nächsten Monitor des Hosts; unter Android steht es im Sitzungsmenü.
- **Mikrofon.** **Ctrl+Shift+Alt+U** schaltet das Senden des Mikrofons ein und aus, wenn es in den Einstellungen erlaubt ist.
- **QR-Code beim Koppeln.** Ist das Remote-Panel des Hosts eingeschaltet, erscheint neben der PIN ein QR-Code mit einem Link darauf.

## Tastenkürzel und Messwerte

Im Stream-Fenster listet **Ctrl+Shift+Option+H** auf dem Mac oder **Ctrl+Shift+Alt+H** unter Windows und Linux alle Kürzel auf. **Ctrl+Shift+Option+S** oder **Ctrl+Shift+Alt+S** blendet die Messwerte ein und aus: FPS für Empfang, Übergabe und Anzeige, die komprimierte Bitrate, die Wartezeit in der Warteschlange, das Zusammensetzen des Bildes mit FEC, die Last des Empfangsthreads, Auslassungen, den Audiopuffer und Neuverbindungen. `N/A` heißt, dass die Plattform die tatsächliche Anzeige nicht bestätigt.

**Ctrl+Shift+Option+O** oder **Ctrl+Shift+Alt+O**, am Controller **Select** und **Start** eine Sekunde lang gemeinsam gedrückt, öffnen das Stream-Menü: fortsetzen, Messwerte, Vollbild, der nächste Host-Bildschirm, Mikrofon, Dateiübertragung, Alt+Tab und die Win-Taste auf dem Computer, trennen, Spiel beenden (mit Rückfrage) und Rustylight schließen. Pfeiltasten oder Steuerkreuz wählen, Enter oder **A** führt aus, Escape oder **B** geht zurück. Solange es offen ist, erreicht nichts den Computer.

Ist die Verbindung zwei von drei Sekunden schlecht (mehr als 3 % Verlust bei Videopaketen oder RTT über 150 ms), erscheint über dem Stream eine Warnung mit Verlust und Latenz.

**Settings → Display** bietet Bildskalierung (einpassen, strecken, füllen mit Beschnitt), eigene Auflösungen (Ultrawide, native Mac-Auflösungen, 5K) und eigene Bildraten (24–240 Hz). Kann der Decoder einen Modus nicht, verzichtet der Client vorab auf HDR10, 4:4:4 oder den Codec und sagt, was sich geändert hat.

Auf dem Startbildschirm sucht Tippen Apps nach Namen, Rücktaste kürzt die Suche, Esc löscht sie. Das Kachelmenü öffnet sich mit der Menütaste, F10, der rechten Maustaste oder einem Gamepad.

## Sitzungsberichte

Schalte **Settings → Diagnostics → Save session metrics to a file** ein und starte eine Sitzung. **Open reports folder** zeigt die Dateien; auf dem Mac liegen sie in `~/Library/Application Support/Rustylight/logs`, unter Linux in `~/.local/share/Rustylight/logs`. Jede Sitzung schreibt ihre eigene `rustylight-*.jsonl` mit Parametern, sekündlichen Messungen, Ereignissen und einer Zusammenfassung. Schlüssel, Zertifikate, die Host-Adresse und deine Eingaben werden nie geschrieben. Unter Android speichert **Export latest session report** die Datei über die Dateiauswahl des Systems.

Wie du eine Sitzung auf demselben Gerät mit Moonlight vergleichst: [docs/measurement.md](../measurement.md) (auf Englisch).

## Linux und Steam Deck

Der Client für Linux ist neu und kann weniger als die anderen: H.264, HEVC und AV1 in SDR, ohne HDR10, 4:4:4 und Dateiübertragung; die gemeinsame Zwischenablage überträgt nur Text. Er ist eine einzige Datei für alle Distributionen. Mache sie ausführbar und starte sie:

```sh
chmod +x Rustylight-linux-x64.AppImage
./Rustylight-linux-x64.AppImage
```

Das Video dekodiert die Grafikkarte über VA-API, oder der Prozessor, wenn das System keinen Treiber dafür hat. SteamOS und Arch bringen einen mit. Sonst ist es ein Paket:

| System | AMD | Intel | NVIDIA |
|---|---|---|---|
| Ubuntu, Debian | `mesa-va-drivers` | `intel-media-va-driver` | `nvidia-vaapi-driver` |
| Fedora | `mesa-va-drivers-freeworld`, aus [RPM Fusion](https://rpmfusion.org/) | `intel-media-driver`, aus [RPM Fusion](https://rpmfusion.org/) | `libva-nvidia-driver` |

Auf einem Steam Deck machst du das im Desktop-Modus und wählst dann im Menü der Datei **Zu Steam hinzufügen**: Rustylight startet im Spielmodus wie ein Spiel.

## Android TV

1. **Wähle den Build.** Viele Fernseher laufen selbst mit einem 64-Bit-Prozessor unter einem 32-Bit-Android und brauchen `Rustylight-android-armeabi-v7a.apk`. Der Build `arm64-v8a` lässt sich nur auf einem 64-Bit-System installieren, sonst meldet Android **App nicht installiert**. Mit adb nennt `adb shell getprop ro.product.cpu.abilist` das System: steht `arm64-v8a` vorn, ist es 64-Bit.
2. **Bring die Datei auf den Fernseher.** Die kostenlose App **Downloader** aus Google Play auf dem Fernseher öffnet `https://github.com/affectman/rustylight/releases/latest/download/Rustylight-android-armeabi-v7a.apk` (oder dieselbe Adresse mit der Endung `arm64-v8a.apk`). Ein USB-Stick mit einem Dateimanager oder `adb install` funktionieren auch.
3. Wenn Android fragt, erlaube dieser App, unbekannte Apps zu installieren, und öffne Rustylight. Spätere Versionen kommen über **Einstellungen → App aktualisieren**.

## LG-Fernseher

Der LG-Client ist eine native webOS-App. Im LG Content Store gibt es ihn nicht: Der Store nimmt von normalen Anbietern nur Web-Apps an, und der Browser des Fernsehers kann die UDP-Sockets nicht öffnen, die ein Stream mit niedriger Latenz braucht. Installiert wird er im Entwicklermodus:

1. Installiere auf dem Fernseher **Developer Mode** aus dem LG Content Store, melde dich mit einem LG-Entwicklerkonto an (kostenlos auf webostv.developer.lge.com) und schalte **Dev Mode Status** und **Key Server** ein. Die App zeigt die IP des Fernsehers und eine Passphrase.
2. Baue das IPK mit `pwsh -File scripts/release/build-webos.ps1` oder nimm es aus einer Version. Ein Build landet in `target/webos`.
3. Installiere und starte es: `pwsh -File scripts/webos-deploy.ps1 -Tv <IP> -Passphrase <passphrase>`. Danach genügt `scripts/webos-deploy.ps1`; `-Log` zeigt das Protokoll des Fernsehers.

Ohne PowerShell und die webOS-CLI installiert [webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop) das IPK aus einem Release: Füge den Fernseher mit IP-Adresse und Passphrase hinzu und installiere die Datei.

Der Entwicklermodus gilt 1000 Stunden und wird mit einer Schaltfläche in der App Developer Mode verlängert. Läuft er ab, entfernt webOS die darin installierten Apps, und Rustylight muss neu installiert werden.

Fernbedienung: Pfeiltasten und OK bewegen sich durch den Launcher, der Zeiger der Magic Remote dient als Maus, **Back** geht zurück, und die **rote** Taste öffnet das Kachelmenü. In einer Sitzung bewegen Pfeiltasten und OK den Cursor des Hosts und klicken (OK halten ist ein Rechtsklick; im Sitzungsmenü lassen sie sich auf Tasten umstellen). **Back** öffnet das Sitzungsmenü. USB- und Bluetooth-Gamepads gehen mit Vibration an den Host. Video geht an den Hardware-Decoder des Fernsehers (NDL DirectMedia), H.264 und HEVC; der Ton ist Stereo.

## Entwicklung

Aufbau des Repositorys, Builds für jede Plattform, Android-Signatur und Prüfungen stehen im [englischen README](../../README.md#for-developers). Lies vor einem Pull Request [CONTRIBUTING.md](../../.github/CONTRIBUTING.md): Commits, Pull Requests und Versionen werden auf Englisch geschrieben.

## Lizenz

Rustylight ist freie Software unter der [GNU General Public License v3.0 only](../../LICENSE). Komponenten Dritter stehen in [THIRD-PARTY.md](../THIRD-PARTY.md). Rustylight ist ein unabhängiges Projekt ohne Verbindung zu NVIDIA, dem Moonlight-Projekt oder dem Sunshine-Projekt.

Wie Versionen signiert werden, wer eine Signatur freigibt und was die Programme über das Netzwerk senden: [Richtlinie zur Codesignatur](https://affectman.github.io/rustyshine/de/about/code-signing/) (Code signing policy).
