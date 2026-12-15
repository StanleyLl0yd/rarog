# Dependency strategy

Rarog does not equate independence with rewriting mature infrastructure.

## Engine-owned

These are intended to define Rarog and should remain under Rarog architectural control:

- DOM integration model and Web platform bindings
- style/cascade architecture
- layout and fragmentation
- invalidation/task graph
- display list and retained rendering model
- compositor scheduling
- resource budgets/lifecycle
- process model, IPC protocol and capability broker
- embedder API
- compatibility subsystem

## Candidates for mature external components

Components should be selected by technical evaluation and isolated behind adapters:

- JavaScript/Wasm: SpiderMonkey through the isolated `rarog-script-spidermonkey` adapter
- GPU abstraction: `wgpu` behind compositor/platform adapters
- Unicode normalization/segmentation: Unicode-focused Rust crates
- text shaping: HarfRust behind the Rarog-owned shaping contract
- HTML parsing: `html5ever` behind the Rarog-owned HTML adapter
- WebIDL parsing: `weedle2` behind the normalized WebIDL frontend
- URL parsing and public-suffix data: `url` + `psl` behind Rarog-owned URL/origin/site types
- image/audio/video codecs: mature audited libraries/system frameworks when those subsystems are introduced
- TLS: mature platform/Rust TLS implementation; never custom cryptography

## Selected adapters

### `cssparser` 0.38

R1 uses the published `cssparser` 0.38 release as the CSS Syntax tokenizer/parser backend with default features disabled.

The dependency is limited to the private `rarog-css` syntax adapter. Rarog continues to own selector representation and matching, specificity, cascade, invalidation dependencies, typed property/value conversion and computed style. No `cssparser` type is part of a public Rarog API.

The dependency is MPL-2.0 licensed and satisfies the workspace Rust 1.87 build gate. The adapter is covered by malformed-input regression tests and a dedicated CSS stylesheet fuzz target. Upgrading the backend must preserve these boundaries and pass the same compatibility and deterministic-render gates.

### `html5ever` 0.40.1

R1 uses `html5ever` for standards-oriented HTML tokenization and tree construction behind `rarog-html`. The tree sink, tendril and parser types remain private to the adapter; output is converted into the Rarog-owned DOM and diagnostics types. The HTML parser has a dedicated fuzz target.

### `weedle2` 5.0.0

R2 pins package `weedle2` 5.0.0 (imported as `weedle`) behind `rarog-webidl::StandardsWebIdlFrontend`. The dependency parses syntax; Rarog owns normalization, validation, binding metadata and the public WebIDL IR. The frontend has a dedicated fuzz target.

### `url` 2.5.9 and `psl` 2.1.278

`rarog-url` pins the patched `url` 2.5.9 and `psl` 2.1.278. Callers consume Rarog-owned URL, origin and site identity types. URL parsing and resolution have a dedicated fuzz target. The workspace and fuzz locks use the same Rust 1.87-compatible IDNA adapter and ICU releases. Document fragment lookup uses `url`'s existing `percent-encoding` 2.3.2 dependency for UTF-8 decoding.

### `ureq` 3.6.0 and `png` 0.18.1

The CLI network renderer confines `ureq` with Rustls and platform certificate verification to its Host transport adapter. The Rustls feature in 3.6 uses AWS-LC by default. Building the native provider from source may require CMake and a C compiler. It uses `png` for bounded static PNG decoding. The engine receives existing Fetch and image resource types.

### `harfrust` 0.16.2

R1 uses `harfrust` in `rarog-text-opentype` behind the Rarog-owned shaping interfaces. Font fallback, source ranges, bidi state, shaping requests and fragment identity remain engine-owned; the adapter consumes registered OpenType bytes and returns Rarog-owned shaped glyph data.

### `skrifa` 0.50.0 and `zeno` 0.3.3

`rarog-paint` uses `skrifa` to read bundled OpenType character maps, metrics and outlines and `zeno` to generate grayscale coverage masks for document text and edited form values. Single-line controls use the regular Sans fallback when the monospace face lacks a glyph. Painting, selection and hit testing share the selected glyph’s advance. The adapters keep font and rasterizer types private. The bundled regular and bold DejaVu Sans Mono and DejaVu Sans faces come from Debian packages `fonts-dejavu-mono` and `fonts-dejavu-core` at `2.37-8`. See the [DejaVu font license](../crates/rarog-paint/assets/LICENSE-DejaVu.txt).

### `mozjs` 0.29.1

The isolated `rarog-script-spidermonkey` crate pins optional `mozjs` 0.29.1 (`mozjs_sys` 153.9.0-0). Use current stable Rust for this feature. Its locked encoding and ICU glue dependencies require at least Rust 1.88. The default workspace still supports Rust 1.87. Ordinary engine crates depend only on `rarog-script`. SpiderMonkey builds are exercised through dedicated Linux and Windows feature lanes; the adapter is the intentional narrow exception to the workspace-wide no-`unsafe` policy.

### Windows platform adapters

The Windows platform crate currently uses `font-kit` 0.14.3 for system-font selection, `clipboard-win` 5.5.0 for clipboard integration and pinned `interprocess` 2.4.11 for bounded local Host↔Site IPC transport. These remain target-specific implementation details behind Rarog-owned platform, IPC and Host contracts. Windows GPU selection and presentation enable the DX12 backend of the same pinned `wgpu` 31.0.1 release used by the compositor adapter.

The isolated `rarog-platform-windows-native` crate pins `windows-sys` 0.61.2 for Win32 process, mitigation-policy, Job Object and low-level window/subclass operations, plus `windows` 0.62.2 and `windows-core` 0.62.2 for the HWND-bound UI Automation COM provider bridge. This keeps DX12 heap types identical between gpu-allocator and wgpu-hal. Raw HANDLE/PID/Job Object/HWND/COM/UIA types remain confined to this reviewed native boundary; its safe public API exposes only Rarog-owned values, and ordinary workspace crates continue to inherit `unsafe_code = "forbid"`.

The Windows shell pins `winit` 0.30.13 for the application window/event-loop boundary and `pollster` 0.4.0 only to synchronously enter the asynchronous GPU setup path. These shell/toolkit helpers do not enter DOM, CSS, layout, paint, Fetch, Host/IPC or other engine-core public contracts.

### `wgpu` 31.0.1

Rarog pins `wgpu` 31.0.1 in the private `rarog-compositor-wgpu` adapter. The matching naga and wgpu crates require Rust 1.87. The Windows shell uses pollster 1.0.3. Presentation uses the queue that submitted the frame. Timeout and occlusion defer presentation, outdated surfaces reconfigure, lost surfaces are recreated and validation errors are fatal.

The adapter depends only on Rarog-owned compositor, paint and geometry contracts. It receives an already-created `wgpu::Device` and `wgpu::Queue`, applies full or partial frame plans to the retained deterministic software staging framebuffer, and uploads tightly packed RGBA8 pixels into an adapter-owned GPU texture. Window handles, surface creation, adapter/device selection and presentation are intentionally outside this crate and remain platform integration responsibilities.

Default `wgpu` backend features are disabled here because this crate does not choose a graphics API or create a device. Platform crates may enable the backend features they require. No `wgpu` type is exposed by DOM, CSS, layout, paint, engine or the backend-neutral compositor contract.

## Selection rules

A third-party dependency must have:

1. a narrow reason for inclusion;
2. an adapter boundary where practical;
3. license compatibility;
4. security/maintenance review;
5. benchmark impact understood for core-path dependencies.

Do not expose a backend's types in public Rarog APIs unless that backend is deliberately part of the stable contract.
