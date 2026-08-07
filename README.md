# UtterPipe

UtterPipe is a working name for a host-neutral process protocol connecting
text-to-speech applications to independently installed TTS providers. Version
1 uses strict framed JSON control messages and bounded PCM audio over inherited
stdio pipes; it does not load provider code into a host process.

This repository contains:

- [Protocol v1](docs/SPEC.md) defines the normative process and wire contract.
- [Build your first provider](docs/PROVIDER-GUIDE.md) gives the shortest
  implementation and conformance path.
- [Provider specification template](docs/PROVIDER-SPEC-TEMPLATE.md) defines the
  decisions every provider repository must make explicitly.
- [Distribution and wrapper design](docs/DISTRIBUTION.md) records how standalone
  hosts and providers fit into future editor and MCP-registry packaging.
- the `utterpipe` Rust library, with framing, strict envelopes and shared wire
  types, PCM16 WAV validation, host synthesis sequencing, and fake-store
  primitives;
- `utterpipe-fake`, a deterministic complete/incremental provider with no model
  or network dependency;
- `utterpipe-conformance`, a reference host and smoke-conformance command;
- golden and adversarial wire fixtures plus end-to-end and multi-process tests.

Agent Speak is the first implemented host, but the protocol contains no Agent Speak
configuration, MCP, playback-device, or repository assumptions.

## Status

The local implementation is usable for provider and host development. The
specification and permissive first-party code use Apache-2.0; individual
provider repositories may require different licenses. The `UtterPipe` name
still requires clearance before a public release.

No compatibility promise applies before Protocol v1 is marked accepted.

## Install developer tools

Normal Agent Speak users do not need this repository or its installer. These
scripts install `utterpipe-conformance` and `utterpipe-fake` for provider and
host development; they do not install a TTS engine, voice, or Agent Speak
runtime dependency.

Tagged releases package `utterpipe-conformance` and `utterpipe-fake` for each
supported desktop target together with checksums, corresponding source, and a
CycloneDX SBOM. Release artifacts are unsigned unless their release notes state
otherwise.

Install the latest release with the repository scripts:

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/utterpipe/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/4piu/utterpipe/main/install.ps1 | iex
```

The same one-line command handles initial installation, reinstallation, and
updates. Run it again to verify and replace the executables with the current
latest release. Stop running instances first, especially on Windows where an
active executable may be locked.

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

The fake provider also has small human-readable commands:

```console
cargo run --bin utterpipe-fake -- info
cargo run --bin utterpipe-fake -- doctor
cargo run --bin utterpipe-fake -- models
cargo run --bin utterpipe-fake -- voices
```

Machine mode is exactly `utterpipe-fake protocol --stdio`. Standard output is
reserved for frames in that mode.

## Conformance smoke test

Build the binaries, then give the runner an executable, its exact slug, and a
valid installed model/voice selection:

```console
cargo build --locked --bins
target/debug/utterpipe-conformance \
  --provider target/debug/utterpipe-fake \
  --expected-provider fake \
  --model-id fake \
  --voice-id default \
  --delivery both
```

`complete` is the default because it is mandatory for every v1 provider. Use
`--delivery incremental` or `both` only when the provider advertises genuine
incremental output. V1 optionally carries raw PCM16, MP3, Ogg Opus, AAC, or
FLAC; encoded bytes remain untouched by the provider and are validated and
decoded by the host. Provider options can be supplied as one startup
object with `--options-json '{"sample_rate_hz":24000}'`.
Providers that require prepared assets can be tested against existing absolute
roots with `--data-dir /absolute/data --cache-dir /absolute/cache`; the runner
still never installs or downloads assets.

The command verifies direct spawning, handshake identity and capabilities,
initialization negotiation, bounded synthesis sequencing and audio validation,
clean shutdown, and process exit. The repository's full test suite additionally
exercises malformed frames and JSON, cancellation, busy responses, partial
incremental failure, EOF cleanup, exact management wrappers, atomic activation,
shared runtime leases, and cross-process mutation exclusion.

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
