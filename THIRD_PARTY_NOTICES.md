# Third-party notices

UtterPipe itself is licensed under Apache-2.0 and bundles no speech engine,
model, voice, or native media library. The exact Rust dependency inventory,
copyright notices, and license texts for all release targets are in
[`THIRD_PARTY_LICENSES.html`](THIRD_PARTY_LICENSES.html). `Cargo.lock` and each
release SBOM record the corresponding versions and checksums.

Regenerate the report with cargo-about 0.9.1:

```sh
cargo about generate --locked --offline --fail --all-features \
  about.hbs --output-file THIRD_PARTY_LICENSES.generated.html
tr -d '\r' < THIRD_PARTY_LICENSES.generated.html > THIRD_PARTY_LICENSES.normalized.html
cmp THIRD_PARTY_LICENSES.html THIRD_PARTY_LICENSES.normalized.html
```
