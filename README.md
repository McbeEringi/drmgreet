# greetd 用の最小 TUI greeter

Rust で実装した greetd 用の TUI greeter です。初版は背景なしの固定 TUI です。要件は [REQUIREMENTS.md](REQUIREMENTS.md) を参照してください。

## ビルド

このブランチのビルドはリポジトリのルートで実行します。

```sh
cargo build --release --manifest-path rust/Cargo.toml
```

実行ファイルは `rust/target/release/greeter-rust` です。比較用の Go 版は `go` ブランチにあります。

## ターミナルで試す

ビルドした実行ファイルに `--preview` を付けます。

```sh
./rust/target/release/greeter-rust --preview
```

ユーザー欄で上下矢印を使って `demo` または `guest` を選び、Enter でパスワード欄に進みます。`demo` と入力して Enter を押すと成功します。別の入力で再試行を確認できます。プレビューはデモ用のユーザーとセッションを使い、greetd への接続、実際のセッション起動、ログイン履歴の読み書きを行いません。

## greetd から起動する

実行ファイルを `/usr/local/bin/minimal-greeter` などに配置します。以下は `/etc/greetd/config.toml` の例です。状態ファイルの親ディレクトリは、専用ユーザー `greeter` が読み書きできるように用意してください。

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/env GREETER_STATE=/var/lib/minimal-greeter/state.json /usr/local/bin/minimal-greeter"
user = "greeter"
```

| 環境変数 | 既定値・動作 |
| --- | --- |
| `GREETER_GREETING` | `Welcome back!` |
| `GREETER_TIME_FORMAT` | `%F %R`。秒も表示する場合は `%F %T` |
| `GREETER_DEFAULT_SESSION` | `hyprland`。拡張子を除く `.desktop` ファイル名 |
| `GREETER_SESSION_DIRS` | Wayland の `.desktop` を探すディレクトリのコロン区切りリスト。既定では `XDG_DATA_DIRS` 以下の各 `wayland-sessions` を探す |
| `GREETER_STATE` | 状態ファイルのパス。既定は `$XDG_CACHE_HOME/minimal-greeter/state.json` または `$HOME/.cache/minimal-greeter/state.json` |

`.desktop` から Wayland セッションの名前と `Exec` を読み、コマンドと引数を greetd に渡します。たとえば `hyprland.desktop` の `Exec=start-hyprland` で Hyprland を起動できます。標準的な引数と引用符に対応しています。状態ファイルには直近のユーザー名とユーザー別のセッション ID を記録します。

## 操作

セッション、ユーザー、パスワードの順に、画面中央に３つの欄が並びます。`>` が現在の欄です。

- 左右矢印、Tab、Shift-Tab で欄を切り替えます。Ctrl-S でセッション欄に移動できます。
- セッション欄とユーザー欄では上下矢印で候補を切り替え、Enter で次の欄へ進みます。ユーザー欄は手入力もできます。
- パスワード欄では Enter で認証を送信します。失敗した場合は Enter で再試行します。Esc でユーザー欄へ戻り、Ctrl-C で終了します。
