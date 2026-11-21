# Cross-validation

Implementations that are not ours, reading what `cim-kit` writes. Every other check in this
repository is written by this repository, and a writer and a reader that share a
misconception agree perfectly; these do not share one.

```bash
cargo xtask crossvalidate                    # the assembled MicroGrid, by default
cargo xtask crossvalidate <model-directory>
```

Needs Docker only.

## What runs

**`powsybl/`** — [PowSyBl](https://www.powsybl.org/) (Java, LF Energy) imports the published
files and `cim-kit`'s re-export of them, through RDF4J and SPARQL rather than a streaming
parser. Both must give the same count of every equipment type, the same bus counts from both
topology views, and the same SHA-256 over every identifier in the network.

**`rdflib/`** — [rdflib](https://rdflib.dev/) (Python) parses the RDF export and reports
subjects, blank nodes and a histogram of literal datatypes. The datatypes are what the
export adds to CIM/XML; if typing stopped, every literal would become a plain string and
this is the check that would show it.

On `MicroGrid-Type1-Merged`:

```
identifiables.......................         98 == 98
identifierDigest....................  f37e5b39… == f37e5b39…
byType.SWITCH.......................         28 == 28
busBreakerViewBuses.................         14 == 14
```

rdflib: 12,505 triples over 1,973 named subjects, 5,219 typed literals (3,493 `xsd:float`).

## It can fail

Removing one `cim:Breaker` from the published set changes every dependent number and the
digest (`98 → 97` identifiables, `14 → 15` buses), which is why the digest is compared
rather than totals alone.

## Images

Both images pin their dependency versions and are built from these Dockerfiles, not pulled,
so a failure is a regression here rather than a change upstream. Each harness is a batch
process over a read-only mount that prints one JSON object; `docker run --rm` is all it
needs.
