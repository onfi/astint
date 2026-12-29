# astint

**Fail fast, as an agent.**（AIにこそ、速い失敗を）

[English](../README.md)

AIが2回目の編集で括弧を壊しても、気づくのは20回編集したあとのcommit、ということがよくあります。そのころには間違いの上に作業が積み重なっていて、読み直して戻るところから始まります。

その場で気づけたはずです。コーディングエージェントには、編集のたびにコマンドを動かすhookがあります。数ミリ秒で終わり、トークンも使わない確認をそこに置けば、間違いはその場で失敗します。AIは、何をしていたかをまだ覚えているうちに直せます。

```sh
astint install claude-code   # codex、cursor、copilot、antigravityも同様
```

プロンプトで頼む必要はありません。「終わったらlintして」は毎回トークンがかかり、AIが覚えていたときしか効きません。hookは必ず動きます。

ただし、編集のたびに動く確認は、あることに気づかないくらいでなければなりません。

- **正しければ、黙っている。** 出力なし、トークンなし、数ミリ秒
- **間違っていれば、はっきり言う。** どこが、どう壊れているかを1行で

astintは、そういう確認の実例として作ったものです。分かるのは構文だけで確かに言えることに限られ、本物のlinterの代わりにはなりません。

## 2つの場所、2つの役目

| | 編集のたび | `git commit` |
|---|---|---|
| **役目** | 速く失敗する | しっかり確かめる |
| **動かすもの** | astint | 本物のformatter、linter、型検査 |
| **時間** | 数ミリ秒 | 必要なだけ |
| **見るもの** | 構文の壊れ | すべて |

**astintの居場所は、エージェントのhookです。** まずここから始めてください。

**commitのhookは、本物のvalidatorの場所です。** しっかり確かめるのはここで、astintでは代わりになりません。それでも、本物の直前に通しておくと得をします。構文が壊れていれば、重い道具もどのみち失敗します。ただ、気づくのが遅くなるだけです。

```
astint  →  本物のformatter  →  本物のlinter
```

先に通す費用は、ほとんどかかりません。

| 正しい5ファイル | astint | 本物 |
|---|---:|---:|
| [vuejs/core](https://github.com/vuejs/core) | 31ms | 2,806ms（ESLint、Prettier） |
| [expressjs/express](https://github.com/expressjs/express) | 9ms | 716ms（ESLint） |
| [pallets/flask](https://github.com/pallets/flask) | 16ms | 40ms（Ruff） |

vuejs/coreなら、90回のcommitのうち1回でも間違いを見つければ元が取れます。Flaskではあまり得をしません。Ruffがすでに、ここで言う「速い確認」だからです。

<sub>WSL2上の、他の処理も動いているノートPCで計測した中央値（2026年12月）。信じる前に、自分のリポジトリで試してください。</sub>

どちらか一方でも両方でも、一度設定すれば手元の全リポジトリに効きます。手順は[Getting started](getting-started.md)（英語）にあります。CIでも本物を動かし続けてください。

## どう見えるか

編集の直後は構文の壊れだけを調べ、AIに1行を届けます。

```
/home/you/app/api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
```

コマンドラインとcommitでは、いま使っているlinterの設定にも従います。

```console
$ astint .
api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
web/src/App.vue:2:8: error[syntax] `<p>` is never closed: add `</p>`
web/src/api.js:4:1: error[eslint/no-debugger] remove `debugger`
error[fix] 2 files can be fixed by running:
  (cd web && npx prettier --write src/api.js src/list.js)
```

問題がなければ、何も出しません。

設定は要りません。必要なら[`.astint.toml`](usage.md#astinttoml)（英語）で、検査を緩めたり、「チームでは許されるけれど、自分は譲れない」ことを書いたりできます。`~/.astint.toml`に「public classにはJavadocが必須」と書いておけば、どのリポジトリでも、AIが書き忘れた直後に届きます。チームで決めたことは、これまでどおり本物のlinterに書いてください。

astint自身は整形をしません。本物のformatterで直るものは、件数がいくつあっても、実行すべきコマンドを1回だけ示します。スペース2つを4つに直すために、トークンや人の注意を使うべきではないからです。

## なぜAIを使わないのか

括弧が閉じているかどうかは、知能に尋ねることではありません。約1万行の素朴なコードが、数ミリ秒で、毎回同じ答えを返します。

このことは、以前よりずっと重要になりました。AIは1つの作業のために「直して確かめる」を何十回も繰り返します。その輪の中の1秒は、何十回も支払うことになります。モデルは考える必要のあるところに使い、残りは素朴なものに見張らせておけばよいのです。

そして、こうした道具は作りやすくもなりました。astintはAIとの対話で書かれています。実際のコードを使い、本物のparserやlinterとの照合を何度も繰り返して作りました。作るにはモデルが要りましたが、動かすのには要りません。

## できないこと

- **linterではありません。** 型もスコープも、コードの意味も分かりません。対応しているruleは少数です。見送ったruleとその理由は`astint config <file>`で確認できます。
- **見逃す構文エラーがあります。** 多くの言語では、括弧、ブロック、文字列、タグだけの浅い構文木を使っていて、`;`の抜けには気づきません。Go、GraphQL、Java、JSON5、Lua、Python、RBS、TOML、Zigだけは、仕様どおりの文法で調べます。
- **本物が通すコードは止めないようにしています。** 迷ったら黙ります。分かっている例外は、HTMLの閉じタグの抜けです。ブラウザやPrettierは黙って補いますが、astintは指摘します。
- **考え方を示すための実装です。** これを見て自分の道具を作ってもらえたら、役目は果たせています。

## 試す

```sh
mkdir -p ~/.local/bin
curl -fsSL "https://github.com/onfi/astint/releases/latest/download/astint-$(uname -s)-$(uname -m).tar.gz" | tar xz -C ~/.local/bin

astint install claude-code   # 編集のたびに。codex、cursor、copilot、antigravityも同様
astint install git           # 任意: commitのたびに、本物の手前でも
```

約60の言語の構文を調べます。linterの設定にも従うのは、JavaScript、TypeScript、JSX、Vue、HTML、CSS、SCSS、Python、Ruby、ERB、PHP、Java、JSP、Go、Rust、Groovy、シェルスクリプト、JSON、YAML、TOMLです。ESLint、Prettier、Ruff、golangci-lint、Clippy、rustfmt、Checkstyle、Spotless、PHPCS、PHP-CS-Fixer、yamllint、Taploの設定を読みます。

C、C++、C#、Kotlin、Swift、SQL、XML、Dockerfileなど[ほかの多くの言語](usage.md#languages)（英語）は、構文だけを調べます。これらはどれも[短い文法ファイル](../languages)で書いてあり、ビルドのときにRustへ変換されます。

- [Getting started](getting-started.md)（英語）: エージェントとcommitへの設定、緩め方
- [使い方](usage.md)（英語）: option、終了コード、hook、linterの追加
- [ビルド](building.md)（英語）: テスト、開発用の道具、Windows
- [設計](SPEC.ja.md): 構文木と、設定を実行せずに読む仕組み

## ライセンス

[MIT](../LICENSE)。依存crateのライセンスは、各リリースの`THIRD-PARTY-LICENSES.txt`にあります。
