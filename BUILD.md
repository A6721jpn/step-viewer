# Windows 版をビルドする

## 必要な環境

Windows x64、PowerShell 7、Rust の MSVC ツールチェーン、Visual Studio の C++ デスクトップ開発ツール、x64 用 Visual C++ ランタイムの再頒布ファイル、Windows SDK が必要です。CI は Rust 1.99.1 を使用します。

## 検証用の MSIX

1. リポジトリのルートで **build-loader.ps1** を実行します。初回は SolidCraft のソースを取得し、SHA-256 を照合します。
2. **packaging/package-msix.ps1** に **-Preview** を指定して実行します。Windows SDK が **release/Preview** に検証専用の MSIX を作成します。

検証版は署名されていません。開発用の ID を使用しているため、一般配布や Store への提出には使えません。従来版の実行ファイルを確認するときは **dist** の **StepViewer.exe** を起動します。

## Microsoft Store への提出

1. [開発者登録](https://storedeveloper.microsoft.com/)を済ませ、[Partner Center](https://partner.microsoft.com/dashboard/windows/overview) で MSIX アプリとして名前を予約します。
2. [製品 ID](https://learn.microsoft.com/windows/apps/publish/view-app-identity-details) に表示される値を、GitHub の **Settings → Secrets and variables → Actions → Variables** に登録します。

| GitHub の変数 | Partner Center の項目 |
| --- | --- |
| `STORE_IDENTITY_NAME` | Package/Identity/Name |
| `STORE_PUBLISHER` | Package/Identity/Publisher（CN= を含む値全体） |
| `STORE_PUBLISHER_DISPLAY_NAME` | Package/Properties/PublisherDisplayName |
| `STORE_DISPLAY_NAME` | 予約したアプリ名。StepViewer の場合は省略可 |

3. [Windows MSIX](https://github.com/A6721jpn/step-viewer/actions/workflows/windows.yml) の **Run workflow** で main を選びます。
4. 成功した実行の **StepViewer-Store-x64** をダウンロードします。ZIP を展開し、中の **.msix** を Partner Center の **パッケージ** に提出します。
5. ストアの説明、画像、対象市場、価格、年齢区分、審査用メモを確認し、審査を申請します。Microsoft は認定後にストア配布用の署名を行います。

ローカルで提出版を作る場合は、同じ値を環境変数に設定し、**packaging/package-msix.ps1** を引数なしで実行します。出力先は **release/Store** です。上記の情報はパッケージに含まれる公開情報です。アカウントのパスワード、秘密鍵、API キーは入力しないでください。

## バージョンと自動処理

アプリの表示バージョンは **VERSION** で指定します。[Store 用のバージョン](https://learn.microsoft.com/windows/apps/publish/publish-your-app/package-version-numbering?pivots=store-installer-msix) は **packaging/msix/AppxManifest.xml** の **Identity** で別に管理します。最初のパッケージは **1.0.0.0** です。更新を提出するたびに先頭 3 項のいずれかを増やし、末尾は 0 のままにします。

main へのプッシュ、V で始まるタグ、プルリクエスト、手動実行で検証用 MSIX を生成します。正式な製品 ID が登録済みで、プルリクエスト以外の場合にのみ提出用 MSIX も生成します。CI からストアへの申請や GitHub Releases への未署名パッケージの公開は行いません。
