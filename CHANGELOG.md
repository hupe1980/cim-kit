# Changelog

Notable changes to `cim-kit`. The format follows [Keep a Changelog][kac] and the versioning
is [SemVer][semver]; before 1.0 the **minor** version is the breaking one.

[kac]: https://keepachangelog.com/en/1.1.0/
[semver]: https://semver.org/

## [0.8.0] — 2026-12-29

### Changed

- **Breaking: report limits apply per rule and severity.** `ReadOptions::max_diagnostics`,
  `with_max_diagnostics` and `ValidateOptions::max_diagnostics` (10,000 for all findings
  together) are `max_per_rule` and `with_max_per_rule`, 1,000 by default
  (`Report::DEFAULT_MAX_PER_RULE`); zero means no limit.
- **Breaking:** `Report` has a field `omitted` and is `#[non_exhaustive]`. `count`,
  `has_errors` and `summary` include omitted findings; `total` is new; `len` is the number
  recorded. The closing `CIM0015` notes are gone.
- **Breaking: `Dataset::merge_conflicts` lists every conflict.** `MAX_CONFLICTS` (1,000) and
  `merge_conflicts_dropped` are removed.
- `cim` lists errors before warnings before notes.

### Added

- `ValidateOptions::with_max_per_rule`; `ValidateOptions` is in the prelude.
- `cim validate --json` and `cim info --json` give the number of findings per rule in `rules`.

### Fixed

- A report could say it had no errors: 10,000 warnings used up the limit, and an error after
  them was dropped.
- Merge conflicts used up the validation limit, and no object was checked.
- `cim` with `--json` or `--limit 0` listed at most 10,000 findings, and its totals counted
  no more.

## [0.7.0] — 2026-12-28

### Changed

- **Breaking: a change set is a list of descriptions.** `DifferenceModel::{reverse, forward,
  preconditions}` hold `Description { subject, class, introduces, statements }`, and a
  `Statement` is `{ ns, name, value }`; `StatementValue` gains `Compound`. Deleted objects,
  changed compounds, childless objects and empty properties are part of a change set; 0.6.0
  left them out.
- **Breaking: applying a change set deletes objects** whose type only the reverse set names,
  for the profiles of the change set and of the files it supersedes.
  `Dataset::prune_empty` is removed.
- **Breaking: the files a change set supersedes take its identifier** and name the old one in
  `Model.Supersedes` (IEC 61970-552 §5.3), so change sets can be applied in sequence.
- **Breaking:** `Dataset::apply_difference` returns `Result<Report>`. A change set for another
  model is `Error::NotApplicable`, not a `CIM0014` finding.
- **Breaking:** `Dataset::difference_to` returns `Result<DiffReport>` (two vintages are an
  error), and `DiffReport` has no `report`: a change set holds every change.
- **Breaking:** `reader::read_difference` returns `Result<(DifferenceModel, Report)>`; a
  document without a difference model is an error, not `None`.
- **Breaking: loading in one call fails when any file does.** `Dataset::{open, load,
  load_dir}` dropped unreadable files without a word. `load_files` still reads the rest and
  lists what failed. A path that does not exist is an error; `instance_files` returns
  `Result`.
- **Breaking:** `save_all_profiles` and `save_zip` return a `SaveReport`, which moved from
  `load` to `save`.
- **Breaking: saving writes each value to the file of its profile**, also when that file did
  not hold the object, and each file gets back the `rdf:ID` or `rdf:about` it used.
- **Breaking:** a class is written as itself in a file whose profile introduces it. 0.6.0
  wrote an `ACLineSegment` without a mandatory value as `cim:Equipment`.
- **Breaking:** an integer attribute with `1.5`, `NaN` or a number out of range is `CIM0003`.
  0.6.0 truncated it.
- **Breaking:** content identifiers change: `0` and `-0` are one value, `NaN` equals itself,
  and a value given twice counts once.
- **Breaking:** an attribute repeated on one element is `Error::Xml`.
- **Breaking:** RDF names an object with an absolute-IRI identifier by that IRI, not by a
  blank node.
- **Breaking:** `Rule`, `Diagnostic`, `Syntax`, `LoadReport`, `SaveReport` and `DiffReport` are
  `#[non_exhaustive]`.
- **Breaking:** `ValidateOptions::max_diagnostics = 0` means no limit, as it does for reading.
- **Breaking:** `Dataset::record_source` takes whether the file introduced the object.
- `quick-xml` is updated to 0.43.
- `cim diff` and `cim apply` exit with 2 and write nothing when an input cannot be read whole
  or a change set does not apply.

### Added

- `cim info --json` and `cim validate --json`.
- `Dataset` is `Clone`; `Rule` is in the prelude; `ModelHeader::profile_mask`,
  `Schema::home_profiles`, `SaveReport::is_complete`.
- Releases carry a CycloneDX bill of materials per binary and a build attestation, and the
  binaries embed their dependency list (`cargo audit bin`).
- `SECURITY.md`.

### Removed

- **Breaking:** items another item covers: `LinkPolicy`, `with_link_policy`, `check_links` and
  `Error::DanglingReference` (use `dangling_references` or `validate`), `load::write_to`
  (`writer::write`), `validate::is_conforming` (`Report::has_errors`),
  `view::{iter_view, iter_view_ids, view_by_mrid}` (`Dataset::{view, view_by_mrid}`),
  `Dataset::set_header`.

### Fixed

- A number with 16 or 17 significant digits that binary floating point cannot hold keeps its
  spelling: `9007199254740993` was written back as `9007199254740992`.
- A change set naming an object by a base class of its own no longer strips the object's
  attributes.
- A change set limited to one profile declares and supersedes that profile's model only.
- Saving after a removal no longer counts removed objects as unwritten.
- Output names that differ only in case no longer overwrite each other on macOS and Windows.
- The repository's development tasks use a TLS stack without known advisories (`rustls`,
  `rustls-webpki`). The published crate does not depend on it.

## [0.6.0] — 2026-11-29

### Changed

- **Breaking: namespace declarations are scoped to their element.** A prefix used where no
  declaration on the element or an ancestor binds it is `Error::Xml`, under either
  strictness; so are `xmlns:p=""` and declarations that rebind `xml` or `xmlns`. 0.5.1 kept
  every declaration for the rest of the document.
- **Breaking: an object described twice in one document is checked like a property given
  twice.** The descriptions are combined in the reader; a single-valued attribute both give
  differently is `CIM0018` (error) and identically `CIM0008`, with both positions.
  `Dataset::merge_conflicts` now lists only conflicts between documents; 0.5.1 recorded
  in-document ones there, without positions, as if two files disagreed.
- **Breaking:** `CIM0005` also covers an identifier defined twice with `rdf:ID` in one
  document, which RDF/XML forbids.

### Added

- `ReadOptions::single_description` (`with_single_description`, `cim --single-description`):
  every second description of an object in one document is `CIM0005`, for exchanges that
  carry one self-contained `FullModel`.

### Fixed

- A character XML 1.0 cannot represent is removed from attribute values too, identifiers
  and references included, and reported (`CIM0019`). An identifier holding one was kept,
  then stripped on write, where it could collide with another object's.

## [0.5.1] — 2026-11-29

The first release of these changes: `v0.5.0` was tagged but never published.

### Changed

- Releases publish to crates.io through trusted publishing; no registry token is stored.

- **Breaking: a read succeeds only for a whole, well-formed document**, under either
  strictness. Input that ends early is the new `Error::Truncated` (naming the element left
  open); a mismatched end tag, a second document element, text outside it or a bare `&` is
  `Error::Xml`. 0.4.1 read a cut-off or mis-closed file as success.
- **Breaking: a failed read changes nothing.** Objects are applied once the document is
  complete; a lenient load no longer keeps the first objects of a file it lists as failed.
  An archive entry that cannot be read is now its own `CIM0022`, and the other entries load.
- **Breaking:** `Error::Xml` and `Error::NotCimXml` are structs with `message`, `source` and
  `position`; `Error::position()` returns it for any error that has one.
- **Breaking:** a diagnostic's `position` is the start of its element (the `<`), not the end
  of its start tag. Shown as `@offset` even when no source was named.
- The default input budget is 8 GiB: QoCDC's pan-European set is about 2 GiB.
- `CIM0022` carries the failed file's position.

### Added

- A single-valued property given twice in one element is reported: `CIM0018` error when the
  values differ, `CIM0008` warning when equal. The later value is kept.
- `Diagnostic::related_position`: the first occurrence a repeat refers to.

### Fixed

- Element names from a document are written with control characters escaped in errors.

## [0.4.1] — 2026-11-21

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

[0.7.0]: https://github.com/hupe1980/cim-kit/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/hupe1980/cim-kit/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/hupe1980/cim-kit/compare/v0.4.1...v0.5.1
[0.4.1]: https://github.com/hupe1980/cim-kit/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/hupe1980/cim-kit/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/hupe1980/cim-kit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hupe1980/cim-kit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hupe1980/cim-kit/releases/tag/v0.1.0
