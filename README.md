# reExplorer

<img src="assets/app-256.png" width="96" align="right" alt="reExplorer icon">

Windows 向けの軽量ファイルエクスプローラ。Rust と [gpui](https://crates.io/crates/gpui) で書かれ、
VS Code のような画面構成（アクティビティバー・サイドバー・エディタ風タブ・分割）で操作できます。

> 機能構成は [Maguro v0.3.6](https://github.com/Samek86/maguro/releases/tag/v0.3.6) を参考にしています（コードは流用していません）。

## 主な機能（v0.1）

- アクティビティバー + サイドバー：エクスプローラ（ドライブ / フォルダツリー）、お気に入り、ファイル名検索。プレビュー・更新日時などの表示・隠しファイルの切り替えも並ぶ
- エディタ風タブ：プレビュータブ（斜体）、中クリックで閉じる、閉じたタブを開き直す
- 画面の分割：右 / 下に最大 4 つ（組み合わせも可）、境界はドラッグでサイズ変更
- 右に連なるフォルダの列：フォルダを選ぶと中身が右隣に開く。3 階層まで並び、4 階層目からは上の階層を左に重ねて縮め、今いる階層の位置は動かさない（← → で移動、幅はドラッグで変更）
- 一覧：仮想化描画、並べ替え、更新日時・種類・サイズの表示切り替え（既定は非表示）、自然順、タイプアヘッド、フィルタ
- パンくずリスト / パスの直接入力（`%USERPROFILE%` などを展開）
- コマンドパレット（Ctrl+Shift+P）とフォルダへ移動（Ctrl+P）
- Windows 標準のコピー・移動・ごみ箱、Ctrl+Z で元に戻す、Explorer とのクリップボード相互運用
- ドラッグ&ドロップ（列・フォルダ・ツリーの間、Explorer などほかのアプリとの間）
- ほかのアプリでの変更を自動で反映
- 右クリックメニュー（項目の上 / 何もない場所）。「その他のオプション」から Windows のシェルメニューも開ける
- プレビューパネル（画像・テキスト・Excel / PowerPoint・フォルダの件数と合計サイズ）
- xlsx / pptx を [reOfficePeak](https://github.com/reyo1ko/re-office-peak) で開く（右クリックの「Office Peek で開く」）
- ライト（既定） / ダークテーマ（左下の歯車から切り替え）、日本語 / 英語 UI、セッション復元

詳しくは [docs/reExplorer-spec.md](docs/reExplorer-spec.md) を参照してください。

## 動作環境

- Windows 10 1903 以降 / Windows 11（x64）
- DirectX 11 対応 GPU

## ビルド

最新の stable Rust（gpui は最新 stable を前提にしています）と MSVC ビルドツールが必要です。

Excel / PowerPoint の描画は [reOfficePeak](https://github.com/reyo1ko/re-office-peak) の `crates/office-render` を使います
（ビルド時に自動で取得します）。

```powershell
git clone https://github.com/reyo1ko/re-explorer
cd re-explorer
rustup update stable
cargo build --release
```

`target\release\reExplorer.exe` ができます。単体で動作します。

アイコンを作り直す場合（`assets/app.ico` と `assets/app-256.png` を再生成）:

```powershell
cargo run -p icongen
```

## 主なショートカット

| キー | 動作 |
| --- | --- |
| Ctrl+Shift+P / F1 | コマンドパレット |
| Ctrl+P | フォルダへ移動 |
| Ctrl+B | サイドバーの表示切替 |
| Alt+P | プレビューパネル |
| Ctrl+T / Ctrl+W | タブを開く / 閉じる |
| Ctrl+\\ | 右に複製 |
| → / ← | 右 / 左の列へ移る |
| Alt+← / Alt+→ / Alt+↑ | 戻る / 進む / 親フォルダ |
| Ctrl+L | パスを入力 |
| Ctrl+F | フィルタ |
| Ctrl+Z | 元に戻す |
| ↑ / ↓ / Enter（検索の入力欄） | 結果を選ぶ / 場所を開く |
| F2 / Delete / Ctrl+Shift+N | 名前の変更 / ごみ箱へ / 新しいフォルダ |

全一覧は [仕様書 §5](docs/reExplorer-spec.md#5-キーボードショートカット一覧既定) にあります。

## 設定

`%APPDATA%\reExplorer\settings.json`（exe と同じフォルダに `portable.txt` を置くとポータブルモード）。
Ctrl+, で開けます。

文字の大きさは `font_size`（8〜24）で変えられます。
開いていたウィンドウとタブは常に保存され、次の起動で元に戻ります。

「Office Peek で開く」は、`reExplorer.exe` と同じフォルダの `office-peek.exe` を使います。
別の場所にあるときは、最初に選んだ場所を `office_peek_path` に覚えます。

## 構成

- `src/main.rs` 起動、キー割り当て、窓の生成
- `src/workspace.rs` 状態と操作（コマンド・ファイル操作・セッション）
- `src/ui.rs` 画面の描画（アクティビティバー・タブ・一覧・ステータスバー）
- `src/sidebar.rs` / `src/palette.rs` / `src/preview.rs` サイドバー、コマンドパレット、プレビュー
- `src/office.rs` Excel / PowerPoint のプレビューと、Office Peek の起動
- `src/menu.rs` 右クリックメニュー
- `src/fs.rs` 読み込みと並べ替え、`src/fileop.rs` コピー・移動・削除と取り消し、`src/shell.rs` Windows シェルとの連携
- `tools/icongen/` アプリアイコンを Rust のコードで描くツール（右下の印は [reBrand](https://github.com/reyo1ko/reBrand) の `re-badge.svg`）
- `build.rs` アイコンを exe に埋め込む
- `scripts/make_dist.ps1` 配布用 zip の作成
- `docs/reExplorer-spec.md` 仕様書

テストは次で実行します。

```powershell
cargo test --workspace
```

配布用 zip（`dist\reExplorer-<版>-windows-x64.zip`）の作成には Python 3 も必要です。

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make_dist.ps1
```

`-WithOfficePeek` を付けると、隣に clone した re-office-peak の `dist` にある zip から `office-peek.exe` も同梱します。

## ライセンス

MIT ライセンスです（[LICENSE](LICENSE)）。
`src/text_input.rs` は gpui の `examples/input.rs` を元にしており、元のコードは Apache-2.0 です
（[ライセンス文](docs/licenses/gpui-LICENSE-APACHE.txt)）。
配布用 zip には、exe に組み込んだライブラリのライセンス文を `THIRD-PARTY-LICENSES.txt` として同梱します。
