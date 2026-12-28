//! Difference models (IEC 61970-552 `dm:DifferenceModel`).
//!
//! A difference model expresses a change to a previously exchanged model as a set of
//! statements to retract followed by a set to assert. The corpus ships real ones, so the
//! tests below exercise the published form rather than a synthetic approximation.

#![cfg(feature = "cgmes3")]

mod common;

use cim_kit::cgmes3::{SCHEMA, attributes as attrs};
use cim_kit::diff::DiffOptions;
use cim_kit::header::StatementValue;
use cim_kit::prelude::*;

/// Every value of a model, in a form two datasets can be compared by.
fn projection(ds: &Dataset) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    for (_, o) in ds.iter() {
        let mut values: Vec<String> = o
            .values()
            .map(|(a, v)| {
                format!(
                    "{}={}",
                    SCHEMA.attr(a).name,
                    cim_kit::value::display_value(SCHEMA, v)
                )
            })
            .collect();
        values.sort();
        out.insert(
            format!("{} {}", SCHEMA.class(o.class()).name, o.mrid()),
            values,
        );
    }
    out
}

#[test]
fn reads_a_published_difference_model() {
    let dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS-EQ_diff"
    ));
    let files = common::xml_files(&dir);
    let path = files.first().expect("a diff file");

    let file = std::fs::File::open(path).unwrap();
    let diff = cim_kit::reader::read_difference(
        SCHEMA,
        std::io::BufReader::new(file),
        path.file_name().and_then(|n| n.to_str()),
        &ReadOptions::default(),
    )
    .unwrap()
    .0;

    println!(
        "difference: {} reverse, {} forward statements, {} objects affected",
        diff.reverse.len(),
        diff.forward.len(),
        diff.affected_objects().len()
    );
    assert!(
        !diff.reverse.is_empty() || !diff.forward.is_empty(),
        "difference model carried no statements"
    );

    // The header must survive: it declares what the difference supersedes.
    assert_eq!(diff.header.kind, cim_kit::ModelKind::Difference);
    assert!(
        !diff.header.supersedes.is_empty(),
        "a difference model names the model it supersedes"
    );
    assert!(!diff.header.profiles.is_empty());

    // Every statement must name a resolvable predicate.
    for s in diff
        .reverse
        .iter()
        .chain(&diff.forward)
        .flat_map(|d| &d.statements)
    {
        assert!(
            SCHEMA.find_attr(&s.ns, &s.name).is_some(),
            "unknown property {} in {}",
            s.name,
            s.ns
        );
    }
}

#[test]
fn applying_a_difference_changes_the_model_and_reverses_cleanly() {
    let base_dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS"
    ));
    let diff_dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS-EQ_diff"
    ));

    let mut ds = Dataset::new(SCHEMA);
    ds.load_files(common::xml_files(&base_dir), &ReadOptions::lenient())
        .unwrap();

    let diff_path = common::xml_files(&diff_dir).remove(0);
    let diff = cim_kit::reader::read_difference(
        SCHEMA,
        std::io::BufReader::new(std::fs::File::open(&diff_path).unwrap()),
        None,
        &ReadOptions::default(),
    )
    .unwrap()
    .0;

    // Record the values the difference is going to touch.
    let before: Vec<(Mrid, String, Option<String>)> = diff
        .forward
        .iter()
        .flat_map(|d| d.statements.iter().map(move |s| (&d.subject, s)))
        .filter_map(|(subject, s)| {
            let attr = SCHEMA.find_attr(&s.ns, &s.name)?;
            let obj = ds.by_mrid(subject)?;
            Some((
                subject.clone(),
                s.name.clone(),
                obj.get(attr)
                    .map(|v| cim_kit::value::display_value(SCHEMA, v)),
            ))
        })
        .collect();

    let report = ds.apply_difference(&diff).unwrap();
    println!(
        "applied difference: {} diagnostics ({} errors)",
        report.len(),
        report.count(Severity::Error)
    );
    assert!(!report.has_errors(), "{report}");

    // Every forward statement must now be reflected in the model.
    let mut changed = 0;
    let asserted = diff
        .forward
        .iter()
        .flat_map(|d| d.statements.iter().map(move |s| (&d.subject, s)));
    for (subject, s) in asserted {
        let Some(attr) = SCHEMA.find_attr(&s.ns, &s.name) else {
            continue;
        };
        let obj = ds
            .by_mrid(subject)
            .unwrap_or_else(|| panic!("{subject} absent after applying difference"));
        let stored = obj
            .get(attr)
            .map(|v| cim_kit::value::display_value(SCHEMA, v))
            .expect("forward statement must be asserted");
        // Compare in the same normalized form the library stores: references become
        // canonical mRIDs, enumeration IRIs become their qualified literal name, and
        // numbers are compared numerically since parsing normalizes their lexical form.
        let expected = match &s.value {
            StatementValue::Literal(t) => t.trim().to_owned(),
            StatementValue::Resource(iri) => match SCHEMA.attr(attr).kind {
                cim_kit::schema::AttrKind::Enumeration(_) => iri
                    .rsplit_once('#')
                    .map(|(_, l)| l.to_owned())
                    .unwrap_or_else(|| iri.clone()),
                _ => Mrid::parse(iri).canonical(),
            },
            StatementValue::Compound(_) => panic!("no published change set has one"),
        };
        let matches = stored == expected
            || match (stored.parse::<f64>(), expected.parse::<f64>()) {
                (Ok(a), Ok(b)) => (a - b).abs() < 1e-9,
                _ => false,
            };
        assert!(
            matches,
            "{subject}.{}: stored {stored:?} != {expected:?}",
            s.name
        );
        changed += 1;
    }
    assert!(changed > 0, "difference asserted nothing");
    println!("{changed} forward statements verified in the model");

    // At least one value must genuinely differ from the base model, otherwise the test
    // would pass on a no-op difference.
    let differing = before
        .iter()
        .filter(|(mrid, pred, old)| {
            let attr = SCHEMA
                .find_attr("http://iec.ch/TC57/CIM100#", pred)
                .or_else(|| SCHEMA.find_attr("http://iec.ch/TC57/CIM100-European#", pred));
            match (attr, ds.by_mrid(mrid)) {
                (Some(a), Some(o)) => {
                    o.get(a).map(|v| cim_kit::value::display_value(SCHEMA, v)) != *old
                }
                _ => false,
            }
        })
        .count();
    println!("{differing} values actually changed");
    assert!(differing > 0, "difference did not modify any value");
}

#[test]
fn reverse_statements_retract_values() {
    // A synthetic difference exercises retraction precisely, which the published diffs
    // do only incidentally.
    let doc = r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#"
         xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <md:FullModel rdf:about="urn:uuid:11111111-1111-4111-8111-111111111111">
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0</md:Model.profile>
  </md:FullModel>
  <cim:ACLineSegment rdf:ID="_22222222-2222-4222-8222-222222222222">
    <cim:IdentifiedObject.name>Line A</cim:IdentifiedObject.name>
    <cim:ACLineSegment.r>1.5</cim:ACLineSegment.r>
  </cim:ACLineSegment>
</rdf:RDF>"##;

    let diff_doc = r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#"
         xmlns:dm="http://iec.ch/TC57/61970-552/DifferenceModel/1#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#"
         xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <dm:DifferenceModel rdf:about="urn:uuid:33333333-3333-4333-8333-333333333333">
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0</md:Model.profile>
    <md:Model.Supersedes rdf:resource="urn:uuid:11111111-1111-4111-8111-111111111111"/>
    <dm:reverseDifferences rdf:parseType="Statements">
      <rdf:Description rdf:about="#_22222222-2222-4222-8222-222222222222">
        <cim:ACLineSegment.r>1.5</cim:ACLineSegment.r>
      </rdf:Description>
    </dm:reverseDifferences>
    <dm:forwardDifferences rdf:parseType="Statements">
      <rdf:Description rdf:about="#_22222222-2222-4222-8222-222222222222">
        <cim:ACLineSegment.r>2.75</cim:ACLineSegment.r>
      </rdf:Description>
    </dm:forwardDifferences>
  </dm:DifferenceModel>
</rdf:RDF>"##;

    let mut ds = Dataset::new(SCHEMA);
    cim_kit::reader::read_into(
        &mut ds,
        doc.as_bytes(),
        Some("base.xml"),
        &ReadOptions::strict(),
    )
    .unwrap();

    let r_attr = SCHEMA
        .find_attr("http://iec.ch/TC57/CIM100#", "ACLineSegment.r")
        .unwrap();
    let subject = Mrid::parse("22222222-2222-4222-8222-222222222222");
    assert_eq!(
        ds.by_mrid(&subject).unwrap().get(r_attr).unwrap().as_f64(),
        Some(1.5)
    );

    let diff = cim_kit::reader::read_difference(
        SCHEMA,
        diff_doc.as_bytes(),
        Some("diff.xml"),
        &ReadOptions::default(),
    )
    .unwrap()
    .0;
    assert_eq!(diff.reverse.len(), 1);
    assert_eq!(diff.forward.len(), 1);

    let report = ds.apply_difference(&diff).unwrap();
    assert!(!report.has_errors(), "{report}");

    // The old value was retracted and the new one asserted — exactly one remains.
    let obj = ds.by_mrid(&subject).unwrap();
    assert_eq!(obj.count(r_attr), 1, "retraction left a stale value behind");
    assert_eq!(obj.get(r_attr).unwrap().as_f64(), Some(2.75));
}

// ---------------------------------------------------------------------------
// Computing a difference
// ---------------------------------------------------------------------------

/// The property that makes a computed change set worth anything: applying it works.
///
/// `base.difference_to(&target)` is only correct if feeding the result back through
/// `apply_difference` turns the base into the target — every value present, none left over,
/// classes included. Anything less and the change set is a plausible-looking document that
/// silently loses data, which is the failure mode a hand-checked example would not catch.
#[test]
fn a_computed_difference_turns_the_base_into_the_target() {
    let base_dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS"
    ));
    let diff_dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS-EQ_diff"
    ));

    // Build a genuinely different target by applying a published change set to the base.
    let mut base = Dataset::new(SCHEMA);
    base.load_files(common::xml_files(&base_dir), &ReadOptions::lenient())
        .unwrap();
    let mut target = Dataset::new(SCHEMA);
    target
        .load_files(common::xml_files(&base_dir), &ReadOptions::lenient())
        .unwrap();
    let published = cim_kit::reader::read_difference(
        SCHEMA,
        std::io::BufReader::new(std::fs::File::open(&common::xml_files(&diff_dir)[0]).unwrap()),
        None,
        &ReadOptions::default(),
    )
    .unwrap()
    .0;
    assert!(!target.apply_difference(&published).unwrap().has_errors());
    assert_ne!(
        projection(&base),
        projection(&target),
        "the two models must actually differ"
    );

    // Now recover the change from the two states, and check it reproduces the target.
    let computed = base
        .difference_to(&target, &DiffOptions::default())
        .unwrap();
    println!(
        "computed: {} reverse, {} forward ({} added, {} removed, {} changed)",
        computed.model.reverse.len(),
        computed.model.forward.len(),
        computed.added,
        computed.removed,
        computed.changed
    );
    assert!(!computed.is_empty(), "no change was detected");

    let report = base.apply_difference(&computed.model).unwrap();
    assert!(!report.has_errors(), "{report}");
    assert_eq!(
        projection(&base),
        projection(&target),
        "applying the computed difference did not reproduce the target"
    );
    assert_eq!(base.content_id(), target.content_id());

    // And a model differs from itself by nothing at all.
    let none = target
        .difference_to(&target, &DiffOptions::default())
        .unwrap();
    assert!(none.is_empty(), "a model differs from itself");
}

/// Additions, removals, edits, repeated values and a class change, each on purpose.
#[test]
fn a_computed_difference_covers_every_kind_of_change() {
    use cim_kit::cgmes3::{attributes as attrs, classes};
    use cim_kit::object::Object;
    use cim_kit::value::Value;

    let a = Mrid::parse("11111111-1111-4111-8111-111111111111");
    let b = Mrid::parse("22222222-2222-4222-8222-222222222222");
    let c = Mrid::parse("33333333-3333-4333-8333-333333333333");

    let mut base = Dataset::new(SCHEMA);
    // `a`: an attribute will change. `b`: the object goes away. `c` is not there yet.
    let mut o = Object::new(classes::ACLineSegment, a.clone());
    o.set(attrs::identified_object::name, Value::Text("L".into()));
    o.set(attrs::ac_line_segment::r, Value::from(1.5));
    base.insert(o);
    let mut o = Object::new(classes::Breaker, b.clone());
    o.set(attrs::identified_object::name, Value::Text("BR".into()));
    base.insert(o);

    let mut target = Dataset::new(SCHEMA);
    let mut o = Object::new(classes::ACLineSegment, a.clone());
    o.set(attrs::identified_object::name, Value::Text("L".into()));
    o.set(attrs::ac_line_segment::r, Value::from(2.75));
    target.insert(o);
    let mut o = Object::new(classes::Disconnector, c.clone());
    o.set(attrs::identified_object::name, Value::Text("DS".into()));
    target.insert(o);

    let d = base
        .difference_to(&target, &DiffOptions::default())
        .unwrap();
    assert_eq!((d.added, d.removed, d.changed), (1, 1, 1));

    // The change set must survive a trip through the serialized form, because that is how
    // it is actually delivered.
    let mut xml = Vec::new();
    cim_kit::writer::write_difference(SCHEMA, &d.model, &mut xml, &Default::default()).unwrap();
    let xml = String::from_utf8(xml).unwrap();
    common::assert_well_formed("computed difference", &xml);
    let reread =
        cim_kit::reader::read_difference(SCHEMA, xml.as_bytes(), None, &ReadOptions::default())
            .unwrap()
            .0;

    let report = base.apply_difference(&reread).unwrap();
    assert!(!report.has_errors(), "{report}");
    assert!(base.by_mrid(&b).is_none(), "the removed object is gone");
    assert_eq!(base.content_id(), target.content_id());
    assert_eq!(projection(&base), projection(&target));
}

/// A change set restricted to a profile carries that profile's values and no others.
#[test]
fn a_computed_difference_can_be_restricted_to_one_profile() {
    let base_dir = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS"
    ));
    let files = common::xml_files(&base_dir);

    let mut base = Dataset::new(SCHEMA);
    base.load_files(&files, &ReadOptions::lenient()).unwrap();
    let mut target = Dataset::new(SCHEMA);
    target.load_files(&files, &ReadOptions::lenient()).unwrap();

    // Change one Steady State Hypothesis value.
    let ssh = SCHEMA.profile_by_keyword("SSH").unwrap();
    let eq = SCHEMA.profile_by_keyword("EQ").unwrap();
    let attr = SCHEMA
        .find_attr("http://iec.ch/TC57/CIM100#", "RotatingMachine.p")
        .unwrap();
    let victim = target
        .iter()
        .find(|(_, o)| o.has(attr))
        .map(|(id, _)| id)
        .expect("the model sets RotatingMachine.p");
    let old = target
        .get(victim)
        .unwrap()
        .get(attr)
        .unwrap()
        .as_f64()
        .unwrap();
    target
        .get_mut(victim)
        .unwrap()
        .set_in(ssh.mask(), attr, cim_kit::Value::from(old + 1.0));

    let in_ssh = base
        .difference_to(&target, &DiffOptions::default().profiles(ssh.mask()))
        .unwrap();
    assert!(
        !in_ssh.is_empty(),
        "the SSH change is missing from an SSH diff"
    );

    let in_eq = base
        .difference_to(&target, &DiffOptions::default().profiles(eq.mask()))
        .unwrap();
    assert!(
        in_eq.is_empty(),
        "an SSH-only change leaked into an Equipment change set: {} statements",
        in_eq.model.forward.len()
    );
}

/// A change file is re-exported as itself, even when its header carries no identifier.
///
/// An `md:DifferenceModel` without `rdf:about` is tolerated (`CIM0013`), so its statements
/// cannot be matched to their header by identifier alone.
#[test]
fn a_change_file_without_an_identifier_is_still_re_exported() {
    const NS: &str = "http://iec.ch/TC57/CIM100#";
    const SUBJECT: &str = "22222222-2222-4222-8222-222222222222";
    let change = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#"
         xmlns:dm="http://iec.ch/TC57/61970-552/DifferenceModel/1#">
  <dm:DifferenceModel>
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/SteadyStateHypothesis-EU/3.0</md:Model.profile>
    <dm:forwardDifferences rdf:parseType="Statements">
      <rdf:Description rdf:about="#_{SUBJECT}">
        <cim:Equipment.inService>true</cim:Equipment.inService>
      </rdf:Description>
    </dm:forwardDifferences>
  </dm:DifferenceModel>
</rdf:RDF>
"##
    );
    let dir = std::env::temp_dir().join(format!("cim-diff-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("in")).unwrap();
    std::fs::write(dir.join("in/change_DIFF.xml"), change).unwrap();

    let ds = Dataset::load_dir(SCHEMA, dir.join("in")).unwrap();
    assert_eq!(ds.differences().len(), 1);
    assert!(
        ds.headers()[0].id.is_none(),
        "this test is about a header with no identifier"
    );

    let saved = ds.save_as_loaded(&dir.join("out")).unwrap();
    assert!(
        saved.skipped.is_empty(),
        "the change file was dropped: {:?}",
        saved.skipped
    );
    assert_eq!(saved.written.len(), 1, "{saved:?}");

    let text = std::fs::read_to_string(&saved.written[0]).unwrap();
    common::assert_well_formed("re-exported change file", &text);
    assert!(text.contains("dm:forwardDifferences"), "{text}");
    assert!(text.contains("Equipment.inService"), "{text}");
    // Re-reading it gives the statement back.
    let again = Dataset::load_dir(SCHEMA, dir.join("out")).unwrap();
    assert_eq!(again.differences().len(), 1);
    assert_eq!(again.differences()[0].forward.len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// A change set knows what it changes
// ---------------------------------------------------------------------------

fn read_change(text: &str) -> cim_kit::header::DifferenceModel {
    cim_kit::reader::read_difference(
        SCHEMA,
        text.as_bytes(),
        Some("change.xml"),
        &ReadOptions::default(),
    )
    .unwrap()
    .0
}

fn read_change_file(path: &std::path::Path) -> cim_kit::header::DifferenceModel {
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    cim_kit::reader::read_difference(SCHEMA, file, None, &ReadOptions::default())
        .unwrap()
        .0
}

fn loaded(dir: &std::path::Path) -> Dataset {
    let mut ds = Dataset::new(SCHEMA);
    ds.load_files(common::xml_files(dir), &ReadOptions::lenient())
        .unwrap();
    ds
}

/// Why the change set was refused.
fn refusal(outcome: cim_kit::Result<cim_kit::Report>) -> String {
    match outcome {
        Err(e @ cim_kit::Error::NotApplicable { .. }) => e.to_string(),
        other => panic!("applied: {other:?}"),
    }
}

/// A one-object EQ document whose header has identifier `model`.
fn model_doc(model: &str, r: &str) -> String {
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#">
  <md:FullModel rdf:about="urn:uuid:{model}">
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0</md:Model.profile>
  </md:FullModel>
  <cim:ACLineSegment rdf:ID="_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa">
    <cim:ACLineSegment.r>{r}</cim:ACLineSegment.r>
  </cim:ACLineSegment>
</rdf:RDF>"##
    )
}

fn model(model: &str, r: &str) -> Dataset {
    let mut ds = Dataset::new(SCHEMA);
    cim_kit::reader::read_into(
        &mut ds,
        model_doc(model, r).as_bytes(),
        Some("EQ.xml"),
        &ReadOptions::default(),
    )
    .unwrap();
    ds
}

/// A change set setting `r` from `from` to `to`, superseding `base`, with `precondition`
/// (a value of `r` that must hold) if given.
fn change(base: &str, from: &str, to: &str, precondition: Option<&str>) -> String {
    let pre = precondition.map_or(String::new(), |p| {
        format!(
            r##"<rdf:Description rdf:about="#_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"><cim:ACLineSegment.r>{p}</cim:ACLineSegment.r></rdf:Description>"##
        )
    });
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:cim="http://iec.ch/TC57/CIM100#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#" xmlns:dm="http://iec.ch/TC57/61970-552/DifferenceModel/1#">
  <dm:DifferenceModel rdf:about="urn:uuid:cccccccc-cccc-4ccc-8ccc-cccccccccccc">
    <md:Model.Supersedes rdf:resource="urn:uuid:{base}"/>
    <dm:preconditions rdf:parseType="Statements">{pre}</dm:preconditions>
    <dm:reverseDifferences rdf:parseType="Statements">
      <rdf:Description rdf:about="#_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"><cim:ACLineSegment.r>{from}</cim:ACLineSegment.r></rdf:Description>
    </dm:reverseDifferences>
    <dm:forwardDifferences rdf:parseType="Statements">
      <rdf:Description rdf:about="#_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"><cim:ACLineSegment.r>{to}</cim:ACLineSegment.r></rdf:Description>
    </dm:forwardDifferences>
  </dm:DifferenceModel>
</rdf:RDF>"##
    )
}

const BASE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";

/// The published NL Equipment change set is refused by the BE model set before anything
/// changes. Against its own base it applies, once: its base is then no longer the state the
/// dataset holds.
#[test]
fn a_published_change_set_applies_to_its_base_and_to_nothing_else() {
    let nl = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS"
    ));
    let be = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-BE-MAS"
    ));
    let change = require_corpus!(common::cgmes3_model(
        "MicroGrid/MicroGid-BaseCase/MicroGrid-NL-MAS-EQ_diff"
    ));
    let diff = read_change_file(&common::xml_files(&change)[0]);

    let mut wrong = loaded(&be);
    let before = projection(&wrong);
    let why = refusal(wrong.apply_difference(&diff));
    assert!(why.contains("87da6373"), "names what it supersedes: {why}");
    assert_eq!(projection(&wrong), before, "nothing was applied");

    let mut right = loaded(&nl);
    let report = right.apply_difference(&diff).unwrap();
    assert!(!report.has_errors(), "{report}");
    // The second application finds its base replaced.
    refusal(right.apply_difference(&diff));
}

/// Every change set ENTSO-E publishes for CGMES 3.0 names a base that is published beside
/// it, and applies to it without a refusal. A check that refused one of these would be a
/// check nobody could leave on.
#[test]
fn every_published_change_set_applies_to_its_own_base() {
    let root = require_corpus!(common::cgmes3_model("MicroGrid/MicroGid-BaseCase"));
    let dirs: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    let (changes, bases): (Vec<_>, Vec<_>) = dirs
        .iter()
        .partition(|p| p.to_string_lossy().to_ascii_lowercase().contains("diff"));
    assert!(!changes.is_empty());

    for dir in changes {
        let diff = read_change_file(&common::xml_files(dir)[0]);
        assert!(
            !diff.header.supersedes.is_empty(),
            "{} names its base",
            dir.display()
        );
        let home = bases.iter().find(|b| {
            let ds = loaded(b);
            diff.header
                .supersedes
                .iter()
                .all(|id| ds.model_ids().any(|m| m == id))
        });
        let home = home
            .unwrap_or_else(|| panic!("{}: no published model set holds its base", dir.display()));
        loaded(home)
            .apply_difference(&diff)
            .unwrap_or_else(|e| panic!("{} on {}: {e}", dir.display(), home.display()));
    }
}

#[test]
fn a_change_set_needs_its_base_only_when_both_sides_can_say_what_it_is() {
    // The right base.
    let mut ds = model(BASE, "1");
    assert!(
        !ds.apply_difference(&read_change(&change(BASE, "1", "2", None)))
            .unwrap()
            .has_errors()
    );

    // A model built in memory has no header identifier: nothing to compare, nothing refused.
    let mut built = Dataset::new(SCHEMA);
    let mut line = cim_kit::object::Object::new(
        cim_kit::cgmes3::names::classes::ACLineSegment,
        Mrid::parse("_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
    );
    line.set(
        attrs::ac_line_segment::r,
        Value::Float(cim_kit::value::Real::new(1.0)),
    );
    built.insert(line);
    let report = built
        .apply_difference(&read_change(&change(OTHER, "1", "2", None)))
        .unwrap();
    assert!(!report.has_errors(), "{report}");

    // A change set naming no base is not checked either.
    let mut unnamed = read_change(&change(OTHER, "1", "2", None));
    unnamed.header.supersedes.clear();
    let mut ds = model(BASE, "1");
    assert!(
        !ds.apply_difference(&unnamed).unwrap().has_errors(),
        "clearing the base is the bypass"
    );
}

#[test]
fn preconditions_are_kept_and_enforced() {
    let diff = read_change(&change(BASE, "1", "2", Some("1")));
    assert_eq!(diff.preconditions.len(), 1, "read, not dropped");

    // Written and read back.
    let mut out = Vec::new();
    cim_kit::writer::write_difference(SCHEMA, &diff, &mut out, &WriteOptions::default()).unwrap();
    let again = read_change(std::str::from_utf8(&out).unwrap());
    assert_eq!(
        again.preconditions, diff.preconditions,
        "survives a round trip"
    );

    let mut holds = model(BASE, "1");
    assert!(!holds.apply_difference(&diff).unwrap().has_errors());

    let mut fails = model(BASE, "5");
    let before = projection(&fails);
    let why = refusal(fails.apply_difference(&read_change(&change(BASE, "5", "2", Some("1")))));
    assert!(why.contains("precondition"), "{why}");
    assert_eq!(projection(&fails), before);
}

/// A retraction that does not hold is reported, not refused: published change sets
/// reconcile files that disagree.
#[test]
fn a_retraction_that_does_not_hold_is_reported() {
    let mut ds = model(BASE, "1");
    let report = ds
        .apply_difference(&read_change(&change(BASE, "9", "2", None)))
        .unwrap();
    assert!(!report.has_errors(), "a warning, not an error: {report}");
    assert!(
        report.iter().any(|d| d.message.contains("ACLineSegment.r")),
        "the statement is named: {report}"
    );
}

/// `Supersedes` names the base — what the change replaces — as every published change set
/// does.
#[test]
fn a_computed_change_set_names_its_base() {
    let base = model(BASE, "1");
    let target = model(OTHER, "2");
    let diff = base
        .difference_to(&target, &DiffOptions::default())
        .unwrap()
        .model;
    assert_eq!(
        diff.header.supersedes,
        vec![Mrid::parse(&format!("urn:uuid:{BASE}"))]
    );

    assert!(
        !model(BASE, "1")
            .apply_difference(&diff)
            .unwrap()
            .has_errors()
    );
    // Not onto the target.
    refusal(model(OTHER, "2").apply_difference(&diff));

    // The target is one model, and a change set is another document of it: IEC 61970-552
    // gives both one identifier.
    assert_eq!(diff.header.id, target.headers()[0].id);

    // A target nothing names is identified by the change: two bases, two change sets.
    let edited = |from: &str, r: &str| {
        let base = model(from, r);
        let mut target = base.clone();
        let id = target.iter().next().unwrap().0;
        let r = Value::from(7.0);
        target
            .get_mut(id)
            .unwrap()
            .set(attrs::ac_line_segment::r, r);
        base.difference_to(&target, &DiffOptions::default())
            .unwrap()
            .model
            .header
    };
    let (first, second) = (edited(BASE, "1"), edited(OTHER, "3"));
    assert_ne!(first.id, second.id);
    assert_ne!(first.id, Some(Mrid::parse(BASE)), "changed data, new model");
    assert_eq!(first.id, edited(BASE, "1").id, "and reproducible");
}

/// An absolute IRI has no `rdf:ID` form (`rdf:ID` is an `NCName`), so a change set that adds
/// such an object refers to it, in the model as in the document.
#[test]
fn an_object_named_by_an_iri_is_the_same_in_the_change_set_and_its_document() {
    let doc = model_doc("11111111-0000-4000-8000-000000000001", "1");
    let named = doc.replace(
        "</rdf:RDF>",
        "<cim:Disconnector rdf:about=\"http://example.org/grid#D1\">\
         <cim:IdentifiedObject.name>D1</cim:IdentifiedObject.name>\
         </cim:Disconnector></rdf:RDF>",
    );
    assert_ne!(doc, named);
    let read = |text: &str| {
        let mut ds = Dataset::new(SCHEMA);
        let options = cim_kit::reader::ReadOptions::strict();
        cim_kit::reader::read_into(&mut ds, text.as_bytes(), None, &options).unwrap();
        ds
    };
    let (base, target) = (read(&doc), read(&named));
    let change = base.difference_to(&target, &Default::default()).unwrap();
    let mut out = Vec::new();
    cim_kit::writer::write_difference(SCHEMA, &change.model, &mut out, &Default::default())
        .unwrap();
    let back = read_change(std::str::from_utf8(&out).unwrap());
    assert_eq!(back.forward, change.model.forward);
}

/// Its result would carry the identifier of the state it changed.
#[test]
fn a_change_set_that_supersedes_itself_is_refused() {
    let mut ds = model(BASE, "1");
    let mut diff = read_change(&change(BASE, "1", "2", None));
    diff.header.id = diff.header.supersedes.first().cloned();
    let before = projection(&ds);
    let why = refusal(ds.apply_difference(&diff));
    assert!(why.contains("supersedes itself"), "{why}");
    assert_eq!(projection(&ds), before);
}
