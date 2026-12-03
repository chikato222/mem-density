# スプリント1：実験用の箱（memlab）を作る

> **【変更】実験環境は WSL2 からクラウドVM に移しました**（[ADR-0003](../../docs/adr/0003-move-to-cloud-vm.md)）。
> VM の作り方は [lab/cloud/README.md](../cloud/README.md) を見てください。`check-env.sh` はそのまま使えます。
> 以下の WSL2 の手順は記録として残しています。

## ゴール
普段使いのUbuntuとは別に、**メモリ実験専用のUbuntu「memlab」**をWSL2に作ります。
そこで、今後の実験に必要な4つの機能が使えるかを確かめます。

| 機能 | ひとことで | なぜ必要か |
|---|---|---|
| cgroup v2 | プロセスのグループごとにメモリ上限を決めて、使用量を数える仕組み | k8sはPodごとにこれを使う。製品の制御はここのファイル操作が中心 |
| PSI | 「メモリ不足で何秒待たされたか」を測る仕組み | 退避しすぎて遅くなっていないかの判断材料 |
| swap | メモリの中身をディスクに退避する場所 | 退避先そのもの |
| zswap | ディスクに書く前にメモリ内で圧縮する仕組み | 退避を速く安くする。WSL標準カーネルに無い可能性あり |

## 手順（所要 15〜30分）

### 1. memlab を作る（Windowsの PowerShell で）
```powershell
wsl --update
wsl --version                                   # WSLのバージョンが 2.4 以上か確認
wsl --install Ubuntu-24.04 --name memlab        # 別名で2つ目のUbuntuを作る
```
ユーザー名とパスワードを聞かれたら設定します。
`--name` が使えないと言われたら、`wsl --update` をもう一度試してから教えてください。

### 2. チェックスクリプトを実行する（memlab の中で）
添付の `check-env.sh` をダウンロードフォルダに保存し、memlab で:
```bash
cp /mnt/c/Users/<Windowsのユーザー名>/Downloads/check-env.sh ~/
bash ~/check-env.sh
```
**結果をそのままスレッドに貼ってください。** NG が出た所は次の手順で直せることが多いです。

### 3. NG が出たときの直し方（結果を見てから一緒にやるので、先にやらなくて大丈夫）
`C:\Users\<名前>\.wslconfig` の `[wsl2]` の下に足します。

```ini
[wsl2]
memory=5GB                          # 今の設定のまま
swap=4GB                            # swap が NG のとき：退避先を4GB用意
kernelCommandLine = cgroup_no_v1=all zswap.enabled=1   # cgroup v2 / zswap が NG のとき
```
保存したら PowerShell で `wsl --shutdown` し、memlab を開き直してもう一度チェックします。

> **注意**：`.wslconfig` は**全部のUbuntuに共通**の設定です。普段使いのUbuntuも cgroup v2 専用になりますが、
> 最近のLinuxやDockerはcgroup v2が標準なので、ふつうは困りません。

## 自分で試せる小さな実験（チェックが全部OKになってから）
「cgroupでメモリ上限をかけると、はみ出した分がswapに押し出される」ことを目で確かめます。
これは、このプロジェクトが最終的に**賢く**やろうとしていることの、一番素朴な形です。

ターミナルを2つ開きます（どちらも memlab）。

ターミナルA（観察用）:
```bash
watch -n1 'swapon --show; echo; cat /proc/pressure/memory'
```

ターミナルB（実験用）:
```bash
# メモリ上限200MBの箱の中で、500MBを使うプログラムを30秒動かす
sudo systemd-run --scope -p MemoryMax=200M -p MemorySwapMax=1G \
  python3 -c "a=bytearray(500*1024*1024); import time; time.sleep(30)"
```

**見どころ**
- Aの `USED` が約300MB増える → 上限からはみ出した分がswapへ退避された
- `some avg10` が一瞬0より大きくなる → 退避のあいだ、プログラムが待たされた（=性能への影響）
- `MemorySwapMax=0` にして再実行すると、退避できずに強制終了（OOM Kill）される。違いを比べてみてください

この「退避は効くが、待ち時間が生まれる」というトレードオフを、Podごとにうまく調整するのが製品の価値になります。
