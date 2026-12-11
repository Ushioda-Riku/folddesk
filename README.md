# folddesk

Rust と Win32 / Direct2D / DWM / WASAPI だけで書いた Windows 11 向けの軽量ウィンドウ・オーディオ・マルチモニタ切替 HUD です。
常駐しても重くならないウィンドウ切替ツールが欲しくて作りました。同じ用途の人の参考になれば幸いです。

## コンセプト

- 外部ランタイムや WebView を使わず、単一ネイティブバイナリで動作させる
- ウィンドウ一覧をタスク単位で折りたたみ、DWM ライブプレビューとマルチモニタ配置をまとめて扱う
- IME を切り替えずにローマ字入力で日本語タイトルのウィンドウを絞り込む
- オーディオ出力先デバイスの切替とアプリ別音量調整を同じ HUD 上で行う
- マルチモニタのウィンドウ配置スナップショットと復元、任意の `Alt+Tab` 置換 (`Alt+Q` は常時利用可)

## 実測結果 (Windows 11 x64)

- リリースバイナリサイズ: 375,808 bytes (約 367 KB)
- アイドル時メモリ使用量 (7秒トリム後): Working Set 0.30 MB / Private Bytes 2.25 MB
- 自動テスト: 7/7 pass、コンパイラ警告 0、アイコン抽出 100 回で GDI/USER ハンドルリーク 0

## ビルドと実行

```powershell
cargo test --profile fast -- --nocapture
cargo build --release
.\target\release\folddesk.exe
```
