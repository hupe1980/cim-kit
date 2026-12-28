+++
title = "Documentation"
description = "Guide to cim-kit: reading and writing CGMES model sets, validating them against the profile, exporting typed RDF, and computing difference models."
sort_by = "weight"
template = "section.html"
page_template = "page.html"

[extra]
seo_title = "CIM/CGMES in Rust: the cim-kit guide"
+++

`cim-kit` is a Rust library and command line for **IEC CIM** grid models in **CGMES 3.0**
(IEC TS 61970-600-1/-2:2021) and **CGMES 2.4.15**. The per-item API reference is on
[docs.rs](https://docs.rs/cim-kit).

| If you want to | Read |
|---|---|
| Load a model and look at it | [Getting started](@/docs/getting-started.md) |
| Understand profile sets | [Concepts](@/docs/concepts.md) |
| Read files, write them back, handle archives | [Reading and writing](@/docs/reading-and-writing.md) |
| Check a model against the profile | [Validation](@/docs/validation.md) |
| Hand a model to a triple store or SHACL engine | [Standard RDF](@/docs/rdf.md) |
| Send only what changed | [Difference models](@/docs/difference-models.md) |
| Do all of that from a shell | [Command line](@/docs/cli.md) |
| Know what is verified | [Conformance](@/docs/conformance.md) · [Performance](@/docs/performance.md) |

| | |
|---|---|
| Vintages | CGMES 3.0 (`cgmes3`, default), CGMES 2.4.15 (`cgmes2`) |
| Profiles | EQ, OP, SC, EQBD, SSH, TP, SV, DL, GL, DY, header — plus TPBD in 2.4.15 |
| Formats | CIM/XML (IEC 61970-552) read and write, `dm:DifferenceModel` read/apply/write/compute, N-Triples and Turtle out, zip archives |
| Dependencies | one mandatory: `quick-xml`. `zip` is optional |
| MSRV | 1.88 |
| License | MIT OR Apache-2.0 |
