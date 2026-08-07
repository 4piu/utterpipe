# UtterPipe

UtterPipe is a host-neutral process protocol connecting text-to-speech
applications to independently installed TTS providers. It uses framed JSON
control messages and bounded binary audio over inherited stdio pipes; it does
not load provider code into a host process.

This repository contains:

- [Protocol v2](docs/SPEC.md) defines the normative process and wire contract.
- [Withdrawn Protocol v1](docs/SPEC-v1-WITHDRAWN.md) is retained only for
  historical review; do not implement or ship it.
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
- `utterpipe-fake`, a deterministic complete/incremental provider with no
  external engine or network dependency;
- `utterpipe-conformance`, a reference host and smoke-conformance command;
- golden and adversarial wire fixtures plus end-to-end and multi-process tests.

Agent Speak is the first implemented host, but the protocol contains no Agent Speak
configuration, MCP, playback-device, or repository assumptions.

## Status

Protocol v1 and the v0.1.0 binaries were withdrawn after review found that the
wire contract incorrectly privileged model and voice selection. Protocol v2
removes those fields, adds fixed and per-utterance provider options, and makes
catalogs generic. The shared Rust types, deterministic fake provider, schema
profile validator, and smoke-conformance runner implement v2. Other provider and
host repositories are being updated separately; the current main branch is not
yet a v2 release candidate.

The specification and permissive first-party code use Apache-2.0; individual
provider repositories may require different licenses.

## Install developer tools

Normal Agent Speak users do not need this repository or its installer. These
scripts install `utterpipe-conformance` and `utterpipe-fake` for provider and
host development; they do not install a TTS engine, voice, or Agent Speak
runtime dependency.

Future v0.2.x releases will package `utterpipe-conformance` and
`utterpipe-fake` for each supported desktop target together with checksums,
corresponding source, and a CycloneDX SBOM. Release artifacts are unsigned
unless their release notes state otherwise.

After a v2 release is published, install it with the repository scripts:

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/utterpipe/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/4piu/utterpipe/main/install.ps1 | iex
```

The same one-line command handles initial installation, reinstallation, and
updates. Until v0.2.x exists, the scripts intentionally find no current stable
release rather than install withdrawn v0.1.0 binaries. Stop running instances
before an update, especially on Windows where an active executable may be
locked.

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

The checked-in v2 runner accepts provider options as one JSON object and
negotiates exact delivery/format pairs:

```console
cargo build --locked --bins
target/debug/utterpipe-conformance \
  --provider target/debug/utterpipe-fake \
  --expected-provider fake \
  --provider-options-json '{}' \
  --delivery both
```

V2 requires at least one complete delivery pair but no mandatory codec.
Incremental is advertised only for genuine early output. Encoded bytes remain
untouched by a relay provider and are validated and decoded by the consuming
host.

The smoke runner verifies direct spawning, the v2 handshake, schema digest and
exact-pair negotiation, bounded synthesis and audio sequencing, and clean
shutdown. The repository tests additionally cover generic management, atomic
activation, shared runtime leases, cancellation, malformed control input, and
adversarial framing. This is a useful baseline, not a certification program or
a replacement for all cases listed in the protocol conformance section.

## Library map

- `framing`: exact `UTP1` headers, pre-allocation bounds, async exact reads and
  writes;
- `json` and `message`: recursive duplicate-key rejection, strict envelopes,
  extensible typed protocol objects, and stable error codes;
- `audio` and `client`: registered PCM/WAV/MP3/Ogg Opus/AAC/FLAC formats, defensive
  transport checks, and complete/incremental host sequencing;
- `fake`: responsive provider state machine with deterministic synthesis;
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
