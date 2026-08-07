# Build your first UtterPipe provider

This is the shortest path to a useful provider. The
[protocol specification](SPEC.md) remains normative; the
[provider specification template](PROVIDER-SPEC-TEMPLATE.md) records the
engine-specific decisions that must not be left implicit.

## 1. Choose the executable identity

Pick a stable lowercase slug and ship a directly runnable executable named
`utterpipe-<slug>` (`.exe` on Windows). `protocol.hello` must report the exact
same slug and a SemVer provider version. Keep configuration in the host; do not
invent a second mutable provider config file.

## 2. Implement the minimum runtime session

A minimal provider needs these requests in order:

1. `protocol.hello` — negotiate protocol major 1 and advertise truthful
   capabilities;
2. `session.initialize` — strictly validate selection, limits, options, and an
   offered delivery/format pair;
3. `runtime.health` — report local readiness without network access or
   synthesis;
4. `synthesis.start` — generate one bounded utterance;
5. `session.shutdown` — acknowledge shutdown and exit cleanly.

The protocol reader must remain responsive while engine work runs elsewhere so
it can handle cancellation or shutdown. Return `busy` for an unrelated request
while work is active.

Catalogs, preparation, removal, voice import, and cancellation are optional.
Advertise each capability only after its complete method set exists. The
deterministic [`utterpipe-fake`](../src/fake.rs) implementation is the smallest
working state-machine reference.

## 3. Start with complete PCM16 WAV

Every provider must support `complete` delivery with
`audio/wav;codec=pcm_s16le`. Return one internally consistent, bounded PCM16
RIFF/WAVE result. Once all audio is ready, send the correlated successful
response declaring its exact metadata and byte length, immediately followed by
the one audio frame. Validate the final container before sending either.

Add incremental PCM, MP3, Ogg Opus, AAC, or FLAC only when the engine or
upstream transport genuinely produces data before completion and the provider
can obey the registered format rules. Dividing a completed result into chunks
is not incremental generation.

## 4. Keep initialization strict and quiet

Initialization must not download, accept licenses, contact a service, or mutate
`data_dir`. It may atomically materialize only a bounded, reconstructible engine
cache explicitly declared by the provider specification. Missing models or
voices return actionable typed errors.

Provider options are one startup JSON object. Reject unknown fields and invalid
combinations. If hello advertises `options_schema`, return the exact JSON Schema
Draft 2020-12 object and use a positive provider-defined
`options_schema_version` during initialization.

## 5. Run conformance

Build the UtterPipe tools and your provider, prepare any required assets through
the provider's explicit management path, then run:

```console
utterpipe-conformance \
  --provider /absolute/path/to/utterpipe-<slug> \
  --expected-provider <slug> \
  --model-id <installed-model> \
  --voice-id <installed-voice> \
  --delivery complete
```

Add `--options-json '{...}'` when the provider requires options. Use
`--data-dir` and `--cache-dir` for existing absolute roots. The conformance
runner never downloads or prepares assets.

Before release, also test malformed/duplicate JSON, frame bounds, cancellation
when advertised, EOF cleanup, repeated sequential synthesis, concurrent
provider processes sharing assets, and every advertised management capability.
