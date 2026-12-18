# Ply: Code-Bound Engineering Knowledge Engine

> **Plain Markdown in git at rest. Incremental semantic graph, drift compiler, agent context engine, and cross-repo contract verifier in motion.**
>
> **Implementation status:** This document describes the full architecture across all milestones. **Shipped today (v0.1–v0.3 Steps 2–5, v0.2.x, v0.4 Steps 1, 2, and 4–6):** Rust, TypeScript, JavaScript, Python, Go, Ruby, Proto, and SQL tree-sitter AST indexing, with a content-keyed cache of each file's symbols and parallel parsing; Lock v3 (`.ply/anchors.lock`) with `[[file:...]]` content hashes; the CLI commands that section 5.4 lists, generated from the code, among them the `ply lsp` editor server (hover cards and drift diagnostics over stdio, not yet checked in a real editor), the read-only `ply mcp` server for coding agents (four tools over stdio), the read-only `ply ui` local app, the `ply build` static export, and `ply render` generated views (symbol, schema, coverage, and drift inventories, which `ply ui` and `ply build` also render live from the working tree; [spec](./specs/v0.4.x-generated-views.md)). **Design vision (v0.4–v0.5 / unimplemented):** `ply mcp` over HTTP, search in the UI, full federation (`ply publish`, `ply sync`, `ply.lock`, signing, `--can-i-deploy`), and resolvers for `route` and `ext` anchors (currently reported as not checkable `N_UNVERIFIED_ANCHOR` by `ply check`). `proto` and `table` anchors resolve through the Proto and SQL adapters, and are notes when the index holds nothing they can name and the lock has no record of them.

Think of **Ply** as **`rust-analyzer` + Obsidian + Linear + Pact (contract testing)**—compiled directly from your repository’s Markdown files and source-code AST into a single zero-runtime-dependency Rust binary.

---

## 1. Core Philosophy

At agent speed, code changes 10× faster than prose. Ply is built on four non-negotiable rules:

1. **Git-native, zero lock-in:** Every document is a standard `.md` file stored in your repository. GitHub renders it, `ripgrep` searches it, PRs diff it, and deleting Ply leaves clean Markdown behind.
2. **Separate *Pinned Intent* from *Living State*:**
   - **Invariants, Specs, and ADRs** represent human/team intent and decisions. Agents **must not** silently mutate them to match buggy code. Ply *anchors* and *verifies* them.
   - **Architecture Views** (dependency graphs, endpoint tables, module maps) represent current reality. Humans **should not** hand-maintain them. Ply *generates* them from the AST + doc graph.
3. **Semantic Anchors, never line numbers:** Docs bind to AST symbols (`[[sym:BillingService::charge]]`), schemas (`[[proto:billing.v1.ChargeRequest]]`), routes (`[[route:POST /v1/charges]]`), and tests (`[[test:tests/charge.rs::idempotency_retry]]`)—not brittle line numbers.
4. **Dual-first-class consumers:** Built simultaneously for **agents** (deterministic, token-budgeted context via MCP/CLI) and **humans** (local-first graph, spec tracker, drift heatmap, and PR knowledge diffs).

---

## 2. Exact File Format & Conventions

Ply requires **no proprietary file extension**. Any `.md` file inside configured doc roots (default: `docs/`, `rfcs/`, `adrs/`) is parsed as CommonMark/GFM plus three lightweight extensions.

### 2.1 Typed Epistemic Frontmatter

Every managed document declares its **epistemic kind** (how authoritative it is) and **lifecycle state**:

````markdown
---
id: inv/idempotent-writes
kind: invariant            # invariant | spec | adr | contract | runbook | view | scratch
status: active             # draft | active | implemented | verified | deprecated | superseded | archived
authority: binding         # binding | advisory | historical | ephemeral
owners: ["@payments-core"]
tags: ["billing", "stripe", "reliability"]
export: true               # Exposes this doc in ply-manifest.json for cross-repo consumers
version: "2.4.0"           # Required when export: true
anchors:
  - sym:BillingService::charge
  - route:POST /v1/charges
  - test:tests/billing.rs::rejects_duplicate_idempotency_key
supersedes: []
superseded_by: null
---

# All Billing Mutations Require Idempotency Keys

Every mutating call entering [[route:POST /v1/charges]] and processed by
[[sym:BillingService::charge]] **must** require a client-supplied
`Idempotency-Key` header persisted atomically before external PSP dispatch.

## Rationale & Precedent
Established after the retry storm incident documented in [[adr/014-retry-storm]].
Downstream callers such as [[ext:checkout::spec/payment-retries]] rely on a
minimum **24-hour** key retention window.

## Current Inventory
```ply-graph
symbols(module="billing::BillingService")
```
````

The `ply-graph` block is a generated view: `ply render` writes the query's result into the doc after the block, and `ply render --check` fails when that result is stale (see section 5.4). Earlier versions of this example showed `callers(...)` and `linked(...)`. Those views aren't built, because tree-sitter gives no name resolution.

### 2.2 Epistemic Kinds & Agent Authority Rules

| Kind | Authority Default | Mutable by Agents? | Included in `ply context`? | Lifecycle States |
| :--- | :--- | :--- | :--- | :--- |
| `invariant` | `binding` | No (requires human approval) | **Always** when touching bound symbols | `draft → active → deprecated` |
| `contract` | `binding` | Schema-locked; breaking changes trigger provider check | **Always** (both locally & in downstream consumers) | `draft → active → deprecated` |
| `spec` | `advisory` → `binding` | Drafts yes; approved specs require PR review | When touching bound symbols or active milestone | `draft → approved → implemented → verified` |
| `adr` | `historical` | Immutable once `accepted` | Only if `status: accepted` (never `superseded`) | `proposed → accepted → superseded` |
| `runbook` | `advisory` | Suggestions allowed | On demand / incident tags | `active → stale` |
| `view` | `ephemeral` | Auto-regenerated by Ply | Summarized or queried on demand | Always live |
| `scratch` | `ephemeral` | Freely writable | **Excluded by default** (prevents context pollution) | Auto-archives after N days |

### 2.3 Anchor Syntax (`[[...]]`)

Ply uses a unified wikilink grammar that stays readable as plain text:

| Prefix | Target | Resolution Mechanism |
| :--- | :--- | :--- |
| `[[sym:Path::Symbol]]` | Function, struct, class, trait, method | Tree-sitter AST + language-specific symbol resolver |
| `[[file:src/auth/mod.rs]]` | Whole module / file | Repo-relative path hash |
| `[[route:POST /v1/charges]]` | HTTP / REST endpoint | OpenAPI / Axum / FastAPI / Express route extractor |
| `[[proto:pkg.v1.Message]]` | Protobuf message, field, enum, service, or RPC | Tree-sitter proto adapter; dots name the segments |
| `[[table:billing.invoices]]` | SQL table, view, column, or named constraint (Prisma and Drizzle later) | Tree-sitter SQL adapter; dots name the segments |
| `[[test:path::test_name]]` | Verification test case | Test AST node + optional JUnit/cargo-test result link |
| `[[adr/014-retry-storm]]` | Internal Ply doc node | Graph node ID |
| `[[ext:billing::contract/idempotent-writes]]` | Cross-repo federated contract | Resolved via `ply.toml` + `ply.lock` |

Ply reads the brackets as CommonMark reads the doc: a `[[...]]` in a code span, a code block, raw HTML, or a link destination is not an anchor, and neither is `\[[...]]` or a kindless `[[...]]` with a comma in it, such as the matrix `[[32, 2]]`. `ply check` and `ply ui` read the same spans. See "Which brackets are anchors" in the v0.2 foundation spec.

### 2.4 Drift Fingerprinting and the Agreement Ledger (`.ply/anchors.lock`)

Ply detects granular drift without writing hashes into Markdown files. It keeps a compact, git-committed **Lock v5** file at `.ply/anchors.lock`. The lock is JSON Lines starting with a `{"ply_lock":5}` version header, sorted with one record per line so branches that touch different anchors merge cleanly. Each record names the hash rules that wrote it, such as `rust-1`, so a Ply upgrade that changes a hash isn't reported as drift (see [ADR-005](./adrs/005-lock-records-name-their-hash-rules.md)). It holds three kinds of record:

- A **`doc` record** for every `authority: binding` doc, with a hash of the doc's text, kind, status, authority, `superseded_by`, `supersedes`, `export`, and `version`. An edit to a binding doc is reported as `W_INTENT_CHANGED` until a human acknowledges it.
- A **`bind` record** for every `[[sym:...]]`, `[[test:...]]`, `[[proto:...]]`, and `[[table:...]]` anchor across indexed languages (Rust, TypeScript, JavaScript, Python, Go, Ruby, Proto, and SQL), with the fully qualified name of the symbol that the anchor resolved to and **two structural hashes** (comment- and formatter-stable), plus a hash of the source text:
  1. **`sig`**: Hash of the symbol's declaration (types, parameters, return type, fields), and of the headers of the scopes around it, such as a method's `impl` or class header. A change is a **Hard Drift** error (`E_SIGNATURE_DRIFT`).
  2. **`body`**: Hash of the implementation's token stream, without comments or formatting. A change is **Soft Drift** (`W_BODY_DRIFT`), reported as a warning for binding docs and as a note by default for non-binding docs (see [ADR-003](./adrs/003-drift-severity-by-authority.md)), which tells the human or agent: *"You changed the logic of `BillingService::charge`. Verify that section `## Retry Semantics` in `inv/idempotent-writes` still holds, then run `ply ack`."*
  3. **`src`**: Hash of the source text that `sig` and `body` are computed from, with its comments and formatting. `ply check` reads it only when other hash rules wrote the record and the structural hashes differ. Equal text passes, with one `N_OLDER_HASH_RULES` note for all such records, and other text is `W_UNCLASSIFIED_DRIFT` on the anchor. A record without `src`, from a lock before version 5, is `W_HASH_RULES_CHANGED` instead. `ply ack` and `ply diff` use `src` in the same way, so records that only moved to new hash rules are a count and not acknowledgments, and `ply ui` uses it to find the acknowledged version in git (see the [lock text hash spec](./specs/v0.2.x-lock-engine-versions.md)).
- A **`file` record** for every `[[file:...]]` anchor in any language, storing a line-ending-normalized (`CRLF` → `LF`) content hash (`W_FILE_DRIFT` on change).

`ply ack` (or scoped `ply ack <doc-id>...`, with optional `--dry-run`) is the only command that writes the lock, so the lock's git diff is the complete list of what a change acknowledged. `ply diff <base>` prints that list (and `--format markdown` renders the full pull request report). A hash change says where to look; a `[[test:...]]` anchor is what shows that a claim still holds, so `ply check` reports how many binding docs cite a test. For the reasoning, see [ADR-002](./adrs/002-lock-as-ledger-and-evidence-tiers.md).

---

## 3. Repository Configuration (`ply.toml`)

Teams add **one** config file to the repo root—**not** a runtime library dependency in `Cargo.toml` or `package.json`:

```toml
[project]
name = "checkout-service"
docs = ["docs", "rfcs"]
code = ["src", "crates", "packages"]

[drift]
# Fail CI on broken anchors or signature drift; warn on binding body/file drift
broken_anchor = "error"
signature_drift = "error"
body_drift = "warn"
advisory_body_drift = "note"
file_drift = "warn"

[agent]
default_token_budget = 6000
exclude_kinds = ["scratch"]
always_include_kinds = ["invariant", "contract"]

[sources]
# Built-in path rules for spec-driven tools. Leave the key out to turn on
# every preset. A list is exact, and `presets = []` turns them all off.
presets = ["openspec", "speckit", "kiro"]

# Path rules for docs without frontmatter. The first matching glob wins,
# frontmatter overrides a rule field by field, and no rule sets authority,
# or unlocks or retires a binding doc.
[[sources.rules]]
path = "notes/drafts/**"
status = "proposed"
lock = false               # resolve this doc's anchors, but write no lock records

[federation]
registry = "oci://ghcr.io/acme/ply-contracts"
publish_on_branch = "main"

[federation.dependencies]
billing = { package = "billing-service", version = "^2.4" }
events  = { package = "platform-events", version = "^1.8" }
```

Every key is optional, but a key that Ply doesn't know is an error that names it and the file. A misspelled key such as `doc` for `docs` would otherwise be ignored, and the docs it meant to list would never be checked.

The `[agent]` settings can't hide a binding invariant or contract from an agent. `exclude_kinds` doesn't apply to binding docs, and one that `always_include_kinds` leaves out of a bundle is listed there as omitted.

`default_token_budget` limits the whole bundle that `ply context` prints, with its headers and its list of omitted docs. Only that list and the binding docs that anchor a target file can exceed it.

A bundle ranks docs that are in force ahead of drafts, proposals, and stale docs, unless the agent selects a change with `ply context --change <path>`. Each doc in it has separate fields for relevance, status, authority, and evidence, and `coverage` counts the docs that have no link to code. For the order, see the [section-level context spec](./specs/v0.3.x-section-level-context.md#lifecycle-order).

---

## 4. Rust Engine Architecture

Rust is the ideal foundation because Ply must run **sub-50ms incremental checks** on every file save, pre-commit hook, LSP keystroke, and agent tool call—distributed as a **single static binary** with zero Node/Python runtime friction.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                          ply (Single Binary)                        │
├─────────────┬──────────────┬───────────────┬──────────────┬─────────────┤
│  ply    │  ply     │  ply      │  ply     │  ply    │
│  check/ctx  │  mcp         │  lsp          │  ui          │  federate   │
│  (CLI / CI) │  (Agents)    │  (Editors)    │  (Web / App) │  (OCI/Lock) │
└──────┬──────┴──────┬───────┴───────┬───────┴──────┬───────┴──────┬──────┘
       └─────────────┴───────────────┼──────────────┴──────────────┘
                                     ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                        Incremental Query Engine                         │
│  • Content-keyed symbol cache (only re-parse changed files)             │
│  • Petgraph in-memory Knowledge Graph                                   │
│  • Context Ranker (graph distance × authority weight × token budget)    │
└──────────────────┬───────────────────────────────────┬──────────────────┘
                   ▼                                   ▼
┌───────────────────────────────────┐ ┌───────────────────────────────────┐
│     Markdown CST & Frontmatter    │ │     Multi-Language AST Indexer    │
│  • pulldown-cmark + YAML parser   │ │  • tree-sitter (Rust/TS/Py/Go/    │
│  • [[anchor]] extractor           │ │    Java/Proto/SQL/OpenAPI)        │
│  • ```ply-graph``` DSL parser │ │  • Normalized sig_hash & body_hash│
└───────────────────────────────────┘ └───────────────────────────────────┘
```

### Target Crate Stack (Current + Planned)
- **`tree-sitter` + language grammars** *(shipped for Rust, TS, JS, Python, Go, Ruby, Proto, SQL)*: Fast, error-tolerant AST parsing across polyglot repos without needing language-specific compilers installed.
- **`serde_yaml` + `petgraph` + `walkdir`** *(shipped)*: Frontmatter parsing, anchor extraction, in-memory knowledge graph, and context ranking.
- **Content-keyed index cache** *(shipped)*: Each source file's symbols are cached outside the repository, keyed by the SHA-256 hash of the file and its module scope, and the files that the cache doesn't hold are parsed on every core. It uses `serde_json` and `std` threads, with no database ([spec](./specs/v0.2.x-languages.md#incremental-index)).
- **`lsp-server` + `lsp-types`** *(shipped v0.4)*: The `ply lsp` editor server speaks the Language Server Protocol over stdio, with no async runtime. Protocol tests drive it; the check in Neovim is still to run, and no editor extension ships for VS Code, Cursor, or Zed.
- **Stdio MCP (`ply-mcp`)** *(shipped v0.3 Step 5)*: The `ply mcp` server speaks the Model Context Protocol over stdio with `serde_json` and `std`, with no async runtime and no MCP library. It reads one JSON-RPC message per line, of 1 MiB at most. The HTTP transport is v0.4 Step 7, which is later.
- **`std::net` + `include_str!` + `pulldown-cmark`** *(shipped v0.4)*: `ply ui` serves the page embedded in the binary from a small read-only server on `http://127.0.0.1:4173`. The page polls a fingerprint of the docs, code, and lock every 2 seconds and reloads the snapshot when it changes. Doc Markdown is rendered to HTML in Rust, with raw HTML shown as text and a Content Security Policy on every response.

---

## 5. How Teams & Agents Actually Use It

### 5.1 Installation & Setup (Zero Runtime Dependency)
Teams never import Ply into production code. They install the CLI with `scripts/install.sh`, or build it with Cargo. The GitHub Action installs its own copy:

```bash
curl -fsSL https://raw.githubusercontent.com/innerply/ply/main/scripts/install.sh | sh
ply init                      # detects languages, creates ply.toml, indexes existing docs/
ply ui                        # serves the read-only graph, spec board, and drift heatmap on 127.0.0.1:4173
```

### 5.2 Visualizing It (`ply ui` & `ply build`)
- **Local app (`ply ui`)**: Serves a read-only view of the working tree on `127.0.0.1`, and reloads within 2 seconds of a change to a doc, the code, or the lock. Nothing in it can edit a doc or acknowledge drift: `ply ack` stays the only writer of the lock. It has four views, each narrowed by a filter on doc ID, title, tag, or owner:
  - **Knowledge graph:** Docs on one side and the code they anchor on the other. Anchors join on the symbol they resolve to, so two docs that name one function differently meet at one node. An anchor that resolves to nothing is marked broken.
  - **Spec board:** Specs and ADRs in lifecycle columns, from `draft` to `verified`, with owners, tags, evidence tier, anchor count, and diagnostic counts. A card says whether the doc cites a test. Ply doesn't run tests, so the board shows no pass or fail.
  - **Drift heatmap:** Docs by the directories their anchors point into, each cell colored by its most severe unacknowledged state. A drifted anchor shows its doc section beside the diff from the version that `ply ack` accepted, which Ply finds in git history by matching the lock's hashes.
  - **Doc view:** The rendered doc, with each anchor marked by its state, and the doc's diagnostics.
- **Pull request report (`ply diff <base> --format markdown`)**: Lists the unacknowledged drift and the acknowledgments since a base, and each `[drift]` setting, root, or `[sources]` path rule in `ply.toml` that checks less than at the base. It names each doc that was in force at the base and isn't on the branch, with the edit that retires it. For each binding doc whose text changed, it shows the edited passages with the changed words marked. It also says in how many of the changed files Ply tracks code or rules. With `--json`, each drifted anchor also carries its doc section and code diff, `rule_edits` holds the passages before and after, and `retired` holds the retired docs.
- **Static export (`ply build --out ply-site`)**: Writes the same four views and a snapshot to `index.html`, `app.js`, `app.css`, and `snapshot.js`. The directory opens from disk or publishes to GitHub Pages or internal docs hosting, and loads nothing from a network. It has no search index. Publishing it publishes the text of every doc and the code excerpts of drifted anchors.
- **In-Editor (`ply lsp`)**: Hover on the declaration of `fn charge(...)` to see the docs that bind it, each with its kind, authority, and drift state. Drift diagnostics appear on the doc's anchor line and on the drifted symbol's declaration.

### 5.3 Pointing Agents at It (MCP + CLI + `AGENTS.md`)

You wire agents into Ply in **two ways**:

1. **MCP Server (`ply mcp`)**: Configure the agent's MCP client to start `ply mcp` in the repository root. The server is read-only and speaks MCP over stdio. It offers four tools, which `ply mcp --manifest` prints, and each answer comes from the function behind the command of the same name ([spec](./specs/v0.3-first-run-and-review-loop.md)):
   - `ply_context(paths, token_budget, change, exclude_doc_hashes, format, root)`: Returns the bundle that `ply context` prints: binding invariants, active contracts, relevant specs, and active ADRs, ranked and inside the token budget.
   - `ply_check(strict, collapsed, min_severity, limit, offset, root)`: Verifies anchors and drift before the agent opens a PR or declares done.
   - `ply_diff(base, fail_on, include_evidence, min_severity, limit, offset, root)`: Compares repository drift, weakened `ply.toml` settings, and lock acknowledgments against a git base ref.

   - `ply_search(query, kinds, authorities, path, change, include_inactive, limit, offset, root)` finds sections by text and returns the same page as `ply search --json`.

   `ply_status(docs, work_item, include_inactive, limit, offset, root)` waits for progress tracking.
2. **CLI Fallback + `AGENTS.md` rule** — Works with *any* agent (even shell-only ones):
   ```markdown
   ## Engineering Knowledge (Ply)
   - Before modifying code, run `ply context --for <files>` to load binding invariants, contracts, and active ADRs.
   - Do not modify `kind: invariant` or `kind: contract` docs without explicit user approval.
   - Before finishing, run `ply check --strict` (or `ply diff main`) and reconcile or flag any drifted anchors.
   ```


### 5.4 Generated Views (`ply render`)

An inventory that people maintain by hand goes stale. A `ply-graph` block holds a query, and `ply render` writes the query's result into the doc directly after the block, between two HTML comments that every Markdown renderer hides. The result is plain Markdown in git, so it stays readable after Ply is removed. `ply render --check` fails when a committed result differs from what `ply render` would write, and `scripts/check.sh` runs it. Text between the comments is left out of a binding doc's intent hash and produces no anchors, so `ply check` compares each region in a binding doc with its query's result and reports `W_STALE_REGION` when they differ. The views are `symbols`, `schema`, `coverage`, and `drift`; for their arguments, see the [generated views spec](./specs/v0.4.x-generated-views.md).

The following table lists the commands that this binary ships. Each `cmd_<name>` function implements `ply <name>`. `ply lsp` has no such function, because the CLI hands it straight to the editor server.

```ply-graph
symbols(path="crates/ply-cli/src", name="cmd_*", kind=fn)
```

<!-- ply:generated begin: edit the query above, then run ply render -->

| Symbol | Kind | File |
| :--- | :--- | :--- |
| `ply_cli::cmd_ack` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_build` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_check` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_context` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_diff` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_graph` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_hover` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_init` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_manifest` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_symbols` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::cmd_ui` | fn | `crates/ply-cli/src/main.rs` |
| `ply_cli::mcp_cmd::cmd_mcp` | fn | `crates/ply-cli/src/mcp_cmd.rs` |
| `ply_cli::render_cmd::cmd_render` | fn | `crates/ply-cli/src/render_cmd.rs` |
| `ply_cli::search_cmd::cmd_search` | fn | `crates/ply-cli/src/search_cmd.rs` |

<!-- ply:generated end -->

---

## 6. Distributed Systems: Cross-Repo Links as "Contract Testing for Docs"

Monorepos are easy; real companies run 15–200 microservices across separate repositories. A hardcoded GitHub URL to another repo’s `README.md` is dead on arrival.

Ply solves this with **Federated Doc Contracts**, borrowing the best ideas from **Cargo lockfiles**, **OCI artifacts**, and **Pact consumer-driven contract testing**.

### 6.1 How It Works (4-Step Protocol)

```
┌───────────────────────────┐            OCI / S3 / Git Registry            ┌───────────────────────────┐
│   Provider Repo           │     ┌───────────────────────────────────┐     │   Consumer Repo           │
│   (billing-service)       │     │  billing-service@2.4.0            │     │   (checkout-service)      │
│                           │────▶│  • ply-manifest.json (signed) │◀────│                           │
│  docs/contracts/          │push │  • exported invariants & specs    │pull │  ply.toml:            │
│    idempotent-writes.md   │     │  • AST/proto/route sig_hashes     │     │    billing = "^2.4"       │
│  proto/billing.proto      │     │  • consumer lockfile registry     │     │  ply.lock (pinned!)   │
└─────────────┬─────────────┘     └─────────────────┬─────────────────┘     └─────────────┬─────────────┘
              │                                     │                                     │
              │  PR in billing-service:             │                                     │
              │  `ply check --can-i-deploy` ────┘                                     │
              │  Queries consumer lockfiles -> reports blast radius                       │
              │  across checkout, subscriptions, ledger-worker!                           │
```

#### Step 1: Provider Exports Contracts (`billing-service`)
Docs marked `export: true` (`kind: contract` or `kind: invariant`) bind to boundary interfaces (`[[proto:...]]`, `[[route:...]]`, `[[event:...]]`, or public SDK symbols).
On merge to `main`, CI runs:
```bash
ply publish
```
This compiles a tiny, content-addressed **`ply-manifest.json`** (~10–50 KB) containing:
- Exported contract/invariant text + metadata + semver version
- Normalized AST/schema fingerprints (`sig_hash`) of every anchored interface (OpenAPI, Protobuf, Kafka schema)
- Active ADRs tagged `export: true`
- Published as an OCI artifact (`oci://ghcr.io/acme/ply-contracts/billing-service:2.4.0`), S3 object, or Git release asset.

#### Step 2: Consumer Subscribes & Pins (`checkout-service`)
`checkout-service` declares its upstream doc dependencies in `ply.toml`, and `ply sync` writes **`ply.lock`**:

```toml
# ply.lock (committed to git — deterministic & offline-friendly)
[[package]]
name = "billing-service"
version = "2.4.0"
manifest_digest = "sha256:9f4a81c2e7..."

[[package.contracts]]
id = "contract/idempotent-writes"
doc_hash = "sha256:3b19d0f4..."
anchors = [
  { target = "route:POST /v1/charges", sig_hash = "sha256:77ae10..." },
  { target = "proto:billing.v1.ChargeRequest", sig_hash = "sha256:c109ab..." }
]
```

Now docs in `checkout-service` link directly across repo boundaries:
```markdown
Payment submission in [[sym:CheckoutFlow::submit]] relies on
[[ext:billing::contract/idempotent-writes]] for safe automatic retries.
```

And crucially: **agents working in `checkout-service` get upstream truth automatically.** When an agent runs `ply context --for src/checkout/flow.rs`, Ply follows the `[[ext:billing::...]]` edge into the cached `ply.lock` snapshot and injects `billing-service`'s exact idempotency contract—without needing access to the `billing-service` repo!

#### Step 3: Consumer-Side Verification (`checkout-service` CI)
When `checkout-service` updates its dependency (`ply update billing`), Ply diffs the old vs. new contract hashes:
- If `billing-service` changed an exported invariant or `proto:billing.v1.ChargeRequest` signature, `ply check` flags every local doc and code anchor in `checkout-service` that depends on it—and hands the exact diff to an agent/engineer to adapt before upgrading.

#### Step 4: Provider-Side Blast Radius (`ply check --can-i-deploy`)
Just like Pact's *Can I Deploy?*, whenever a consumer merges `ply.lock`, its lightweight consumer-edge list (`checkout-service@main -> billing::contract/idempotent-writes@2.4.0`) is registered in the shared manifest index.

When an engineer or agent opens a PR in **`billing-service`** that edits `POST /v1/charges` or weakens the 24-hour idempotency invariant:
```
$ ply check --can-i-deploy
✗ BREAKING CONTRACT IMPACT on billing::contract/idempotent-writes (v2.4.0)
  Anchor mutated: proto:billing.v1.ChargeRequest (field `idempotency_key` changed optionality)

  Affected Downstream Consumers (3 repos):
  1. checkout-service      -> docs/specs/payment-retries.md (pinned @ 2.4.0) [BINDING]
  2. subscriptions-worker  -> docs/invariants/renewal-safety.md (pinned @ 2.4.0) [BINDING]
  3. ledger-reconciler     -> docs/runbooks/replay.md (pinned @ 2.3.1) [ADVISORY]

  Action: Bump major version (3.0.0), author migration ADR, or preserve backward compatibility.
```

#### Outside this repository: a map of the whole organization
A map of every service, its contracts, and its drift needs the state of many repositories in one place, so a separate service provides it. The manifest format and the client commands in the preceding steps are open, and anyone can build such a service on them. For the rule, see [ADR-006](./adrs/006-open-core-scope.md).

---

## 7. Adoption Roadmap (Incremental, Zero Big-Bang)

Ply has no zero-setup first run. v0.3 Steps 0 and 0b measured drift detection on Markdown with no anchors and found too few true findings to ship it (see the [v0.3 spec](./specs/v0.3-first-run-and-review-loop.md)), so the first step is to add anchors. Frontmatter is never required: it is how a team makes a doc binding.

| Phase | Effort | What you get |
| :--- | :--- | :--- |
| **Day 1** | `ply init`, then add `[[sym:...]]` or `[[file:...]]` anchors to the plain Markdown docs that describe code, and run `ply ack` | `ply check` reports drift on those anchors, and the PR report workflow lists the docs that each pull request touched. No frontmatter is needed. |
| **When a rule must not change silently** | Add frontmatter with `kind: invariant` or `kind: contract` to that doc | The doc is binding: an edit to it reports `W_INTENT_CHANGED` until someone acknowledges it, `ply context` ranks it ahead of specs and ADRs (and always includes it for the code it anchors, even over the token budget), and agents see it as not editable. |
| **Agents** | Add the `AGENTS.md` rule that runs `ply context --for <files>`, or connect the agent's MCP client to `ply mcp` | Agents load the docs that govern the files they edit. |
| **v0.4 (in progress)** | Run `ply ui`, publish the output of `ply build`, or start `ply lsp` from an editor | A read-only local graph, spec board, and drift heatmap, the same views as a static site, and hover cards and drift diagnostics in the editor. The editor server passes protocol tests, and its check in Neovim is still to run. See the [v0.4 spec](./specs/v0.4-editor-server-and-local-ui.md). |
| **v0.5 (deferred)** | Enable `[federation]` across services | Cross-repo `[[ext:...]]` links, `ply.lock` pinning, and `--can-i-deploy` checks, after a signing and trust design |
