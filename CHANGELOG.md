# Changelog

Notable changes to `cim-kit`. The format follows [Keep a Changelog][kac] and the versioning
is [SemVer][semver] — before 1.0 the **minor** version is the breaking one, so `0.1` → `0.2`
is where incompatible changes land.

[kac]: https://keepachangelog.com/en/1.1.0/
[semver]: https://semver.org/

## [0.4.0] — unreleased

Hostile input is bounded, and a change set applies only to the model it was computed
against. Both found by writing down a threat model for the crate and checking each claim it
made against the code: the one risk that had been *accepted* rather than mitigated was that
nothing capped what a load accepts, and the one left *open* was that nothing checked a
change set's base — which turned out to be wrong in what this crate computes, too.

### Added

- **An input budget.** `ReadOptions::max_input_bytes`, default
  `DEFAULT_MAX_INPUT_BYTES` (2 GiB), counts the bytes the parser receives — zip entries
  decompressed, never by their declared size — across one load call. Past it, every load
  path fails with the new `Error::InputTooLarge`; lenient loading does not downgrade it to a
  `CIM0022`. `0` disables it.
- **`cim --max-input SIZE`** on every reading command (`512MB`, `8GiB`, `unlimited`). Over the
  budget the tool exits 2, names the value to try next, and writes nothing.
- `cargo xtask codegen` refuses a vintage whose compound types form a cycle, and prints each
  vintage's compound nesting depth (CGMES 3.0: 2, CGMES 2.4.15: 1) — the bound the writers'
  recursion relies on, now checked rather than incidental.

- **A change set applies only to its own base.** `Dataset::apply_difference` refuses —
  one `CIM0014` error, the dataset untouched — a change set whose `md:Model.Supersedes`
  names a model that is neither loaded nor an earlier applied change, or whose
  `dm:preconditions` do not hold. `Dataset::model_ids` says which model states a dataset
  holds. `cim apply` exits 1 on what applying found, and writes nothing after a refusal.
- `DifferenceModel::preconditions`: `dm:preconditions` is read and written.

### Changed

- **Renamed: `cim-rs` is now `cim-kit`**, and the library `cim_kit` — the name its sibling
  crates share. `cim-rs` 0.1–0.3 stay on crates.io; nothing else about the API changes with
  the name. The repository and the documentation moved with it
  (`github.com/hupe1980/cim-kit`, `hupe1980.github.io/cim-kit`). The binary is still `cim`.
- **Breaking:** `difference_to` names the **base** in `md:Model.Supersedes`, as every
  published change set does — it named the target — and derives the change set's identifier
  from both sides, so every computed change set's header bytes change.
- `CIM0014` now also covers a change set refused on apply.
- **`zip` 2 → 9** (`>= 9.0.5`, Deflate only through pure-Rust zlib-rs). 2.4.2 carries six
  RustSec advisories — RUSTSEC-2026-0367, -0368, -0369, -0429, -0545, -0548 — in `extract`,
  AES and stream reading, none on a path the library takes, but a published crate should
  not require a vulnerable range. The resolver picks the newest 9.x that builds on the MSRV.
  An archive entry that inflates past its declared size is now refused by `zip` itself, and
  reported as `Error::Zip` naming the entry; an entry name the archive cannot decode is a
  `CIM0022` rather than an entry skipped without a word.
- A failure to *read* the input is `Error::Io`, no longer `Error::Xml`.
- **Breaking:** `reader::read_difference` takes `&ReadOptions`, so a change set is bounded
  like the model it changes.
- `reader::sniff` reads at most the first MiB of a document.

### Fixed

- **`dm:preconditions` is no longer dropped.** It was read as header text, whose markup is
  skipped, so a change set's preconditions vanished on read and were missing on write.
- **An undefined entity in an attribute value no longer fails the document.**
  `rdf:resource="#_&x;"` was a hard `Error::Xml` even under lenient reading, while the same
  reference in element text passed through silently. Both are now kept as text and reported
  as `CIM0003`.

## [0.3.0] — 2026-09-19

Three fixes to what a model looks like on the way out, found by re-exporting ENTSO-E's
quality-check corpus — real transmission operator output — and comparing the documents.
Each changes bytes this crate writes for input shapes the conformity models do not contain.

### Fixed

- **An object a file introduces without describing it is exported by that file.** Boundary
  sets write `<cim:ConnectivityNode rdf:ID="_x"/>` and leave the attributes to another file.
  Choosing an output file's contents by which objects have a *value* there dropped 512 of
  591 such nodes from a published ENTSO-E boundary set, and counted none of them in
  `SaveReport::unwritten`, because the other file still wrote them.
- **A class no profile in the write set mentions is introduced, not referred to.** Identity
  now has three cases: a class the write set defines gets `rdf:ID`, one it mentions but does
  not define gets `rdf:about`, and one it does not mention at all gets `rdf:ID` — because
  `rdf:about` would name a definition no file in the set contains. Real headers reach the
  third case by under-declaring their profiles.
- **An `rdf:ID` that is not an XML `NCName` is reported when it is repaired.** `CIM0004` is
  raised whether or not identifier-form reporting was requested: the input cannot be written
  back as it stands, so the output differs from it, and that is not something to do quietly.

### Added

- **`cim --version` / `-V`.** The released binaries are downloaded on their own, detached
  from the repository they were built from, and had no way to say which release they were.
- **`writer::object_in_profiles`** — whether an object belongs in a file serving a set of
  profiles, which is not the same question as whether it has anything to say there.

### Changed

- `ReadOptions::report_non_conforming_mrids` governs the identifier *form* report only. It
  no longer governs reports of identifiers this crate had to rewrite to emit at all.
- `quick-xml` is `0.42`, whose events carry `&str` rather than bytes.
- Output differs from `0.2.0` for the inputs above: introduced objects appear, identity
  forms settle.

### Repository

- `tests/qocdc.rs` re-exports and compares the 95 quality-corpus sets that read cleanly —
  225 files, class for class, identifier for identifier, value for value — differences each
  model against itself, and exports 250,524 N-Triples. That corpus is mostly CGMES 2.4.15,
  whose published SHACL shapes are all invalid, so it is the strongest structural evidence
  that vintage has.
- The value census walks every conformity model set rather than a hard-coded list of four,
  and prints its coverage: 951,340 values. Value comparisons normalise line endings, which
  XML 1.0 §2.11 removes before any parser sees them.
- CGMES 2.4.15 generates from ENTSO-E's own `CGMES2415_Components_2020` archive, byte for
  byte the same sources: the profiles library deleted its copy from the main branch, leaving
  the pinned tag as the only surviving source for the vintage in production.
- `fetch-specs` reports when a path the generator reads no longer exists on that library's
  default branch, so adopting a newer tag is known to be a migration.
- `cargo-semver-checks` runs on every tag against the published baseline, reporting rather
  than failing while a pre-1.0 minor bump permits every breaking change.
- `tests/concepts.rs` skips when the internal notes are absent rather than when the
  `concepts/` directory is: the fetched corpus now lives under that directory, so CI had one
  that held no documents and the test failed there instead of skipping.
- The fetched RDF-Syntax User Guide is v2.0.0 (CIM WG approved 2026-01-27); citations follow
  it.

## [0.2.0] — 2026-09-04

Fidelity and the two halves of the tooling: a re-exported model is now the file that was
read down to how each number was written, a document written with default options is
conforming, and the command line can apply a change set as well as compute one.

### Added

- **`cim apply <input>… --change FILE --out DIR`** — the receiving half of IEC 61970-552's
  incremental exchange. Change sets are named rather than discovered among the inputs, are
  applied in the order given, and objects a change leaves empty are pruned.
- **`--assume-profile KEY`** names the profile of a file that declares none, so a document
  with no `md:FullModel` can still be exported as itself.
- **`--profile` is repeatable**: `--profile EQ --profile OP --profile SC` writes the single
  graph a CGMES 2.4.15 Equipment file contains, which is what its shapes constrain.
- **`CIM0022 UnreadableFile`** — a file of a model set that cannot be parsed at all is
  reported by name and the rest of the set is still read. `LoadReport::failed` lists them;
  `Strictness::Strict` still refuses.
- **`SaveReport::unwritten`** counts objects no output file covers, so a partly exported
  model is a number rather than an inference.
- `Real`, `HeaderSource`, `load::detect_vintage`, `writer::derive_header` and
  `Dataset::set_header` are public.
- A computed difference reports how many objects it could not delete — the statement syntax
  has no form for deletion, so an applied change set that does not reproduce its target now
  explains itself.

### Changed

Breaking, all of it:

- **`Value::Float` carries a `Real`** rather than an `f64`: the number *and* the spelling it
  was read with. Equality, hashing and `Dataset::content_id` use only the number, so a
  difference never reports a reformatting as a change, while a re-export reproduces
  `2.62637E-05` and `250.000000` instead of rendering them afresh. Build one with
  `Value::from(f64)`.
- **`WriteOptions::header` is a `HeaderSource`**, defaulting to `Derive`. A document written
  with default options now carries a conforming `md:FullModel` declaring the profiles
  written; `with_header` supplies one and `headerless` asks for none.
- **`writer::write_profile` and `write_profiles` lost their `header` parameter** — it
  duplicated `WriteOptions::header`.
- **`Rule` gained a variant** (`UnreadableFile`), and the enum, its codes and `Rule::ALL` are
  now generated from one declaration.
- **`instance_files` takes `impl AsRef<Path>`** rather than `&Path`.
- `LoadReport` and `SaveReport` gained fields.
- Vintage detection asks every input in turn rather than only the first, so a set whose
  first file is unreadable is still identified correctly.

### Fixed

- A single unreadable file no longer aborts the load of a whole model set.
- `cim export` no longer leaves an empty directory and exits 0 when the input declares no
  profile; it writes one file per profile and says why on stderr.
- Values are no longer reformatted on export — 8,623 numbers in the published CGMES 3.0
  corpus were.
- `validate` reports a compound field the compound's class does not declare; unlike an
  object's stray value, it is written rather than dropped.
- A header that appears after the objects it describes fills its file's slot instead of
  being dropped.

### Repository

- The generator takes namespace prefixes from the vocabularies' own `xmlns:` bindings, so a
  new profile set is named as its publisher names it.
- `cargo xtask shacl --vintage cgmes2` runs the older vintage. It validates nothing today:
  all ten CGMES 2.4.15 shapes files ENTSO-E publishes are invalid SHACL, and the unusable
  set is pinned so the day one is fixed is visible.
- `tests/qocdc.rs` sweeps ENTSO-E's quality-check corpus — 100 model sets of real TSO
  output. A weekly workflow runs all four archives and longer fuzzing.

## [0.1.0] — 2026-08-27

First release. CGMES 3.0 and CGMES 2.4.15 from the published RDFS vocabularies: sparse
object store with multi-profile merge, streaming CIM/XML reader and writer, profile-aware
validation with stable rule codes, typed RDF export, difference models read, applied,
written and computed, and the `cim` command line.

[0.3.0]: https://github.com/hupe1980/cim-kit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hupe1980/cim-kit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hupe1980/cim-kit/releases/tag/v0.1.0
