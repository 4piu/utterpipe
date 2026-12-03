# Future Features and Protocol Impact Register

Status: living, non-normative planning register

This document collects features that are planned, explicitly deferred, implied
by current projects, or plausibly useful to another UtterPipe host. Its purpose
is to prevent a product idea from being mistaken for a protocol requirement—or
forgotten until the protocol is difficult to change.

The normative contract remains [Protocol v1](SPEC.md). A row marked as an
extension is not implemented or promised merely because it appears here.

The initial inventory audited Agent Speak's deferred roadmap, implementation
and product notes, the third-party TTS decision record, UtterPipe distribution
design, all three provider specifications, and omissions explicitly stated by
Protocol v1.

## Impact labels

| Label | Meaning |
| --- | --- |
| **Covered** | Protocol v1 already supports the feature without a wire change |
| **Host only** | Agent Speak or another downstream host owns it; UtterPipe must not absorb it |
| **Provider only** | An engine provider can implement it behind existing options or management |
| **V1 extension** | A future optional method, capability, field, schema profile, or registered audio pair can add it compatibly |
| **V2 / separate** | It conflicts with v1 framing, directionality, initialization, or session semantics |

The default rule is to implement a feature at the highest owning layer. A
feature is standardized in UtterPipe only when two or more independent hosts or
providers need interoperable behavior that opaque provider options cannot
provide.

## 1. TTS capabilities already covered by v1

| Feature | V1 mechanism | Notes |
| --- | --- | --- |
| More local or remote TTS engines | Provider executable and `provider_options` | Kokoro, Piper, sherpa-onnx, KittenTTS, Chatterbox, Qwen, CosyVoice, and future engines need provider repositories, not core changes |
| Engine-specific model, voice, language, style, tone, pitch, speed, seed, sampling, threads, GPU, and sample-rate settings | Fixed provider options or per-request utterance options | Each provider assigns one lifecycle according to resource and reinitialization cost |
| Agent-controlled tone, style, speed, pitch, or a safe model/voice choice | Resolved `utterance_options` schema | Resource choices must be a closed ready-to-use set; Agent Speak applies its separate allowlist |
| Different controls for different configured models | Schema resolved after runtime initialization | The provider exposes only controls valid for the initialized configuration |
| Complete and genuinely incremental generation | Exact audio-delivery pairs | Buffering is allowed; post-generation chunking is not incremental generation |
| Compressed audio for bandwidth-sensitive use | MP3, Ogg Opus, ADTS AAC, and FLAC pairs | A relay provider need not decode; the downstream host owns decoding validation |
| Additional codecs or containers | Registered audio pair | Adding a pair is a compatible v1 registry/specification update, not a new protocol major |
| Automatic or remote catalog refresh | `catalog.items` with explicit `refresh:true` | Never happens during unattended runtime initialization |
| Model, voice, language pack, or other selectable catalogs | Generic provider-declared catalogs | `models` and `voices` are ordinary catalog IDs, not protocol concepts |
| Selecting a catalog item without host knowledge of option keys | User-confirmed fixed or utterance option patch | Patch keys and target scopes are constrained by the catalog descriptor |
| Model/voice download, update, licenses, integrity, and progress | `prepare.plan` / `prepare.apply` | Update is another newly resolved plan; the provider owns acquisition |
| Removal, purge, and garbage collection | `remove.plan` / `remove.apply` | Internal opportunistic cache cleanup remains provider-only |
| Voice reference, lexicon, or another file-based import | Generic `asset.import` kind | V1 passes a user-approved read-only path; byte streaming is a separate future item |
| Shared assets across hosts and parallel provider processes | Neutral data roots, immutable versions, leases, and locks | One provider process still owns one host session |
| Warm reusable engine instance | Long-lived runtime process | It lives and dies with the host session and handles sequential utterances |
| Saving, replaying, routing, resampling, or playing generated audio | Host consumes request-selected bytes | The provider never receives an output device or playback gain |
| Provider-specific API keys or endpoints | Fixed provider options, with secret properties marked `writeOnly` | Secret persistence and references are host policy; values never become utterance options |
| Explicit offline operation | Provider specification plus network-free lifecycle rules | Runtime may be remote only when the configured provider documents it |
| Multiple Agent Speak profiles using the same provider | Separate host/provider processes and shared read-only artifacts | No registration database or shared daemon is required |
| Parallel synthesis when a host truly needs it | Multiple v1 provider processes | Shared immutable artifacts are safe; one process deliberately remains sequential |

## 2. Agent Speak roadmap that does not belong in UtterPipe

These features operate after audio leaves a provider, before text reaches one,
or outside TTS entirely.

| Deferred feature | Owner | Why no UtterPipe change is needed |
| --- | --- | --- |
| Product-success and unwanted-audio metrics | Agent Speak product evaluation | They measure whether and when tools help; they do not change provider synthesis |
| Reconsidering separate MCP tools versus a union tool | Agent Speak MCP API | Provider synthesis is unchanged |
| Large audio-cue discovery through MCP resources | Agent Speak MCP API | Audio cues are host playback policy, not provider catalogs |
| Bundled audio cues | Agent Speak packaging | They are ordinary host audio assets |
| Atomic config hot reload and MCP tool-list notifications | Agent Speak | Restarting a provider and rebuilding the projected tool schema preserves v1 immutability |
| Playback status and lifecycle history | Agent Speak playback actor | Provider completion and audible playback completion are intentionally different |
| Waiting for playback start/completion | Agent Speak MCP API | The provider cannot observe the output device |
| Cancelling active or queued playback | Agent Speak playback actor | `synthesis.cancel` only stops generation; host cancellation also stops queued/decoded audio |
| Human acknowledgement | Agent Speak/UI integration | It requires a user interaction identity, not TTS-provider behavior |
| `replace_all` and `reject_if_busy` queue modes | Agent Speak playback policy | Provider processes still synthesize sequentially as requested |
| Quiet hours, global mute, and emergency stop | Agent Speak/user controls | These must remain outside agent- or provider-controlled options |
| Per-task, per-client, or per-agent grants and rate limits | MCP transport and Agent Speak policy | They require trustworthy caller identity unavailable to UtterPipe |
| Narrower per-user ranges for an allowlisted utterance option | Agent Speak schema projection | The host can project a stricter subtree and validate it before relay; the provider still validates against its wider resolved schema |
| Binding an agent grant to a provider version or property digest | Agent Speak configuration policy | V1 already supplies identity, SemVer, schema, and digest; the accepted default remains a stateless name allowlist |
| History retention, rotation, and spoken-text retention | Agent Speak | Providers never own host history |
| Text content rules for URLs, code, secrets, or multiline output | Agent Speak preflight | The host rejects text before any provider request |
| Live output-device availability | Agent Speak capabilities | Providers never see device identifiers |
| Moving Windows system synthesis off the playback actor | Agent Speak system backend | It does not change external-provider IPC |
| macOS/Linux clean-machine and device acceptance | Agent Speak release testing | Platform completion rather than protocol work |
| Inline audio and audio generated by another tool | Agent Speak media input | These inputs bypass TTS providers and need separate permissions |
| HTTPS and live/long-lived audio sources | Agent Speak media input | Network-media SSRF and streaming policy is not provider synthesis policy |
| Seek, pause, resume, loop, mixing, and overlapping playback | Agent Speak playback actor | They operate on decoded output; provider generation may already be complete |
| Recording | Separate capture product/security proposal | Microphone authority must never be inferred from playback or TTS permission |
| Shared local Agent Speak daemon | Agent Speak service architecture | It coordinates MCP clients and the playback queue, not provider engines |
| Receiver transport, pairing, and remote-to-local playback | Separate Agent Speak receiver protocol | UtterPipe providers generate bytes and do not select the machine that plays them |
| VS Code extension, Remote SSH/WSL/container bridge, GUI, and preview UI | Wrapper/extension repository | The wrapper launches Agent Speak and provider processes through existing contracts |
| MCP registry/MCPB packaging and provider executable installation | Distribution layer | UtterPipe intentionally does not install or register executable code |
| Provider release index and signed downloads | Wrapper/package manager | Runtime discovery remains stateless |
| OS keychain or secret-reference support | Agent Speak or another host | The host resolves a reference and sends the in-memory value as a fixed write-only provider option |
| Multi-provider routing or fallback by language, availability, quality, or cost | Agent Speak or another host | A host may own several configured v1 runtimes; failover after partial audio or a billable request must never be implicit |
| Mobile push, messaging, and other notification channels | Separate channel adapters | Audio playback remains usable without them |
| Detecting a terminal blocked for user input | Host/orchestrator integration | It decides when to call Agent Speak, not how speech is synthesized |

## 3. Provider features that fit existing v1 without standardization

| Feature | Existing mechanism | Standardize only if… |
| --- | --- | --- |
| Model conversion, quantization, compilation, and engine caches | Explicit prepare actions and provider storage | Multiple hosts need to interpret rather than merely display a result |
| CPU/GPU choice, thread count, memory mode, quality/latency tradeoff | Fixed provider options | Cross-provider scheduling becomes a real host feature |
| Tone, emotion, pronunciation strength, guidance, temperature, and seed | Fixed or safe utterance options | A common meaning and unit exists across several engines |
| Voice manifests for APIs without discovery | Provider options or a provider-owned local catalog | A portable upstream catalog API emerges |
| Retry, connection pooling, upstream idempotency, and resumable downloads | Provider implementation | A host must coordinate retries across provider restarts |
| Provider-side cost ceiling, organization/project, and endpoint policy | Fixed provider options | Hosts need portable cross-provider budgeting |
| Platform-default storage roots and interactive TTY consent for direct provider commands | Provider CLI using shared internals; hosts and the protocol still pass explicit roots and acknowledgements | More than local human CLI convenience is required |
| Engine-specific download mirrors and offline archives | Prepare/import implementation | Hosts must select mirrors generically |
| Cache eviction and old-version cleanup | Provider storage policy or explicit removal | Hosts need quota arbitration across providers |
| Voice preview | Temporary runtime using a user-confirmed catalog patch | A cheaper non-synthesis preview primitive exists across engines |
| Artifact backup/export | Provider direct CLI | Generic host-managed export would need new external write authority or a non-audio binary transfer contract |

A separate downstream `utterpipe-cli` remains a useful host idea for scripted
synthesis, saving, playback, catalog inspection, and provider debugging.
Protocol v1 already supports it. Before creating that tool, extract or design a
shared generic client so it does not copy Agent Speak's process, framing,
cancellation, and redaction logic. A first slice should synthesize to a bounded
file or standard output; platform playback can follow without entering the
provider contract.

## 4. Useful candidates for compatible v1 extensions

These features could benefit multiple hosts or providers. None is required for
the v1 implementation. Each can be added compatibly through
the existing unknown-member, optional-method, capability-string, schema-profile,
or audio-pair rules.

| Candidate | Use | Likely compatible shape | Add when… |
| --- | --- | --- | --- |
| Resolved session capabilities and effective limits | A model/configuration may enable extra methods or impose tighter limits | A new meta-capability plus optional `session_capabilities` and `effective_limits` initialization fields; existing hello promises are never withdrawn | A real provider cannot remain useful with conservative static hello capabilities |
| Synthesis estimate/quote | Show predicted duration, latency, token/character usage, or maximum charge before a remote call | Optional `synthesis.estimate` management/runtime method and capability | At least two billable providers can return meaningful estimates |
| Actual usage and cost metadata | Let non-playback hosts account for billable synthesis | Optional bounded `usage` object in terminal synthesis result | Units, currency handling, privacy, and trust semantics are agreed |
| Authentication, quota, and remote connectivity probe | Diagnose an endpoint without making `runtime.health` networked or billable | Explicit management `provider.probe` method | Providers share a safe, non-synthesis probe contract |
| Word/phoneme timings, sentence boundaries, and visemes | Captions, avatars, highlighting, and synchronized UI | Requested metadata plus bounded result arrays or incremental events | A host and provider pair demonstrate a concrete format and size policy |
| Synthesis progress and time-to-first-audio estimate | Better long-form UI and timeout decisions | Optional events declared by a capability | Engines expose meaningful progress rather than invented percentages |
| Large-catalog search, filtering, sorting, and locale | Avoid paging through thousands of voices/models | Catalog descriptor feature flags plus defined query params | Real catalog-size testing shows pagination alone is insufficient |
| Catalog snapshot/invalidation metadata | Keep multi-page results consistent while upstream data changes | Optional snapshot revision/expiry members | A provider has mutable remote catalogs requiring it |
| Runtime resource requirements | Show RAM, VRAM, disk, CPU features, and expected cold-start cost | Bounded fields on catalog items and prepare plans | Cross-provider setup UI needs portable units |
| Management-operation cancellation without terminating the process | Stop a download/import while retaining the management session | Generic `operation.cancel` method and capability | Process shutdown plus a fresh plan is observably inadequate |
| Provider warmup and resource telemetry | Preload engines or show current memory/readiness | Optional `runtime.warmup` / `runtime.status` methods | Initialization and `runtime.health` cannot represent a real use case |
| Determinism and cacheability metadata | Permit privacy-aware host synthesis caches or reproducible files | Optional result metadata and a provider-declared determinism capability | More than one host implements caching and invalidation rules are understood |
| Audio provenance, watermark, or generation disclosure | Preserve engine-declared provenance when saving or distributing speech | Optional bounded result metadata | A portable standard and verification behavior exist across engines |
| Structured diagnostics/support bundle | Give users portable redacted troubleshooting data | Optional bounded management result | A safe cross-provider schema can exclude secrets, text, and sensitive paths |
| SSML or another markup language | Pauses, pronunciation, and emphasis beyond plain text | New optional synthesis method with an exact registered input media type | Engines and hosts agree on a strict supported subset; plain `synthesis.start` remains unchanged |
| Structured multi-segment/dialogue synthesis | One coherent file with speaker/style changes and controlled pauses | New optional method returning one audio stream | Repeated ordinary requests cannot preserve needed prosody or timing |
| Long-form document synthesis | Preserve prosody across chunks while bounding memory and retries | New optional segmented method or provider-owned document mode | Ordinary bounded requests plus host chunking produce unacceptable results |
| Temporary pronunciation/lexicon data | Per-request pronunciation without a persistent imported asset | A new bounded schema profile or optional synthesis method | The 64 KiB utterance-options bound is insufficient for a demonstrated workflow |
| More expressive utterance schemas | Tuples, discriminated unions, or other composition currently forbidden by profile 1 | Negotiate a new `utterpipe.utterance-options/N` profile | A real engine needs it and projection remains mechanically safe |
| Additional audio formats or PCM sample types | Support a codec/format without transcoding | Register another exact audio delivery pair | A provider and host implementation plus validation rules exist |

### V1 extension rule

Do not reserve empty fields or speculative capability names. When one of these
features is selected, define its complete semantics and adversarial tests in one
compatible specification patch before implementations advertise it. Old peers
will ignore unknown optional members or decline an unadvertised method/profile.

## 5. Features requiring v2 or a separate protocol

These ideas conflict with an explicit v1 invariant. They should not be smuggled
into opaque options or private frame conventions.

[SPEC-V2.md](SPEC-V2.md) (draft) specifies concurrency and reserves
extension names for streaming text input, uploads, several outputs per
request, context objects, reconfiguration, and provider-to-host requests
(SPEC-V2 §14).

| Feature | Conflicting v1 invariant | Likely future boundary |
| --- | --- | --- |
| Streaming text/token input while synthesis is active | Only cancellation and shutdown are accepted alongside active work; synthesis text is one bounded request | V2 request-stream protocol with flow control and commit/abort semantics |
| Concurrent synthesis in one provider process | Audio frames have no stream/request ID and v1 permits one active synthesis | Drafted in [SPEC-V2.md](SPEC-V2.md): UTP2 streams, credit, and negotiated slots |
| Batch synthesis returning several independent audio results | One request maps to one uncorrelated audio stream | V2 correlated outputs, or multiple v1 provider processes today |
| Multiple audio tracks or stems | One selected format and one sequential stream | V2 track descriptors and correlation |
| Host-to-provider binary upload for voice cloning, large lexicons, or imports | Audio frames are provider-to-host only; control frames are bounded JSON | V2 bidirectional typed binary streams, or v1 read-only paths today |
| Cross-platform opened-handle transfer | V1 intentionally uses portable stdio and paths | Platform transport extension or V2 capability with fallback |
| Live provider reconfiguration or schema changes | Initialization occurs exactly once and the resolved utterance schema is immutable | V2 reconfiguration transaction, or restart a v1 process today |
| Stateful conversation/prosody context changed by each request | V1 utterance options never persist into later requests | V2 explicit context objects with create/reset/expiry semantics |
| Shared provider daemon with reconnect/multiple unrelated clients | One provider process belongs to one inherited-pipe host session | Separate authenticated daemon protocol; keep a v1 stdio adapter if useful |
| Remote UtterPipe IPC | V1 has inherited local pipes and no transport authentication | Separate authenticated transport profile or future protocol major |
| Provider-to-host subrequests, credential refresh, or interactive license prompts | Only the host sends requests; runtime is unattended and non-prompting | Prefer host-managed restart/configuration; otherwise V2 bidirectional RPC |
| Full-duplex speech-to-speech or voice conversion | UtterPipe accepts text and emits audio; it grants no capture authority | A separate media-processing protocol with explicit microphone/input consent |
| Zero-copy shared memory or GPU-buffer audio | V1 uses portable framed byte streams | Optional platform transport in a future major only after profiling proves need |

## 6. Items deliberately outside the project boundary

The following are not merely deferred protocol features:

- dynamic-library plugins loaded into the host;
- arbitrary shell-command provider templates;
- agent-driven provider installation, updates, downloads, or license acceptance;
- output-device control, system master volume, or playback gain in a provider;
- microphone access inferred from speech-output permission;
- a provider registry contacted during runtime discovery;
- treating the provider process boundary as a native-code sandbox.

Reconsidering one of these requires a new security and product decision, not a
small wire extension.

## 7. Review checkpoints

Review this register:

1. before declaring Protocol v1 implementation-complete;
2. when a second independent host adopts UtterPipe;
3. when two providers independently need the same opaque option or metadata;
4. before adding a new schema profile, audio pair, capability, or management
   method; and
5. before beginning any v2 or remote/daemon design.

At each review, move implemented behavior into the normative specification or
the owning product documentation. Keep rejected ideas with their rationale so
they are not repeatedly rediscovered.
