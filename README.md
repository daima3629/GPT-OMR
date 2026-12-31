# GPT-OMR

[![Build and release](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml/badge.svg)](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml)

Experimental offline optical music recognition for SATB choir and piano, written in Rust.

合唱とピアノ伴奏の楽譜PDFを解析するコマンドラインツールです。すべての処理を手元の端末で行います。GPTのAPIキー、Python、Audiverisは不要です。

## 対応範囲

| 入力 | 出力 | 制限 |
| --- | --- | --- |
| Chaconneフォントの記号と五線の描画情報を含むベクターPDF | `*.draft.musicxml` と `*.draft.json` | 混声4部＋ピアノを想定。分割された声部や8段の合唱も推定します。 |
| 各ページが1枚のグレースケールまたはRGBのJPEG画像で構成されたスキャンPDF | `*.layout.json` | 五線の位置と小さい2段のOssia候補を検出します。音符認識とMusicXML出力は未実装です。 |

開発初期のため、他のフォント、アウトライン化された記号、異なる記譜ソフトのPDFには対応していません。歌詞、強弱記号、原譜の組版は復元しません。出力は校正用の下書きです。音高・音価・タイ・声部の割り当てを原譜と照合してください。

## 使い方

[Releases](https://github.com/daima3629/GPT-OMR/releases) からOSに合うアーカイブを展開し、そのフォルダーでターミナルを開きます。

Windows x64（PowerShell）

```powershell
.\gpt-omr.exe "楽譜.pdf" --out result
.\gpt-omr.exe "スキャン.pdf" --start 3 --end 12 --out result
```

Linux x64、macOS Apple Silicon

```sh
./gpt-omr "楽譜.pdf" --out result
./gpt-omr "スキャン.pdf" --start 3 --end 12 --out result
```

- ページ番号はPDFの先頭を1とし、指定した終了ページも含みます。表紙や異なる形式のページを除いて指定してください。途中から処理すると、前ページの調号や拍子を引き継げません。
- 既定の出力先は `output/local-omr` です。同名の出力は上書きされるため、手直しした楽譜は別名で保存してください。
- MusicXMLはMuseScoreなどで開けます。対応するJSONの `measures` に元のページ、段、小節の左右の座標、確認事項（`warnings`）を記録します。警告のない小節にも誤認識が残る場合があります。
- スキャンの座標は縮小したJPEGの左上を原点とするピクセル値です。`mid` は第3線の高さ、`gap` は線間隔です。`pairs` の番号はページの上から1始まりです。

## 正解譜との比較

正解譜と変換結果を、非圧縮のパート別MusicXML（score-partwise）で用意します。MuseScoreではMusicXMLの非圧縮形式を選んでエクスポートしてください。

```powershell
.\gpt-omr.exe "result/楽譜.draft.musicxml" --reference "正解譜.musicxml"
```

変換結果と同じフォルダーに `*.comparison.json` を保存します。同名パートと小節の出現順で対応づけるため、パート名は両方の楽譜でそろえ、重複を避けてください。音高（異名同音を区別）、音価、開始位置、所属五線の順に条件を加え、一致音数を集計します。重複する音も個別に数えます。休符、タイ、声部番号、歌詞、レイアウトは採点対象外です。

## 開発と配布

Rust stable と Cargo を使用します。

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
cargo run --release --locked -- --help
```

テストに必要な五線や記号は実行時に生成します。楽譜の原本や変換結果はリポジトリに含めないでください。

GitHub Actionsはプルリクエスト、mainへのpush、手動実行、vで始まるタグで3環境を検証し、ビルド成果物を保存します。リリース時は `Cargo.toml` と `Cargo.lock` のバージョンを更新してコミットし、対応するタグ（例 `v0.1.0`）をpushします。全環境の検証に成功し、タグがパッケージのバージョンに一致すると、3種類のアーカイブと `SHA256SUMS` をGitHub Releasesに公開します。

[MIT License](LICENSE)
