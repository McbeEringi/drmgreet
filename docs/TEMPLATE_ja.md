# テンプレートの型と操作

`text "…"` と `visible-if="…"` の評価結果は文字列です。

| 型 | 参照例 | 文字列への展開 |
| --- | --- | --- |
| マップ | `${battery}`、`${battery.capacity}`、`${keybind}` | 各項目を `key : value` 形式で1行ずつ表示。入れ子は字下げし、欠損した項目は省略 |
| 文字列 | `${build}`、`${preview}`、`${startup_time}`、`${log}`、`${date:%F %R}`、`${keybind.reboot}` | 文字列を挿入。複数のキーは ` / ` で連結 |
| 文字列 | `${battery.status}`、`${battery.capacity.percentage}`、`${battery.capacity.glyph}` | 設定した状態ラベル、`86%` のような残量、残量に対応するグリフを表示 |

| 操作 | 構文例 | 挙動 |
| --- | --- | --- |
| プロパティ参照 | `${battery.capacity.percentage}` | 定義済みプロパティを参照。値が欠損していれば空文字 |
| 連結 | `残量 ${battery.capacity.percentage}` | 固定文字列と参照を並べて連結 |
| 日時の書式指定 | `${date:%F %R}` | 現在のローカル時刻を `strftime` の書式で展開 |
| エスケープ | `$${build}` | `${build}` という文字列を表示 |
| 表示判定 | `visible-if="${battery.capacity.percentage}"` | 展開結果が空文字なら非表示。省略時は本文の展開結果で判定。空白や `0%` は空文字と区別 |

`${preview}` はプレビュー時に `preview mode`、通常起動時に空文字を展開します。

`${startup_time}` は単位なしのミリ秒を表し、値が確定するまで評価を待ちます。
