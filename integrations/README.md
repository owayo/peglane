# resolve-github-issues との連携

現行版の `resolve-github-issues` は Peglane を自動検出します。`rgi.py progress --help` が使える場合、下記のパッチは不要です。着手から PR・CI・クローズまでの進捗は各カードに記録されます。実装や検証を始めるときは、統括セッションが段階を指定します。

```sh
python "$HOME/.claude/skills/resolve-github-issues/scripts/rgi.py" progress --run RUN_ID --unit issue-12 --stage testing
```

通信が途中で切れたら、同じ実行で `progress --run RUN_ID --sync` を使い、未反映の進捗や着手の解除を再送します。保留や PR のレビュー待ちでは着手を保持します。GitHub で閉じたことを確認できた Issue だけを完了にします。

## 旧版向けの着手確認パッチ

`resolve-github-issues.patch` は Windows 版の `rgi.py`（最終更新 `b757636`）と同じ構成の旧版に、着手確認と解除を追加します。上記の進捗コマンドは含みません。Peglane をビルドしても既存のスキルは変わりません。

Peglane のリポジトリで以下を実行すると、適用できるかを確認できます。PowerShell と macOS のシェルで同じコマンドを使えます。

```sh
git -C "$HOME/.claude/skills" apply --check "$PWD/integrations/resolve-github-issues.patch"
```

確認が通ったら、同じコマンドから `--check` を外すと適用できます。テストはスキルの `resolve-github-issues/scripts` で `python -m unittest discover -s tests -p test_cli.py -k peglane` を実行します。GitHub と Peglane への接続はテスト用に置き換えます。

- `start` 時に PATH 上に `peglane` がなければ、従来の動作を保ちます。導入済みでデーモンに届かない場合は停止します。連携の有無は実行ごとに記録します。
- `start` と `refresh` は別のセッションが着手中の Issue を見送ります。`assign` と `adopt-pr` は着手が許可されたときにだけ進みます。`needs_confirmation` が返ったら、ほかの PC の作業状況や GitHub の担当を利用者と確認してください。
- `publish`、`pr`、`merge` の前に着手者と世代を確認します。PR 番号はボードに反映し、`merge`、`unassign`、`abandon` の後に着手を解除します。GitHub への書き込みは引き続きスキルが担当します。
