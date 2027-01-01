# drmgreet の要件と実装状況

## ログイン

| 要件 | 現行実装 |
| --- | --- |
| greetd と連携してログイン | 専用アカウントと VT を greetd 側で指定。Unix ソケット経由で PAM の入力要求、通知、セッション開始を処理 |
| ユーザー選択と手入力 | `getpwent` で UID 1000〜60000 を列挙。候補の切り替えと手入力に対応 |
| セッション選択と手入力 | Wayland の `.desktop` を列挙。選択肢からコマンド引数を展開でき、コマンドの直接入力も可能 |
| ログイン履歴 | 最後のユーザーとユーザーごとの候補セッション ID を保存。対応する履歴があれば password、なければ session に初期フォーカス |
| 意図したときだけ認証 | password で Enter を押して送信。ユーザー選択前や認証待ち中もパスワード入力を編集可能 |
| 秘密情報の扱い | パスワードと PAM の秘密入力を伏せ字にし、履歴には保存しない。失敗時は下書きを維持。Esc で下書きを消去 |
| セッションへの引き渡し | greetd が起動を受理したら VT を復元して終了。自動ログインは必要に応じて greetd 側で設定 |

## 表示・操作

| 要件 | 現行実装 |
| --- | --- |
| 中央のログインフォーム | セッション、ユーザー、パスワードを縦に並べ、空欄にはラベルを薄く表示 |
| キーボード操作 | 上下・Tab でフォーカス移動、左右で候補切り替え。KDL でキー変更が可能 |
| 挨拶、日時、通知、エラー | notice のプレースホルダー、日時テンプレート、PAM 通知、ログ用 text |
| レイアウトのカスタマイズ | KDL の複数パネルと entry。位置、幅、揃え、余白、区切り、文字の折り返しに対応 |
| 動的なテキスト | テンプレートとシェルコマンドの標準出力。表示条件もテンプレートで指定可能 |
| バッテリー | UPower のデバイス、状態ラベル、整数化した残量、残量グリフに対応 |
| 背景 | `/etc/drmgreet/image.*` の JPEG・PNG・WebP を非同期に読み込み。GLES のカスタムシェーダーから利用可能 |
| GPU の描画表現 | RG8 UI マスクと背景テクスチャを GLSL で合成。フォーカス、壁紙フェード、単調時刻を uniform で公開 |
| 複数出力 | 1 枚の DRM カードに接続された出力を扱い、DRM hotplug と VT 再取得時に更新 |
| 補助操作 | シャットダウン F1、再起動 F2、PNG キャプチャ Print が既定。撮影先と成功通知を変更可能 |

## 当初の設定からの対応

| Ly / tuigreet 側の設定 | drmgreet での対応 |
| --- | --- |
| `--user-menu -r --remember-user-session` | ユーザー候補とユーザーごとのセッション履歴 |
| `--asterisks`、`default_input=password` | `password-mask "*"`。一致するセッション履歴があれば password にフォーカス |
| `-g 'Welcome back!'` | `notice placeholder="Welcome back!"` |
| `-t --time-format '%F %R'` | `text "${date:%F %R}"`。秒付きは `%F %T` |
| `edge_margin`、`--window-padding`、`text_in_center` | `display-padding`、パネル寸法、`align=center`。寸法は px |
| `battery_id=BAT1` | `battery { device "BAT1"; }`。省略時は UPower の表示用デバイス |
| F8 から `fbgrab` | `capture` アクションで PNG 保存。既定キーは Print |
| `clear_password=true` | 失敗時は保持。消去は password 欄で Esc |

## 拡張候補

- スクリプトからレイアウトや操作を定義する機能。現行の拡張点は KDL、テキスト用コマンド、GLSL です。
- タッチ入力、オンスクリーンキーボード、専用の大型時計・TTY 表示、DUR 互換、サスペンド、キーへの任意コマンド割り当て。

[設定・運用](README-CODEX_ja.md) · [テンプレート仕様](TEMPLATE_ja.md)
