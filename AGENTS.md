# Repository Agent Rules

These rules apply to all automated coding agents and repository-wide maintenance work in Rarog.

## Project identity and priorities

Rarog is an independent, Rust-first Web engine. Follow
[`docs/DEVELOPMENT_STRATEGY.md`](docs/DEVELOPMENT_STRATEGY.md) for product priorities,
release work and cross-environment handoff.

Rarog is Windows-first, not Windows-only. Windows 10/11 is the primary implementation target, but platform priority must not leak Windows-specific semantics into the portable engine core.

Zorya Browser is the reference host, not the only supported architectural host. Keep embedding a first-class boundary.

Apply the product-first, compatibility-driven, embedding-oriented, security-by-design, evidence-based, autonomous and release-oriented strategy. Prefer standards-correct, observable end-to-end Web behavior through normal Engine/View entry points over isolated API presence, speculative abstractions or additional evidence machinery. Use Zorya as an embedding feedback source without moving Web semantics into the host or starting later browser milestones prematurely.

Do not encode temporary milestone status into durable architecture rules. For current scope and milestone state, use `docs/ROADMAP.md` and the applicable exit, backlog, and ADR documents.

Do not claim standards completeness, production security, browser readiness, or performance leadership beyond what the repository's current evidence supports.

## Read before changing architecture

Before changing an engine subsystem, inspect the relevant parts of:

- `docs/ARCHITECTURE.md`;
- `docs/ROADMAP.md`;
- applicable ADRs under `docs/adr/`;
- applicable milestone exit or backlog documents;
- `CONTRIBUTING.md`.

Architecture documentation is part of the contract. When a durable architectural decision changes, update the relevant documentation or ADR in the same work.

## Authoritative architecture

Preserve the semantic flow:

```text
Web input
  -> DOM and mutation records
  -> style / invalidation
  -> layout
  -> fragments
  -> display list / paint
  -> raster / compositor
  -> platform backend
```

Keep dependencies and ownership explicit. Do not introduce reverse ownership, hidden cross-layer mutation, or parallel sources of Web semantics.

DOM and other explicit Web input/state are source state. Layout nodes, fragments, display lists, damage state, framebuffers, caches, and other rendering products are derived state.

Derived state must never become an independent source of DOM, style, layout, or compatibility semantics.

`NodeId`, `LayoutNodeId`, and `FragmentId` are different identity domains. Numeric equality across those domains has no semantic meaning.

Layout must not paint directly. Paint must consume derived layout/fragment output rather than reconstructing Web semantics.

DOM mutation code owns DOM tree invariants. Callers must not repair or bypass DOM ownership rules manually after a mutation.

Mutation -> invalidation -> layout -> paint dependencies must remain explicit rather than being replaced by hidden side effects between crates.

## Platform and trust boundaries

Keep Windows-specific APIs behind the platform abstraction boundary.

Win32, WinRT, Direct3D, Windows accessibility, Windows input, Windows sandboxing, and other OS-specific APIs must not leak into DOM, HTML, CSS, layout, platform-neutral paint semantics, or other portable engine crates.

Use `rarog-platform` for platform-neutral capability contracts and `rarog-platform-windows` for Windows-specific implementations unless an explicitly reviewed architectural change establishes a better boundary.

Host code and Web content are separate trust domains. Web-controlled state must not directly own OS capabilities.

Do not weaken site isolation, origin isolation, capability boundaries, or future process boundaries as a normal performance optimization.

Crate boundaries that model future security or process boundaries must remain meaningful even while the bootstrap implementation runs in fewer processes.

## Rust and memory safety

Preserve the workspace MSRV unless a concrete toolchain or dependency requirement justifies changing it.

Preserve the workspace-level `unsafe_code = "forbid"` policy. Do not weaken it as part of ordinary implementation, dependency integration, optimization, or refactoring work.

If a future platform integration genuinely requires `unsafe`, isolate it behind the narrowest reviewed platform boundary and change the workspace safety policy only through an explicit architectural decision.

Prefer ownership and lifetime models that make invalid states difficult to represent rather than relying on defensive runtime repair.

Do not hide correctness failures with broad error suppression or unchecked conversions.

## Untrusted input and bounded resources

Treat Web-controlled HTML, CSS, URLs, dimensions, text, future script-visible data, and other external input as untrusted.

Malformed or hostile input must not cause uncontrolled panics, unbounded allocation, unbounded recursion, unbounded journals, or unbounded cache growth at public engine boundaries.

Keep source buffers, decoded input, mutation history, caches, parser state, layout work, display lists, damage tracking, raster buffers, framebuffers, and similar structures bounded by explicit ownership, lifetime, or resource budgets.

Do not introduce process-global immortal caches, registries, or intern tables unless their isolation, lifetime, invalidation, and memory bounds are explicitly justified.

Prefer fallible public boundaries when input or allocation failure is possible.

## Compatibility and semantic fallbacks

Compatibility is a correctness requirement, not permission to guess.

Do not silently fabricate plausible Web semantics for an unsupported or ambiguous standards feature merely to make a site appear to work.

Site-specific compatibility behavior belongs in a separate, auditable compatibility boundary rather than in standards implementation code.

A conservative internal fallback is appropriate when it preserves known-correct semantics, such as rebuilding derived render state instead of reusing state whose validity cannot be proven.

A conservative fallback must not silently convert unsupported external semantics into a knowingly incorrect result.

When a compatibility, parser, invalidation, layout, paint, or rendering bug is fixed, add the smallest practical deterministic regression case that proves the corrected behavior.

## Incremental rendering and invalidation

Incremental rendering is an optimization, never the correctness authority.

Reuse derived state only when the engine can demonstrate that the retained state remains valid for the relevant mutation and dependency scope.

When reuse cannot be proven safe, use the deterministic conservative rebuild path.

Changes to invalidation or incremental rendering must test both:

- the intended reuse path;
- the conservative fallback path.

Do not weaken the full-rebuild fallback merely to increase reuse rates.

Do not update deterministic snapshots, signatures, or golden hashes merely to silence a failing test. First identify and explain the semantic pipeline change that caused the difference.

## Determinism and performance

Equivalent input on the same supported architecture and toolchain should produce equivalent committed deterministic snapshots, display identities, and framebuffer signatures unless an intentional semantic change requires updating them.

Timing and benchmark data are diagnostics. They must not feed deterministic render identity.

Performance work must be measurement-driven and should target demonstrated cost rather than intuition alone.

Do not trade correctness, security boundaries, portability, or architectural clarity for an unmeasured optimization.

Do not use fragile cross-machine wall-clock thresholds as correctness or compatibility gates.

Keep performance-sensitive work bounded and ensure optimization-specific caches have correct semantic keys and lifetimes.

## Dependencies and generated code

Add a dependency only for a concrete current need.

Prefer narrow adapters around replaceable engines and platform services. Networking, graphics, JavaScript-engine, OS, and other third-party APIs must not leak across unrelated crates.

Do not replace a mature dependency with custom code solely to reduce dependency count. Do not add overlapping libraries when the existing stack already provides the required capability adequately.

Keep dependency versions, lockfiles, and CI configuration reproducible and synchronized when dependency metadata changes.

Keep third-party GitHub Actions pinned to immutable full commit SHAs.

Do not weaken existing CI, portability, MSRV, fuzz-build, or correctness gates to make a change pass.

Do not edit generated artifacts as though they were authoritative source when a schema, generator, or other upstream source of truth exists. Change the source of truth and regenerate instead.

## Repository security and supply chain

Treat repository configuration and CI/CD as part of Rarog's security boundary.

Before a major milestone transition or release, perform a repository-wide security review covering source, dependencies, workflows, generated/downloaded tooling, credentials, artifacts and repository protection settings.

Never hardcode or commit credentials, tokens, private keys, signing material, environment secrets or production authentication data.

All external GitHub Actions must use immutable full commit SHAs. Workflow container images used for security, build or publishing jobs must use immutable digests. Do not introduce mutable action refs such as tags, branches or `latest`.

Keep workflow-level permissions empty by default and grant only the permissions each job requires. Do not expose repository secrets or write-capable tokens to untrusted pull-request code. Avoid `pull_request_target`; introducing it requires an explicit security review.

Keep `Cargo.lock` committed and use locked dependency resolution in CI and future release builds. New or updated dependencies must pass the applicable vulnerability and dependency-review gates.

Do not weaken, bypass or remove required build/security checks to merge a change. Security scanner configuration changes require the same pull-request verification as production code.

When a release pipeline is introduced, bind every published artifact to an immutable release tag and exact commit, isolate signing credentials outside the repository, use least-privilege publish permissions, and add provenance/attestation where technically supported.

After repository-wide refactoring or security hardening, re-audit `.github/**`, dependency state and trust boundaries before declaring the work complete.

## Verification

Run the checks appropriate to the change before considering it complete.

The baseline repository verification is:

```text
cargo fmt --all -- --check
python3 scripts/repository_audit.py
python3 -m unittest discover -s scripts/tests -p 'test_*.py'
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p rarog-engine --test r0_exit
cargo test -p rarog-engine --test p1_exit
cargo test -p rarog-engine --test r01_correctness
cargo test -p rarog-engine --test r1_exit
cargo test -p rarog-engine --test r2_exit
cargo test -p rarog-engine --test r3_exit
cargo test -p rarog-engine --test r4_exit
cargo test -p rarog-engine --test r5_exit
cargo run -p rarog-shell -- examples/hello.html rarog.ppm
```

Changes affecting portability or platform boundaries must preserve both Windows-primary and Linux-portability CI behavior.

Changes affecting toolchain compatibility must preserve the declared MSRV check.

Changes affecting parsers, mutation logic, externally controlled input, or other fuzz-relevant boundaries must keep fuzz targets building and should run the relevant bounded fuzzing when the environment supports it.

Never claim a check passed unless it actually ran successfully. State unavailable tooling, platforms, credentials, hardware, or other verification limitations explicitly.

## Change discipline

Use short-lived topic branches and pull requests. Do not use `main` as a working branch.

Read [the current checkpoint](docs/agent/CHECKPOINT.md) after fetching. Verify its
references against Git and GitHub, resume the active branch or PR where appropriate,
and publish a refreshed checkpoint with independently verifiable progress.

Keep commits and pull requests focused on one coherent purpose. Separate behavior-preserving refactoring from unrelated feature development.

Do not force-push shared history, discard unrelated user changes, or weaken branch protection without explicit authorization.

Integrate coherent, qualified vertical slices promptly instead of accumulating unrelated work in a long-lived PR. Do not reopen unchanged verification unless a required gate, changed dependency, integration or new evidence warrants it. A pull request should merge only after the required checks and applicable review/approval requirements pass. Remove obsolete topic branches after merge or intentional abandonment when practical.

Never commit credentials, tokens, private keys, signing material, generated secrets, local environment data, or sensitive test data.

## Visual identity

Rarog's canonical visual direction is defined in `docs/BRAND.md` and the repository assets under `assets/branding/`.

Use the Rarog bird/orbit mark without redrawing, recoloring, stretching, rotating or adding competing effects. New project-facing visuals should use the documented Ember Navy, flame red/orange/gold and indigo/purple palette rather than introducing arbitrary accent colors.

Repository presentation, documentation artwork and future application chrome should feel like the same product, while readability, accessibility, platform conventions and technical clarity take precedence over decorative styling.

## Comments and documentation

Keep source-code comments minimal, necessary, current, and English-only.

Do not add comments that merely narrate obvious code. Prefer self-explanatory names and structure.

Keep comments that explain non-obvious invariants, ownership, safety constraints, compatibility behavior, resource bounds, or architectural reasons.

Remove stale, misleading, redundant, and commented-out historical code when the surrounding change proves it is obsolete.

When behavior, architecture, supported commands, toolchain requirements, or durable subsystem contracts change, review and update the relevant repository documentation in the same work.

## Repository-wide audit and deep refactoring

For a full repository audit, cleanup, optimization, simplification, or deep-refactoring task, read and follow `docs/agent/AUDIT_REFACTOR.md` in full before editing.

The Rarog-specific invariants in this file remain mandatory throughout that process and take precedence over generic simplification goals.

### CI/CD Continuity Policy

- Pending, queued, or running GitHub Actions workflows are temporary execution states, not terminal development blockers.
- Never terminate an otherwise productive development session solely because CI is running.
- Continue independent high-value implementation, testing, review, or remediation while awaiting CI results.
- Enable protected auto-merge for eligible, reviewed, and authorized pull requests.
- Use event-driven workflows for deterministic downstream integration and release steps where appropriate.
- When no independent work remains, use bounded, resource-efficient waiting where supported by the execution environment.
- Resume from existing workflow results without restarting completed work.
- Do not repeatedly poll unchanged workflow states or unnecessarily restart workflows.
- Preserve all required checks, independent approvals, repository protections, security boundaries, full repository-wide audits, and release acceptance criteria.
- If execution limits prevent further waiting, persist exact workflow IDs, commit SHAs, PR numbers, pending checks, and the next executable action in the canonical checkpoint.
- Distinguish temporary CI dependencies from genuine external blockers requiring owner intervention.
