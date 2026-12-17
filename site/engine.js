(function (root, factory) {
  if (typeof module === "object" && module.exports) {
    module.exports = factory();
  } else {
    root.MemDensityEngine = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";

  var MB = 1048576;
  var ALLOWED_CURRENCIES = { EUR: true, USD: true, JPY: true };

  var DEFAULT_SAVINGS_CFG = Object.freeze({
    staleAfterS: 120,
    psiFullLimit: 5.0,
    nodePriceMonth: null,
    currency: "EUR"
  });

  var DEFAULT_ADMIT_CFG = Object.freeze({
    staleAfterS: 120,
    memReservePct: 5.0,
    swapReservePct: 5.0,
    podFootprintBytes: null,
    fullBelowSlots: 1,
    openAtSlots: 2,
    psiFullEnter: 5.0,
    psiFullExit: 2.5,
    maxFullFraction: 0.5
  });

  var DEFAULT_SCORE_CFG = Object.freeze({
    fullScoreSlots: 10,
    neutralScore: 5
  });

  var SAMPLE_REPORTS_PRESET = [
    { nodeName: "node-a", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 4089446400, swapTotalBytes: 4294963200, swapFreeBytes: 1073741824, lendSwap: true, swapLentBytes: 838860800, swapLentUsedBytes: 629145600, nodePsiSome: 1.2, nodePsiFull: 0.3, pods: 30 },
    { nodeName: "node-b", observedAt: 1765260005, memdVersion: "0.1.0", memTotalBytes: 4089446400, swapTotalBytes: 4294963200, swapFreeBytes: 1610612736, lendSwap: true, swapLentBytes: 524288000, swapLentUsedBytes: 314572800, nodePsiSome: 0.4, nodePsiFull: 0.0, pods: 28 },
    { nodeName: "node-c", observedAt: 1765260003, memdVersion: "0.1.0", memTotalBytes: 4089446400, swapTotalBytes: 4294963200, swapFreeBytes: 41943040, lendSwap: true, swapLentBytes: 943718400, swapLentUsedBytes: 901775360, nodePsiSome: 22.0, nodePsiFull: 7.5, pods: 31 },
    { nodeName: "node-d", observedAt: 1765259000, memdVersion: "0.1.0", memTotalBytes: 4089446400, swapTotalBytes: 4294963200, swapFreeBytes: 2147483648, lendSwap: true, swapLentBytes: 209715200, swapLentUsedBytes: 104857600, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 26 }
  ];

  var BENCH_MODEL_PRESET = [
    { nodeName: "bench-26pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 157286400, swapTotalBytes: 4294967296, swapFreeBytes: 1191182336, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 26 },
    { nodeName: "bench-27pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 157286400, swapTotalBytes: 4294967296, swapFreeBytes: 944766976, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 27 },
    { nodeName: "bench-28pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 157286400, swapTotalBytes: 4294967296, swapFreeBytes: 698351616, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 28 },
    { nodeName: "bench-29pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 157286400, swapTotalBytes: 4294967296, swapFreeBytes: 451936256, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 29 },
    { nodeName: "bench-30pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 157286400, swapTotalBytes: 4294967296, swapFreeBytes: 205520896, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 30 },
    { nodeName: "bench-31pods", observedAt: 1765260000, memdVersion: "0.1.0", memTotalBytes: 3984588800, memAvailableBytes: 116391936, swapTotalBytes: 4294967296, swapFreeBytes: 0, lendSwap: true, swapLentBytes: 0, swapLentUsedBytes: 0, nodePsiSome: 0.0, nodePsiFull: 0.0, pods: 31 }
  ];

  var CLOUD_PRESETS = [
    { id: "hetzner-cx23", label: "Hetzner CX23 × 10", nodeCount: 10, ramGb: 4, nodePriceMonth: 6, currency: "EUR", podFootprintMb: 235, densityGainPct: 15 },
    { id: "aws-m7i-large", label: "AWS m7i.large × 20", nodeCount: 20, ramGb: 8, nodePriceMonth: 73, currency: "USD", podFootprintMb: 256, densityGainPct: 15 },
    { id: "gcp-e2-std4", label: "GCP e2-standard-4 × 30", nodeCount: 30, ramGb: 16, nodePriceMonth: 98, currency: "USD", podFootprintMb: 320, densityGainPct: 15 },
    { id: "ai-sandbox-50", label: "AI Sandbox クラスタ × 50", nodeCount: 50, ramGb: 8, nodePriceMonth: 6500, currency: "JPY", podFootprintMb: 235, densityGainPct: 15 }
  ];

  // JS 文字列の < / > 比較（UTF-16 コード単位順。DNS-1123 の ASCII ノード名では Rust String::cmp と一致）

  function cmpUtf16(a, b) {
    if (a < b) return -1;
    if (a > b) return 1;
    return 0;
  }

  function clampNum(v, min, max, fallback) {
    var n = Number(v);
    if (!Number.isFinite(n)) return fallback;
    return Math.min(max, Math.max(min, n));
  }

  function sanitizeCurrency(cur) {
    var s = String(cur || "EUR").toUpperCase();
    return ALLOWED_CURRENCIES[s] ? s : "EUR";
  }

  // ブラウザ入力向けに安全側へ寄せ、Rust serde より厳しく空 nodeName と負の PSI を拒否する（JS の仕様上 1.0 は整数 1 と区別されない）
  function normalizeSpec(raw, idx) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error((idx + 1) + " 番目の報告がオブジェクトではありません");
    }
    if (typeof raw.nodeName !== "string" || raw.nodeName.length === 0) {
      throw new Error((idx + 1) + " 番目の報告で nodeName が空でない文字列ではありません");
    }
    if (typeof raw.memdVersion !== "string") {
      throw new Error((idx + 1) + " 番目の報告で memdVersion が文字列ではありません");
    }
    var reqInt = [
      "observedAt", "memTotalBytes", "swapTotalBytes", "swapFreeBytes",
      "swapLentBytes", "swapLentUsedBytes", "pods"
    ];
    for (var j = 0; j < reqInt.length; j++) {
      var val = raw[reqInt[j]];
      if (typeof val !== "number" || !Number.isInteger(val) || val < 0) {
        throw new Error((idx + 1) + " 番目の報告で " + reqInt[j] + " が非負の整数ではありません");
      }
    }
    if (raw.pods > 0xffffffff) {
      throw new Error((idx + 1) + " 番目の報告で pods が u32 の上限を超えています");
    }
    var reqFloat = ["nodePsiSome", "nodePsiFull"];
    for (var f = 0; f < reqFloat.length; f++) {
      var fval = raw[reqFloat[f]];
      if (typeof fval !== "number" || !Number.isFinite(fval) || fval < 0) {
        throw new Error((idx + 1) + " 番目の報告で " + reqFloat[f] + " が非負の数値ではありません");
      }
    }
    if (typeof raw.lendSwap !== "boolean") {
      throw new Error((idx + 1) + " 番目の報告で lendSwap が真偽値ではありません");
    }
    var memAvail = raw.memAvailableBytes;
    if (memAvail !== undefined && memAvail !== null && (typeof memAvail !== "number" || !Number.isInteger(memAvail) || memAvail < 0)) {
      throw new Error((idx + 1) + " 番目の報告で memAvailableBytes が非負の整数ではありません");
    }
    return {
      nodeName: raw.nodeName,
      observedAt: Math.trunc(raw.observedAt),
      memdVersion: raw.memdVersion,
      memTotalBytes: Math.trunc(raw.memTotalBytes),
      memAvailableBytes: memAvail === undefined || memAvail === null ? null : Math.trunc(memAvail),
      swapTotalBytes: Math.trunc(raw.swapTotalBytes),
      swapFreeBytes: Math.trunc(raw.swapFreeBytes),
      lendSwap: raw.lendSwap,
      swapLentBytes: Math.trunc(raw.swapLentBytes),
      swapLentUsedBytes: Math.trunc(raw.swapLentUsedBytes),
      nodePsiSome: raw.nodePsiSome,
      nodePsiFull: raw.nodePsiFull,
      pods: Math.trunc(raw.pods)
    };
  }

  function parseReports(rawText) {
    try {
      var parsed = JSON.parse(rawText);
      var list;
      if (Array.isArray(parsed)) {
        list = parsed;
      } else if (parsed && typeof parsed === "object" && Array.isArray(parsed.items)) {
        list = parsed.items.map(function (it, idx) {
          if (!it || typeof it !== "object" || !it.spec) {
            throw new Error((idx + 1) + " 番目の items 要素に spec がありません");
          }
          return it.spec;
        });
      } else {
        return { ok: false, error: "JSON は配列または kubectl get nmr -o json の {items:[{spec:...}]} 形式にしてください" };
      }
      var reports = [];
      for (var i = 0; i < list.length; i++) {
        reports.push(normalizeSpec(list[i], i));
      }
      return { ok: true, reports: reports };
    } catch (e) {
      return { ok: false, error: e && e.message ? e.message : String(e) };
    }
  }

  function summarize(cfgIn, reports, now) {
    var cfg = Object.assign({}, DEFAULT_SAVINGS_CFG, cfgIn || {});
    var s = {
      nodesReporting: reports.length,
      nodesCounted: 0,
      pods: 0,
      memTotalBytes: 0,
      swapLentBytes: 0,
      swapLentUsedBytes: 0,
      nodesSaved: 0.0,
      savingMonth: null,
      currency: sanitizeCurrency(cfg.currency),
      nodes: []
    };
    for (var i = 0; i < reports.length; i++) {
      var r = reports[i];
      var ageS = Math.max(0, now - r.observedAt);
      var verdict;
      if (ageS > cfg.staleAfterS) {
        verdict = "stale";
      } else if (r.memTotalBytes === 0) {
        verdict = "no-ram";
      } else if (r.nodePsiFull >= cfg.psiFullLimit) {
        verdict = "pressured";
      } else {
        verdict = "counted";
      }
      var eq = verdict === "counted" ? r.swapLentUsedBytes / r.memTotalBytes : 0.0;
      if (verdict === "counted") {
        s.nodesCounted += 1;
        s.nodesSaved += eq;
        s.swapLentUsedBytes += r.swapLentUsedBytes;
      }
      if (verdict !== "stale") {
        s.pods += r.pods;
        s.memTotalBytes += r.memTotalBytes;
        s.swapLentBytes += r.swapLentBytes;
      }
      s.nodes.push({
        node: r.nodeName,
        verdict: verdict,
        lentUsedBytes: r.swapLentUsedBytes,
        nodeEquivalents: eq,
        psiFull: r.nodePsiFull,
        pods: r.pods,
        ageS: ageS
      });
    }
    s.nodes.sort(function (a, b) {
      return cmpUtf16(a.node, b.node);
    });
    if (cfg.nodePriceMonth !== null && cfg.nodePriceMonth !== undefined && Number.isFinite(cfg.nodePriceMonth)) {
      s.savingMonth = s.nodesSaved * cfg.nodePriceMonth;
    }
    return s;
  }

  function capacity(cfgIn, r) {
    var cfg = Object.assign({}, DEFAULT_ADMIT_CFG, cfgIn || {});
    if (r.memAvailableBytes === null || r.memAvailableBytes === undefined) {
      return null;
    }
    var avail = r.memAvailableBytes;
    var used = Math.max(0, r.memTotalBytes - avail) + Math.max(0, r.swapTotalBytes - r.swapFreeBytes);
    var footprint;
    if (cfg.podFootprintBytes !== null && cfg.podFootprintBytes !== undefined) {
      footprint = cfg.podFootprintBytes;
    } else if (r.pods > 0) {
      footprint = Math.floor(used / r.pods);
    } else {
      return null;
    }
    footprint = Math.max(MB, footprint);
    var memReserve = Math.trunc((r.memTotalBytes * cfg.memReservePct) / 100.0);
    var swapReserve = Math.trunc((r.swapTotalBytes * cfg.swapReservePct) / 100.0);
    var reserve = memReserve + swapReserve;
    var headroom = Math.max(0, avail + r.swapFreeBytes - reserve);
    return {
      usedBytes: used,
      footprintBytes: footprint,
      headroomBytes: headroom,
      slots: Math.floor(headroom / footprint)
    };
  }

  function plan(cfgIn, reports, prevFullIn, now) {
    var cfg = Object.assign({}, DEFAULT_ADMIT_CFG, cfgIn || {});
    var prevFull = prevFullIn instanceof Set ? prevFullIn : new Set(prevFullIn || []);

    var nodes = reports.map(function (r) {
      var was = prevFull.has(r.nodeName);
      var stale = Math.max(0, now - r.observedAt) > cfg.staleAfterS;
      var cap = stale ? null : capacity(cfg, r);
      var psi = r.nodePsiFull;
      var full = false;
      var reason = "unknown";

      if (stale) {
        full = false;
        reason = "stale";
      } else if (psi >= cfg.psiFullEnter) {
        full = true;
        reason = "pressure";
      } else if (cap && cap.slots < cfg.fullBelowSlots) {
        full = true;
        reason = "no-slots";
      } else if (cap && was && (cap.slots < cfg.openAtSlots || psi >= cfg.psiFullExit)) {
        full = true;
        reason = "holding";
      } else if (!cap && was && psi >= cfg.psiFullExit) {
        full = true;
        reason = "holding";
      } else if (cap) {
        full = false;
        reason = "open";
      } else {
        full = false;
        reason = "unknown";
      }

      return {
        node: r.nodeName,
        full: full,
        changed: false,
        reason: reason,
        slots: cap ? cap.slots : null,
        footprintBytes: cap ? cap.footprintBytes : null,
        psiFull: r.nodePsiFull
      };
    });

    var limit = Math.max(1, Math.floor(reports.length * cfg.maxFullFraction));
    var want = [];
    for (var i = 0; i < nodes.length; i++) {
      if (nodes[i].full) want.push(i);
    }
    want.sort(function (ia, ib) {
      var a = nodes[ia];
      var b = nodes[ib];
      var ap = a.reason !== "pressure" ? 1 : 0;
      var bp = b.reason !== "pressure" ? 1 : 0;
      if (ap !== bp) return ap - bp;

      var aw = !prevFull.has(a.node) ? 1 : 0;
      var bw = !prevFull.has(b.node) ? 1 : 0;
      if (aw !== bw) return aw - bw;

      var as = a.slots === null ? 0 : a.slots;
      var bs = b.slots === null ? 0 : b.slots;
      if (as !== bs) return as - bs;

      return cmpUtf16(a.node, b.node);
    });

    var capped = 0;
    for (var k = limit; k < want.length; k++) {
      var idx = want[k];
      nodes[idx].full = false;
      nodes[idx].reason = "capped";
      capped += 1;
    }

    for (var m = 0; m < nodes.length; m++) {
      nodes[m].changed = nodes[m].full !== prevFull.has(nodes[m].node);
    }
    nodes.sort(function (a, b) {
      return cmpUtf16(a.node, b.node);
    });

    var full = [];
    var slotsOpen = 0;
    for (var t = 0; t < nodes.length; t++) {
      if (nodes[t].full) full.push(nodes[t].node);
      else if (nodes[t].slots !== null) slotsOpen += nodes[t].slots;
    }
    return { nodes: nodes, full: full, capped: capped, slotsOpen: slotsOpen };
  }

  function scoreNodes(cfgIn, p, candidates) {
    var cfg = Object.assign({}, DEFAULT_SCORE_CFG, cfgIn || {});
    var byNode = Object.create(null);
    for (var i = 0; i < p.nodes.length; i++) {
      byNode[p.nodes[i].node] = p.nodes[i];
    }
    var maxOpenSlots = 0;
    for (var j = 0; j < candidates.length; j++) {
      var d = byNode[candidates[j]];
      if (d && !d.full && d.reason === "open" && d.slots !== null && d.slots > maxOpenSlots) {
        maxOpenSlots = d.slots;
      }
    }
    var denom = Math.max(maxOpenSlots, Math.max(1, cfg.fullScoreSlots));
    var neutral = Math.max(0, Math.min(10, Math.trunc(cfg.neutralScore)));

    return candidates.map(function (host) {
      var dec = byNode[host];
      if (!dec) return { host: host, score: neutral };
      if (dec.reason === "stale" || dec.reason === "unknown") return { host: host, score: neutral };
      if (dec.full || dec.reason === "pressure" || dec.reason === "capped") return { host: host, score: 0 };
      if (dec.slots === null) return { host: host, score: neutral };
      if (dec.slots === 0) return { host: host, score: 0 };
      var scaled = Math.round((dec.slots / denom) * 10);
      return { host: host, score: Math.max(1, Math.min(10, scaled)) };
    });
  }

  function estimateFromCluster(input) {
    var nodeCount = Math.round(clampNum(input && input.nodeCount, 1, 10000, 10));
    var ramGb = clampNum(input && input.ramGb, 1, 4096, 4);
    var nodePriceMonth = clampNum(input && input.nodePriceMonth, 0, 1000000, 6);
    var currency = sanitizeCurrency(input && input.currency);
    var podFootprintMb = Math.round(clampNum(input && input.podFootprintMb, 16, 65536, 235));
    var densityGainPct = clampNum(input && input.densityGainPct, 0, 50, 15);
    var applyTaints = Boolean(input && input.applyTaints);

    // OS / kubelet / k3s 用にノード RAM の約 15% を差し引いた Pod 収容数の概算
    var perNodeUsableMb = Math.max(podFootprintMb, Math.round(ramGb * 1024 * 0.85));
    var podsPerNodeBaseline = Math.max(1, Math.floor(perNodeUsableMb / podFootprintMb));
    var podsBaselineTotal = nodeCount * podsPerNodeBaseline;
    var factor = 1 + densityGainPct / 100;
    var podsWithMemDensityTotal = Math.round(podsBaselineTotal * factor);
    var extraPods = Math.max(0, podsWithMemDensityTotal - podsBaselineTotal);

    var savedNodes = nodeCount * (1 - 1 / factor);
    var monthlySaved = savedNodes * nodePriceMonth;
    var yearlySaved = monthlySaved * 12;

    var priceArg = Number.isInteger(nodePriceMonth) ? String(nodePriceMonth) : nodePriceMonth.toFixed(2);
    var helmCommand =
      "helm install mem-density oci://ghcr.io/chikato222/charts/mem-density \\\n" +
      "  --version 0.1.0 \\\n" +
      "  --namespace mem-density --create-namespace \\\n" +
      "  --set controller.nodePriceMonth=" + priceArg + " \\\n" +
      "  --set controller.currency=" + currency +
      (applyTaints ? " \\\n  --set controller.applyTaints=true" : "");

    return {
      nodeCount: nodeCount,
      ramGb: ramGb,
      nodePriceMonth: nodePriceMonth,
      currency: currency,
      podFootprintMb: podFootprintMb,
      densityGainPct: densityGainPct,
      podsPerNodeBaseline: podsPerNodeBaseline,
      podsBaselineTotal: podsBaselineTotal,
      podsWithMemDensityTotal: podsWithMemDensityTotal,
      extraPods: extraPods,
      savedNodes: savedNodes,
      monthlySaved: monthlySaved,
      yearlySaved: yearlySaved,
      helmCommand: helmCommand
    };
  }

  return {
    MB: MB,
    DEFAULT_SAVINGS_CFG: DEFAULT_SAVINGS_CFG,
    DEFAULT_ADMIT_CFG: DEFAULT_ADMIT_CFG,
    DEFAULT_SCORE_CFG: DEFAULT_SCORE_CFG,
    SAMPLE_REPORTS_PRESET: SAMPLE_REPORTS_PRESET,
    BENCH_MODEL_PRESET: BENCH_MODEL_PRESET,
    CLOUD_PRESETS: CLOUD_PRESETS,
    parseReports: parseReports,
    summarize: summarize,
    capacity: capacity,
    plan: plan,
    scoreNodes: scoreNodes,
    estimateFromCluster: estimateFromCluster
  };
});
