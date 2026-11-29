+++
title = "cim-kit — IEC CIM / CGMES grid models in Rust"
description = "Read, navigate, validate and write IEC CIM / CGMES power-system models in Rust. CGMES 3.0 and 2.4.15, streaming CIM/XML, profile-aware validation, and RDF export with the datatypes CIM/XML omits."
template = "index.html"
+++

<section class="band">
<div class="wrap">

```rust
use cim_kit::prelude::*;
use cim_kit::cgmes3::{SCHEMA, views::ACLineSegment};

fn main() -> cim_kit::Result<()> {
    // A CGMES model is a *set* of profile files describing the same objects.
    let grid = Dataset::load_dir(SCHEMA, "MicroGrid-BE")?;

    for line in grid.view::<ACLineSegment>() {
        let kv = line.base_voltage_in(&grid).and_then(|bv| bv.nominal_voltage());
        println!("{:?}  {kv:?} kV  r={:?} x={:?}", line.name(), line.r(), line.x());
    }

    // Structural checks, against the profile.
    for finding in grid.validate().iter() {
        println!("{finding}");
    }
    Ok(())
}
```

</div>
</section>

<section class="band soft">
<div class="wrap">

## Why cim-kit

The mature CIM implementations are Java ([PowSyBl][powsybl]), C++ (libcimpp) and Python
([pycgmes][pycgmes], CIMpy). `cim-kit` is a fast, memory-safe Rust core for model servers,
edge controllers and WebAssembly tooling: one crate, one mandatory dependency, the typed
model generated from ENTSO-E's published vocabularies. [cimoxide][cimoxide] is the other
Rust option, with a struct per class over a quad store and SHACL/SPARQL built in.

[powsybl]: https://powsybl.readthedocs.io/projects/powsybl-core/en/stable/grid_exchange_formats/cgmes/
[pycgmes]: https://github.com/alliander-opensource/pycgmes
[cimoxide]: https://github.com/m-mirz/cimoxide

</div>
</section>

<section class="band">
<div class="wrap">

## What makes it correct

<p class="sub">Each of these is enforced by a test against the published conformity models.</p>

<div class="grid">
<div class="card">
<h3>A model is a set of files</h3>
<p>Equipment and Steady State Hypothesis describe the same <code>SynchronousMachine</code>
under one identifier. Objects merge by mRID, whatever its spelling; load order does not
matter.</p>
</div>
<div class="card">
<h3>A read is whole or nothing</h3>
<p>A truncated transfer or broken XML is an error, never a partial model, and a property
given twice for one object is reported with both positions.</p>
</div>
<div class="card">
<h3>Provenance decides the export</h3>
<p>Each value and each object records the file it came from, so a re-export reproduces the
original file set — boundary nodes included.</p>
</div>
<div class="card">
<h3>The element class is derived</h3>
<p>An SSH file writes <code>&lt;cim:Equipment&gt;</code> for an <code>ACLineSegment</code>,
because SSH declares <code>Equipment</code>. <code>rdf:ID</code> versus
<code>rdf:about</code> also comes from the RDFS, per class and profile.</p>
</div>
<div class="card">
<h3>A number's spelling is kept</h3>
<p><code>2.62637E-05</code> is written back as read, while equality compares numbers — so
a difference never reports a reformatting as a change.</p>
</div>
<div class="card">
<h3>Output is checked by others</h3>
<p>XML and XML Namespaces, the N-Triples grammar, PowSyBl and rdflib, in CI.</p>
</div>
</div>

The full conformance record is [here](@/docs/conformance.md).

</div>
</section>

<section class="band soft">
<div class="wrap">

## Standard RDF, with the datatypes CIM/XML omits

CIM/XML carries no datatypes, so a graph loaded straight from it fails ENTSO-E's SHACL
shapes. `cim-kit` exports N-Triples or Turtle per profile with every value typed from the
profile:

```turtle
<urn:uuid:17086487-56ba-4979-b8de-064025a6b4da>
    a cim:ACLineSegment ;
    cim:ACLineSegment.r "2.2"^^xsd:float ;
    cim:ConductingEquipment.BaseVoltage <urn:uuid:a7f1d8de-d658-428a-821b-3a5ae5965fd1> ;
    cim:Equipment.aggregate "false"^^xsd:boolean ;
    cim:IdentifiedObject.name "BE-Line_1" ;
    eu:IdentifiedObject.shortName "BE-L_1" .
```

Every profile with data in every CGMES 3.0 conformity model passes ENTSO-E's shapes under
`pyshacl`, in CI — see [Standard RDF](@/docs/rdf.md).

</div>
</section>

<section class="band">
<div class="wrap">

## Install

```bash
cargo add cim-kit                      # the library
cargo install cim-kit --features cli   # the `cim` command line
brew install hupe1980/tap/cim-kit      # the `cim` command line (macOS Apple Silicon, Linux)
```

```bash
cim info     MicroGrid-BE/                  # what a model set contains
cim validate MicroGrid-BE/ --rule CIM0007   # exits 1 on any error
cim rdf      MicroGrid-BE/ --out graphs/    # one typed RDF graph per profile with data
cim diff     before/ after/ > change.xml    # the change set between two states
cim apply    before/ --change change.xml --out after/   # and applying one
```

<div class="cta-links">

[Read the guide](@/docs/getting-started.md)
[API reference](https://docs.rs/cim-kit)

</div>

</div>
</section>
