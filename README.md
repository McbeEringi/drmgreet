# greetd 用の最小 TUI greeter

同じ greetd IPC と操作を使う Rust 版と Go 版です。初版は背景なしの固定 TUI です。要件は [REQUIREMENTS.md](REQUIREMENTS.md) を参照してください。

| | Rust | Go |
| --- | --- | --- |
| 端末 | Crossterm でキー入力、サイズ変更、端末モードを扱う | 標準ライブラリと `stty` で端末モードを切り替え、ANSI エスケープで描画する |
| IPC | `UnixStream` と `serde_json` | `net.UnixConn` と `encoding/json` |
| ビルド依存 | Cargo と Cargo.toml のクレート | Go 1.22 以降。外部モジュール不要 |
| 実行時のコマンド | `getent`、`date` | `getent`、`date`、`stty` |

## ビルド

このブランチのビルドはリポジトリのルートで実行します。

```sh
cargo build --release --manifest-path rust/Cargo.toml
```

実行ファイルは `rust/target/release/greeter-rust` です。Go 版は `go` ブランチにあります。

## ターミナルで試す

ビルドした実行ファイルに `--preview` を付けます。

```sh
./rust/target/release/greeter-rust --preview
```

ユーザー一覧から `demo` または `guest` を選び、パスワードに `demo` と入力すると成功します。別の入力で再試行を確認できます。Ctrl-S でセッション選択、Esc でユーザー選択、Ctrl-C で終了します。プレビューはデモ用のユーザーとセッションを使い、greetd への接続、実際のセッション起動、ログイン履歴の読み書きを行いません。

## greetd から起動する

使う方の実行ファイルを `/usr/local/bin/minimal-greeter` などに配置します。以下は `/etc/greetd/config.toml` の例です。状態ファイルの親ディレクトリは、専用ユーザー `greeter` が読み書きできるように用意してください。２版で同じ状態ファイルを使えます。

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

- メニューでは番号を入力して Enter。ユーザー名は直接入力でき、番号と区別したいときは `@` を前置します。項目が多い場合は `[` または `]` に続けて Enter でページを切り替えます。
- 認証画面では Ctrl-S でセッション選択、Esc でユーザー選択に戻ります。失敗した場合は Enter で再試行します。
- Ctrl-C で終了します。
