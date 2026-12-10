// Draws the snapshot that `ply ui` serves or `ply build` writes.
//
// The binary computes every count, state, column, and diff. This file lays
// them out and draws them. It builds elements with DOM calls; the only HTML
// it inserts is each doc's body, which the binary rendered with raw HTML
// escaped.
(function () {
  "use strict";

  var data = window.PLY_DATA;
  var filterText = "";
  var heatSelection = null;
  var graphFocus = null;
  var SVG = "http://www.w3.org/2000/svg";

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    setAttrs(node, attrs);
    append(node, children);
    return node;
  }

  function svg(tag, attrs, children) {
    var node = document.createElementNS(SVG, tag);
    setAttrs(node, attrs);
    append(node, children);
    return node;
  }

  function setAttrs(node, attrs) {
    if (!attrs) return;
    Object.keys(attrs).forEach(function (key) {
      var value = attrs[key];
      if (value === null || value === undefined || value === false) return;
      if (key === "text") node.textContent = value;
      else node.setAttribute(key, value);
    });
  }

  function append(node, children) {
    if (children === null || children === undefined) return;
    if (!Array.isArray(children)) children = [children];
    children.forEach(function (child) {
      if (child === null || child === undefined || child === false) return;
      node.appendChild(typeof child === "string" ? document.createTextNode(child) : child);
    });
  }

  function pill(text, cls) {
    return el("span", { class: "pill" + (cls ? " " + cls : ""), text: text });
  }

  function plural(n, one, many) {
    return n + " " + (n === 1 ? one : many);
  }

  function snapshot() {
    return data.snapshot;
  }

  function docsById() {
    var map = {};
    snapshot().docs.forEach(function (d) { map[d.id] = d; });
    return map;
  }

  function docMatches(doc) {
    if (!filterText) return true;
    var needle = filterText.toLowerCase();
    var fields = [doc.id, doc.title].concat(doc.tags || [], doc.owners || []);
    return fields.some(function (f) { return String(f).toLowerCase().indexOf(needle) !== -1; });
  }

  function route() {
    var hash = decodeURIComponent(location.hash.replace(/^#/, ""));
    if (hash.indexOf("doc=") === 0) return { view: "doc", id: hash.slice(4) };
    if (hash === "board" || hash === "heatmap") return { view: hash };
    return { view: "graph" };
  }

  function docHref(id) {
    return "#doc=" + encodeURIComponent(id);
  }

  // Header

  function renderHeader() {
    var s = snapshot();
    var c = s.counts;
    document.getElementById("project").textContent = s.project;
    document.getElementById("commit").textContent = s.commit ? "at " + s.commit.slice(0, 10) : "";
    document.title = "Ply: " + s.project;
    var counts = document.getElementById("counts");
    counts.textContent = "";
    append(counts, [
      el("span", { class: "count", text: plural(c.docs, "doc", "docs") }),
      el("span", { class: "count", text: plural(c.anchors_verified, "anchor", "anchors") + " checked" }),
      el("span", { class: "count state-error", text: plural(c.errors, "error", "errors") }),
      el("span", { class: "count state-warning", text: plural(c.warnings, "warning", "warnings") }),
      el("span", { class: "count state-note", text: plural(c.notes, "note", "notes") }),
      el("span", { class: "count", text: plural(c.drifted_anchors, "drifted anchor", "drifted anchors") })
    ]);
    if (c.regions_not_current) {
      counts.appendChild(el("span", {
        class: "count state-warning",
        text: plural(c.regions_not_current, "region not current", "regions not current")
      }));
    }
    document.getElementById("mode").textContent = data.live
      ? "Read-only. Updates when files change."
      : "Static export. Rebuild with ply build to update.";
    var current = route().view;
    Array.prototype.forEach.call(document.querySelectorAll("#nav a"), function (a) {
      a.classList.toggle("active", a.getAttribute("data-view") === current);
    });
  }

  // Graph

  var KIND_ORDER = { invariant: 0, contract: 1, adr: 2, spec: 3, runbook: 4, view: 5, doc: 6, scratch: 7 };

  function renderGraph(view) {
    var s = snapshot();
    var docs = docsById();
    var nodesById = {};
    s.graph.nodes.forEach(function (n) { nodesById[n.id] = n; });

    var visibleDocs = {};
    s.graph.nodes.forEach(function (n) {
      if (n.kind === "doc" && docMatches(docs[n.label] || { id: n.label, title: "" })) visibleDocs[n.id] = true;
    });
    var edges = s.graph.edges.filter(function (e) { return visibleDocs[e.from]; });
    var left = {};
    var right = {};
    Object.keys(visibleDocs).forEach(function (id) { left[id] = true; });
    edges.forEach(function (e) {
      var target = nodesById[e.to];
      if (!target) return;
      if (target.kind === "doc" || target.kind === "missingdoc") left[e.to] = true;
      else right[e.to] = true;
    });

    var leftNodes = Object.keys(left).map(function (id) { return nodesById[id]; }).filter(Boolean);
    leftNodes.sort(function (a, b) {
      var ka = KIND_ORDER[a.doc_kind] === undefined ? 9 : KIND_ORDER[a.doc_kind];
      var kb = KIND_ORDER[b.doc_kind] === undefined ? 9 : KIND_ORDER[b.doc_kind];
      return ka - kb || (a.label < b.label ? -1 : a.label > b.label ? 1 : 0);
    });
    var leftIndex = {};
    leftNodes.forEach(function (n, i) { leftIndex[n.id] = i; });
    // Each code node sits under the first doc that anchors it, so most edges
    // run across instead of down.
    var firstDoc = {};
    edges.forEach(function (e) {
      if (!right[e.to]) return;
      var i = leftIndex[e.from];
      if (firstDoc[e.to] === undefined || i < firstDoc[e.to]) firstDoc[e.to] = i;
    });
    var rightNodes = Object.keys(right).map(function (id) { return nodesById[id]; });
    rightNodes.sort(function (a, b) {
      var d = firstDoc[a.id] - firstDoc[b.id];
      if (d) return d;
      var fa = (a.file || "~") + ":" + String(a.line || 0).padStart(7, "0") + a.label;
      var fb = (b.file || "~") + ":" + String(b.line || 0).padStart(7, "0") + b.label;
      return fa < fb ? -1 : fa > fb ? 1 : 0;
    });

    if (!leftNodes.length) {
      view.appendChild(el("p", { class: "empty", text: "No docs match the filter." }));
      return;
    }

    var ROW = 20;
    var TOP = 36;
    var CHAR = 6.8;
    var longest = function (nodes, extra) {
      return nodes.reduce(function (m, n) { return Math.max(m, n.label.length + extra(n)); }, 4);
    };
    var LEFT_X = 24 + longest(leftNodes, function () { return 0; }) * CHAR;
    var RIGHT_X = LEFT_X + 280;
    var width = RIGHT_X + 24 + longest(rightNodes, function (n) { return n.kind === "test" ? 7 : 0; }) * CHAR;
    var pos = {};
    rightNodes.forEach(function (n, i) { pos[n.id] = { x: RIGHT_X, y: TOP + i * ROW + 10, side: "right" }; });
    // A doc sits beside the middle of the code it anchors, and never closer
    // than one row to the doc above it.
    var targetsOf = {};
    edges.forEach(function (e) {
      if (pos[e.to]) (targetsOf[e.from] = targetsOf[e.from] || []).push(pos[e.to].y);
    });
    var lastY = TOP + 10 - ROW;
    leftNodes.forEach(function (n) {
      var ys = (targetsOf[n.id] || []).sort(function (a, b) { return a - b; });
      var want = ys.length ? ys[Math.floor((ys.length - 1) / 2)] : lastY + ROW;
      var y = Math.max(want, lastY + ROW);
      pos[n.id] = { x: LEFT_X, y: y, side: "left" };
      lastY = y;
    });
    var height = Math.max(lastY, TOP + rightNodes.length * ROW) + 24;

    var root = svg("svg", {
      class: "graph",
      width: width,
      height: height,
      viewBox: "0 0 " + width + " " + height,
      role: "img",
      "aria-label": "Docs and the code they anchor"
    });
    append(root, [
      svg("text", { class: "colhead", x: LEFT_X + 12, y: 18, text: "Docs" }),
      svg("text", { class: "colhead", x: RIGHT_X + 12, y: 18, text: "Code they anchor" })
    ]);

    var edgeLayer = svg("g");
    var nodeLayer = svg("g");
    root.appendChild(edgeLayer);
    root.appendChild(nodeLayer);

    var edgesOf = {};
    edges.forEach(function (e, i) {
      var a = pos[e.from];
      var b = pos[e.to];
      if (!a || !b) return;
      var d;
      if (b.side === "right") {
        var mid = (a.x + b.x) / 2;
        d = "M" + (a.x + 6) + "," + a.y + " C" + mid + "," + a.y + " " + mid + "," + b.y + " " + (b.x - 6) + "," + b.y;
      } else {
        var bend = LEFT_X + 30 + Math.min(120, Math.abs(b.y - a.y) / 5);
        d = "M" + (a.x + 6) + "," + a.y + " C" + bend + "," + a.y + " " + bend + "," + b.y + " " + (b.x + 6) + "," + b.y;
      }
      var cls = "edge state-" + e.state + (e.kind === "supersedes" ? " supersedes" : "");
      var path = svg("path", { class: cls, d: d, "data-edge": i });
      var title = e.kind === "anchor" ? e.anchor : e.kind === "supersedes" ? "supersedes" : "references";
      path.appendChild(svg("title", { text: title + " (" + e.state + ")" }));
      edgeLayer.appendChild(path);
      (edgesOf[e.from] = edgesOf[e.from] || []).push({ path: path, other: e.to });
      (edgesOf[e.to] = edgesOf[e.to] || []).push({ path: path, other: e.from });
    });

    var groups = {};
    leftNodes.concat(rightNodes).forEach(function (n) {
      var p = pos[n.id];
      var g = svg("g", { class: "node", "data-id": n.id });
      var dotClass = "dot state-" + n.state + (n.kind === "broken" || n.kind === "missingdoc" ? " broken" : "");
      if (n.kind === "doc" || n.kind === "missingdoc") {
        g.appendChild(svg("rect", { class: dotClass, x: p.x - 5, y: p.y - 5, width: 10, height: 10, rx: 2 }));
        g.appendChild(svg("text", { x: p.x - 12, y: p.y + 4, "text-anchor": "end", text: n.label }));
      } else {
        g.appendChild(svg("circle", { class: dotClass, cx: p.x, cy: p.y, r: 5 }));
        var label = n.label + (n.kind === "test" ? " (test)" : "");
        g.appendChild(svg("text", { class: "code", x: p.x + 12, y: p.y + 4, text: label }));
        var where = n.file ? n.file + (n.line ? ":" + n.line : "") : n.kind;
        g.appendChild(svg("title", { text: where }));
      }
      groups[n.id] = g;
      nodeLayer.appendChild(g);
    });

    var side = el("aside", { class: "side" });
    function showSide(id) {
      side.textContent = "";
      var n = nodesById[id];
      if (!n) {
        append(side, el("p", { class: "muted", text: "Point at a node to trace its edges. Select a doc to open it." }));
        return;
      }
      var linked = (edgesOf[id] || []).map(function (x) { return nodesById[x.other]; }).filter(Boolean);
      append(side, [
        el("h3", { text: n.label }),
        el("div", { class: "muted mono", text: n.file ? n.file + (n.line ? ":" + n.line : "") : n.kind }),
        el("div", null, [pill(n.state, "state-" + n.state), " ", pill(n.kind)]),
        el("p", { text: n.kind === "doc" ? "Links:" : "Bound by:" }),
        el("ul", null, linked.map(function (o) {
          var isDoc = o.kind === "doc";
          return el("li", null, isDoc ? el("a", { href: docHref(o.label), text: o.label }) : o.label);
        }))
      ]);
    }
    showSide(graphFocus);

    function focus(id) {
      graphFocus = id;
      root.classList.toggle("focus", !!id);
      Array.prototype.forEach.call(root.querySelectorAll(".on"), function (x) { x.classList.remove("on"); });
      if (id && groups[id]) {
        groups[id].classList.add("on");
        (edgesOf[id] || []).forEach(function (x) {
          x.path.classList.add("on");
          if (groups[x.other]) groups[x.other].classList.add("on");
        });
      }
      showSide(id);
    }
    root.addEventListener("mouseover", function (ev) {
      var g = ev.target.closest && ev.target.closest("g.node");
      if (g) focus(g.getAttribute("data-id"));
    });
    root.addEventListener("click", function (ev) {
      var g = ev.target.closest && ev.target.closest("g.node");
      if (!g) return;
      var n = nodesById[g.getAttribute("data-id")];
      if (n && n.kind === "doc") location.hash = docHref(n.label);
    });
    if (graphFocus) focus(graphFocus);

    var scroll = el("div", { class: "graph-scroll" }, root);
    view.appendChild(el("div", { class: "graph-wrap" }, [scroll, side]));
  }

  // Board

  function renderBoard(view) {
    var columns = snapshot().board.columns;
    var board = el("div", { class: "board" });
    columns.forEach(function (col) {
      var cards = col.cards.filter(docMatches);
      var column = el("section", { class: "column" }, [
        el("h3", null, [col.label, el("span", { class: "muted", text: String(cards.length) })])
      ]);
      cards.forEach(function (card) {
        var meta = [pill(card.kind), pill(card.evidence)];
        if (card.cites_test) meta.push(pill("cites a test"));
        meta.push(pill(plural(card.anchors, "anchor", "anchors")));
        if (card.errors) meta.push(pill(plural(card.errors, "error", "errors"), "state-error"));
        if (card.warnings) meta.push(pill(plural(card.warnings, "warning", "warnings"), "state-warning"));
        if (card.notes) meta.push(pill(plural(card.notes, "note", "notes"), "state-note"));
        card.tags.forEach(function (t) { meta.push(pill("#" + t)); });
        column.appendChild(el("a", { class: "card", href: docHref(card.id) }, [
          el("div", { class: "title", text: card.title }),
          el("div", { class: "id", text: card.id }),
          card.owners.length ? el("div", { class: "muted", text: card.owners.join(", ") }) : null,
          el("div", { class: "meta" }, meta)
        ]));
      });
      if (!cards.length) column.appendChild(el("div", { class: "muted", text: "None" }));
      board.appendChild(column);
    });
    view.appendChild(board);
    view.appendChild(el("p", { class: "muted", text: "Specs and ADRs by status. “Cites a test” means the doc anchors a test. Ply doesn’t run tests, so it doesn’t say whether the test passes." }));
  }

  // Heatmap

  function diffBlock(text) {
    var pre = el("pre", { class: "diff" });
    text.split("\n").forEach(function (line) {
      var cls = null;
      if (line.indexOf("@@") === 0) cls = "hunk";
      else if (line.indexOf("+++") === 0 || line.indexOf("---") === 0) cls = "muted";
      else if (line[0] === "+") cls = "add";
      else if (line[0] === "-") cls = "del";
      pre.appendChild(el("span", { class: cls, text: line + "\n" }));
    });
    return pre;
  }

  function renderHeatmap(view) {
    var heat = snapshot().heatmap;
    var docs = docsById();
    var rows = heat.rows
      .map(function (id, i) { return { id: id, index: i }; })
      .filter(function (r) { return docMatches(docs[r.id] || { id: r.id, title: "" }); });
    if (!heat.rows.length) {
      view.appendChild(el("p", { class: "empty", text: "No doc anchors code yet." }));
      return;
    }
    var cells = {};
    heat.cells.forEach(function (c) { cells[c.row + ":" + c.column] = c; });

    var table = el("table", { class: "heat" });
    var head = el("tr", null, el("th"));
    heat.columns.forEach(function (c) { head.appendChild(el("th", { class: "col", scope: "col", text: c })); });
    table.appendChild(el("thead", null, head));
    var body = el("tbody");
    rows.forEach(function (r) {
      var tr = el("tr", null, el("th", { class: "row", scope: "row" }, el("a", { href: docHref(r.id), text: r.id })));
      heat.columns.forEach(function (_, ci) {
        var c = cells[r.index + ":" + ci];
        if (!c) {
          tr.appendChild(el("td"));
          return;
        }
        var key = r.index + ":" + ci;
        var td = el("td", {
          class: "cell state-" + c.state + (heatSelection === key ? " selected" : ""),
          title: plural(c.anchors, "anchor", "anchors") + ", " + c.state,
          text: String(c.anchors),
          tabindex: "0",
          "data-key": key
        });
        tr.appendChild(td);
      });
      body.appendChild(tr);
    });
    table.appendChild(body);
    table.addEventListener("click", function (ev) {
      var td = ev.target.closest && ev.target.closest("td.cell");
      if (!td) return;
      heatSelection = td.getAttribute("data-key");
      render();
    });

    view.appendChild(el("p", { class: "muted", text: "Rows are docs, columns are the directories their anchors point into. A cell counts the anchors and takes the most severe unacknowledged state among them. Select a cell to see what drifted." }));
    view.appendChild(el("div", { class: "graph-scroll" }, table));

    if (heatSelection) {
      var parts = heatSelection.split(":");
      var row = Number(parts[0]);
      var col = Number(parts[1]);
      var drifted = heat.drifted.filter(function (d) { return d.row === row && d.column === col; });
      var panel = el("section", { class: "drift" }, el("h2", { text: heat.rows[row] + " in " + heat.columns[col] }));
      if (!drifted.length) panel.appendChild(el("p", { class: "muted", text: "No drifted anchors in this cell." }));
      drifted.forEach(function (d) {
        append(panel, [
          el("h3", null, [el("code", { text: d.anchor }), " ", pill(d.code, "state-" + d.severity)]),
          el("p", { text: d.message }),
          d.section_heading ? el("div", { class: "muted", text: "Doc section: " + d.section_heading }) : null,
          el("pre", { text: d.section_text }),
          d.diff
            ? el("div", null, [
                el("div", { class: "muted", text: "Changes since the version acknowledged in " + (d.acknowledged_commit || "").slice(0, 10) + ":" }),
                diffBlock(d.diff)
              ])
            : el("p", { class: "muted", text: "No diff: " + (d.diff_note || "the code is unchanged") + "." })
        ]);
      });
      view.appendChild(panel);
    }

    var repo = snapshot().repo_diagnostics;
    if (repo.length) {
      view.appendChild(el("h2", { text: "Repository diagnostics" }));
      view.appendChild(diagList(repo));
    }
  }

  // Doc

  function diagList(diags) {
    return el("ul", { class: "diags" }, diags.map(function (d) {
      return el("li", null, [
        pill(d.severity, "state-" + d.severity), " ",
        el("code", { text: d.code }), " ",
        el("span", { class: "muted mono", text: d.path + ":" + d.line }), " ",
        d.message,
        d.help ? el("div", { class: "muted", text: d.help }) : null
      ]);
    }));
  }

  function renderDoc(view, id) {
    var doc = docsById()[id];
    if (!doc) {
      view.appendChild(el("p", { class: "empty", text: "No doc has the ID " + id + "." }));
      return;
    }
    var meta = [
      pill(doc.kind), pill(doc.status), pill(doc.authority), pill(doc.evidence),
      pill(doc.state, "state-" + doc.state),
      pill(plural(doc.anchors, "anchor", "anchors"))
    ];
    doc.owners.forEach(function (o) { meta.push(pill(o)); });
    doc.tags.forEach(function (t) { meta.push(pill("#" + t)); });
    var article = el("article", { class: "doc" }, [
      el("h1", { text: doc.title }),
      el("div", { class: "muted mono", text: doc.id + " · " + doc.path }),
      el("div", { class: "meta" }, meta)
    ]);
    if (doc.diagnostics.length) {
      append(article, [el("h2", { text: "Diagnostics" }), diagList(doc.diagnostics)]);
    }
    if (doc.view_errors.length) {
      append(article, [
        el("h2", { text: "Generated views" }),
        el("p", { class: "state-error", text: "These region markers don't pair with a query, so the doc is shown as committed. Fix them, then run ply render." }),
        el("ul", {}, doc.view_errors.map(function (e) { return el("li", { class: "mono", text: e }); }))
      ]);
    }
    var body = el("div", { class: "body" });
    // The binary rendered this HTML with raw HTML escaped and links checked.
    body.innerHTML = doc.html;
    article.appendChild(body);
    view.appendChild(article);
  }

  // Shell

  function render() {
    renderHeader();
    var view = document.getElementById("view");
    view.textContent = "";
    var r = route();
    if (r.view === "doc") renderDoc(view, r.id);
    else if (r.view === "board") renderBoard(view);
    else if (r.view === "heatmap") renderHeatmap(view);
    else renderGraph(view);
  }

  function poll() {
    if (!data.live) return;
    setInterval(function () {
      fetch("fingerprint", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.text() : null; })
        .then(function (fp) {
          if (!fp || fp === data.fingerprint) return null;
          return fetch("snapshot.json", { cache: "no-store" }).then(function (r) { return r.ok ? r.json() : null; });
        })
        .then(function (next) {
          if (next) {
            data = next;
            render();
          }
        })
        .catch(function () { /* The server stopped; keep the last snapshot on screen. */ });
    }, 2000);
  }

  if (!data) {
    document.getElementById("view").textContent = "snapshot.js did not load.";
    return;
  }
  var filter = document.getElementById("filter");
  filter.addEventListener("input", function () {
    filterText = filter.value.trim();
    render();
  });
  window.addEventListener("hashchange", function () {
    window.scrollTo(0, 0);
    render();
  });
  render();
  poll();
})();
