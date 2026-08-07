# `<provider>` implementation specification

Status: draft | accepted | implemented
Provider slug: `<slug>`
Executable: `utterpipe-<slug>`
Provider version: `<initial SemVer>`
UtterPipe protocol majors: `1`

This document is normative for one provider implementation. It supplements the
[UtterPipe protocol](https://github.com/4piu/utterpipe/blob/main/docs/SPEC.md)
without changing that contract. Copy it into the
provider's own repository before implementation and remove all instructional
text and unused sections.

## 1. Purpose and user story

State exactly what engine/service this provider exposes, who installs it, and
why this provider is separate from another provider or generic bridge.

## 2. Goals and non-goals

List supported use cases and explicit exclusions. Decide whether the provider
is local, remote, a bridge, model-managing, cloning-capable, and/or offline.

## 3. Upstream contract

Record:

- upstream project, repository, model/card, and authoritative documentation;
- exact supported upstream versions or artifact revisions;
- upstream maintenance/status policy;
- engine code license;
- provider adapter license;
- every model and voice license source;
- redistribution versus user-download decision;
- upgrade and end-of-life policy.

Do not infer a model/voice license from the engine license.

## 4. Supported platforms and artifacts

Use an explicit matrix:

| OS | Architecture | Artifact | Runtime prerequisites | Status |
| --- | --- | --- | --- | --- |
| Windows | x86_64 | `.exe` | none/TBD | planned |
| macOS | arm64 | Mach-O | none/TBD | planned |
| macOS | x86_64 | Mach-O | none/TBD | planned |
| Linux | x86_64 | ELF | glibc/musl/TBD | planned |

State signing/notarization, minimum OS, CPU features, GPU/runtime expectations,
and what “single executable” does and does not include.

## 5. Technology choice

Specify and justify:

- implementation language and minimum toolchain;
- engine API/FFI/HTTP boundary;
- runtime and dependency versions;
- static versus dynamic linking;
- inference threading and process model;
- cross-compilation/reproducibility approach;
- why rejected alternatives are not used.

A technology spike must resolve any unverified packaging or fidelity assumption
before the implementation specification is marked accepted.

## 6. Identity and capabilities

Give the exact `protocol.hello` identity and every capability flag. Do not
advertise a capability that is planned but absent.

```json
{
  "protocol": "utterpipe.tts",
  "version": 1,
  "provider": {
    "slug": "<slug>",
    "name": "<display name>",
    "vendor": "<vendor>",
    "version": "<provider SemVer>"
  },
  "capabilities": {
    "synthesis": true,
    "cancellation": false,
    "model_catalog": false,
    "voice_catalog": false,
    "prepare": false,
    "remove": false,
    "voice_import": false
  },
  "delivery_modes": ["complete"],
  "audio_formats": ["audio/wav;codec=pcm_s16le"]
}
```

Every provider supports complete PCM16 WAV. It may additionally advertise raw
PCM16, MP3, Ogg Opus, AAC, and/or FLAC using only the delivery/format pairs
registered by the protocol. Add `incremental` only when bytes genuinely become
available before synthesis finishes. Do not use transport chunking after full
generation to claim incremental delivery.

## 7. Provider options

Define the complete option table, defaults, allowed values, validation,
compatibility, and secret handling.

| Option | Type | Required | Default | Secret | Meaning |
| --- | --- | --- | --- | --- | --- |

Include the exact JSON Schema Draft 2020-12 returned during hello, if exposed.
Unknown options must be rejected. Persistent provider settings are forbidden.
State which options affect synthesis (for example speed, pitch, sampling,
inference steps, threads, or output sample rate), their units, and whether a
change requires a new runtime session. Protocol v1 options are startup-fixed;
do not invent undocumented per-request controls. If output sample rate is
configurable, report the actual result rate and describe resampling ownership.

## 8. Model identity and catalog mapping

Define:

- stable model IDs and their relationship to upstream revisions;
- installed/available/embedded/incompatible states;
- languages and hardware metadata;
- source URLs and checksum authority;
- download and installed-size calculation;
- model update compatibility and rollback;
- behavior when upstream removes or mutates an artifact.

## 9. Voice identity and catalog mapping

Define:

- stable voice IDs;
- fixed, downloadable, imported, embedded, and remote voices;
- model/voice compatibility;
- language metadata;
- per-voice license and provenance;
- imported-reference consent and retention rules;
- fallback behavior when upstream cannot list voices.

## 10. Storage layout and schema

Document every file or directory under `data_dir` and `cache_dir`, including
metadata schema versions. Specify:

- interprocess locking;
- temporary download/extraction paths;
- archive and symlink defenses;
- checksum verification;
- atomic activation and rollback;
- runtime leases and removal exclusion;
- two or more runtime processes reading one active version;
- a runtime starting while another process activates a new version;
- competing management processes and `resource_busy` behavior;
- crash-stale lease detection on Windows, macOS, and Linux;
- simultaneous cache/download publication without truncation;
- supported operational-schema coexistence across provider product versions;
- interrupted operation recovery;
- migration and purge behavior;
- maximum expected storage.

No user configuration or resolved credential may be stored here.

## 11. Preparation and removal

Give exact examples of `prepare.plan`, licenses, actions, progress phases,
`prepare.apply`, result, stale-plan checks, offline import, update, removal, and
purge. Identify which actions use the network and which can be repeated safely.

## 12. Engine initialization

Define how initialized selection/options become engine state, what is loaded at
runtime startup, expected cold/warm time and memory, thread ownership, and all
readiness failures. Startup must not download or synthesize. A runtime must
handle repeated sequential synthesis until shutdown and must not exit merely
because it was idle.

## 13. Synthesis mapping

Specify:

- text normalization and Unicode behavior;
- initialized model/voice selection;
- engine parameters and fixed defaults;
- output sample rate/channels/sample type;
- complete PCM16 WAV conversion and clipping policy;
- every advertised output format and delivery pairing;
- for incremental raw PCM, first-sample behavior, alignment, backpressure, and
  whether engine callbacks are genuinely concurrent with generation;
- for incremental encoded streams, the upstream entity-body mapping, prompt
  relay behavior, arbitrary transport chunk boundaries, and backpressure;
- provider-side transport/status/byte-limit checks and the explicit absence of
  codec decoding or container validation delegated to the host;
- maximum-output prediction/enforcement;
- timeout behavior;
- deterministic seed policy, if any;
- exact-text fidelity risks;
- engine error mapping;
- whether expression tags or other markup are treated as text.

The provider never applies playback gain.

## 14. Cancellation and shutdown

State whether engine-side cancellation is genuinely supported. Define reader,
inference, and writer concurrency; cancellation grace time; cleanup; process
children; responsive shutdown during inference or mutation; stdin-EOF cleanup;
and what happens after a forced host termination. Blocking engine work must not
prevent the protocol reader from returning `busy` or accepting shutdown.

Do not advertise cancellation merely because the provider can discard a result.

## 15. Network and credentials

For any network-capable provider, define:

- exactly which operations may connect;
- loopback versus remote opt-in;
- URL parsing and allowed schemes;
- DNS and rebinding behavior;
- redirect and proxy policy;
- TLS roots and certificate verification;
- authentication source and redaction;
- request/response byte limits and deadlines;
- content-type and signature checks;
- billing/privacy disclosure;
- retry and idempotency policy.

For an offline provider, state that runtime is network-free and ensure engine
libraries cannot auto-download.

## 16. Diagnostics and errors

Map engine/setup failures to stable protocol codes. Define stderr format,
redaction, verbosity controls, and support-bundle information. Spoken text,
secrets, and reference paths are not logged.

## 17. Direct CLI

Document every human command and prove that it calls the same internal
implementation as machine management. At minimum consider:

```text
utterpipe-<slug> info
utterpipe-<slug> doctor
utterpipe-<slug> models list
utterpipe-<slug> voices list
utterpipe-<slug> protocol --stdio
```

## 18. Packaging and release

Define artifact naming, hashes/signatures, SBOM, notices, package-manager
targets, reproducible build inputs, vulnerability update policy, and provider
binary upgrade behavior. Models and voices are separate artifacts unless the
specification explicitly justifies and licenses an embedded asset.

## 19. Test and acceptance matrix

Every provider tests:

- the common UtterPipe provider conformance suite;
- all claimed OS/architecture artifacts;
- clean machine installation and direct CLI;
- missing/corrupt/incompatible model and voice;
- exact option/schema validation;
- bounded valid complete PCM16 WAV output;
- every optional delivery/format pair, including exact encoded-byte relay,
  arbitrary encoded frame boundaries, timing, counts, backpressure,
  cancellation, and partial failure when advertised;
- Unicode, punctuation, numbers, paths, and empty/invalid input;
- cold/warm latency, real-time factor, and peak memory;
- cancellation if advertised;
- timeout, crash, stderr flood, and forced termination;
- prepare interruption, integrity failure, rollback, locking, and purge;
- simultaneous runtime/runtime, runtime/prepare, prepare/prepare, and
  runtime/remove processes sharing one data root;
- atomic old/new-version visibility, leased removal refusal, stale lease
  recovery, cache races, and independent-root isolation;
- network/TLS/SSRF/redirect/proxy behavior where applicable;
- credential, spoken-text, and path redaction;
- license/notice presentation.

Add engine-specific golden or listening tests, but do not make subjective audio
quality the only acceptance criterion.

## 20. Risks, rejected alternatives, and open questions

List unresolved issues with an owner and required evidence. The specification
cannot be marked accepted while any item that changes packaging, license,
protocol capabilities, storage compatibility, or claimed platforms remains
open.
