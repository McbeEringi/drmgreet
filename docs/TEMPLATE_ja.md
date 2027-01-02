# テンプレート仕様

## 型と参照

| 型 | 例 | 文字列への展開 |
| --- | --- | --- |
| 文字列 | `${preview}`、`${battery.percentage}` | 値を挿入。取得できない値は空文字 |
| マップ | `${battery}`、`${keybind}` | `key : value` を改行で連結。取得できない項目や未割り当てのキーは省略 |

| 参照 | 展開結果・更新条件 |
| --- | --- |
| `${date:%F %R}` | 現在のローカル時刻を libc の `strftime` で整形。秒境界で評価し、展開結果が変わったときに再描画 |
| `${startup_time}` | プロセス開始から最初の DRM フレームまでのミリ秒。確定するまで、この参照を含む式の評価を保留 |
| `${build}` | ビルド時刻を UTC の ISO 8601 秒精度で表示。ビルド時に `SOURCE_DATE_EPOCH` が設定されていればその値を使用 |
| `${preview}` | プレビュー時は `preview mode`、通常起動時は空文字 |
| `${log}` | 設定・シェーダー・壁紙などの診断。新しいメッセージが先頭 |
| `${keybind.ACTION}` | 有効なキーを ` / ` で連結。例は `${keybind.cmd.reboot}` |
| `${battery.state}` | UPower の状態に対応する `battery { state … }` のラベル |
| `${battery.percentage}` | UPower の `Percentage` を整数に丸めた値。`%` は本文に追加 |
| `${battery.glyph}` | 残量に対応する `battery { glyph … }` の表示文字列 |

## 記法と表示条件

| 操作 | 記法 | 挙動 |
| --- | --- | --- |
| プロパティ参照 | `${battery.percentage}` | `.` で定義済みのプロパティを参照 |
| 連結 | `残量 ${battery.percentage}%` | リテラルと参照を隣接させる |
| 日時の書式指定 | `${date:%F %R}` | `date:` に続く部分を `strftime` に渡す |
| エスケープ | `$${build}` | `${build}` をリテラルとして表示 |
| 表示条件 | `visible-if="${battery.percentage}"` | 文字列が空なら非表示。`0` や空白は非空 |
| 本文の空判定 | `text "${log}"` | 展開結果が空なら非表示。`visible-if` を省略したときは本文だけで判定 |

- `表示 = 本文が非空 ∧ (visible-if が未指定 ∨ visible-if の展開が非空)`
- 組み込みの型は文字列とマップです。算術演算、比較、三項演算はありません。
- 未知の参照・キー操作名や閉じていない参照は設定エラーです。[設定のフォールバック](README-CODEX_ja.md#設定)が適用されます。

## コマンド出力

| 項目 | 意味 |
| --- | --- |
| `cmd ID update=秒数 { script "…"; }` | トップレベルのコマンド定義。`update` は省略可。ID には ASCII 英数字、ハイフン、アンダースコアを使用 |
| `${cmd.ID}` | `/bin/sh -c` の標準出力。本文と `visible-if` の両方で使用可能 |
| `update` | 秒単位の非負整数。`0` は初回描画後に一度実行。省略時はキーでのみ実行 |
| 実行状態 | ID ごとに共有。参照があるコマンドは、参照元のパネルが非表示でも評価を続ける |
| 実行中・失敗時 | 直近の成功出力を保持。初回成功までは空文字 |
| `STARTUP_TIME` | コマンド環境に渡す、単位なしのミリ秒。コマンドは初回描画後に開始 |
| 実行上限 | 1 回あたり 5 秒、標準出力は 16 KiB |

- `keybinds { cmd.ID "F5"; }` で同じコマンドをキーに割り当て、`${keybind.cmd.ID}` で割り当てキーを参照できます。
- 定期実行とキーは出力を共有します。実行中のキー押下は再実行を 1 回だけ予約します。キー起動の失敗は notice に表示し、プレビューではキー起動を模擬し、確認付きコマンドだけ notice を表示します。
- `confirm` を指定すると同じコマンドを 既定で 1 秒以内に再押下したときにキー起動します。`confirm 5 prompt="もう一度押してください"` で 5 秒と任意の文言を指定できます。秒数を省略すると 1 秒、`prompt` を省略すると `Press again to continue...` を使います。既定のシャットダウン・再起動に適用されます。定期実行は `update` に従います。
- 未定義の参照と ID の重複は設定エラーです。参照のないコマンドは実行しません。
- `visible-if` は標準出力の空・非空で判定します。判定用のシェルコマンドは、表示条件が成立したときに文字を出力してください。
- 以前の `${cmd:秒数:コマンド}` は、トップレベルの `cmd` 定義と `${cmd.ID}` に書き換えます。`script` 内でシェルの `${STARTUP_TIME}` などをそのまま使えます。

```kdl
cmd hostname update=5 {
    script "hostname"
}

cmd startup update=0 {
    script #"printf '%s ms' "${STARTUP_TIME}""#
}

// Place these entries inside a panel.
text "Host: ${cmd.hostname}" visible-if="${cmd.hostname}"
text "Startup: ${cmd.startup}"
```

## バッテリー

| UPower の State | `state` の設定名 |
| ---: | --- |
| 0 または未認識 | `unknown` |
| 1 | `charging` |
| 2 | `discharging` |
| 3 | `empty` |
| 4 | `fully-charged` |
| 5 | `pending-charge` |
| 6 | `pending-discharge` |

- `device` を省略すると UPower の集約表示用デバイスを使用します。`device "BAT1"` のようにネイティブデバイス名を指定できます。
- UPower の初回取得・更新はシステム D-Bus 経由で非同期に処理します。取得前、未接続、UPower が利用できない場合は値が空です。
- `state` で省略したラベルは空です。`glyph` の位置引数は少ない残量から順に 1 段ずつ指定します。複数文字も 1 段として扱います。
- `glyph pattern="▁-█"` は `password-mask` と同じ文字・範囲記法で各文字を展開し、順序と重複を保持します。1 個の `glyph` ノードでは位置引数か `pattern=` のどちらかを使用します。
- 0 始まりのグリフ番号は `floor((p × (n − 1) + 50) / 100)`。`p` は丸めた百分率、`n` はグリフ数です。`n = 0` のときグリフは空です。

```kdl
battery {
    device "BAT1"
    state charging="⚡ " fully-charged="Full "
    glyph pattern="▁-█"
}

// パネルの中に記述
text "${battery.state}${battery.glyph} ${battery.percentage}%" visible-if="${battery.percentage}"
```
