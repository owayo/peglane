# Peglane の開発

[English](development.md) · [設計判断の記録](adr/README.md)

## ビルドとテスト

[mise](https://mise.jdx.dev/) と Git を用意します。Windows x64 では Visual Studio Build Tools の「C++ によるデスクトップ開発」と Windows SDK を入れます。Apple Silicon Mac では Xcode と Command Line Tools が必要です。

リポジトリ直下で、Windows は PowerShell、macOS はターミナルから実行します。Rust や Windows のインストーラー作成に使う NSIS の版は [mise.toml](../mise.toml) にあります。

```bash
mise install
mise exec -- make build
mise exec -- make ci
```

`make ci` は書式を検査し、Clippy の警告をエラーとして扱い、ワークスペース全体をテストします。[デーモンを 2 つ起動するテスト](../crates/cli/tests/coordination.rs) は `mise exec -- cargo test --locked -p peglane-cli --test coordination` で実行できます。GitHub へのログインも AI の起動も要りません。同時着手、通信が切れた間の重複、再起動後の復旧を同じ PC で確認できます。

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

`mise exec -- make test-install` で `target/dist/` にインストーラーとアーカイブを作り、中身を検査します。macOS では一時ホームと模擬の LaunchAgent を使い、ローカルへの導入、更新、失敗時の復旧、削除も試します。PATH やログイン時の設定は変わりません。

更新前に編集中の内容を保存してください。EXE、PKG、`make install` は更新先で現在のユーザーが起動した Peglane 本体、デーモン、CLI（MCP サーバーを含む）を自動終了します。更新後に MCP を再接続してください。削除前には手動で Peglane と MCP セッションを終了します。

macOS ではリポジトリ直下で次を実行します。

```bash
make install
```

`sudo` を使わず、署名済みのリリースビルドを `/Applications` に直接配置します。書き込めない場合は `make install INSTALL_DIR="$HOME/Applications"` を使ってください。必要に応じて `~/.local/bin` を PATH に追加します。[PKG 版](../packaging/README.md)がある場合は先に削除してください。配置先を変更するときは元の `INSTALL_DIR` を指定して `make uninstall` を実行してから入れ直します。

Windows では `mise exec -- make install` を実行します。インストーラーが現在のユーザーの PATH に `%LOCALAPPDATA%\Programs\Peglane` を追加します。

どちらもログイン時にデーモンが起動します。Peglane を開き、新しい端末で `peglane status --json` を実行します。`make run` でインストールと起動をまとめて行えます。`make uninstall` でボードのデータを残してアプリを削除できます。`INSTALL_DIR` を指定した場合は同じ値を使ってください。

両 OS のインストーラーは未署名です。macOS アプリにはアドホック署名を施しています。Apple の公証は受けていません。インストール先と手動での削除方法は[配布と削除の手順](../packaging/README.md)にあります。

## CI とリリース

[CI](../.github/workflows/ci.yml) は Windows x64 と Apple Silicon Mac でコードを検査し、配布物を作ります。GitHub のランナーでは初回インストール、停止したデーモンの CLI からの再起動、MCP 接続中の上書き、削除を確認します。更新中も別のフォルダのポータブル版が動き続けることを確認します。

既定ブランチから [Release](../.github/workflows/release.yml) を手動で実行します。**既定では公開します。** 試すときは `dry_run` を選択してください。コミットやタグを push せず、リリースも公開せずに配布物を検査できます。

公開時は `prepare-release` が日本時間で `yy.m.counter` 形式の版を決め、ワークスペースの版とロックファイルを更新します。コミットと注釈付きタグをまとめて push し、そのタグからビルドします。公開後にインストーラー 2 点、アーカイブ 2 点、`SHA256SUMS-<バージョン>.txt` を確認してください。
