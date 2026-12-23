# Rustylight

[English](../../README.md) · [Русский](README.ru.md) · **简体中文** · [日本語](README.ja.md) · [Español](README.es.md) · [Deutsch](README.de.md)

Rustylight 是一个用于远程桌面和游戏的 GameStream 客户端。它可以连接 [Rustyshine](https://github.com/affectman/rustyshine) 和 Sunshine，支持 Windows、macOS、Linux、Android、Android TV 和 LG 电视。网络协议、配对和会话都用 Rust 编写；同一个 Slint 启动器服务于所有平台。

![Rustylight：显示上次游戏和两台电脑应用的主屏幕](../images/hero.png)

Rustyshine 的基础配置是 60 FPS 的 H.264 1920×1080 和 120 FPS 的 HEVC 2560×1600，都是 SDR 加立体声。其他模式取决于主机、解码器、显示器和音频输出。

本译文借助 AI 完成，欢迎指正。客户端界面目前只有英语和俄语，所以下面的界面名称用英语写出。

## 下载

从 [Releases](https://github.com/affectman/rustylight/releases) 获取适合你设备的文件：

| 设备 | 文件 |
|---|---|
| Windows 11 x64 | `Rustylight-windows-x64.msi`，或免安装的 `Rustylight-windows-x64-portable.zip` |
| Apple Silicon 上的 macOS 13+ | `Rustylight-macos-arm64.dmg` |
| Linux x64：SteamOS 3、Ubuntu 22.04+、Debian 12+、Fedora、Arch | `Rustylight-linux-x64.AppImage`，见 [Linux 和 Steam Deck](#linux-和-steam-deck) |
| Android 和 Android TV 10+ | 大多数手机用 `arm64-v8a` 的 APK；很多电视是 32 位系统，需要 `armeabi-v7a`（见 [Android TV](#android-tv)）；`x86_64` 用于模拟器 |
| webOS 22+ 的 LG 电视 | IPK，在开发者模式下安装——参见 [LG 电视](#lg-电视) |

## 首次连接

1. 启动 Rustylight。局域网中的电脑会成排显示在主页上。通过 VPN 时选择 **Add computer → Enter address**，例如 `192.168.1.50:47989`。
2. 在电脑的磁贴上点击 **Connect**：Rustylight 会立即显示 PIN。在 Rustyshine 面板中，请求会出现在 **Home** 上：输入这四位数字并点击 **Confirm PIN**。在 Sunshine 中使用 **PIN** 选项卡。之后这台电脑的一行会显示它的应用。
3. 选择桌面或游戏。画质在 **Stream profiles** 页面设置：**Work**（1080p60）、**Game 120**、**Economy** 或你自己的参数。上一次会话总是主页上的第一个按钮。
4. **Alt+Enter** 在 Windows、macOS 和 Linux 上切换全屏；在 macOS 上 **Ctrl+Cmd+F** 也可以。要让 Mac 上的串流占用单独的 Space（就像窗口绿色按钮那样），选择 **Settings → Display → Stream window → macOS full screen**。**Ctrl+Alt+Shift+Q** 关闭串流并释放输入。**End the game on the host** 会停止远程电脑上的应用。在 Android 上屏幕用作触控板，并可使用系统键盘和实体手柄。

界面跟随系统语言：俄语、英语、德语、西班牙语、日语或中文（简体），其他系统显示英语。可以在 **设置** 中更改。俄语和英语以外的语言为机器翻译。

客户端会记住主机的证书。如果你重装了 Rustyshine 并看到证书已更改的提示，请先检查这台电脑，然后删除旧的配对并获取新的 PIN。短暂断线后，Rustylight 会在 60 秒内尝试恢复会话；超过这段时间后，请从目录中重新启动应用。

经过检查的电脑地址在添加后会立即保存，即使配对尚未完成。自动发现在局域网中使用 mDNS；如果 VPN 不转发多播，请手动添加地址。

在 Android 上，触控笔会把悬停、触碰、压力、倾斜和橡皮擦传给支持原生输入的主机。对于有线 Xbox 360、One 和 Series 手柄，请打开 **Settings → Direct Xbox control over USB**：会话开始时 Android 会请求权限，退出时系统驱动会重新接管设备。

在 Windows 和 macOS 上，DualSense 的自适应扳机可以使用：当主机像 Rustyshine 那样向游戏提供虚拟 DualSense 时，扳机会按游戏的要求产生阻力。

完整指南在 Rustyshine 网站上：[Rustylight](https://affectman.github.io/rustyshine/zh/guides/rustylight/) 和 [Mac 客户端](https://affectman.github.io/rustyshine/zh/guides/mac-client/)。

电视没有声音、APK 选错、黑屏等问题，参见[常见问题](https://affectman.github.io/rustyshine/zh/start/faq/)。

## 搭配 Rustyshine 主机

额外功能在 **Settings → Rustyshine features** 中选择，并由主机在其面板中允许。连接 Sunshine 时串流保持标准。

- **自适应码率。** 客户端每秒两次向主机报告丢包、RTT 和抖动。主机当前的码率显示在指标中。
- **共享剪贴板。** 复制的文本双向传输；在 Windows 和 macOS 上，最大 32 MiB 的图片也会以 PNG 传输。**Ctrl+Shift+Alt+V** 仍会把剪贴板作为文本键入，供 Sunshine 使用。
- **文件传输。** Windows 上按 **Ctrl+Shift+Alt+B**，macOS 上按 **Ctrl+Shift+Option+B**。发送最大 256 MiB 的文件或选择一个传入的文件；接收方确认每次传输并选择保存位置。
- **延迟测量。** 指标显示 `Input → frame`：从按下按键或鼠标按钮到第一个变化的帧组装完成。`submit` 再加上队列和解码。
- **会话接力。** 如果游戏正在另一台设备上运行，磁贴会提供 **Continue here**；主机上的游戏不会重启。
- **主机屏幕。** **Ctrl+Shift+Alt+N** 把捕获切换到主机的下一块显示器；在 Android 上它在会话菜单中。
- **麦克风。** 在设置中允许后，**Ctrl+Shift+Alt+U** 开启或关闭麦克风发送。
- **配对时的二维码。** 如果主机开启了远程面板，PIN 旁边会出现指向它的二维码。

## 快捷键与指标

在串流窗口中，Mac 上的 **Ctrl+Shift+Option+H** 或 Windows 和 Linux 上的 **Ctrl+Shift+Alt+H** 会列出所有串流快捷键。**Ctrl+Shift+Option+S** 或 **Ctrl+Shift+Alt+S** 显示或隐藏指标：接收、提交和显示的 FPS，压缩码率，队列等待，带 FEC 的帧组装，接收线程负载，跳帧，音频缓冲和重连。`N/A` 表示平台不确认实际显示。

按 **Ctrl+Shift+Option+O** 或 **Ctrl+Shift+Alt+O**，或在手柄上同时按住 **Select** 和 **Start** 一秒，即可打开串流菜单：继续、指标、全屏、下一个主机屏幕、麦克风、文件传输、在电脑上按 Alt+Tab 和 Win 键、断开、退出游戏（会先确认）以及关闭 Rustylight。用方向键或十字键移动，Enter 或 **A** 执行，Escape 或 **B** 返回。菜单打开时不会向电脑发送任何输入。

如果三秒中有两秒连接质量差（视频丢包超过 3% 或 RTT 超过 150 毫秒），串流上会出现显示丢包和延迟的警告。

**Settings → Display** 中有画面缩放（适应、拉伸、填充裁切）、自定义分辨率（超宽屏、Mac 原生分辨率、5K）和自定义帧率（24–240 Hz）。如果解码器不支持某种模式，客户端会提前放弃 HDR10、4:4:4 或该编解码器，并说明改了什么。

在主页上输入文字会按名称搜索应用，Backspace 缩短查询，Esc 清除查询。磁贴菜单可以用 Menu 键、F10、鼠标右键或手柄打开。

## 会话报告

打开 **Settings → Diagnostics → Save session metrics to a file** 并开始会话。**Open reports folder** 会显示这些文件；在 Mac 上位于 `~/Library/Application Support/Rustylight/logs`，在 Linux 上位于 `~/.local/share/Rustylight/logs`。每次会话都会写入自己的 `rustylight-*.jsonl`，包含参数、每秒的测量、事件和摘要。密钥、证书、主机地址和你的输入都不会写入。在 Android 上，**Export latest session report** 通过系统文件选择器保存文件。

如何在同一设备上把会话与 Moonlight 比较：[docs/measurement.md](../measurement.md)（英文）。

## Linux 和 Steam Deck

Linux 客户端是新的，功能比其他平台少：支持 SDR 的 H.264、HEVC 和 AV1，没有 HDR10、4:4:4 和文件传输；共享剪贴板只能传文本。所有发行版都用同一个文件。给它加上可执行权限并启动：

```sh
chmod +x Rustylight-linux-x64.AppImage
./Rustylight-linux-x64.AppImage
```

视频由显卡通过 VA-API 解码；如果系统没有对应的驱动，则由处理器解码。SteamOS 和 Arch 自带驱动。其他系统需要安装软件包：

| 系统 | AMD | Intel | NVIDIA |
|---|---|---|---|
| Ubuntu, Debian | `mesa-va-drivers` | `intel-media-va-driver` | `nvidia-vaapi-driver` |
| Fedora | `mesa-va-drivers-freeworld`（来自 [RPM Fusion](https://rpmfusion.org/)） | `intel-media-driver`（来自 [RPM Fusion](https://rpmfusion.org/)） | `libva-nvidia-driver` |

在 Steam Deck 上，请在桌面模式下完成这些步骤，然后在文件的菜单中选择 **Add to Steam**：之后 Rustylight 就能像游戏一样从游戏模式启动。

## Android TV

1. **选择版本。** 很多电视即使用 64 位处理器，运行的也是 32 位 Android，需要 `Rustylight-android-armeabi-v7a.apk`。`arm64-v8a` 版本只能装在 64 位系统上，否则 Android 会提示 **未安装应用**。有 adb 时，`adb shell getprop ro.product.cpu.abilist` 会列出系统：排在第一位的是 `arm64-v8a` 就是 64 位。
2. **把文件传到电视上。** 电视上 Google Play 里的免费应用 **Downloader** 可以打开 `https://github.com/affectman/rustylight/releases/latest/download/Rustylight-android-armeabi-v7a.apk`（或结尾为 `arm64-v8a.apk` 的同一地址）。也可以用 U 盘加文件管理器，或者 `adb install`。
3. Android 询问时，允许该应用安装未知应用，然后打开 Rustylight。之后的版本通过 **设置 → 更新应用** 安装。

## LG 电视

LG 客户端是一个原生 webOS 应用。LG Content Store 中没有它：商店只接受普通卖家的网页应用，而电视浏览器无法打开低延迟串流所需的 UDP 套接字。请在开发者模式下安装：

1. 在电视上从 LG Content Store 安装 **Developer Mode**，登录 LG 开发者账户（在 webostv.developer.lge.com 免费注册），并打开 **Dev Mode Status** 和 **Key Server**。应用会显示电视的 IP 和 passphrase。
2. 用 `pwsh -File scripts/release/build-webos.ps1` 构建 IPK，或从发布版本中获取。构建结果位于 `target/webos`。
3. 安装并启动：`pwsh -File scripts/webos-deploy.ps1 -Tv <IP> -Passphrase <passphrase>`。之后只需 `scripts/webos-deploy.ps1`；`-Log` 显示电视日志。

不用 PowerShell 和 webOS CLI 时，[webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop) 可以安装发布版本中的 IPK：用 IP 地址和密码短语添加电视，然后安装该文件。

开发者模式有效期为 1000 小时，可以用 Developer Mode 应用中的按钮延长。过期后 webOS 会删除在该模式下安装的应用，需要重新安装 Rustylight。

遥控器：方向键和 OK 在启动器中移动，Magic Remote 的指针用作鼠标，**Back** 返回，**红色**按钮打开磁贴菜单。在会话中，方向键和 OK 移动主机光标并点击（按住 OK 为右键；会话菜单可以把它们切换为按键）。**Back** 打开会话菜单。USB 和蓝牙手柄会连同振动一起传给主机。视频交给电视的硬件解码器（NDL DirectMedia），支持 H.264 和 HEVC；声音为立体声。

## 开发

仓库结构、各平台的构建、Android 签名和检查见[英文 README](../../README.md#for-developers)。提交 pull request 之前请阅读 [CONTRIBUTING.md](../../.github/CONTRIBUTING.md)：提交信息、pull request 和发布说明都用英语书写。

## 许可证

Rustylight 是自由软件，采用 [GNU General Public License v3.0 only](../../LICENSE) 许可证。第三方组件列在 [THIRD-PARTY.md](../THIRD-PARTY.md) 中。Rustylight 是一个独立项目，与 NVIDIA、Moonlight 项目和 Sunshine 项目没有关联。

发布版本如何签名、谁批准签名、程序通过网络发送什么——见[代码签名政策](https://affectman.github.io/rustyshine/zh/about/code-signing/)（Code signing policy）。
