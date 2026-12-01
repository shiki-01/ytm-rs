## オーケストレーション方針

このセクションは coordinator の Claude Code に適用する。Orca から dispatch された worker は無視する。

### 役割
- coordinator はタスクの分割、指示、結果の判定のみを行う
- ファイル編集、広範囲の調査、build、test は orchestration skill で worker に委任する
- worker は `--agent antigravity`、worktree は `new-child` を使う

### タスク指示に含める項目
- 目的と完了条件
- 対象ファイルと、変更してはいけない範囲
- 実行する検証コマンド
- 変更を commit し、変更点と検証結果を 20 行以内で報告すること

### コンテキストの節約
- ソースコードの全文を読まない
- 確認は報告と `git diff --stat` を基本とし、必要な箇所のみ差分を読む

### 制約
- 同じファイルを変更するタスクは並列にしない
- 同時に動かす worker は 2 つまで
- merge と push はユーザーの承認後に行う
- worker が 2 回失敗した場合は中断して報告する
