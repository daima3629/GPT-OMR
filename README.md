# GPT-OMR

[![Build and release](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml/badge.svg)](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml)

Experimental offline optical music recognition for SATB choir and piano, written in Rust.

合唱とピアノ伴奏の楽譜PDFを解析するコマンドラインツールです。すべての処理を手元の端末で行います。GPTのAPIキーやPythonは不要です。スキャン譜の音符認識には別途 [Audiveris](https://github.com/Audiveris/audiveris) を使用できます。

## 対応範囲

| 入力 | 出力 | 制限 |
| --- | --- | --- |
| Chaconneフォントの記号と五線の描画情報を含むベクターPDF | `*.draft.musicxml` と `*.draft.json` | 混声4部＋ピアノを想定。分割された声部や8段の合唱も推定します。 |
| 各ページが1枚のグレースケールまたはRGBのJPEG画像で構成されたスキャンPDF | `*.layout.json` | 五線、組段、小節線、Ossia候補を推定します。 |
| 上記のスキャンPDFに `--audiveris` を指定 | 上記に加えて `*.draft.musicxml`、`*.draft.json`、`*.audiveris.log` | インストール済みのAudiverisを呼び出します。単一の楽曲として出力された場合に対応します。 |

開発初期のため、他のフォント、アウトライン化された記号、異なる記譜ソフトのPDFには対応していません。歌詞、強弱記号、原譜の組版は復元しません。出力は校正用の下書きです。音高・音価・タイ・声部の割り当てを原譜と照合してください。

## 使い方

[Releases](https://github.com/daima3629/GPT-OMR/releases) からOSに合うアーカイブを展開し、そのフォルダーでターミナルを開きます。

Windows x64（PowerShell）

```powershell
.\gpt-omr.exe "楽譜.pdf" --out result
.\gpt-omr.exe "スキャン.pdf" --start 3 --end 12 --out result
```

Linux x64、macOS（Apple Silicon・Intel共通）

```sh
./gpt-omr "楽譜.pdf" --out result
./gpt-omr "スキャン.pdf" --start 3 --end 12 --out result
```

- ページ番号はPDFの先頭を1とし、指定した終了ページも含みます。表紙や異なる形式のページを除いて指定してください。途中から処理すると、前ページの調号や拍子を引き継げません。
- 既定の出力先は `output/local-omr` です。同名の出力は上書きされるため、手直しした楽譜は別名で保存してください。
- MusicXMLはMuseScoreなどで開けます。対応するJSONの `measures` に元のページ、段、小節の左右の座標、確認事項（`warnings`）を記録します。警告のない小節にも誤認識が残る場合があります。
- スキャンの座標は縮小したJPEGの左上を原点とするピクセル値です。`mid` は第3線の高さ、`gap` は線間隔です。`pairs` の番号はページの上から1始まりです。

## スキャンから音符を読み取る

Audiverisを別途インストールし、実行ファイルまたはmacOSのアプリの場所を指定します。アプリは配布物に含まれていません。WindowsでAudiveris 5.11.0との連携を検証しています。

```sh
./gpt-omr "スキャン.pdf" --audiveris "/Applications/Audiveris.app" --out result
```

```powershell
.\gpt-omr.exe "スキャン.pdf" --audiveris "C:\Program Files\Audiveris\Audiveris.exe" --out result
```

- 原譜の冒頭の拍子がわかるときは、例えば `--meter 12/8` で最初の拍子を指定できます。各パートの先頭の拍子を上書きします。音符の長さは変更しません。
- 五線検出と音符認識の両方でPDFのページ回転を反映します。各ページに画像が1枚、ページ全体に配置された資料を想定しています。画像の分割、反転、画像自体の回転行列、JPEG以外の圧縮形式には対応していません。
- `systems` の `first_staff` と `last_staff` は組段の範囲、`bar_ends` は小節の右端の推定位置です。段をまたぐ縦線がない譜面や大きく傾いた譜面では検出に失敗する場合があります。
- `*.draft.json` に拍子の欠落、小節の長さと拍子の不一致、組段ごとの小節数の相違を記録します。弱起や反復などで正しい小節にも警告が出ることがあります。2段に圧縮された合唱の4声への分離は未対応です。ログには手元のファイルパスが入ることがあります。

## 下書きの補正（試験機能）

```sh
./gpt-omr "result/スキャン-p1-10.draft.musicxml" --repair
```

拍子を含む非圧縮のMusicXMLを読み、元ファイルを残して `*.repaired.musicxml` と変更箇所の一覧 `*.repairs.json` を作ります。単一五線のパートで、全小節休符の長さを拍子に合わせます。さらに、小節全体を占める全音符または付点全音符が、上向きの符幹を持つ旋律の冒頭に重なり、両方がそれぞれ1小節に収まる場合に、第2声部への分離を試みます。補正結果は原譜で確認してください。出力先に以前の補正ファイルがあるときは上書きせず停止します。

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
