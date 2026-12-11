# ADR-0112: Host-driven engine document navigation transactions

Status: accepted

## Context

Rarog already owns canonical URL/origin primitives and the Fetch request/response model, while R4 routes privileged Network operations through Host-owned process and capability authority. The original R0 `View::navigate` API is only a policy/event forwarding seam, so an embedder that wants to complete a document navigation would otherwise have to perform HTTP and then inject decoded text with `View::load_html`.

That workaround would move Web navigation semantics into the embedder, duplicate navigation identities, and create a path around Rarog-owned Fetch and Host capability boundaries. It would also make supersession and stale network completion depend on browser-product state rather than the engine transaction that owns the document commit.

The HTML parser constructs documents from Unicode text. The engine owns response encoding selection and validation, with the parser providing a bounded probe for an in-document declaration.

## Decision

`rarog-engine` owns a monotonically allocated navigation identity for each live `View`. A navigation identity is scoped to that View and is never reused during the View lifetime.

`View::begin_navigation` applies `HostPolicy`, parses and canonicalizes an HTTP(S) target through `rarog-url`, derives the request origin from Rarog-owned document environment state, and constructs the high-level document `FetchRequest` inside the engine. The initial local environment receives one stable opaque origin when network navigation first requires an origin. A later committed network document replaces that environment origin with the final canonical URL origin. The opaque display `BaseUrl` accepted by local `load_html` is not promoted into a Web security identity.

The engine configures document navigation as `RequestMode::Navigate`, `CredentialsMode::Include`, `RedirectMode::Manual` and document destination. It exposes only the resulting bounded `NetworkRequest` transport projection together with the Rarog navigation identity. It does not receive or expose `NetworkCapability`, backend `NetworkTicket`, R4 `NetworkOperationId`, `SiteProcessId` or `CapabilityId`.

The embedder/Host maps that navigation identity to its authorized Host-owned network operation. When a newer valid navigation begins, the engine returns the superseded navigation identity and rejects any later completion for it. Explicit cancellation removes the pending transaction and likewise makes later completion stale. A View owner can cancel its pending transaction before destroying the View and then cancel the mapped Host operation.

A matching `FetchResponse` is consumed only by the transaction's current exchange. The response URL must exactly match the fragment-free URL projected in the current `NetworkRequest`. `complete_navigation_exchange` can produce a follow-up transport request for 301, 302, 303, 307 or 308 on a top-level GET. It resolves a single `Location` against the current document target, inherits an omitted fragment, checks exact origin and Host policy, and rejects URL credentials, repeated transport URLs and chains longer than 20 redirects. Each exchange has its own identity within the navigation so a stale response or transport error cannot consume a later hop. `complete_navigation` retains the single-exchange API for embedders that reject redirects.

The final exchange commits bounded `text/html` responses that identify UTF-8 by a BOM, an HTTP charset label, or a parser-recognized declaration within the first 1,024 bytes, in that order. The selected UTF-8 decoder validates the full original response before commit. The committed URL includes the final fragment and supplies the base for subresources. Informational responses, 204/205 no-document responses, rejected redirects, unsupported or ambiguous media and encoding declarations, invalid bytes and oversized bodies leave the current document available. Other encodings and the full HTML encoding algorithm remain follow-up work.

On the initial frame of a committed network document, the View looks for the first matching ID in DOM tree order, then an HTML named anchor. It consults the raw fragment before its UTF-8 percent-decoded value. If the selected element has a layout box, the View uses the existing root scroll bounds to position the frame. Later viewport rebuilds keep the user's scroll position subject to those bounds. A local `load_html` base URL supplies no document fragment for this step. [HTML fragment selection](https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-indicated-part-of-the-document)

Navigation lifecycle changes are observable through UI-neutral `ViewEvent` values. These events carry Rarog identities and canonical URLs but no platform UI type or privileged transport authority.

## Consequences

Zorya and other embedders can drive an authorized network backend without owning URL/origin/Fetch document policy or being able to commit a stale navigation. R4 capability authorization remains mandatory because the engine exports a transport request rather than a direct network capability path.

Transport implementations must perform one exchange and surface redirects; automatic redirect following is outside the `NetworkCapability` contract.

The legacy `View::navigate` forwarding seam remains available for compatibility, while new document-loading integrations use the transaction API.

This ADR does not claim complete Fetch navigation, redirect, MIME, HTML encoding, cookie, mixed-content or subresource support. Those remain Rarog-owned follow-up work.
