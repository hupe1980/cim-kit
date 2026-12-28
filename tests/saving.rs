//! What is in the model is in the files: every value of every object, or a count of what is
//! not.

#![cfg(feature = "cgmes3")]

mod common;

use cim_kit::cgmes3::{SCHEMA, attributes as attrs, classes};
use cim_kit::object::Object;
use cim_kit::prelude::*;

fn profile(keyword: &str) -> cim_kit::ProfileId {
    SCHEMA.profile_by_keyword(keyword).unwrap()
}

/// The export of one profile, as text.
fn export(ds: &Dataset, keyword: &str) -> String {
    let mut out = Vec::new();
    cim_kit::writer::write_profile(ds, profile(keyword), &mut out, &WriteOptions::default())
        .unwrap();
    String::from_utf8(out).unwrap()
}

/// An object's own class is what an Equipment file says of it, whatever is missing.
///
/// Steady State Hypothesis writes `cim:Equipment` for a class it does not know; Equipment
/// introduces the class, and a base class there would lose the type.
#[test]
fn an_incomplete_object_keeps_its_class_in_the_file_that_introduces_it() {
    for class in (0..SCHEMA.classes.len() as u16).map(cim_kit::ClassId) {
        let def = SCHEMA.class(class);
        // The model header vocabulary is a schema too, and its classes are no objects.
        let header = def.name.ends_with("Model") || def.name == "Statements";
        if !def.concrete || def.compound || def.defined_in == 0 || header {
            continue;
        }
        let mut ds = Dataset::new(SCHEMA);
        // What every base class asks for, and nothing its own class does.
        let mut o = Object::new(class, Mrid::from_uuid_bytes([7; 16]));
        for attr in [
            attrs::identified_object::mRID,
            attrs::identified_object::name,
        ] {
            if def.all_attrs.contains(&attr) {
                o.set(attr, Value::from("x".to_owned()));
            }
        }
        ds.insert(o);
        // Alone, and in a file that serves another profile too.
        for (i, other) in SCHEMA.profiles.iter().enumerate() {
            let mut out = Vec::new();
            let options = WriteOptions {
                profiles: def.defined_in | 1 << i,
                ..Default::default()
            };
            cim_kit::writer::write(&ds, &mut out, &options).unwrap();
            let mut back = Dataset::new(SCHEMA);
            cim_kit::reader::read_into(&mut back, out.as_slice(), None, &ReadOptions::strict())
                .unwrap();
            let written = back
                .iter()
                .next()
                .map(|(_, o)| SCHEMA.class(o.class()).name);
            assert_eq!(
                written,
                Some(def.name),
                "in a file also serving {}",
                other.keyword
            );
        }
    }
}

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const EQ: &str = "http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0";
const SSH: &str = "http://iec.ch/TC57/ns/CIM/SteadyStateHypothesis-EU/3.0";

fn document(model: &str, profile: &str, body: &str) -> String {
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="http://iec.ch/TC57/CIM100#"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#">
  <md:FullModel rdf:about="urn:uuid:{model}">
    <md:Model.modelingAuthoritySet>http://example.invalid/tso</md:Model.modelingAuthoritySet>
    <md:Model.profile>{profile}</md:Model.profile>
  </md:FullModel>
{body}</rdf:RDF>
"##
    )
}

/// Write `files` to a fresh directory and load it.
fn loaded(name: &str, files: &[(&str, String)]) -> (std::path::PathBuf, Dataset) {
    let dir = std::env::temp_dir().join(format!("cim-saving-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("in")).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join("in").join(file), text).unwrap();
    }
    let ds = Dataset::load_dir(SCHEMA, dir.join("in")).unwrap();
    (dir, ds)
}

fn breaker_set(name: &str) -> (std::path::PathBuf, Dataset) {
    let eq = format!(
        "  <cim:Breaker rdf:ID=\"_{A}\">\n    \
         <cim:IdentifiedObject.name>B1</cim:IdentifiedObject.name>\n  </cim:Breaker>\n"
    );
    let ssh = format!(
        "  <cim:Breaker rdf:about=\"#_{A}\">\n    \
         <cim:Switch.open>false</cim:Switch.open>\n  </cim:Breaker>\n"
    );
    loaded(
        name,
        &[
            (
                "EQ.xml",
                document("aaaaaaaa-0000-4000-8000-000000000001", EQ, &eq),
            ),
            (
                "SSH.xml",
                document("aaaaaaaa-0000-4000-8000-000000000002", SSH, &ssh),
            ),
        ],
    )
}

fn read(dir: &std::path::Path, file: &str) -> String {
    std::fs::read_to_string(dir.join("out").join(file)).unwrap()
}

#[test]
fn a_model_of_operating_values_alone_is_exported() {
    let ssh = format!(
        "  <cim:Breaker rdf:about=\"#_{A}\">\n    \
         <cim:Switch.open>true</cim:Switch.open>\n  </cim:Breaker>\n"
    );
    let (dir, ds) = loaded("ssh-only", &[("SSH.xml", document(B, SSH, &ssh))]);
    assert!(export(&ds, "SSH").contains("<cim:Switch.open>true"));

    let saved = ds.save_all_profiles(&dir.join("out"), "Model").unwrap();
    assert!(saved.is_complete(), "{saved:?}");
    let back = Dataset::load_dir(SCHEMA, dir.join("out")).unwrap();
    assert_eq!(back.content_id(), ds.content_id());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn values_added_to_a_loaded_model_reach_the_file_of_their_profile() {
    let (dir, mut ds) = breaker_set("added");
    // An object nobody loaded, with Equipment and operating values.
    let mut new = Object::new(classes::Disconnector, Mrid::parse(B));
    new.set(attrs::identified_object::name, Value::from("D1".to_owned()));
    new.set(attrs::switch::open, Value::Boolean(true));
    ds.insert(new);

    let saved = ds.save_as_loaded(&dir.join("out")).unwrap();
    assert!(saved.is_complete(), "{saved:?}");
    let (eq, ssh) = (read(&dir, "EQ.xml"), read(&dir, "SSH.xml"));
    assert!(
        eq.contains(&format!("<cim:Disconnector rdf:ID=\"_{B}\"")),
        "{eq}"
    );
    assert!(eq.contains(">D1<") && !eq.contains("Switch.open"), "{eq}");
    assert!(ssh.contains(&format!("rdf:about=\"#_{B}\"")), "{ssh}");
    assert!(ssh.contains("<cim:Switch.open>true"), "{ssh}");
    let back = Dataset::load_dir(SCHEMA, dir.join("out")).unwrap();
    assert_eq!(back.content_id(), ds.content_id());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_value_for_a_file_that_never_held_the_object_puts_it_there() {
    let eq = format!(
        "  <cim:Breaker rdf:ID=\"_{A}\">\n    \
         <cim:IdentifiedObject.name>B1</cim:IdentifiedObject.name>\n  </cim:Breaker>\n"
    );
    let (dir, mut ds) = loaded(
        "reach",
        &[
            (
                "EQ.xml",
                document("aaaaaaaa-0000-4000-8000-000000000001", EQ, &eq),
            ),
            (
                "SSH.xml",
                document("aaaaaaaa-0000-4000-8000-000000000002", SSH, ""),
            ),
        ],
    );
    let id = ds.find(&Mrid::parse(A)).unwrap();
    let ssh = profile("SSH").mask();
    let o = ds.get_mut(id).unwrap();
    o.set_in(ssh, attrs::switch::open, Value::Boolean(true));
    let saved = ds.save_as_loaded(&dir.join("out")).unwrap();
    assert!(saved.is_complete(), "{saved:?}");
    assert!(read(&dir, "SSH.xml").contains("<cim:Switch.open>true"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_no_file_can_take_is_counted_and_what_is_gone_is_not() {
    let (dir, mut ds) = breaker_set("counted");
    // State Variables values, and no SV file to hold them.
    let mut sv = Object::new(classes::SvVoltage, Mrid::parse(B));
    sv.set(attrs::sv_voltage::v, Value::from(400.0));
    let sv = ds.insert(sv);
    assert_eq!(ds.save_as_loaded(&dir.join("out")).unwrap().unwritten, 1);

    ds.remove(sv);
    ds.remove(ds.find(&Mrid::parse(A)).unwrap());
    let saved = ds.save_as_loaded(&dir.join("out")).unwrap();
    assert!(saved.is_complete(), "nothing is left to write: {saved:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that wrote `rdf:ID` where its profile would not, and the reverse, gets its own
/// forms back.
#[test]
fn each_file_gets_back_the_identity_form_it_used() {
    let eq = format!(
        "  <cim:Breaker rdf:about=\"#_{A}\">\n    \
         <cim:IdentifiedObject.name>B1</cim:IdentifiedObject.name>\n  </cim:Breaker>\n"
    );
    let ssh = format!(
        "  <cim:Breaker rdf:ID=\"_{A}\">\n    \
         <cim:Switch.open>false</cim:Switch.open>\n  </cim:Breaker>\n"
    );
    let (dir, ds) = loaded(
        "forms",
        &[
            (
                "EQ.xml",
                document("aaaaaaaa-0000-4000-8000-000000000001", EQ, &eq),
            ),
            (
                "SSH.xml",
                document("aaaaaaaa-0000-4000-8000-000000000002", SSH, &ssh),
            ),
        ],
    );
    assert!(ds.save_as_loaded(&dir.join("out")).unwrap().is_complete());
    assert!(read(&dir, "EQ.xml").contains(&format!("rdf:about=\"#_{A}\"")));
    assert!(read(&dir, "SSH.xml").contains(&format!("rdf:ID=\"_{A}\"")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every number comes back as it was read, and content does not depend on how it is written.
#[test]
fn numbers_survive_and_equal_numbers_are_one_content() {
    let with = |r: &str| {
        let body = format!(
            "  <cim:ACLineSegment rdf:ID=\"_{A}\">\n    \
             <cim:ACLineSegment.r>{r}</cim:ACLineSegment.r>\n  </cim:ACLineSegment>\n"
        );
        let mut ds = Dataset::new(SCHEMA);
        let text = document(B, EQ, &body);
        cim_kit::reader::read_into(&mut ds, text.as_bytes(), None, &ReadOptions::strict()).unwrap();
        ds
    };
    for r in [
        "9007199254740993",
        "0.1000",
        "1e-07",
        "123456789.123456789",
        "-0",
        "NaN",
    ] {
        let text = export(&with(r), "EQ");
        assert!(
            text.contains(&format!("ACLineSegment.r>{r}<")),
            "{r}: {text}"
        );
    }
    for (one, other) in [("NaN", "NaN"), ("0", "-0"), ("1.50", "1.5")] {
        let (one, other) = (with(one), with(other));
        assert!(
            one.difference_to(&other, &Default::default())
                .unwrap()
                .is_empty()
        );
        assert_eq!(one.content_id(), other.content_id());
    }
}

/// What is not an integer is reported, never rounded, wrapped or clamped into one.
#[test]
fn a_number_that_is_no_integer_is_a_finding() {
    let read_sections = |n: &str| {
        let body = format!(
            "  <cim:LinearShuntCompensator rdf:ID=\"_{A}\">\n    \
             <cim:ShuntCompensator.maximumSections>{n}</cim:ShuntCompensator.maximumSections>\n  \
             </cim:LinearShuntCompensator>\n"
        );
        let mut ds = Dataset::new(SCHEMA);
        let text = document(B, EQ, &body);
        let read =
            cim_kit::reader::read_into(&mut ds, text.as_bytes(), None, &ReadOptions::lenient())
                .unwrap();
        let attr = attrs::shunt_compensator::maximumSections;
        let value = ds
            .iter()
            .next()
            .unwrap()
            .1
            .get(attr)
            .and_then(Value::as_i64);
        (value, read.report.by_rule(Rule::InvalidValue).count())
    };
    assert_eq!(read_sections("5"), (Some(5), 0));
    for n in ["1.5", "NaN", "1e300", "99999999999999999999"] {
        assert_eq!(read_sections(n), (None, 1), "{n}");
    }
}
