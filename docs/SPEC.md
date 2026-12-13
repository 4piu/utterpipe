# UtterPipe TTS Provider Protocol v1

Status: implemented
Protocol identifier: `utterpipe.tts`
Protocol major: `1`
Framing major: `1`
Utterance-options schema profile: `utterpipe.utterance-options/1`

## 1. Purpose

UtterPipe lets a TTS host execute an independently installed provider, send it
plain text and provider-owned options, receive bounded audio bytes, and perform
explicit provider-owned asset management without loading provider code into the
host process.

This document is the normative host/provider contract. Provider repositories
define engine-specific details in a separate specification. The key words
**MUST**, **MUST NOT**, **REQUIRED**, **SHOULD**, **SHOULD NOT**, and **MAY** are
normative.

The protocol deliberately has no universal model or voice selection fields.
Those and all other engine-specific concepts are provider-owned options.

## 2. Scope and design boundary

Protocol v1 defines:

- provider identity and protocol-major negotiation;
- one child process connected through inherited stdin/stdout pipes;
- inspect, runtime, and management sessions;
- framed JSON control messages and binary audio transfer;
- fixed provider options and resolved per-utterance options;
- exact delivery-mode/audio-format negotiation;
- one synthesis at a time, with complete or incremental delivery;
- optional cancellation;
- read-only validation and generic provider catalogs;
- explicit plan/apply preparation and removal;
- generic asset import;
- storage, errors, shutdown, limits, and conformance behavior.

Protocol v1 does not define:

- host configuration syntax or agent authorization policy;
- audio playback, decoding APIs, or output-device selection;
- a provider registry, package installer, updater, or binary trust system;
- SSML or a universal model, voice, language, style, or emotion field;
- concurrent synthesis or audio-frame multiplexing (specified by protocol
  major 2 in [SPEC-V2.md](SPEC-V2.md));
- a shared daemon, remote IPC, or native-code sandbox.

The host owns generic policy: text bounds, caller authority, queueing, playback,
decoded-audio limits, and output routing. The provider owns every engine- or
service-specific setting. The host transports provider-owned option values but
does not assign semantics to their keys.

## 3. Roles and terms

**Host**
: The application that discovers and starts a provider, owns policy, validates
  transport and decoded output, and consumes the audio.

**Provider**
: A directly executable adapter implementing this protocol and one engine or
  transport.

**Provider options**
: A user-controlled, provider-defined JSON object fixed for one initialized
  process. It may contain model, voice, engine, endpoint, or credential values.

**Utterance options**
: A provider-defined JSON object applying to one synthesis request. Its
  available properties are resolved during runtime initialization.

**Runtime session**
: A long-lived session for health, synthesis, cancellation, and shutdown.

**Management session**
: A short-lived session for validation, catalogs, preparation, import,
  removal, and diagnostics.

**Inspect session**
: A side-effect-free hello followed by shutdown. It does not initialize a
  provider or inspect provider data.

**Complete delivery**
: One complete, independently decodable audio result becomes available after
  synthesis finishes.

**Incremental delivery**
: Sequential audio bytes become available while synthesis is still running.
  Bounded buffers and playback prebuffering do not change this classification.

**Artifact**
: A provider-owned logical resource such as an engine model, voice pack,
  imported preset, compiled cache, or another provider-defined asset.

## 4. Provider identity and executable contract

A provider slug is 1–64 lowercase ASCII characters and MUST match either
`[a-z0-9]` or `[a-z0-9][a-z0-9-]{0,62}[a-z0-9]`. The conventional executable
name is `utterpipe-<slug>` or `utterpipe-<slug>.exe` on Windows.

Every provider MUST accept exactly this machine entry point:

```text
utterpipe-<slug> protocol --stdio
```

In machine mode:

- stdin and stdout are binary byte streams;
- stdout contains protocol frames only and diagnostics go to stderr;
- the provider reads no mutable provider settings file;
- provider paths come only from initialization;
- spoken text and secrets never appear in arguments, environment variables,
  diagnostics, process titles, or temporary filenames.

Providers MAY expose human-readable commands. Those commands are outside the
wire contract but MUST use the same validation and management implementation.

The provider reports a SemVer 2.0 product version. Changing the meaning,
authority, or accepted domain of an existing utterance-option property is a
provider SemVer-major change. Product and protocol versions are independent.

The expected slug check prevents accidental mismatches; it does not authenticate
a native executable. Binary discovery and trust are host policy.

## 5. Process, framing, and limits

The host spawns the selected executable directly without a shell and pipes
stdin, stdout, and stderr. It drains stdout and stderr concurrently and keeps
draining discarded stderr after its retention limit is reached. A runtime
process stays alive across repeated sequential synthesis until shutdown, stdin
EOF, or forced termination; it has no idle timeout.

Protocol major 1 uses framing major 1 and the `UTP1` magic. The protocol major
is still negotiated in `protocol.hello` so future majors can retain or replace
the framing independently.

Every message has a 12-byte header followed by its payload:

| Offset | Size | Field | Value |
| --- | ---: | --- | --- |
| 0 | 4 | magic | ASCII `UTP1` |
| 4 | 1 | kind | `0x01` control, `0x02` audio |
| 5 | 1 | flags | `0x00` |
| 6 | 2 | reserved | `0x0000` |
| 8 | 4 | length | unsigned 32-bit big-endian payload length |

A reader MUST use exact-length reads. Invalid magic, kind, flags, reserved
bytes, a truncated frame, or a length above the applicable pre-allocation limit
is fatal. EOF on a frame boundary means the peer exited.

Limits:

- control payload: 2–1,048,576 bytes;
- complete audio frame: at most the negotiated `max_audio_bytes` and at most
  268,435,456 bytes;
- incremental audio frame: at most the negotiated `max_audio_bytes` and at most
  1,048,576 bytes;
- cumulative audio: at most the negotiated `max_audio_bytes`.

After incremental delivery is selected, the host MUST change its framing
allocation limit before reading audio payloads; rejecting an oversized frame
after allocating the complete-result limit is nonconforming.

### 5.1 Control payload

A control payload is one UTF-8 JSON object without a BOM or trailing
non-whitespace bytes. Duplicate keys are invalid. Protocol-defined numbers are
integers in `-(2^53-1)..(2^53-1)` unless stated otherwise. Provider-defined
numbers may be finite IEEE-754 binary64 values. NaN and infinities are invalid.

### 5.2 Audio payload

An audio frame contains audio bytes only. It has no JSON, base64, request ID, or
chunk header. Only one synthesis may be active, so the bytes are unambiguous.

For complete delivery, one successful synthesis response is immediately
followed by exactly one audio frame. For incremental delivery, a
`synthesis.audio_begin` event is immediately followed by the first nonempty
audio frame; later audio and control frames may alternate until the terminal
response.

Raw PCM frames contain consecutive interleaved little-endian signed PCM16
samples and have a length divisible by `channels * 2`. Encoded frame boundaries
are arbitrary transport chunks. The host concatenates them exactly in order and
does not infer codec packet boundaries from UtterPipe frames.

Audio frames are provider-to-host only.

## 6. Control envelopes and extensions

Request:

```json
{"kind":"request","id":"req-1","method":"runtime.health","params":{}}
```

Success:

```json
{"kind":"response","id":"req-1","result":{}}
```

Error:

```json
{
  "kind":"response",
  "id":"req-1",
  "error":{"code":"invalid_provider_options","message":"option is invalid"}
}
```

Event:

```json
{
  "kind":"event",
  "event":"operation.progress",
  "params":{"operation_id":"prepare-1","phase":"download","completed":1,"unit":"bytes"}
}
```

Request IDs match `[A-Za-z0-9._-]{1,64}`. They are unique among outstanding
requests in that direction and may be reused only after the prior request has a
terminal response. Reusing an outstanding ID is fatal because a response would
be ambiguous; the receiver closes the stream without responding.

A response contains exactly one of `result` or `error` and repeats the request
ID. Events have no request ID. Only the host sends requests. Only the provider
sends responses and events.

Receivers ignore unknown object members in otherwise understood envelopes,
params, results, errors, and events. They reject malformed required members.
Unknown methods receive `method_not_supported`. Unknown events are ignored when
they do not violate required frame adjacency or ordering. Unknown capability
strings and unknown audio-delivery pairs are ignored when a usable known pair
also exists. A selected mode, format, session, schema profile, or other required
enum value is closed and an unknown value is fatal.

Null is not a substitute for omission unless a field explicitly permits it.
Human-facing messages are concise and contain no secret, spoken text, stack
trace, unrestricted path, or control character.

## 7. Session state machine

```text
spawned
  -> hello accepted
    -> inspect -> shutdown
    -> initialized runtime -> shutdown
    -> initialized management -> shutdown
  -> EOF / fatal error
```

The first request is `protocol.hello`. Before it succeeds, the provider does not
access provider data, initialize an engine, use the network, or mutate state.
Inspect permits only shutdown. Runtime and management require exactly one
successful `session.initialize`; a second initialization is `invalid_state`.

One ordinary operation may be active. While it is active, well-formed unrelated
requests return `busy` promptly. Cancellation and shutdown remain responsive.
Blocking inference or management work runs outside the protocol reader.

Error precedence is:

1. fatal frame, envelope, or duplicate-ID errors;
2. valid shutdown or cancellation handling;
3. `busy` for another operation while work is active;
4. state and session checks;
5. method and parameter checks;
6. provider operation validation.

## 8. Handshake

### 8.1 `protocol.hello`

```json
{
  "kind":"request",
  "id":"hello",
  "method":"protocol.hello",
  "params":{
    "protocol":"utterpipe.tts",
    "versions":[1],
    "expected_provider":"pocket-tts",
    "session":"runtime",
    "utterance_schema_profiles":["utterpipe.utterance-options/1"],
    "host":{"name":"example-host","version":"0.1.0"}
  }
}
```

`versions` and `utterance_schema_profiles` are ordered by host preference. The
provider selects the first offered value it supports. It does not select the
numerically highest value unless that value appears first. No common protocol
or profile returns `unsupported_protocol` or `unsupported_schema_profile`.

Successful result:

```json
{
  "protocol":"utterpipe.tts",
  "version":1,
  "framing":"UTP1",
  "provider":{
    "slug":"pocket-tts",
    "name":"Pocket TTS provider",
    "vendor":"UtterPipe contributors",
    "version":"0.1.0"
  },
  "capabilities":[
    "synthesis",
    "synthesis.cancel",
    "catalog",
    "prepare",
    "remove",
    "asset.import"
  ],
  "audio_deliveries":[
    {"mode":"complete","format":"audio/wav;codec=pcm_s16le"},
    {"mode":"incremental","format":"audio/pcm;codec=pcm_s16le"}
  ],
  "utterance_schema_profile":"utterpipe.utterance-options/1",
  "provider_options_schema":{
    "$schema":"https://json-schema.org/draft/2020-12/schema",
    "type":"object",
    "additionalProperties":false,
    "properties":{}
  },
  "management_options_schema":{
    "$schema":"https://json-schema.org/draft/2020-12/schema",
    "type":"object",
    "additionalProperties":false,
    "properties":{}
  },
  "catalogs":[],
  "import_kinds":[]
}
```

Requirements:

- provider identity members, capabilities, audio deliveries, both fixed-option
  schemas, and the selected utterance schema profile are required;
- the provider rejects an `expected_provider` mismatch with `provider_mismatch`;
  the host independently treats a returned mismatch as fatal;
- `synthesis` is required;
- the provider advertises at least one registered complete delivery pair;
- capability strings are promises for their complete method family;
- hello is local, side-effect-free, and network-free.

Known capability strings are `synthesis`, `synthesis.cancel`, `catalog`,
`prepare`, `remove`, and `asset.import`. A provider advertising `catalog` has at
least one catalog descriptor. A provider advertising `asset.import` has at
least one import-kind descriptor.

### 8.2 Registered audio deliveries

Each `audio_deliveries` member is one exact pair the provider can potentially
produce. Runtime initialization resolves the subset available with the supplied
fixed options, and every synthesis request selects one member of that subset.
Independent mode and format lists are forbidden because they imply unsupported
Cartesian products.

| Format | Payload | Complete | Incremental | Sample metadata |
| --- | --- | --- | --- | --- |
| `audio/wav;codec=pcm_s16le` | PCM16 RIFF/WAVE | yes | no | required |
| `audio/pcm;codec=pcm_s16le` | raw interleaved PCM16LE | no | yes | required |
| `audio/mpeg` | MP3 byte stream | yes | yes | omitted |
| `audio/ogg;codecs=opus` | Ogg Opus byte stream | yes | yes | omitted |
| `audio/aac` | ADTS AAC byte stream | yes | yes | omitted |
| `audio/flac` | native FLAC byte stream | yes | yes | omitted |

No codec is mandatory. A provider may remain a small compressed-audio relay.
The host offers only pairs it can consume. Adding another pair within protocol
major 1 requires registration by this specification; private strings are not
selected by conforming generic hosts.

### 8.3 Fixed-option schemas

`provider_options_schema` describes complete runtime configuration.
`management_options_schema` describes the partial configuration accepted when
catalog or management operations are needed to finish setup. The management
schema MUST accept `{}`. Providers that need no partial form return the same
closed shape with runtime-required members made optional.

Both are JSON Schema Draft 2020-12 objects with a closed object root. Each is at
most 262,144 UTF-8 bytes and nesting depth 16. Remote `$ref` is forbidden and no
host or provider fetches `$schema` or `$ref`. Local references are permitted.
Hosts may use these schemas for diagnostics or UI but need not implement the
full dialect. Providers perform authoritative validation.

Secret properties use `writeOnly: true`, have no default or example, and are
never returned in diagnostics, catalog patches, results, or logs. Protocol v1
permits a host to transport a secret value inside `provider_options`; secret
storage and secret references remain host policy.

## 9. Utterance-options schema profile

Every successful runtime initialization returns one resolved schema using
`utterpipe.utterance-options/1`, even if it has no properties. The profile is a
projection-safe subset of JSON Schema Draft 2020-12.

The root contains only `$schema`, `type`, `additionalProperties`,
`maxProperties`, and `properties`, with these exact invariants:

- `type` is `object`;
- `additionalProperties` is `false`;
- `maxProperties` is at most 64;
- `properties` contains at most 64 members;
- `required` is absent, so `{}` is valid;
- property names match `[a-z][a-z0-9_]{0,63}`.

Each property is a self-contained schema. `$id`, `$ref`, `$dynamicRef`, `allOf`,
`anyOf`, `oneOf`, `not`, `if`, `then`, `else`, `dependentRequired`,
`dependentSchemas`, `pattern`, `patternProperties`, `propertyNames`,
`unevaluatedProperties`, and `unevaluatedItems` are forbidden.

Allowed value types are `boolean`, `integer`, `number`, `string`, `array`, and
`object`; a schema names exactly one type and null is forbidden. Allowed
validation keywords are:

- every type: `type`, `enum`, `default`, `examples`, `title`, `description`;
- integer/number: `minimum`, `maximum`, `exclusiveMinimum`,
  `exclusiveMaximum`, `multipleOf`;
- string: `minLength`, `maxLength`;
- array: `items`, `minItems`, `maxItems`, `uniqueItems`;
- object: `properties`, `required`, `minProperties`, `maxProperties`, and
  `additionalProperties` fixed to `false`.

A top-level property additionally contains the required `x-utterpipe`
annotation object defined below.

Nested arrays and objects use the same subset. Maximum schema nesting is 6.
Every integer or number schema declares a finite lower and upper bound using
`minimum`/`exclusiveMinimum` and `maximum`/`exclusiveMaximum` respectively.
Every string schema declares `maxLength` no larger than 4,096. Every array
declares one `items` schema and `maxItems` no larger than 64. Every object
declares `maxProperties` no larger than 32 and rejects unknown members. An enum
has at most 256 values, each valid under the surrounding schema. Examples and
defaults are annotations only; a host never inserts them into an omitted
request.

Each top-level property requires `title`, `description`, and this extension:

```json
{
  "x-utterpipe":{
    "default_behavior":"Omission uses the configured speaking speed.",
    "use_when":"Use when the requested delivery should be faster or slower.",
    "omit_when":"Omit when the configured pace is suitable.",
    "unit":"ratio",
    "effects":["Higher values may reduce intelligibility."]
  }
}
```

`title` is at most 80 Unicode code points. `description`, `default_behavior`,
`use_when`, and `omit_when` are each at most 512. `unit` is optional and at most
32. `effects` contains at most eight strings of at most 256 code points.
`examples` contains at most four values. Annotation strings are plain text,
contain no URL or control characters other than ordinary whitespace, and discuss
only synthesis behavior. They do not direct tool use, alter host policy, or
contain remotely sourced catalog text.

The entire schema is at most 65,536 UTF-8 bytes. The canonical digest is
`sha256:<lowercase-hex>`, calculated over the RFC 8785 JSON Canonicalization
Scheme UTF-8 representation. The host verifies the digest.

For a runtime process, the resolved schema and digest never change. A host that
restarts a provider within one live tool/server session compares the entire
schema and digest with startup; a mismatch fails closed rather than silently
changing caller authority.

## 10. Initialization

### 10.1 Runtime `session.initialize`

```json
{
  "data_dir":"/absolute/provider/data",
  "cache_dir":"/absolute/provider/cache",
  "provider_options":{"model":"gpt-4o-mini-tts"},
  "limits":{
    "max_text_code_points":500,
    "max_audio_bytes":268435456,
    "synthesis_timeout_ms":120000
  },
  "accepted_audio_deliveries":[
    {"mode":"incremental","format":"audio/mpeg"},
    {"mode":"complete","format":"audio/mpeg"}
  ]
}
```

Success:

```json
{
  "ready":true,
  "audio_deliveries":[
    {"mode":"incremental","format":"audio/mpeg"},
    {"mode":"complete","format":"audio/mpeg"}
  ],
  "utterance_options_schema":{
    "$schema":"https://json-schema.org/draft/2020-12/schema",
    "type":"object",
    "additionalProperties":false,
    "maxProperties":64,
    "properties":{}
  },
  "utterance_options_schema_digest":"sha256:<64-lowercase-hex>"
}
```

Runtime requirements:

- `provider_options` is valid against the complete provider schema; unknown or
  invalid values return `invalid_provider_options`;
- there is no universal model or voice selection object;
- the accepted delivery list is ordered by host policy and contains unique
  pairs advertised by the provider that the host can consume;
- the provider returns every currently available member as a nonempty,
  order-preserving subset and does not select one for the session;
- fixed options may make a potentially supported pair unavailable but cannot
  add an unadvertised pair;
- the resolved utterance schema depends only on provider code and initialized
  local configuration, not a network response;
- readiness failures are errors, never `ready:false`.

### 10.2 Management `session.initialize`

```json
{
  "data_dir":"/absolute/provider/data",
  "cache_dir":"/absolute/provider/cache",
  "provider_options":{"base_url":"https://api.example.invalid/v1"}
}
```

Success is `{"ready":true}`. Management has no synthesis limits, delivery
offer, audio selection, or utterance schema. Options validate against the
management schema. Individual methods may return `incomplete_provider_options`
with bounded missing-property paths when more context is required.

### 10.3 Common initialization rules

Paths are absolute Unicode strings. Data and cache roots are distinct,
non-nested directories. The host creates private roots; both sides reject roots
that resolve to the same location. Provider options contain JSON strings,
booleans, finite numbers, arrays, objects, and null only where the fixed schema
expressly permits it; TOML date/time values are not transported.

Initialization is local and does not download, update, accept a license,
contact a remote service, synthesize, or mutate `data_dir`. A provider
specification may declare a bounded reconstructible engine cache atomically
materialized below `cache_dir`; no other mutation is allowed.

Runtime initialization may load installed data. Missing configured artifacts
return `resource_missing`. A runtime treats provider data as read-only.

## 11. Runtime methods and option semantics

### 11.1 `runtime.health`

Params are `{}`. A healthy initialized runtime returns `{"status":"ready"}`.
Health is local, read-only, network-free, and does not synthesize.

### 11.2 `synthesis.start`

```json
{
  "text":"The build is complete.",
  "audio_delivery":{"mode":"incremental","format":"audio/ogg;codecs=opus"},
  "utterance_options":{"speed":1.15}
}
```

`text` is plain UTF-8. `audio_delivery` is required and exactly equals one
member returned by runtime initialization. The downstream host chooses it for
this request; the provider honors that pair or returns
`unsupported_audio_delivery` before inference, network access, billing, or
audio. Substitution is forbidden. `utterance_options` is optional; omission
equals `{}`.
Its encoded object is at most 65,536 bytes, nesting depth 6, and at most 64
top-level members. The provider validates it against the resolved schema before
starting inference, making a network request, incurring a billable action, or
emitting audio. Failure returns `invalid_utterance_options` with optional
redacted JSON-pointer paths.

For each top-level utterance option:

- omission uses the provider's documented engine default;
- presence atomically replaces that one option for this request;
- nested values are not recursively merged;
- null is invalid under schema profile 1;
- a request never changes a later request or persistent state.

Top-level names in the fixed and resolved utterance schemas are disjoint.
Options requiring reinitialization appear only in the fixed schema. A host may
store user-owned utterance defaults and send them on every request; that does
not turn them into initialized provider state. A resource selector exposed per
utterance identifies a resource already ready for use. Utterance options never
change endpoint, credentials, headers, proxy/TLS policy, filesystem authority,
wire audio pair, installation, download, removal, or license state.

Only one synthesis is outstanding. Another receives `busy`.

## 12. Audio delivery

### 12.1 Complete

The provider waits until the full result is ready and sends a successful
response immediately followed by exactly one audio frame:

```json
{
  "audio":{
    "format":"audio/wav;codec=pcm_s16le",
    "byte_length":88244,
    "sample_rate_hz":44100,
    "channels":1
  }
}
```

The format equals the pair requested by the host. For PCM WAV, sample rate and channels are
required; the container is internally consistent PCM16 RIFF/WAVE, one or two
channels, 8,000–96,000 Hz. For encoded formats, sample rate and channels are
omitted and the provider relays the encoded stream without decoding or rewriting.

### 12.2 Incremental

When the first bytes are ready, the provider sends `synthesis.audio_begin`
immediately followed by the first audio frame:

```json
{
  "request_id":"synth-1",
  "format":"audio/pcm;codec=pcm_s16le",
  "sample_rate_hz":24000,
  "channels":1
}
```

Raw PCM begin metadata is required and fixed for the request. Encoded begin
events omit it. After the final frame, the provider sends the terminal response:

```json
{
  "audio":{
    "format":"audio/pcm;codec=pcm_s16le",
    "byte_length":96000,
    "sample_rate_hz":24000,
    "channels":1,
    "frame_count":8
  }
}
```

Byte and frame counts exactly match sent payloads. No audio follows the terminal
response. Dividing an already completed result into chunks is not incremental
generation.

### 12.3 Validation ownership

The provider enforces upstream transport status, content type where applicable,
wire byte bounds, and declared format selection. The host treats metadata and
bytes as untrusted. The host's actual playback/consumer decoder performs the one
authoritative signature, container, codec, sample-rate, channel, malformed or
truncated stream, decoded-duration, and decoded-queue validation pass.

For incremental encoded delivery, the host bounds encoded and decoded queues
separately. It may prebuffer decoded samples. A partial-output failure stops and
discards queued output; it is not automatically retried because speech already
heard cannot be rolled back.

## 13. Cancellation

`synthesis.cancel` is available only when advertised:

```json
{"request_id":"synth-1"}
```

Malformed params return `invalid_message`. If the target is not active because
its terminal response has already been written, result is `{"accepted":false}`.
For an active target, including one already cancelling, result is
`{"accepted":true}`.

The stdout order is the race linearization rule. If cancellation is accepted:

1. the provider stops writing audio;
2. it sends the cancel response;
3. no audio frame appears after that response;
4. the original synthesis ends with `cancelled` after the cancel response.

If terminal success or failure was written first, cancellation is false and the
terminal result wins. The host stops local playback when it requests cancel and
drains/discards already-piped bytes. When cancellation exceeds host grace, the
host may terminate the provider and start a fresh process for later work.

## 14. Generic catalogs and read-only management

Management read methods do not mutate provider data. Except for an explicit
catalog refresh, they do not use the network.

### 14.1 `provider.validate`

Params are `{}`. Result:

```json
{"status":"ready","issues":[]}
```

Status is `ready`, `incomplete`, or `unavailable`. Issues contain `severity`,
stable `code`, concise `message`, and actionable `remediation`. Validation checks
local executable, runtime, supplied options, and artifact state. It does not
synthesize or call a billable/remote endpoint.

### 14.2 Catalog descriptors

Hello contains at most 32 provider-declared catalogs:

```json
{
  "id":"voices",
  "name":"Voices",
  "description":"Voices usable by the configured engine context.",
  "item_kind":"voice",
  "patchable_provider_options":[],
  "patchable_utterance_options":["voice"]
}
```

Catalog IDs and `item_kind` match `[a-z][a-z0-9_-]{0,63}`. Names are at most 80
code points and descriptions at most 512. The two patchable-option lists contain
unique top-level names from their corresponding schemas and are disjoint. A
catalog may be named `models` or `voices`, but these have no privileged wire
meaning. Both lists are present even when empty.

### 14.3 `catalog.items`

```json
{
  "catalog_id":"voices",
  "scope":"all",
  "refresh":false,
  "limit":100,
  "cursor":"opaque-previous-cursor"
}
```

Scope is `installed`, `available`, or `all`. Limit is 1–256. Cursor is omitted
on the first page and is an opaque string of at most 256 bytes. A provider never
returns more than `limit` items. A nonempty `next_cursor` requests the next page
in the same live management session and catalog context.

`refresh:true` is permitted only for an explicit human management command and
may use the network. It does not download artifact payloads, persist a catalog
selection, or accept a license.

Result:

```json
{
  "items":[{
    "id":"coral",
    "name":"Coral",
    "description":"Balanced general-purpose voice.",
    "status":"remote",
    "languages":["en"],
    "provider_options_patch":{},
    "utterance_options_patch":{"voice":"coral"},
    "artifacts":[],
    "license":{
      "id":"service-terms",
      "url":"https://example.invalid/terms",
      "requires_acceptance":false
    }
  }]
}
```

Item IDs are opaque provider-owned strings of 1–128 bytes. Status is `embedded`,
`available`, `installed`, `remote`, `incomplete`, or `incompatible`. Description,
languages, sizes, license, and artifacts are optional bounded display metadata.
Catalog text is for human UI and is never copied into an agent tool schema.

`provider_options_patch` and `utterance_options_patch` are RFC 7396 JSON Merge
Patches applied to the corresponding host configuration objects. Their roots
are objects and top-level keys are subsets of the catalog descriptor's
`patchable_provider_options` and `patchable_utterance_options`, respectively.
Both patch objects are present even when empty.
The fixed patch contains no secret, endpoint, headers, proxy/TLS policy, or
filesystem path. A host may show the exact resulting configuration diff but
never applies or persists either patch without explicit user confirmation.
Null values and deletion operations are forbidden. Patches are valid only for
the exact configuration used to initialize that live management session; if
local configuration changed, the host discards them and requests a new catalog
page. The host need not understand a patched key's engine meaning.

## 15. Mutating management

Mutating methods require an explicit human management command. They are absent
from runtime sessions.

### 15.1 Plan/apply rules

Preparation and removal use plan/apply pairs. Planning discloses all material
effects before mutation. A plan is opaque, bound to the same live process,
current provider options, sources, checksums, and installed state, and expires
when the process exits. Apply revalidates immediately and returns `plan_stale`
if anything material changed.

Planning itself does not download artifact payloads, mutate data, or record
license acceptance. URLs are disclosure metadata and contain no credential,
personal information, secret query, or short-lived signed authority.

### 15.2 `prepare.plan` and `prepare.apply`

Plan params:

```json
{"refresh":true,"allow_network":true}
```

The target is the initialized provider-options object. Result:

```json
{
  "plan_id":"prepare-1",
  "summary":"Install the configured speech artifacts",
  "actions":[{
    "kind":"download",
    "artifact":"model:english",
    "source":"https://example.invalid/model",
    "download_bytes":104857600,
    "installed_bytes":120000000,
    "sha256":"<64-lowercase-hex>"
  }],
  "licenses":[{
    "id":"model-license",
    "name":"Model license",
    "url":"https://example.invalid/license",
    "requires_acceptance":true
  }]
}
```

Apply:

```json
{
  "plan_id":"prepare-1",
  "accepted_licenses":["model-license"],
  "operation_id":"prepare-1"
}
```

The provider refuses missing required acceptance. It downloads into a
provider-owned temporary version, verifies declared integrity, and activates
atomically. Acceptance is stored with artifact metadata, never user config.
Interrupted work leaves the prior active version usable. Success returns
`{"status":"ready","installed":["model:english"]}`.

### 15.3 `remove.plan` and `remove.apply`

```json
{"artifacts":["model:english"],"purge":false}
```

Artifacts are unique nonempty IDs previously disclosed by the provider. Purge
of all provider data is the distinct explicit request `artifacts:[]` and
`purge:true`; a provider may reject it. Planning lists exact removals and
estimated reclaimed bytes. Apply uses the same-process plan and operation ID.
It does not follow links outside the provider root or remove a leased artifact.

### 15.4 `asset.import`

Hello declares at most 16 import kinds:

```json
{
  "id":"voice",
  "name":"Voice reference",
  "media_types":["audio/wav"],
  "max_source_bytes":268435456,
  "patchable_provider_options":["voice"],
  "patchable_utterance_options":[]
}
```

Import request:

```json
{
  "kind":"voice",
  "source_path":"/absolute/user-approved/reference.wav",
  "requested_id":"my-voice",
  "consent_confirmed":true,
  "operation_id":"voice-import-1"
}
```

The source is an explicit user-approved absolute path and is strictly read-only.
The provider opens it without following a final symlink where the platform
supports that operation, validates identity and bounds before and after reading,
then copies or derives provider-owned data. It never modifies the source and
does not retain its path as runtime configuration. This is a cooperative
confused-deputy defense, not a sandbox against the trusted native provider.

Success returns an artifact ID, installed status, and optional provider-options
patch constrained like a catalog patch. Large byte-stream import may be added by
a future protocol major; v1 does not add platform-specific handle passing.

### 15.5 Progress

Mutating apply/import methods may send `operation.progress` with host-supplied
operation ID, lowercase phase, completed count, optional total not below
completed, unit `bytes`, `items`, or `unknown`, and an optional concise message.
Events are advisory and rate-limited to ten per second. Only the terminal
response determines success.

## 16. Shutdown and process termination

`session.shutdown` params are `{}`. The provider requests cancellation, stops
audio, sends any active operation's terminal `cancelled` response, releases
leases, leaves mutation recoverable, returns `{"accepted":true}`, closes stdout,
and exits zero promptly. The host then closes stdin.

EOF on provider stdin means the host disappeared. The provider cancels work,
releases resources, closes stdout, and exits without becoming orphaned. A host
may terminate a stuck child and provider-created process tree after its deadline.

Unexpected EOF, nonzero exit, framing error, schema mismatch, or audio count
mismatch invalidates the session. There is no in-process recovery. A runtime may
be restarted only under host policy; a live host surface that exposes utterance
options requires the replacement's resolved schema and digest to match exactly.

## 17. Error model

Errors contain stable `code`, concise `message`, and an optional bounded
`details` object. Required codes are:

| Code | Meaning |
| --- | --- |
| `invalid_message` | Malformed understood envelope or params |
| `unsupported_protocol` | No offered protocol major is supported |
| `unsupported_schema_profile` | No offered utterance schema profile is supported |
| `provider_mismatch` | Expected provider slug does not match |
| `invalid_state` | Method is invalid in the current state |
| `wrong_session` | Method is unavailable in this session |
| `method_not_supported` | Capability or method is not implemented |
| `invalid_provider_options` | Fixed options are unknown or invalid |
| `incomplete_provider_options` | Management needs additional fixed options |
| `invalid_utterance_options` | Per-request options do not match the resolved schema |
| `unsupported_audio_delivery` | Requested delivery was not resolved at initialization |
| `invalid_text` | Text cannot be accepted safely |
| `busy` | This process already has active work |
| `resource_busy` | Shared provider data or an artifact is locked/leased |
| `resource_missing` | Configured provider-owned data is unavailable |
| `cancelled` | Operation ended due to cancellation |
| `timeout` | Provider-owned deadline expired |
| `engine_unavailable` | Required engine or service is unavailable |
| `authentication_failed` | A configured remote service rejected authentication |
| `rate_limited` | A configured remote service rejected work due to a rate limit |
| `policy_denied` | Provider or upstream policy forbids the requested operation |
| `network_error` | An authorized network operation failed |
| `license_required` | Required acceptance was not supplied |
| `integrity_error` | Content failed verification |
| `plan_stale` | A management plan is no longer applicable |
| `output_too_large` | Result would exceed the negotiated bound |
| `synthesis_failed` | Engine failed to synthesize valid output |
| `internal` | Unexpected failure without sensitive details |

Option errors may include `details.paths`, at most 16 JSON Pointer strings of at
most 256 bytes. They name invalid fields but contain no values. Unknown error
codes are handled as generic provider failures. Frame-level errors terminate
without a control response.

## 18. Storage, concurrency, and security

Data contains durable provider artifacts, indexes, integrity records, license
records, and imported data. Cache contains reconstructible downloads, compiled
engine caches, and transient work. Neither contains user configuration or
resolved credential values.

Requirements:

- multiple provider processes may share roots and read one immutable active
  artifact version concurrently;
- management mutation uses a prompt interprocess lock; contention returns
  `resource_busy` rather than waiting indefinitely;
- activation and indexes are atomic and recoverable;
- runtime leases prevent removal of data in use, including across crashes;
- temporary/download/cache publication is process-unique or content-addressed;
- archive extraction prevents traversal, link escape, decompression bombs,
  checksum mismatch, and partial publication;
- operational metadata is versioned; incompatible schema changes require
  explicit management work;
- runtime does not mutate data, except a declared bounded reconstructible cache
  under `cache_dir`.

A provider is trusted native code with the user's privileges. Pipes provide a
stable process boundary, not a security sandbox. The host launches with an
allowlisted environment, bounds stderr, deadlines, frames, transported bytes,
decoded duration, queues, and child cleanup. The provider never logs or retains
spoken text or secrets.

Hello, initialization, health, local validation, and non-refresh catalogs are
network-free. Runtime network use is allowed only when inherent to the fixed
provider configuration and documented by the provider. Provider specifications
define URL, redirect, proxy, TLS, credential, billing, privacy, archive, source,
and license policy. A configured remote provider sends synthesis text to its
documented upstream service; its specification discloses that boundary and the
upstream retention and billing policy.

## 19. Compatibility

Protocol major 1 uses framing major 1. A provider supporting multiple protocol
majors selects the first host-offered major it implements. Product versions and
option-schema evolution are independent of the protocol major.

Within major 1, optional capability strings, methods, error codes, registered
audio pairs, and object members may be added. Receivers ignore unknown optional
members as section 6 defines. Existing required fields, state transitions,
schema profile rules, ordering, framing, and semantics do not change. An
incompatible change requires a new protocol major or schema-profile identifier.

Protocol v1 has no universal model or voice selection, `model_id`, `voice_id`,
separate delivery/format lists, or `options_schema_version` fields.

## 20. Host-neutral options and Agent Speak policy

The wire protocol calls per-request values `utterance_options`; it does not know
which caller is an agent. An agent-facing host may authorize a subset.

Agent Speak uses a simple top-level name allowlist. At `serve` startup it:

1. initializes the configured provider;
2. verifies the resolved schema and digest;
3. rejects absent or invalid allowlist names;
4. places copied property schemas beneath the optional MCP
   `speak_text.utterance_options` object;
5. rejects ungranted names and structurally oversized inputs;
6. relays values without engine-specific interpretation.

A grant covers the full current property subtree and domain advertised by the
installed provider. The allowlist is intentionally stateless across separate
serve runs. Updating trusted native provider code can change that domain, so an
incompatible agent-visible option change requires a provider SemVer-major bump.
Within one live serve run a replacement provider must return the exact startup
schema or speech fails closed.

## 21. Conformance

A conforming provider passes tests for:

- UTP1 framing with `[1]`, mixed ordered version offers, unsupported versions,
  wrong expected slug, identity, SemVer, and schema-profile negotiation;
- inspect side-effect freedom and strict runtime/partial-management options;
- schema bounds, profile keyword allowlist, annotations, canonical digest,
  empty schema, configuration-dependent resolution, and session immutability;
- unknown/invalid provider and utterance options, atomic replacement, omitted
  defaults, no persistence, and validation before side effects;
- resolved delivery-set negotiation, per-request exact selection, rejection of
  omitted/unavailable selections, and every advertised pair;
- complete/incremental ordering, counts, pre-allocation limits, backpressure,
  partial failure, and format metadata;
- repeated sequential synthesis, one-active enforcement, duplicate IDs, error
  precedence, and prompt busy responses;
- all cancellation races and no audio after an accepted cancel response;
- shutdown during idle and active work, stdin EOF, no stdout contamination, and
  redacted diagnostics;
- every advertised catalog/import/prepare/remove method, pagination, constrained
  patches, explicit refresh, plan staleness, licenses, interruption recovery,
  and read-only imports;
- concurrent runtimes, activation races, mutation contention, leases, stale
  lease recovery, cache races, and independent roots.

A conforming host passes tests for:

- direct spawn, partial I/O, framing corruption, duplicates, oversized lengths
  before allocation, stderr flood, crash, timeout, and process-tree cleanup;
- mixed known/unknown optional extensions and exact state/error handling;
- schema-profile and digest verification, allowlist projection, nested MCP
  namespace, and restart mismatch failure;
- exact delivery-set intersection, per-request selection, and actual
  result-format equality;
- missing, extra, truncated, oversized, or interleaved audio;
- raw PCM alignment and actual decoder validation for every encoded format the
  host advertises, including malformed/truncated input and decoded limits;
- cancellation races, queue bounds, partial-output failure, and no automatic
  retry after audible partial output;
- no unattended prepare, download, catalog refresh, prompt, or config patch.

Passing conformance establishes protocol behavior, not speech quality, binary
trust, upstream license compliance, or support by a particular host.

## 22. Accepted project decisions

The protocol design accepts these decisions:

1. The provider executable remains a self-contained, independently installed
   `utterpipe-*` program discovered and managed by host policy.
2. Engine-specific settings live in exactly one provider-declared lifecycle:
   fixed `provider_options` for reusable initialized state or per-request
   `utterance_options` for inexpensive variation.
3. Per-utterance controls use a provider-owned resolved schema and host-neutral
   `utterance_options`; Agent Speak layers a simple name allowlist on top.
4. Complete and incremental describe availability timing. Buffering is allowed
   in either mode, and chunking a completed result does not claim incremental
   generation.
5. Providers may relay compressed audio; no codec is universally mandatory.
   The downstream host selects an exact decodable delivery on every synthesis
   request and owns authoritative decoding validation.
6. Catalogs and artifacts are generic provider-declared resources with opaque
   IDs and user-confirmed configuration patches.
7. Protocol major 1 uses UTP1 framing and keeps product versions independent of
   protocol and provider-option schema versions.
