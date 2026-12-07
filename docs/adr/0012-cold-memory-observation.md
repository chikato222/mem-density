# ADR-0012：冷えたメモリを、どの道具で測るか

- 状態：提案（2026-12-07）。カーネルの確認は済み。精度の比較はこれから
- 関係：[ADR-0010](0010-stage1-close.md)、[ADR-0011](0011-swap-lending.md)

## 背景
段階1・2では、memd は「待ち時間（PSI）」だけを手がかりに動いた。PSI は「もう困っている」ことしか教えてくれず、
**どの Pod にどれだけ冷えた（しばらく触られていない）メモリがあるか**は分からない。
ADR-0011 の swap の貸し出しも、今は「swap が満杯か」だけで決めている。冷えた量が分かれば、
貸す先を選べる（冷えたメモリが多い Pod に先に貸す）し、回収の量も決められる。

## 候補
| 道具 | 何が分かるか | 長所 | 短所・要確認 |
|---|---|---|---|
| MGLRU（`lru_gen`） | cgroup ごとの「世代」ごとのページ数 | カーネルが元々持っている印。軽い | CONFIG_LRU_GEN と debugfs が要る。世代の読み出しが debugfs 中心 |
| idle page tracking | ページごとに「最近触られたか」 | 古くからある。cgroup と組み合わせられる | 全ページを走査するので重い。CONFIG_IDLE_PAGE_TRACKING が要る |
| DAMON | 領域ごとのアクセス頻度。冷えた領域の自動回収も可 | 低コストで動く設計。`damon_reclaim` がある | プロセス単位が中心。cgroup（Pod）との対応づけが要る |
| eBPF（Aya） | `folio_mark_accessed` などを数える自作の観測 | 段階2の目標そのもの（ロードマップ） | カーネル版に依存。BTF が要る。観測の誤差の見積もりが要る |
| 既存の cgroup の数字 | `memory.stat` の inactive/active、workingset_refault | 追加の道具なし。いますぐ使える | 「冷えた」の精度は粗い |

## 決め方
1. VM のカーネルで、どれが使えるかを確かめる（[lab/sprint11/check-kernel.sh](../../lab/sprint11/check-kernel.sh)、読むだけ）。
2. 使えるものを、同じ sandbox で並べて比べる：Pod が実際に触っていないメモリ量（ベンチ側で既知）と、各道具の見積もりを比べる。
3. 誤差が小さく、軽いものを memd の入力にする。まずは PSI と組み合わせ、冷えた量が多い Pod に swap を先に貸す（ADR-0011 の拡張）。
4. 最後に、eBPF で自作する価値があるか（既存の道具で足りないか）を判断する。

## まだ分からないこと
- Hetzner CX23 のカーネル（Ubuntu 24.04）で、上の道具が有効か。
- 冷えた量が分かっても、density（Pod 数）が上がるか。ADR-0011 では swap の予算が壁だった。冷えた量は「どこに貸すか」を選ぶ材料で、予算そのものは増やさない。

## VM のカーネルの確認結果（2026-12-07、Ubuntu 6.8.0-151-generic、memlab）
| 道具 | 使えるか | 中身 |
|---|---|---|
| MGLRU | 使える | CONFIG_LRU_GEN=y、enabled=0x0007、`/sys/kernel/debug/lru_gen` あり（debugfs は最初から mount 済み） |
| idle page tracking | 使える | `/sys/kernel/mm/page_idle/bitmap` あり（root のみ） |
| DAMON | **使えない** | CONFIG_DAMON が無効。使うにはカーネルを替える必要がある → 候補から外す |
| eBPF | 使える | BTF あり、BPF_SYSCALL・JIT・KPROBES・FPROBE=y。一般ユーザーの bpf は不可（root なら可） |

MGLRU の `lru_gen` は「memcg ID とパス → node → 世代ごとの行（世代番号・経過ms・anon ページ数・file ページ数）」。Pod・コンテナごとに読める。
ただし、**ノードに圧力が無いと世代の老化が進まない**。sandbox の anon 約 184MB が全部いちばん新しい世代に入っていて、古い世代は空だった。
そのまま読んでも冷えた量は分からない。`lru_gen` に `+ <memcg ID> <node> <最新の世代番号>` を書いて老化を促す（カーネル内の印の付け替えで、データは動かさない）か、圧力がかかった状態で読む必要がある。

## 次の比べ方
1. sandbox 1個で、冷えた量が分かっている状態を作る（bench の `P_COLD` ＝冷えたページを触る確率。ほぼ全部を一度だけ書いて放置する）。
2. 老化を促した MGLRU と idle page tracking で、それぞれ「冷えた量」を読み、既知の量と比べる。
3. 読むコストを測る（CPU 時間、読むのにかかる秒数）。memd の周期（5秒）に収まるか。
4. eBPF は、上の2つで足りないときだけ。

