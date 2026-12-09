# R6 — Compat exit gate

Status: **in progress — bounded non-synthetic WPT and real-Web baselines measured**.

Tracking issue: #329.

Starting canonical baseline: `bd463d919190c4c49273b152ee27d852d0ab1e3d`.

## Purpose

R6 succeeds only when compatibility statements are backed by reproducible, versioned evidence. A feature being implemented is not itself compatibility evidence, and a synthetic/tooling fixture is never a substitute for an executed standards or real-Web test.

## Evidence invariants

Every publishable R6 evidence set must identify:

- the exact Rarog commit;
- the exact upstream WPT/corpus/profile revision or content digest;
- the measured platform/environment;
- the exact selected/measured scope;
- observed failures/timeouts/crashes as well as successes;
- whether expectation metadata was present;
- enough canonical machine-readable data to regenerate the human-readable summary.

Evidence tooling must fail closed on malformed/ambiguous records. Missing expectation metadata remains **unknown**, not implicitly expected or passing.

No dashboard may infer a result for a test that is absent from its input reports. Directory names, focus manifests and selected scopes are not denominators unless every member of that denominator is explicitly enumerated and measured.

## Required milestone evidence

Before R6 can close:

1. **WPT**
   - deterministic report ingestion/dashboard contract;
   - pinned upstream revision and exact executable selection;
   - at least one real, non-synthetic Rarog WPT evidence set;
   - explicit regression/update policy. **Implemented by #336 / ADR-0142: evidence bundles are revalidated before comparison; upstream, denominator, platform, source and expectation drift remain explicit; regression/improvement labels are restricted to directly comparable observations.**
2. **Real-Web**
   - versioned corpus/scenario contract. **R6.5 / #339 defines the initial strict contract: live-external and captured-versioned inputs have explicit mutability/network rules; external unavailable/content drift remain distinct from engine failure.**
   - reproducible result capture with external-dependency classification. **R6.6 / #341 adds deterministic per-scenario normalization: exact dependency/observation coverage is required and external DNS/TLS/HTTP/redirect/content/limit evidence remains distinct from engine failure.**
   - measured baseline. **R6.7 / #342 records the first live corpus baseline for exact Rarog commit `2301370b6ccce06a8839a94a75dfeee12e3a3499`: the one-scenario denominator produced `completed-observation / completed`; raw execution and deterministic summary are versioned under `real-web/evidence/`. This is one bounded observation, not a general-Web compatibility claim.**
3. **Compatibility profiles**
   - canonical reproducible profile payload. **R6.8 / #345 defines schema version 1 / profile revision 1 in `compatibility/profile.json`. It contains separate WPT and real-Web historical entries, each retaining its own measured Rarog commit, source identity, raw/normalized evidence digest, platform and exact scope. The generator reconstructs both committed evidence sets before inclusion and emits no aggregate score. See ADR-0146.**
   - independent reproduction check. **R6.9 / #348 adds separate profile/source verification, canonical byte SHA-256 and fail-closed tamper testing. See ADR-0147.**
   - offline signing/verification implementation. **Implemented and verified by #353 (ADR-0148); the profile remains unsigned.** Production key provisioning and publication are deferred to public-release preparation (#349), not an R6 exit prerequisite. The release signature trust/provenance gate remains mandatory before claiming a signed profile.
4. **High-priority scenarios**
   - explicit action/outcome scenarios with measured results.
5. **WebDriver/BiDi**
   - protocol/session evidence at the selected R6 scope.
6. **Windows**
   - explicitly identified Windows 10 and Windows 11 real-machine runs, kept distinct from hosted CI/VM evidence.
7. **Repository gates**
   - R0–R5 gates remain green;
   - R6 exit gate green on required platforms;
   - exact-head and merged-main CI/Security/RustSec/CodeQL/Repository Full Audit green.

## Current WPT slices

Issue #330 added deterministic WPT `wptreport` normalization/dashboard tooling. Its synthetic fixture exists only to verify tooling behavior and does **not** satisfy the required real WPT evidence item above.

Issue #332 pins an exact upstream WPT revision and a small file-level candidate selection with Git blob identities plus a local-checkout verifier. This establishes the reviewable denominator used by the first real run.

Issue #334 adds the bounded connectionless upstream-wptrunner adapter and the first complete non-synthetic selected run. Historical evidence is versioned under `wpt/evidence/` for Rarog `dcd349dd37b0340ec67a2fb8d36b13980e2fd918` against WPT `a83afd4402cffdc876508fe9a47f916d4136099f`. The exact five-test denominator was measured: two CSS reftests observed FAIL and three HTML testharness cases observed explicit unsupported ERROR. This satisfies the requirement for an initial real WPT evidence set; it does **not** claim selected-test success, broad WPT conformance or general-Web compatibility. See ADR-0141.

## WPT comparison policy

Issue #336 adds deterministic WPT evidence comparison. It classifies comparisons by upstream/denominator stability, validates each input bundle independently, and separates scope/source/expectation changes from observed result transitions.

The first R6.3 evidence set remains the immutable baseline. Future evidence may update upstream WPT or the selected denominator, but those structural changes are reported explicitly and are not converted into an aggregate compatibility score or hidden percentage movement.

See ADR-0142.

## Current real-Web slices

Issue #339 / R6.5 defines the versioned corpus, live-vs-captured input policy, explicit dependency origins and privacy/resource bounds.

Issue #341 / R6.6 defines deterministic per-scenario result classification and prevents external DNS/TLS/HTTP/redirect/content/resource failures from being relabeled as engine failures.

Issue #342 / R6.7 executes the exact current corpus with a qualification-only network runner and the existing Rarog render pipeline. The first historical raw execution is content-addressed as `sha256:daa3bf52900393e3755b903f0ba2fef9a310b3c3294c84869908ee27a1acf2b8`; its normalized corpus identity is `sha256:835751b5e67c10ac4f77c838d4e4496724597814c9917f58b1358a7d076df203`. The single `rfc9110-html` scenario observed HTTP 200, the Rarog DOM title `RFC 9110: HTTP Semantics`, the declared final URL, render completion and a deterministic screenshot digest. See ADR-0145.

A later live run may observe different external addresses/content and must create new evidence rather than mutating this historical baseline.

## Current compatibility-profile slice

Issue #345 / R6.8 defines the first canonical compatibility-profile payload from the already-versioned WPT and real-Web baselines. `scripts/compat_profile.py` independently rebuilds the underlying evidence before producing the profile, so manually copied or stale digests cannot silently enter it. The profile explicitly preserves the WPT FAIL/ERROR counts and the real-Web scenario/dependency states, while keeping `dcd349dd…` and `2301370b…` as distinct measured engine commits. The repository commit that contains the profile is not substituted for either historical measurement identity.

R6.9 independently verifies the canonical payload. R6.10 foundation (#353) implements offline Ed25519 signing and verification. Production signing is deferred to public-release preparation; neither a production key nor an authentic published signature currently exists. Continue compatibility improvements without waiting for key provisioning.

## Technical Preview relationship

Technical Preview is an intermediate product objective within R6, governed by the release acceptance table in ROADMAP.md. Qualify observable behavior via normal Engine/View entry points with a runnable embedding example, locked builds, explicit capability limits and reproducible evidence for its declared scope. Expand WPT and live-Web measurements alongside practical fixes, and record resource baselines according to METRICS.md. Integrate verified batches promptly through protected main. No preview acceptance, artifact publication, or successful subset of tests substitutes for any mandatory R6 exit item or applicable release security, review, signing and provenance gate. Production signing remains release preparation (#349), not an R6 exit prerequisite. Physical Windows results and WebDriver/BiDi qualification remain required for R6 closure.

## Non-goals

R6 does not claim browser readiness, complete WPT conformance, general-Web compatibility, release-quality security/sandboxing, R7 embedding ABI stability or R8 reference-browser readiness.
