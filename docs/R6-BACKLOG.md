# R6 — Compat backlog

Status: **in progress**.

Tracking issue: #329.

Canonical R6 starting baseline: `bd463d919190c4c49273b152ee27d852d0ab1e3d`.

R6 converts compatibility claims into reproducible evidence. It must not improve reported results by shrinking denominators, hiding failures, conflating synthetic fixtures with real runs, or treating unmeasured scope as passing.

## Technical Preview release gate

- [ ] Verify readable Latin and Cyrillic document text, fallback, sizing, clipping and scrolling in the native window on physical Windows 10/11 using the protected Rarog revision and the matching Zorya pin. Both previews remain gated by this acceptance. [Zorya #235](https://github.com/StanleyLl0yd/zorya/issues/235).

## Product work in execution order

- Fix the measured selected CSS failures and rerun the same five-file WPT denominator. The first slice covers HTML directionality, selector negation, named colors and suppression of document metadata in paint.
- Qualify normal whitespace and nested inline layout through the pinned directionality reftests. Both match their references in the Linux cloud renderer. Keep the three HTML testharness results explicit until a real DOM/script integration can execute them.
- The shell's `--url` mode sends the `Engine`/`View` and Host scenario through a real HTTP(S) adapter and a bounded PNG decoder. Loopback tests verify decoded pixels, stylesheet effects, credential omission and redirect handling on the wire. The `--follow`, `--click`, `--submit` and `--enter` modes qualify same-origin links and simple GET forms from painted activation or normalized text and Enter through the destination framebuffer. The `--edit` mode exposes the live value, caret and selection highlight. Both editing modes exercise grapheme-safe keyboard and mouse selection, deletion and replacement through normalized input.
- The Windows GPU window shares the Host HTTP path for network documents, live editing, GET submission by button click or Enter, and painted same-origin links. A loopback test checks the exact requests and destination framebuffers after an edit, rejected Enter submission, retry with a clicked submitter and link click on the result page.
- The window also supports Tab and Shift+Tab traversal, visible focus, and Enter activation. A keyboard-only loopback scenario checks focus pixels, scrolling, GET submission and link navigation through the same worker.
- Top-level GET navigation follows bounded same-origin redirects. Loopback verifies the fragment-free requests, the final document URL, relative stylesheet resolution and resulting pixels. The form retry scenario exercises rejection of a cross-origin redirect.
- Top-level `text/html` accepts UTF-8 signalled by a BOM, HTTP charset or an early HTML declaration. Loopback verifies stylesheet and PNG pixels across a BOM document and a linked document with a meta charset, both served without an HTTP charset.
- The SpiderMonkey adapter interrupts expired evaluations and proves recovery in the same realm. The opt-in Windows window path uses its existing worker to fetch one supported same-origin deferred classic script. Loopback checks the root class assignment and resulting framebuffer, preserves the styled frame after an invalid script response, and verifies that the default path skips the script request. Expand the live corpus and WPT selection around observable compatibility failures. Preserve historical evidence and distinguish real Windows hardware from hosted CI.

WebDriver/BiDi and physical Windows work remain R6 exit requirements and can progress independently once their dependencies are ready. See the [roadmap](ROADMAP.md) for release blockers and later work.

## Prioritized remaining product work

- [ ] Integrate the current coherent compatibility batch after exact-head checks and required reviews; verify merged main and keep follow-up PRs focused. Do not split or discard existing validated work merely for PR size.
- [ ] Complete bounded UTF-8 encoding discovery, then prioritize general DOM/script bindings, lifecycle and DOM input events through the existing View/Host entry points. Cover failure, interruption, cancellation and ownership boundaries.
- [ ] Expand standards-correct CSS/layout, hit testing, resources and navigation according to observed scenario blockers. Qualify cross-origin behavior and redirects only with the relevant origin/CSP/Fetch/capability protections; unsupported behavior remains explicit.
- [ ] Expand the pinned WPT selection and real-Web corpus alongside fixes: documents with resources, interactive forms, script-driven DOM updates and asynchronous interactions as supported. Distinguish controlled regressions from external live observations; preserve historical denominators and record every outcome.
- [ ] Demonstrate the declared Technical Preview scenario through a host-neutral runnable example and current Rust embedding API; use Zorya feedback without introducing premature stable ABI or browser-product work. Prepare locked artifacts and usage/limitations documentation; apply all applicable release gates, including the signing/provenance requirements in #349.
- [ ] Record reproducible baseline resource measurements per METRICS.md; use observed bottlenecks to guide optimization. Keep comparisons limited to equivalent supported workloads.
- [ ] Review open dependency updates by security and practical impact; integrate independently verified batches without unrelated API churn.

These priorities supplement, not replace, all A–G qualification requirements. Physical Windows and WebDriver/BiDi work may proceed independently; unavailable hardware is not a pass and does not block unrelated safe development.

## A. WPT measurement and dashboard

- [x] Deterministic `wptreport` ingestion, canonical dashboard output and synthetic regression coverage (#330).
- [x] Pin an upstream WPT revision and executable selected test manifest for the first real Rarog WPT run.
- [x] Produce and version the first non-synthetic Rarog WPT dashboard from actual execution.
- [x] Define update/comparison policy so regressions and newly measured scope remain distinguishable.

## B. Real-Web corpus

- [x] Define a versioned real-Web scenario/corpus manifest with exact inputs and external-dependency policy.
- [x] Add deterministic result capture that separates engine failures from unavailable/changed external services.
- [x] Establish the first measured corpus baseline without converting it into a general-Web compatibility claim.

## C. Signed compatibility profiles

- [x] Define the canonical compatibility profile payload from already-versioned evidence.
- [x] Make profile generation reproducible and content-addressed.
- [x] Implement and verify offline signing/verification tooling after independent profile reproduction (#353).

Production signing and publication are deferred to public-release preparation (#349); they are not an R6 exit prerequisite. Retain the signing tests and trust/provenance requirements. Until provisioned and independently verified, profiles remain explicitly unsigned.

## D. High-priority Web app scenarios

Prioritize observed engine failures and useful end-to-end scenarios over additional evidence infrastructure. Start with the existing selected WPT failures and preserve the historical baseline. Add focused standards-correct fixes, regression tests and fresh comparable measurements. Do not count unsupported testharness cases as passing.

- [ ] Select high-priority scenarios using explicit user-visible outcomes and bounded scope.
- [ ] Record deterministic setup, actions, expected observations and failure classification.
- [ ] Keep site-specific compatibility behavior out of standards-engine code unless a standards defect is independently demonstrated.

## E. WebDriver + BiDi qualification

- [ ] Define the minimum driver/session lifecycle needed to execute compatibility scenarios.
- [ ] Add WebDriver qualification evidence.
- [ ] Add WebDriver BiDi qualification evidence.
- [ ] Keep protocol presence distinct from conformance/coverage claims.

## F. Windows 10/11 real-machine compatibility

- [ ] Define machine/OS/build/hardware evidence metadata.
- [ ] Add Windows 10 real-machine compatibility runs.
- [ ] Add Windows 11 real-machine compatibility runs.
- [ ] Keep CI/VM evidence explicitly separate from real-machine evidence.

## G. R6 exit

- [ ] Add a dedicated deterministic R6 exit gate over selected compatibility evidence contracts.
- [ ] Reconcile README, Architecture, ADRs and roadmap with measured evidence only.
- [ ] Run a final repository-wide correctness/security/evidence-integrity review.
- [ ] Verify exact-head CI/Security/RustSec/CodeQL/Repository Full Audit.
- [ ] Verify the merged `main` matrix before closing #329.

## Stop boundary

R6 is compatibility qualification. Do not begin R7 stable View C ABI/binding work or R8 browser-product work as part of this milestone.
