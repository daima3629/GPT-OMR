# GPT-OMR

[![Build and release](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml/badge.svg)](https://github.com/daima3629/GPT-OMR/actions/workflows/build.yml)

Experimental offline optical music recognition for SATB choir and piano, written in Rust.

合唱とピアノ伴奏の楽譜PDFを解析するコマンドラインツールです。すべての処理を手元の端末で行います。GPTのAPIキーやPythonは不要です。スキャン譜の音符認識には別途 [Audiveris](https://github.com/Audiveris/audiveris) を使用できます。

## 拍数の確認

`--native` の変換後に `*.native.json` を開くと、`summary.timing_measures` に拍の過不足がある小節数が出ます。各小節の `timing_issues` は、合唱4声部を1〜4、ピアノ上段・下段を5・6として、時間が埋まらなかった部分を `uncovered_ticks`、小節末を超えた長さを `overrun_ticks` に記録します。単位は `ticks_per_quarter` で四分音符1個分です。

和音や複数声部が重なる時間は一度だけ数え、段をまたぐ音はリズムを担当する側に含めます。全休符の未検出や弱起でも警告が出る場合があります。拍数が合っていても、音高、休符の位置、三連符や内声の割り当ては原譜と照合してください。

## 対応範囲

| 入力 | 出力 | 制限 |
| --- | --- | --- |
| Chaconneフォントの記号と五線の描画情報を含むベクターPDF | `*.draft.musicxml` と `*.draft.json` | 混声4部＋ピアノを想定。分割された声部や8段の合唱も推定します。 |
| 各ページが1枚のグレースケールまたはRGBのJPEG画像で構成されたスキャンPDF | `*.layout.json` | 五線、組段、小節線、Ossia候補、音符、休符などの位置を推定します。 |
| 上記のスキャンPDFに `--native` を指定 | `*.native.musicxml` と `*.native.json` | Rust単独で認識します。各組段に合唱2段または4段とピアノ2段がある楽譜向けの試験機能です。 |
| 上記のスキャンPDFに `--audiveris` を指定 | 下書き `*.draft.musicxml`、補正案 `*.refined.musicxml`、同名のJSON、`*.audiveris.log` | インストール済みのAudiverisを呼び出します。単一の楽曲として出力された場合に対応します。 |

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

## Rust単独でスキャンから音符を読み取る（試験機能）

```sh
./gpt-omr "スキャン.pdf" --native --out result
./gpt-omr "スキャン.pdf" --native --meter 12/8 --out result
./gpt-omr "スキャン.pdf" --native --meter 3/4 --fifths -2 --start 2 --end 5 --out result
```

3/4、4/4、5/8、6/8、9/8、12/8の記号を複数の五線で照合します。先頭の拍子が読めない場合は `--meter` が必要です。指定した値は最初の小節で優先されます。先頭の調号は自動推定し、読めない場合は調号なしとして扱います。`--fifths` で最初の小節の調号を指定できます（♭2個なら `-2`、♯3個なら `3`、調号なしは `0`）。以降の小節では転調と一部の拍子変更を推定します。

12/8の合唱譜では、同じ高さに並んだ×印と丸付き×印を、音符の間隔と小節の長さが一致するときに読み取ります。五線上の位置に対応する音高を持った音符として出力するため、セリフの再生音、独唱と斉唱の区別、タイは確認してください。Audiveris併用時は、別の段と発音位置が一致する和音や、長く伸ばす音と並行して動く声部も補正します。補正した箇所はJSONの `refinement` に記録します。

合唱4段とピアノ2段の間に小さな2段のOssiaがある場合、通常の伴奏を使った `*.native.musicxml` と、該当小節で別の伴奏を使った `*.native.ossia.musicxml` を出力します。両方とも曲全体の譜面です。JSONの `ossia_measures` に切替候補の小節番号を記録します。小節の途中で切り替わる場合や休符だけの別譜は確認してください。

6段譜では上からソプラノ、アルト、テノール（オクターブ下）、バス、ピアノ右手、左手を想定します。4段譜では上2段を女声（ト音記号）と男声（ヘ音記号）と仮定し、符幹と音高を使って4声に分けます。1音だけの部分を斉唱と推定した小節などはJSONに記録します。合唱だけの4段譜には使えません。

符頭、符幹、連桁、付点、臨時記号、休符を画像から読み、小節の長さと他声部の位置を使って三連符や音の開始位置を推定します。声部が省略された段、Ossia、複雑な伴奏、タイ、加線の多い音、特殊な符頭、調号の取り消しは特に確認が必要です。音符を検出できなかった五線には休符が入ることがあります。Audiverisとの比較には下記の連携機能を使えます。

## Audiverisと連携してスキャンから音符を読み取る

Audiverisを別途インストールし、実行ファイルまたはmacOSのアプリの場所を指定します。アプリは配布物に含まれていません。WindowsでAudiveris 5.11.0との連携を検証しています。

```sh
./gpt-omr "スキャン.pdf" --audiveris "/Applications/Audiveris.app" --out result
```

```powershell
.\gpt-omr.exe "スキャン.pdf" --audiveris "C:\Program Files\Audiveris\Audiveris.exe" --out result
```

- 原譜の冒頭の拍子がわかるときは、例えば `--meter 12/8` で各パートの先頭の拍子を指定できます。3/4と6/8など、長さの等しい拍子は自動判定が困難です。
- 五線検出と音符認識の両方でPDFのページ回転を反映します。各ページに画像が1枚、ページ全体に配置された資料を想定しています。画像の分割、反転、画像自体の回転行列、JPEG以外の圧縮形式には対応していません。
- `systems` の `first_staff` と `last_staff` は組段の範囲、`bar_ends` は小節の右端の推定位置です。段をまたぐ縦線がない譜面や大きく傾いた譜面では検出に失敗する場合があります。
- `*.draft.json` に拍子の欠落、小節の長さと拍子の不一致、組段ごとの小節数の相違を記録します。弱起や反復などで正しい小節にも警告が出ることがあります。ログには手元のファイルパスが入ることがあります。

## スキャンと照合した補正案

下書きが既にある場合は、同じPDFとページ範囲を指定して、Audiverisを再実行せずに補正できます。

```sh
./gpt-omr "スキャン.pdf" --refine "result/スキャン-p1-10.draft.musicxml" --out result
```

補正案では、段末の予告調号を小節と誤認した可能性、各パートの調号、拍子、小節内の音符の位置を照合します。音符が横方向の同じ位置に並び、一方のパートだけ拍数が合わないときは、他パートの音価や付点から補正を試みます。全音符は五線の傾きに沿って画像から読み取り、4拍分の長さの小節で、取りこぼした和音や持続声部の復元に使います。補正箇所は `*.refined.json` の `refinement` に記録します。多調、段の途中の音部記号変更、汚れや重なり、音符が密集した和音では、補正によって誤りが増えることもあります。下書きと照らして確認してください。

## 2段の合唱を4声に分ける

```sh
./gpt-omr "result/スキャン-p1-10.refined.musicxml" --split-satb
```

先頭2パートがそれぞれ女声、男声の1段で、必要に応じて3パート目に伴奏が続くMusicXML向けの機能です。`*.satb.musicxml` に4声と元の伴奏を書き出します。独立した声部は符幹の向きと声部番号を使って分け、単一声部の和音は上の音をソプラノまたはテノールに割り当てます。1声だけの音符は斉唱と仮定し、両方に入れます。`*.satb.json` の `split` にその小節や3声以上の箇所を記録します。ソロ、声部交差、歌詞、強弱、スラーの引き継ぎを確認してください。

## 下書きの補正（試験機能）

```sh
./gpt-omr "result/スキャン-p1-10.draft.musicxml" --repair
```

拍子を含む非圧縮のMusicXMLを読み、元ファイルを残して `*.repaired.musicxml` と変更箇所の一覧 `*.repairs.json` を作ります。単一五線のパートで、全小節休符の長さを拍子に合わせます。さらに、小節全体を占める全音符または付点全音符が、上向きの符幹を持つ旋律の冒頭に重なり、両方がそれぞれ1小節に収まる場合に、第2声部への分離を試みます。補正結果は原譜で確認してください。出力先に以前の補正ファイルがあるときは上書きせず停止します。

## 正解譜との比較

正解譜と変換結果を、非圧縮のパート別MusicXML（score-partwise）で用意します。MuseScoreではMusicXMLの非圧縮形式を選んでエクスポートしてください。

```powershell
.\gpt-omr.exe "result/楽譜.draft.musicxml" --reference "正解譜.musicxml"
.\gpt-omr.exe "result/抜粋.refined.musicxml" --reference "正解譜.musicxml" --by-order --measures 14-18
```

変換結果と同じフォルダーに `*.comparison.json` を保存します。同名パートと小節の出現順で対応づけるため、パート名は両方の楽譜でそろえ、重複を避けてください。音高（異名同音を区別）、音価、開始位置、所属五線の順に条件を加え、一致音数を集計します。重複する音も個別に数えます。休符、声部番号、歌詞、レイアウトは採点対象外です。

F1は従来どおり所属五線までの一致数 `with_staff` で計算します。`with_ties` はさらに再生用タイ（MusicXMLの `tie`）の開始・終了も一致する音数です。`matched_tie_starts` は同じ音から始まるタイの一致数で、差がある小節を `tie_differences` から確認できます。単独認識は同じ高さで時間的に連続する音を結ぶ弧を探します。スラーとの区別や段をまたぐタイは原譜と照合してください。

変換結果に同名のパートがある場合は、正解譜のパート名を一意にして `--by-order` で順に対応させます。両方のパート数と並びを合わせてください。`--measures 14-18` は正解譜の先頭を1として14～18小節目を選び、変換結果の先頭から比較します。正解譜は採点時にのみ読み込みます。伴奏が未入力の場合、合唱の評価には `parts` の各声部の集計を使ってください。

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
