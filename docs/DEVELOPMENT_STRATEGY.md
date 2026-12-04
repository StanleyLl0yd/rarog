# Rarog development strategy

Rarog is an independent, embeddable Web engine. Deliver working Web behavior through its portable engine and public embedding entry points. Windows 10/11 is the primary release-quality target. Keep browser-product behavior and permissions policy in the host and preserve the architecture, trust boundaries, resource budgets and licensing defined by [AGENTS.md](../AGENTS.md), [ARCHITECTURE.md](ARCHITECTURE.md) and [SECURITY.md](../SECURITY.md).

## Engineering priorities

Choose work in this order. Correctness, security and data integrity come first, followed by working Web functionality, measured compatibility, reliability, resource efficiency, embeddability, maintainability, and development infrastructure. Use the [roadmap](ROADMAP.md) to judge the next release and the active milestone backlog to track its work.

- Use standards and observed failures to select vertical slices. Name the user-visible outcome, the normal engine or embedder entry point, and the executable acceptance check before introducing new machinery.
- Reuse existing crates, evidence and gates. Add abstractions or verification tools when the delivered behavior establishes a need for them. Schedule independent slices together when their security and integration dependencies permit it.
- Expand the executed WPT and real-Web scenarios. Keep exact revisions, platforms, denominators, failures and unsupported outcomes. Preserve original evidence when running a new measurement. Use controlled fixtures for regressions and keep those results separate from live compatibility measurements.
- Require targeted review and relevant tests for each implementation batch. Retain all mandatory repository audit, security, platform and release gates. Verify the integrated revision after merging through protected `main`.
- Use the smallest embedding surface needed by a real scenario. Use existing Rust APIs to qualify the engine before stabilizing bindings or investing in browser-specific integration.

## Cross-environment workflow

At session start, identify the execution OS and toolchain, verify repository identity, local branch, HEAD and working tree, and fetch GitHub. Read [the checkpoint](agent/CHECKPOINT.md) and corroborate it with protected `main`, the active PR's head and base, open issues and the latest workflow runs. Resume the active branch when applicable. Linux cloud and local macOS files, worktrees, credentials and caches are independent.

Run locked checks in the available environment. Use hosted Windows Actions for Windows build and integration checks. Record Linux, macOS, hosted Windows and physical Windows results with their actual environments.

At meaningful boundaries and before handoff, review the complete diff, run relevant checks and publish coherent commits to the active branch or PR. Refresh the checkpoint with the base revision, implementation commit and PR, completed and remaining work, actual verification, outstanding CI run IDs for their exact revision, and the next executable task. Verify the remote revision after publishing. When publication is unavailable, preserve a transferable patch where supported and identify it as unpublished. Preserve local changes and shared history during synchronization.
