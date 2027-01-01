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
| `${keybind.ACTION}` | 有効なキーを ` / ` で連結。例は `${keybind.reboot}` |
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

| 設定 | 意味 |
| --- | --- |
| `${cmd:5:hostname}` | 本文内で `/bin/sh -c` の標準出力を埋め込む。2 個目の `:` から終端まではシェルに渡すコマンド |
| 間隔 | 式ごとの必須項目。秒単位の非負整数で、`0` は一度だけ実行 |
| 実行中・失敗時 | 直近の成功時の標準出力を保持。成功した出力がなければ空文字 |
| `STARTUP_TIME` | コマンド環境に渡す、単位なしのミリ秒。コマンドは初回描画後に開始 |
| 実行上限 | 1 回あたり 5 秒、標準出力は 16 KiB |

- 1 つの本文に複数のコマンド式や日時などの参照を混在できます。`visible-if` にはコマンド式を指定できません。
- コマンド内の `}` は `\}` と書きます。KDL の raw string を使うとバックスラッシュをそのまま記述できます。
- 以前の `text cmd="hostname" update=5` は `text "${cmd:5:hostname}"` に移行します。`update` を省略していた場合は `1` を指定します。

```kdl
text "Host: ${cmd:5:hostname}"
text "${date:%F %R}  ${cmd:60:uptime -p}"
text #"Startup: ${cmd:0:printf '%s ms' "${STARTUP_TIME\}"}"#
text #"${cmd:0:awk '{print $1\}' /etc/hostname}"#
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
