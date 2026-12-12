# Rarog development strategy

Rarog is an independent, embeddable Web engine. Deliver working Web behavior through its portable engine and public embedding entry points. Windows 10/11 is the primary release-quality target. Keep browser-product behavior and permissions policy in the host and preserve the architecture, trust boundaries, resource budgets and licensing defined by [AGENTS.md](../AGENTS.md), [ARCHITECTURE.md](ARCHITECTURE.md) and [SECURITY.md](../SECURITY.md).

## Strategy

**Product-First, Compatibility-Driven, Embedding-Oriented, Security-by-Design, Evidence-Based, Autonomous, Release-Oriented Development.**

Advance the next usable engine release, not component counts. Treat DOM/JavaScript integration, standards-correct input/events, resource loading and navigation as critical when they block real scenarios. Expand measured WPT and real-Web coverage alongside implementation; use failures to select the next slices. Use the existing Rust embedding API and, where milestone boundaries permit, Zorya integration feedback to expose real engine gaps without importing browser policy into the engine.

## Engineering priorities

Choose work in this order. Correctness, security and data integrity come first, followed by working Web functionality, measured compatibility, reliability, resource efficiency, embeddability, maintainability, and development infrastructure. Use the [roadmap](ROADMAP.md) to judge the next release and the active milestone backlog to track its work.

- Use standards and observed failures to select vertical slices. Name the user-visible outcome, the normal engine or embedder entry point, and the executable acceptance check before introducing new machinery.
- Reuse existing crates, evidence and gates. Add abstractions or verification tools when the delivered behavior establishes a need for them. Schedule independent slices together when their security and integration dependencies permit it.
- Expand the executed WPT and real-Web scenarios. Keep exact revisions, platforms, denominators, failures and unsupported outcomes. Preserve original evidence when running a new measurement. Use controlled fixtures for regressions and keep those results separate from live compatibility measurements.
- Require targeted review and relevant tests for each implementation batch. Retain all mandatory repository audit, security, platform and release gates. Verify the integrated revision after merging through protected `main`.
- Use the smallest embedding surface needed by a real scenario. Use existing Rust APIs to qualify the engine before stabilizing bindings or investing in browser-specific integration.

## Delivery and resource efficiency

- Deliver Technical Preview as the next product boundary within R6; its acceptance is distinct from and cannot replace any R6 exit requirement. No public release may bypass applicable security, signing, review or platform gates. R7 stable ABI and R8 browser-product work retain their milestone boundaries.
- Keep PRs small enough to integrate promptly after required checks and reviews. Finish the active coherent batch before accumulating unrelated slices; run post-merge gates and update the checkpoint. Reuse unchanged evidence and existing tooling where allowed.
- Measure actual Windows resource and responsiveness costs regularly using METRICS.md. Compare equivalent workloads and disclose unsupported workloads rather than asserting efficiency from architecture alone.
- Maintain dependencies in focused, risk-based batches: prioritize security fixes, verify API migrations and lockfiles, and avoid unrelated churn. Continue independent implementation when a dependency, hardware or release-credential blocker is unavoidable.
- After the approved product scope is achieved, prioritize maintenance, compatibility regressions and security updates rather than inventing additional milestones.

## Cross-environment workflow

At session start, identify the execution OS and toolchain, verify repository identity, local branch, HEAD and working tree, and fetch GitHub. Read [the checkpoint](agent/CHECKPOINT.md) and corroborate it with protected `main`, the active PR's head and base, open issues and the latest workflow runs. Resume the active branch when applicable. Linux cloud and local macOS files, worktrees, credentials and caches are independent.

Run locked checks in the available environment. Use hosted Windows Actions for Windows build and integration checks. Record Linux, macOS, hosted Windows and physical Windows results with their actual environments.

At meaningful boundaries and before handoff, review the complete diff, run relevant checks and publish coherent commits to the active branch or PR. Refresh the checkpoint with the base revision, implementation commit and PR, completed and remaining work, actual verification, outstanding CI run IDs for their exact revision, and the next executable task. Verify the remote revision after publishing. When publication is unavailable, preserve a transferable patch where supported and identify it as unpublished. Preserve local changes and shared history during synchronization.
