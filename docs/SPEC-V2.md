# UtterPipe TTS Provider Protocol v2

Status: draft (2026-12-02), open questions resolved; not implemented
Protocol identifier: `utterpipe.tts`
Protocol major: `2`
Framing major: `2` (`UTP2`)
Utterance-options schema profile: `utterpipe.utterance-options/1` (unchanged)
Base: [SPEC.md](SPEC.md) (protocol v1)

## 1. Purpose and relationship to v1

Protocol v2 lets one provider process run several syntheses at once, and lays
the foundations that let later needs arrive as negotiated v2 extensions instead
of a third protocol major.

This document specifies only what differs from v1. Every v1 rule not changed
here applies to v2 unchanged: provider identity and the executable contract
(v1 §4), control payload encoding (v1 §5.1), envelopes (v1 §6) except where
§7 extends them, the utterance-options schema profile (v1 §9), initialization
(v1 §10) except the additions in §8, option semantics (v1 §11.2), validation
ownership (v1 §12.3), catalogs and management (v1 §14–15), storage and security
(v1 §18), and the Agent Speak policy (v1 §20). The key words have their v1
meaning.

v2 is a new protocol major because concurrency breaks two v1 invariants: v1
audio frames carry no request or stream identity (v1 §5.2), and v1 permits one
active synthesis (v1 §7, §11.2). Neither can change within major 1 (v1 §19).

## 2. Scope

### 2.1 Core

Every v2 provider and host implements the core:

- UTP2 framing with stream numbers (§4);
- typed, flow-controlled data streams (§5–6);
- requests, responses, and events in both directions, with no
  provider-to-host methods defined by the core (§7);
- negotiated extensions, including required ones (§8);
- operation slots fixed at initialization; a provider may grant one (§9);
- synthesis, cancellation, and shutdown over streams (§10–12).

The core is deliberately small. A provider that grants one synthesis slot is
about as simple to write as a v1 provider.

### 2.2 Reserved for extensions

These needs are not part of the core. The core reserves what they require so
each can be specified later as an extension (§14):

- streaming text into an active synthesis;
- host-to-provider binary upload (voice cloning, lexicons, imports);
- several outputs per request (batch synthesis, tracks or stems);
- explicit conversation or prosody context objects;
- live reconfiguration;
- provider-to-host requests (credential refresh, license prompts).

### 2.3 Out of scope

As in FUTURE-FEATURES.md §5–6, v2 does not define a shared daemon, remote IPC
or its authentication, shared-memory or GPU-buffer audio, or speech-to-speech
processing. §4.3 keeps framing transport-independent so a transport profile can
be added later without changing messages.

## 3. Terms

**Stream**
: A numbered, one-directional sequence of data frames with a declared content
  type, opened by a control message and closed by a frame flag.

**Slot**
: Permission for one operation of a class to be active. The number of slots
  per class is fixed for the session at initialization.

**Extension**
: A named, versioned addition negotiated at hello. A peer uses an extension's
  methods, events, stream types, members, or error codes only after both sides
  agreed to it.

**Required extension**
: An extension one side cannot work without. If the peer does not support it,
  the session fails at hello rather than misbehaving later.

## 4. Version negotiation and framing

### 4.1 Hello and the framing switch

The host always sends `protocol.hello` in UTP1 framing, and the provider always
answers it in UTP1 framing. A v1-only peer therefore reads the hello of a
v2-capable peer. The host sends nothing else until it has read the hello
response.

This opening exchange uses UTP1 framing in every protocol major, including
future ones: it is the one permanently readable shape. An implementation that
supports only v2 still reads and writes that one UTP1 exchange (a 12-byte
header and a JSON payload). Sending a different first frame would make a v1
provider exit on invalid magic and cost the host a failed start.

The host offers majors in preference order, for example `"versions":[2,1]`.
The provider selects the first offered major it implements (v1 §19). If it
selects 2, both sides use UTP2 for every frame after the hello response, in
both directions, including the shutdown that ends an inspect session. If it selects 1, the session is a v1 session in every respect.

The hello result for major 2 reports `"version":2` and `"framing":"UTP2"`.

### 4.2 UTP2 frame header

Every UTP2 frame has a 16-byte header followed by its payload:

| Offset | Size | Field | Value |
| --- | ---: | --- | --- |
| 0 | 4 | magic | ASCII `UTP2` |
| 4 | 1 | kind | `0x01` control, `0x02` data |
| 5 | 1 | flags | bit 0 `END`, bit 1 `ABORT`; other bits `0` |
| 6 | 2 | reserved | `0x0000` |
| 8 | 4 | stream | unsigned 32-bit big-endian stream number |
| 12 | 4 | length | unsigned 32-bit big-endian payload length |

Rules:

- a control frame has stream `0`, flags `0`, and a v1 control payload
  (v1 §5.1) of 2–1,048,576 bytes;
- a data frame has a stream number of at least `1` that is currently open in
  the sender's direction;
- `END` marks the last frame of a stream; its payload may be empty;
- `ABORT` ends a stream without completing it; its payload is empty;
- a frame never sets both `END` and `ABORT`;
- a data frame's payload is at most 1,048,576 bytes, whatever the delivery
  mode;
- invalid magic, kind, flags, reserved bytes, stream number, a length above the
  limit, or a truncated frame is fatal, as in v1.

Because every data frame is at most 1 MiB, the v1 rule for switching
allocation limits between complete and incremental delivery (v1 §5) no longer
applies. A complete result is sent as several data frames on one stream.

### 4.3 Transport

UTP2 is defined over any reliable, ordered, bidirectional byte stream. The core
transport is the v1 one: the provider's stdin and stdout pipes (v1 §5). Other
transports, such as local or remote sockets with authentication, are future
transport profiles; they would change how bytes move, not the frames.

## 5. Streams

### 5.1 Numbering and direction

Stream numbers identify one stream for the whole session and are never reused.
Each side allocates numbers for the streams it sends:

- the provider uses odd numbers (1, 3, 5, …);
- the host uses even numbers (2, 4, 6, …).

Each side allocates its numbers in increasing order. The core defines only
provider-to-host audio streams; host-to-provider streams are reserved for
extensions (§14). A host-to-provider stream sent without a negotiated extension
that defines it is fatal.

### 5.2 Opening

The sender opens a stream with a `stream.open` event before its first data
frame:

```json
{
  "kind":"event",
  "event":"stream.open",
  "params":{
    "stream":1,
    "request_id":"synth-1",
    "content":{
      "type":"audio",
      "mode":"incremental",
      "format":"audio/pcm;codec=pcm_s16le",
      "sample_rate_hz":24000,
      "channels":1
    }
  }
}
```

- `stream` is the next unused number in the sender's parity.
- `request_id` names the request the stream belongs to. A stream belongs to
  exactly one request.
- `content.type` is closed: the core defines `audio`. Extensions may register
  more (§14). An unknown type is fatal.
- For `audio`, `mode` and `format` equal the delivery pair the request
  selected. Raw PCM requires `sample_rate_hz` and `channels`; encoded formats
  omit them (v1 §8.2). For complete delivery, `byte_length` is also required:
  the full result is known before it is sent, as with a `Content-Length`.
  When the stream ends, the sum of its data-frame payload lengths equals
  `byte_length` exactly. Incremental streams carry no size: frame lengths and
  `END` delimit them, as with chunked transfer.

### 5.3 Closing and ordering

- Data frames of one stream are delivered in order. Frames of different
  streams, and control frames, may interleave in any order, except as stated
  below.
- `stream.open` precedes the stream's first data frame.
- A stream ends with exactly one `END` or `ABORT` frame. No data frame follows
  it on that stream.
- The terminal response of a request follows the `END` or `ABORT` of every
  stream the request opened.
- After a peer receives `ABORT`, it discards the stream's partial content; the
  owning request's terminal response explains why.

## 6. Flow control

Every stream has a credit window: the number of payload bytes the sender may
still send on it. Control frames are never flow-controlled, so credit and
cancellation always get through.

- Runtime initialization sets `initial_stream_window_bytes` (§8.2). Every new
  stream starts with that credit.
- The receiver grants more with a `stream.credit` event:

  ```json
  {"kind":"event","event":"stream.credit","params":{"stream":1,"bytes":262144}}
  ```

- Credit accumulates. `bytes` is 1 to 16,777,216. A grant for a stream that has
  ended is ignored.
- A sender that has no credit waits. Sending more payload than granted is
  fatal.
- Total credit granted for one stream need not exceed the request's
  `max_audio_bytes`.

The host grants credit as audio enters its own bounded queue, not as it is
played, and SHOULD top a stream up once about half its credit is used, so the
provider rarely waits. The host may grant any stream more than the initial
window at any time; the initial window is only each stream's starting credit.
The provider never chooses the window: it protects the host's memory.

A host that stops granting stalls only that stream; other streams continue. A
provider's synthesis deadline (`synthesis_timeout_ms`) does not count time
spent waiting for credit. A host that no longer wants a stalled stream cancels
its request.

## 7. Messages in both directions

v1 lets only the host send requests (v1 §6). In v2 either side may send
requests, responses, and events:

- request IDs are unique among outstanding requests in the sender's direction,
  as in v1; the two directions are independent ID spaces;
- the core defines host-to-provider methods only (the v1 set, plus §10–11);
- `stream.open` and `stream.credit` (§5–6) are sent by whichever side sends or
  receives the stream; in the core the provider opens audio streams and the
  host grants their credit. The other v1 events stay provider-sent;
- a provider sends a request only when a negotiated extension defines it;
- a receiver answers an unknown method with `method_not_supported`, as in v1,
  in either direction.

## 8. Handshake and initialization changes

### 8.1 Extensions in `protocol.hello`

The host's hello params add an optional `extensions` list:

```json
"extensions":[
  {"name":"utterpipe.text-stream","versions":[1],"required":false},
  {"name":"x-example.lexicon","versions":[2,1],"required":true}
]
```

The provider's hello result adds two members:

```json
"extensions":[{"name":"utterpipe.text-stream","version":1}],
"required_extensions":[]
```

Rules:

- `versions` are ordered by preference; the provider selects the first it
  implements, as for protocol majors;
- `extensions` in the result lists only offered extensions the provider
  accepts; the session uses exactly these;
- if the host marked an extension `required` and the provider does not accept
  it, the provider returns `unsupported_extension` with the name in `details`;
- `required_extensions` names extensions the provider cannot work without. If
  the host did not offer one of them, the provider returns
  `unsupported_extension` instead of a result;
- names are `utterpipe.<name>` for extensions registered by this specification
  and `x-<vendor>.<name>` for private ones. Private extensions are never
  required by a conforming generic host;
- an extension may add methods, events, stream content types, object members,
  and error codes, all usable only in sessions that negotiated it;
- v1's rule that receivers ignore unknown optional members (v1 §6) still
  applies to members that change no behavior.

Hello for v2 also reports the provider's upper bound on slots:

```json
"max_slots":{"synthesis":4}
```

This is advisory: the actual grant depends on fixed options and is made at
initialization (§9). Hello stays side-effect-free and network-free.

### 8.2 Runtime `session.initialize`

The request adds:

```json
"slots":{"synthesis":2},
"initial_stream_window_bytes":262144
```

The result adds:

```json
"slots":{"synthesis":2}
```

- `slots` in the request is the host's wish per operation class; omitted
  classes mean 1.
- The provider grants, per class, a number from 1 to the requested value. It
  may grant fewer than requested, for example when the configured model is too
  large for several at once. It never grants more.
- The grant is fixed for the session.
- `initial_stream_window_bytes` is 65,536 to 16,777,216. Omitted means
  262,144.

Management initialization (v1 §10.2) adds the same `slots` request and grant,
for the class `management`: the host asks, the provider grants 1 up to the
requested value, fixed for the session. Hello's `max_slots` may include
`management`.

## 9. Slots

- Each active operation holds one slot of its class from acceptance until its
  terminal response is written.
- Runtime sessions have the class `synthesis`; management sessions have the
  class `management`. `management` covers every management-session operation,
  present and future (validate, catalogs, prepare, remove, import, and new
  setup methods).
- A class exists only in its own session type, or when a negotiated extension
  defines it. An extension adding a runtime operation makes it slot-free, counts
  it against `synthesis`, or defines its own class.
- Requesting a class that does not exist in the session returns
  `invalid_message` at initialization. The grant lists every class that exists
  in the session, so the host never assumes a default.
- Health, cancellation, shutdown, and flow-control events hold no slot.
- Granting several `management` slots never lets mutations overlap: mutating
  operations still take the interprocess lock (v1 §18), so a second mutation
  returns `resource_busy` while one is running, in this process or another.
  Reads run alongside a mutation safely because activation is atomic and
  runtimes hold leases (v1 §18).
- When every slot of a class is held, a new operation of that class receives
  `busy` promptly. The host keeps its own queue for the overflow.
- Error precedence is v1's (v1 §7), with `busy` meaning "no free slot of this
  class".

Concurrent operations are independent:

- one request's options never affect another;
- cancelling one request affects only that request;
- one request's failure fails only that request. If the engine itself becomes
  unusable, the provider may fail every active request with
  `engine_unavailable`.

How a provider fills its slots is its own choice: native engine concurrency,
threads sharing one loaded model, batching, or separate engine instances. A
provider whose work can run on threads within its one process needs no other
processes; separate engine instances are for engines that cannot share state.
The data lock protects files, not the provider's code: a provider grants more
than one slot of a class only when its own code for that class is safe to run
concurrently. The
provider specification documents it, along with what each slot costs. Requests
have no ordering guarantee among themselves, but a provider does not starve an
accepted request.

## 10. Synthesis

`synthesis.start` params are unchanged (v1 §11.2). What changes is how audio
arrives: every synthesis that produces audio opens exactly one audio stream
(§5.2), sends its audio as data frames on it, and ends it with `END`.

- **Complete delivery:** the provider waits until the full result is ready,
  opens the stream with `byte_length`, and sends the result in one or more
  data frames.
- **Incremental delivery:** the provider opens the stream when the first bytes
  are ready and sends audio as it is generated. `synthesis.audio_begin`
  (v1 §12.2) is replaced by `stream.open`.

After the stream's `END`, the provider sends the terminal response. It
reports the request's outcome, not its size: the frame lengths, `END`, and for
complete delivery the announced `byte_length` already delimit and check the
audio (§4.2, §5.2).

```json
{"audio":{"stream":1}}
```

The response closes the request ID, releases the slot, and leaves room for
later per-request results that are not audio. Unlike v1 (v1 §12), it carries no
`byte_length` or `frame_count`: v1 needed them because its final response was
the only end-of-audio signal.

A failure after the stream opened ends it with `ABORT`, followed by the error
response. A failure before it opened is just the error response.

The core opens at most one stream per synthesis. Several outputs per request
are an extension (§14).

## 11. Cancellation

`synthesis.cancel` keeps its v1 params, results, and race rule (v1 §13), now
per request. If cancellation is accepted, the provider writes, in this order:

1. `ABORT` on the request's stream, if one is open;
2. the cancel response `{"accepted":true}`;
3. the original request's terminal `cancelled` response.

Other active requests continue unaffected. A cancellation the provider does not
finish within host grace still lets the host terminate the process, which ends
every active request; the host should only do this when nothing else is
active or when it accepts losing them.

## 12. Shutdown

`session.shutdown` cancels every active operation as in §11, ending each with
`ABORT` and `cancelled`, before its own `{"accepted":true}` response. stdin EOF
and process termination are as in v1 §16.

## 13. Errors

v2 adds one code:

| Code | Meaning |
| --- | --- |
| `unsupported_extension` | A required extension is not supported by the peer |

`busy` now means that no slot of the operation's class is free. Stream
violations (an unopened, closed, or wrong-parity stream; data beyond credit;
`END` and `ABORT` together; a missing `byte_length`; a complete stream whose
payload total differs from its `byte_length`)
are frame-level errors: fatal, without a control response, as in v1 §17.

## 14. Extensions reserved by this specification

These names are reserved for registered extensions. None is specified yet;
each will be specified in full, with conformance tests, before any
implementation advertises it.

| Extension | Purpose | Uses |
| --- | --- | --- |
| `utterpipe.text-stream` | Stream text into an active synthesis, with commit and abort | Host-to-provider stream, `content.type` `text` |
| `utterpipe.upload` | Host-to-provider binary data for imports, voice cloning, lexicons | Host-to-provider stream, `content.type` `binary` |
| `utterpipe.multi-output` | Several outputs per request: batch synthesis, tracks or stems | Several provider streams per request, with output descriptors |
| `utterpipe.context` | Conversation or prosody context objects with create, reset, and expiry | New methods; context IDs in `synthesis.start` |
| `utterpipe.reconfigure` | Change fixed options without restarting | A reconfiguration transaction; schema digest change rules |
| `utterpipe.host-requests` | Provider-to-host requests, such as credential refresh | Provider-sent requests (§7) |

Transport profiles (§4.3), such as sockets or remote access with
authentication, are not extensions: they are separate profiles of the same
frames.

## 15. Coexistence with v1

- **v1 provider, v2-capable host:** the host offers `[2,1]`, the provider
  selects 1, and the session is v1. The host queues locally as it does today.
- **v2 provider, v1 host:** the host offers `[1]`, the provider selects 1, and
  serves it with one synthesis slot and UTP1 framing.
- **Both v2:** the session is v2.

A provider can implement both majors around one engine core: a v1 session is a
v2 session with one synthesis slot, UTP1 framing, a single complete audio frame
instead of a complete stream, and `synthesis.audio_begin` instead of
`stream.open`. Hosts should keep offering 1 after 2 while any installed
provider implements only v1.

## 16. Conformance additions

A conforming v2 provider passes the v1 provider tests (v1 §21) that remain
applicable, plus:

- hello in UTP1 and the switch to UTP2 after it, for offers `[2,1]`, `[1,2]`,
  `[2]`, and `[1]`;
- header validation: kind, flags, reserved bytes, stream parity, unopened and
  ended streams, oversized lengths before allocation;
- extension negotiation: preference order, optional and required in both
  directions, `unsupported_extension`, no use of unnegotiated extensions;
- slot grants from 1 up to the requested value, `busy` exactly when the class
  is full, and release on every terminal path;
- concurrent syntheses with interleaved streams, independent options,
  independent failure, and no starvation;
- complete and incremental delivery as streams, complete payload totals equal
  to the announced `byte_length`, terminal response after `END`;
- credit: initial window, grants, stalling one stream without stalling others,
  and fatal overrun;
- cancellation races per request while others are active, and `ABORT`
  ordering;
- shutdown and stdin EOF with several active requests.

A conforming v2 host passes the applicable v1 host tests, plus:

- both majors against v1 and v2 providers;
- demultiplexing interleaved streams and rejecting every stream violation;
- granting credit as audio is consumed, and stalling only the slow stream;
- respecting the granted slot count and queueing overflow locally;
- per-request cancellation with others active.

## 17. Decisions on the draft's open questions

1. ~~**Default window.**~~ Decided (2026-12-02): bytes, not time; default
   262,144 (about 5.5 s of 24 kHz mono PCM16, 1.4 s of 48 kHz stereo PCM16,
   16 s of 128 kbps MP3, 87 s of 24 kbps Opus); the host sets 65,536–16,777,216
   per session and may grant any stream more at any time.
2. ~~**Management slots.**~~ Decided (2026-12-02): negotiated like synthesis
   (option B). A thread-capable provider can browse a catalog during a
   download in one process; mutations still serialize through the lock.
3. ~~**Complete-delivery metadata.**~~ Decided (2026-12-02): the size is
   announced once, at `stream.open`, for complete delivery only, and checked
   against the frames at `END`. The terminal response reports the outcome
   without counts; frame lengths and `END` delimit every stream.
4. ~~**Slot classes.**~~ Decided (2026-12-02): two classes, `synthesis` and
   `management`; health, cancellation, shutdown, and stream events stay
   slot-free so a liveness check is answered when every slot is busy;
   extension-defined classes follow the three rules in §9.
5. ~~**Hello framing.**~~ Decided (2026-12-02): the opening exchange is UTP1
   in every protocol major, now and later (§4.1); a UTP2-first or neutral
   preamble would make v1 providers fail their first start.
