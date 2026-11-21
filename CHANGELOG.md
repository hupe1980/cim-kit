# Changelog

Notable changes to `cim-kit`. The format follows [Keep a Changelog][kac] and the versioning
is [SemVer][semver]; before 1.0 the **minor** version is the breaking one.

[kac]: https://keepachangelog.com/en/1.1.0/
[semver]: https://semver.org/

## [0.4.1] — unreleased

### Added

- Homebrew: `brew install hupe1980/tap/cim-kit` (macOS Apple Silicon, Linux), published by
  the release workflow and install-tested on every release.

### Changed

- Documentation, README and code comments condensed.

## [0.4.0] — 2026-11-21

### Added

- **Input budget.** `ReadOptions::max_input_bytes` (default 2 GiB) caps the bytes one load
  call accepts, zip entries counted decompressed. Exceeding it is `Error::InputTooLarge`,
  under either strictness. `0` disables it.
- **`cim --max-input SIZE`** (`512MB`, `8GiB`, `unlimited`) on every reading command.
- **A change set applies only to its own base.** `apply_difference` refuses — one
  `CIM0014`, dataset unchanged — when a model it supersedes is not held or a precondition
  does not hold. `Dataset::model_ids` lists the model states a dataset holds.
- `DifferenceModel::preconditions`, read from and written to `dm:preconditions`.
- `cargo xtask codegen` refuses a vintage whose compound types form a cycle.

### Changed

- **Renamed from `cim-rs` to `cim-kit`**; the library is `cim_kit`, the binary still `cim`.
  `cim-rs` 0.1–0.3 remain on crates.io.
- **Breaking:** `difference_to` names the base, not the target, in `md:Model.Supersedes`,
  and derives the change-set identifier from both sides.
- **Breaking:** `reader::read_difference` takes `&ReadOptions`.
- `zip` 2 → 9 (≥ 9.0.5, Deflate only), clearing RUSTSEC-2026-0367, -0368, -0369, -0429,
  -0545 and -0548. An entry that inflates past its declared size is `Error::Zip`.
- A failure to read input is `Error::Io` rather than `Error::Xml`.
- `reader::sniff` reads at most the first MiB.
- `cim apply` exits 1 on errors from applying and writes nothing after a refusal.

### Fixed

- `dm:preconditions` was dropped on read.
- An undefined entity in an attribute value failed the whole document; in text and in
  attributes it is now kept as text and reported as `CIM0003`.
- An archive entry name that cannot be decoded is reported as `CIM0022` instead of skipped.

## [0.3.0] — 2026-09-19

### Fixed

- An object a file introduces without describing it (`<cim:ConnectivityNode rdf:ID="_x"/>`)
  is exported by that file; 512 of 591 such nodes were dropped from a published boundary set.
- A class no profile in the write set mentions is written with `rdf:ID`, not `rdf:about`.
- An `rdf:ID` that is not an XML `NCName` is reported as `CIM0004` when it is repaired.

### Added

- `cim --version` / `-V`.
- `writer::object_in_profiles`.

### Changed

- `ReadOptions::report_non_conforming_mrids` governs only the identifier-form report.
- `quick-xml` 0.42.
- Output differs from 0.2.0 for the inputs above.

## [0.2.0] — 2026-09-04

### Added

- `cim apply <input>… --change FILE --out DIR`.
- `--assume-profile KEY`, and a repeatable `--profile`.
- `CIM0022 UnreadableFile`: an unparseable file is reported and the rest of the set read;
  `LoadReport::failed` lists them.
- `SaveReport::unwritten`.
- `Real`, `HeaderSource`, `load::detect_vintage`, `writer::derive_header` and
  `Dataset::set_header` are public.
- A computed difference reports how many objects it could not delete.

### Changed

Breaking:

- `Value::Float` carries a `Real` — the number and its spelling; equality uses the number.
- `WriteOptions::header` is a `HeaderSource`, defaulting to `Derive`.
- `writer::write_profile` and `write_profiles` lost their `header` parameter.
- `Rule` gained `UnreadableFile`.
- `instance_files` takes `impl AsRef<Path>`.
- `LoadReport` and `SaveReport` gained fields.

### Fixed

- One unreadable file no longer aborts a whole model set.
- `cim export` no longer exits 0 having written nothing when files declare no profile.
- Values are no longer reformatted on export.
- `validate` reports a compound field its class does not declare.
- A header after the objects it describes is no longer dropped.

## [0.1.0] — 2026-08-27

First release: CGMES 3.0 and 2.4.15 from the published RDFS; CIM/XML reader and writer;
profile-aware validation; typed RDF export; difference models; the `cim` command line.

[0.4.1]: https://github.com/hupe1980/cim-kit/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/hupe1980/cim-kit/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/hupe1980/cim-kit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hupe1980/cim-kit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hupe1980/cim-kit/releases/tag/v0.1.0
