# Rustylight

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · **Español** · [Deutsch](README.de.md)

Rustylight es un cliente GameStream para escritorio remoto y juegos. Se conecta a [Rustyshine](https://github.com/affectman/rustyshine) y a Sunshine, en Windows, macOS, Linux, Android, Android TV y televisores LG. El protocolo de red, el emparejamiento y la sesión están escritos en Rust; un mismo lanzador en Slint sirve a todas las plataformas.

![Rustylight: la pantalla de inicio con el último juego y las aplicaciones de dos equipos](../images/hero.png)

Los perfiles básicos de Rustyshine son H.264 1920×1080 a 60 FPS y HEVC 2560×1600 a 120 FPS, ambos en SDR con sonido estéreo. Otros modos dependen del host, el decodificador, la pantalla y la salida de audio.

Esta traducción se hizo con IA; las correcciones son bienvenidas. Por ahora la interfaz del cliente solo está en inglés y ruso, así que los nombres de la interfaz aparecen en inglés.

## Descarga

Descarga el archivo para tu dispositivo desde [Releases](https://github.com/affectman/rustylight/releases):

| Dispositivo | Archivo |
|---|---|
| Windows 11 x64 | `Rustylight-windows-x64.msi`, o `Rustylight-windows-x64-portable.zip` sin instalación |
| macOS 13+ en Apple Silicon | `Rustylight-macos-arm64.dmg` |
| Linux x64: SteamOS 3, Ubuntu 22.04+, Debian 12+, Fedora, Arch | `Rustylight-linux-x64.AppImage` — ver [Linux y Steam Deck](#linux-y-steam-deck) |
| Android y Android TV 10+ | El APK `arm64-v8a` para la mayoría de teléfonos; muchos televisores tienen un sistema de 32 bits y necesitan `armeabi-v7a` (ver [Android TV](#android-tv)); `x86_64` es para emuladores |
| Televisores LG con webOS 22+ | El IPK, instalado en modo de desarrollador; consulta [Televisores LG](#televisores-lg) |

## Primera conexión

1. Inicia Rustylight. Los equipos de la red local aparecen en filas en la pantalla de inicio. A través de una VPN elige **Add computer → Enter address**, por ejemplo `192.168.1.50:47989`.
2. En la tarjeta del equipo haz clic en **Connect**: Rustylight muestra un PIN al momento. En el panel de Rustyshine la solicitud se abre en **Home**: escribe los cuatro dígitos y haz clic en **Confirm PIN**. En Sunshine usa la pestaña **PIN**. Después, la fila del equipo muestra sus aplicaciones.
3. Elige el escritorio o un juego. La calidad se fija en la página **Stream profiles**: **Work** (1080p60), **Game 120**, **Economy** o tus propios valores. La última sesión es siempre el primer botón de la pantalla de inicio.
4. **Alt+Enter** alterna la pantalla completa en Windows, macOS y Linux; en macOS también funciona **Ctrl+Cmd+F**. Para un Space propio en el Mac, como el que da el botón verde de la ventana, elige **Settings → Display → Stream window → macOS full screen**. **Ctrl+Alt+Shift+Q** cierra la transmisión y libera la entrada. **End the game on the host** detiene la aplicación en el equipo remoto. En Android la pantalla funciona como un panel táctil, con el teclado del sistema y mandos físicos.

La interfaz sigue el idioma del sistema: ruso, inglés, alemán, español, japonés o chino (simplificado), e inglés en cualquier otro sistema. Puedes cambiarlo en **Ajustes**. Los idiomas distintos del ruso y el inglés son traducciones automáticas.

El cliente recuerda el certificado del host. Si reinstalaste Rustyshine y ves un mensaje de certificado cambiado, comprueba primero el equipo, después elimina el emparejamiento antiguo y obtén un PIN nuevo. Tras un corte breve, Rustylight intenta reanudar la sesión durante 60 segundos; pasado ese tiempo, inicia de nuevo la aplicación desde el catálogo.

La dirección comprobada de un equipo se guarda nada más añadirla, aunque el emparejamiento no haya terminado. El descubrimiento automático usa mDNS en la red local; si una VPN no transmite multidifusión, añade la dirección a mano.

En Android un lápiz envía el desplazamiento sin contacto, el toque, la presión, la inclinación y el borrador a hosts con entrada nativa. Para mandos Xbox 360, One y Series con cable activa **Settings → Direct Xbox control over USB**: Android pide permiso al iniciar la sesión, y el controlador del sistema recupera el dispositivo al salir.

En Windows y macOS un DualSense conserva sus gatillos adaptativos: si el host muestra a los juegos un DualSense virtual, como hace Rustyshine, los gatillos ofrecen la resistencia que pide el juego.

La guía completa está en el sitio de Rustyshine: [Rustylight](https://affectman.github.io/rustyshine/es/guides/rustylight/) y [el cliente para Mac](https://affectman.github.io/rustyshine/es/guides/mac-client/).

Sin sonido en el televisor, el APK equivocado, pantalla negra: consulta [Preguntas y respuestas](https://affectman.github.io/rustyshine/es/start/faq/).

## Con un host Rustyshine

Las funciones adicionales se eligen en **Settings → Rustyshine features** y el host las permite en su panel. Con Sunshine la transmisión sigue siendo estándar.

- **Tasa de bits adaptativa.** Dos veces por segundo el cliente informa al host de la pérdida de paquetes, el RTT y la fluctuación. La tasa de bits actual del host aparece en las métricas.
- **Portapapeles compartido.** El texto copiado va en ambos sentidos; en Windows y macOS también las imágenes de hasta 32 MiB, como PNG. **Ctrl+Shift+Alt+V** sigue escribiendo el portapapeles como texto, para Sunshine.
- **Transferencia de archivos.** **Ctrl+Shift+Alt+B** en Windows, **Ctrl+Shift+Option+B** en macOS. Ofrece un archivo de hasta 256 MiB o elige uno entrante; quien lo recibe confirma cada transferencia y elige dónde guardarla.
- **Medición de latencia.** Las métricas muestran `Input → frame`: desde la pulsación de una tecla o un botón del ratón hasta que se monta el primer fotograma cambiado. `submit` añade la cola y la decodificación.
- **Traspaso de sesión.** Si un juego se está ejecutando en otro dispositivo, la tarjeta ofrece **Continue here**; el juego no se reinicia en el host.
- **Pantalla del host.** **Ctrl+Shift+Alt+N** cambia la captura a la siguiente pantalla del host; en Android está en el menú de la sesión.
- **Micrófono.** **Ctrl+Shift+Alt+U** activa y desactiva el envío del micrófono cuando está permitido en los ajustes.
- **Código QR al emparejar.** Si el panel remoto del host está activado, junto al PIN aparece un código QR con un enlace a él.

## Atajos y métricas

En la ventana de transmisión, **Ctrl+Shift+Option+H** en el Mac o **Ctrl+Shift+Alt+H** en Windows y Linux lista todos los atajos. **Ctrl+Shift+Option+S** o **Ctrl+Shift+Alt+S** muestra y oculta las métricas: FPS de recepción, de envío y mostrados, la tasa de bits comprimida, la espera en la cola, el montaje del fotograma con FEC, la carga del hilo de recepción, los saltos, el búfer de audio y las reconexiones. `N/A` significa que la plataforma no confirma la presentación real.

**Ctrl+Shift+Option+O** o **Ctrl+Shift+Alt+O**, o **Select** y **Start** pulsados a la vez durante un segundo en un mando, abren el menú de transmisión: reanudar, métricas, pantalla completa, la siguiente pantalla del host, el micrófono, la transferencia de archivos, Alt+Tab y la tecla Win en el equipo, desconectar, cerrar el juego (pregunta antes) y cerrar Rustylight. Las flechas o la cruceta lo recorren, Enter o **A** elige y Escape o **B** vuelve atrás. Mientras está abierto, no llega nada al equipo.

Si la conexión es mala dos segundos de cada tres (más del 3 % de pérdida de paquetes de vídeo o un RTT por encima de 150 ms), aparece sobre la transmisión un aviso con la pérdida y la latencia.

**Settings → Display** tiene el escalado de la imagen (ajustar, estirar, rellenar recortando), resoluciones propias (ultrapanorámicas, resoluciones nativas del Mac, 5K) y frecuencias propias (24–240 Hz). Si el decodificador no admite un modo, el cliente renuncia de antemano a HDR10, 4:4:4 o al códec y dice qué cambió.

En la pantalla de inicio, escribir busca aplicaciones por nombre, Retroceso acorta la búsqueda y Esc la borra. El menú de una tarjeta se abre con la tecla Menú, F10, el botón derecho del ratón o un mando.

## Informes de sesión

Activa **Settings → Diagnostics → Save session metrics to a file** e inicia una sesión. **Open reports folder** muestra los archivos; en el Mac están en `~/Library/Application Support/Rustylight/logs`, y en Linux en `~/.local/share/Rustylight/logs`. Cada sesión escribe su propio `rustylight-*.jsonl` con los parámetros, mediciones por segundo, eventos y un resumen. Nunca se escriben claves, certificados, la dirección del host ni tu entrada. En Android, **Export latest session report** guarda el archivo con el selector de archivos del sistema.

Cómo comparar una sesión con Moonlight en el mismo dispositivo: [docs/measurement.md](../measurement.md) (en inglés).

## Linux y Steam Deck

El cliente para Linux es nuevo y tiene menos que los demás: H.264, HEVC y AV1 en SDR, sin HDR10, 4:4:4 ni transferencia de archivos; el portapapeles compartido solo lleva texto. Es un único archivo para todas las distribuciones. Hazlo ejecutable e inícialo:

```sh
chmod +x Rustylight-linux-x64.AppImage
./Rustylight-linux-x64.AppImage
```

El vídeo lo decodifica la tarjeta gráfica mediante VA-API, o el procesador cuando el sistema no tiene un controlador para ella. SteamOS y Arch lo incluyen. En los demás es un paquete:

| Sistema | AMD | Intel | NVIDIA |
|---|---|---|---|
| Ubuntu, Debian | `mesa-va-drivers` | `intel-media-va-driver` | `nvidia-vaapi-driver` |
| Fedora | `mesa-va-drivers-freeworld`, de [RPM Fusion](https://rpmfusion.org/) | `intel-media-driver`, de [RPM Fusion](https://rpmfusion.org/) | `libva-nvidia-driver` |

En una Steam Deck hazlo en el modo escritorio y luego elige **Añadir a Steam** en el menú del archivo: Rustylight se inicia desde el modo de juego como un juego.

## Android TV

1. **Elige la compilación.** Muchos televisores usan un Android de 32 bits incluso con un procesador de 64 bits y necesitan `Rustylight-android-armeabi-v7a.apk`. La compilación `arm64-v8a` solo se instala en un sistema de 64 bits; en otro, Android dice **No se ha instalado la aplicación**. Con adb, `adb shell getprop ro.product.cpu.abilist` indica el sistema: si `arm64-v8a` va primero, es de 64 bits.
2. **Lleva el archivo al televisor.** La app gratuita **Downloader** de Google Play en el televisor abre `https://github.com/affectman/rustylight/releases/latest/download/Rustylight-android-armeabi-v7a.apk` (o la misma dirección terminada en `arm64-v8a.apk`). También sirven una memoria USB con un gestor de archivos o `adb install`.
3. Cuando Android lo pida, permite a esa app instalar aplicaciones desconocidas y abre Rustylight. Las versiones siguientes llegan desde **Ajustes → Actualizar la aplicación**.

## Televisores LG

El cliente para LG es una aplicación nativa de webOS. No está en la LG Content Store: la tienda solo acepta aplicaciones web de vendedores normales, y el navegador del televisor no puede abrir los sockets UDP que necesita una transmisión de baja latencia. Se instala en modo de desarrollador:

1. En el televisor instala **Developer Mode** desde la LG Content Store, inicia sesión con una cuenta de desarrollador de LG (gratuita en webostv.developer.lge.com) y activa **Dev Mode Status** y **Key Server**. La aplicación muestra la IP del televisor y una passphrase.
2. Compila el IPK con `pwsh -File scripts/release/build-webos.ps1` o tómalo de una versión. La compilación queda en `target/webos`.
3. Instálalo e inícialo: `pwsh -File scripts/webos-deploy.ps1 -Tv <IP> -Passphrase <passphrase>`. Las veces siguientes basta con `scripts/webos-deploy.ps1`; `-Log` muestra el registro del televisor.

Sin PowerShell ni la CLI de webOS, [webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop) instala el IPK de una versión: añade el televisor con su dirección IP y su frase de acceso e instala el archivo.

El modo de desarrollador dura 1000 horas y se amplía con un botón de la aplicación Developer Mode. Si caduca, webOS elimina las aplicaciones instaladas en él y habrá que instalar Rustylight de nuevo.

Mando a distancia: las flechas y OK se mueven por el lanzador, el puntero del Magic Remote funciona como ratón, **Back** vuelve atrás y el botón **rojo** abre el menú de una tarjeta. En una sesión, las flechas y OK mueven el cursor del host y hacen clic (mantener OK es un clic derecho; el menú de la sesión puede pasarlos a teclas). **Back** abre el menú de la sesión. Los mandos USB y Bluetooth llegan al host con vibración. El vídeo va al decodificador por hardware del televisor (NDL DirectMedia), H.264 y HEVC; el sonido es estéreo.

## Desarrollo

La estructura del repositorio, la compilación para cada plataforma, la firma de Android y las comprobaciones están en el [README en inglés](../../README.md#for-developers). Antes de un pull request lee [CONTRIBUTING.md](../../.github/CONTRIBUTING.md): los commits, los pull requests y las versiones se escriben en inglés.

## Licencia

Rustylight es software libre bajo la [GNU General Public License v3.0 only](../../LICENSE). Los componentes de terceros están en [THIRD-PARTY.md](../THIRD-PARTY.md). Rustylight es un proyecto independiente, sin relación con NVIDIA, el proyecto Moonlight ni el proyecto Sunshine.

Cómo se firman las versiones, quién aprueba una firma y qué envían los programas por la red: [Política de firma de código](https://affectman.github.io/rustyshine/es/about/code-signing/) (Code signing policy).
