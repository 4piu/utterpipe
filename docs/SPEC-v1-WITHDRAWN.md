# UtterPipe TTS Provider Protocol v1 — Withdrawn

Status: withdrawn; retained only as historical documentation
Protocol identifier: `utterpipe.tts`
Protocol major: `1`
Framing major: `1`

Do not implement or ship this protocol. The v0.1.0 releases that implemented it
were withdrawn because universal model and voice selection fields made the
contract unsuitable for engines with different configuration models. The
current normative contract is [Protocol v2](SPEC.md).

## 1. Purpose

UtterPipe lets a TTS host execute an independently installed provider, send it
text and startup-selected voice policy, receive bounded audio bytes, and manage
provider-owned model assets without loading provider code into the host process.

This document is the normative host/provider contract. Provider repositories
define engine-specific implementation details in a separate specification.

The key words **MUST**, **MUST NOT**, **REQUIRED**, **SHOULD**, **SHOULD NOT**,
and **MAY** are normative.

## 2. Scope

Protocol v1 defines:

- provider identity and capability negotiation;
- one child process connected through inherited stdin/stdout pipes;
- inspect, runtime, and management sessions;
- strict framed JSON control messages and binary audio transfer;
- one synthesis at a time with complete or optional incremental audio delivery;
- optional cancellation;
- read-only validation and catalogs;
- two-phase preparation and removal;
- provider data/cache ownership and safety requirements;
- errors, limits, shutdown, and conformance behavior.

Protocol v1 does not define:

- audio playback or output-device selection;
- host configuration syntax;
- an online provider registry or package catalog;
- provider binary installation or update;
- model-specific synthesis controls;
- SSML;
- codecs and containers other than the explicitly registered v1 formats;
- concurrent synthesis;
- a shared provider daemon;
- remote IPC authentication;
- a sandbox for provider native code.

## 3. Roles and terms

**Host**
: The application that discovers and starts a provider, owns policy, validates
  output, and plays or otherwise consumes audio.

**Provider**
: A directly executable adapter that implements this protocol and one TTS
  engine or transport.

**Provider slug**
: The stable lowercase identifier used in the executable name and handshake.

**Runtime session**
: A long-lived, read-mostly session used for health, synthesis, cancellation,
  and shutdown.

**Management session**
: A short-lived session used for validation, catalogs, model/voice preparation,
  explicit imports, removal, and diagnostics.

**Inspect session**
: A side-effect-free identity/capability handshake. It does not initialize an
  engine or inspect provider data.

**Operational data**
: Downloaded models, voice packs, imported voice presets, indexes, license
  records, migrations, and caches. It is not user configuration.

**Complete delivery**
: The provider makes one complete, independently decodable audio result
  available after synthesis finishes.

**Incremental delivery**
: The provider makes sequential audio bytes available while synthesis is still
  running. The bytes may be raw samples or part of a self-describing encoded
  stream. This describes provider output timing, not whether either process
  uses bounded buffers.

**Prebuffer**
: A bounded amount of incremental audio a host may retain before starting the
  output device to reduce underruns. Prebuffering does not change incremental
  delivery into complete delivery.

## 4. Provider identity and executable contract

### 4.1 Slug

A provider slug MUST match:

```text
[a-z0-9][a-z0-9-]{0,62}[a-z0-9]
```

A one-character slug matching `[a-z0-9]` is also valid. Consecutive hyphens are
allowed. Slugs are case-sensitive, lowercase only, and 1–64 ASCII characters.

The conventional executable name is:

```text
utterpipe-<provider-slug>
utterpipe-<provider-slug>.exe     # Windows
```

The executable name never contains the protocol or provider product version.
Alternative implementations of the same engine SHOULD use a vendor-qualified
slug rather than impersonating an existing provider slug.

### 4.2 Required machine entry point

Every provider MUST accept exactly this machine entry point:

```text
utterpipe-<provider> protocol --stdio
```

In this mode:

- stdin and stdout MUST be opened as binary byte streams;
- stdout MUST contain protocol frames only;
- diagnostics MUST go to stderr;
- the provider MUST NOT read a settings file other than engine-owned immutable
  data needed after session initialization;
- the provider MUST NOT infer persistent paths from the current directory;
- spoken text MUST NOT appear in arguments, environment variables, diagnostics,
  process titles, or temporary filenames.

Providers SHOULD also expose human-readable `info`, `doctor`, `models`,
`voices`, and asset-management commands as applicable. Human commands are not
part of the wire contract, but MUST use the same internal operations as machine
management methods.

### 4.3 Product version

The provider reports a SemVer 2.0 product version. It is independent of the
protocol major and model versions.

## 5. Process and transport

The host starts one provider child with stdin, stdout, and stderr piped. The
host MUST spawn the selected executable directly and MUST NOT use a shell.

The byte-stream contract is identical across operating systems. Unix anonymous
pipes and Windows anonymous pipe handles are implementation details. A provider
runtime that defaults to Windows text-mode stdio MUST explicitly enable binary
mode before reading or writing protocol frames.

The host MUST drain stdout and stderr concurrently. It MUST continue draining
and discarding stderr after its diagnostic retention limit is reached so the
provider cannot deadlock on a full stderr pipe.

One provider process belongs to one host session. A runtime process remains
alive across repeated sequential synthesis requests until the host requests
shutdown, closes stdin, or terminates it after a deadline; it MUST NOT impose an
idle timeout. Inspect and management commands normally use separate short-lived
processes. Protocol v1 has no reconnect, listener, shared daemon, or unrelated
local client.

## 6. Binary framing

Every stdout and stdin message is one frame with a 12-byte header followed by
the declared payload.

| Offset | Size | Field | Value |
| --- | ---: | --- | --- |
| 0 | 4 | magic | ASCII `UTP1` |
| 4 | 1 | kind | `0x01` control, `0x02` audio |
| 5 | 1 | flags | `0x00` in v1 |
| 6 | 2 | reserved | `0x0000` in v1 |
| 8 | 4 | payload length | unsigned 32-bit big-endian integer |

The payload length excludes the 12-byte header.

Requirements:

- A reader MUST use exact-length reads and MUST NOT assume one OS read equals one
  frame.
- Unknown magic, kind, nonzero flags/reserved bytes, truncated headers,
  truncated payloads, and lengths above the applicable limit are fatal protocol
  errors.
- A control payload MUST be between 2 bytes and 1,048,576 bytes inclusive.
- An audio payload MUST be nonempty and no larger than the host-negotiated
  `max_audio_bytes` or 268,435,456 bytes, whichever is smaller.
- A receiver MUST validate the length before allocating the payload.
- EOF on a frame boundary means the peer exited. EOF within a frame is a fatal
  truncated-frame error.

### 6.1 Control payload

A control payload is one UTF-8 JSON object without a byte-order mark or trailing
non-whitespace bytes. Duplicate object keys are invalid. Protocol-defined JSON
numbers MUST be integers in the exactly representable range
`-(2^53-1)..(2^53-1)` unless a field says otherwise. Provider-defined values
inside `options` MAY be finite IEEE-754 binary64 numbers when the provider's
schema permits them; NaN and infinities are never valid JSON values.

### 6.2 Audio payload

An audio frame contains only audio bytes. It has no JSON, base64, request ID, or
internal chunk header. Because v1 permits only one active synthesis, audio
frames belong unambiguously to that request.

With complete delivery, a successful synthesis response declares the next
frame's metadata and exact byte length. One audio frame MUST immediately follow
that response. No other frame may be interleaved.

With incremental delivery, a `synthesis.audio_begin` event declares the audio
format and MUST be immediately followed by the first audio frame. Further audio
and control frames may alternate until the synthesis response terminates the
request. A single incremental audio frame MUST NOT exceed 1,048,576 bytes, and
cumulative transported audio MUST NOT exceed the negotiated `max_audio_bytes`.

For raw PCM, each frame contains consecutive interleaved little-endian signed
PCM16 samples and its length MUST be a nonzero multiple of `channels * 2`. For
an encoded stream, frame boundaries are arbitrary transport chunk boundaries:
they have no container-page, packet, codec-frame, or seek semantics. The host
MUST concatenate payloads exactly in order before or while decoding. A provider
MUST NOT delay an incremental encoded stream merely to align codec boundaries
or to accumulate the complete response.

Audio frames are provider-to-host only in v1.

## 7. Control envelope

### 7.1 Request

```json
{
  "kind": "request",
  "id": "req-1",
  "method": "runtime.health",
  "params": {}
}
```

### 7.2 Successful response

```json
{
  "kind": "response",
  "id": "req-1",
  "result": {}
}
```

### 7.3 Error response

```json
{
  "kind": "response",
  "id": "req-1",
  "error": {
    "code": "method_not_supported",
    "message": "voice import is not supported"
  }
}
```

### 7.4 Event

```json
{
  "kind": "event",
  "event": "operation.progress",
  "params": {
    "operation_id": "prepare-1",
    "phase": "download",
    "completed": 1048576,
    "total": 8388608,
    "unit": "bytes"
  }
}
```

Envelope requirements:

- Request IDs MUST match `[A-Za-z0-9._-]{1,64}` and are unique among outstanding
  requests in that direction.
- A response MUST contain exactly one of `result` or `error` and MUST repeat the
  request ID exactly.
- Events do not have request IDs. An event associated with a long operation uses
  the operation ID supplied by that operation.
- Only the host sends requests in v1. Only the provider sends responses and
  events.
- Peers MUST ignore unknown object members inside an otherwise understood
  message. They MUST reject an unknown envelope `kind`, malformed required
  members, or an unknown request method with `method_not_supported`.
- Null is not a substitute for an omitted optional field unless the field
  explicitly permits null.
- Human-facing messages MUST be concise, single-line when rendered, and contain
  no secret, spoken text, stack trace, or unrestricted filesystem path.

## 8. Session state machine

```text
spawned
  -> hello accepted
    -> inspect -> shutdown
    -> initialized runtime -> shutdown
    -> initialized management -> shutdown
  -> EOF / fatal error
```

The first request MUST be `protocol.hello`. Before it succeeds, the provider
MUST NOT access provider data, initialize an engine, make a network request, or
perform a migration.

After hello:

- an inspect session permits only `session.shutdown`;
- runtime and management sessions require exactly one successful
  `session.initialize` before their mode-specific methods;
- a second initialization is an `invalid_state` error;
- a method from the wrong session is a `wrong_session` error;
- after accepting shutdown, neither peer sends another request.

The provider MUST keep reading control frames while a runtime or management
request is outstanding. Method availability remains state-dependent:

- `synthesis.cancel` is accepted only for an active synthesis when advertised;
- `session.shutdown` is accepted after hello in every session state, including
  while synthesis or a management mutation is active;
- every other request received while an operation is active returns `busy`
  promptly rather than being queued or processed concurrently.

A blocking engine or installer therefore runs outside the protocol-reader
execution path. Shutdown during active work follows section 15: the provider
cooperatively cancels and makes mutations recoverable before responding. If it
cannot do so within host policy, the host may terminate the process.

## 9. Handshake

### 9.1 `protocol.hello`

Request:

```json
{
  "kind": "request",
  "id": "hello",
  "method": "protocol.hello",
  "params": {
    "protocol": "utterpipe.tts",
    "versions": [1],
    "expected_provider": "pocket-tts",
    "session": "runtime",
    "host": {
      "name": "example-host",
      "version": "0.1.0"
    }
  }
}
```

`versions` is ordered by host preference. `session` is `inspect`, `runtime`, or
`management`.

Successful result:

```json
{
  "protocol": "utterpipe.tts",
  "version": 1,
  "provider": {
    "slug": "pocket-tts",
    "name": "Pocket TTS provider",
    "vendor": "UtterPipe contributors",
    "version": "0.1.0"
  },
  "capabilities": {
    "synthesis": true,
    "cancellation": true,
    "model_catalog": true,
    "voice_catalog": true,
    "prepare": true,
    "remove": true,
    "voice_import": true
  },
  "delivery_modes": ["complete", "incremental"],
  "audio_formats": [
    "audio/wav;codec=pcm_s16le",
    "audio/pcm;codec=pcm_s16le",
    "audio/mpeg",
    "audio/ogg;codecs=opus",
    "audio/aac",
    "audio/flac"
  ],
  "options_schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "type": "object",
    "additionalProperties": false,
    "properties": {}
  }
}
```

Requirements:

- The provider MUST choose one offered protocol major or return
  `unsupported_protocol`.
- Every shown provider identity field, capability boolean, `delivery_modes`,
  and `audio_formats` member is required in a v1 hello result. Unknown
  additional members are ignored under the compatibility rules in section 19.
- The returned slug MUST equal `expected_provider`. A mismatch is fatal and the
  host MUST NOT initialize the session.
- `synthesis` MUST be true for a conforming TTS provider.
- Every provider MUST advertise `complete` delivery and
  `audio/wav;codec=pcm_s16le`.
- A provider MAY also advertise `incremental` delivery. If it does, it MUST
  advertise at least one compatible incremental format and emit bytes before
  synthesis finishes whenever its engine or upstream transport makes them
  available. It MUST NOT accumulate the whole result merely to divide it into
  frames afterward.
- Protocol v1 registers these exact, case-sensitive format strings and delivery
  combinations:

  | Format | Payload | Complete | Incremental | Sample metadata |
  | --- | --- | --- | --- | --- |
  | `audio/wav;codec=pcm_s16le` | self-describing PCM16 RIFF/WAVE | yes | no | required |
  | `audio/pcm;codec=pcm_s16le` | raw interleaved PCM16LE | no | yes | required |
  | `audio/mpeg` | self-describing MP3 stream | yes | yes | omitted |
  | `audio/ogg;codecs=opus` | self-describing Ogg Opus stream | yes | yes | omitted |
  | `audio/aac` | self-describing AAC stream | yes | yes | omitted |
  | `audio/flac` | self-describing FLAC stream | yes | yes | omitted |

  Unknown strings and unregistered delivery/format pairs are incompatible in
  protocol v1.
- Capability booleans are promises. A method advertised as supported MUST NOT
  later return `method_not_supported` in a valid session.
- Hello itself is side-effect-free and network-free.
- `options_schema` is the optional exact member for a provider's startup-option
  schema. When present it MUST be a JSON Schema Draft 2020-12 object, no larger
  than 262,144 encoded bytes, with no remote `$ref`. It describes the option
  schema version returned by successful initialization. Providers still MUST
  validate options themselves; hosts need not implement the schema language.

## 10. Initialization

### 10.1 `session.initialize`

Request:

```json
{
  "kind": "request",
  "id": "init",
  "method": "session.initialize",
  "params": {
    "data_dir": "/absolute/provider/data",
    "cache_dir": "/absolute/provider/cache",
    "options": {},
    "selection": {
      "model_id": "english",
      "voice_id": "alba"
    },
    "limits": {
      "max_text_code_points": 500,
      "max_audio_bytes": 268435456,
      "synthesis_timeout_ms": 120000
    },
    "accepted_delivery_modes": ["incremental", "complete"],
    "accepted_audio_formats": [
      "audio/flac",
      "audio/aac",
      "audio/ogg;codecs=opus",
      "audio/mpeg",
      "audio/pcm;codec=pcm_s16le",
      "audio/wav;codec=pcm_s16le"
    ]
  }
}
```

Successful result:

```json
{
  "ready": true,
  "delivery_mode": "incremental",
  "audio_format": "audio/pcm;codec=pcm_s16le",
  "options_schema_version": 1
}
```

Requirements:

- Paths MUST be absolute Unicode strings and MUST NOT name the same directory.
- `options` MUST be a JSON object. A host mapping from TOML MUST restrict values
  to strings, booleans, finite numbers, arrays, and tables; TOML date/time values
  are not permitted.
- Unknown or invalid provider options MUST produce `invalid_options`; they MUST
  NOT be silently ignored.
- `options` is the extensibility point for engine- or transport-specific
  controls such as speed, pitch, sampling strategy, inference steps, thread
  count, or a provider-supported output sample rate. Each provider specification
  defines exact names, units, ranges, interactions, and defaults.
- The host transports provider options and MAY use the advertised schema for
  diagnostics or UI, but it does not assign semantics to their keys. Options are
  fixed for the initialized session and cannot be overridden by
  `synthesis.start` in v1.
- An output sample-rate option is an engine policy, not an output-device
  identifier or guarantee. The provider reports the actual sample rate with
  every result, and the host remains responsible for adapting it to the active
  device. A host MUST NOT invent or inject an opaque provider option based on a
  device configuration.
- Runtime selection fields MUST be nonempty. A management provider MAY accept an
  empty model or voice only when the requested management method does not need
  it.
- The accepted arrays are ordered independently by host preference. A provider
  MUST choose one offered delivery mode and one offered audio format that form
  a registered compatible pair from section 9. A host MUST support and accept
  the pair it offers; negotiation is not a request for provider-side transcoding
  unless the provider's own specification promises that behavior.
- A successful initialization MUST return `ready: true` and a positive integer
  `options_schema_version`. This is the provider-defined version of the option
  schema used for the initialized session and, when `options_schema` was
  advertised, MUST identify that schema. Readiness failures are error responses
  rather than `ready: false` results.
- Initialization MUST NOT download, update, accept a license, contact a remote
  service, synthesize, or mutate `data_dir`.
- A provider specification MAY declare an unavoidable bounded, reconstructible
  engine cache that initialization materializes below `cache_dir`. The provider
  MUST publish it atomically and safely for concurrent instances. Other cache
  mutation belongs to explicit management operations.
- Runtime initialization MAY load already-installed model data. Missing or
  incompatible assets return `model_missing`, `voice_missing`, or
  `engine_unavailable`, with an actionable but non-secret message.
- A runtime session MUST treat provider data as read-only after initialization.

Session-specific initialization rules:

| Session or next management method | Initialized model ID | Initialized voice ID | Audio negotiation |
| --- | --- | --- | --- |
| `inspect` | no initialization occurs | no initialization occurs | no initialization occurs |
| `runtime` | required | required | selects the exact pair used for synthesis |
| `provider.validate` | required | required | compatibility pair only |
| `catalog.models` | optional | optional | compatibility pair only |
| `catalog.voices` | optional; method `model_id` is authoritative | optional | compatibility pair only |
| `prepare.plan` / `prepare.apply` | required | required when the provider prepares a selected voice | compatibility pair only |
| `remove.plan` / `remove.apply` | optional; method artifact IDs are authoritative | optional | compatibility pair only |
| `voice.import` | required when embeddings are model-specific | optional; method `requested_id` is authoritative | compatibility pair only |

A host knows the one management operation it is starting and MUST populate the
selection fields according to this table. A provider MUST accept empty strings
where the table says optional and MUST NOT reinterpret them as a default
runtime selection. Management sessions still send both accepted arrays and
select one advertised registered pair so host/provider compatibility is checked;
management methods emit no audio and the pair does not alter a later runtime
session. A host SHOULD offer complete PCM16 WAV in management sessions because
every conforming provider supports it.

## 11. Runtime methods

### 11.1 `runtime.health`

Params are `{}`. A healthy initialized runtime returns:

```json
{"status":"ready"}
```

Health MUST be local, read-only, network-free, and must not synthesize.

### 11.2 `synthesis.start`

Request params:

```json
{
  "text": "The build is complete."
}
```

The text is plain UTF-8 text. V1 has no per-call model, voice, path, URL, style,
credential, output device, arbitrary engine option, or SSML field. The provider
uses the initialized selection and options.

The host MUST enforce `max_text_code_points` before sending. The provider MUST
verify it independently. Code points mean Unicode scalar values, not bytes or
grapheme clusters. NUL is allowed as JSON text but a provider MAY reject it with
`invalid_text` if its engine cannot represent it safely.

Only one `synthesis.start` may be outstanding. Another receives `busy`.

#### 11.2.1 Complete delivery

Successful response:

```json
{
  "kind": "response",
  "id": "synth-1",
  "result": {
    "audio": {
      "format": "audio/wav;codec=pcm_s16le",
      "byte_length": 88244,
      "sample_rate_hz": 44100,
      "channels": 1
    }
  }
}
```

The provider MUST immediately write one audio frame whose payload length equals
`byte_length`. It MUST NOT emit the successful response until all audio is ready
to write. A synthesis failure produces an error response and no audio frame.

For `audio/wav;codec=pcm_s16le`, `sample_rate_hz` and `channels` are required and
the WAV container MUST:

- be RIFF/WAVE with little-endian signed 16-bit PCM;
- use one or two channels;
- use a sample rate between 8,000 and 96,000 Hz inclusive;
- contain finite, internally consistent sizes;
- fit within the negotiated byte limit.

For `audio/mpeg`, `audio/ogg;codecs=opus`, `audio/aac`, or `audio/flac`,
`sample_rate_hz` and `channels` MUST be omitted because the stream is
self-describing. The provider relays the encoded entity-body bytes without
decoding, codec parsing, or rewriting. The complete result still uses exactly
one audio frame.

The host MUST treat all metadata and payload bytes as untrusted. Its decoder
performs the one authoritative signature, container, codec, channel, sample
rate, malformed/truncated-stream, decoded-duration, and decoded-queue
validation pass. The provider still enforces its upstream transport and wire
byte limits; duplicated byte counting across the process boundary is required.

#### 11.2.2 Incremental delivery

For raw PCM, the provider first sends this event when the first samples are
ready:

```json
{
  "kind": "event",
  "event": "synthesis.audio_begin",
  "params": {
    "request_id": "synth-1",
    "format": "audio/pcm;codec=pcm_s16le",
    "sample_rate_hz": 24000,
    "channels": 1
  }
}
```

The first audio frame MUST immediately follow this event. Later audio frames
contain consecutive samples in playback order. The sample rate and channel
count are fixed for the request, use the same ranges as complete delivery, and
MUST NOT change between frames.

After the final audio frame, the provider sends the terminal response:

```json
{
  "kind": "response",
  "id": "synth-1",
  "result": {
    "audio": {
      "format": "audio/pcm;codec=pcm_s16le",
      "byte_length": 96000,
      "sample_rate_hz": 24000,
      "channels": 1,
      "frame_count": 8
    }
  }
}
```

`byte_length` is the cumulative audio payload length and `frame_count` is the
number of audio frames. Both MUST exactly match what was sent. No audio frame
may follow the terminal response.

For `audio/mpeg`, `audio/ogg;codecs=opus`, `audio/aac`, or `audio/flac`, the
corresponding begin event is:

```json
{
  "kind": "event",
  "event": "synthesis.audio_begin",
  "params": {
    "request_id": "synth-1",
    "format": "audio/ogg;codecs=opus"
  }
}
```

Its terminal `audio` object contains `format`, `byte_length`, and
`frame_count`; `sample_rate_hz` and `channels` MUST be omitted. Encoded audio
frames are arbitrary nonempty consecutive byte ranges of the one stream. The
provider's HTTP client, when applicable, removes HTTP transfer framing; it MUST
relay only entity-body bytes and MUST NOT interpret UtterPipe frames as codec
boundaries.

A host MAY retain a bounded prebuffer before opening or feeding the output
device. For encoded delivery it MUST use a bounded encoded-input queue feeding
one decoder and a separate bounded decoded-PCM queue feeding playback. A
duration-based prebuffer, including the recommended 200 ms default, is measured
from decoded samples. The host MUST validate every protocol frame, enforce the
cumulative transported-byte and deadline limits, and enforce independent
decoded-duration and queue limits. Pipe backpressure and the host's prebuffer
policy are transport/playback behavior, not delivery-mode changes.

If synthesis fails after `synthesis.audio_begin`, the provider sends a terminal
error response and no further audio. The host stops and discards queued samples;
audio already heard cannot be rolled back. The host MUST NOT automatically
retry a partially delivered synthesis because that would repeat speech.

### 11.3 `synthesis.cancel`

Available only when `cancellation` is true.

```json
{
  "request_id": "synth-1"
}
```

Result:

```json
{"accepted":true}
```

If cancellation succeeds, the original synthesis request returns `cancelled`.
For complete delivery, no audio frame is sent. For incremental delivery, the
host stops local playback as soon as cancellation is requested and drains and
discards any audio already in the pipe. The provider emits no newly generated
audio after accepting cancellation.

The provider answers the cancellation request with `{"accepted":true}`, then
sends the original request's terminal `cancelled` error when engine work has
stopped. `accepted` means cancellation was requested, not that the engine has
already stopped. If the target already completed, return
`{"accepted":false}`. A provider MUST reach a terminal response promptly.

When cancellation is unsupported or exceeds the host's grace period, the host
MAY terminate the provider process and start a fresh runtime for later work.

## 12. Read-only management methods

These methods require a management session. They MUST NOT mutate provider data.
Except where `refresh` is explicitly true, they MUST NOT use the network.

### 12.1 `provider.validate`

Params are `{}`. Result:

```json
{
  "status": "ready",
  "issues": []
}
```

`status` is `ready`, `incomplete`, or `unavailable`. Each issue contains:

```json
{
  "severity": "error",
  "code": "model_missing",
  "message": "model 'english' is not installed",
  "remediation": "run the host preparation command"
}
```

Severity is `info`, `warning`, or `error`. Validation checks local executable,
runtime, options, selection, and asset state. It does not test synthesis or a
billable/remote endpoint.

### 12.2 `catalog.models`

Available only when `model_catalog` is true.

Params:

```json
{"scope":"all","refresh":false}
```

`scope` is `installed`, `available`, or `all`. `refresh: true` is valid only in
a management session initiated by an explicit human command and MAY access the
network.

Each model descriptor contains at least:

```json
{
  "id": "english",
  "name": "Pocket TTS English",
  "version": "2.1.0",
  "status": "available",
  "languages": ["en"],
  "download_bytes": 0,
  "installed_bytes": 0,
  "license": {
    "id": "MIT",
    "url": "https://example.invalid/license",
    "requires_acceptance": false
  }
}
```

The success result wraps descriptors as:

```json
{"models":[]}
```

`status` is `embedded`, `available`, `installed`, `incomplete`, or
`incompatible`. Unknown sizes are omitted, not represented by a negative value.

### 12.3 `catalog.voices`

Available only when `voice_catalog` is true.

Params:

```json
{"model_id":"english","scope":"all","refresh":false}
```

Each voice descriptor contains at least:

```json
{
  "id": "alba",
  "name": "Alba",
  "status": "available",
  "kind": "preset",
  "languages": ["en"],
  "license": {
    "id": "provider-declared",
    "url": "https://example.invalid/voice-license",
    "requires_acceptance": false
  }
}
```

The success result wraps descriptors as:

```json
{"voices":[]}
```

`kind` is `preset`, `downloadable`, `imported`, `embedded`, or `remote`.
Providers without portable discovery set `voice_catalog` false; the host may
then use a voice manifest from its own config.

## 13. Mutating management methods

Mutating methods require a management session and an explicit host command.
They MUST NOT be available in runtime sessions.

### 13.1 Two-phase operations

Preparation and removal use plan/apply pairs. Planning returns all material
effects before mutation. Applying requires the opaque plan ID from the same live
management session. Plans are not persisted and expire when that process exits.

The provider MUST revalidate the plan immediately before mutation. If sources,
versions, checksums, selections, or installed state changed, apply returns
`plan_stale` and the host must request a new plan.

### 13.2 `prepare.plan`

Available only when `prepare` is true.

Params:

```json
{"refresh":true,"allow_network":true}
```

Result:

```json
{
  "plan_id": "prepare-1",
  "summary": "Install Pocket TTS English and voice Alba",
  "actions": [
    {
      "kind": "download",
      "artifact": "model:english",
      "source": "https://example.invalid/model",
      "download_bytes": 104857600,
      "installed_bytes": 120000000,
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    }
  ],
  "licenses": [
    {
      "id": "model-license",
      "name": "Model license",
      "url": "https://example.invalid/license",
      "requires_acceptance": true
    }
  ]
}
```

Planning MAY fetch metadata when both `refresh` and `allow_network` are true. It
MUST NOT download model/voice payloads, mutate data, or record acceptance.

URLs are disclosure metadata, not instructions for the host to download. The
provider remains responsible for secure acquisition and verification. A
disclosed URL MUST NOT contain user information, embedded credentials, secret
query values, or short-lived signed download authority; providers disclose a
stable public source or catalog page when the actual fetch URL is sensitive.

### 13.3 `prepare.apply`

```json
{
  "plan_id": "prepare-1",
  "accepted_licenses": ["model-license"],
  "operation_id": "prepare-1"
}
```

The provider MUST refuse apply when any required license ID is absent. It MUST
record acceptance with the installed artifact metadata, not in a settings file.

During apply, the provider MAY send bounded `operation.progress` events. It
MUST download to a provider-owned temporary version directory, verify declared
integrity, fsync as appropriate, and activate atomically. Interrupted work MUST
leave the previously active version usable and MUST be diagnosable/cleanable.

Success result:

```json
{
  "status": "ready",
  "installed": ["model:english", "voice:alba"]
}
```

### 13.4 `remove.plan` and `remove.apply`

Available only when `remove` is true. They use the same plan/apply rules.

`remove.plan` params name the exact logical artifacts selected by the user:

```json
{"artifacts":["model:english","voice:alba"],"purge":false}
```

`artifacts` MUST be a nonempty array of unique, nonempty logical IDs. `purge`
MUST be false for ordinary removal. A purge of all provider data is a distinct
explicit request with `artifacts: []` and `purge: true`; providers MAY reject
purge when they do not support it.

Planning MUST list exact logical artifacts and estimated reclaimed bytes:

```json
{
  "plan_id":"remove-1",
  "summary":"Remove voice Alba",
  "actions":[
    {"kind":"remove","artifact":"voice:alba","reclaimed_bytes":1048576}
  ]
}
```

`remove.apply` params are:

```json
{"plan_id":"remove-1","operation_id":"remove-1"}
```

Success returns:

```json
{"status":"ready","removed":["voice:alba"]}
```

Apply MUST NOT follow symlinks outside the provider root and MUST NOT remove an
asset currently leased by a runtime; it returns `resource_busy` without partial
removal.

### 13.5 `voice.import`

Available only when `voice_import` is true. It is an explicit management action,
never a synthesis option.

```json
{
  "source_path": "/absolute/user-approved/reference.wav",
  "requested_id": "my-voice",
  "consent_confirmed": true,
  "operation_id": "voice-import-1"
}
```

The path MUST be absolute. The provider MUST validate media, copy or derive the
needed provider-owned artifact, capture provider-required provenance metadata,
and return:

```json
{"voice_id":"my-voice","status":"installed"}
```

`voice_id` is the stable provider-owned voice ID. `status` is `installed`. The
provider MUST NOT retain the source path as a runtime parameter. A host MAY
stream an opened reference in a future protocol version; v1 deliberately keeps
large user imports out of the runtime path.

## 14. Progress events

`operation.progress` params contain:

- `operation_id`: the host-supplied ID;
- `phase`: stable lowercase token such as `resolve`, `download`, `verify`,
  `extract`, `activate`, or `cleanup`;
- `completed`: nonnegative integer;
- optional `total`: nonnegative integer not smaller than completed;
- `unit`: `bytes`, `items`, or `unknown`;
- optional concise `message`.

Events are advisory. Success is determined only by the terminal response.
Providers SHOULD rate-limit progress to at most 10 events per second.

## 15. Shutdown and process termination

### 15.1 `session.shutdown`

Params are `{}`. The provider:

1. requests cancellation of active work;
2. sends the active request's terminal `cancelled` error before the shutdown
   response, if work was active;
3. releases engine and asset leases;
4. flushes valid operational metadata;
5. returns `{"accepted":true}`;
6. closes stdout and exits with status 0 promptly.

The host closes provider stdin after receiving the response. If shutdown,
cancellation, or process exit exceeds host deadlines, the host MAY terminate
the child and its provider-created process tree.

EOF on provider stdin means the host has gone away. The provider cannot send a
response; it MUST cancel active work, leave management mutation recoverable,
release leases, close stdout, and exit promptly. It MUST NOT remain orphaned or
keep an engine/model resident.

From the host's perspective, unexpected provider EOF, nonzero exit, a frame
error, or an audio-length mismatch fails the outstanding operation and
invalidates the session. V1 has no in-process recovery; the host starts a new
provider process if policy permits.

## 16. Error model

Error objects contain a stable `code`, concise `message`, and optional bounded
`details` object. Required v1 codes are:

| Code | Meaning |
| --- | --- |
| `invalid_message` | Malformed understood envelope or params |
| `unsupported_protocol` | No offered major is supported |
| `invalid_state` | Method is invalid in the current state |
| `wrong_session` | Method is unavailable in this session mode |
| `method_not_supported` | Optional capability is not implemented |
| `invalid_options` | Provider options are unknown or invalid |
| `invalid_selection` | Model/voice combination is invalid |
| `invalid_text` | Text cannot be accepted safely |
| `busy` | This provider process already has an active operation |
| `resource_busy` | Shared provider data is locked or an artifact is leased |
| `cancelled` | Operation ended due to cancellation |
| `timeout` | Provider-owned deadline expired |
| `model_missing` | Configured model is not installed |
| `voice_missing` | Configured voice is not installed |
| `engine_unavailable` | Required runtime or service is unavailable |
| `network_error` | Explicit network operation failed |
| `license_required` | Required acceptance was not supplied |
| `integrity_error` | Downloaded or installed content failed verification |
| `plan_stale` | A management plan is no longer applicable |
| `output_too_large` | Result would exceed the negotiated bound |
| `synthesis_failed` | Engine failed to synthesize valid output |
| `internal` | Unexpected provider failure without sensitive details |

Frame-level errors cannot safely receive a control response and terminate the
session. Hosts map identity mismatch, spawn failure, deadlines, invalid audio,
and process crashes to their own errors.

## 17. Storage contract

The host supplies separate provider data and cache directories. The provider
MUST confine writes to those roots and user-approved import sources.

Data includes durable model/voice artifacts, installed indexes, checksums,
license records, schema versions, and imported presets. Cache contains
reconstructible downloads, compiled engine caches, and transient work.

Requirements:

- Multiple processes of the same provider version MUST be able to use the same
  data/cache roots concurrently. Each process still owns only one host session;
  this does not require a daemon, cross-client multiplexing, or concurrent
  synthesis inside one process.
- Multiple runtime sessions MAY read and synthesize from the same immutable
  active artifact version concurrently. A runtime MUST NOT hold the global
  mutation lock for its whole lifetime.
- Runtime sessions MUST NOT mutate data except for unavoidable bounded engine
  cache writes declared by the provider specification; such writes SHOULD use
  `cache_dir`.
- Management mutation MUST use an interprocess provider lock. A competing
  mutation returns `resource_busy` promptly rather than waiting indefinitely.
- Active artifact versions are immutable.
- Activation and installed indexes are atomic and recoverable after process or
  power failure. A runtime starting during preparation observes either the old
  complete version or the new complete version, never partial state.
- Runtime artifact leases MUST be visible across processes. Removal or an
  incompatible migration returns `resource_busy` while an affected version is
  leased. Crash-stale lease recovery MUST avoid deleting assets still used by a
  live process, including on Windows where loaded files may be locked.
- Cache downloads and compiled artifacts use content-addressed or
  process-unique temporary paths plus atomic publication; concurrent writers
  MUST NOT truncate or replace one another's files.
- Install code MUST defend against archive traversal, symlink escape, checksum
  mismatch, decompression bombs, and partial files.
- A provider MUST version and migrate its operational metadata. Migration is a
  management action, never an inspect/hello side effect. Each provider
  specification defines which operational schema versions may coexist; an
  incompatible provider-version combination fails safely without mutation.
- Neither root contains user configuration or resolved credential values.

Recommended shared defaults are outside this wire contract but use the
UtterPipe namespace in platform-appropriate per-user data/cache locations.

## 18. Security and privacy

- A provider is trusted native code running with the user's privileges unless an
  external sandbox is used. The protocol is isolation and validation, not a
  sandbox claim.
- Spoken text exists only in the framed synthesis request and engine memory. It
  MUST NOT be logged by default or retained after the request.
- stdout is protocol-only. stderr MUST be bounded/redactable by the host and
  MUST NOT contain secrets or spoken text.
- Hello, initialization, health, local validation, and non-refresh catalog calls
  MUST be network-free and mutation-free.
- Runtime network use is permitted only when inherent to the configured provider
  (for example an HTTP bridge) and MUST be documented by that provider.
- Endpoint, credentials, model, voice, and options are fixed at initialization;
  synthesis text cannot redirect the provider or select new authority.
- Hosts MUST enforce deadlines, transported frame/audio limits, decoded-duration
  and queue limits, stderr limits, exact child cleanup, and independent decoder
  validation. Encoded payload validation and decoding happen once in the host,
  not redundantly in the provider.
- For incremental delivery, hosts MUST bound both encoded and decoded queues,
  validate raw PCM frame alignment before enqueueing, and stop rather than retry
  after a partial-output failure.
- Providers MUST document environment variables they consume. They MUST ignore
  unrelated environment variables for configuration.
- Provider-specific specifications MUST define redirect, proxy, TLS, SSRF,
  archive, model-source, license, and reference-voice policies where applicable.

## 19. Compatibility and extensions

Protocol major 1 uses the framing described here. Product versions are
independent.

Within major 1:

- new optional methods, capability flags, error codes, and object members MAY be
  added;
- receivers ignore unknown members in understood objects;
- senders MUST NOT send a method unless the peer advertised its capability or
  this specification makes it required;
- existing required fields, meanings, framing, or ordering MUST NOT change.

An incompatible change requires a new protocol major. A provider may support
multiple majors and selects one offered by the host during hello.

Provider option schema versions are provider-owned. A provider specification
defines its compatibility and migration policy; changing options does not by
itself change the UtterPipe protocol major.

## 20. Conformance requirements

The protocol repository will provide a deterministic fake provider, reference
host, golden frames, and adversarial fixtures.

A conforming provider MUST pass tests for:

- exact identity/version/capability handshake;
- inspect side-effect freedom;
- option and selection rejection;
- required complete PCM WAV synthesis and byte-length agreement;
- every optional advertised format/delivery pair, including exact encoded byte
  relay, arbitrary encoded frame boundaries, cumulative counts, bounded
  backpressure, malformed/truncated payloads, partial failure, and cancellation;
- repeated sequential synthesis in one runtime process, single-active-request
  enforcement, and prompt `busy` responses for disallowed concurrent methods;
- cancellation behavior when advertised;
- responsive shutdown during runtime/management work, clean idle shutdown, and
  host-stdin EOF cleanup;
- no stdout contamination;
- applicable catalog and plan/apply promises;
- interrupted preparation recovery;
- when provider data is used: two concurrent runtimes on one active version,
  runtime during atomic activation, competing mutations, removal of a leased
  version, crash-stale lease recovery, cache/download races, and independent
  roots;
- secret/text redaction.

A conforming host MUST pass tests for:

- exact executable invocation without a shell;
- partial reads/writes;
- bad magic/kind/flags/reserved bytes;
- duplicate JSON keys, malformed envelopes, and unknown methods;
- oversized control/audio lengths before allocation;
- wrong provider identity and incompatible protocol;
- missing, extra, truncated, or interleaved audio frames;
- incremental begin/terminal ordering, forbidden or missing sample metadata,
  cumulative overflow, encoded and decoded queue bounds, underrun recovery, and
  partial-output failure;
- invalid WAV, MP3, and Ogg Opus signatures/containers/codecs/metadata, truncated
  streams, and excessive decoded duration;
- provider timeout, crash, stuck cancellation, stderr flood, and process-tree
  cleanup;
- no prepare/download/prompt during unattended runtime startup.

Passing conformance establishes protocol behavior, not synthesis quality,
upstream license compliance, binary trust, or support for a particular host.

## 21. Accepted project decisions

The project accepted these implementation defaults on 2026-08-06:

1. `UtterPipe` remains the working local namespace and executable prefix;
   public release waits for final name clearance.
2. The protocol, conformance tools, and permissive first-party providers use
   Apache-2.0 unless an engine integration requires another license.
3. Complete PCM16 WAV delivery is mandatory. Incremental PCM16 and complete or
   incremental MP3, Ogg Opus, AAC, and FLAC are optional negotiated
   capabilities in Protocol v1.
4. The first host defaults to neutral shared per-user provider data roots.

Protocol publication still requires name clearance and a passing conformance
implementation. Those are release gates, not unresolved design choices.
