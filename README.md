# UtterPipe

UtterPipe is a host-neutral process protocol connecting text-to-speech
applications to independently installed TTS providers. It uses framed JSON
control messages and bounded binary audio over inherited stdio pipes; it does
not load provider code into a host process.

This repository contains:

- [Protocol v1](docs/SPEC.md) defines the normative process and wire contract.
- [Protocol v2](docs/SPEC-V2.md) adds concurrent synthesis: several audio
  streams at once, each with its own flow control.
- [Protocol design rationale](docs/DESIGN.md) records the settled host/provider
  boundaries behind the contract.
- [Build your first provider](docs/PROVIDER-GUIDE.md) gives the shortest
  implementation and conformance path.
- [Provider specification template](docs/PROVIDER-SPEC-TEMPLATE.md) defines the
  decisions every provider repository must make explicitly.
- [Distribution and wrapper design](docs/DISTRIBUTION.md) records how standalone
  hosts and providers fit into future editor and MCP-registry packaging.
- [Future features and protocol impact](docs/FUTURE-FEATURES.md) tracks deferred
  ideas and identifies which layer or future protocol change would own them.
- the `utterpipe` Rust library, with framing, strict envelopes and shared wire
  types, PCM16 WAV validation, host synthesis sequencing, and fake-store
  primitives;
- `utterpipe-fake`, a deterministic complete/incremental provider for v1 or
  v2, with no external engine or network dependency;
- `utterpipe-conformance`, a reference host and smoke-conformance command for
  v1 or v2;
- golden and adversarial wire fixtures plus end-to-end and multi-process tests.

Agent Speak is the first implemented host, but the protocol contains no Agent Speak
configuration, MCP, playback-device, or repository assumptions.

## Status

Protocols v1 and v2 are implemented by the shared Rust types, deterministic
fake provider, schema-profile validator, and smoke-conformance runner in this
repository. The first-party providers speak both; Agent Speak speaks v2.
Model, voice, and other engine-specific settings remain opaque fixed or
per-request provider-owned options; catalogs and managed assets are generic
provider-declared resources.

The specification and permissive first-party code use Apache-2.0; individual
provider repositories may require different licenses.

## Install developer tools

Normal Agent Speak users do not need this repository or its installer. These
scripts install `utterpipe-conformance` and `utterpipe-fake` for provider and
host development; they do not install a TTS engine, voice, or Agent Speak
runtime dependency.

Tagged releases package `utterpipe-conformance` and
`utterpipe-fake` for each supported desktop target together with checksums,
corresponding source, and a CycloneDX SBOM. See the
[third-party notices](THIRD_PARTY_NOTICES.md) and exact
[release-integrity status](docs/release-integrity.md).

Install the latest release with the repository scripts:

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/utterpipe/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/4piu/utterpipe/main/install.ps1 | iex
```

The same one-line command handles initial installation, reinstallation, and
updates. Stop running instances before an update, especially on Windows where
an active executable may be locked.

Remove the executables with:

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/utterpipe/main/install.sh | sh -s -- --uninstall
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/4piu/utterpipe/main/install.ps1))) -Uninstall
```

Both installers verify the release checksum before installation.

## Build and test

Rust 1.88 or newer is required.

```console
cargo build --locked --bins
cargo test --locked --all-targets
cargo clippy --locked --all-targets --all-features -- -D warnings
```

The fake provider also has small human-readable diagnostic commands:

```console
cargo run --bin utterpipe-fake -- info
cargo run --bin utterpipe-fake -- doctor
```

Machine mode is exactly `utterpipe-fake protocol --stdio`. Standard output is
reserved for frames in that mode.

## Smoke conformance

The checked-in v1 runner accepts provider options as one JSON object and
negotiates exact delivery/format pairs:

```console
cargo build --locked --bins
target/debug/utterpipe-conformance \
  --provider target/debug/utterpipe-fake \
  --expected-provider fake \
  --provider-options-json '{}' \
  --delivery both
```

V1 requires at least one complete delivery pair but no mandatory codec.
Incremental is advertised only for genuine early output. Encoded bytes remain
untouched by a relay provider and are validated and decoded by the consuming
host.

The smoke runner verifies direct spawning, the v1 handshake, schema digest and
exact-pair negotiation, bounded synthesis and audio sequencing, and clean
shutdown. The repository tests additionally cover generic management, atomic
activation, shared runtime leases, cancellation, malformed control input, and
adversarial framing. This is a useful baseline, not a certification program or
a replacement for all cases listed in the protocol conformance section.

Add `--major 2` to test a v2 provider:

```console
target/debug/utterpipe-conformance \
  --provider target/debug/utterpipe-fake \
  --provider-arg=--major --provider-arg=2 \
  --expected-provider fake \
  --major 2 \
  --delivery both
```

The v2 run requests the provider's advertised maximum of synthesis slots (or
`--slots N`), then checks concurrent syntheses with flow control, `busy` once
every slot is taken, cancellation order, and shutdown with work still active.

## Library map

- `framing`: exact `UTP1` headers, pre-allocation bounds, async exact reads and
  writes;
- `json` and `message`: recursive duplicate-key rejection, strict envelopes,
  extensible typed protocol objects, and stable error codes;
- `audio` and `client`: registered PCM/WAV/MP3/Ogg Opus/AAC/FLAC formats, defensive
  transport checks, and complete/incremental host sequencing;
- `fake`: responsive provider state machine with deterministic synthesis;
- `v2`: `UTP2` framing, stream and credit bookkeeping, the v2 fake provider,
  and the v2 conformance checks;
- `store`: example interprocess mutation locks, immutable versions, atomic
  active-version replacement, shared leases, and removal exclusion.

The fake store is a conformance aid, not a required storage layout for real
providers. Provider repositories must define their own operational schema in a
provider-specific specification.

## Malformed control envelopes

When a well-framed malformed control object still contains one trustworthy,
valid request ID, a provider can return `invalid_message`. If strict parsing
cannot recover a trustworthy ID—for example because the object has duplicate
keys—the fake provider closes the session. Inventing an ID would violate the
response contract.
