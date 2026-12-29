//! The reader never panics, whatever bytes it is given.
//!
//! Hand-written pathological documents and systematic mutation of valid ones, on stable and
//! on every `cargo test`. The targets under `fuzz/` need nightly and run longer.

#![cfg(feature = "cgmes3")]

mod common;

use cim_kit::cgmes3::SCHEMA;
use cim_kit::error::Rule;
use cim_kit::prelude::*;
use cim_kit::reader::read_into;

const VALID: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:eu="http://iec.ch/TC57/CIM100-European#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#"
         xmlns:dm="http://iec.ch/TC57/61970-552/DifferenceModel/1#"
         xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <md:FullModel rdf:about="urn:uuid:11111111-1111-4111-8111-111111111111">
    <md:Model.scenarioTime>2021-03-25T15:30:00Z</md:Model.scenarioTime>
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0</md:Model.profile>
    <md:Model.DependentOn rdf:resource="urn:uuid:22222222-2222-4222-8222-222222222222"/>
  </md:FullModel>
  <cim:ACLineSegment rdf:ID="_33333333-3333-4333-8333-333333333333">
    <cim:IdentifiedObject.name>Line</cim:IdentifiedObject.name>
    <cim:ACLineSegment.r>1.5</cim:ACLineSegment.r>
    <eu:IdentifiedObject.shortName>L</eu:IdentifiedObject.shortName>
  </cim:ACLineSegment>
  <cim:Terminal rdf:ID="_44444444-4444-4444-8444-444444444444">
    <cim:Terminal.ConductingEquipment rdf:resource="#_33333333-3333-4333-8333-333333333333"/>
    <cim:Terminal.phases rdf:resource="http://iec.ch/TC57/CIM100#PhaseCode.ABC"/>
  </cim:Terminal>
  <cim:Location rdf:ID="_55555555-5555-4555-8555-555555555555">
    <cim:Location.mainAddress rdf:parseType="Resource">
      <cim:StreetAddress.postalCode>1000</cim:StreetAddress.postalCode>
      <cim:StreetAddress.townDetail rdf:parseType="Resource">
        <cim:TownDetail.name>Brussels</cim:TownDetail.name>
      </cim:StreetAddress.townDetail>
    </cim:Location.mainAddress>
  </cim:Location>
</rdf:RDF>"##;

/// Read `bytes` under both strictness settings and exercise everything downstream.
///
/// Any panic here is a bug: the documented contract is an error or a model plus
/// diagnostics, never a crash.
///
/// Returns how many of the two reads succeeded, so a caller can assert that a mutation
/// campaign is still reaching the code past the parser rather than erroring out early.
#[must_use]
fn exercise(bytes: &[u8]) -> usize {
    let mut succeeded = 0;
    for options in [ReadOptions::lenient(), ReadOptions::strict()] {
        let mut ds = Dataset::new(SCHEMA);
        let Ok(outcome) = read_into(&mut ds, bytes, Some("fuzz.xml"), &options) else {
            continue;
        };
        succeeded += 1;

        // Everything the API promises about a successfully read dataset must hold.
        let _ = cim_kit::validate::validate(&ds);
        let _ = ds.dangling_references();
        let _ = cim_kit::InverseIndex::build(&ds);
        let _ = cim_kit::validate::profile_coverage(&ds);
        for (id, o) in ds.iter() {
            assert!(ds.get(id).is_some());
            assert!(
                ds.by_mrid(o.mrid()).is_some(),
                "index disagrees with storage"
            );
            for slot in o.slots() {
                // Every stored attribute id must be one the schema defines, and must be
                // reachable from the object's class.
                let def = SCHEMA.attr(slot.attr);
                assert!(
                    SCHEMA.class(o.class()).all_attrs.contains(&slot.attr),
                    "{} stored on {} which does not have it",
                    def.name,
                    SCHEMA.class(o.class()).name
                );
            }
        }

        // Whatever was read must be writable, and our own output must be readable.
        let mut buf = Vec::new();
        if cim_kit::writer::write(&ds, &mut buf, &WriteOptions::default()).is_ok() {
            // Re-reading with *our* reader is the weaker half of this, and on its own it
            // is the blind spot the well-formedness gate had: a tolerant reader accepting
            // its own output says nothing about anyone else's parser. This campaign is
            // where that matters most — it is the only place that generates untidy input
            // deliberately, so it is the only place a writer defect against untidy input
            // can show up at all.
            let text = String::from_utf8(buf.clone())
                .expect("the writer must produce UTF-8, whatever it was given");
            if let Err(e) = common::check_well_formed(&text) {
                panic!("a mutated document produced output that is not well-formed XML: {e}");
            }

            let mut back = Dataset::new(SCHEMA);
            let again = read_into(&mut back, buf.as_slice(), None, &ReadOptions::lenient())
                .expect("the writer must produce readable output");
            assert!(
                !again.report.has_errors(),
                "re-reading our own output produced errors:\n{}",
                again.report
            );
            assert_eq!(back.len(), ds.len(), "round-trip changed the object count");
        }

        if let Some(diff) = outcome.difference {
            let mut copy = Dataset::new(SCHEMA);
            let _ = read_into(&mut copy, bytes, None, &ReadOptions::lenient());
            let _ = copy.apply_difference(&diff);
        }
    }
    succeeded
}

#[test]
fn pathological_documents_do_not_panic() {
    let cases: &[(&str, &str)] = &[
        ("empty", ""),
        ("whitespace", "   \n\t  "),
        ("not xml", "hello world"),
        ("declaration only", r#"<?xml version="1.0"?>"#),
        ("unclosed root", "<rdf:RDF>"),
        ("unclosed element", "<rdf:RDF><cim:Terminal"),
        (
            "no namespaces",
            "<rdf:RDF><cim:Terminal rdf:ID=\"_x\"/></rdf:RDF>",
        ),
        ("wrong root", "<html><body>not cim</body></html>"),
        (
            "root without namespace declarations",
            r#"<rdf:RDF><md:FullModel rdf:about="urn:uuid:1"/></rdf:RDF>"#,
        ),
        (
            "object without identifier",
            r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <cim:Terminal><cim:IdentifiedObject.name>x</cim:IdentifiedObject.name></cim:Terminal></rdf:RDF>"##,
        ),
        (
            "deeply nested",
            r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <cim:Terminal rdf:ID="_a"><cim:IdentifiedObject.name><b><c><d>x</d></c></b></cim:IdentifiedObject.name></cim:Terminal></rdf:RDF>"##,
        ),
        (
            "attribute without an object",
            r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <cim:ACLineSegment.r>1.0</cim:ACLineSegment.r></rdf:RDF>"##,
        ),
        (
            "difference with no statements",
            r##"<rdf:RDF xmlns:dm="http://iec.ch/TC57/61970-552/DifferenceModel/1#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <dm:DifferenceModel rdf:about="urn:uuid:1"><dm:forwardDifferences rdf:parseType="Statements"/></dm:DifferenceModel></rdf:RDF>"##,
        ),
        (
            "self-referencing object",
            r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <cim:Terminal rdf:ID="_55555555-5555-4555-8555-555555555555">
                <cim:Terminal.ConductingEquipment rdf:resource="#_55555555-5555-4555-8555-555555555555"/>
                </cim:Terminal></rdf:RDF>"##,
        ),
        (
            "duplicate attribute on a single-valued field",
            r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <cim:ACLineSegment rdf:ID="_a"><cim:ACLineSegment.r>1</cim:ACLineSegment.r>
                <cim:ACLineSegment.r>2</cim:ACLineSegment.r></cim:ACLineSegment></rdf:RDF>"##,
        ),
        ("valid", VALID),
    ];

    for (name, src) in cases {
        // A panic in `exercise` fails the test and names the case.
        println!("case: {name}");
        let _ = exercise(src.as_bytes());
    }
    // The valid document must actually be readable, or the corpus proves nothing.
    assert_eq!(
        exercise(VALID.as_bytes()),
        2,
        "the valid document did not read"
    );
}

#[test]
fn every_truncation_is_refused_and_leaves_the_dataset_as_it_was() {
    // Truncation is the failure mode of a stream that dies mid-transfer, and it reaches
    // every parser state in turn. The document ends at `>`, so no proper prefix is a
    // complete document, and none may read: a partial model must never pass as one.
    let bytes = VALID.as_bytes();
    let root = VALID.find("<rdf:RDF").unwrap();
    // The dataset already holds a model; a failed read must not touch it.
    let base = TERMINAL_ONLY.as_bytes();
    for options in [ReadOptions::lenient(), ReadOptions::strict()] {
        let mut ds = Dataset::new(SCHEMA);
        read_into(&mut ds, base, Some("base.xml"), &options).unwrap();
        let before = fingerprint(&ds);
        for cut in 0..bytes.len() {
            let err = read_into(&mut ds, &bytes[..cut], Some("cut.xml"), &options)
                .expect_err("a truncated document was read as complete");
            if cut > root {
                assert!(
                    matches!(err, cim_kit::Error::Truncated { .. }),
                    "cut at {cut}: {err}"
                );
            }
            assert_eq!(
                fingerprint(&ds),
                before,
                "cut at {cut} left something behind"
            );
        }
        // And the whole document still reads.
        read_into(&mut ds, bytes, Some("cut.xml"), &options).unwrap();
        assert_eq!(ds.headers().len(), 2);
    }
}

/// A small model to read truncations into.
const TERMINAL_ONLY: &str = r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#"
         xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <cim:Terminal rdf:ID="_44444444-4444-4444-8444-444444444444">
    <cim:IdentifiedObject.name>T1</cim:IdentifiedObject.name>
  </cim:Terminal>
</rdf:RDF>"##;

/// Everything a read can change about a dataset, compared as text.
fn fingerprint(ds: &Dataset) -> String {
    let mut out = format!(
        "{} objects, {} headers, {} differences, {} conflicts\n",
        ds.len(),
        ds.headers().len(),
        ds.differences().len(),
        ds.merge_conflicts().len()
    );
    for (_, o) in ds.iter() {
        out.push_str(&format!(
            "{} {:?}\n",
            o.mrid(),
            o.values().collect::<Vec<_>>()
        ));
    }
    out
}

#[test]
fn single_byte_corruption_does_not_panic() {
    // Walk one corrupting byte through the document. This reaches malformed tags,
    // broken entities, invalid UTF-8 and truncated attribute values without needing a
    // fuzzer's randomness, and it is fully deterministic.
    let original = VALID.as_bytes();
    let mut readable = 0;
    let mut cases = 0;
    for replacement in [b'<', b'>', b'"', b'&', b'/', 0x00, 0xff] {
        for i in (0..original.len()).step_by(7) {
            let mut bytes = original.to_vec();
            bytes[i] = replacement;
            readable += exercise(&bytes);
            cases += 1;
        }
    }
    println!("{cases} corruptions, {readable} still readable");
    assert!(readable > cases / 4, "too few corruptions produced a model");
}

#[test]
fn deletion_of_each_region_does_not_panic() {
    let original = VALID.as_bytes();
    let chunk = 16;
    for start in (0..original.len()).step_by(chunk) {
        let end = (start + chunk).min(original.len());
        let mut bytes = Vec::with_capacity(original.len());
        bytes.extend_from_slice(&original[..start]);
        bytes.extend_from_slice(&original[end..]);
        let _ = exercise(&bytes);
    }
}

#[test]
fn pathological_sizes_are_handled() {
    // A very long attribute value, a very long element name, and many repetitions of one
    // attribute: each stresses a different growth path.
    let long_value = "x".repeat(1 << 16);
    let doc = format!(
        r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <cim:ACLineSegment rdf:ID="_66666666-6666-4666-8666-666666666666">
    <cim:IdentifiedObject.name>{long_value}</cim:IdentifiedObject.name>
  </cim:ACLineSegment>
</rdf:RDF>"##
    );
    assert_eq!(exercise(doc.as_bytes()), 2, "a long value must still read");

    let long_name = "A".repeat(4096);
    let doc = format!(
        r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <cim:{long_name} rdf:ID="_a"/>
</rdf:RDF>"##
    );
    let _ = exercise(doc.as_bytes());

    let mut repeated = String::from(
        r##"<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <cim:Diagram rdf:ID="_77777777-7777-4777-8777-777777777777">"##,
    );
    for i in 0..5000 {
        repeated.push_str(&format!(
            "<cim:IdentifiedObject.name>n{i}</cim:IdentifiedObject.name>"
        ));
    }
    repeated.push_str("</cim:Diagram></rdf:RDF>");
    assert_eq!(
        exercise(repeated.as_bytes()),
        2,
        "many repetitions must still read"
    );
}

#[test]
fn invalid_utf8_is_an_error_not_a_panic() {
    let mut bytes = VALID.as_bytes().to_vec();
    // Splice an invalid continuation byte into element text.
    if let Some(pos) = VALID.find("Line") {
        bytes[pos] = 0x80;
    }
    let _ = exercise(&bytes);

    // A document that is entirely invalid UTF-8.
    let _ = exercise(&[0xff, 0xfe, 0xfd, 0x00, 0x80, 0x81]);
}

// ---------------------------------------------------------------------------
// Deviations a malformed document produces that a valid one never does
// ---------------------------------------------------------------------------

/// Read `doc` leniently and hand back the model and what the reader had to say.
fn read_lenient(doc: &str, options: &ReadOptions) -> (Dataset, cim_kit::Report) {
    let mut ds = Dataset::new(SCHEMA);
    let outcome = read_into(&mut ds, doc.as_bytes(), Some("probe.xml"), options).expect("read");
    (ds, outcome.report)
}

fn wrap(body: &str) -> String {
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#"
         xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
{body}
</rdf:RDF>"##
    )
}

/// A value is the text of its own element and of no other.
///
/// IEC 61970-552 property elements hold text, one `rdf:resource`, or an inline compound —
/// never mixed content, so nesting markup inside a value is malformed. The nested element is
/// skipped with its content rather than donating its text: `<name><x>ignored</x></name>` is
/// an empty name, not `ignored`.
#[test]
fn markup_nested_inside_a_value_does_not_become_the_value() {
    let doc = wrap(
        r##"  <cim:ACLineSegment rdf:ID="_33333333-3333-4333-8333-333333333333">
    <cim:IdentifiedObject.name><vendor:tag xmlns:vendor="http://v/">ignored</vendor:tag></cim:IdentifiedObject.name>
    <cim:IdentifiedObject.description>kept</cim:IdentifiedObject.description>
  </cim:ACLineSegment>"##,
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::lenient());
    let o = ds
        .by_mrid(&Mrid::parse("33333333-3333-4333-8333-333333333333"))
        .expect("the line");

    assert_eq!(
        o.get(cim_kit::cgmes3::attributes::identified_object::name)
            .and_then(|v| v.as_str()),
        Some(""),
        "the nested element's text is not the value"
    );
    // The property still ends at its own tag, so what follows it is read normally.
    assert_eq!(
        o.get(cim_kit::cgmes3::attributes::identified_object::description)
            .and_then(|v| v.as_str()),
        Some("kept")
    );
    assert!(
        report
            .by_rule(cim_kit::Rule::Structure)
            .any(|d| d.message.contains("inside a value")),
        "the deviation is reported: {report}"
    );
}

/// Objects with no identifier at all are still distinct objects.
///
/// Giving them all the same empty identifier merged them into one, so the later one's
/// values overwrote the earlier one's — under a class they need not even share.
#[test]
fn objects_without_an_identifier_do_not_collapse_into_one() {
    let doc = wrap(
        r##"  <cim:ACLineSegment>
    <cim:IdentifiedObject.name>first</cim:IdentifiedObject.name>
  </cim:ACLineSegment>
  <cim:Terminal>
    <cim:IdentifiedObject.name>second</cim:IdentifiedObject.name>
  </cim:Terminal>"##,
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::lenient());
    assert_eq!(ds.len(), 2, "two elements, two objects");

    let mut names: Vec<&str> = ds
        .iter()
        .filter_map(|(_, o)| {
            o.get(cim_kit::cgmes3::attributes::identified_object::name)?
                .as_str()
        })
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["first", "second"]);

    // Nothing is invented: the stand-in is opaque, not a plausible-looking UUID, so every
    // later check still sees that the document was wrong.
    assert!(ds.iter().all(|(_, o)| !o.mrid().is_uuid()));
    assert_eq!(report.by_rule(cim_kit::Rule::Structure).count(), 2);
}

/// A lenient read answers a broken document with a diagnostic per problem, so the report
/// grows with how broken the input is. Past the limit findings are counted, not recorded.
#[test]
fn the_report_a_broken_document_produces_is_bounded() {
    let mut body = String::new();
    for i in 0..5_000 {
        body.push_str(&format!("  <cim:NoSuchClass{i}/>\n"));
    }
    let doc = wrap(&body);

    let (_, limited) = read_lenient(&doc, &ReadOptions::lenient().with_max_per_rule(100));
    assert_eq!((limited.len(), limited.total()), (100, 5_000));
    assert_eq!(limited.omitted.len(), 1);
    assert!(
        limited
            .to_string()
            .ends_with("warning[CIM0001]: 4900 more, not listed\n")
    );

    let (_, default) = read_lenient(&doc, &ReadOptions::lenient());
    assert_eq!(default.len(), Report::DEFAULT_MAX_PER_RULE);

    // Zero means no limit, for a caller that wants every finding.
    let (_, all) = read_lenient(&doc, &ReadOptions::lenient().with_max_per_rule(0));
    assert_eq!((all.len(), all.total()), (5_000, 5_000));
}

/// However many warnings come first, an error behind them is an error, and is listed.
#[test]
fn warnings_do_not_hide_an_error() {
    let mut body = "  <cim:NoSuchClass/>\n".repeat(10_500);
    body.push_str(
        r##"  <cim:ACLineSegment rdf:ID="_33333333-3333-4333-8333-333333333333">
    <cim:ACLineSegment.r>abc</cim:ACLineSegment.r>
  </cim:ACLineSegment>
"##,
    );
    let (_, report) = read_lenient(&wrap(&body), &ReadOptions::lenient());
    assert!(report.has_errors());
    assert_eq!(report.by_rule(Rule::InvalidValue).count(), 1);
}

/// Conflicts, missing values and dangling references are each listed up to the limit, and
/// every total is what it is without one.
#[test]
fn no_kind_of_finding_uses_up_the_share_of_another() {
    let lines = |name: &str| {
        let line = |i| {
            format!(
                r##"  <cim:ACLineSegment rdf:about="#_33333333-3333-4333-8333-{i:012}">
    <cim:IdentifiedObject.name>{name}</cim:IdentifiedObject.name>
    <cim:Equipment.EquipmentContainer rdf:resource="#_44444444-4444-4444-8444-{i:012}"/>
  </cim:ACLineSegment>
"##
            )
        };
        wrap(&(0..200).map(line).collect::<String>())
    };
    let mut ds = Dataset::new(SCHEMA);
    for doc in [lines("a"), lines("b")] {
        read_into(&mut ds, doc.as_bytes(), None, &ReadOptions::lenient()).unwrap();
    }

    let run = |max| ds.validate_with(&ValidateOptions::thorough().with_max_per_rule(max));
    let all = run(0);
    assert_eq!(all.len(), all.total());
    for max in [1, 100] {
        let limited = run(max);
        assert_eq!(limited.summary(), all.summary());
        for s in [Severity::Error, Severity::Warning, Severity::Info] {
            assert_eq!(limited.count(s), all.count(s));
        }
        for rule in [
            Rule::ConflictingValue,
            Rule::MissingRequired,
            Rule::DanglingReference,
        ] {
            assert_eq!(limited.by_rule(rule).count(), max, "{rule}");
        }
    }
}

// ---------------------------------------------------------------------------
// Entities: never expanded, never fetched, never silent
// ---------------------------------------------------------------------------

/// A DOCTYPE's entities are never expanded, internal (billion laughs) or external (a local
/// file): each reference is kept as text and reported.
#[test]
fn declared_and_external_entities_are_never_expanded() {
    let doc = r##"<?xml version="1.0"?>
<!DOCTYPE rdf:RDF [
  <!ENTITY a "aaaaaaaaaa">
  <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
  <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
  <!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;">
  <!ENTITY secret SYSTEM "file:///etc/passwd">
]>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <cim:ACLineSegment rdf:ID="_66666666-6666-4666-8666-666666666666">
    <cim:IdentifiedObject.name>&d;|&secret;</cim:IdentifiedObject.name>
    <cim:ConductingEquipment.BaseVoltage rdf:resource="#_&secret;"/>
  </cim:ACLineSegment>
</rdf:RDF>"##;
    let (ds, report) = read_lenient(doc, &ReadOptions::lenient());

    let line = ds
        .find(&Mrid::parse("_66666666-6666-4666-8666-666666666666"))
        .and_then(|id| ds.get(id))
        .expect("the line is read");
    let name = line.get(cim_kit::cgmes3::names::attributes::identified_object::name);
    assert_eq!(
        name.and_then(Value::as_str),
        Some("&d;|&secret;"),
        "the references stay text"
    );

    let unexpanded: Vec<_> = report
        .iter()
        .filter(|d| d.message.contains("entity"))
        .collect();
    assert_eq!(
        unexpanded.len(),
        3,
        "each undefined reference — two in text, one in an attribute — is reported: {report:?}"
    );
}

// ---------------------------------------------------------------------------
// The input budget
// ---------------------------------------------------------------------------

/// A document of `size` bytes whose padding is a comment, so it is a valid model of one
/// object however large it is made.
fn padded(id: &str, size: usize) -> String {
    let head = wrap(&format!(
        r#"<cim:ACLineSegment rdf:ID="_{id}"><cim:IdentifiedObject.name>x</cim:IdentifiedObject.name></cim:ACLineSegment>
<!--"#
    ));
    let (open, close) = head.split_at(head.rfind("</rdf:RDF>").unwrap());
    let fill = size.saturating_sub(head.len() + 3);
    format!("{open}{}-->\n{close}", " ".repeat(fill))
}

/// A scratch directory for one test, removed and recreated on entry.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cim-robust-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn too_large(e: &cim_kit::Error) -> (u64, u64) {
    match e {
        cim_kit::Error::InputTooLarge { limit, read, .. } => (*limit, *read),
        other => panic!("expected InputTooLarge, got {other:?}"),
    }
}

/// The default is a number the documentation states, so it is a number a test asserts.
#[test]
fn the_default_budget_is_eight_gibibytes() {
    assert_eq!(ReadOptions::default().max_input_bytes, 8 << 30);
    assert_eq!(ReadOptions::strict().max_input_bytes, 8 << 30);
}

#[test]
fn a_document_over_the_budget_is_refused() {
    const MIB: u64 = 1 << 20;
    let doc = padded("77777777-7777-4777-8777-777777777777", 2 << 20);
    let mut ds = Dataset::new(SCHEMA);
    let options = ReadOptions::lenient().with_max_input_bytes(MIB);
    let err = read_into(&mut ds, doc.as_bytes(), Some("big.xml"), &options).unwrap_err();
    let (limit, read) = too_large(&err);
    assert_eq!(limit, MIB);
    assert!(
        read > MIB && read <= MIB + (64 << 10),
        "overshoot is one buffer, not the file: {read}"
    );
    assert!(err.to_string().contains("big.xml"), "{err}");
    assert!(err.to_string().contains("with_max_input_bytes"), "{err}");

    // Zero is no limit, as for `max_per_rule`.
    let mut ds = Dataset::new(SCHEMA);
    read_into(
        &mut ds,
        doc.as_bytes(),
        None,
        &options.clone().with_max_input_bytes(0),
    )
    .expect("an unlimited read takes it all");
    assert_eq!(ds.len(), 1);
}

/// One budget per load, not per file: three files that each fit are one model that does
/// not. And lenient loading, which turns an unreadable file into a `CIM0022` and carries
/// on, must not do that here — what it would carry on with is part of a model.
#[test]
fn a_directory_shares_one_budget_and_leniency_does_not_hide_it() {
    let dir = scratch("budget-dir");
    for (i, id) in ["11", "22", "33"].iter().enumerate() {
        let id = format!("{id}{id}{id}{id}{id}{id}{id}{id}-1111-4111-8111-111111111111");
        std::fs::write(dir.join(format!("{i}_EQ.xml")), padded(&id, 400 << 10)).unwrap();
    }
    let options = ReadOptions::lenient().with_max_input_bytes(1 << 20);
    let mut ds = Dataset::new(SCHEMA);
    let err = ds
        .load_files(cim_kit::instance_files(&dir).unwrap(), &options)
        .expect_err("the third file exceeds the shared budget");
    too_large(&err);
    assert!(
        err.to_string().contains("2_EQ.xml"),
        "names the file it stopped in: {err}"
    );

    // Each file alone is well inside it.
    let mut one = Dataset::new(SCHEMA);
    one.load_file(&dir.join("0_EQ.xml"), &options)
        .expect("one file fits");
}

/// A decompression bomb: a small archive whose entry inflates far past the budget. What is
/// counted is what the parser receives, so the archive's own size fields — which its
/// author writes — are never consulted. The second half makes them lie.
#[test]
#[cfg(feature = "zip")]
fn an_archive_is_charged_its_decompressed_bytes_whatever_it_declares() {
    use std::io::Write as _;

    let dir = scratch("budget-zip");
    let path = dir.join("bomb.zip");
    let inflated = padded("88888888-8888-4888-8888-888888888888", 64 << 20);
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zw.start_file(
            "EQ.xml",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zw.write_all(inflated.as_bytes()).unwrap();
        zw.finish().unwrap();
    }
    let compressed = std::fs::metadata(&path).unwrap().len();
    assert!(
        compressed < 1 << 20,
        "a real bomb: {compressed} bytes on disk"
    );

    let options = ReadOptions::lenient().with_max_input_bytes(1 << 20);
    let mut ds = Dataset::new(SCHEMA);
    let err = ds.load_file(&path, &options).unwrap_err();
    let (_, read) = too_large(&err);
    assert!(
        read <= (1 << 20) + (64 << 10),
        "stopped at the budget: {read}"
    );

    // Now under-declare the entry's size in both the local header and the central
    // directory. The budget is charged what the parser receives, so the lie changes
    // nothing.
    let mut bytes = std::fs::read(&path).unwrap();
    for (signature, offset) in [(0x0403_4b50_u32, 22), (0x0201_4b50_u32, 24)] {
        let at = bytes
            .windows(4)
            .position(|w| w == signature.to_le_bytes())
            .expect("header present");
        bytes[at + offset..at + offset + 4].copy_from_slice(&1024_u32.to_le_bytes());
    }
    let lying = dir.join("lying.zip");
    std::fs::write(&lying, bytes).unwrap();
    // zip itself refuses an entry that inflates past its declared size, before the budget
    // is reached; either way the lie buys nothing, and it is reported as what it is — a
    // broken archive, naming the entry — rather than as malformed XML.
    // Lenient, the entry is one unreadable file of the set: reported, named, and nothing
    // of it in the model.
    let mut ds = Dataset::new(SCHEMA);
    let load = ds.load_file(&lying, &options).unwrap();
    let d = load
        .report
        .by_rule(cim_kit::Rule::UnreadableFile)
        .next()
        .expect("reported");
    assert!(
        d.message.contains("EQ.xml") && d.message.contains("declared"),
        "{d}"
    );
    assert_eq!(load.failed, [lying.join("EQ.xml")]);
    assert_eq!(ds.len(), 0, "nothing of a refused entry was taken as model");
    // Strict, the load fails.
    let mut ds = Dataset::new(SCHEMA);
    let err = ds
        .load_file(&lying, &ReadOptions::strict().with_max_input_bytes(1 << 20))
        .expect_err("a declared kilobyte that inflates to 64 MiB is refused");
    match &err {
        cim_kit::Error::InputTooLarge { read, .. } => assert_eq!(*read, (1 << 20) + 1),
        cim_kit::Error::Zip(m) => assert!(m.contains("EQ.xml") && m.contains("declared"), "{m}"),
        other => panic!("expected the budget or the archive to refuse it, got {other:?}"),
    }
    assert_eq!(ds.len(), 0);
}

/// Sniffing reads the first MiB and no more: `detect_vintage` sniffs every file of a set
/// before loading any, so an unbounded sniff would be a second, uncounted pass.
#[test]
fn sniffing_reads_a_bounded_prefix() {
    let declared = |pad: usize| {
        format!(
            "<?xml version=\"1.0\"?>\n<!--{}-->\n<rdf:RDF xmlns:cim=\"http://iec.ch/TC57/CIM100#\" xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>",
            " ".repeat(pad)
        )
    };
    let near = cim_kit::reader::sniff(declared(1000).as_bytes()).unwrap();
    assert!(near.is_some(), "a root in the first MiB is found");
    let far = cim_kit::reader::sniff(declared(2 << 20).as_bytes()).unwrap();
    assert!(far.is_none(), "a root past the first MiB is not looked for");
}

// ---------------------------------------------------------------------------
// Namespace scope
// ---------------------------------------------------------------------------

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// The read's error under both strictness settings, which must agree.
fn refused(doc: &str) -> cim_kit::Error {
    let mut errors = [ReadOptions::lenient(), ReadOptions::strict()].map(|options| {
        let mut ds = Dataset::new(SCHEMA);
        let err = read_into(&mut ds, doc.as_bytes(), Some("ns.xml"), &options)
            .expect_err("a namespace error must fail the read");
        assert_eq!(ds.len(), 0);
        err
    });
    let [lenient, strict] = &mut errors;
    assert_eq!(lenient.to_string(), strict.to_string());
    errors.into_iter().next().unwrap()
}

#[test]
fn a_declaration_does_not_reach_the_elements_siblings() {
    // `x` is bound on the first element only, so the second has no namespace.
    let doc = format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}">
  <x:ACLineSegment xmlns:x="http://iec.ch/TC57/CIM100#" rdf:ID="_11111111-1111-4111-8111-111111111111"/>
  <x:ACLineSegment rdf:ID="_22222222-2222-4222-8222-222222222222"/>
</rdf:RDF>"#
    );
    let err = refused(&doc);
    assert!(matches!(err, cim_kit::Error::Xml { .. }), "{err:?}");
    let at = doc.rfind("<x:ACLineSegment").unwrap() as u64;
    assert_eq!(err.position(), Some(at), "{err}");
    let text = err.to_string();
    assert!(
        text.contains("prefix x") && text.contains("ns.xml"),
        "{text}"
    );
}

#[test]
fn a_rebinding_ends_with_its_element() {
    // One object moves `cim` to another namespace for itself; the next is unaffected.
    let doc = format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}" xmlns:cim="http://iec.ch/TC57/CIM100#">
  <cim:Vendor xmlns:cim="http://example.com/vendor#" rdf:ID="_11111111-1111-4111-8111-111111111111">
    <cim:Vendor.note>x</cim:Vendor.note>
  </cim:Vendor>
  <cim:ACLineSegment rdf:ID="_22222222-2222-4222-8222-222222222222"/>
  <cim:Terminal xmlns:cim="http://example.com/vendor#" rdf:ID="_33333333-3333-4333-8333-333333333333"/>
  <cim:Terminal rdf:ID="_44444444-4444-4444-8444-444444444444"/>
</rdf:RDF>"#
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::lenient());
    // The vendor element and the self-closed vendor Terminal are unknown; the rest resolve.
    assert_eq!(ds.len(), 2, "{report}");
    assert_eq!(report.by_rule(Rule::UnknownClass).count(), 2, "{report}");
}

#[test]
fn an_undeclared_attribute_prefix_is_malformed() {
    let err = refused(&format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}" xmlns:cim="http://iec.ch/TC57/CIM100#">
  <cim:Terminal y:foo="1" rdf:ID="_11111111-1111-4111-8111-111111111111"/>
</rdf:RDF>"#
    ));
    assert!(matches!(err, cim_kit::Error::Xml { .. }), "{err:?}");
    assert!(err.to_string().contains("y:foo"), "{err}");
}

#[test]
fn an_undeclared_prefix_is_malformed_even_where_the_reader_skips() {
    // Lenient skips an unknown class's subtree unread, but the document is still not
    // namespace-well-formed. (Strict refuses the class itself first.)
    let doc = format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}" xmlns:cim="http://iec.ch/TC57/CIM100#">
  <cim:Unknown rdf:ID="_11111111-1111-4111-8111-111111111111"><z:a/></cim:Unknown>
</rdf:RDF>"#
    );
    let mut ds = Dataset::new(SCHEMA);
    let err = read_into(&mut ds, doc.as_bytes(), None, &ReadOptions::lenient()).unwrap_err();
    assert!(matches!(err, cim_kit::Error::Xml { .. }), "{err:?}");
}

#[test]
fn forbidden_declarations_are_malformed() {
    for decl in [
        r#"xmlns:p="""#,
        r#"xmlns:xml="http://example.com/""#,
        r#"xmlns:p="http://www.w3.org/XML/1998/namespace""#,
        r#"xmlns:xmlns="http://example.com/""#,
        r#"xmlns="http://www.w3.org/2000/xmlns/""#,
    ] {
        let err = refused(&format!(
            r#"<rdf:RDF xmlns:rdf="{RDF}"><rdf:Description {decl}/></rdf:RDF>"#
        ));
        assert!(matches!(err, cim_kit::Error::Xml { .. }), "{decl}: {err:?}");
    }
}

#[test]
fn the_reserved_and_default_namespaces_behave_as_xml_defines_them() {
    // `xml:` needs no declaration; `xmlns=""` undeclares the default namespace, so an
    // unprefixed element below it is in no namespace and merely unknown.
    let doc = format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}" xmlns="http://iec.ch/TC57/CIM100#" xml:lang="en">
  <Terminal rdf:ID="_11111111-1111-4111-8111-111111111111"/>
  <Terminal xmlns="" rdf:ID="_22222222-2222-4222-8222-222222222222"/>
  <Terminal rdf:ID="_33333333-3333-4333-8333-333333333333"/>
</rdf:RDF>"#
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::lenient());
    assert_eq!(ds.len(), 2, "{report}");
    assert_eq!(report.by_rule(Rule::UnknownClass).count(), 1, "{report}");
}

#[test]
fn an_undeclared_prefix_is_shown_escaped() {
    let err = refused(&format!(
        "<rdf:RDF xmlns:rdf=\"{RDF}\"><a\u{1b}[2J:b/></rdf:RDF>"
    ));
    let text = err.to_string();
    assert!(!text.contains('\u{1b}'), "{text:?}");
}

#[test]
fn declarations_on_a_wrapper_hold_for_the_document_inside_it() {
    let doc = format!(
        r#"<wrap xmlns:rdf="{RDF}" xmlns:cim="http://iec.ch/TC57/CIM100#">
<rdf:RDF>
  <cim:Terminal rdf:ID="_11111111-1111-4111-8111-111111111111"/>
</rdf:RDF>
</wrap>"#
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::strict());
    assert_eq!(ds.len(), 1, "{report}");
}

#[test]
fn a_character_xml_cannot_hold_is_removed_from_an_identifier_and_reported() {
    // Found by the `roundtrip` fuzz target: the identifier with U+0000 was kept, stripped
    // on write, and then collided with the real `_7fae…` in the output.
    let doc = format!(
        "<rdf:RDF xmlns:rdf=\"{RDF}\" xmlns:cim=\"http://iec.ch/TC57/CIM100#\">
  <cim:Terminal rdf:ID=\"_7fae7c9d-952f-4321-830d-aa667d21969d\"/>
  <cim:Terminal rdf:about=\"#_7fae7c9\u{0}d-952f-4321-830d-aa667d21969d\"/>
  <cim:Terminal rdf:ID=\"_baa7aef1-a\u{1e}cd-4981-97c0-ccec7b5ad4e0\"/>
</rdf:RDF>"
    );
    let (ds, report) = read_lenient(&doc, &ReadOptions::lenient());
    assert_eq!(
        report.by_rule(Rule::IllegalXmlCharacter).count(),
        2,
        "{report}"
    );
    assert!(
        ds.iter()
            .all(|(_, o)| !cim_kit::xml::has_illegal(&o.mrid().as_written()))
    );

    let mut out = Vec::new();
    cim_kit::writer::write(&ds, &mut out, &WriteOptions::default()).unwrap();
    let (back, report) = read_lenient(std::str::from_utf8(&out).unwrap(), &ReadOptions::lenient());
    assert!(!report.has_errors(), "{report}");
    assert_eq!(back.len(), ds.len());
}

/// XML allows an attribute once per element. Taking either of two is a guess.
#[test]
fn an_attribute_given_twice_on_one_element_is_malformed() {
    let doc = padded("11111111-1111-4111-8111-111111111111", 0);
    let twice = doc.replacen(" rdf:ID=\"", " rdf:ID=\"_other\" rdf:ID=\"", 1);
    assert_ne!(doc, twice);
    let mut ds = Dataset::new(SCHEMA);
    let err = read_into(&mut ds, twice.as_bytes(), None, &ReadOptions::lenient()).unwrap_err();
    assert!(matches!(err, cim_kit::Error::Xml { .. }), "{err:?}");
    assert!(ds.is_empty());
}

/// A path that is not there is an error from every loading call, naming the path.
#[test]
fn a_missing_path_is_an_error_everywhere() {
    let gone = scratch("missing").join("nowhere");
    let errors = [
        cim_kit::instance_files(&gone).unwrap_err(),
        Dataset::load(SCHEMA, [&gone]).unwrap_err(),
        Dataset::load_dir(SCHEMA, &gone).unwrap_err(),
        Dataset::open(&gone).unwrap_err(),
        Dataset::new(SCHEMA)
            .load_files([&gone], &ReadOptions::strict())
            .unwrap_err(),
    ];
    for e in errors {
        assert!(e.to_string().contains("nowhere"), "{e}");
    }
}

/// One-call loading gives the whole set or an error; the detailed call reads the rest.
#[test]
fn a_set_with_a_truncated_file_is_not_a_smaller_model() {
    let dir = scratch("partial");
    let whole = padded("11111111-1111-4111-8111-111111111111", 0);
    std::fs::write(dir.join("a_EQ.xml"), &whole).unwrap();
    std::fs::write(dir.join("b_EQ.xml"), &whole[..whole.len() - 20]).unwrap();
    let err = Dataset::load_dir(SCHEMA, &dir).unwrap_err();
    assert!(err.to_string().contains("b_EQ.xml"), "{err}");

    let mut ds = Dataset::new(SCHEMA);
    let files = cim_kit::instance_files(&dir).unwrap();
    let load = ds.load_files(files, &ReadOptions::lenient()).unwrap();
    assert_eq!(load.report.by_rule(Rule::UnreadableFile).count(), 1);
    assert_eq!(ds.len(), 1);
}

/// A directory that links to itself is walked once.
#[cfg(unix)]
#[test]
fn a_symbolic_link_cycle_is_walked_once() {
    let dir = scratch("cycle");
    let doc = padded("11111111-1111-4111-8111-111111111111", 0);
    std::fs::write(dir.join("EQ.xml"), doc).unwrap();
    std::os::unix::fs::symlink(&dir, dir.join("again")).unwrap();
    assert_eq!(cim_kit::instance_files(&dir).unwrap().len(), 1);
}

/// An archive says what it is by any of its entries, not by the first.
#[test]
#[cfg(feature = "zip")]
fn an_archive_may_begin_with_something_else() {
    use std::io::Write as _;
    let path = scratch("mixed-zip").join("model.zip");
    let mut zw = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let doc = padded("11111111-1111-4111-8111-111111111111", 0);
    for (name, text) in [("a_notes.xml", "<html/>"), ("b_EQ.xml", doc.as_str())] {
        zw.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(text.as_bytes()).unwrap();
    }
    zw.finish().unwrap();
    assert!(cim_kit::load::detect_file(&path).is_some());
    let mut ds = Dataset::new(SCHEMA);
    let load = ds.load_files([&path], &ReadOptions::lenient()).unwrap();
    assert_eq!(ds.len(), 1);
    assert_eq!(load.report.by_rule(Rule::UnreadableFile).count(), 1);
}
