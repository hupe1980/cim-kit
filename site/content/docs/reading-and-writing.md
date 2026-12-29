+++
title = "Reading and writing"
description = "Reading CIM/XML with cim-kit: lenient and strict modes, structured diagnostics, zip archives, and writing a model back as the file set it came from."
weight = 30

[extra]
seo_title = "Read and write CIM/XML (CGMES) in Rust"
+++

## Reading

The reader is a streaming pull parser over the IEC 61970-552 subset of RDF/XML; it never
buffers the document. **A read succeeds only for a whole, well-formed document**, and
only then touches the dataset: a read that fails changes nothing.

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;

fn main() -> cim_kit::Result<()> {
    let mut grid = Dataset::new(SCHEMA);
    let load = grid.load_files(["EQ.xml", "SSH.xml"], &ReadOptions::lenient())?;

    // Deviations become structured diagnostics; nothing is dropped silently.
    for d in load.report.iter() {
        // warning[CIM0002] EQ.xml@8213: unknown property <cim:Vendor.x>, skipped
        println!("{d}");
    }
    Ok(())
}
```

### Lenient and strict

`ReadOptions::lenient()` (the default) reports deviations and continues;
`ReadOptions::strict()` makes anything the schema does not define a hard error. Neither
tolerates broken XML. Lenient reading tolerates:

| Deviation | What happens |
|---|---|
| A UUID written without hyphens | Keeps its identity *and* its spelling; flagged `CIM0004` |
| A non-UUID identifier | Kept verbatim; flagged `CIM0004` |
| An `rdf:ID` that is not an XML name — `rdf:ID="7d06…"`, no underscore | Repaired on write; flagged `CIM0004` **always**, since the output differs from the input |
| A reference written as an absolute IRI | Resolves to the UUID in its fragment |
| An enumeration literal under the wrong namespace | Recovered by qualified name; flagged `CIM0003` |
| An unparseable value | Dropped, object kept; flagged `CIM0003` |
| A comma that could be a decimal mark *or* a thousands separator | Refused rather than guessed at |
| An unknown class or property | Skipped; flagged `CIM0001` / `CIM0002` |
| Markup nested inside a value | Skipped with its content; the value stays its own element's text |
| `1.5` or `1e300` for an integer | Dropped, object kept; flagged `CIM0003` — never rounded |
| A single-valued property given twice in one element | The later value is kept; `CIM0018` error if they differ, `CIM0008` warning if equal |
| One object described twice in a document (`rdf:ID`, then `rdf:about`) | Combined into one object; a value given by both is checked as above, with both positions. Defined twice with `rdf:ID`, or under unrelated classes: `CIM0005` |
| An entity other than the five XML predefines, in text or in an attribute | Kept as text and flagged `CIM0003` — never expanded, never fetched |

An exchange that carries one self-contained `FullModel` can ask for each object to be
described once per document: `with_single_description(true)` (`--single-description`)
reports every second description as `CIM0005`, related to the first.

### Limits

The report grows with how broken the input is, so it lists at most 1,000 findings per rule
and severity. The rest are counted in `Report::omitted`: `has_errors()`, `total()`, `count()`
and `summary()` include them, and one rule never hides another.

The bytes a load accepts are capped too: **8 GiB per load call** by default, counting what
the parser receives — for a zip archive, its *decompressed* entries — across every file and
entry of the call, whatever sizes an archive declares for itself.

```rust
use cim_kit::prelude::*;

fn options() -> ReadOptions {
    ReadOptions::lenient()
        .with_max_per_rule(100)        // 0 for no limit
        .with_max_input_bytes(8 << 30) // 0 for no limit
}
```

Past the input budget the load fails with `Error::InputTooLarge`, naming the budget, the
bytes read and the file it stopped in. It is never downgraded to a finding, even under
lenient reading; discard the dataset.

### Diagnostics

```rust
use cim_kit::prelude::*;

fn describe(report: &cim_kit::Report) {
    for d in report.iter() {
        // `object` is an `Mrid` and `attribute` the schema's own name, not rendered text.
        println!("{} {:?} {:?} {:?}", d.rule, d.severity, d.object, d.attribute);
        if let (Some(source), Some(at)) = (&d.source, d.position) {
            println!("  {source} at byte {at}");
        }
    }
}
```

`position` is the **byte offset** of the element's `<`, not a line number;
`cim_kit::line_and_column(&text, offset)` converts it. A finding about a repeat also has
`related_position`, the first occurrence:

```text
error[CIM0018] EQ.xml@236: ACLineSegment.r is given twice: 1 at byte 187, then 2; the later is kept
```

### Files that contradict each other

When two files give one single-valued attribute different values, the later file wins and
`Dataset::merge_conflicts` lists the contradiction. The list is complete, so an importer can
refuse the ones that matter to it and ignore the rest:

```rust
use cim_kit::cgmes3::names::attributes::ac_line_segment;
use cim_kit::prelude::*;

fn impedances_agree(grid: &Dataset) -> bool {
    let used = [ac_line_segment::r, ac_line_segment::x];
    grid.merge_conflicts().iter().all(|c| !used.contains(&c.attr))
}
```

Validation reports each as a `CIM0018` warning.

### Broken documents

| Input | Error |
|---|---|
| Ends with an element open, or inside a tag — an interrupted transfer | `Error::Truncated`, naming the innermost open element |
| An end tag that does not match, a second document element, text outside it, a bare `&`, an attribute given twice | `Error::Xml` |
| A prefix not declared on the element or an ancestor, or a declaration Namespaces in XML forbids (`xmlns:p=""`, rebinding `xml`) | `Error::Xml` |

Both carry `source` and `position` (also `Error::position()`), under either strictness.

### Unreadable files

`Dataset::load`, `load_dir` and `open` return a whole set or an error: a set with a file
missing is another model. `load_files` with lenient options reads on instead. A file or
archive entry that cannot be read — broken XML, truncated, an archive that will not open —
is reported as `CIM0022` with its name and position, listed in `LoadReport::failed`,
contributes nothing, and the rest of the set is read. `ReadOptions::strict()` refuses.

A path that does not exist is an error everywhere, naming the path. Vintage detection asks
each input in turn.

```text
$ cim validate broken-set/
  error[CIM0022] 20210125T1900Z_1D_ELIA_EQ_001.xml@109115: malformed XML: expected `</cim:ConformLoadGroup>`, but `</rdf:RDF>` was found
  warning[CIM0014] 20210125T1900Z_1D_ELIA_SSH_001.xml: model depends on 359ea4dd-… which was not loaded
  …
```

### Zip archives

With the `zip` feature, an archive is just another input:

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;

fn main() -> cim_kit::Result<()> {
    let grid = Dataset::load(SCHEMA, ["MicroGrid_BE_v2.zip"])?;
    println!("{} objects", grid.len());
    Ok(())
}
```

`cim_kit::instance_files(path)` walks a directory (or returns a single file), keeping the
inputs that look like CIM, sorted so a load is reproducible. A symbolic link back into the
tree is followed once.

### Headers

Each instance file's `md:FullModel` header declares its profiles and dependencies:

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;

fn main() -> cim_kit::Result<()> {
    let grid = Dataset::load_dir(SCHEMA, "MicroGrid-BE")?;
    for header in grid.headers() {
        println!("{:?} {:?} {:?}", header.source, header.profiles, header.scenario_time);
    }

    // Or read only the headers, to decide what to load.
    let plan = Dataset::peek_headers(SCHEMA, ["EQ.xml", "SSH.xml"])?;
    println!("{} file(s) inspected", plan.len());
    Ok(())
}
```

Header properties outside the `md:` vocabulary (DCAT terms, vendor extensions) round-trip
with their original prefix, namespace and value form.

## Writing

Output is deterministic: objects in mRID order, attributes in schema order. Re-writing an
unchanged model is byte-identical.

### Writing a model back

```rust,no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;

fn main() -> cim_kit::Result<()> {
    let grid = Dataset::load_dir(SCHEMA, "MicroGrid-BE")?;
    let dir = std::path::Path::new("out");

    // As the file set it was read from, headers included.
    let saved = grid.save_as_loaded(dir)?;
    println!("{} file(s) written", saved.written.len());

    // Or one file per profile, for a model built programmatically.
    let saved = grid.save_all_profiles(dir, "MyModel")?;
    assert!(saved.is_complete(), "{} object(s) in no file", saved.unwritten);
    Ok(())
}
```

`save_as_loaded` writes one file per loaded header, with that header, its declared profiles
and every object whose element appeared in that document, in the form (`rdf:ID` or
`rdf:about`) it had there — so a merged model's files keep their own authority's objects,
and boundary sets come back as they were.

An object or value added since goes to a file that serves its profile, of the object's own
modelling authority where there is one. What no file can take — a State Variables value in a
set without an SV file — is counted in `SaveReport::unwritten`, so a save that is not
complete says so.

A document with no `md:FullModel` declares no profile: its header is skipped, and objects
that came only from it are counted in `SaveReport::unwritten`. `cim export` then writes one
file per profile and says so on stderr; `--assume-profile` names the profile instead:

```bash
cim export headerless/ --out out/                      # one file per profile, with a note
cim export headerless/ --assume-profile EQ --out out/  # the file, as itself
```

### The form of the document

Both rules are read from the vocabulary:

- **Element class.** The file whose profile introduces an object names its class. Any other
  names the most specific class its own profiles declare and whose mandatory attributes the
  data supplies — an SSH file writes `<cim:Equipment rdf:about="…">` for an
  `ACLineSegment`.
- **`rdf:ID` or `rdf:about`**, per class per profile (see [Concepts](@/docs/concepts.md)): a
  class the file's profiles *define* gets `rdf:ID`; one they *mention but do not define*
  gets `rdf:about`; one they do not mention gets `rdf:ID`. A model written back as its file
  set keeps the form each file used.

```rust
use cim_kit::cgmes3::{SCHEMA, classes};

fn how_is_a_terminal_identified_in_ssh() -> cim_kit::writer::IdStyle {
    let ssh = SCHEMA.profile_by_keyword("SSH").expect("the SSH profile");
    cim_kit::writer::id_style_for(SCHEMA, classes::Terminal, ssh.mask())
}
```

Every document the writer produces is well-formed XML with correct namespaces.

### Values keep their spelling

A `Real` keeps its number and the spelling it was read with (`2.62637E-05`, `250.000000`),
and writes the spelling back. Equality compares numbers, so a reformatting is never a change
and `Dataset::content_id()` is unaffected.

```rust
# use cim_kit::value::Value;
# use cim_kit::schema::Primitive;
let read = Value::parse_primitive(Primitive::Float, "250.000000")?;

assert_eq!(read.as_f64(), Some(250.0));                       // the number
assert_eq!(read.to_lexical().as_deref(), Some("250.000000")); // as the document wrote it
assert_eq!(read, Value::from(250.0));                         // and equal to the number
# Ok::<(), cim_kit::value::ParseValueError>(())
```

Only conforming lexical forms are kept; tolerated deviations such as `1,5` or `1.5D+3` are
written in canonical form. Values set programmatically render canonically.

### Models built in memory

A model without a header gets an `md:FullModel` by default, declaring the profiles written
and identified by a version-5 UUID derived from `Dataset::content_id()` — the same model
always yields the same document. `WriteOptions::header` is a `HeaderSource`: supply your own
with `WriteOptions::with_header`, or omit it with `WriteOptions::headerless` (the result is
then not a conforming instance file). The `build_model` example shows the full write path.
