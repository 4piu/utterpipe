# Build your first UtterPipe provider

This is the shortest path to a useful Protocol v1 provider. The
[protocol specification](SPEC.md) is normative; the
[provider specification template](PROVIDER-SPEC-TEMPLATE.md) records the
engine-specific decisions that must not be left implicit.

## 1. Choose the executable identity

Pick a stable lowercase slug and ship `utterpipe-<slug>` (`.exe` on Windows).
`protocol.hello` reports the exact same slug and a SemVer product version. Keep
user configuration in the host; do not invent a second mutable provider config
file.

## 2. Implement the minimum runtime

A minimal provider handles, in order:

1. `protocol.hello` — negotiate protocol major 1 and
   `utterpipe.utterance-options/1`;
2. `session.initialize` — validate complete `provider_options`, limits, and
   resolve an ordered set of exact audio delivery pairs;
3. `runtime.health` — report local readiness without network access or speech;
4. `synthesis.start` — validate the host-selected audio delivery, text, and
   `utterance_options`, then produce one bounded result;
5. `session.shutdown` — release resources and exit cleanly.

Keep the protocol reader responsive while engine work runs elsewhere. Return
`busy` for unrelated work and keep cancellation/shutdown responsive. The
deterministic `utterpipe-fake` state machine is the reference implementation.

## 3. Advertise only exact audio pairs

Every provider supports at least one complete pair. No codec is mandatory. A
provider that receives MP3 or FLAC from an upstream service can advertise and
relay that format without decoding it. Add incremental delivery only when bytes
become available before synthesis finishes; chunking a completed result is not
incremental generation.

The host offers only pairs it consumes. Initialization returns the available
subset without selecting one. Every synthesis request names one exact returned
pair, which the provider must honor without substitution.

## 4. Separate fixed and utterance options

Return complete-runtime and partial-management provider-option schemas from
hello. Runtime initialization receives one opaque `provider_options` object;
there is no universal model or voice selection.

Return the exact resolved utterance-options schema and verified canonical digest
from successful runtime initialization. Even a provider with no per-request
controls returns the closed empty schema. Use only the bounded
`utterpipe.utterance-options/1` profile.

For synthesis, validate the whole utterance-options object before inference,
network access, billing, or audio. A supplied top-level value replaces that
option for one request; omission uses initialized behavior. Never persist a
request override.

## 5. Add management only when complete

Catalogs are generic provider-declared collections. A provider may name them
`models` or `voices`, but those names have no special wire behavior. Catalog
items use opaque IDs and propose separately constrained provider-options and
utterance-options patches that a host shows before user-confirmed persistence.

Preparation and removal use same-process plan/apply pairs. Asset import uses a
strictly read-only, user-approved source. Advertise `catalog`, `prepare`,
`remove`, `asset.import`, or `synthesis.cancel` only after every required method
and failure path exists.

## 6. Run conformance

The v1 smoke-conformance CLI uses this shape:

```console
utterpipe-conformance \
  --provider /absolute/path/to/utterpipe-<slug> \
  --expected-provider <slug> \
  --provider-options-json '{...}' \
  --delivery complete
```

The checked-in runner is a baseline, not a complete v1 release gate. Before
releasing, also test malformed and duplicate JSON, pre-allocation frame bounds,
cancellation races, EOF cleanup, repeated sequential synthesis, concurrent
provider processes sharing assets, generic catalogs and patches, and every
advertised management capability.
