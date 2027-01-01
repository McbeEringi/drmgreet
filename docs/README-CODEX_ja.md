# drmgreet

drmgreet は Linux の仮想コンソール上で EGL + GBM 上の OpenGL ES 3.0 を使い、DRM/KMS に直接描画します。Fontconfig で解決したフォントから必要な字形を `ab_glyph` でラスタライズし、GPU の単色アトラスに載せて合成します。入力などで画面が変わるたび、KMS のページフリップで描画を反映します。

選択した DRM カードの利用可能な各出力に、同じログインフォームを各画面の解像度に合わせて中央表示します。表示中は DRM のホットプラグ通知で出力を更新し、VT に戻ったときにも接続状態を確認します。

起動時間を表示するには、設定テンプレート内の左下パネルのコメントを外します。

## ビルド

リポジトリのルートで実行します。ビルドには `make`、Cargo、`pkg-config`、Fontconfig と、EGL・GBM を提供する Mesa などのドライバーが必要です。Arch Linux では `mesa` と `libglvnd` を使います。実行時は `date`、`libfontconfig` とシステムフォントが必要です。

```sh
make
```

実行ファイルは `target/release/drmgreet` です。

## ターミナルで試す

Ctrl+Alt+F キーで空いている Linux の仮想コンソールへ移動し、ログインしてからリポジトリのルートで実行します。通常のデスクトップ上の端末エミュレーターや SSH には DRM 描画を出しません。起動ユーザーには対象の `/dev/dri/card*` の読み書き権限が必要で、起動時にそのカードの DRM master を取得できる必要があります。

```sh
./target/release/drmgreet --preview
```

最初の空のセッション欄で、左右矢印を使ってデモセッションを選びます。Enter でユーザー欄に進み、左右矢印で `demo` または `guest` を選んでから Enter でパスワード欄に進みます。`demo` と入力して Enter を押すと成功します。別の入力で再試行を確認できます。プレビューはデモ用のユーザーとセッションを使い、greetd への接続、実際のセッション起動、ログイン履歴の読み書きを行いません。

## Wayland 上で QEMU テスト

x86_64 Linux と Python 3.11 以降、Rust ツールチェーンが必要です。initramfs はホストのカーネルモジュールとライブラリから組み立てます。

```sh
sudo pacman -S --needed qemu-system-x86 qemu-ui-gtk qemu-hw-display-virtio-gpu qemu-hw-display-virtio-vga busybox cpio kmod fontconfig zstd tzdata mesa libglvnd python pkgconf
```

Arch Linux で `qemu-desktop` を導入済みなら QEMU 関連の４つは揃っています。Ubuntu 24.04 のパッケージ例は次のとおりです。

```sh
sudo apt install build-essential pkg-config python3 qemu-system-x86 qemu-system-gui \
  busybox-static cpio kmod fontconfig libfontconfig-dev zstd tzdata \
  libgbm-dev libegl-dev libegl-mesa0 libgl1-mesa-dri
```

Fontconfig で選べるフォントが少なくとも１つ必要です。ゲスト用には、起動中のカーネルに対応するインストール済みイメージとモジュールを使用します。

```sh
make test-qemu
```

QEMU ゲストは 2D virtio-vga 上で Mesa のソフトウェア GLES を使います。

CPU 描画を比較するには `make test-qemu GREETER_QEMU_RENDERER=cpu` を使います。CPU モードは dumb buffer で描画し、ゲストには Mesa・シェーダー・背景画像を同梱しません。実機向けの CPU 版だけをビルドする場合は `make build-cpu` を使います。出力先は `target/cpu/release/drmgreet` です。

GTK ウィンドウ内でゲストの VT1 に DRM プレビューが表示されます。矢印キーで候補や欄を変え、パスワード入力に合わせて `*` が増えることを確認できます。デモ用パスワードは `demo` です。終了後に Enter でプレビューを再実行でき、ウィンドウを閉じると VM が終了します。

QEMU デモは既定で認証応答を1000 ms遅らせるので、検証中の表示や入力の編集を確認できます。`GREETER_QEMU_AUTH_DELAY_MS` で変更でき、`0` で遅延を無効にできます。

```sh
make test-qemu GREETER_QEMU_AUTH_DELAY_MS=1500
```

QEMU で設定を試すには、KDL ファイルをゲストに渡します。KDL と同じディレクトリに `main.frag` があれば、GLES のゲストにも同梱します。

`make test-qemu` は既定で生成した `config.kdl` と `main.frag` をゲストに渡します。`--config` と `--shader` でそれぞれ別のファイルを指定できます。シェーダーは GLES モードで使われます。

```sh
make test-qemu QEMU_ARGS='--config preview.kdl --shader shaders/preview.frag'
```

`make test-qemu` はプロジェクト直下に `image.*` があれば、最初の一件をゲストの `/etc/drmgreet/image.*` に同梱します。別の画像を使うには `--image` を指定します。

```sh
make test-qemu QEMU_ARGS='--image backgrounds/preview.png'
```

デモのセッション ID は `hyprland` と `sway` です。

ゲストの時計は既定でホストの `/etc/localtime` を使います。別のタイムゾーンを試す場合は `GREETER_QEMU_TIMEZONE` に IANA 名を指定します。

```sh
make test-qemu GREETER_QEMU_TIMEZONE=Asia/Tokyo
```

Hyprland でフォーカス中の出力の解像度を使う場合は、`hyprctl` と `jq` が使える環境で専用ターゲットを実行します。

```sh
make test-qemu-hyprland
```

通常の `make test-qemu` はゲスト解像度の指定なしで起動します。明示する場合は次のように指定します。

```sh
make test-qemu GREETER_QEMU_RESOLUTION=1920x1200
```

ゲストはホストの有効な Fontconfig 設定を使います。システム設定とユーザー設定、および TOML の `font`（既定は `monospace`）の候補フォントと、ホストの Nerd Fonts を initramfs に同梱します。ホストで別のフォントや設定を試す場合は、TOML の `font` やホストの `FONTCONFIG_FILE` を変更できます。ゲストが選んだフォントは起動元のターミナルに表示されます。

VM はディスクイメージやネットワークを使わず、`target/qemu/` に生成した initramfs から起動します。ホストの greetd 設定は使いません。KVM が利用できない環境では QEMU のソフトウェアエミュレーションに切り替わります。

- QEMU を開かずに生成する場合は `make test-qemu QEMU_ARGS=--build-only`。
- 別のインストール済みカーネルを使う場合は `GREETER_QEMU_KVER` にモジュールのバージョンを指定します。カーネルイメージはモジュールディレクトリの `vmlinuz` と `/boot/vmlinuz-<バージョン>` から探します。別の場所にある場合や読み取り権限がない場合は、同じバージョンの読み取り可能なイメージを `GREETER_QEMU_KERNEL` で指定します。

## TUI 版と比較する

両方のバイナリを残すには、ブランチごとにビルド先を分けます。

```sh
git switch --detach 17ccb31
cargo build --release --target-dir target/tui
git switch main
cargo build --release --target-dir target/drm
```

同じ Linux VT で `./target/tui/release/greeter-rust --preview` と `./target/drm/release/drmgreet --preview` を順に実行できます。デモログイン後または Ctrl-C で終了します。

## greetd から起動する

ビルドしてから `/usr/bin/drmgreet` にインストールします。`make install` は必要に応じてビルドと設定テンプレートの生成を行います。

```sh
make
sudo make install
```

`make install` は `/usr/lib/tmpfiles.d/drmgreet.conf` に定義を配置します。systemd は起動時に、定義に従って `/var/cache/drmgreet` を `greeter` 所有で作成します。再起動前に適用する場合は、`greeter` アカウントがある状態で次を実行します。

```sh
sudo systemd-tmpfiles --create /usr/lib/tmpfiles.d/drmgreet.conf
```

バイナリのインストール先は `PREFIX` で、テンプレートのデータディレクトリは `DATADIR` で変更できます。パッケージング用に一時ディレクトリへ配置する場合は `DESTDIR` を指定します。

`make config.kdl` は、`--print-default-config` が標準出力に出す組み込み KDL をリポジトリ直下の `config.kdl` にそのまま保存します。`session-dirs` の指定例はコメントで含まれます。

drmgreet は `/etc/drmgreet/config.kdl` を読み込みます。ファイルや項目を省略すると既定値を使います。ファイルを読み込めない場合や設定に不備がある場合は、`${log}` に警告を出し、組み込み設定で起動します。インストールしたテンプレートを基に設定するには、初回のみ以下を実行します。

```sh
sudo install -D -m 0644 /usr/share/drmgreet/config.kdl /etc/drmgreet/config.kdl
sudoedit /etc/drmgreet/config.kdl
```

旧設定の `shader_path`、`shader_pass`、`drm_device`、`state` は無視されるため、削除できます。カスタムシェーダーは `/etc/drmgreet/main.frag` に配置してください。

drmgreet は接続済みの出力を持つ最初の利用可能な DRM カードを選択し、ログイン履歴を `/var/cache/drmgreet/state.json` に保存します。以下は `/etc/greetd/config.toml` の例です。

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/drmgreet"
user = "greeter"
```

| KDL ノード | 既定値・動作 |
| --- | --- |
| `display-padding` | 画面端とパネルの間に確保する余白。既定は `16` px。 |
| `font` | Fontconfig のパターン。既定は `monospace`。CJK や Nerd Fonts のアイコンは、字形を収録したフォントを代替候補から探します。 |
| `battery` | 電池の選択と表示設定。デバイス名を省略すると UPower の統合表示デバイスを使います。 |
| `password-mask` | パスワードと PAM の秘密入力の伏せ字。既定は `"*"`。 `"●○◐-◓"` や `"a-zA-Z0-9"` のように文字と Unicode の範囲を併記できます。範囲は両端を含み、ハイフン自体は先頭か末尾に置きます。入力1文字ごとに候補を一度選びます。`""` では入力するとプレースホルダが消え、伏せ字も表示しません。 |
| `capture` | PNG キャプチャの保存先と成功時の通知文。既定のキーは `F12`。 |
| `keybinds` | 操作ごとに割り当てるキーを指定します。全操作と既定のキーは組み込みテンプレートで確認できます。 |
| `session-dirs` | Wayland の `.desktop` を探すディレクトリの文字列引数の一覧。既定では `XDG_DATA_DIRS` 以下の各 `wayland-sessions` を探す |

省略した操作には既定のキーが使われます。指定した操作のキーは列挙したものに置き換わります。キーを省略した行はその操作の割り当てを解除します。

```kdl
keybinds {
    focus-next "Down" "Tab" "Ctrl+j"
    focus-session
    focus-user "Ctrl+u"
    focus-password "Ctrl+p"
    confirm "F3"
}
```

修飾キーには `Ctrl+`、`Alt+`、`Shift+` を使えます。文字キーの割り当てには Ctrl または Alt が必要です。同じキーを重複して割り当てると設定エラーになります。`BackTab` と `Shift+Tab` は同じキーとして扱い、端末がリピートとして報告するイベントでは `confirm` は発火しません。

F1 でシャットダウン、F2 で再起動を systemd に要求します。電源操作には greeter ユーザーの権限が使われ、失敗時は通知欄に理由を表示します。プレビューモードでは操作を通知欄に表示します。

`F12` で有効な DRM 出力のうち最初の1画面を PNG に保存します。`path` の `{}` はミリ秒単位の Unix 時刻、`notice` の `{}` は保存先のパスに展開されます。既存ファイルは上書きされません。Linux コンソールの標準キーマップでは Print Screen が Ctrl+バックスラッシュと同じ入力を送るため、どちらも `Print` として扱います。`Print` を使う場合は、VT で入力が届くことを確認してから `keybinds` の `capture` に割り当てます。

```kdl
capture path="/tmp/drmgreet-{}.png" notice="{} captured!"
```

パネルごとに `panel` ブロックを書き、その中に表示順で要素を並べます。入力欄の `session`、`user`、`password` は構成全体に一つずつ必要です。`text` は複数配置できます。

- `text "Welcome back!"` は固定文字列を表示します。
- `text "${date:%F %R}"` は libc の `strftime` でローカル時刻を整形します。秒が変わったときに再評価し、結果が変わった場合だけ再描画します。`${startup_time}` は初回 DRM 描画までのミリ秒数です。
- `text "Build: ${build}"` はバイナリのビルド日時を UTC で表示します。書式は `2026-12-31T08:05:09Z` のように秒までです。Cargo ビルド時に `SOURCE_DATE_EPOCH` が設定されていれば、その値を使います。
- `text "${keybind.shutdown} シャットダウン  ${keybind.reboot} 再起動"` は各操作に現在割り当てられているキーを表示します。複数のキーは設定順に ` / ` で区切り、未割り当ての操作は空文字になります。
- `text cmd="hostname" update=0` はシェルコマンドの標準出力を表示します。`update` は `cmd` 専用で、秒単位です。既定は1秒、`0` は一度だけ実行します。

`${battery}` や `${keybind}` と書くと、オブジェクト全体を1行ずつ `key : value` 形式で表示します。取得できない値や未割り当ての操作の行は省略します。

`battery` ブロックで電池と表示文字列を設定します。`state` に指定できる状態名は `charging`、`discharging`、`empty`、`fully-charged`、`pending-charge`、`pending-discharge`、`unknown` です。省略した状態は空文字になります。`glyph` は残量の低い順に並べます。 位置引数は複数文字でも1引数につき1段階です。`glyph pattern="▁-█"` と書くと、`password-mask` と同じ記法で範囲を展開します。展開順と重複を保持します。同じ `glyph` ノードでは位置引数と `pattern=` のどちらか一方を使います。

```kdl
battery {
    device "BAT1"
    state charging="⚡ " fully-charged="満充電 "
    glyph "󰂎" "󰁺" "󰁼" "󰁾" "󰂀" "󰂂" "󰁹"
}

// panel の中に配置
text "${battery.state}${battery.glyph} ${battery.percentage}%" visible-if="${battery.percentage}"
```

`visible-if` はテンプレートとして評価し、空文字なら項目全体を非表示にします。省略時は本文が空なら非表示です。`$${...}` は文字どおりの `${...}` を表示します。電池の情報はシステム D-Bus 経由で UPower から受け取ります。初回取得と並行して描画を開始し、UPower が使えない場合は電池の値が空になります。`device` を省略すると UPower の統合表示デバイスを使います。詳細は [テンプレート仕様](TEMPLATE_ja.md) を参照してください。

`drmgreet --debug-events` を指定すると、DRM の通知と UPower の電池更新、DRM 通知の受理・除外の判定、コネクタの再検出、映像出力の再設定、電池の取得値を標準エラー出力で確認できます。greetd では起動コマンドにオプションを追加し、`journalctl -u greetd -b -o cat` で確認します。プレビューでは `drmgreet --preview --debug-events 2> /tmp/drmgreet-events.log` で記録できます。

drmgreet は起動時と VT の再取得時に全 DRM コネクタを再プローブします。使用中のカードで `HOTPLUG=1` の変更通知を受けると、`CONNECTOR` の指定先を再プローブします。ID の指定がなければ全コネクタを再プローブします。

`position` は `center`、`left top`、`75% 25%`、`right 12px bottom 8px` などの指定を受け付けます。`width` は entry の最大幅、`padding` は entry 内の余白、`gap` は entry 同士の間隔、`radius` は entry の角丸半径、`margin` は entry の外側からパネル端までの余白です。いずれもピクセル単位です。画面が狭い場合はパネル幅を縮めます。 `width` を省略するか `width=#null` にすると、表示される entry のうち最も幅の広いものに合わせます。 `align` はパネル内の文字揃えを指定します。`left`、`center`（既定）、`right` が使えます。

![width、padding、gap、radius、margin を示すパネル寸法図](panel-layout.svg)

```kdl
display-padding 16

panel position="center" width=320 padding=4 gap=4 radius=6 margin=8 {
    notice placeholder="Welcome back!" verifying="..."
    text "${date:%F %R}"
    separator
    session
    user
    password
}

panel position="top left" align=left {
    text "${log}" wrap=#true
}

// panel position="bottom left" width=180 {
//     text "Startup: ${startup_time} ms"
// }
```

`notice` は空でも1行分の領域を確保します。`placeholder="Welcome back!"` を指定すると、通知がないときにその文言を表示します。`verifying="..."` は認証応答を待っている間に、その試行の通知がまだなければ表示する文言です。省略時はプレースホルダーを使います。通知の切り替えと、Esc でプレースホルダーに戻るときはクロスフェードします。各 `text` コマンドは最初の DRM 描画後に実行されます。環境変数 `STARTUP_TIME` はプロセス開始からその描画が完了するまでの時間を、単位を含まないミリ秒の整数で渡します。旧 `startup-time` は上の `text` と同じ動作です。

`${log}` はシェーダーのコンパイル・リンク失敗や背景画像の読み込み失敗など、動作を継続できる診断を表示します。`text "${log}"` はログが空のときに領域を取らず、その entry だけのパネルも表示されません。

`text` に `wrap=#true` を付けると、確定したパネル幅の内側で折り返します。空白を優先し、空白のない日本語や長い語は収まる文字位置で分割します。既定は `wrap=#false` です。`width=#null` または幅の省略時は、折り返す前の行幅からパネル幅を決め、画面に収まる幅を上限とします。 末尾の改行も空行として高さに反映します。

`separator` は左右の `padding` を除いた幅に水平線を引きます。既定の太さは1 px で、`separator thickness=2` のように変更できます。上下の間隔にはパネルの `gap` を使います。区切り線だけのパネルでは `width` を指定してください。線の R マスクは `max(radius - padding, thickness / 2)` を線の幅・高さの半分以内に収めて角丸にします。G の entry タグは線の矩形全体に残ります。

アニメーションの時間はミリ秒で指定します。`0` にすると、その効果は即時に切り替わります。

```kdl
animation {
    focus-ms 140
    alignment-ms 120
    selection-ms 120
    placeholder-fade-ms 120
    notice-fade-ms 120
    image-fade-ms 250
}
```

`focus-ms` は座布団、`alignment-ms` は手入力の揃え位置、`selection-ms` は候補のスライド、`placeholder-fade-ms` は、入力を空にしたときのプレースホルダーと、パスワードの検証中にマスク文字の明るさを変える時間に適用します。 `notice-fade-ms` は通知のクロスフェード時間です。

`make main.frag` は `--print-default-shader` で組み込みの UI シェーダーを出力します。`make install` で `/usr/share/drmgreet/main.frag` に配置されます。外観を変更するには、このファイルをコピーして編集します。

```sh
sudo install -D -m 0644 /usr/share/drmgreet/main.frag /etc/drmgreet/main.frag
```

drmgreet は `/etc/drmgreet/main.frag` を自動で読み込みます。GLSL ES 3.00 のシェーダーは、全画面の4頂点で `RG8` の UI テクスチャを画面に合成します。`uniform sampler2D ui_texture` のサンプリングが必要です。`uniform vec2 resolution` で画面サイズを取得できます。`texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg` で要素 ID を補間せずに読み出せます。

- `R` は字形の被覆率に明るさを掛けた値（0〜1）です。
- `G` は `int tag = int(round(ui.g * 255.0));` で復元します。上位4ビット (`tag >> 4`) が panel 番号、下位4ビット (`tag & 15`) が entry 番号です。設定順に panel は `1`–`15`、各 panel の entry は `1`–`15` を割り当てます。panel `0` は画面背景、entry `0` はパネル内の余白です。既定の区切り線は panel `1` の entry `3`、notice は panel `1` の entry `1`、ログは panel `2` の entry `1` です。パネルや entry が重なると、後から描く領域のタグが優先されます。

`uniform vec4 focus_rect` は左下を原点とするピクセル座標で、移動中のフォーカス表示の `x, y, 幅, 高さ` を渡します。`uniform float focus_radius` はその角丸半径です。パネルの角丸は G の領域に反映されます。

`uniform float time` には、プロセス起動からの経過秒数を渡します。リンク後に `time` が有効な uniform として残っていれば、drmgreet はフレームごとに合成し直します。宣言だけで使われない場合は、入力や UI アニメーションに応じて描画します。

GLES の既定シェーダーは、`/etc/drmgreet/image.*` の最初の一件を背景として読み込み、中央基準の `cover` で拡大・切り抜きします。対応形式は PNG、JPEG、WebP です。該当ファイルがないかデコードできない場合は、透過の 1×1 テクスチャと `image_resolution = vec2(0.0)` を渡します。画像を使用するカスタムシェーダーでは `uniform sampler2D image` と `uniform vec2 image_resolution` を宣言できます。テクスチャの原点は左下です。既定シェーダーでは背景のアルファに `uniform float image_fade` を掛けます。値は画像を GPU に転送してから `image-fade-ms` ミリ秒かけて 0 から 1 まで線形に変化します。0 を設定すると即時表示します。

`.desktop` から Wayland セッションの名前と `Exec` を読み、コマンドと引数を greetd に渡します。たとえば `hyprland.desktop` の `Exec=start-hyprland` で Hyprland を起動できます。標準的な引数と引用符に対応しています。状態ファイルには直近のユーザー名とユーザー別のセッション ID を記録します。 対応するセッション履歴がなければ、セッション欄は空欄で始まります。

セッション候補を選んだ状態で最初に Backspace を押すと、`uwsm start -- hyprland.desktop` のように実行ファイルと引数列が表示されます。もう一度 Backspace を押すと末尾の文字を削除します。コマンドは直接入力することもできます。空白を含む引数は `"/home/demo/my session" --debug` のように引用符で囲み、Enter や Tab で確定します。認証後に greetd が認証済みユーザーとして起動します。相対名も含めて引数はそのまま渡します。シェル展開、パイプ、リダイレクトは利用できません。展開したコマンドを確定すると、手入力コマンドとして今回のログインに使われます。確定前に Esc を押すと元のセッション候補に戻ります。

CJK と Nerd Fonts を使うには、対応するフォントをシステムに入れてください。Arch Linux では `noto-fonts-cjk` と `ttf-nerd-fonts-symbols` が候補です。Nerd Fonts の補助私用領域（BMP 外）も描画できます。

## AUR パッケージの更新

Arch Linux 上の `make aur` は `PKGBUILD` と `.SRCINFO` を生成し、`aur:greetd-drmgreet-git.git` を一時ディレクトリに clone して、変更をコミット・push します。`aur` は AUR の SSH ホスト別名です。AUR の書き込み権限と Git のコミット名義が必要です。

```sh
git fetch origin main
make aur
```

`greetd-drmgreet-git` は GitHub の `main` をビルドします。ソースのコミットが進んで `pkgver` だけが変わった場合は push を省きます。パッケージ定義に変更があり、既存の `pkgver` と同じ場合は `pkgrel` を増やします。

公開せずに生成する場合は `make aur-files` を使います。既定の出力先は `target/aur/greetd-drmgreet-git/`、初期バージョンの参照先は `origin/main` です。`AUR_DIR`、`AUR_REF`、`AUR_REMOTE` で出力先、Git 参照、公開先を指定できます。

## 操作

セッション、ユーザー、パスワードの順に、画面中央に３つの欄が並びます。空欄の名前は薄く表示され、入力すると値に置き換わります。各欄は既定で幅 320 ピクセルを上限にし、文字を中央揃えにします。上限は各パネルの `width` で変更できます。フォーカスを変えると角丸の座布団が既定では 140 ms で移動します。入力先はフォーカスが変わった時点で切り替わります。プレースホルダーや選択候補から手入力に移ると、最初の入力は即時に表示されます。その後は文字が増減すると揃え位置が滑らかに移動し、長い入力では末尾が見えるようにスクロールします。入力を空にすると、プレースホルダーは所定の位置でフェードインします。

- 上下矢印、Tab、Shift-Tab で欄を切り替えます。Ctrl-S でセッション欄に移動できます。
- セッション欄とユーザー欄では左右矢印で候補を切り替え、Enter で次の欄へ進みます。新しい候補は押した矢印の側に1文字分ずれた位置からスライドします。ユーザー欄は手入力もできます。
- ユーザーを選ぶ前でもパスワード欄に入力できます。入力はマスクされ、ユーザーとセッションが決まったあと、パスワード欄で Enter を押すと認証を開始します。フォーカスの移動や文字入力だけでは認証を開始しません。検証中もパスワードは編集でき、マスク文字は薄くなります。検証に失敗すると、現在の入力を保ったまま通常の明るさに戻り、notice にエラーメッセージを表示します。Enter で再試行できます。パスワード欄で Esc を押すと、検証中でも入力があれば消去します。Esc は通知を非表示にし、フォーカスはその場に留まります。検証は続き、次の通知が届くと表示されます。Ctrl-C で終了します。

この実装は Linux VT のキーマップで入力を受け取り、VT の切り替え時に DRM master を解放・再取得します。実際の出力と Hyprland への引き渡しには DRM デバイスが見える実機での確認が必要です。
