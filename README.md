# drmgreet

`main` は Linux の仮想コンソール上で DRM/KMS に直接描画します。描画は Fontconfig で解決したフォントから必要な字形だけを `ab_glyph` でラスタライズし、1 つの接続済み出力に XRGB8888 のバッファを表示します。入力などで画面が変わるたび、描画済みのバッファを KMS のページフリップで表示に反映します。背景シェーダは今回の比較対象外です。

## GLES 版の起動時間を比較する

`gles` ブランチでは、既定で EGL + GBM 上の OpenGL ES 3.0 を使います。フォントの字形は `ab_glyph` でラスタライズし、GPU の単色アトラスに載せて合成します。背景は比較用に単色です。GLES ビルドには、EGL と GBM を提供する Mesa などのドライバーが必要です。Arch Linux では通常 `mesa` が提供します。

```sh
cargo build --release --locked --target-dir target/gles
```

同じ実機の Linux VT、同じ解像度とフォントで、次の２つを順に起動します。それぞれ左下の `Startup: … ms` が、プロセスの開始から最初の DRM 描画要求が完了するまでの時間です。初回と２回目以降は分けて記録すると、初回だけのドライバー準備と定常的な差を見比べられます。

```sh
./target/gles/release/drmgreet --preview --no-gles
./target/gles/release/drmgreet --preview
```

`--no-gles` を指定すると、同じバイナリが EGL を初期化せずに CPU で描画します。greetd から使う場合は `command = "drmgreet --no-gles"` と設定します。CPU 専用バイナリは `cargo build --release --locked --no-default-features` でビルドできます。

QEMU で GLES の動作を試すには、ホストに `mesa` と `libglvnd` を入れて実行します。

```sh
make test-qemu GREETER_QEMU_RENDERER=gles
```

このモードは Mesa をゲストに同梱し、2D virtio-vga 上で **ソフトウェア実装の GLES** を使います。EGL、GBM、文字描画、KMS のページフリップを確認できます。実 GPU での起動時間は実機の VT で比較してください。引数なしの `make test-qemu` は従来の CPU 描画版を使います。

## ビルド

リポジトリのルートで実行します。ビルドには `make`、Cargo、`pkg-config` と Fontconfig が必要です。実行時は `getent`、`date`、`libfontconfig` とシステムフォントが必要です。

```sh
make
```

実行ファイルは `target/release/drmgreet` です。

## ターミナルで試す

Ctrl+Alt+F キーで空いている Linux の仮想コンソールへ移動し、ログインしてからリポジトリのルートで実行します。通常のデスクトップ上の端末エミュレーターや SSH には DRM 描画を出しません。起動ユーザーには対象の `/dev/dri/card*` の読み書き権限が必要で、起動時にそのカードの DRM master を取得できる必要があります。

```sh
./target/release/drmgreet --preview
```

ユーザー欄で左右矢印を使って `demo` または `guest` を選び、Enter でパスワード欄に進みます。`demo` と入力して Enter を押すと成功します。別の入力で再試行を確認できます。プレビューはデモ用のユーザーとセッションを使い、greetd への接続、実際のセッション起動、ログイン履歴の読み書きを行いません。

## Wayland 上で QEMU テスト

Arch Linux の x86_64 ホスト向けです。必要な追加パッケージは次のとおりです。Cargo がすでに入っている環境では、今の Rust ツールチェーンを使えます。

```sh
sudo pacman -S --needed qemu-system-x86 qemu-ui-gtk qemu-hw-display-virtio-gpu qemu-hw-display-virtio-vga mkinitcpio fontconfig zstd tzdata
```

`qemu-desktop` を導入済みなら QEMU 関連の４つは揃っています。Fontconfig で選べるフォントが少なくとも１つ必要です。ゲスト用には、起動中のカーネルに対応するインストール済みイメージとモジュールを使用します。

```sh
make test-qemu
```

GTK ウィンドウ内でゲストの VT1 に DRM プレビューが表示されます。矢印キーで候補や欄を変え、パスワード入力に合わせて `*` が増えることを確認できます。デモ用パスワードは `demo` です。終了後に Enter でプレビューを再実行でき、ウィンドウを閉じると VM が終了します。

greeter の設定は `make` の変数として指定できます。挨拶文、日時書式、デモの既定セッション、フォント指定をゲストに渡します。

```sh
make test-qemu GREETER_GREETING='おかえりなさい' GREETER_TIME_FORMAT='%F %T' \
  GREETER_DEFAULT_SESSION=sway GREETER_FONT='monospace:lang=ja'
```

デモのセッション ID は `hyprland` と `sway` です。`GREETER_STATE` と `GREETD_SOCK` はプレビューに不要です。

ゲストの時計は既定でホストの `/etc/localtime` を使います。別のタイムゾーンを試す場合は `GREETER_QEMU_TIMEZONE` に IANA 名を指定します。

```sh
make test-qemu GREETER_QEMU_TIMEZONE=Asia/Tokyo GREETER_TIME_FORMAT='%F %T %Z'
```

Hyprland では `hyprctl` と `jq` が利用できれば、フォーカス中の出力の解像度をゲストに設定し、QEMU をウィンドウで開きます。表示後に全画面が必要なら、QEMU の表示メニューから切り替えられます。解像度を明示したい場合や、ほかのコンポジタを使う場合は次のように指定します。

```sh
make test-qemu GREETER_QEMU_RESOLUTION=1920x1200
```

`GREETER_QEMU_RESOLUTION=default` を指定するか、自動取得できなかった場合は、ゲストの解像度を明示せずに QEMU を起動します。

ゲストはホストの有効な Fontconfig 設定を使います。システム設定とユーザー設定、および `GREETER_FONT`（既定は `monospace`）の候補フォントと、ホストの Nerd Fonts を initramfs に同梱します。ホストで別のフォントや設定を試す場合は、`GREETER_FONT` や `FONTCONFIG_FILE` を指定してスクリプトを実行できます。ゲストが選んだフォントは起動元のターミナルに表示されます。

VM はディスクイメージやネットワークを使わず、`target/qemu/` に生成した initramfs から起動します。ホストの greetd 設定は使いません。KVM が利用できない環境では QEMU のソフトウェアエミュレーションに切り替わります。

- QEMU を開かずに生成する場合は `make test-qemu QEMU_ARGS=--build-only`。
- 別のインストール済みカーネルを使う場合は `GREETER_QEMU_KVER` にモジュールのバージョンを指定します。カーネルイメージの場所が異なる場合は `GREETER_QEMU_KERNEL` も指定します。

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

手元のユーザーでビルドし、作成済みのバイナリを `/usr/local/bin/drmgreet` にインストールします。

```sh
make
sudo make install
```

インストール先は `PREFIX` で変更できます。パッケージング用に一時ディレクトリへ配置する場合は `DESTDIR` を指定できます。

以下は `/etc/greetd/config.toml` の例です。既存のインストールを更新するときは実行ファイル名を `drmgreet` に変更してください。既存の履歴を使う場合は `GREETER_STATE` に設定済みのパスを指定できます。状態ファイルの親ディレクトリは、専用ユーザー `greeter` が読み書きできるように用意してください。

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/env GREETER_STATE=/var/lib/drmgreet/state.json /usr/local/bin/drmgreet"
user = "greeter"
```

| 環境変数 | 既定値・動作 |
| --- | --- |
| `GREETER_DRM_DEVICE` | DRM デバイスを指定する場合のパス。例は `/dev/dri/card1`。既定では接続中の出力を持つカードを探します。 |
| `GREETER_FONT` | Fontconfig のパターン。既定は `monospace`。CJK や Nerd Fonts のアイコンは、字形を収録したフォントを代替候補から探します。 |
| `GREETER_GREETING` | `Welcome back!` |
| `GREETER_TIME_FORMAT` | `%F %R`。秒も表示する場合は `%F %T` |
| `GREETER_DEFAULT_SESSION` | `hyprland`。拡張子を除く `.desktop` ファイル名 |
| `GREETER_SESSION_DIRS` | Wayland の `.desktop` を探すディレクトリのコロン区切りリスト。既定では `XDG_DATA_DIRS` 以下の各 `wayland-sessions` を探す |
| `GREETER_STATE` | 状態ファイルのパス。既定は `$XDG_CACHE_HOME/drmgreet/state.json` または `$HOME/.cache/drmgreet/state.json`。新しいパスに履歴がなく旧名の `minimal-greeter/state.json` が存在する場合は、旧ファイルを引き続き使います。 |

`.desktop` から Wayland セッションの名前と `Exec` を読み、コマンドと引数を greetd に渡します。たとえば `hyprland.desktop` の `Exec=start-hyprland` で Hyprland を起動できます。標準的な引数と引用符に対応しています。状態ファイルには直近のユーザー名とユーザー別のセッション ID を記録します。

CJK と Nerd Fonts を使うには、対応するフォントをシステムに入れてください。Arch Linux では `noto-fonts-cjk` と `ttf-nerd-fonts-symbols` が候補です。Nerd Fonts の補助私用領域（BMP 外）も描画できます。

## 操作

セッション、ユーザー、パスワードの順に、画面中央に３つの欄が並びます。空欄の名前は薄く表示され、入力すると値に置き換わります。各欄の文字はピクセル単位で中央揃えにし、選択中の欄を `> … <` で囲みます。左右の印の外端間は通常 440 ピクセルで、長い値は文字幅に合わせて広げます。

- 上下矢印、Tab、Shift-Tab で欄を切り替えます。Ctrl-S でセッション欄に移動できます。
- セッション欄とユーザー欄では左右矢印で候補を切り替え、Enter で次の欄へ進みます。ユーザー欄は手入力もできます。
- ユーザーを選ぶ前でもパスワード欄に入力できます。入力はマスクされ、ユーザーとセッションが決まったあと、パスワード欄で Enter を押すと送信されます。失敗した場合は Enter で再試行します。Esc でユーザー欄へ戻り、Ctrl-C で終了します。

この実装は Linux VT のキーマップで入力を受け取り、VT の切り替え時に DRM master を解放・再取得します。実際の出力と Hyprland への引き渡しには DRM デバイスが見える実機での確認が必要です。
