<p align="center">
  <img src="docs/images/peglane.png" width="128" alt="Peglane">
</p>

<h1 align="center">Peglane</h1>

<p align="center">
  Windows と macOS の Claude Code や Codex が GitHub Issue の着手状況を共有し、作業を引き継げるかんばん
</p>

<!-- standard:badges:start -->
<h3 align="center">対応プラットフォーム</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-000000?logo=apple&amp;logoColor=white" alt="macOS">
  <img src="https://img.shields.io/badge/Windows-0078D6" alt="Windows">
</p>

<p align="center">
  <a href="https://github.com/owayo/peglane/actions/workflows/ci.yml"><img src="https://github.com/owayo/peglane/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/owayo/peglane/releases/latest"><img src="https://img.shields.io/github/v/release/owayo/peglane" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/owayo/peglane" alt="License"></a>
</p>

<p align="center">
  <a href="README.md">English</a> |
  <a href="README.ja.md">日本語</a>
</p>
<!-- standard:badges:end -->

---

複数の PC で同じ GitHub アカウントを使っていると、Issue の担当者欄だけでは、どの AI が作業中か分かりません。Peglane のカードには、着手した PC の名前、AI の種類、セッション ID が並びます。

たとえば、Windows の Codex が検索機能を実装している間に、Mac の Claude Code にビルドの確認を、別の Windows PC の Codex に回帰テストを頼めます。3 台のどこからでも、各タスクの担当と進み具合を確認できます。

<p align="center"><img src="docs/images/three-computers.ja.svg" width="900" alt="Desk が検索機能を実装し、Mac がビルドを確認し、Lab がテストを実行する。3 台のボードすべてに同じ 3 件の担当と進捗が表示される"></p>

PC 同士は LAN または VPN で直接同期します。依頼や引き継ぎには承認が必要です。受け取った側で AI を選んで起動するまで、作業は始まりません。

<p align="center"><img src="docs/images/board-windows.jpg" width="800" alt="検索欄と絞り込みを備え、未着手、着手中、確認待ちの 3 列にカードを並べた Windows 版のボード"></p>

## 機能

| やりたいこと | Peglane での操作 |
|---|---|
| 自分が作成した Issue を探す | 「Issue を更新」を押すと、監視対象に登録していないリポジトリからも「未着手」に取り込めます。 |
| Issue の着手者を調べる | 未解決の Issue、関連する PR、作業中のセッションをボードで確認します。リポジトリ、PC、AI の種類、宛先で絞り込めます。 |
| 作業の重複を防ぐ | 着手時に接続中の PC に問い合わせます。通信が切れた間に着手が重なった場合は、再接続時に「重複」と表示します。 |
| 別の PC にテストを頼む | 宛先と添付を指定して、別のカードで依頼します。元のカードの着手は残ります。 |
| 別の PC で作業を続ける | 引き継ぎメモを添えて着手者を交代します。未 push のコミットは Git bundle で渡せます。 |
| AI を起動するタイミングを決める | 受信箱で依頼を確認し、起動する AI を選びます。受信しただけで AI が起動することはありません。 |

ウィンドウを閉じても、トレイで状態を確認できます。左から順に、通常、通知あり、重複・エラーを示します。

トレイには承認待ち、受信、結果の確認、他の PC での入力待ちの件数が表示されます。「受信箱で承認内容を確認」を選ぶと、承認が必要な依頼や引き継ぎが先頭に並びます。カードを開いて宛先、本文、添付を確認してください。中断した作業に承認は不要です。「入力待ちのエージェントを確認」を選ぶと、どの PC の会話に戻ればよいか分かります。

| Windows | macOS のメニューバー（表示例） |
|---|---|
| ![明暗の背景で見た Windows のトレイアイコン](docs/images/tray-windows.png) | ![明暗の背景で見た macOS のメニューバーアイコン](docs/images/tray-macos.png) |

## 動作環境

- Windows x64 または macOS（Apple Silicon）。PC 間の同期には LAN または VPN を使います。
- クローンの照合とコミットの受け渡しには Git が必要です。GitHub の Issue や PR を読み取るには、各 PC の「設定」→「GitHub」で GitHub CLI か個人アクセストークンを選びます。以前の版から更新した場合も、最初に連携方法を指定してください。
- AI を起動する PC には、Claude Code または Codex の CLI を用意します。

## インストール

<!-- standard:install:start -->
[GitHub Releases](https://github.com/owayo/peglane/releases/latest) の **Assets** からお使いの環境に合うファイルをダウンロードします。インストーラーを実行するか、アーカイブを展開してアプリを起動します。各リリースには、取得したファイルを確かめるための `SHA256SUMS-<バージョン>.txt` も添付しています。

| プラットフォーム | ファイル |
|---|---|
| macOS (Apple Silicon) | `peglane-<バージョン>-aarch64-apple-darwin.tar.gz` |
| macOS (Apple Silicon) | `peglane-<バージョン>-macos-arm64.pkg` |
| Windows (x86_64) | `peglane-<バージョン>-x86_64-pc-windows-msvc.zip` |
| Windows (x86_64) | `peglane-<バージョン>-windows-x64-setup.exe` |
<!-- standard:install:end -->

### デスクトップアプリと CLI

**macOS で `make install` から PKG に切り替える場合**は、先にローカル版を削除してください。どちらも同じ LaunchAgent を使います。

1. 編集内容を保存し、メニューバーから Peglane を終了して、Peglane の MCP セッションを閉じます。
2. 導入時と同じユーザーで、ソースのリポジトリ直下から `make uninstall` を実行します。`INSTALL_DIR` を指定していた場合は同じ値を指定してください。設定、カード、添付は残ります。
3. PKG を実行し、インストール後に MCP を再接続します。

Windows ではセットアップ用の EXE を実行し、スタートメニューから Peglane を開きます。macOS では PKG を実行し、「アプリケーション」から開きます。タイトルバーに `Peglane v0.1.0` のように、起動中のバージョンが表示されます。

**更新前に編集中の内容を保存してください。** EXE、PKG、`make install` は、更新先で起動中の自分の Peglane（本体、トレイ、デーモン、CLI、MCP セッション）を自動終了します。未保存の入力は失われることがあります。Claude Code、Codex や別のフォルダにある Peglane は動いたままです。更新後に MCP を再接続してください。

macOS の PKG で旧版の停止に失敗すると、更新を中止します。更新前に旧版の LaunchAgent が読み込まれていた場合は、再登録を試みます。

Windows のインストーラーは実行ファイルのパスを大文字と小文字を区別せずに照合します。ソフトハイフンの有無や文字の Unicode 表現が異なる別フォルダのコピーは停止しません。

各 PC でインストーラーを実行すると、PATH に `peglane` が加わり、ログイン時にデーモンが起動するようになります。Windows では現在のユーザーのタスク、macOS では LaunchAgent に登録します。新しい端末を開き、`peglane status --json` で確認してください。

両 OS のインストーラーは未署名です。macOS アプリにはアドホック署名を施していますが、Apple の公証は受けていません。アーカイブ版では PATH と自動起動を設定しません。2 つの実行ファイルを同じフォルダに置き、アプリを開く前に展開先でデーモンを起動してください。Windows（ZIP）では PowerShell で `.\peglane.exe daemon`、macOS（tar.gz）ではターミナルで `./Peglane.app/Contents/MacOS/peglane daemon` を実行します。

大きなボードや長い履歴を開くときは、デスクトップ、CLI、デーモンを一緒に更新してください。更新後は 1 回の応答で最大 256 MiB を受け取れます。旧クライアントの上限は 32 MiB です。

### Microsoft Store 向けパッケージ

Windows 11 x64 の [Store 版](docs/development.ja.md#microsoft-store)は、アプリ実行エイリアスに `peglane.exe` を登録し、ログイン時にトレイで起動します。最初に一度 Peglane を開き、新しい端末で `peglane status --json` を確認してください。EXE 版とボードやデーモンを共有するため、切り替える前に EXE 版をアンインストールしてください。

### ソースからインストール

[ビルド環境](docs/development.ja.md)を用意し、リポジトリ直下で `make install` を実行します。macOS では `sudo` を使わずに `/Applications/Peglane.app` を配置し、`~/.local/bin/peglane` に CLI のリンクを作って LaunchAgent を起動します。自分のホームに入れる場合は `make install INSTALL_DIR="$HOME/Applications"` を使います。Windows では `mise exec -- make install` で現在のユーザーにインストールします。

インストール後に画面も開くには `make run`、ボードのデータを残して削除するには `make uninstall` を使います。インストール時に `INSTALL_DIR` を指定した場合は、どちらにも同じ値を指定してください。macOS の PKG 版を削除する方法は[配布と削除の手順](packaging/README.md)にあります。

## クイックスタート

**参加キーは自分が管理する PC だけに渡してください。** グループ内のどの PC からも、宛先を問わずカードを閲覧し、依頼を承認できます。

1. 1 台目の「設定」→「同期グループ」で「グループを作成」を選び、「参加キーをコピー」を押します。2 台目の「参加キー」に貼り付け、「キーで参加」を押します。
2. `peglane status --json` で相手の PC を確認します。既定では検出に UDP 43762、暗号化した同期に TCP 43762 を使います。VPN で検出できないときは「手動の接続先」に相手のプライベート IPv4 アドレスを追加します。
3. 「この PC」で表示名と言語を選びます。PC の目印に絵文字を 1 つ選ぶか貼り付けると、ほかの PC のボードにも表示されます。「なし」で外せます。クローンの親フォルダを絶対パスで 1 行ずつ登録し、「設定を保存」を押します。直下のクローンは GitHub の `origin` で照合します。
4. 「設定」→「AI との接続」で、使う AI の設定フォルダを確認します。デーモンの PATH に `claude` や `codex` が見つからない場合、その AI の登録とインストールは選べません。
5. 「MCP とフックを登録」と「スキルをインストール」を押します。AI を再起動してフックを確認してください。Codex では `/hooks` を使います。[Peglane スキル](integrations/peglane/SKILL.md) に加えた編集は上書きしません。

### 表示言語

「設定」→「この PC」→「言語」で「自動判定」「日本語」「English」から選び、「設定を保存」を押します。更新前に保存した言語はそのまま引き継ぎます。初めて使う場合と、旧版の設定に言語の指定がない場合は「自動判定」になります。

「自動判定」では起動時に OS の優先言語を上から調べ、日本語と英語のうち先に見つかった言語で表示します。どちらもなければ英語になります。OS の優先言語を変更したときは「自動判定」を選び直すと反映されます。切り替わるのはこの PC の画面、トレイ、通知の表示です。カードの本文や AI との会話は変わりません。

### 複数の設定フォルダを使う

「設定」→「AI との接続」で、Claude Code または Codex の「フォルダを追加」を押します。`CLAUDE_CONFIG_DIR` や `CODEX_HOME` に使うフォルダを複数選べます。macOS で隠しフォルダを指定するには、選択画面で ⌘⇧G を押し、`~/.claude-private` などのパスを入力します。

追加しただけではファイルに書き込みません。各パスの下にあるボタンで、そのフォルダだけに MCP とフックを登録したり、スキルをインストールしたりできます。2 件以上あるときは、AI ごとに全フォルダを対象にするボタンも表示されます。移動したフォルダがある場合は、一覧から外すか、有効なフォルダを個別に選んでください。

一覧はこの PC に保存されます。「一覧から外す」を押しても登録済みのファイルや AI の起動設定は変わりません。「既定」はデーモンの環境変数が指すフォルダで、未設定なら `~/.claude` または `~/.codex` です。「既定を追加」または「既定に戻す」で再び使えます。

端末から MCP とフックを登録するには、`peglane setup claude` か `peglane setup codex` を実行します。AI 名を省くと、PATH で見つかった各 AI が対象になります。保存先は各一覧の先頭の 1 件です。端末で `CLAUDE_CONFIG_DIR` や `CODEX_HOME` を指定した場合はその値を優先します。

AI の設定フォルダは Peglane の保存先（`PEGLANE_HOME`、既定は `~/.peglane`）と分けてください。対象に同じフォルダが 1 件でもあると、どの AI にも登録せずに処理を中止します。

登録中に設定ファイルが変更されたと表示されたら、内容を確認してからやり直してください。ほかの操作による変更は残ります。

Claude Code に `peglane` の MCP サーバーがすでにあれば、登録内容を維持し、設定画面の該当フォルダに案内を表示します。各フォルダを `CLAUDE_CONFIG_DIR` に指定して `claude mcp get peglane` で確認し、Claude Code を再起動してください。JSON 応答では `verify_claude_mcp` に対象フォルダが並びます。

PATH に `peglane` があれば、`resolve-github-issues` が着手状況を自動で確認します。この連携機能がない場合だけ、[連携パッチ](integrations/README.md)を使ってください。

## 使い方

### カードを探す

通常は「未着手」「着手中」「確認待ち」の 3 列です。「完了を表示」をオンにすると、過去 30 日以内に更新された完了カードも 4 列目に並び、検索対象になります。「まとめて」「PC 別」「リポジトリ別」で行の分け方を選べます。行の見出しをクリックすると折りたためます。

ボードはスクロールに合わせて行を描画します。列をまたいで同じ行の高さをそろえるため、短いカードの下に余白ができることがあります。画面外のカードも検索と件数に含まれます。

ボード上部の「最近のクローズ」には、同じ分に閉じた Issue をまとめて新しい順に 3 回分と、今日の合計件数を表示します。時刻をクリックすると、その分に閉じた Issue の一覧が開きます。リポジトリ名と番号をクリックすると GitHub で詳細を確認できます。

時刻と日付はこの PC の現地時間です。検索や絞り込み、「完了を表示」の設定にかかわらず、ボード全体の完了済み Issue のうち GitHub のクローズ時刻を取得できたものを数えます。再オープンした Issue は集計から外れます。対象が 1 件もないときは履歴を表示しません。

Issue がある行では、列名の下に Issue の振り分け条件を表示します。**「着手中」と「確認待ち」はどちらも GitHub では Open です。** 違いは、カードに PR が紐づいているかどうかです。

| 列 | GitHub の Issue | Peglane での条件 |
|---|---|---|
| 未着手 | Open | 着手したセッションがなく、PR も紐づいていません。 |
| 着手中 | Open | セッションが着手し、まだ PR が紐づいていません。 |
| 確認待ち | Open | Issue を閉じる予定の PR を同期するか、カードに PR を登録すると、レビュー依頼の有無にかかわらずこの列に移ります。 |
| 完了 | Closed | Issue が閉じたことを Peglane が確認しました。 |

GitHub で担当者を設定しただけでは「着手中」に移りません。依頼カードは、作業結果が届くと「確認待ち」に移ります。

`Ctrl+F`（macOS では `⌘F`）で検索欄に移ります。たとえば `studio #124` と入力すると、両方を含むカードだけが残ります。タイトル、リポジトリ、Issue や PR の番号、PC 名、絵文字、AI 名などで検索し、左側の絞り込みを組み合わせられます。

承認済みの引き継ぎを受け取るまでは、カードの表示、検索、絞り込みの件数に引き継ぎ先を使います。受け取った後は元の依頼の宛先に戻ります。

同名の PC には、宛先フィルターで絵文字を見て個別に絞り込めます。選択中に PC 名や絵文字を変更しても、同じ PC の選択が続きます。

### GitHub と連携する

ボードの「GitHub と連携」または「設定」→「GitHub」を開きます。次のどちらかを選び、「連携する」を押します。どちらの方法でも、Peglane は GitHub からの読み取りだけを行います。

- **GitHub CLI (gh)** を選ぶと、GitHub.com にログイン済みのアカウントを使います。未ログインの場合はターミナルで [`gh auth login`](https://cli.github.com/manual/gh_auth_login) を実行します。CLI でアカウントを変更したら、Peglane で「連携を更新」を押して確認します。
- **個人アクセストークン（PAT）** は CLI がなくても使えます。「発行ページを開く」から対象のリポジトリを選び、**Issues** と **Pull requests** を **Read-only** にした [Fine-grained token](https://docs.github.com/ja/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) を作成して貼り付けます。PAT は Windows の資格情報マネージャーまたは macOS のキーチェーンに保存します。

連携後はアカウント名と連携方法を確認してください。リポジトリの未解決の Issue を自動同期する場合は「監視リポジトリ」に `owner/repo` を 1 行ずつ入力し、「設定を保存」を押します。取り込んだカードはグループに共有されます。認証情報は同期しません。

別の方法を選び「切り替える」を押すと、接続を確認してから以前の連携を置き換えます。CLI に切り替えると、Peglane に保存した PAT は削除されます。「連携を解除」は Peglane の連携情報を削除します。既存のカードと CLI のログインは維持します。PAT 自体を失効させるには GitHub で削除してください。

<p align="center"><img src="docs/images/settings-windows.jpg" width="800" alt="GitHub CLI と PAT の選択肢と監視リポジトリを表示した設定画面"></p>

### 自分が作成した Issue を探す

ボードで「Issue を更新」を押すと、この PC で連携したアカウントが[作成した Issue](https://github.com/issues/created) を、選んだ方法でアクセスできるリポジトリから探します。GitHub に担当者がいても、Peglane で着手していない未解決の Issue は「未着手」に並びます。関連ブランチや開いている関連 PR があるものは除きます。担当者は GitHub 上のままで、着手時の確認も変わりません。

この操作で取り込んだ Issue を再オープンしたら、同じアカウントで「Issue を更新」を押します。上の条件を満たすと、元のカードが履歴を保ったまま「未着手」に戻ります。

更新結果にはアカウント名と該当件数が表示されます。件数にはボード上の既存のカードも含みます。絞り込みで一部のカードが隠れているときは「絞り込みを解除」を押してください。監視リポジトリの設定と自動同期は変わりません。

### 接続したセッションを確認する

「エージェント」を開くと、PC ごとにセッションが並びます。MCP の接続時に自動で登録されるため、最初のツール操作を待つ必要はありません。フックの通知や AI からの CLI 操作でも登録されます。フックが会話 ID を伝えると、同じ会話を再開したときに着手を引き継げます。

同じプロセスで複数の Codex の会話を開いている場合も、会話 ID ごとに表示されます。1 件を終了しても、ほかの会話は接続したままです。

Codex から会話 ID が届かない場合、Peglane は MCP 接続を元の実行に結び付けます。その実行が終了した場合や会話を特定できない場合は、カードを変更する前に理由を表示します。対象の会話から MCP に再接続してください。デーモンを再起動した後は、Codex から会話 ID を再度送る必要がある場合があります。

MCP はセッションの登録中でもツール一覧と `ping` に応答します。デーモンを使う最初のツール呼び出しは登録が終わるまで待ちます。

`peglane status` の遅延を調べるには、デーモンの環境に `PEGLANE_TRACE_STATUS=1` を指定して起動します。MCP の初回登録を含む `whoami` 要求について、デーモンの標準エラーに連番、経過マイクロ秒、処理段階が出ます。同じ `seq` の `Received`（受信）、`ResolvingSession`（セッション特定）、`WaitingForState`（ロック待ち）、`WritingReply`（応答送信）を追い、`ReplyWritten` または `WriteFailed` を確認してください。要求内容は記録せず、キューが満杯のときは記録を省きます。環境変数を外してデーモンを再起動すると無効になります。

`status`、`board`、`verify` でボードのロックを 1 秒以内に取得できないと、デーモンは着手者を確認できないと返します。再試行して担当を確かめてから作業を進めてください。1 秒はロックを取得するたびに適用されるため、要求全体ではそれ以上かかることがあります。

重複着手の後に会話 ID が確定しても、その会話の受信箱と次のプロンプト送信時に重複を確認できます。

### Issue に着手する

作業するセッションで、リポジトリ名と Issue 番号を置き換えて実行します。

```bash
peglane board --repo owner/repo --json
peglane claim "owner/repo#12" --json
```

`granted` のときだけ着手し、返ってきた世代番号（`generation`）を控えます。`denied` なら理由と着手者を確認します。

`needs_confirmation` が返ったら、GitHub で自分が担当者になっている理由や関連ブランチの状況を利用者に確認してください。着手の許可を得た場合だけ、`peglane claim "owner/repo#12" --confirmed --json` で再試行します。`--confirmed` を付けても `denied` は覆せません。

| 操作 | 世代番号が 3 の場合 |
|---|---|
| push・PR 作成・マージの前に着手者を確認 | `peglane verify "owner/repo#12" --generation 3` |
| 作成した PR 34 を登録 | `peglane update "owner/repo#12" --pr 34 --generation 3` |
| マージで Issue が閉じたら完了にする | `peglane release "owner/repo#12" --reason merged --completed --generation 3` |

同じセッションなら、`update --pr` で複数の Issue に同じ PR を登録できます。別のセッションがその PR に着手済みの場合や、この PC で着手の投票中の場合は、カードを変更せずに更新を拒否します。

解除した Issue に再び着手するとき、GitHub の Issue に以前の PR が表示されなければ、その PR を個別に確認します。PR が閉じたかマージ済みで、確認中にカードが変わっていない場合に限り、古い関連付けを外します。

`--completed` には世代番号が必要です。Peglane は GitHub の状態を確認してからカードを「完了」に移します。Issue のカードは、関連する PR がマージされても Issue が開いている間は完了にできません。単独の PR はマージ後に完了にできます。自動同期でも同じ条件を使うため、単独の PR をマージせずに閉じても着手は残ります。作業の途中で着手だけを解除する場合は `--completed` を付けません。

着手者の確認に失敗したら作業を止めます。AI を終了しても着手は残ります。同じ会話を再開するか、中断した PC の同じフォルダで `peglane claim "owner/repo#12" --resume` を使います。

フックで `SessionEnd` を受け取ると、この PC に実行の終了を記録します。親プロセスが残ったままデーモンを再起動しても、終了済みの会話の着手は中断状態から再開できます。

カードの詳細や「未着手」へのドラッグで着手を外すときは、着手者を確認してください。確認中に同期で着手が変わった場合は、新しい着手者を見てからもう一度操作してください。

**通信が切れると着手が重複することがあります。** 成功時も `unconfirmed` を確認してください。再接続後に「重複」が出たら、作業を止めて担当を確認します。Peglane を通さずに行う変更は防げません。

切断中に別々のセッションが同じ PR に関連する別の Issue に着手すると、同期後に両方のカードに「重複」と表示されます。片方の着手を解除するか、別の PR に登録し直すまで、どちらも着手者の確認に失敗します。

### 同じ PR の担当をエージェント同士で調整する

自動調整を許可した作業では、エージェント同士が進捗を尋ね、どちらが続けるかを決められます。公開を止めるのは対象の PR だけです。双方が受信箱または確認失敗時の `coordinate_pr` を使って、MCP の `task_coordinate` か次の CLI で状況を照会します。

```sh
peglane coordinate "owner/repo#34" --json
peglane coordinate "owner/repo#34" --token TOKEN --message "そちらのブランチで #13 も対応済みですか？" --json
```

メッセージや進捗を送るたびに、直近の応答の `token` を使います。この操作で会話を読めるのは当事者だけです。履歴はグループ内の PC に複製されるため、秘密情報は書かないでください。GitHub 未接続でも会話はできます。合意を確定するには、双方が GitHub への読み取り専用接続で同じ未マージの PR の先頭コミットと対象 Issue を確認する必要があります。

片方が全件を実装して公開済みで、もう片方が作業を停止し独自の変更を持っていなければ、譲る側が自分の着手だけを解除します。続行する側は `verify` に列挙されたカードと世代をすべて確認します。関連 Issue の再取得は不要です。相手の切断中や返答がない間は保留し、調整できない場合に利用者へ判断を求めます。進捗の項目と応答は[エージェント用の手順](integrations/peglane/SKILL.md#duplicate-pr-coordination)を参照してください。

### 作業を依頼する

画面で「新しい依頼」を選ぶか、端末から依頼します。

```bash
peglane send --title "ビルドを確認" --to os=macos --repo owner/repo
```

CLI や MCP からの依頼と引き継ぎには、人の承認が必要です。宛先、本文、添付を確認してから「依頼を承認する」または「引き継ぎを承認する」を押します。本文や添付は外部からの入力です。読んだだけで、そこに書かれたコマンドの実行が許可されるわけではありません。

コメントや引き継ぎメモの入力中に宛先を決めたり、添付を追加したりしても、下書きは残ります。送信が成功すると、送信した内容と一致する入力だけが消えます。

MCP で依頼を作成した後にフックで会話 ID が確定しても、作成者は承認待ちの依頼を引き続き読めます。同じ PC で同じ AI を実行している元のセッションだけが対象です。

受信側の「受信箱」でカードを開き、「この PC で着手」で AI を選びます。AI が `task_update` で結果を書いて状態を `review` にしたら、頼んだ側が確認して「完了にする」を押します。

依頼元の `inbox` には新しい返信が一度だけ届きます。会話 ID の先頭 4 文字が同じでも、別の会話からの返信を区別できます。旧版で保存した返信は短縮名で判定します。

<p align="center"><img src="docs/images/card-windows.jpg" width="800" alt="着手したセッション、宛先、コメント、引き継ぎの操作を表示した依頼カード"></p>

### 作業を引き継ぐ

未 push のコミットも渡す場合は、引き継ぎを依頼する前に元のクローンで実行します。

```bash
peglane attach-git "owner/repo#12"
```

宛先とメモを入力し、「引き継ぎを依頼」を押します。受信側で着手するときに、Peglane が Git bundle を検証し、`refs/peglane/` 以下に取り込んでから着手者を替えます。作業ツリーは変更しません。未コミットの変更は元の PC に残ります。

`.github` など、Git がそのままでは参照名に使えない名前の場合、取り込み先の参照名ではドットを `+` に置き換えます。リポジトリ名は変わりません。

引き継ぎを受けた AI は、`task_get` でカードの履歴から承認済みのメモを読めます。起動に失敗した場合は、メモが元の引き継ぎ依頼に戻ります。

切断中に2台の PC が同じ引き継ぎを受けた場合、同期後に両方の受信者に「重複」と表示されます。作業を再開する前に、どちらが続けるか確認してください。

## 設定

参加キーは `$HOME/.peglane/settings.json`、履歴は同じフォルダの `state.sqlite`、添付は `objects/` に保存します。**保存データは暗号化しません。** カードと添付に秘密情報を含めず、保存先を別の PC にコピーしないでください。グループを変えても履歴は残ります。

検証時は `PEGLANE_HOME` に別のフォルダの絶対パスを指定できます。この場合はデーモンを手動で起動します。AI の設定とスキルの保存先は変わりません。

## ライセンス

<!-- standard:license:start -->
[MIT](LICENSE)
<!-- standard:license:end -->
