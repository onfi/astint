# astint

**頼むな、通り道に置け。**

[English](../README.md)

AIに「commitする前にlintして」と頼むと、毎回トークンがかかり、しかもAIが覚えていたときしか効きません。通り道に関門を置けば、人でもAIでも、覚えていてもいなくても、必ず通ります。

ただし、邪魔な関門はすぐに外されます。残るのは、あることに気づかない関門だけです。

- **正しければ、黙っている。** 出力なし、トークンなし、数ミリ秒
- **間違っていれば、次の一手を言う。** どこを、どう直すかを1行で

astintは、そういう関門の実例として作ったものです。いま使っているlinterの設定をそのまま読み、構文だけで確かに言えることだけを調べ、本物のlinterの**手前**で動きます。本物の代わりにはなりません。

## どう見えるか

問題がないとき:

```console
$ astint src
$
```

壊れているとき:

```console
$ astint .
api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
web/src/App.vue:2:8: error[syntax] `<p>` is never closed: add `</p>`
web/src/api.js:4:1: error[eslint/no-debugger] remove `debugger`
error[fix] 2 files can be fixed by running:
  (cd web && npx prettier --write src/api.js src/list.js)
```

astint自身は整形をしません。本物のformatterで直るものは、件数がいくつあっても、実行すべきコマンドを1回だけ示します。スペース2つを4つに直すために、トークンや人の注意を使うべきではないからです。

## 軽いものから通す

```
astint  →  本物のformatter  →  本物のlinter
```

構文が壊れていれば、重い道具もどのみち失敗します。ただ、気づくのが遅くなるだけです。先に止める費用は、ほとんどかかりません。

| 正しい5ファイル | astint | 本物 |
|---|---:|---:|
| [vuejs/core](https://github.com/vuejs/core) | 31ms | 2,806ms（ESLint、Prettier） |
| [expressjs/express](https://github.com/expressjs/express) | 9ms | 716ms（ESLint） |
| [pallets/flask](https://github.com/pallets/flask) | 16ms | 40ms（Ruff） |

vuejs/coreなら、90回のcommitのうち1回でも間違いを見つければ元が取れます。Flaskではあまり得をしません。Ruffがすでに、ここで言う「よい関門」だからです。

<sub>WSL2上の、他の処理も動いているノートPCで計測した中央値（2026年12月）。信じる前に、自分のリポジトリで試してください。</sub>

## どこに置くか

確認が重いと、置き場所を1つに絞ることになります。数ミリ秒で終わるなら、選ぶ必要がありません。

| 場所 | 動かすもの |
|---|---|
| 保存したとき、AIがファイルを編集した直後 | astint |
| `git commit` | astint。通ったら本物 |
| CI | 本物 |

それぞれの設定例は[usage.md](usage.md)（英語）にあります。

## なぜAIを使わないのか

括弧が閉じているかどうかは、知能に尋ねることではありません。約8,000行の素朴なコードが、数ミリ秒で、毎回同じ答えを返します。

このことは、以前よりずっと重要になりました。AIは1つの作業のために「直して確かめる」を何十回も繰り返します。その輪の中の1秒は、何十回も支払うことになります。モデルは考える必要のあるところに使い、残りは素朴なものに見張らせておけばよいのです。

そして、こうした道具は作りやすくもなりました。astintはAIとの対話で書かれています。実際のコードを使い、本物のparserやlinterとの照合を何度も繰り返して作りました。作るにはモデルが要りましたが、動かすのには要りません。

## できないこと

- **linterではありません。** 型もスコープも、コードの意味も分かりません。対応しているruleは少数です。見送ったruleとその理由は`astint config <file>`で確認できます。
- **見逃す構文エラーがあります。** 括弧、ブロック、文字列、タグだけの、わざと浅い構文木を使っています。`;`の抜けには気づきません。
- **本物が通すコードは止めないようにしています。** 迷ったら黙ります。分かっている例外は、HTMLの閉じタグの抜けです。ブラウザやPrettierは黙って補いますが、astintは指摘します。
- **考え方を示すための実装です。** これを見て自分の関門を作ってもらえたら、役目は果たせています。

## 試す

```sh
cargo install --path .
astint path/to/your/repo
```

対応する言語は、JavaScript、TypeScript、JSX、Vue、HTML、CSS、SCSS、Python、Ruby、ERB、PHP、Java、JSP、Go、Rust、Groovy、シェルスクリプト、JSON、YAML、TOMLです。ESLint、Prettier、Ruff、golangci-lint、Clippy、rustfmt、Checkstyle、Spotless、PHPCS、PHP-CS-Fixer、yamllint、Taploの設定を読みます。

- [使い方](usage.md)（英語）: option、終了コード、hook、linterの追加
- [ビルド](building.md)（英語）: テスト、開発用の道具、Windows
- [設計](SPEC.ja.md): 構文木と、設定を実行せずに読む仕組み
