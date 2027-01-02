# drmgreet

| 機能 | 実装 |
| --- | --- |
| 認証・セッション起動 | Unix ソケット経由で greetd に要求し、PAM の入力要求と通知を表示 |
| 入力 | libinput でキーボードイベントを読み、libxkbcommon で変換。VT 切り替えはカーネルで処理 |
| 描画 | DRM/KMS に直接出力。既定は GBM・EGL・OpenGL ES 3.0。CPU ビルドは DRM dumb buffer に描画 |
| マルチディスプレイ | 選択した DRM カード上の出力に同じフォームを表示。配置と大きさは出力ごとに計算 |
| フォント | Fontconfig で解決し、必要なグリフを `ab_glyph` でラスタライズ。GLES では単色アトラスに保持 |

## ビルド・起動

| 操作 | コマンド・配置先 |
| --- | --- |
| GLES ビルド | `make build` → `target/release/drmgreet` |
| CPU ビルド | `make build-cpu` → `target/cpu/release/drmgreet` |
| KDL テンプレート出力 | `make config.kdl`、または `drmgreet --print-default-config` で標準出力へ |
| GLSL テンプレート出力 | `make main.frag`、または `drmgreet --print-default-shader` で標準出力へ |
| インストール | `make` → `sudo make install`。既定のバイナリは `/usr/bin/drmgreet` |
| 設定・シェーダーの編集 | `/usr/share/drmgreet/` のテンプレートを `/etc/drmgreet/` にコピー |
| 履歴ディレクトリ作成 | `sudo systemd-tmpfiles --create /usr/lib/tmpfiles.d/drmgreet.conf`。所有者は `greeter` |
| パッケージ用ステージング | `DESTDIR`。配置先は `PREFIX`、`BINDIR`、`DATADIR`、`TMPFILESDIR` で指定可能 |

- ビルドには Cargo、make、pkg-config、`date`、Fontconfig、libinput、libudev、libxkbcommon、libseat の開発ファイルと XKB 配列データが必要です。GLES ビルドには EGL・GBM も必要です。
- CJK や BMP 外の Nerd Fonts アイコンも、対象グリフを含むフォントがあればフォールバックで表示できます。Arch Linux での例は `noto-fonts-cjk` と `ttf-nerd-fonts-symbols` です。
- 設定は `/etc/drmgreet/config.kdl`。ファイルがなければ組み込み設定で起動し、読込・構文・検証エラーがあれば `${log}` に記録して組み込み設定に戻ります。

### greetd

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/drmgreet"
user = "greeter"
```

### デバイスのバックエンド

| 起動指定 | 挙動 |
| --- | --- |
| 既定 | libseat が利用可能なバックエンドを選択。libseat のセッションを開けない場合は直接 VT を管理 |
| `LIBSEAT_BACKEND=logind` | logind を指定。対象 seat のアクティブな PAM セッションが必要 |
| `--seatd` | seatd を指定。greeter に seatd ソケットへの接続権限が必要 |
| `--direct` | libseat を使わず、実行ユーザーが入力・DRM デバイスを直接開く |

- greetd の PAM に `pam_systemd.so` があり、対応する logind セッションが作成される環境では、通常の `command = "/usr/bin/drmgreet"` で起動できます。
- libseat 経由では `Ctrl+Alt+F1`〜`F12` で VT 切り替えを要求します。無効化通知で入力を停止し、再取得時にコネクタを再確認します。logind 経由の VT 切り替えにはシステムの polkit ポリシーが適用されます。
- `--debug-events` で libseat の選択結果、または直接アクセスへ切り替えた理由を確認できます。
- seatd を使う場合、Arch Linux の標準サービスは `seat` グループにソケットへのアクセスを許可します。

```sh
sudo usermod -aG seat greeter
sudo systemctl enable --now seatd.service
```

### プレビュー

- 空いている Linux VT へ切り替え、`./target/release/drmgreet --preview` を実行します。実行ユーザーには対象の `/dev/dri/card*` の読み書きと DRM master の取得に加え、対象 seat のキーボードデバイスを取得できる権限が必要です。libseat が使える場合は、そのバックエンドがデバイスの取得を仲介します。
- セッションは Hyprland または Sway、ユーザーは `demo` または `guest`、パスワードは `demo` です。
- `--preview --auth-delay-ms 1500` で認証待ちを再現できます。プレビューではデモ認証を使い、実セッションや履歴を操作しません。
- 旧 TUI 版との比較は別 worktree のコミット `17ccb31` をビルドし、生成された `greeter-rust --preview` を同じ VT で実行します。

### QEMU

- x86_64 Linux ホスト、Python 3.11 以上、Rust、ホストのカーネルイメージと対応するモジュール、Fontconfig で利用可能なフォントが必要です。
- Arch Linux の依存パッケージ例

  ```sh
  sudo pacman -S --needed qemu-system-x86 qemu-ui-gtk qemu-hw-display-virtio-gpu qemu-hw-display-virtio-vga busybox cpio kmod fontconfig zstd tzdata mesa libglvnd python pkgconf libinput libxkbcommon xkeyboard-config systemd seatd
  ```

- Ubuntu 24.04 の依存パッケージ例

  ```sh
  sudo apt install build-essential pkg-config python3 qemu-system-x86 qemu-system-gui \
    busybox-static cpio kmod fontconfig libfontconfig-dev zstd tzdata \
    libgbm-dev libegl-dev libegl-mesa0 libgl1-mesa-dri libinput-dev libudev-dev \
    libxkbcommon-dev xkb-data udev libseat-dev seatd
  ```

| 目的 | コマンド・指定 |
| --- | --- |
| 起動 | `make test-qemu`。2D virtio-vga と Mesa のソフトウェア GLES |
| seatd で比較 | `make test-qemu QEMU_ARGS=--seatd`。ゲストの greeter は非特権ユーザーで実行 |
| CPU で比較 | `make test-qemu GREETER_QEMU_RENDERER=cpu` |
| ファイルを指定 | `QEMU_ARGS='--config preview.kdl --shader preview.frag --image preview.png'` |
| 解像度 | `GREETER_QEMU_RESOLUTION=1920x1200`。省略時は明示指定なし |
| タイムゾーン | `GREETER_QEMU_TIMEZONE=Asia/Tokyo`。省略時はホストの `/etc/localtime` |
| 認証待ち時間 | `GREETER_QEMU_AUTH_DELAY_MS`。既定は 1000 ms、`0` で遅延なし |
| カーネル | `GREETER_QEMU_KVER` でモジュールの版を指定。必要なら `GREETER_QEMU_KERNEL` で一致するイメージを指定 |
| initramfs の生成のみ | `make test-qemu QEMU_ARGS=--build-only`。出力は `target/qemu/drmgreet-initramfs.img` |

- Make は生成した `config.kdl` と、GLES では `main.frag` およびプロジェクト直下の最初の通常ファイル `image.*` を渡します。`GREETER_QEMU_CONFIG` を使い、シェーダーも渡す場合は `QEMU_ARGS` で `--shader` を指定します。
- ゲストは udev で入力デバイスを分類します。ホストの XKB データ、Fontconfig 設定、KDL の `font` に合う候補、インストール済みの Nerd Fonts を取り込みます。
- ゲストはディスク・ネットワークなしで起動し、KVM が利用できない場合は TCG に切り替わります。GTK ウィンドウでゲストの VT1 を表示し、終了後は Enter で再試行できます。

## 設定

| トップレベルノード | 意味・既定値 |
| --- | --- |
| `font` | Fontconfig パターン。既定は `monospace` |
| `session-dirs` | Wayland の `.desktop` ファイルを探すディレクトリ。既定は `XDG_DATA_DIRS` の各 `wayland-sessions`。環境変数が未設定なら `/usr/local/share:/usr/share` を使用 |
| `password-mask` | 既定は `"*"`。文字列と範囲を混在可能。`"●○◐-◓"` など。リテラルのハイフンは先頭か末尾。入力文字ごとに候補を選び、`""` では入力後にプレースホルダーが消えて文字は表示されない |
| `capture` | PNG の保存先と成功通知。例は `capture path="/tmp/drmgreet-{}.png" notice="{} captured!"` |
| `battery` | UPower のデバイス、状態ラベル、残量グリフ。[テンプレート仕様](TEMPLATE_ja.md)を参照 |
| `keybinds` | 操作ごとのキー割り当て。下表を参照 |
| `keyboard` | XKB 設定の上書き。例は `keyboard layout="jp" model="jp106" variant="" options=""` |
| `display-padding` | 出力端からの余白。既定は 16 px。小さい出力では縮小 |
| `idle-display-off` | キー入力がない状態が指定秒数続くと、壁紙をフェードアウトしてから全出力を消灯。既定値の 0 で無効。消灯後の最初のキー入力で復帰し、壁紙がフェードイン |
| `panel` | 位置と entry の順序。1 個以上指定した場合、組み込みのパネル一式を置換 |
| `cmd` | 名前付きコマンドの定義。`update` を省略するとキー押下でのみ実行。`update=0` は一度だけ。初回描画後に実行し、単位なしのミリ秒を `STARTUP_TIME` で渡す |
| `animation` | 各補間の時間。単位は ms |

[組み込み KDL](../src/default.kdl) に設定一式があります。`drmgreet --print-config-font PATH` は指定したファイルの有効なフォントパターンを出力します。

### パネルと entry

| プロパティ | 既定値 | 意味 |
| --- | --- | --- |
| `position` | `center` | CSS 風の位置指定。例は `"top left"`、`"75% 25%"`、`"right 12px bottom 8px"` |
| `align` | `center` | テキストの揃え。`left`、`center`、`right` |
| `width` | `#null` | entry の幅。自動幅は表示する内容の折り返し前の幅を基準とし、画面内に収める |
| `padding` | 4 px | entry 内側の余白 |
| `gap` | 4 px | entry 間の余白 |
| `radius` | 6 px | entry の角丸 |
| `margin` | 8 px | entry とパネル外縁の余白 |

![パネル寸法の図解](panel-layout.svg)

- `パネル外幅 = entry 幅 + 2 × margin`
- `テキスト幅 = max(0, entry 幅 − 2 × padding)`
- `パネル角丸の指定値 = radius + margin`。描画時は矩形寸法に合わせて制限します。
- パネル数は最大 15、各パネルは 1〜15 entry。`session`、`user`、`password` は全体で各 1 個必要です。

| entry | 挙動 |
| --- | --- |
| `session` / `user` / `password` | 入力欄。空欄ではラベルを薄く表示。長い入力値は末尾が見えるようにスクロール |
| `notice placeholder="Welcome back!" verifying="..."` | 空でも 1 行確保。認証待ちで当該試行の通知がないときは `verifying` を表示。省略時は `placeholder` を使用 |
| `text "${date:%F %R}"` | テンプレート。空の展開結果は領域を消費しない |
| `text "Host: ${cmd.hostname}"` | トップレベルの `cmd hostname update=5 { script "hostname"; }` が出力した結果を共有。`visible-if` からも参照できる |
| `separator thickness=1` | 左右の padding の間に水平線を描画。区切りだけのパネルでは幅を指定する |

- `text` の `wrap=#true` は確定した幅に収まるよう空白を優先して折り返し、必要に応じて文字境界で折り返します。既定は `#false`。末尾改行も空行として扱います。
- `visible-if` の展開結果か本文が空なら、entry を隠します。表示する entry がないパネルも隠れます。
- 区切り線の R チャネルは `r = max(radius − padding, thickness / 2)` を線の寸法の半分以下に制限した角丸マスクです。G チャネルの ID は線の矩形を覆います。

| 既定パネル | entry の順序・内容 |
| --- | --- |
| 中央（幅 320 px） | notice → 日時 → 区切り → session → user → password |
| 左上 | ログ。空なら非表示 |
| 右上 | バッテリー。残量を取得できない場合は非表示 |
| 左下 | シャットダウン・再起動・キャプチャのキー表示 |
| 右下 | プレビュー時のモード表示とビルド日時。起動時間を表示するにはコメントアウトされた `text "Startup: ${startup_time} ms"` を有効化 |

### キー操作

| 操作名 | 既定キー |
| --- | --- |
| `focus-next` / `focus-prev` | Down、Tab、Ctrl+J / Up、Shift+Tab、Ctrl+K |
| `focus-session` / `focus-user` / `focus-password` | Ctrl+S / Ctrl+U / Ctrl+P |
| `choice-prev` / `choice-next` | Left、Ctrl+H / Right、Ctrl+L |
| `confirm` | Enter |
| `backspace` / `cancel` / `quit` | Backspace / Esc / Ctrl+C |
| `cmd.shutdown` / `cmd.reboot` / `capture` | F1 / F2 / Print |

- `keybinds` で列挙したキーは、その操作の既定値を置き換えます。キーを省いた操作ノードは無効になります。重複割り当ては設定エラーです。文字キーには Ctrl または Alt が必要です。`BackTab` と `Shift+Tab` は同じ扱いです。
- F1・F2 は既定の名前付きコマンドで `systemctl` を実行します。`cmd.ID` を `keybinds` に指定し、`${keybind.cmd.ID}` で割り当てを参照できます。キー起動の失敗は notice に表示し、`confirm` を指定すると 既定で 1 秒以内の再押下が必要です。プレビューの通知は確認付きコマンドに限ります。
- 撮影対象は最初の有効な出力です。`path` の `{}` は Unix 時刻のミリ秒、`notice` の `{}` は保存先に展開します。同名ファイルは上書きしません。
- Print Screen と Pause は別の keysym として扱います。Ctrl+Backslash も独立した入力です。
- 明示した `keyboard` の設定を優先し、省略項目は systemd-localed の X11 配列設定から取得します。取得できない場合は XKB の既定値を使います。配列を明示し variant を省略した場合は、その配列の基本 variant を使います。
- VT 切り替えにはカーネルのコンソール配列を使います。VT を手放す際は libinput のデバイスを閉じます。

### ログインと履歴

| 場面 | 挙動 |
| --- | --- |
| 起動 | 最後に成功したユーザーを復元。一致するセッション履歴があれば password にフォーカス。なければ session にフォーカスしてセッション欄は空 |
| ユーザー候補 | `getpwent` から UID 1000〜60000 を列挙。名前は手入力も可能 |
| セッション候補 | Wayland の `.desktop` から `Name` と `Exec` を取得。候補上で最初の Backspace はコマンド展開、以降は文字削除 |
| 手入力のセッション | 引用符付きのコマンドを実行ファイルと引数列に分割。相対名はそのまま渡す。パイプ・リダイレクト・シェル展開は行わない |
| 確定・取消 | Enter や Tab で編集を確定。確定前の Esc は元の選択に戻す。password の Esc は下書きと notice を消し、フォーカスを維持 |
| 認証開始 | ユーザーとセッションを決め、password で Enter。ユーザー選択前でもパスワードは入力可能 |
| 認証待ち・失敗 | パスワードは薄い表示になり、編集可能。失敗時も下書きを保持し、明るさを戻す。Esc で認証要求自体は中断せず、後続の notice は表示する |
| 成功 | greetd がセッション起動を受理した後に履歴を保存し、VT を復元して終了 |

- `/var/cache/drmgreet/state.json` に最後のユーザーとユーザーごとの候補セッション ID を保存します。認証入力は保存しません。

### アニメーション

| 設定 | 既定値 | 対象 | 補間 |
| --- | ---: | --- | --- |
| `focus-ms` | 140 | フォーカスの座布団 | `s(t)` |
| `alignment-ms` | 120 | 入力中の文字の揃え位置 | `s(t)` |
| `selection-ms` | 120 | 候補を押した矢印側の 1 セル分の位置からスライド | `s(t)` |
| `placeholder-fade-ms` | 120 | 空欄のラベルと、認証待ち前後の明るさ | `s(t)` |
| `notice-fade-ms` | 120 | 通知・プレースホルダー・認証待ち表示のクロスフェード | `s(t)` |
| `image-fade-ms` | 250 | 壁紙転送後とアイドル消灯・復帰時の `image_fade` | 転送後は `t`、アイドル消灯・復帰は `s(t)` |

- `t = clamp(経過時間 / 設定時間, 0, 1)`、`s(t) = t²(3 − 2t)`。
- 既定シェーダーが壁紙のアルファに掛ける係数は `pow(image_fade, 0.2)`。設定時間を `0` にすると即時に切り替わります。
- プレースホルダーや候補から手入力へ移る最初の文字は即時表示します。入力を消したときのプレースホルダーは最終位置でフェードインします。

## GLES シェーダー

- `/etc/drmgreet/main.frag` の GLSL ES 3.00 シェーダーで、4 頂点の全画面パスを合成します。コンパイル・リンク・必須 uniform の検証に失敗すると、`${log}` に診断を追加し、組み込みシェーダーを使用します。
- `/etc/drmgreet/image.*` の最初の一致を別スレッドでデコードします。対応形式は JPEG、PNG、WebP。初回フレームは背景なしで描画し、GPU 転送後にフェードを開始します。

| uniform | 意味 |
| --- | --- |
| `sampler2D ui_texture` | 必須。リンク後に有効な RG8 UI テクスチャ |
| `vec2 resolution` | 現在の出力サイズ（px） |
| `vec4 focus_rect` | 左下原点の `(x, y, width, height)`（px） |
| `float focus_radius` | フォーカスの角丸（px） |
| `sampler2D image` / `vec2 image_resolution` | 左下原点の壁紙とその実寸。読み込めない間は透過 1×1 テクスチャと `vec2(0)` |
| `float image_fade` | 転送までは 0、転送後に 0 → 1 |
| `float time` | プロセス起動からの単調時刻（秒）。リンク後も有効なら連続合成 |
| `float battery.percentage` | 整数に丸めた 0〜100 の残量。取得できない場合は -1 |
| `int battery.status` | UPower の状態値。0 は不明または取得不可、1 は充電中、2 は放電中、3 は空、4 は満充電、5 は充電待ち、6 は放電待ち |

次の uniform 宣言を使います。リンク後にメンバーが有効なら、値の変化に応じて再合成します。

```glsl
struct Battery {
    float percentage;
    int status;
};
uniform Battery battery;
```

```glsl
vec2 ui = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg;
int tag = int(round(ui.g * 255.0));
int panel_id = tag >> 4;
int entry_id = tag & 15;
```

- R はグリフ被覆率 × 明るさ、または区切り線のマスクです。
- G の ID は設定順に 1〜15。パネル 0 は領域外、パネル内の entry 0 は余白や隙間です。重なりでは後から描画した領域が優先されます。
- 壁紙の中央 cover は `scale = max(W / w, H / h)` で計算します。既定シェーダーはパネル内でサンプル座標にピクセルごとのオフセットを加えます。

## 起動・再接続の診断

| 段階 | 挙動 |
| --- | --- |
| VT 確保 | 制御端末を raw mode にし、描画初期化前に libinput を開く。初期入力は入力デバイスに蓄積 |
| 初回描画まで | セッション・履歴・ユーザー情報を描画初期化と並行取得。初期フォーカスを決めて描画 |
| 初回描画後 | 壁紙の転送結果を反映。テンプレートがバッテリーを参照する場合、UPower は描画と並行して取得 |
| DRM 再列挙 | 起動と VT 再取得時は全コネクタ。対象カードの `HOTPLUG=1` では `CONNECTOR` の対象、未指定時は全コネクタ |

- `drmgreet --preview --debug-events 2> /tmp/drmgreet-events.log` で起動時刻、DRM イベントと modeset、UPower 更新を標準エラーに出力します。
- greetd 経由では起動コマンドに `--debug-events` を追加し、`journalctl -u greetd -b -o cat` で確認できます。

## AUR

| 操作 | 挙動 |
| --- | --- |
| `make aur-files` | `makepkg` を使い `target/aur/greetd-drmgreet-git/` に `PKGBUILD` と `.SRCINFO` を生成 |
| `git fetch origin main` → `make aur` | 生成後に `aur:greetd-drmgreet-git.git` を一時ディレクトリに clone し、必要に応じて commit・push |
| 上書き変数 | `AUR_DIR`、`AUR_REF`（既定 `origin/main`）、`AUR_REMOTE` |

- 公開には SSH の `aur` ホスト設定、AUR リポジトリへの書き込み権限、Git のコミット名義が必要です。
- パッケージは GitHub の `main` をビルドします。`pkgver` だけの変化では push を省略し、同じ `pkgver` で定義が変わると `pkgrel` を増やします。
