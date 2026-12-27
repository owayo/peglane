# Peglane プライバシーポリシー

2026 年 12 月 27 日更新 · [English](#peglane-privacy-policy)

Peglane は自分の PC の間で開発作業を共有するアプリです。開発者の owayo はボードを保管するサーバーを運営していません。Peglane には、ボードの内容や利用統計を開発者に送る機能はありません。

## この PC に保存する情報

カード、コメント、添付ファイル、表示名、PC の識別子、同期グループの情報と設定は、既定でホームフォルダーの `.peglane` に保存します。`PEGLANE_HOME` を指定した場合はそのフォルダーを使います。デーモンは作業の担当や中断を判別するため、実行中のプロセス、エージェントのセッション識別子、作業フォルダー、Git のリポジトリやブランチを確認します。

ボードや設定はアプリで確認できます。データフォルダーには参加キーも含まれます。OS のユーザーアカウントとファイルのアクセス権で保護し、フォルダーごと共有しないでください。

## PC 間の同期

同期グループを設定すると、Peglane は LAN または VPN 上で接続先を検出します。グループ内の PC は暗号化した通信で、カード、コメント、GitHub から取り込んだ情報、添付ファイル、PC の表示名、担当セッションの識別子や作業状況などを共有します。コミットの引き継ぎに使う Git bundle にはソースコードや履歴が含まれます。

**宛先を指定したカードも、グループ内のほかの PC から読めます。** 参加キーは自分が管理する PC だけに渡してください。同期は一時停止できます。すでに他の PC に届いたデータは、その PC に残ります。

## 外部サービスと連携する場合

- GitHub 連携を有効にすると、Peglane は GitHub にアカウント、リポジトリ、Issue、プルリクエストについて読み取り専用の問い合わせを行います。非公開リポジトリのタイトルや担当者名も、取り込んだカードの一部としてグループで共有されます。GitHub CLI の認証情報や個人アクセストークンは同期しません。Peglane に登録したトークンは Windows 資格情報マネージャーまたは macOS キーチェーンに保存します。
- MCP やフックを設定すると、連携したクライアントはボードの情報を読んだり、作業状況を更新したりできます。依頼の受信だけで AI は起動しません。起動したエージェントが作業内容やファイルを提供元に送信する場合があります。連携先の設定やプライバシーポリシーも確認してください。

## 連携の解除と削除

GitHub との接続は設定で解除できます。必要に応じて GitHub 側でトークンを失効させてください。MCP、フック、スキルの登録は各クライアントの設定先に残るため、使わない場合はそこで削除してください。

アンインストール後もボードのデータは残ります。完全に削除するには、必要なファイルを退避し、アプリとデーモンを終了してから、各 PC でデータフォルダーを削除してください。外部サービスに送ったデータの削除方法は各サービスで確認してください。

お問い合わせは [GitHub Issues](https://github.com/owayo/peglane/issues) で受け付けます。投稿は公開されます。個人情報、参加キー、トークン、非公開の作業内容は書かないでください。

# Peglane privacy policy

Updated December 27, 2026

Peglane helps you coordinate development work across your own computers. The developer, owayo, does not host your board. Peglane does not send board data or usage analytics to the developer.

## On your computer

Peglane stores cards, comments, attachments, display names, computer identifiers, sync group information and settings in `.peglane` in your home directory by default. If you set `PEGLANE_HOME`, it uses that directory instead. To identify the session working on a task and detect interruptions, the daemon checks running processes, agent session identifiers, working directories, Git repositories and branches.

You can view the board and settings in the app. Your data directory also contains your group key. Protect it with your operating system account and file permissions. Keep the directory private.

## Sync between computers

When you set up a sync group, Peglane discovers peers on your LAN or VPN. Group members exchange cards, comments, imported GitHub data, attachments, computer names, session identifiers and work status over encrypted connections. A Git bundle attached to a handoff can contain source code and commit history.

**Every computer in the group can read a card, even when you address it to a specific computer.** Only give the group key to computers you control. You can pause sync. Copies already delivered to other computers remain there.

## Optional integrations

- When you connect GitHub, Peglane makes read-only requests to GitHub for account, repository, issue and pull request information. Imported cards can share titles and assignee names from private repositories with your group. Peglane does not sync GitHub CLI credentials or personal access tokens. Tokens you enter in Peglane are stored in Windows Credential Manager or macOS Keychain.
- When you configure MCP or hooks, connected clients can read board data and update work status. Receiving a request never launches an agent on its own. Agents you launch may send task details or files to their providers. Review the settings and privacy policies of the services you use.

## Disconnecting and deleting data

Disconnect GitHub in Settings and revoke your token on GitHub if needed. Remove MCP, hook and skill registrations from each client’s configuration when you stop using them.

Uninstalling Peglane leaves board data in place. To remove it, back up any files you need, stop the app and daemon, then delete the data directory on each computer. Check each external service for instructions on deleting data sent to it.

Contact the developer through [GitHub Issues](https://github.com/owayo/peglane/issues). Posts are public. Omit personal information, group keys, tokens and confidential work.
