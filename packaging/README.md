# Peglane のインストールと配布

## 手元で作る

ビルド環境は[開発手順](../docs/development.ja.md)に沿って用意します。リポジトリ直下で、Windows は PowerShell、macOS はターミナルから実行します。

```bash
mise install
mise exec -- make ci
mise exec -- make test-install
```

`make test-install` は `target/dist` にインストーラーとアーカイブを作り、中身を検査します。ログイン設定とユーザーの PATH は変更しません。インストールには `mise exec -- make install`、インストール直後に画面も開くには `make run` が使えます。

**更新前に編集中の内容を保存してください。** Windows の EXE、macOS の PKG、両 OS の `make install` は、更新先で現在のユーザーが起動した本体、トレイ、デーモン、CLI、MCP サーバーを終了します。Claude Code、Codex、別のフォルダの Peglane は対象外です。更新後に MCP を再接続してください。削除時には手動で Peglane と MCP セッションを終了してください。

## Windows x64

`peglane-<バージョン>-windows-x64-setup.exe` は現在のユーザーの `%LOCALAPPDATA%\Programs\Peglane` に CLI、デスクトップアプリ、ログオン用のランチャーを置き、スタートメニューとユーザーの PATH に登録します。新しい端末を開いて `peglane status --json` を実行してください。

ログオン時はタスク スケジューラの `Peglane Daemon <SID>` が [`peglane-launcher.exe`](../docs/adr/0024-windows-logon-launcher.md) を実行し、端末を開かずに同じフォルダの `peglane.exe daemon` を起動します。上書き更新で同じインストール先の旧タスクが切り替わると、不要になった `daemon.ps1` は削除されます。実行先や引数が異なる同名のタスクがあると、セットアップはそのタスクを変更せずに停止します。

セットアップはタスクの起動後、インストール先のデーモンが接続を受け付けるまで最長 3 分待ちます。待機中は進行バーが動きます。接続できなかったり、別の場所のデーモンに接続したりすると、ファイルを配置したままエラーで終了します。詳細画面とタスク スケジューラで起動状況を確認してください。別の場所のデーモンは自動終了しません。

「設定」→「この PC」で自動起動をオフにすると、ログオン時のトリガーだけが無効になります。上書き更新でもこの選択を引き継ぎます。タスク自体は、CLI やアプリからデーモンを起動するために使います。

削除するときは Windows の「インストールされているアプリ」から Peglane をアンインストールします。インストーラーが追加した PATH とログオンタスクも削除されます。

## macOS Apple Silicon

### Homebrew

[Peglane の Cask](https://github.com/owayo/homebrew-peglane) は GitHub Releases の [PKG 版](#pkg-版)をインストールします。アプリ、CLI、LaunchAgent の配置先は PKG を直接実行した場合と同じです。別の方法で導入済みなら、先にその方法で削除してください。ソースから入れた場合は `make uninstall`、PKG を直接実行した場合は下記の `agent.sh uninstall` を使います。

Mac にログインしてターミナルで実行します。インストールと削除には管理者権限が必要です。

```bash
brew install --cask owayo/peglane/peglane
peglane status --json
```

更新や削除の前に編集内容を保存し、メニューバーから Peglane を終了して、MCP セッションを閉じてください。インストールしたユーザーで操作します。

| 操作 | コマンド |
|---|---|
| 更新 | `brew update` を実行してから `brew upgrade --cask owayo/peglane/peglane` |
| 削除 | `brew uninstall --cask owayo/peglane/peglane` |

更新後は MCP を再接続してください。削除時には Homebrew がアプリに付属のスクリプトを実行し、アプリと CLI のリンク、LaunchAgent を削除します。設定、カード、添付は残ります。

### ソースからのローカルインストール

`make install` はビルドした PKG からアプリを取り出し、ローカル版の印を付けて再署名してから `/Applications/Peglane.app` に直接配置し、CLI へのリンクを `~/.local/bin/peglane` に作ります。`sudo` は使いません。LaunchAgent は配置先の CLI を起動します。必要に応じて `~/.local/bin` を PATH に加えてください。

ホームに配置する場合は `make install INSTALL_DIR="$HOME/Applications"` を使います。更新には同じコマンドを実行し、削除には同じ配置先で `make uninstall` を実行します。ローカル版と PKG 版は同じ LaunchAgent を使うため、切り替えるときは先に元の版を削除してください。

### PKG 版

`peglane-<バージョン>-macos-arm64.pkg` をログイン中の Mac で実行します。アプリは `/Applications/Peglane.app` に入り、`/usr/local/bin/peglane` から CLI を呼び出せます。デーモンはログインユーザーの `~/Library/LaunchAgents/com.owayo.peglane.daemon.plist` に登録されます。別のファイルがすでに CLI 用のパスを使っている場合はインストールを中止します。

PKG を直接実行してインストールした場合は、Peglane を終了し、ログイン中のユーザーで次を実行して削除します。アプリと CLI の削除には管理者権限が必要です。Homebrew で導入した場合は [`brew uninstall`](#homebrew) を使ってください。

```bash
bash /Applications/Peglane.app/Contents/Resources/agent.sh uninstall
```

どちらの OS でも、アンインストール後に設定とカード、添付が残ります。MCP とフックを設定した場合は、CLI の削除前に利用中の AI の設定も確認してください。

## 配布と検証

アーカイブ版は Windows が `peglane-<バージョン>-x86_64-pc-windows-msvc.zip`、Mac が `peglane-<バージョン>-aarch64-apple-darwin.tar.gz` です。アーカイブを展開しても PATH と自動起動は登録されません。[デーモンがアプリの場所を確認する](../docs/adr/0001-per-user-daemon.md)ため、CLI とデスクトップの実行ファイルは同じフォルダに置きます。

展開先で端末を開き、Windows では `.\peglane.exe daemon`、macOS では `./Peglane.app/Contents/MacOS/peglane daemon` を実行してからアプリを起動します。

[リリース手順](../docs/development.ja.md#ci-とリリース)に従って公開します。配布物を受け取ったら、Windows は `Get-FileHash`、macOS は `shasum -a 256` でファイルのハッシュを算出し、同じリリースの `SHA256SUMS-<バージョン>.txt` と照合してください。

インストーラーは両 OS とも未署名です。macOS アプリにはアドホック署名を施します。Apple の公証は受けていません。
