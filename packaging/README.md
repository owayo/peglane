# Peglane のインストールと配布

## 手元で作る

ビルド環境は[開発手順](../docs/development.ja.md)に沿って用意します。リポジトリ直下で、Windows は PowerShell、macOS はターミナルから実行します。

```bash
mise install
mise exec -- make ci
mise exec -- make test-install
```

`make test-install` は `target/dist` にインストーラーとアーカイブを作り、中身を検査します。ログイン設定とユーザーの PATH は変更しません。GitHub がホストするランナー専用の `make verify-ci` は、この検査に続いて実際にインストール、上書き更新、削除を試します。

インストールには `mise exec -- make install`、インストール直後に画面も開くには `make run` が使えます。

**更新前に編集中の内容を保存してください。** Windows の EXE、macOS の PKG、両 OS の `make install` は、更新先で現在のユーザーが起動した本体、トレイ、デーモン、CLI、MCP サーバーを終了します。Claude Code、Codex、別のフォルダの Peglane は対象外です。更新後に MCP を再接続してください。削除時には手動で Peglane と MCP セッションを終了してください。

## Windows x64

`peglane-<バージョン>-windows-x64-setup.exe` は現在のユーザーの `%LOCALAPPDATA%\Programs\Peglane` に CLI とデスクトップアプリを置き、スタートメニューとユーザーの PATH に登録します。新しい端末を開いて `peglane status --json` を実行してください。タスクスケジューラにはユーザーの SID を付けた `Peglane Daemon <SID>` が登録され、ログオン時にデーモンが起動します。

削除するときは Windows の「インストールされているアプリ」から Peglane をアンインストールします。インストーラーが追加した PATH とログオンタスクも削除されます。

## macOS Apple Silicon

### ソースからのローカルインストール

`make install` はアプリを署名して `/Applications/Peglane.app` に直接配置し、CLI へのリンクを `~/.local/bin/peglane` に作ります。`sudo` は使いません。LaunchAgent は配置先の CLI を起動します。必要に応じて `~/.local/bin` を PATH に加えてください。

ホームに配置する場合は `make install INSTALL_DIR="$HOME/Applications"` を使います。更新には同じコマンドを実行し、削除には同じ配置先で `make uninstall` を実行します。ローカル版と PKG 版は同じ LaunchAgent を使うため、切り替えるときは先に元の版を削除してください。

### PKG 版

`peglane-<バージョン>-macos-arm64.pkg` をログイン中の Mac で実行します。アプリは `/Applications/Peglane.app` に入り、`/usr/local/bin/peglane` から CLI を呼び出せます。デーモンはログインユーザーの `~/Library/LaunchAgents/com.owayo.peglane.daemon.plist` に登録されます。別のファイルがすでに CLI 用のパスを使っている場合はインストールを中止します。

削除するときは Peglane を終了し、ログイン中のユーザーで次を実行します。アプリと CLI の削除には管理者権限が必要です。

```bash
bash /Applications/Peglane.app/Contents/Resources/agent.sh uninstall
```

どちらの OS でも、アンインストール後に設定とカード、添付が残ります。MCP とフックを設定した場合は、CLI の削除前に利用中の AI の設定も確認してください。

## 配布と検証

アーカイブ版は Windows が `peglane-<バージョン>-x86_64-pc-windows-msvc.zip`、Mac が `peglane-<バージョン>-aarch64-apple-darwin.tar.gz` です。アーカイブを展開しても PATH と自動起動は登録されません。[デーモンがアプリの場所を確認する](../docs/adr/0001-per-user-daemon.md)ため、CLI とデスクトップの実行ファイルは同じフォルダに置きます。

展開先で端末を開き、Windows では `.\peglane.exe daemon`、macOS では `./Peglane.app/Contents/MacOS/peglane daemon` を実行してからアプリを起動します。

[リリース手順](../docs/development.ja.md#ci-とリリース)に従って公開します。配布物を受け取ったら、Windows は `Get-FileHash`、macOS は `shasum -a 256` でファイルのハッシュを算出し、同じリリースの `SHA256SUMS-<バージョン>.txt` と照合してください。

インストーラーは両 OS とも未署名です。macOS アプリにはアドホック署名を施します。Apple の公証は受けていません。
