# Peglane の開発

[English](development.md) · [設計判断の記録](adr/README.md) · [脆弱性を非公開で報告する](../SECURITY.md#脆弱性を非公開で報告する)

## ビルドとテスト

[mise](https://mise.jdx.dev/) と Git を用意します。Windows x64 では Visual Studio Build Tools の「C++ によるデスクトップ開発」と Windows SDK を入れます。Apple Silicon Mac では Xcode と Command Line Tools が必要です。

リポジトリ直下で、Windows は PowerShell、macOS はターミナルから実行します。Rust や Windows のインストーラー作成に使う NSIS の版は [mise.toml](../mise.toml) にあります。

```bash
mise install
mise exec -- make build
mise exec -- make ci
```

`make ci` は書式を検査し、Clippy の警告をエラーとして扱い、ワークスペース全体をテストします。`make lint-workflows` で actionlint を実行し、`make test-store-submit` で模擬サーバーとダミーの認証情報を使って提出処理を検査します。[デーモンを 2 つ起動するテスト](../crates/cli/tests/coordination.rs) は `mise exec -- cargo test --locked -p peglane-cli --test coordination` で実行できます。GitHub へのログインも AI の起動も要りません。同時着手、通信が切れた間の重複、再起動後の復旧を同じ PC で確認できます。

## インストール前に試す

リポジトリ直下で端末を 2 つ開き、両方で `PEGLANE_HOME` に同じ検証用フォルダを指定します。普段のボードとデータが分かれ、デーモンの自動起動が無効になります。既定のポート 43762 をインストール済みのデーモンが使っている場合は、上のテストで確認してください。

PowerShell では `$env:PEGLANE_HOME = Join-Path $HOME ".peglane-demo"`、macOS では `export PEGLANE_HOME="$HOME/.peglane-demo"` を実行します。

| OS | 1 つ目の端末 | 2 つ目の端末 |
| --- | --- | --- |
| Windows | `.\target\debug\peglane.exe daemon` | `.\target\debug\peglane-desktop.exe` |
| macOS | `./target/debug/peglane daemon` | `./target/debug/peglane-desktop` |

[デーモンがデスクトップアプリを識別する](adr/0001-per-user-daemon.md)ため、同じビルド先にある実行ファイルを使います。確認後はトレイからアプリを終了し、`Ctrl` + `C` でデーモンを止めます。

**AI の設定とスキルの保存先は変わりません。** 試用中は AI との接続設定やスキルのインストールを避けてください。GitHub の連携情報は `PEGLANE_HOME` ごとに OS の資格情報ストアへ保存します。Issue の取り込みを試す場合は「設定」→「GitHub」でログイン済みの GitHub CLI か、テスト用リポジトリの Issue と PR を読み取れる一時トークンを選びます。アカウント名を確認してからボードで「Issue を更新」を押します。検証用フォルダを削除する前に連携を解除し、一時トークンを使った場合は GitHub で失効させてください。自動テストでは模擬の認証情報を使います。

## パッケージの作成とインストール

`mise exec -- make test-install` で `target/dist/` にインストーラーとアーカイブを作り、中身を検査します。macOS では一時ホームと模擬の LaunchAgent を使ってローカルへの導入と更新を試し、失敗時に元に戻せるか、削除できるかも確認します。PATH やログイン時の設定は変わりません。

Windows では `mise exec -- cargo test --locked -p peglane-cli --test windows_launcher` で、デーモンの代わりに検証用のコンソールアプリを起動します。引数や作業フォルダ、終了コードに加え、コンソールが開かないことも検査対象です。実機での確認には、検証用 PC で Windows Terminal を既定の端末にして EXE 版をインストールし、サインアウトしてから再度サインインします。端末が一瞬も表示されず、`peglane-launcher.exe` とその子の `peglane.exe daemon` が 1 つずつ動くことを確認してください。アプリや `status` はタスクを再起動することがあるため、先に `peglane check-daemon` を実行します。

更新前に編集中の内容を保存してください。EXE、PKG、`make install` は更新先で現在のユーザーが起動した Peglane 本体、デーモン、CLI（MCP サーバーを含む）を自動終了します。更新後に MCP を再接続してください。削除前には手動で Peglane と MCP セッションを終了します。

macOS ではリポジトリ直下で次を実行します。

```bash
make install
```

`make install` は `make bundle` で作った PKG からアプリを取り出し、ローカル版の印を付けて再署名します。PKG インストーラーや `sudo` は使いません。アプリを `/Applications/Peglane.app` に配置し、`~/.local/bin/peglane` に CLI のリンクを作ります。書き込めない場合は `make install INSTALL_DIR="$HOME/Applications"` を使ってください。必要に応じて `~/.local/bin` を PATH に追加します。[Homebrew や PKG で導入した版](../packaging/README.md#homebrew)がある場合は先に削除してください。配置先を変更するときは元の `INSTALL_DIR` を指定して `make uninstall` を実行してから入れ直します。

Windows では `mise exec -- make install` を実行します。インストーラーが現在のユーザーの PATH に `%LOCALAPPDATA%\Programs\Peglane` を追加します。

どちらもログイン時にデーモンが起動します。Peglane を開き、新しい端末で `peglane status --json` を実行します。`make run` でインストールと起動をまとめて行えます。`make uninstall` でボードのデータを残してアプリを削除できます。`INSTALL_DIR` を指定した場合は同じ値を使ってください。

両 OS のインストーラーは未署名です。macOS アプリにはアドホック署名を施しています。Apple の公証は受けていません。インストール先と手動での削除方法は[配布と削除の手順](../packaging/README.md)にあります。

### ローカル版から macOS の PKG に切り替える

`make install` で導入したローカル版を先に削除してください。どちらも同じ LaunchAgent を使います。

1. 編集内容を保存し、メニューバーから Peglane を終了して、Peglane の MCP セッションを閉じます。
2. 導入時と同じユーザーで、ソースのリポジトリ直下から `make uninstall` を実行します。`INSTALL_DIR` を指定していた場合は同じ値を指定してください。設定、カード、添付は残ります。
3. PKG を直接実行するか、`brew install --cask owayo/peglane/peglane` で導入します。新しい端末で `peglane status --json` を確認し、MCP を再接続してください。

## CI とリリース

[CI](../.github/workflows/ci.yml) は Windows x64 と Apple Silicon Mac でコードを検査し、配布物を作ります。GitHub のランナーでは初回インストール、停止したデーモンの CLI からの再起動、MCP 接続中の上書き、削除を確認します。更新中も別のフォルダのポータブル版が動き続けることを確認します。

CI と Release は、それぞれ [1 台の Mac](adr/0039-macos-package-checks.md) でテストからインストールまでを実行します。`make test-install` で照合するのは、アーカイブと PKG に含まれる CLI とデスクトップアプリです。続いて同じ Mac で PKG を 2 回実行し、最後にアプリを削除します。

アップロード後は、Ubuntu ランナーがアーカイブと PKG をダウンロードし、SHA-256 を Mac での計算結果と照合します。Windows 版の検証には ZIP と EXE をダウンロードした別のランナーを使います。

Windows のランナーでは、初回インストールと上書きの直後に、インストール先の CLI の内部コマンド `check-daemon` で名前付きパイプの接続先と実行ファイルを照合します。`status` を先に実行すると、停止中のタスクが再起動して起動失敗を見落とすことがあります。インストーラーは `check-daemon --wait` で起動を最長 3 分待ちます。

既定ブランチから [Release](../.github/workflows/release.yml) を手動で実行します。**既定は本番公開。** 配布物の検査だけなら `dry_run` を選択してください。コミットやタグの push、リリースの公開、各配布先への送信を省きます。

公開時は `prepare-release` が日本時間で `yy.m.counter` 形式の版を決め、ワークスペースの版とロックファイルを更新します。コミットと注釈付きタグをまとめて push し、そのコミットの SHA をビルド、インストーラーの検査、Store への提出に使います。公開後にインストーラー 2 点、アーカイブ 2 点、`SHA256SUMS-<バージョン>.txt` を確認してください。

### Homebrew

Release が公開した配布物を検証すると、[Update Homebrew](../.github/workflows/homebrew.yml) が Apple Silicon 用の PKG をダウンロードし、同じタグの `SHA256SUMS-<バージョン>.txt` と照合します。一致したら [Cask](https://github.com/owayo/homebrew-peglane/blob/main/Casks/peglane.rb) の版と SHA-256 を更新します。続いて [tap の CI](https://github.com/owayo/homebrew-peglane/actions/workflows/test.yml) がインストール、デーモンへの接続、削除を検証します。`dry_run` では公開しません。

GitHub の環境 `homebrew` は `main` ブランチだけに許可し、tap に書き込める Deploy Key の秘密鍵を `HOMEBREW_TAP_KEY` として保管します。Update Homebrew で環境を指定していても、呼び出し元の Release から[シークレットを名前で渡す](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows#using-inputs-and-secrets-in-a-reusable-workflow)必要があります。

新しいタグを作らずに公開済みの最新版を反映するには、`main` で **Update Homebrew** を実行してください。版と SHA-256 が一致すれば変更しません。古い版への更新と、同じ版で SHA-256 が異なる場合はエラーになります。設計の経緯は [ADR 0022](adr/0022-homebrew-cask.md) にあります。

## Microsoft Store

1. Partner Center の「製品 ID」から GitHub Actions のリポジトリ変数に値を転記します。`STORE_IDENTITY_NAME` には `Package/Identity/Name`、`STORE_PUBLISHER` には `Package/Identity/Publisher`（`CN=` を含む）、`STORE_PUBLISHER_DISPLAY_NAME` には `Package/Properties/PublisherDisplayName`、`STORE_PRODUCT_ID` には Store ID を設定します。
2. **初回公開**では `store` をオフにします。Release の本番実行後、Actions の成果物 `store-msix` を展開し、署名前の x64 MSIX を [Partner Center で初回提出](https://learn.microsoft.com/ja-jp/windows/uwp/monetize/create-and-manage-submissions-using-windows-store-services)します。年齢区分、価格、プライバシー情報、日英の掲載文と画像を登録します。審査用メモには、CLI、常駐デーモン、ユーザーが承認したエージェントの起動に `runFullTrust` が必要な理由を書きます。MSIX は GitHub Releases には添付しません。
3. **更新**には GitHub の環境 `microsoft-store` を使い、ブランチを `main` に限定します。Partner Center 提出用アプリの `AZURE_AD_TENANT_ID`、`AZURE_AD_APPLICATION_CLIENT_ID`、`AZURE_AD_APPLICATION_SECRET` を環境の Secrets に登録します。初回公開後、`main` の Release で `store` をオンにすると、GitHub での公開を確認後、新しい MSIX と登録済み言語の[掲載文](../packaging/store/listings.toml)を提出します。Microsoft が審査処理を受け付けた時点でジョブは終了します。審査結果や公開時期は Partner Center で確認してください。

自動提出の対象は x64 パッケージが 1 つの無料アプリです。価格、対象地域、画像、言語の追加は Partner Center で管理します。手動で更新する版では `store` をオフにして成果物を使います。失敗したジョブを再実行する前に、処理中の申請や下書きを確認してください。API で作った下書きは画面で編集しないでください。確定後のタイムアウトでも申請が受理されている場合があります。

`dry_run` では公開や提出を行いません。Store 変数がすべて未設定のときと同様に、テスト用の製品名で梱包を検査します。Windows SDK がある環境では `mise exec -- make store-check` で一時 MSIX を検査できます。製品情報の環境変数 3 件を設定して `mise exec -- make store` を実行すると、`target/dist/store/peglane-<バージョン>-windows-x64.msix` を作成します。どちらもインストールは行いません。署名済みの Store 版を更新したら、スタートメニューや CLI のエイリアスから起動できるか確認してください。ログイン起動、デーモンの再起動、デスクトップ専用操作も試します。
