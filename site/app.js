(function () {
  "use strict";

  var E = window.MemDensityEngine;
  if (!E) return;

  var SVG_NS = "http://www.w3.org/2000/svg";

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
    if (cur === "JPY") return Math.round(val).toLocaleString("ja-JP") + " JPY";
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
        var old = btn.textContent;
        btn.textContent = "コピー済み";
        setTimeout(function () { btn.textContent = old; }, 1200);
      }).catch(function () {});
    }
  });

  // --- Tab 1: Cluster estimator ---
  var presetWrap = document.getElementById("cloud-presets");
  E.CLOUD_PRESETS.forEach(function (p) {
    var b = el("button", "btn btn-sm", p.label);
    b.type = "button";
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
  });

  function renderClusterChart(est) {
    var svg = document.getElementById("c-chart");
    svg.replaceChildren();
    var maxPods = Math.max(1, est.podsWithMemDensityTotal);
    var rows = [
      { label: "標準 (LimitedSwap 基準)", val: est.podsBaselineTotal, color: "#94a3b8", y: 20 },
      { label: "mem-density 導入後", val: est.podsWithMemDensityTotal, color: "#059669", y: 74 }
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

    document.getElementById("lbl-nodes").textContent = est.nodeCount + " 台";
    document.getElementById("c-res-nodes").textContent = est.savedNodes.toFixed(2) + " 台分";
    document.getElementById("c-res-gain").textContent = "実効密度 +" + est.densityGainPct + "% 想定";
    document.getElementById("c-res-month").textContent = fmtMoney(est.monthlySaved, est.currency);
    document.getElementById("c-res-year").textContent = "年換算 " + fmtMoney(est.yearlySaved, est.currency);
    document.getElementById("c-res-extra").textContent = "+" + est.extraPods + " Pod";
    document.getElementById("c-res-pods").textContent = est.podsBaselineTotal + " → " + est.podsWithMemDensityTotal + " Pod";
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
      svg.appendChild(svgEl("text", { x: 10, y: 24, fill: "#64748b", "font-size": 12 }, "表示できるノードがありません"));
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
      errBox.textContent = "JSON 解析エラー: " + parsed.error;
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

    document.getElementById("n-res-saved").textContent = sum.nodesSaved.toFixed(3) + " 台分";
    document.getElementById("n-res-counted").textContent = "集計 " + sum.nodesCounted + " / 報告 " + sum.nodesReporting + " 台";
    document.getElementById("n-res-money").textContent = fmtMoney(sum.savingMonth, sum.currency);
    document.getElementById("n-res-swap").textContent = "使用中貸出 swap " + Math.round(sum.swapLentUsedBytes / E.MB) + " MB";
    document.getElementById("n-res-slots").textContent = p.slotsOpen + " Pod";
    document.getElementById("n-res-full").textContent = "満員 " + p.full.length + " 台 / capped " + p.capped;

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
  renderCluster();
  renderNmr();
})();
