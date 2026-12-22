# Rustylight

[English](../../README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · **日本語** · [Español](README.es.md) · [Deutsch](README.de.md)

Rustylight は、リモートデスクトップとゲームのための GameStream クライアントです。[Rustyshine](https://github.com/affectman/rustyshine) と Sunshine に接続し、Windows、macOS、Linux、Android、Android TV、LG のテレビで動きます。ネットワークプロトコル、ペアリング、セッションは Rust で書かれ、1 つの Slint のランチャーがすべてのプラットフォームで使われます。

![Rustylight：前回のゲームと 2 台のコンピューターのアプリが並ぶホーム画面](../images/hero.png)

Rustyshine の基本プロファイルは、60 FPS の H.264 1920×1080 と 120 FPS の HEVC 2560×1600 で、どちらも SDR とステレオ音声です。ほかのモードはホスト、デコーダー、ディスプレイ、音声出力しだいです。

この翻訳は AI を使って作られています。修正を歓迎します。クライアントの画面は今のところ英語とロシア語だけなので、画面の名前は英語で書いています。

## ダウンロード

[Releases](https://github.com/affectman/rustylight/releases) から自分のデバイス用のファイルを取得します：

| デバイス | ファイル |
|---|---|
| Windows 11 x64 | `Rustylight-windows-x64.msi`、またはインストール不要の `Rustylight-windows-x64-portable.zip` |
| Apple Silicon の macOS 13+ | `Rustylight-macos-arm64.dmg` |
| Linux x64：SteamOS 3、Ubuntu 22.04+、Debian 12+、Fedora、Arch | `Rustylight-linux-x64.AppImage`。[Linux と Steam Deck](#linux-と-steam-deck) を参照 |
| Android と Android TV 10+ | ほとんどのスマートフォンには `arm64-v8a` の APK。多くのテレビは 32 ビットのシステムで `armeabi-v7a` が必要です（[Android TV](#android-tv) を参照）。`x86_64` はエミュレーター用です |
| webOS 22+ の LG テレビ | 開発者モードでインストールする IPK。[LG のテレビ](#lg-のテレビ)をご覧ください |

## 初めての接続

1. Rustylight を起動します。ローカルネットワークのコンピューターがホーム画面に列で並びます。VPN 越しなら **Add computer → Enter address** を選び、たとえば `192.168.1.50:47989` を入力します。
2. コンピューターのタイルで **Connect** をクリックすると、Rustylight がすぐに PIN を表示します。Rustyshine のパネルでは要求が **Home** に開くので、4 桁の数字を入力して **Confirm PIN** をクリックします。Sunshine では **PIN** タブを使います。そのあと、コンピューターの列にそのアプリが表示されます。
3. デスクトップかゲームを選びます。画質は **Stream profiles** ページで設定します：**Work**（1080p60）、**Game 120**、**Economy**、または自分の値。前回のセッションはいつもホーム画面の最初のボタンです。
4. **Alt+Enter** で Windows、macOS、Linux の全画面を切り替えます。macOS では **Ctrl+Cmd+F** も使えます。Mac でウィンドウの緑のボタンと同じように専用の Space を使うには、**Settings → Display → Stream window → macOS full screen** を選びます。**Ctrl+Alt+Shift+Q** はストリームを閉じて入力を解放します。**End the game on the host** はリモートのコンピューターのアプリを止めます。Android では画面がタッチパッドとして働き、システムのキーボードと物理コントローラーが使えます。

画面の言語はシステムの言語に従います。ロシア語、英語、ドイツ語、スペイン語、日本語、中国語（簡体字）に対応し、それ以外のシステムでは英語です。**設定** で変更できます。ロシア語と英語以外は機械翻訳です。

クライアントはホストの証明書を覚えます。Rustyshine を入れ直して証明書が変わったというメッセージが出たら、まずコンピューターを確認し、古いペアリングを削除して新しい PIN を受け取ってください。短い切断のあと、Rustylight は 60 秒間セッションの再開を試みます。それを過ぎたら、カタログからアプリを起動し直します。

確認済みのコンピューターのアドレスは、ペアリングが終わっていなくても追加した直後に保存されます。自動検出はローカルネットワークの mDNS を使います。VPN がマルチキャストを通さない場合は、アドレスを手で追加してください。

Android では、ペンのホバー、タッチ、筆圧、傾き、消しゴムがネイティブ入力に対応したホストに送られます。有線の Xbox 360、One、Series のコントローラーには **Settings → Direct Xbox control over USB** をオンにします。セッションの開始時に Android が許可を求め、終了するとシステムのドライバーがデバイスを取り戻します。

Windows と macOS では DualSense のアダプティブトリガーが使えます。Rustyshine のようにホストがゲームに仮想の DualSense を見せると、ゲームの指示どおりにトリガーが重くなります。

詳しいガイドは Rustyshine のサイトにあります：[Rustylight](https://affectman.github.io/rustyshine/ja/guides/rustylight/) と [Mac クライアント](https://affectman.github.io/rustyshine/ja/guides/mac-client/)。

テレビで音が出ない、APK の選び間違い、真っ黒な画面などは[よくある質問](https://affectman.github.io/rustyshine/ja/start/faq/)を参照してください。

## Rustyshine のホストと使う

追加の機能は **Settings → Rustyshine features** で選び、ホストがパネルで許可します。Sunshine ではストリームは標準のままです。

- **アダプティブビットレート。** クライアントは 1 秒に 2 回、パケットロス、RTT、ジッターをホストに知らせます。ホストの現在のビットレートはメトリクスに出ます。
- **共有クリップボード。** コピーしたテキストは双方向に送られます。Windows と macOS では 32 MiB までの画像も PNG で送られます。**Ctrl+Shift+Alt+V** は Sunshine 向けに、これまでどおりクリップボードをテキストとして入力します。
- **ファイル転送。** Windows では **Ctrl+Shift+Alt+B**、macOS では **Ctrl+Shift+Option+B**。256 MiB までのファイルを送るか、届いたファイルを選びます。受け取る側が転送ごとに確認し、保存先を選びます。
- **遅延の測定。** メトリクスは `Input → frame` を表示します。キーやマウスボタンを押してから、変化した最初のフレームが組み立てられるまでです。`submit` はキューとデコードを加えたものです。
- **セッションの引き継ぎ。** 別のデバイスでゲームが動いていると、タイルに **Continue here** が出ます。ホストのゲームは再起動されません。
- **ホストの画面。** **Ctrl+Shift+Alt+N** はキャプチャをホストの次のディスプレイに切り替えます。Android ではセッションメニューにあります。
- **マイク。** 設定で許可されていれば、**Ctrl+Shift+Alt+U** でマイクの送信をオン・オフします。
- **ペアリング時の QR コード。** ホストのリモートパネルがオンなら、PIN の横にそこへのリンクの QR コードが出ます。

## ショートカットとメトリクス

ストリームのウィンドウで、Mac の **Ctrl+Shift+Option+H** または Windows と Linux の **Ctrl+Shift+Alt+H** を押すと、すべてのショートカットが表示されます。**Ctrl+Shift+Option+S** または **Ctrl+Shift+Alt+S** はメトリクスを表示・非表示にします：受信・送出・表示の FPS、圧縮ビットレート、キューの待ち、FEC を含むフレームの組み立て、受信スレッドの負荷、スキップ、音声バッファー、再接続。`N/A` は、プラットフォームが実際の表示を確認しないことを意味します。

**Ctrl+Shift+Option+O** または **Ctrl+Shift+Alt+O**、コントローラーでは **Select** と **Start** を同時に 1 秒押すと、ストリームメニューが開きます：再開、指標、全画面、ホストの次の画面、マイク、ファイル転送、コンピューターでの Alt+Tab と Win キー、切断、ゲームの終了（確認あり）、Rustylight を閉じる。矢印キーか十字キーで移動し、Enter か **A** で実行、Escape か **B** で戻ります。メニューを開いている間は、コンピューターに何も送られません。

3 秒のうち 2 秒の接続が悪いと（映像パケットのロスが 3% 超、または RTT が 150 ms 超）、ストリームの上にロスと遅延の警告が出ます。

**Settings → Display** には、映像の拡大縮小（合わせる、引き伸ばす、切り取って埋める）、独自の解像度（ウルトラワイド、Mac のネイティブ解像度、5K）、独自のフレームレート（24〜240 Hz）があります。デコーダーが対応しないモードなら、クライアントは前もって HDR10、4:4:4、またはそのコーデックをやめ、何が変わったかを知らせます。

ホーム画面で文字を打つと名前でアプリを検索し、Backspace で検索語を短くし、Esc で消します。タイルのメニューは Menu キー、F10、マウスの右ボタン、ゲームパッドで開きます。

## セッションのレポート

**Settings → Diagnostics → Save session metrics to a file** をオンにしてセッションを始めます。**Open reports folder** でファイルが表示されます。Mac では `~/Library/Application Support/Rustylight/logs`、Linux では `~/.local/share/Rustylight/logs` です。セッションごとに、パラメーター、1 秒ごとの測定、イベント、まとめを含む `rustylight-*.jsonl` が書かれます。鍵、証明書、ホストのアドレス、あなたの入力は書かれません。Android では **Export latest session report** がシステムのファイル選択でファイルを保存します。

同じデバイスでセッションを Moonlight と比べる方法：[docs/measurement.md](../measurement.md)（英語）。

## Linux と Steam Deck

Linux 用のクライアントは新しく、ほかより機能が少なめです。対応するのは SDR の H.264、HEVC、AV1 で、HDR10、4:4:4、ファイル転送はありません。共有クリップボードで送れるのはテキストだけです。すべてのディストリビューションで同じ 1 つのファイルを使います。実行権限を付けて起動します：

```sh
chmod +x Rustylight-linux-x64.AppImage
./Rustylight-linux-x64.AppImage
```

動画は VA-API を通して GPU がデコードし、システムにそのドライバーがなければ CPU がデコードします。SteamOS と Arch にはドライバーが入っています。それ以外ではパッケージを入れます：

| システム | AMD | Intel | NVIDIA |
|---|---|---|---|
| Ubuntu, Debian | `mesa-va-drivers` | `intel-media-va-driver` | `nvidia-vaapi-driver` |
| Fedora | `mesa-va-drivers-freeworld`（[RPM Fusion](https://rpmfusion.org/)） | `intel-media-driver`（[RPM Fusion](https://rpmfusion.org/)） | `libva-nvidia-driver` |

Steam Deck ではデスクトップモードでこの操作をしてから、ファイルのメニューで **Add to Steam** を選びます。Rustylight はゲームモードからゲームのように起動します。

## Android TV

1. **ビルドを選びます。** 多くのテレビは 64 ビットのプロセッサーでも 32 ビットの Android で動いており、`Rustylight-android-armeabi-v7a.apk` が必要です。`arm64-v8a` のビルドは 64 ビットのシステムにしかインストールできず、それ以外では Android が **アプリはインストールされていません** と表示します。adb があれば `adb shell getprop ro.product.cpu.abilist` でシステムがわかります。先頭が `arm64-v8a` なら 64 ビットです。
2. **ファイルをテレビに入れます。** テレビの Google Play にある無料の **Downloader** アプリで `https://github.com/affectman/rustylight/releases/latest/download/Rustylight-android-armeabi-v7a.apk`（または末尾が `arm64-v8a.apk` の同じアドレス）を開きます。ファイルマネージャーと USB メモリ、または `adb install` でもかまいません。
3. Android に聞かれたら、そのアプリに不明なアプリのインストールを許可し、Rustylight を開きます。以降のバージョンは **設定 → アプリを更新** から入ります。

## LG のテレビ

LG 用のクライアントは webOS のネイティブアプリです。LG Content Store にはありません。ストアは一般の販売者からウェブアプリしか受け付けず、テレビのブラウザーは低遅延のストリームに必要な UDP ソケットを開けないためです。開発者モードでインストールします：

1. テレビで LG Content Store から **Developer Mode** をインストールし、LG の開発者アカウント（webostv.developer.lge.com で無料登録）でサインインして、**Dev Mode Status** と **Key Server** をオンにします。アプリにテレビの IP と passphrase が表示されます。
2. `pwsh -File scripts/release/build-webos.ps1` で IPK をビルドするか、リリースから取得します。ビルドは `target/webos` にできます。
3. インストールして起動します：`pwsh -File scripts/webos-deploy.ps1 -Tv <IP> -Passphrase <passphrase>`。2 回目からは `scripts/webos-deploy.ps1` だけで足ります。`-Log` でテレビのログを表示します。

PowerShell と webOS CLI を使わない場合は、[webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop) でリリースの IPK をインストールできます。IP アドレスとパスフレーズでテレビを追加し、ファイルをインストールします。

開発者モードは 1000 時間有効で、Developer Mode アプリのボタンで延長できます。期限が切れると webOS はそのモードで入れたアプリを削除するので、Rustylight を入れ直す必要があります。

リモコン：矢印キーと OK でランチャーを移動し、Magic Remote のポインターはマウスとして働き、**Back** で戻り、**赤**ボタンでタイルのメニューを開きます。セッション中は矢印キーと OK でホストのカーソルを動かしてクリックします（OK の長押しで右クリック。セッションメニューでキー操作に切り替えられます）。**Back** でセッションメニューを開きます。USB と Bluetooth のゲームパッドは振動つきでホストに送られます。映像はテレビのハードウェアデコーダー（NDL DirectMedia）に送られ、H.264 と HEVC に対応します。音声はステレオです。

## 開発

リポジトリの構成、各プラットフォームのビルド、Android の署名、チェックは[英語の README](../../README.md#for-developers) にあります。pull request の前に [CONTRIBUTING.md](../../.github/CONTRIBUTING.md) をお読みください。コミット、pull request、リリースは英語で書きます。

## ライセンス

Rustylight は [GNU General Public License v3.0 only](../../LICENSE) のもとで配布されるフリーソフトウェアです。サードパーティのコンポーネントは [THIRD-PARTY.md](../THIRD-PARTY.md) にあります。Rustylight は独立したプロジェクトで、NVIDIA、Moonlight プロジェクト、Sunshine プロジェクトとは関係ありません。

リリースの署名方法、署名を承認する人、プログラムがネットワークに送るもの：[コード署名ポリシー](https://affectman.github.io/rustyshine/ja/about/code-signing/)（Code signing policy）。
