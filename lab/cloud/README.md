# クラウドVM「memlab」の作り方（Hetzner Cloud）

WSL2 では zswap が使えず、実験用と普段使いの Ubuntu が同じカーネルを共有するため、
実験はクラウドVMに移しました（理由は [ADR-0003](../../docs/adr/0003-move-to-cloud-vm.md)）。

## 使うもの
| 項目 | 内容 |
|---|---|
| サービス | Hetzner Cloud（ドイツ。アカウント作成と支払い登録は**ご自身で**） |
| サーバー | **CX23**：x86 2vCPU / メモリ 4GB（密度の測定はこの大きさ前提。ADR-0013） |
| 料金 | 約 €0.0136/時間（上限 €8.49/月、税・IPv4 別）。2026年6月改定後の価格 |
| OS | Ubuntu 24.04 |
| 場所 | Nuremberg / Falkenstein / Helsinki のどれでも（日本から遠いので SSH は少し遅れます） |

**お金の節約のコツ**：Hetzner は**電源を切っても課金が続きます**。使い終わったら**サーバーを削除**してください。
`cloud-init.yaml` があるので、次回は 10〜15 分で同じ環境を作り直せます（k3s と Rust の導入を含む）。週10時間（月40時間）使っても約 €0.55 です。

> CX シリーズは在庫切れで作れないことがあります（2026年秋に報告あり）。その場合は場所を変えるか、
> CAX21（ARM 4vCPU / 8GB、€10.49/月上限）を選んでください。k3s も Rust も ARM で動きます。

## 手順

### 1. アカウントを作る（ご自身で）
1. https://www.hetzner.com/cloud でアカウントを作り、支払い方法を登録します。
   本人確認に少し時間がかかることがあります。
2. Cloud Console で新しい **Project** を作ります（名前は `mem-density` など）。

### 2. SSH 鍵を作る（WSL2 の Ubuntu で）
SSH 鍵は「パスワードの代わりに使う、鍵と錠前のペア」です。秘密鍵（鍵）は手元に残し、公開鍵（錠前）を VM に置きます。
WSL2 は VM に接続する「手元の端末」として使うだけです（メモリ実験は VM の中で行います）。
```bash
ssh-keygen -t ed25519 -f ~/.ssh/memlab -C memlab   # パスフレーズは空のまま Enter 2回でOK
cat ~/.ssh/memlab.pub                              # これが公開鍵。コピーしておく
```
**秘密鍵（`~/.ssh/memlab`、.pub が付かない方）は誰にも渡さないでください。**

### 3. ファイアウォールを作る（Cloud Console で）
k3s は 6443 番ポートで管理用の窓口を開きます。インターネットに丸見えにしないため、SSH（22番）だけを、
**自分の家の IP アドレスからだけ**通します（理由は [ADR-0004](../../docs/adr/0004-vm-access-hardening.md)）。
1. WSL2 で自分のグローバル IPv4 を調べる：`curl -4 -s https://ifconfig.me; echo`
2. 左メニュー **Firewalls** → **Create Firewall**
3. Inbound rules を **TCP 22、Source IPs = `<手順1のIP>/32`** の1つだけにする
   （Any IPv4 / Any IPv6 は消す。ICMP は残してOK）
4. 名前を `memlab-ssh-only` にして作成

> **家の IP は変わることがあります**（ルーターの再起動などで）。ある日 `ssh memlab` が
> `Connection timed out` になったら、手順1で今の IP を調べ、Firewalls → `memlab-ssh-only` →
> ルールの Source IPs を書き換えてください。数秒で反映されます。
> Cloud Console の **Console（>_ ボタン）** はファイアウォールを通らないので、締め出されても VM には入れます。

### 4. サーバーを作る（Cloud Console で）
**Add Server** を押して、次のように選びます。
- Location：Nuremberg など
- Image：**Ubuntu 24.04**
- Type：Shared vCPU → x86 → **CX23**
- SSH keys：手順2の公開鍵を貼り付けて追加
- Firewalls：`memlab-ssh-only`
- **Cloud config**：[`cloud-init.yaml`](cloud-init.yaml) の中身を全部貼る
- Name：`memlab`

作成後に表示される **IPv4 アドレス**をメモします。

### 5. 接続して確認する（WSL2 で）
`~/.ssh/config` に次を書いておくと、`ssh memlab` だけで接続できます（VM を作り直して IP が変わったら `HostName` だけ直す）。
```
Host memlab
  HostName <IPv4アドレス>
  User root
  IdentityFile ~/.ssh/memlab
```
```bash
ssh memlab
```
VM の中で：
```bash
cat /root/memlab-ready                  # "memlab cloud-init done" と出れば初期設定が完了
bash verify-env.sh                      # （lab/cloud/ を scp したあと）期待どおりの環境か確かめる
git clone https://github.com/chikato222/mem-density.git   # 非公開なので GitHub のログインが必要（下記）
bash mem-density/lab/sprint1/check-env.sh
```
**zswap を含めて全部 [OK] になれば、スプリント1は完了です。** 結果をスレッドに貼ってください。

> **非公開リポジトリの clone**：GitHub の Settings → Developer settings → Personal access tokens →
> Fine-grained tokens で、`mem-density` だけ読める（Contents: Read-only）トークンを作り、
> clone 時のパスワード欄に貼ります。トークンは VM を削除すれば一緒に消えます。

### 5.5 安全の確認（VM の中で、1分）
```bash
sshd -T | grep -E '^(passwordauthentication|kbdinteractiveauthentication|permitrootlogin) '
# passwordauthentication no / kbdinteractiveauthentication no / permitrootlogin without-password なら OK
ss -tlnp                       # VM の中で待ち受けているポート一覧（k3s を入れると 6443 などが増える）
```
`ss` に 6443 や NodePort（30000〜32767）が出ても、Hetzner のファイアウォールが VM の手前で止めるので
外からは届きません。**ファイアウォールにポートを追加しない限り、k3s を外に公開しない**のがルールです。

### 6. 終わったら削除する
Cloud Console でサーバーを選び → **Delete**。ファイアウォールと SSH 鍵は無料なので残しておけます。

## 小さな実験：インターネットからのノックを数える
ファイアウォールで IP を絞る**前**は、世界中のボットが 22 番に鍵当てを試してきます。VM の中で：
```bash
journalctl -u ssh --since "1 hour ago" | grep -cE 'Invalid user|Failed|Connection closed by authenticating'
journalctl -u ssh --since "1 hour ago" | grep -oE 'from [0-9.]+' | sort | uniq -c | sort -rn | head
```
IP を絞った**後**に同じコマンドを1時間後に実行すると、自分以外の数字がほぼ 0 になるはずです。

## 小さな実験：zswap がどれだけ圧縮しているか見る
```bash
grep -E 'Zswap|Swap' /proc/meminfo
# Zswap:   圧縮後にメモリ上で使っている量
# Zswapped: 圧縮前の元の量    → Zswapped ÷ Zswap が圧縮率
```
スプリント2の `pressure-demo.yaml` を動かしながら見ると、数字が増えていきます。

## 作り直すとき（削除したあと）
- SSH 鍵は作り直さない。Hetzner の「SSH Keys」に登録済みの公開鍵を、作成画面で選ぶだけ。
- 新しいサーバーは IP とホスト鍵が変わる。`~/.ssh/config` の `HostName` を直し、警告が出たら `ssh-keygen -R <新しいIP>` を1回打つ（警告を切る設定は使わない）。
- ファイアウォール `memlab-ssh-only` を作成画面で付け直す。
- 非公開リポジトリは VM に認証情報を置かず、WSL2 から `git archive HEAD | ssh memlab 'mkdir -p ~/mem-density && tar -x -C ~/mem-density'` のように送る。
- 測定結果は削除の前に WSL2 の `~/memlab/` へ取り込む（VM を消すと消える）。
- 組み上がったら `bash verify-env.sh`。カーネル版が違うと [NG] になる。その場合は測定を比べ直す。
