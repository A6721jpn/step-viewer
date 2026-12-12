# Windows 版のビルドと配布

## 必要な環境

- Windows x64、PowerShell 7、Git
- Visual Studio の C++ デスクトップ開発ツール、Windows SDK、x64 用 Visual C++ ランタイムの再頒布ファイル
- Rust の MSVC ツールチェーン。CI では 1.99.1 を使用します。
- インストーラー作成には日本語言語ファイルを含む Inno Setup 6 が必要です。

## ビルド

1. リポジトリのルートで **build-loader.ps1** を実行します。初回は SolidCraft のソースを取得し、SHA-256 を照合します。
2. **dist** の **StepViewer.exe** を起動して表示を確認します。**SolidCoreLoader.exe**、ランタイム、設定、ライセンスは同じフォルダー内に置いてください。
3. **packaging/package.ps1** を実行します。**release** にインストーラー、ポータブル版 ZIP、SHA256SUMS.txt ができます。

## GitHub Releases

[Windows ワークフロー](https://github.com/A6721jpn/step-viewer/actions/workflows/windows.yml) は main へのプッシュ、プルリクエスト、手動実行でビルドします。新しい Windows 環境でインストール、公開サンプルの読み込み、アンインストールを確認し、配布ファイルを 14 日間保存します。

公開時は **VERSION** に数字とドットでバージョンを記入し、ビルドが成功したコミットに大文字の V を付けたタグをプッシュします。たとえば **0.1** に対応するタグは **V0.1** です。タグとバージョンが一致し、Windows での確認と配布ファイルのハッシュ照合が成功すると、そのタグに対するリリースを公開します。
