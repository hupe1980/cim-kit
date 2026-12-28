# Contributing to cim-kit

This file is about working *on* the crate. For using it, see the [README](README.md) and the
[guide](https://hupe1980.github.io/cim-kit/).

## Getting set up

The standards artifacts are fetched, not vendored. Every repository task is an `xtask`:

```bash
cargo xtask fetch-specs         # ENTSO-E RDFS, SHACL and test models -> concepts/references/
cargo xtask codegen             # RDFS -> src/generated/
cargo xtask codegen --check     # committed sources match the vocabularies (CI gate)
cargo xtask inspect             # summarise every parsed vintage
cargo xtask shacl [--vintage cgmes2]   # RDF export against ENTSO-E's shapes (needs pyshacl)
cargo xtask crossvalidate       # PowSyBl and rdflib read our output (needs Docker)

cargo test --workspace --all-features
cargo bench -p cim-kit          # throughput: synthetic, and RealGrid if fetched
```

`fetch-specs` checks that every vocabulary file the generator needs arrived. If `pyshacl` is
not on `PATH`, point `PYSHACL` at it:

```bash
python3 -m venv .venv && .venv/bin/pip install pyshacl
PYSHACL=.venv/bin/pyshacl cargo xtask shacl
```

## Layout

```text
./                 the published crate (the repository root is the crate)
  src/
    schema.rs      static schema metadata: ClassDef, AttrDef, EnumDef, Mult, AttrKind
    error.rs       Error, Diagnostic, Report, rule codes CIM0001–CIM0022
    mrid.rs        Mrid: UUID identity per 61970-552
    value.rs       Value: the attribute value domain
    object.rs      Object, Slot, Compound: sparse storage with per-value provenance
    dataset.rs     Dataset: object store and its indexes
    header.rs      md:FullModel, dm:DifferenceModel, descriptions
    reader.rs      streaming CIM/XML parser, input budget
    writer.rs      deterministic CIM/XML writer
    rdf.rs         N-Triples / Turtle writer
    diff.rs        change sets: computed from two model states, and applied
    validate.rs    structural checks
    view.rs        TypedView / TypedRef
    xml.rs         XML Char production, NCName, IRIs
    load.rs        whole-model loading, vintage detection, zip
    save.rs        whole-model saving, as the loaded file set or per profile
    bin/cim.rs     the command line (`cli` feature)
    generated/     per vintage: schema tables, constants, typed views
  tests/           corpus sweeps, serialization, round trip, robustness, CLI, docs
  benches/         throughput
xtask/             repository tasks, never published
fuzz/              cargo-fuzz targets (separate package)
crossvalidate/     PowSyBl (Java) and rdflib (Python) harnesses
packaging/         Homebrew formula template
site/              the guide (Zola), deployed to GitHub Pages
```

`exclude` in `Cargo.toml` keeps everything but the library out of the published tarball;
`cargo package` in CI enforces it. Generated sources are committed, so builds are
reproducible and a vocabulary change is a reviewable diff.

## Adding a schema vintage

Add an entry to `xtask/src/vintage.rs` and run `cargo xtask codegen`. The hand-written core
names no class, so a vintage is a regeneration.

## The `concepts/references/` corpus

Fetched by `cargo xtask fetch-specs` (cached, pinned, SHA-256 `MANIFEST.txt`):

| Path | Content | License |
|---|---|---|
| `application-profiles-library/` | ENTSO-E RDFS, SHACL and PROF for CGMES 3.0, NC profiles | Apache-2.0 |
| `cgmes-2.4.15/` | CGMES 2.4.15 RDFS and the 2020 component refresh | Apache-2.0 |
| `test-models/cas-2.0/` | CGMES 2.4.15 conformity test configurations | CC BY-SA 4.0 |
| `test-models/cas-3.0.3/` | CGMES 3.0 conformity test configurations | CC BY-SA 4.0 |
| `test-models/qocdc-3.2.1/` | QoCDC quality-gate models: real TSO exports, some broken on purpose | CC BY-SA 4.0 |
| `docs/` | Public ENTSO-E specifications, RDF-Syntax User Guide, Q&A | ENTSO-E |

The CC BY-SA test models are a local and CI corpus only, never redistributed in the crate.
IEC documents are paywalled and nothing in the build or tests depends on them.

## Tests

`cargo test --workspace --all-features` is the whole suite. Corpus-backed tests skip when
the corpus is absent, so a fresh clone is green.

- `tests/robustness.rs`: truncation, corruption and deletion campaigns, the input budget,
  entity handling. `fuzz/` holds the longer-running targets.
- `tests/qocdc.rs`: the QoCDC corpus, read, re-exported and compared.
- `tests/common/mod.rs`: element, identifier and value censuses — documents are compared,
  not only models.
- `tests/docs.rs`: snippets name `cim_kit`, `#`-anchors resolve, the changelog leads with the
  manifest version, the rule catalogue is complete. README and site examples are doctests.
- `tests/concepts.rs`: guards the maintainers' gitignored notes; skips when they are absent.

Examples, one task each (`build_model` needs no input):

```bash
cargo run --example build_model --features cgmes3
cargo run --example inspect     --features cgmes3 -- <model-dir>
cargo run --example to_rdf      --features cgmes3 -- <model-dir> EQ
cargo run --example changes     --features cgmes3 -- <base> <target>
```

## What runs when

| Workflow | Runs on | Does |
|---|---|---|
| `ci.yml` | push and pull request | tests without the corpus; the suite per feature combination; conformance with the corpus and SHACL; PowSyBl and rdflib; `wasm32`, MSRV; a short fuzz run |
| `audit.yml` | push, pull request and daily | `cargo-deny` over every workspace member and both lock files |
| `release.yml` | a `v*` tag | verifies, builds binaries, publishes to crates.io, creates the GitHub release, updates the Homebrew tap and install-tests it |
| `site.yml` | push to `main`, pull request | builds the guide; deploys from `main` |

Two checks are too large for every push; run them before a release or after touching the
reader:

```bash
CIM_QOCDC_ALL=1 cargo test --release --test qocdc --all-features   # all four QoCDC archives
cargo +nightly fuzz run read_cimxml -- -max_total_time=900          # and `roundtrip`, `difference`
```

## The site

```bash
cd site && zola serve      # http://127.0.0.1:1111
cd site && zola check      # internal and external links
```

## Releasing

1. Bump `version` in `Cargo.toml` and lead `CHANGELOG.md` with it (`tests/docs.rs` checks).
2. Push to `main` and wait for CI.
3. Push the tag `v<version>`.

`release.yml` checks the tag against the manifest, reruns the CI gates under `--locked`,
reports `cargo-semver-checks` (not enforced before 1.0), runs `cargo publish --dry-run`, and
builds `cim` for Linux x86_64 and arm64, macOS arm64 and Windows x86_64, each with a SHA-256.
Only then does it publish, then the GitHub release, then the Homebrew formula. Publishing is
irreversible; `workflow_dispatch` runs everything except the publish steps.

crates.io publishing is trusted publishing: no stored token, an OIDC exchange for this
repository, `release.yml` and the environment `crates-io`. Secrets: `HOMEBREW_APP_ID` and
`HOMEBREW_APP_PRIVATE_KEY` (environment `homebrew`, a GitHub App installed on the tap only).
