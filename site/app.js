(function () {
  "use strict";

  var E = window.MemDensityEngine;
  if (!E) return;

  var SVG_NS = "http://www.w3.org/2000/svg";

  var I18N = {
    ja: {
      pageTitle: "mem-density — Kubernetes メモリ密度最適化＆節約額シミュレーター",
      navSim: "節約額シミュレーター",
      navEvidence: "VM 実測データ",
      navQuickstart: "5分 Helm 導入",
      navSafety: "安全設計",
      heroTitle: "同じ Kubernetes ノードに、より多くの Pod を安全に。",
      heroLead: "はノードの余剰 swap を安全な範囲でコンテナへ貸し出し、満員ノードへの新規配置抑止（Taint）・空き枠スコア（Scheduler Extender）・月額節約額の可視化を一式で提供します。",
      heroCtaSim: "クラスタの節約額を試算する",
      heroCtaQuick: "Helm で 5 分導入する",
      proof1: "96Mi 均一ベンチでの最大収容数（VM 実測・OOM 0）",
      proof2Val: "0.128〜0.139 台分",
      proof2: "N=30 時の推定節約ノード比（理論値 0.133 と一致）",
      proof3: "満員 Taint で 32 Pod 超過投入をブロックし既存 Pod を保護",
      proof4Val: "64Mi RAM 枠 / 非 root",
      proof4: "controller は UID 65534・読み取り専用ルート FS",
      simHeading: "インタラクティブ節約額＆空き枠シミュレーター",
      simSub1: "クラスタ規模からの即試算と、実機",
      simSub2: "をそのまま貼って検証できる実測シミュレーターの両方に対応しています。",
      tabCluster: "1. クラスタ構成から即試算",
      tabNmr: "2. kubectl get nmr -o json 実測診断",
      lblNodeCount: "ノード台数",
      lblNodeRam: "ノード RAM (GB)",
      lblPodMb: "1 Pod 実使用 (MB)",
      lblNodePrice: "ノード 1 台月額",
      lblCurrency: "通貨",
      lblGain: "密度向上見込み (%)",
      lblIncludeTaints1: "生成する Helm コマンドに",
      lblIncludeTaints2: "を含める",
      kpiSavedNodes: "削減見込みノード数",
      kpiMonthly: "月間推定節約額",
      kpiExtraPods: "追加収容できる Pod 数",
      note1a: "密度向上率の既定",
      note1b: "は Hetzner CX23（RAM 4GB / swap 4GB）単一 VM の 96Mi 均一ベンチ（",
      stage2Link: "段階2 レポート",
      note1c: "）の実測値であり、実際の効果はワークロードの冷えたメモリ比率により変わります。",
      note2a: "削減見込みノード数は",
      note2b: "で算出します（RAM・1 Pod 実使用 MB は収容 Pod 数の目安算出に使用）。",
      note3: "クラウドプリセットの月額単価は 2026-12 時点のオンデマンド概算です。ご利用環境の単価を入力して試算してください。",
      clusterChartTitle: "クラスタ全体の Pod 収容目安比較（標準構成 vs mem-density）",
      btnCopy: "コピー",
      btnCopied: "コピー済み",
      privacyNote: "ブラウザ内完結：入力した NodeMemoryReport JSON は外部サーバーへ一切送信されません",
      btnPresetSample: "Stage 3 サンプル（混合 4 ノード）",
      btnPresetBench: "Stage 3 均一ベンチ（26〜31 Pod モデル）",
      btnLoadJson: "JSON ファイルを読込",
      lblNmrJson: "kubectl get nmr -o json / 配列 JSON",
      lblNmrPrice: "ノード月額単価",
      lblMemRes: "RAM 予備 (%)",
      lblSwapRes: "swap 予備 (%)",
      lblMaxFull: "最大満員比率 (0〜1)",
      lblScoreSlots: "Score 満点枠数",
      kpiNmrSaved: "節約ノード換算 (nodesSaved)",
      kpiNmrSlots: "空き枠合計 / 満員",
      nmrChartTitle: "ノード別の空き枠 (slots) と Extender Score (0〜10)",
      thNode: "ノード",
      thVerdict: "節約判定",
      thAdmit: "受入判定",
      thSlots: "空き枠",
      thPodMb: "1 Pod MB",
      thSwapUsed: "使用中 swap",
      thNodeEq: "台分",
      evHeading: "クラウド VM 実測エビデンス（すべて再現手順付き）",
      evSub1: "CX23（RAM 4GB / swap 4GB / k3s LimitedSwap）での検証結果。うまくいかなかった比較追試（",
      evSub2: "）も含めて公開しています。",
      ev1Title: "均一ベンチ：Pod 密度 +15%",
      ev1Body1: "LimitedSwap のみ（96Mi request 調整済み）では 26 Pod が上限（29 Pod は 0/7 失敗）の均一負荷で、",
      ev1Body2: "（予備 5%）により",
      ev1Body3: "（29 Pod 8/8・30 Pod 3/3 合格、OOM 0）を達成。段階3 A1 の N=26〜30 スイープでも p99 29.44〜44.05ms で全合格。",
      ev1Link: "段階2 レポートを見る →",
      ev2Title: "満員 Taint による過密防止 E2E",
      ev2Body1: "N=30 到達で自動付与した",
      ev2Body2: "Taint により、32 Pod への超過投入時にも新規 2 Pod を Pending で抑止し既存 30 Pod を",
      ev2Body3: "で保護。",
      ev2Link: "段階3 レポートを見る →",
      ev3Title: "混合負荷適応＆VAP 自ノード制限",
      ev3Body1: "混合でも推定 1Pod 大きさが自動適応（N=36 まで収容・N=38 ブロック）。Standard Kubernetes",
      ev3Body2: "で他ノード報告偽装を HTTP 422 拒否。",
      ev3Link: "ADR-0015 を見る →",
      qsHeading: "5 分で導入（Helm Quickstart）",
      qsSub1: "初期設定では",
      qsSub2: "による Taint 書き込みは無効（dry-run）、",
      qsSub3: "の swap 貸し出し予備は安全な 20%（",
      qsSub4: "）から始まります。",
      qs1Title: "観測＋保守的貸出で導入",
      qs2Title: "内蔵ダッシュボードを確認",
      qs3Title: "Taint・VAP・監視を有効化",
      safeHeading: "安全設計とフェイルオープン",
      safeSub: "実験や本番導入でクラスタを壊さないためのガードレールを標準で組み込んでいます。",
      safe1Title: "停止・削除時の自動復元",
      safe1Body1: "は SIGTERM/SIGINT 時に全コンテナの",
      safe1Body2: "を元の上限へ復元。Helm 無効化／削除時は",
      safe1Body3: "フックが満員 Taint を解除します。",
      safe2Title: "最大満員上限＆stale 解除",
      safe2Body1: "クラスタ全体がスケジュール不能にならないよう同時満員は既定 50%（",
      safe2Body2: "）まで。報告が 120 秒途絶えると自動で",
      safe2Body3: "扱いとなり Taint が外れます。",
      safe3Title: "最小権限＆64Mi 枠",
      safe3Body1: "は",
      safe3Body2: "・同時接続制限付き。controller は非 root（UID 65534）・読み取り専用 FS・",
      safe3Body3: "権限はオプトインです。",
      chartBaseline: "標準 (LimitedSwap 基準)",
      chartWith: "mem-density 導入後",
      noNodes: "表示できるノードがありません",
      jsonErrPrefix: "JSON 解析エラー: "
    },
    en: {
      pageTitle: "mem-density — Kubernetes Memory Density Controller & Savings Simulator",
      navSim: "Savings Simulator",
      navEvidence: "VM Benchmarks",
      navQuickstart: "5-Min Helm Install",
      navSafety: "Safety Design",
      heroTitle: "Safely pack more Pods onto the same Kubernetes nodes.",
      heroLead: "lends idle node swap safely to Burstable containers via cgroup v2, protects full nodes with automatic Taints, scores headroom via Scheduler Extender, and visualizes monthly node savings.",
      heroCtaSim: "Estimate Cluster Savings",
      heroCtaQuick: "5-Min Helm Quickstart",
      proof1: "Max homogeneous 96Mi benchmark capacity (VM measured, 0 OOM)",
      proof2Val: "0.128–0.139 nodes",
      proof2: "Measured node-equivalents saved at N=30 (matches 0.133 theory)",
      proof3: "Full-node Taint holds 32-Pod burst in Pending & protects 30 Pods",
      proof4Val: "64Mi RAM / non-root",
      proof4: "Controller runs as UID 65534 with read-only root FS",
      simHeading: "Interactive Savings & Headroom Simulator",
      simSub1: "Estimate savings from cluster size, or paste real",
      simSub2: "output directly to inspect slots, admission decisions, and Extender scores.",
      tabCluster: "1. Estimate from Cluster Size",
      tabNmr: "2. Diagnose kubectl get nmr -o json",
      lblNodeCount: "Nodes",
      lblNodeRam: "Node RAM (GB)",
      lblPodMb: "Per-Pod Footprint (MB)",
      lblNodePrice: "Monthly Price / Node",
      lblCurrency: "Currency",
      lblGain: "Expected Density Gain (%)",
      lblIncludeTaints1: "Include",
      lblIncludeTaints2: "in generated Helm command",
      kpiSavedNodes: "Estimated Nodes Saved",
      kpiMonthly: "Est. Monthly Savings",
      kpiExtraPods: "Additional Pod Capacity",
      note1a: "The default",
      note1b: "density gain comes from a single-VM Hetzner CX23 (4 GB RAM / 4 GB swap) 96Mi homogeneous benchmark (",
      stage2Link: "Stage 2 Report (JA)",
      note1c: "); real gains depend on your workload's cold-memory ratio.",
      note2a: "Nodes saved is computed as",
      note2b: "(RAM and per-Pod MB are used to approximate total Pod counts).",
      note3: "Cloud preset monthly prices are rough on-demand estimates as of 2026-12. Enter your own node price for accurate estimates.",
      clusterChartTitle: "Estimated Cluster Pod Capacity (Baseline vs mem-density)",
      btnCopy: "Copy",
      btnCopied: "Copied",
      privacyNote: "100% client-side: pasted NodeMemoryReport JSON never leaves your browser",
      btnPresetSample: "Stage 3 Sample (4 mixed nodes)",
      btnPresetBench: "Stage 3 Homogeneous Bench (26–31 Pods)",
      btnLoadJson: "Load JSON File",
      lblNmrJson: "kubectl get nmr -o json / JSON array",
      lblNmrPrice: "Monthly Price / Node",
      lblMemRes: "RAM Reserve (%)",
      lblSwapRes: "Swap Reserve (%)",
      lblMaxFull: "Max Full Fraction (0–1)",
      lblScoreSlots: "Full-Score Slots",
      kpiNmrSaved: "Nodes Saved (nodesSaved)",
      kpiNmrSlots: "Open Slots / Full Nodes",
      nmrChartTitle: "Per-Node Open Slots and Extender Score (0–10)",
      thNode: "Node",
      thVerdict: "Savings",
      thAdmit: "Admission",
      thSlots: "Slots",
      thPodMb: "Pod MB",
      thSwapUsed: "Lent Swap",
      thNodeEq: "Nodes",
      evHeading: "Cloud VM Benchmark Evidence (Fully Reproducible)",
      evSub1: "Measured on CX23 (4 GB RAM / 4 GB swap / k3s LimitedSwap), including negative control results (",
      evSub2: ").",
      ev1Title: "Homogeneous Bench: +15% Pod Density",
      ev1Body1: "On a 96Mi workload where LimitedSwap alone caps at 26 Pods (29 Pods failed 0/7),",
      ev1Body2: "(5% reserve) reached",
      ev1Body3: "(8/8 pass at 29 Pods, 3/3 pass at 30 Pods, 0 OOM). Stage 3 A1 N=26–30 sweep passed with p99 29.44–44.05ms.",
      ev1Link: "Read Stage 2 Report (JA) →",
      ev2Title: "Overload Prevention via Full-Node Taint",
      ev2Body1: "Auto-applied",
      ev2Body2: "Taint at N=30 blocked a 32-Pod burst in Pending while protecting all 30 running Pods at",
      ev2Body3: ".",
      ev2Link: "Read Stage 3 Report (JA) →",
      ev3Title: "Mixed Workload Adaptation & VAP Isolation",
      ev3Body1: "mixed workload auto-adapted estimated Pod footprint (admitted N=36, blocked N=38). Standard Kubernetes",
      ev3Body2: "rejected cross-node report spoofing with HTTP 422.",
      ev3Link: "Read ADR-0015 (JA) →",
      qsHeading: "5-Minute Helm Quickstart",
      qsSub1: "By default,",
      qsSub2: "keeps Taint writes disabled (dry-run), and",
      qsSub3: "starts with a conservative 20% swap reserve (",
      qsSub4: ").",
      qs1Title: "Install (Observe + Safe Lending)",
      qs2Title: "Open Built-In Dashboard",
      qs3Title: "Enable Taints, VAP & Monitoring",
      safeHeading: "Safety Design & Fail-Open Defaults",
      safeSub: "Built-in guardrails keep experiments and production clusters safe.",
      safe1Title: "Automatic Restore on Stop / Uninstall",
      safe1Body1: "restores every container's",
      safe1Body2: "on SIGTERM/SIGINT. Disabling taints or uninstalling runs",
      safe1Body3: "hooks to clear leftover taints.",
      safe2Title: "Cluster Cap & Stale Auto-Release",
      safe2Body1: "At most 50% of nodes (",
      safe2Body2: ") can be tainted simultaneously. Missing reports >120s become",
      safe2Body3: "and release their taint automatically.",
      safe3Title: "Least Privilege & 64Mi Footprint",
      safe3Body1: "is",
      safe3Body2: "with bounded concurrency. Controller runs non-root (UID 65534), read-only FS, and opt-in",
      safe3Body3: "RBAC.",
      chartBaseline: "Baseline (LimitedSwap)",
      chartWith: "With mem-density",
      noNodes: "No nodes to display",
      jsonErrPrefix: "JSON parse error: "
    }
  };

  var PRESET_EN_LABELS = {
    "ai-sandbox-50": "AI Sandbox Cluster × 50"
  };

  function detectLang() {
    try {
      var params = new URLSearchParams(window.location.search);
      var q = params.get("lang");
      if (q === "ja" || q === "en") return q;
    } catch (_) {}
    try {
      var saved = window.localStorage.getItem("mem-density-lang");
      if (saved === "ja" || saved === "en") return saved;
    } catch (_) {}
    var nav = (navigator.language || "ja").toLowerCase();
    return nav.indexOf("ja") === 0 ? "ja" : "en";
  }

  var currentLang = detectLang();

  function t(key) {
    return (I18N[currentLang] && I18N[currentLang][key]) || I18N.ja[key] || key;
  }

  function el(tag, className, text) {
    var n = document.createElement(tag);
    if (className) n.className = className;
    if (text !== undefined && text !== null) n.textContent = String(text);
    return n;
  }

  function svgEl(tag, attrs, text) {
    var n = document.createElementNS(SVG_NS, tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        n.setAttribute(k, String(attrs[k]));
      });
    }
    if (text !== undefined && text !== null) n.textContent = String(text);
    return n;
  }

  function fmtMoney(val, cur) {
    if (val === null || val === undefined || Number.isNaN(val)) return "-";
    if (cur === "JPY") return Math.round(val).toLocaleString(currentLang === "ja" ? "ja-JP" : "en-US") + " JPY";
    return val.toFixed(2) + " " + cur;
  }

  // --- Tabs ---
  document.getElementById("sim-tabs").addEventListener("click", function (ev) {
    var btn = ev.target.closest("button[data-tab]");
    if (!btn) return;
    var tab = btn.getAttribute("data-tab");
    document.querySelectorAll("#sim-tabs button").forEach(function (b) {
      b.classList.toggle("active", b === btn);
    });
    document.getElementById("tab-cluster").classList.toggle("active", tab === "cluster");
    document.getElementById("tab-nmr").classList.toggle("active", tab === "nmr");
  });

  // --- Copy buttons ---
  document.addEventListener("click", function (ev) {
    var btn = ev.target.closest("button[data-copy]");
    if (!btn) return;
    var targetId = btn.getAttribute("data-copy");
    var src = document.getElementById(targetId);
    if (!src) return;
    var txt = src.textContent || "";
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(txt).then(function () {
        btn.textContent = t("btnCopied");
        setTimeout(function () { btn.textContent = t("btnCopy"); }, 1200);
      }).catch(function () {});
    }
  });

  // --- Tab 1: Cluster estimator ---
  var presetWrap = document.getElementById("cloud-presets");
  var presetButtons = [];
  E.CLOUD_PRESETS.forEach(function (p) {
    var b = el("button", "btn btn-sm", p.label);
    b.type = "button";
    b.setAttribute("data-preset-id", p.id);
    b.addEventListener("click", function () {
      document.getElementById("c-nodes").value = p.nodeCount;
      document.getElementById("c-ram").value = p.ramGb;
      document.getElementById("c-podmb").value = p.podFootprintMb;
      document.getElementById("c-price").value = p.nodePriceMonth;
      document.getElementById("c-cur").value = p.currency;
      document.getElementById("c-gain").value = p.densityGainPct;
      renderCluster();
    });
    presetWrap.appendChild(b);
    presetButtons.push({ btn: b, preset: p });
  });

  function renderClusterChart(est) {
    var svg = document.getElementById("c-chart");
    svg.replaceChildren();
    var maxPods = Math.max(1, est.podsWithMemDensityTotal);
    var rows = [
      { label: t("chartBaseline"), val: est.podsBaselineTotal, color: "#94a3b8", y: 20 },
      { label: t("chartWith"), val: est.podsWithMemDensityTotal, color: "#059669", y: 74 }
    ];
    rows.forEach(function (r) {
      svg.appendChild(svgEl("text", { x: 4, y: r.y, fill: "#475569", "font-size": 12, "font-weight": 700 }, r.label));
      var w = Math.max(8, Math.round((r.val / maxPods) * 430));
      svg.appendChild(svgEl("rect", { x: 4, y: r.y + 8, width: 430, height: 22, rx: 5, fill: "#f1f5f9" }));
      svg.appendChild(svgEl("rect", { x: 4, y: r.y + 8, width: w, height: 22, rx: 5, fill: r.color }));
      svg.appendChild(svgEl("text", { x: 446, y: r.y + 24, fill: "#0f172a", "font-size": 13, "font-weight": 700, "font-family": "ui-monospace, monospace" }, r.val + " Pods"));
    });
  }

  function renderCluster() {
    var gain = Number(document.getElementById("c-gain").value);
    document.getElementById("lbl-gain").textContent = gain + "%";

    var est = E.estimateFromCluster({
      nodeCount: document.getElementById("c-nodes").value,
      ramGb: document.getElementById("c-ram").value,
      podFootprintMb: document.getElementById("c-podmb").value,
      nodePriceMonth: document.getElementById("c-price").value,
      currency: document.getElementById("c-cur").value,
      densityGainPct: gain,
      applyTaints: document.getElementById("c-taints").checked
    });

    if (currentLang === "en") {
      document.getElementById("lbl-nodes").textContent = est.nodeCount + " nodes";
      document.getElementById("c-res-nodes").textContent = est.savedNodes.toFixed(2) + " nodes";
      document.getElementById("c-res-gain").textContent = "Est. +" + est.densityGainPct + "% density gain";
      document.getElementById("c-res-year").textContent = "Yearly " + fmtMoney(est.yearlySaved, est.currency);
      document.getElementById("c-res-extra").textContent = "+" + est.extraPods + " Pods";
      document.getElementById("c-res-pods").textContent = est.podsBaselineTotal + " → " + est.podsWithMemDensityTotal + " Pods";
    } else {
      document.getElementById("lbl-nodes").textContent = est.nodeCount + " 台";
      document.getElementById("c-res-nodes").textContent = est.savedNodes.toFixed(2) + " 台分";
      document.getElementById("c-res-gain").textContent = "実効密度 +" + est.densityGainPct + "% 想定";
      document.getElementById("c-res-year").textContent = "年換算 " + fmtMoney(est.yearlySaved, est.currency);
      document.getElementById("c-res-extra").textContent = "+" + est.extraPods + " Pod";
      document.getElementById("c-res-pods").textContent = est.podsBaselineTotal + " → " + est.podsWithMemDensityTotal + " Pod";
    }
    document.getElementById("c-res-month").textContent = fmtMoney(est.monthlySaved, est.currency);
    document.getElementById("c-helm").textContent = est.helmCommand;
    renderClusterChart(est);
  }

  ["c-nodes", "c-ram", "c-podmb", "c-price", "c-cur", "c-gain", "c-taints"].forEach(function (id) {
    document.getElementById(id).addEventListener("input", renderCluster);
    document.getElementById(id).addEventListener("change", renderCluster);
  });

  // --- Tab 2: NodeMemoryReport JSON simulator ---
  var jsonArea = document.getElementById("nmr-json");
  var errBox = document.getElementById("nmr-err");

  function renderNmrChart(nodes, scores) {
    var svg = document.getElementById("n-chart");
    svg.replaceChildren();
    var shown = nodes.slice(0, 8);
    if (shown.length === 0) {
      svg.appendChild(svgEl("text", { x: 10, y: 24, fill: "#64748b", "font-size": 12 }, t("noNodes")));
      return;
    }
    var scoreMap = Object.create(null);
    scores.forEach(function (s) { scoreMap[s.host] = s.score; });

    var maxSlots = 1;
    shown.forEach(function (d) {
      if (d.slots !== null && d.slots > maxSlots) maxSlots = d.slots;
    });
    var rowH = 22;
    svg.setAttribute("viewBox", "0 0 640 " + Math.max(80, shown.length * rowH + 22));

    shown.forEach(function (d, idx) {
      var y = 16 + idx * rowH;
      var label = d.node.length > 20 ? d.node.slice(0, 19) + "…" : d.node;
      svg.appendChild(svgEl("text", { x: 4, y: y, fill: "#0f172a", "font-size": 11, "font-family": "ui-monospace, monospace" }, label));

      var slots = d.slots === null ? 0 : d.slots;
      var sw = d.slots === null ? 0 : Math.round((slots / maxSlots) * 200);
      svg.appendChild(svgEl("rect", { x: 165, y: y - 10, width: 200, height: 11, rx: 3, fill: "#f1f5f9" }));
      svg.appendChild(svgEl("rect", { x: 165, y: y - 10, width: sw, height: 11, rx: 3, fill: d.full ? "#dc2626" : "#059669" }));
      svg.appendChild(svgEl("text", { x: 372, y: y, fill: "#475569", "font-size": 11, "font-family": "ui-monospace, monospace" }, "slots=" + (d.slots === null ? "-" : d.slots)));

      var sc = scoreMap[d.node] !== undefined ? scoreMap[d.node] : 5;
      var scw = Math.round((sc / 10) * 110);
      svg.appendChild(svgEl("rect", { x: 450, y: y - 10, width: 110, height: 11, rx: 3, fill: "#f1f5f9" }));
      svg.appendChild(svgEl("rect", { x: 450, y: y - 10, width: scw, height: 11, rx: 3, fill: sc === 0 ? "#dc2626" : "#1d4ed8" }));
      svg.appendChild(svgEl("text", { x: 568, y: y, fill: "#0f172a", "font-size": 11, "font-family": "ui-monospace, monospace" }, sc + "/10"));
    });
  }

  function renderNmr() {
    var parsed = E.parseReports(jsonArea.value);
    if (!parsed.ok) {
      errBox.textContent = t("jsonErrPrefix") + parsed.error;
      errBox.className = "err-box show";
      return;
    }
    errBox.className = "err-box";
    errBox.textContent = "";

    var reps = parsed.reports;
    var now = reps.reduce(function (m, r) { return Math.max(m, r.observedAt); }, 0);
    var priceStr = (document.getElementById("n-price").value || "").trim();
    var priceVal = priceStr === "" ? null : Number(priceStr);
    var price = priceVal !== null && Number.isFinite(priceVal) && priceVal >= 0 ? priceVal : null;
    var cur = document.getElementById("n-cur").value;
    var memResRaw = Number(document.getElementById("n-mem-res").value);
    var memRes = Number.isFinite(memResRaw) ? Math.max(0, Math.min(100, memResRaw)) : 5;
    var swapResRaw = Number(document.getElementById("n-swap-res").value);
    var swapRes = Number.isFinite(swapResRaw) ? Math.max(0, Math.min(100, swapResRaw)) : 5;
    var maxFullStr = (document.getElementById("n-max-full").value || "").trim();
    var maxFullRaw = maxFullStr === "" ? 0.5 : Number(maxFullStr);
    var maxFull = Number.isFinite(maxFullRaw) ? Math.max(0, Math.min(1, maxFullRaw)) : 0.5;
    var scoreSlotsRaw = Number(document.getElementById("n-score-slots").value);
    var scoreSlots = Number.isFinite(scoreSlotsRaw) ? Math.max(1, Math.min(100, Math.round(scoreSlotsRaw))) : 10;

    var sum = E.summarize({ nodePriceMonth: price, currency: cur }, reps, now);
    var p = E.plan({ memReservePct: memRes, swapReservePct: swapRes, maxFullFraction: maxFull }, reps, new Set(), now);
    var scores = E.scoreNodes({ fullScoreSlots: scoreSlots }, p, p.nodes.map(function (d) { return d.node; }));

    if (currentLang === "en") {
      document.getElementById("n-res-saved").textContent = sum.nodesSaved.toFixed(3) + " nodes";
      document.getElementById("n-res-counted").textContent = "Counted " + sum.nodesCounted + " / Reporting " + sum.nodesReporting;
      document.getElementById("n-res-swap").textContent = "Lent swap used " + Math.round(sum.swapLentUsedBytes / E.MB) + " MB";
      document.getElementById("n-res-slots").textContent = p.slotsOpen + " Pods";
      document.getElementById("n-res-full").textContent = "Full " + p.full.length + " / capped " + p.capped;
    } else {
      document.getElementById("n-res-saved").textContent = sum.nodesSaved.toFixed(3) + " 台分";
      document.getElementById("n-res-counted").textContent = "集計 " + sum.nodesCounted + " / 報告 " + sum.nodesReporting + " 台";
      document.getElementById("n-res-swap").textContent = "使用中貸出 swap " + Math.round(sum.swapLentUsedBytes / E.MB) + " MB";
      document.getElementById("n-res-slots").textContent = p.slotsOpen + " Pod";
      document.getElementById("n-res-full").textContent = "満員 " + p.full.length + " 台 / capped " + p.capped;
    }
    document.getElementById("n-res-money").textContent = fmtMoney(sum.savingMonth, sum.currency);

    renderNmrChart(p.nodes, scores);

    var sumByNode = Object.create(null);
    sum.nodes.forEach(function (n) { sumByNode[n.node] = n; });
    var scoreByNode = Object.create(null);
    scores.forEach(function (s) { scoreByNode[s.host] = s.score; });

    var tbody = document.getElementById("n-tbody");
    tbody.replaceChildren();
    p.nodes.forEach(function (d) {
      var sn = sumByNode[d.node];
      var tr = document.createElement("tr");

      var tdNode = el("td", null, d.node);
      tdNode.style.fontFamily = "var(--mono)";
      tdNode.style.fontWeight = "700";
      tr.appendChild(tdNode);

      var tdV = document.createElement("td");
      var vCls = sn && sn.verdict === "counted" ? "pill-open" : (sn && sn.verdict === "pressured" ? "pill-full" : "pill-warn");
      tdV.appendChild(el("span", "pill " + vCls, sn ? sn.verdict : "-"));
      tr.appendChild(tdV);

      var tdR = document.createElement("td");
      var rCls = d.reason === "open" ? "pill-open" : (d.reason === "capped" ? "pill-warn" : (d.full ? "pill-full" : "pill-muted"));
      tdR.appendChild(el("span", "pill " + rCls, d.reason));
      tr.appendChild(tdR);

      tr.appendChild(el("td", "num", d.slots === null ? "-" : d.slots));
      tr.appendChild(el("td", "num", d.footprintBytes === null ? "-" : Math.round(d.footprintBytes / E.MB)));
      tr.appendChild(el("td", "num", sn ? Math.round(sn.lentUsedBytes / E.MB) + " MB" : "-"));
      tr.appendChild(el("td", "num", sn ? sn.nodeEquivalents.toFixed(3) : "-"));
      tr.appendChild(el("td", "num", d.psiFull.toFixed(2) + "%"));
      tr.appendChild(el("td", "num", (scoreByNode[d.node] !== undefined ? scoreByNode[d.node] : 5) + "/10"));
      tr.appendChild(el("td", "num", sn ? sn.pods : "-"));
      tbody.appendChild(tr);
    });
  }

  function applyLang(lang, persist) {
    currentLang = lang === "en" ? "en" : "ja";
    document.documentElement.lang = currentLang;
    document.title = t("pageTitle");
    if (persist) {
      try { window.localStorage.setItem("mem-density-lang", currentLang); } catch (_) {}
    }
    document.querySelectorAll(".lang-btn[data-lang]").forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-lang") === currentLang);
    });
    document.querySelectorAll("[data-i18n]").forEach(function (node) {
      var key = node.getAttribute("data-i18n");
      if (key && I18N[currentLang][key] !== undefined) {
        node.textContent = I18N[currentLang][key];
      }
    });
    presetButtons.forEach(function (item) {
      item.btn.textContent = currentLang === "en" && PRESET_EN_LABELS[item.preset.id]
        ? PRESET_EN_LABELS[item.preset.id]
        : item.preset.label;
    });
    renderCluster();
    renderNmr();
  }

  document.querySelectorAll(".lang-btn[data-lang]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      applyLang(btn.getAttribute("data-lang"), true);
    });
  });

  document.getElementById("preset-sample").addEventListener("click", function () {
    jsonArea.value = JSON.stringify(E.SAMPLE_REPORTS_PRESET, null, 2);
    renderNmr();
  });
  document.getElementById("preset-bench").addEventListener("click", function () {
    jsonArea.value = JSON.stringify(E.BENCH_MODEL_PRESET, null, 2);
    renderNmr();
  });
  document.getElementById("nmr-file").addEventListener("change", function (ev) {
    var file = ev.target.files && ev.target.files[0];
    if (!file) return;
    var reader = new FileReader();
    reader.onload = function () {
      jsonArea.value = String(reader.result || "");
      renderNmr();
    };
    reader.readAsText(file);
  });

  ["nmr-json", "n-price", "n-cur", "n-mem-res", "n-swap-res", "n-max-full", "n-score-slots"].forEach(function (id) {
    document.getElementById(id).addEventListener("input", renderNmr);
    document.getElementById(id).addEventListener("change", renderNmr);
  });

  jsonArea.value = JSON.stringify(E.BENCH_MODEL_PRESET, null, 2);
  applyLang(currentLang, false);
})();
