+++
title = "Difference models"
description = "IEC 61970-552 incremental exchange with cim-kit: read, apply, write and compute a dm:DifferenceModel from two model states."
weight = 60

[extra]
seo_title = "CGMES difference models: diff and apply (IEC 61970-552)"
+++

A `dm:DifferenceModel` (IEC 61970-552) carries what to **retract** and what to **assert**
instead of a whole model. `cim-kit` reads, applies, writes and computes them.

## Computing one

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;
use cim_kit::diff::DiffOptions;

fn main() -> cim_kit::Result<()> {
    let base = Dataset::load_dir(SCHEMA, "before")?;
    let updated = Dataset::load_dir(SCHEMA, "after")?;

    // Restricted to the profile whose file will carry it.
    let ssh = SCHEMA.profile_by_keyword("SSH").expect("the SSH profile");
    let change = base.difference_to(&updated, &DiffOptions::default().profiles(ssh.mask()))?;
    println!("{} added, {} removed, {} changed", change.added, change.removed, change.changed);

    let out = std::fs::File::create("change_DIFF.xml")?;
    cim_kit::writer::write_difference(SCHEMA, &change.model, out, &Default::default())
}
```

To send an edit of your own, clone the model, edit the copy, and compare the two.

- **Applying the change set to the base gives the target's content**: the same
  `Dataset::content_id`, also after writing and reading the change set. Objects added,
  deleted, reclassified or left without properties are included, and so are compounds.
- A profile filter uses the CIM/XML writer's rule, so an SSH change set contains exactly
  what an SSH file would. Exchange one change set per file: apply them all and the result is
  the target.
- The header declares the profiles that changed and names the base's models of those
  profiles in `md:Model.Supersedes`.

## What a change set says

Both sets hold **descriptions**: a subject, its class if the element names it, and
statements.

| In the file | Means |
|---|---|
| `<rdf:Description rdf:about="#_…">` in either set | An edit: these properties go, or come |
| `<cim:Breaker rdf:ID="_…">` in `forwardDifferences` only | A new object |
| `<cim:Breaker rdf:ID="_…">` in `reverseDifferences` only | The object is **deleted** |
| A class element in both sets | The object is described anew, usually under another class |

Every change set ENTSO-E publishes for its conformity models follows this.

```rust
use cim_kit::header::{DifferenceModel, StatementValue};

fn describe(diff: &DifferenceModel) {
    for d in &diff.forward {
        println!("{} {:?}", d.subject, d.class.as_ref().map(|c| &c.local));
        for s in &d.statements {
            match &s.value {
                StatementValue::Literal(text) => println!("  {} = {text}", s.name),
                StatementValue::Resource(iri) => println!("  {} -> {iri}", s.name),
                StatementValue::Compound(fields) => println!("  {}: {} fields", s.name, fields.len()),
            }
        }
    }
}
```

## Reading and applying one

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;

fn main() -> cim_kit::Result<()> {
    let mut grid = Dataset::load_dir(SCHEMA, "base")?;
    let file = std::io::BufReader::new(std::fs::File::open("change_DIFF.xml")?);

    // The same options as a model file, including its input budget.
    let (diff, findings) =
        cim_kit::reader::read_difference(SCHEMA, file, None, &ReadOptions::default())?;
    println!("{} finding(s) reading it", findings.len());

    let report = grid.apply_difference(&diff)?;   // an error if it is not for this model
    println!("{} finding(s) applying it", report.len());
    grid.save_as_loaded(std::path::Path::new("updated"))?;
    Ok(())
}
```

Difference files read as part of a model set are retained, not applied, so `save_as_loaded`
writes them back with the set.

### A change set applies only to its base

`apply_difference` returns `Error::NotApplicable`, with the dataset unchanged, unless

- **every model it supersedes is held by this dataset**, and
- **every `dm:preconditions` description holds**.

Identifiers are compared as identifiers, so hyphens and letter case do not matter. A model
built in memory has no header identifiers and is not checked; nor is a change set that names
no base. To bypass the check, clear `diff.header.supersedes` or `diff.preconditions`.

What does not go to plan but does not invalidate the change is a finding in the report: a
retraction of something not there, an assertion over a value not retracted, attributes a new
class does not have.

### Change sets chain

Changed data is a new model, and IEC 61970-552 gives a change set and a full model of one
state the same identifier. After a change set applies, the header of the model it superseded
carries the change set's identifier and supersedes the old one. The next change set in the
sequence finds its base; the same one a second time does not.

### Deletion is per file

A change set speaks for the files it supersedes. Deleting a breaker in an Equipment change
set leaves its Steady State Hypothesis values to the SSH change set, and the report says
which profiles still describe it; when the last of them deletes it, the object is gone.
References to a deleted object are not followed: `validate` reports them as `CIM0006`.

## From a shell

```bash
cim diff before/ after/ > change_DIFF.xml
cim diff before/ after/ --profile SSH --out ssh_DIFF.xml
cim apply before/ --change change_DIFF.xml --out updated/
```

`cim diff` writes the document to stdout and a summary to stderr. `cim apply` takes change
sets only via `--change` (never from the inputs) and applies several in the order given.
Both need every input whole: a file cut short would read as objects deleted, so they stop at
the first unreadable file. They then exit 2 and write nothing, as `cim apply` does when a
change set is not for the model it was given.

The `changes` example does the same from the library and proves the result by applying it.
