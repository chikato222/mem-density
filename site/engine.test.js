"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const engine = require("./engine.js");

const rootDir = path.resolve(__dirname, "..");

function approx(a, b, tol = 1e-6) {
  assert.ok(Math.abs(a - b) <= tol, `expected ${a} ≈ ${b} (±${tol})`);
}

// 1. lab/stage3/sample-reports.json との 1:1 パリティ（Rust report::tests::prometheus_has_totals_and_per_node_lines 相当）
{
  const raw = fs.readFileSync(path.join(rootDir, "lab/stage3/sample-reports.json"), "utf8");
  const parsed = engine.parseReports(raw);
  assert.equal(parsed.ok, true, parsed.error);
  assert.equal(parsed.reports.length, 4);

  const now = Math.max(...parsed.reports.map((r) => r.observedAt));
  assert.equal(now, 1765260005);

  const sum = engine.summarize({ nodePriceMonth: 6, currency: "EUR" }, parsed.reports, now);
  assert.equal(sum.nodesReporting, 4);
  assert.equal(sum.nodesCounted, 2);
  assert.equal(sum.pods, 89); // node-d(stale) を除く 30+28+31
  assert.deepEqual(
    sum.nodes.map((n) => [n.node, n.verdict]),
    [
      ["node-a", "counted"],
      ["node-b", "counted"],
      ["node-c", "pressured"],
      ["node-d", "stale"]
    ]
  );
  // (629145600 + 314572800) / 4089446400 = 0.2307692307...
  approx(sum.nodesSaved, 0.2307692307, 1e-6);
  approx(sum.savingMonth, 1.3846153846, 1e-5);

  const plan = engine.plan({}, parsed.reports, new Set(), now);
  assert.deepEqual(
    plan.nodes.map((d) => [d.node, d.full, d.reason]),
    [
      ["node-a", false, "unknown"],
      ["node-b", false, "unknown"],
      ["node-c", true, "pressure"],
      ["node-d", false, "stale"]
    ]
  );
  const scores = engine.scoreNodes({}, plan, plan.nodes.map((d) => d.node));
  assert.deepEqual(scores, [
    { host: "node-a", score: 5 },
    { host: "node-b", score: 5 },
    { host: "node-c", score: 0 },
    { host: "node-d", score: 5 }
  ]);
}

// 2. lab/stage3/bench-model-reports.json との 1:1 パリティ（Rust admit::tests::bench_model_stops_at_thirty_pods 相当）
{
  const raw = fs.readFileSync(path.join(rootDir, "lab/stage3/bench-model-reports.json"), "utf8");
  const parsed = engine.parseReports(raw);
  assert.equal(parsed.ok, true, parsed.error);
  const now = Math.max(...parsed.reports.map((r) => r.observedAt));

  const plan = engine.plan({}, parsed.reports, new Set(), now);
  assert.deepEqual(plan.full, ["bench-29pods", "bench-30pods", "bench-31pods"]);
  assert.equal(plan.capped, 0);
  assert.equal(plan.slotsOpen, 6);

  const byNode = Object.fromEntries(plan.nodes.map((d) => [d.node, d]));
  assert.equal(byNode["bench-26pods"].reason, "open");
  assert.equal(byNode["bench-26pods"].slots, 3);
  assert.equal(byNode["bench-27pods"].slots, 2);
  assert.equal(byNode["bench-28pods"].slots, 1);
  assert.equal(byNode["bench-29pods"].reason, "no-slots");
  assert.equal(byNode["bench-29pods"].slots, 0);

  const scores = engine.scoreNodes({}, plan, plan.nodes.map((d) => d.node));
  assert.deepEqual(scores, [
    { host: "bench-26pods", score: 3 },
    { host: "bench-27pods", score: 2 },
    { host: "bench-28pods", score: 1 },
    { host: "bench-29pods", score: 0 },
    { host: "bench-30pods", score: 0 },
    { host: "bench-31pods", score: 0 }
  ]);
}

// 3. kubectl get nmr -o json ラッパ・異常入力の解釈
{
  const itemsWrap = JSON.stringify({
    apiVersion: "mem-density.io/v1alpha1",
    kind: "NodeMemoryReportList",
    items: [
      { metadata: { name: "k1" }, spec: engine.BENCH_MODEL_PRESET[0] },
      { metadata: { name: "k2" }, spec: engine.BENCH_MODEL_PRESET[4] }
    ]
  });
  const okRes = engine.parseReports(itemsWrap);
  assert.equal(okRes.ok, true);
  assert.equal(okRes.reports.length, 2);
  assert.equal(engine.parseReports("{}").ok, false);
  assert.equal(engine.parseReports("[{\"nodeName\":\"x\"}]").ok, false);
  assert.equal(engine.parseReports("not-json").ok, false);

  // Rust serde 整数・u32 境界・空 memdVersion の一致
  const floatPods = Object.assign({}, engine.BENCH_MODEL_PRESET[0], { pods: 1.5 });
  assert.equal(engine.parseReports(JSON.stringify([floatPods])).ok, false);
  const overflowPods = Object.assign({}, engine.BENCH_MODEL_PRESET[0], { pods: 4294967296 });
  assert.equal(engine.parseReports(JSON.stringify([overflowPods])).ok, false);
  const floatMem = Object.assign({}, engine.BENCH_MODEL_PRESET[0], { memTotalBytes: 1024.5 });
  assert.equal(engine.parseReports(JSON.stringify([floatMem])).ok, false);
  const emptyVer = Object.assign({}, engine.BENCH_MODEL_PRESET[0], { memdVersion: "" });
  assert.equal(engine.parseReports(JSON.stringify([emptyVer])).ok, true);
}

// 4. maxFullFraction 上限の優先順位（pressure -> prevFull -> low slots -> node name）とスコア 0
{
  const now = 1765260000;
  const r1 = Object.assign({}, engine.BENCH_MODEL_PRESET[5], { nodeName: "n-pressure", nodePsiFull: 8.0 });
  const r2 = Object.assign({}, engine.BENCH_MODEL_PRESET[4], { nodeName: "n-prevfull", pods: 29 });
  const r3 = Object.assign({}, engine.BENCH_MODEL_PRESET[4], { nodeName: "n-noslots" });
  const r4 = Object.assign({}, engine.BENCH_MODEL_PRESET[0], { nodeName: "n-open" });
  // 4 ノード × 0.5 = 上限 2 台 -> n-pressure と n-prevfull が満員、n-noslots は capped
  const p = engine.plan({ maxFullFraction: 0.5 }, [r4, r3, r2, r1], new Set(["n-prevfull"]), now);
  assert.equal(p.capped, 1);
  assert.deepEqual(p.full, ["n-pressure", "n-prevfull"]);
  const n3 = p.nodes.find((d) => d.node === "n-noslots");
  assert.equal(n3.full, false);
  assert.equal(n3.reason, "capped");
  const scores = engine.scoreNodes({}, p, ["n-open", "n-noslots", "n-pressure", "missing"]);
  assert.deepEqual(scores, [
    { host: "n-open", score: 3 },
    { host: "n-noslots", score: 0 },
    { host: "n-pressure", score: 0 },
    { host: "missing", score: 5 }
  ]);
}

// 5. estimateFromCluster の試算値とコマンド生成のサニタイズ（シェルインジェクション防止）
{
  const est = engine.estimateFromCluster({
    nodeCount: 20,
    ramGb: 8,
    nodePriceMonth: 50,
    currency: "usd; rm -rf /",
    podFootprintMb: 250,
    densityGainPct: 15,
    applyTaints: false
  });
  assert.equal(est.currency, "EUR");
  assert.ok(!est.helmCommand.includes("; rm"));
  assert.ok(est.helmCommand.includes("--set controller.currency=EUR"));
  assert.ok(!est.helmCommand.includes("applyTaints=true"));
  approx(est.savedNodes, 20 * (1 - 1 / 1.15), 1e-9);
  approx(est.monthlySaved, est.savedNodes * 50, 1e-9);
  assert.ok(est.extraPods > 0);
}

// 6. site/index.html の全 data-i18n キーが site/app.js の ja / en 双方に存在し、innerHTML 非使用であること
{
  const html = fs.readFileSync(path.join(__dirname, "index.html"), "utf8");
  const appJs = fs.readFileSync(path.join(__dirname, "app.js"), "utf8");
  assert.ok(!appJs.includes("innerHTML"), "site/app.js must not use innerHTML (XSS protection)");

  const keys = new Set();
  for (const m of html.matchAll(/data-i18n="([^"]+)"/g)) {
    keys.add(m[1]);
  }
  assert.ok(keys.size > 40, `expected >40 i18n keys in index.html, got ${keys.size}`);

  const jaBlockMatch = appJs.match(/ja:\s*\{([\s\S]*?)\n\s*\},\n\s*en:\s*\{([\s\S]*?)\n\s*\}\n\s*\};/);
  assert.ok(jaBlockMatch, "Could not locate I18N ja/en blocks in site/app.js");
  const [, jaBlock, enBlock] = jaBlockMatch;
  for (const k of keys) {
    const keyRe = new RegExp(`\\b${k}:\\s*"`);
    assert.ok(keyRe.test(jaBlock), `Missing JA translation for data-i18n="${k}"`);
    assert.ok(keyRe.test(enBlock), `Missing EN translation for data-i18n="${k}"`);
  }
}

console.log("PASS: site/engine.test.js (all 6 parity, i18n & safety test suites passed).");
