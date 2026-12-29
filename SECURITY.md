# Security policy

## Reporting a vulnerability

Report privately through
[GitHub's private vulnerability reporting](https://github.com/hupe1980/cim-kit/security/advisories/new),
not in a public issue. Say which version, what input, and what happens; a small file that
shows it helps most.

This project is maintained by one person in their spare time. You can expect an
acknowledgement within a week and an assessment within two. A fix is released with an
advisory that credits you, unless you prefer otherwise. Please keep the report private until
then, or for 90 days if no fix has appeared.

## Supported versions

The latest minor release receives fixes. Before 1.0, older ones do not.

## What cim-kit defends against

`cim-kit` parses files sent by other parties. These are treated as defects of this crate:

| Input | Must hold |
|---|---|
| Any bytes at all, as CIM/XML or a zip archive | No panic, no undefined behaviour (`#![forbid(unsafe_code)]`), no unbounded recursion |
| A small file that expands, a large one, a zip bomb | Memory bounded by the input budget (8 GiB per load by default, archives counted decompressed) and a report limited per rule |
| XML entities | Never expanded, never fetched: no billion laughs, no external entities |
| Archive entry names, header source names | A save never writes outside its output directory, and never overwrites one of its own files with another |
| Control characters in names and values | Never written to a terminal raw, never written to a document |
| Thousands of harmless deviations around a broken value | The error is reported, and every total is exact |
| A truncated or malformed file | An error that leaves the model unchanged, never a smaller model read as whole |
| A change set for another model | An error that leaves the model unchanged |

Every row has tests. Set `ReadOptions::with_max_input_bytes` to what your service can hold;
the default suits a workstation reading a continental model.

## What it does not

- **It does not authenticate.** Neither CIM/XML nor this crate has signatures. Whoever can
  supply a file can say anything in it, headers and identifiers included.
- **`Dataset::content_id` and derived identifiers are not a seal.** They use SHA-1 (RFC 9562
  version 5) and guard against accident, not an adversary.
- **Validation is structural.** A model without findings can still be operationally wrong or
  hostile. Decide what a model may do outside this crate.
- **Outputs are as confidential as inputs.** Diagnostics and exports carry names and values
  of the grid model.

## Dependencies

The library has one mandatory dependency (`quick-xml`) and one optional one (`zip`).
Advisories are checked in CI over every lock file of the repository, build tooling included,
and daily between changes. Each release carries a CycloneDX bill of materials per binary, and
the binaries embed their dependency list for `cargo audit bin`.
