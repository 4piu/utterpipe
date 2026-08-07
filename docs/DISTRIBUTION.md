# Distribution and Wrapper Design

Status: agreed cross-repository direction for future packaging. This note
covers the shared Agent Speak and UtterPipe architecture; it is not a
commitment to a particular store or package format while those ecosystems are
still evolving.

## Decision

Keep Agent Speak and `utterpipe-*` as separate executables. A graphical wrapper
or package-specific launcher is a distribution adapter, not a replacement for
the MCP server or UtterPipe protocol.

```text
VS Code, an MCP client, or a terminal installer
    -> installs and launches Agent Speak
    -> supplies controlled provider directories on PATH
Agent Speak
    -> discovers and manages an utterpipe-* process
utterpipe-* provider
    -> manages its own engine-specific catalogs and assets
```

This preserves the reasons for separating providers:

- Agent Speak stays small and has no engine or model dependencies.
- Providers remain useful to other UtterPipe hosts.
- Providers can use the most suitable language, runtime, and release cadence.
- Engine and model licenses do not become Agent Speak's distribution license.
- Users install only the providers they want.

The runtime remains discovery-based. `config.toml` selects one provider and
stores one opaque provider-options table; model, voice, and similar concepts are
ordinary keys only for engines that define them. Agent Speak discovers the named
provider beside itself or on `PATH`; it does not maintain a provider registry.
A wrapper may prepend its own verified provider directories to the child
process's `PATH`.

## Ownership

Each layer has one management responsibility:

| Layer | Responsibility |
| --- | --- |
| Terminal installer, package manager, or graphical wrapper | Install, update, and remove the Agent Speak and provider executables |
| Agent Speak | Validate policy, run the MCP server, and manage the selected provider process lifecycle |
| Provider | Declare catalogs, propose configuration patches, prepare artifacts, and manage engine-specific storage |
| `config.toml` | Store the user's provider, opaque provider options, agent option allowlist, and playback policy |

Installing executable code must remain an explicit user-facing CLI or UI
operation. An agent must not silently install or update a provider. Large model
downloads should show the provider, license, size, destination, and progress
before preparation begins.

## VS Code desktop extension

VS Code supports platform-specific VSIX packages and extensions may launch
external processes. The extension should stay thin:

1. Install or include the correct Agent Speak binary for the operating system
   and architecture.
2. Register `agent-speak serve` through VS Code's MCP server-definition API
   instead of reimplementing Agent Speak's tools in TypeScript.
3. Keep optional providers outside the VSIX installation directory in the
   extension's persistent global storage.
4. Discover installed providers by scanning that managed directory, then
   prepend their directories to `PATH` when launching Agent Speak.
5. Use Agent Speak provider commands to inspect generic catalogs and invoke
   provider-owned artifact preparation.

The extension installation directory is package-manager-owned and may be
replaced during an update. It must not be used as mutable provider or model
storage. The extension must not depend on a fixed absolute installation path.

For Remote SSH, WSL, containers, and Codespaces, audio playback belongs on the
user's local machine. The extension should prefer the local/UI extension host
and launch the local Agent Speak binary. This needs explicit acceptance tests.
Agent Speak cannot run as a native process inside a VS Code web extension; web
support would require a separately installed local companion or a different
remote-audio architecture.

Workspace-controlled configuration must not be allowed to select arbitrary
executables or provider search paths without trust. Provider installation and
credentials belong to user-scoped UI and storage.

## MCP registries and MCPB

An MCP registry is an index of metadata and package references; it does not
itself install or unpack the server. The client and selected package format own
those operations.

MCPB is the best current match for a local compiled Agent Speak server. It is a
ZIP-based bundle that supports compiled and platform-specific binaries. A
client chooses the installation directory, extracts the bundle, verifies the
registry-provided checksum, and launches the manifest entry point. Agent Speak
must therefore use package-relative paths rather than choose where the MCPB is
unpacked.

A core-only platform-specific Agent Speak MCPB is possible. Already installed
providers remain discoverable through `PATH`. The unresolved part is optional
provider installation: MCPB and the registry do not currently define a general
dependency or management UI for non-MCP companion executables. An
`utterpipe-*` provider is not itself an MCP server and should not be published
as a misleading MCP registry entry.

Until a portable dependency mechanism exists, registry installations have
three possible experiences:

- install Agent Speak through the registry and providers separately;
- offer explicitly labeled convenience bundles containing a selected provider,
  if their licenses and our minimal-distribution rule permit it; or
- rely on an Agent Speak-aware client or companion installer to manage optional
  providers.

The first option preserves the architecture today. Convenience bundles are a
distribution composition, not a change to Agent Speak's core, but they should
remain optional. Registry and MCPB support is still evolving, so package-client
behavior must be tested rather than assumed.

OCI containers are a poor default for this project because reliable access to
the user's host audio device differs substantially across desktop platforms. A
remote MCP deployment also cannot directly play the user's local output device
without a different client-brokered audio design.

## Safe executable acquisition

A wrapper that downloads providers should consume a signed, machine-readable
release index. Each artifact entry should include at least:

- provider slug and version;
- operating system, CPU architecture, and Linux libc where relevant;
- immutable download URL, byte size, and SHA-256 digest;
- license identifier and project/source URL;
- code-signing or notarization information where available.

Downloads should be verified before extraction, installed through an atomic
rename, and never executed from a temporary or workspace-controlled directory.
The wrapper may keep derived installation metadata for UI performance, but the
authoritative installed-provider inventory should remain discoverable from the
managed directory so the runtime is not dependent on a registration database.

## Packaging matrix

| Surface | Native Agent Speak | Provider experience |
| --- | --- | --- |
| Terminal or system package manager | Direct executable installation | Independently installed executables |
| VS Code desktop extension | Platform-specific VSIX or verified download | Wrapper-managed optional downloads in persistent storage |
| VS Code web | Not available in the browser sandbox | Requires a local companion or different architecture |
| MCP registry with MCPB | Platform-specific compiled bundle | Separate installation unless the client understands Agent Speak providers |
| Hosted MCP server | Runs away from the user's device | Cannot directly provide local speaker playback |

## Likely next work

Protocol v1 preserves this packaging model while keeping model and voice
settings provider-owned. When a graphical distribution becomes concrete:

1. define and sign the provider release-index schema;
2. prototype one platform-specific VS Code extension that registers the
   existing MCP server and constructs a controlled `PATH`;
3. prototype core-only MCPB artifacts and test them in multiple clients;
4. test local audio behavior in normal and remote VS Code workspaces; and
5. revisit optional-provider packaging after MCPB and registry client support
   stabilizes.

## Current references

- [VS Code platform-specific extensions](https://code.visualstudio.com/api/working-with-extensions/publishing-extension)
- [VS Code MCP developer guide](https://code.visualstudio.com/api/extension-guides/ai/mcp)
- [VS Code extension storage](https://code.visualstudio.com/api/extension-capabilities/common-capabilities)
- [VS Code remote extension guidance](https://code.visualstudio.com/api/advanced-topics/remote-extensions)
- [MCP Registry package types](https://modelcontextprotocol.io/registry/package-types)
- [MCPB manifest specification](https://github.com/modelcontextprotocol/mcpb/blob/main/MANIFEST.md)
