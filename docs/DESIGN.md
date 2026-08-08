# UtterPipe Protocol Design Rationale

Status: accepted companion rationale; Protocol v1 is normative

This note records the settled host-policy and provider-boundary decisions behind
the protocol. The completed [v1 specification](SPEC.md) is authoritative for
wire behavior.

## Configuration boundary

A host owns generic text-to-speech policy. A provider owns every setting whose
meaning depends on an engine or service. Model and voice are not universal TTS
concepts and receive no privileged fields in the host configuration or wire
protocol.

The intended Agent Speak shape is:

```toml
[tts]
enabled = true
backend = "utterpipe-openai-http"
maximum_characters = 500
agent_utterance_options = ["instructions", "speed"]
audio_deliveries = [
  { mode = "incremental", format = "audio/ogg;codecs=opus" },
  { mode = "complete", format = "audio/wav;codec=pcm_s16le" },
]

[tts.provider_options]
base_url = "https://api.openai.com/v1"
api_key = "replace-with-service-api-key"
model = "gpt-4o-mini-tts"

[tts.utterance_options]
voice = "coral"
speed = 1.0
instructions = "Speak clearly."
```

`tts.backend` selects either an internal system backend or an independently
installed `utterpipe-*` executable.
`tts.provider_options` and `tts.utterance_options` are opaque provider-owned
objects. Agent Speak transports them without assigning semantics to keys such
as `model`, `voice`, `speed`, `pitch`, `threads`, endpoint, or credential; the
provider assigns each key to exactly one lifecycle. The UtterPipe delivery mode
and wire audio format remain a separate host-owned transport policy and cannot
be changed by an engine option. Engines
that do not have a model, voice, or another concept do not invent placeholder
values for it.

Host policy such as whether TTS is enabled, the maximum accepted text length,
agent authority, playback routing, queueing, and decoded-audio limits remains
outside the provider-owned object.

## Fixed and per-utterance options

Provider configuration and per-utterance control are separate trust domains.

| Object | Lifetime | Authority |
| --- | --- | --- |
| `provider_options` | Fixed for an initialized provider session | Trusted user configuration |
| `utterance_options` | One synthesis request | Calling host, subject to user policy |

Initialization transports `provider_options` and no separate model/voice
selection object. A synthesis request may transport an `utterance_options`
object. A host may supply configured defaults on every request; an omitted key
uses the provider's documented engine default. A supplied
top-level value atomically replaces that option for only the current utterance;
there is no recursive merge. Null is not a deletion mechanism and is excluded
from the v1 utterance-option schema profile. Top-level names in the two schemas
are disjoint so one setting never has two lifecycle authorities.

Options that require provider reinitialization appear only in the provider
configuration schema. An empty utterance-options object is always valid.

## Provider-advertised schemas

A provider exposes bounded, local, network-free JSON Schemas for complete
runtime configuration and partial management configuration. After runtime
initialization it returns the exact resolved schema for per-utterance options
supported by that configuration, together with its canonical digest. Resolution
after initialization lets available controls depend on provider configuration
without making the host understand it. The schema and digest are immutable for
the initialized process. A host that restarts a provider during one live serve
session fails closed if the replacement schema differs.

Every property exposed for per-utterance use must include agent-ready metadata:

- a concise title and description;
- its type, units, range or enumeration, and default behavior;
- when a caller should use or omit it;
- material latency, cost, compatibility, or interaction notes; and
- bounded examples when useful.

The per-utterance schema uses a small, versioned, projection-safe UtterPipe
profile rather than arbitrary JSON Schema. It is a closed root object for which
`{}` is valid; references, composition, conditionals, patterns, dependencies,
and unevaluated properties are forbidden. Values, annotations, property count,
encoded size, and nesting depth are bounded. Descriptions are bounded plain-text
provider metadata scoped to synthesis control, not general instructions to an
agent. Providers validate all option objects before inference, network access,
billing, or other side effects.

## Agent-controlled options

`tts.agent_utterance_options` is a simple allowlist of top-level property names
from the provider's resolved utterance-options schema. A grant covers the full
current property subtree, type, range, and enumeration advertised by the
installed provider. Per-user range narrowing is deferred; an option should not
be granted when its full advertised domain is unacceptable.

At `serve` startup Agent Speak:

1. initializes the provider with the configured provider options;
2. obtains the resolved utterance-options schema;
3. fails closed if an allowlisted name is absent or invalid;
4. projects only allowlisted properties beneath the optional MCP
   `speak_text.utterance_options` object, avoiding collisions with host-owned
   fields such as `text`, `gain`, and playback routing;
5. rejects ungranted keys and structurally oversized inputs; and
6. overlays accepted values onto configured utterance defaults and relays the
   result without interpreting its engine semantics.

The provider performs final schema and engine validation. Invalid values fail
before synthesis with a typed utterance-options error. A successful request
does not persist agent-supplied values or change later utterances. Agent Speak
never copies an omitted schema default into a request.

The allowlist is deliberately stateless: every new `serve` run evaluates the
names against the currently installed, trusted provider. Installing or updating
a provider can therefore change the granted domain; an incompatible change to
an existing agent-visible option is a provider SemVer-major change and should be
reviewed like any other native provider update. Within one live `serve` run the
startup schema is frozen, so a crash restart cannot silently widen authority.

The protocol calls per-request values `utterance_options`; the
`agent_utterance_options` configuration key is only Agent Speak's allowlist.
Other UtterPipe hosts need not be agent-facing. Agent authority is an Agent
Speak policy layered over the host-neutral wire contract.

Endpoint authority, credentials, arbitrary headers, proxy or TLS policy,
filesystem paths, downloads, installation, removal, and license acceptance
must not be exposed as utterance options. Other provider settings, including a
model or voice, may be per-utterance controls only when the provider can safely
support them without fetching or preparing assets, constrains them to a closed
set in the resolved schema, and the user explicitly allowlists them.

## Catalog and asset management

Optional catalog and asset-management methods remain useful common operations,
but their runtime configuration comes from the provider-owned option object.
Catalogs are provider-declared collections rather than universal model and voice
methods. A provider may still declare human-facing `models` or `voices`
catalogs. The host does not pass a universal `model_id` to a catalog or interpret
provider resource identifiers.

A provider uses its initialized partial management configuration to determine
catalog context, preparation targets, and readiness. Catalog descriptors and
management results contain opaque provider-owned IDs and enough bounded display,
status, licensing, and JSON Merge Patch metadata for a host to present them
without knowing the engine's option keys. A patch may touch only top-level
fixed or utterance-option keys declared for that scope by the catalog, never
credentials or endpoint/filesystem authority, and is never persisted without
explicit user confirmation. Pagination and
refresh/network behavior are part of the wire contract.

Runtime initialization uses the complete provider-options schema. Management
initialization uses a separate provider-advertised partial schema for the exact
bootstrap problem where a catalog is needed to complete configuration. It does
not negotiate audio because management methods emit no audio.

## Transport design

Protocol major 1 uses `UTP1` framing. A future multi-version provider selects
the first offered major it supports.

Hello advertises exact `(delivery_mode, audio_format)` pairs instead of two
independent lists. Runtime initialization resolves a nonempty, order-preserving
subset available to both peers, and the host selects one exact member on every
synthesis request. Every provider supports at least one complete pair, but no
particular codec is mandatory; this lets a compressed-audio relay remain small.
Incremental delivery retains its current meaning and its one-megabyte frame
allocation bound is enforced before reading the payload.
