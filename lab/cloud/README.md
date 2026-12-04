# クラウドVM「memlab」の作り方（Hetzner Cloud）

WSL2 では zswap が使えず、実験用と普段使いの Ubuntu が同じカーネルを共有するため、
実験はクラウドVMに移しました（理由は [ADR-0003](../../docs/adr/0003-move-to-cloud-vm.md)）。

## 使うもの
| 項目 | 内容 |
|---|---|
| サービス | Hetzner Cloud（ドイツ。アカウント作成と支払い登録は**ご自身で**） |
| サーバー | **CX33**：x86 4vCPU / メモリ 8GB / ディスク 80GB |
| 料金 | 約 €0.0136/時間（上限 €8.49/月、税・IPv4 別）。2026年6月改定後の価格 |
| OS | Ubuntu 24.04 |
| 場所 | Nuremberg / Falkenstein / Helsinki のどれでも（日本から遠いので SSH は少し遅れます） |

**お金の節約のコツ**：Hetzner は**電源を切っても課金が続きます**。使い終わったら**サーバーを削除**してください。
`cloud-init.yaml` があるので、次回は5分で同じ環境を作り直せます。週10時間（月40時間）使っても約 €0.55 です。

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
k3s は 6443 番ポートで管理用の窓口を開きます。インターネットに丸見えにしないため、SSH（22番）だけを通します。
1. 左メニュー **Firewalls** → **Create Firewall**
2. Inbound rules を **TCP 22（Any IPv4 / Any IPv6）** の1つだけにする（ICMP は残してOK）
3. 名前を `memlab-ssh-only` にして作成

### 4. サーバーを作る（Cloud Console で）
**Add Server** を押して、次のように選びます。
- Location：Nuremberg など
- Image：**Ubuntu 24.04**
- Type：Shared vCPU → x86 → **CX33**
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
git clone https://github.com/chikato222/mem-density.git   # 非公開なので GitHub のログインが必要（下記）
bash mem-density/lab/sprint1/check-env.sh
```
**zswap を含めて全部 [OK] になれば、スプリント1は完了です。** 結果をスレッドに貼ってください。

> **非公開リポジトリの clone**：GitHub の Settings → Developer settings → Personal access tokens →
> Fine-grained tokens で、`mem-density` だけ読める（Contents: Read-only）トークンを作り、
> clone 時のパスワード欄に貼ります。トークンは VM を削除すれば一緒に消えます。

### 6. 終わったら削除する
Cloud Console でサーバーを選び → **Delete**。ファイアウォールと SSH 鍵は無料なので残しておけます。

## 小さな実験：zswap がどれだけ圧縮しているか見る
```bash
grep -E 'Zswap|Swap' /proc/meminfo
# Zswap:   圧縮後にメモリ上で使っている量
# Zswapped: 圧縮前の元の量    → Zswapped ÷ Zswap が圧縮率
```
スプリント2の `pressure-demo.yaml` を動かしながら見ると、数字が増えていきます。
