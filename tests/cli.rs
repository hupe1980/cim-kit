//! The command line, run as a command line.
//!
//! The library's own tests cover what `cim` computes. These cover what is the tool's own:
//! which stream each output goes to, the exit status, and what is left on disk.

#![cfg(all(feature = "cli", feature = "cgmes3"))]

mod common;

use std::path::Path;
use std::process::Command;

const NS: &str = "http://iec.ch/TC57/CIM100#";
const LOCATION: &str = "22222222-2222-4222-8222-222222222222";

fn cim() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cim"))
}

/// A scratch directory named for the test using it, removed and recreated on entry.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cim-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A one-object Geographical Location file whose address is a compound.
///
/// The published conformity corpus contains no compound at all, which is why this is written
/// here rather than found there.
fn location_file(dir: &Path, postal_code: &str) {
    location_file_as(dir, postal_code, "11111111-1111-4111-8111-111111111111");
}

/// [`location_file`], with a header identifier of the caller's choosing.
fn location_file_as(dir: &Path, postal_code: &str, model: &str) {
    let text = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#">
  <md:FullModel rdf:about="urn:uuid:{model}">
    <md:Model.created>2024-01-01T00:00:00Z</md:Model.created>
    <md:Model.scenarioTime>2024-01-01T00:00:00Z</md:Model.scenarioTime>
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/GeographicalLocation-EU/3.0</md:Model.profile>
  </md:FullModel>
  <cim:Location rdf:ID="_{LOCATION}">
    <cim:IdentifiedObject.mRID>{LOCATION}</cim:IdentifiedObject.mRID>
    <cim:Location.mainAddress rdf:parseType="Resource">
      <cim:StreetAddress.postalCode>{postal_code}</cim:StreetAddress.postalCode>
    </cim:Location.mainAddress>
  </cim:Location>
</rdf:RDF>
"##
    );
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("GL.xml"), text).unwrap();
}

/// With no `--out`, the change set *is* standard output — so nothing else may go there.
#[test]
fn a_change_set_written_to_stdout_is_a_document_and_nothing_else() {
    let root = scratch("diff-stdout");
    location_file(&root.join("base"), "1000");
    location_file(&root.join("target"), "2000");

    let out = cim()
        .arg("diff")
        .arg(root.join("base"))
        .arg(root.join("target"))
        .output()
        .unwrap();
    assert!(out.status.success(), "cim diff failed: {out:?}");

    let document = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();

    // The summary exists — otherwise this test proves nothing — and it is on stderr.
    assert!(stderr.contains("1 changed"), "{stderr}");
    assert!(!document.contains("1 changed"), "{document}");
    // A compound changes as a whole, and the document says both sides.
    for code in ["1000", "2000"] {
        assert!(document.contains(&format!(
            "<cim:StreetAddress.postalCode>{code}</cim:StreetAddress.postalCode>"
        )));
    }

    // And the document is a document, judged by the checker the corpus sweep uses rather
    // than by this crate's own tolerant reader.
    common::assert_well_formed("cim diff > change.xml", &document);
    assert!(document.trim_end().ends_with("</rdf:RDF>"), "{document}");

    let _ = std::fs::remove_dir_all(&root);
}

/// With `--out`, the document is a file and stdout is free to carry the report.
#[test]
fn a_change_set_written_to_a_file_leaves_stdout_for_the_report() {
    let root = scratch("diff-file");
    location_file(&root.join("base"), "1000");
    location_file(&root.join("target"), "2000");
    let path = root.join("change_DIFF.xml");

    let out = cim()
        .arg("diff")
        .arg(root.join("base"))
        .arg(root.join("target"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(out.status.success(), "cim diff --out failed: {out:?}");

    assert!(!out.stdout.is_empty(), "{out:?}");
    common::assert_well_formed("change_DIFF.xml", &std::fs::read_to_string(&path).unwrap());

    let _ = std::fs::remove_dir_all(&root);
}

/// `cim rdf` writes a graph for a profile the model describes, and none for one it does not.
///
/// A graph of nothing but the loaded files' headers is not an export of a profile: it looks
/// like one, it validates like one, and it says nothing about the model. Writing no file is
/// what lets a caller — `cargo xtask shacl` among them — tell "conformant" from "absent".
#[test]
fn rdf_writes_a_graph_only_for_a_profile_the_model_describes() {
    let root = scratch("rdf-empty");
    location_file(&root.join("model"), "1000");
    let graphs = root.join("graphs");

    let out = cim()
        .arg("rdf")
        .arg(root.join("model"))
        .arg("--out")
        .arg(&graphs)
        .arg("--ntriples")
        .output()
        .unwrap();
    assert!(out.status.success(), "cim rdf failed: {out:?}");

    assert!(graphs.join("GL.nt").is_file(), "the GL graph is missing");
    for absent in ["EQ.nt", "SSH.nt", "SV.nt", "TP.nt", "DY.nt", "FH.nt"] {
        assert!(
            !graphs.join(absent).is_file(),
            "{absent} was written for a profile this model says nothing about"
        );
    }
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("no data for"), "{stderr}");

    // And the graph that was written carries this file's header and no other profile's.
    let gl = std::fs::read_to_string(graphs.join("GL.nt")).unwrap();
    assert!(gl.contains("GeographicalLocation-EU"), "{gl}");
    assert!(common::check_ntriples(&gl).unwrap() > 3, "{gl}");

    let _ = std::fs::remove_dir_all(&root);
}

/// The vintage comes from the document, not from which feature happens to be first.
///
/// Only reachable through the binary: the library takes a `&'static Schema` and so cannot
/// choose one. Reading a CGMES 2.4.15 model against the CGMES 3.0 tables resolves nothing,
/// and the result — an empty model, exit status 0 — reads as a successful load.
#[test]
#[cfg(feature = "cgmes2")]
fn the_vintage_is_detected_from_the_input() {
    let root = scratch("vintage");
    let model = root.join("model");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(
        model.join("EQ.xml"),
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            "\n",
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#""#,
            r#" xmlns:cim="http://iec.ch/TC57/2013/CIM-schema-cim16#""#,
            r#" xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#">"#,
            "\n",
            r#"  <md:FullModel rdf:about="urn:uuid:11111111-1111-4111-8111-111111111111">"#,
            r#"<md:Model.profile>http://entsoe.eu/CIM/EquipmentCore/3/1</md:Model.profile>"#,
            r#"</md:FullModel>"#,
            "\n",
            r#"  <cim:Substation rdf:ID="_22222222-2222-4222-8222-222222222222">"#,
            r#"<cim:IdentifiedObject.name>S1</cim:IdentifiedObject.name></cim:Substation>"#,
            "\n</rdf:RDF>\n"
        ),
    )
    .unwrap();

    // No `--vintage`: the document is read as what it says it is.
    let out = cim().arg("info").arg(&model).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(stdout.contains("objects              1"), "{stdout}");
    assert!(!stdout.contains("CIM0021"), "{stdout}");

    // Forced to the wrong one, it says so rather than reporting an empty model as fine.
    let out = cim()
        .arg("info")
        .arg(&model)
        .args(["--vintage", "cgmes3"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("CIM0021"),
        "no mismatch reported:\n{stdout}"
    );
    assert!(stdout.contains("objects              0"), "{stdout}");
    assert_eq!(
        out.status.code(),
        Some(1),
        "a model that read as nothing exited 0"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// A downloaded binary says which release it is.
#[test]
fn the_binary_says_which_release_it_is() {
    // The released binaries are built from the tag and downloaded on their own, detached
    // from the repository they came from, so this is the only thing that identifies one.
    for flag in ["--version", "-V"] {
        let out = cim().arg(flag).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("cim {}", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
    }
}

/// An unknown flag is refused rather than taken for an input path.
#[test]
fn a_mistyped_flag_is_an_error_rather_than_a_silently_ignored_one() {
    let out = cim().arg("info").arg("-Q").arg(".").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown option"),
        "{out:?}"
    );
}

/// Asked to export a model, the tool writes one — or says why not. It never does neither.
///
/// A document with no `md:FullModel` declares no profile, so there is no file set for
/// `save_as_loaded` to reproduce: every object was skipped, the output directory was left
/// empty, and the exit status was 0. A caller who checks the status — which is the one
/// thing a script checks — was told the export succeeded.
#[test]
fn exporting_a_model_whose_files_declare_no_profile_writes_it_anyway() {
    let dir = scratch("headerless");
    let input = dir.join("in");
    std::fs::create_dir_all(&input).unwrap();
    std::fs::write(
        input.join("model.xml"),
        format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}">
  <cim:ACLineSegment rdf:ID="_{LOCATION}">
    <cim:IdentifiedObject.name>Line</cim:IdentifiedObject.name>
    <cim:ACLineSegment.r>2.2</cim:ACLineSegment.r>
  </cim:ACLineSegment>
</rdf:RDF>
"##
        ),
    )
    .unwrap();

    let out = dir.join("out");
    let result = cim()
        .args(["export"])
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let written: Vec<_> = std::fs::read_dir(&out).unwrap().flatten().collect();
    assert_eq!(written.len(), 1, "expected one file, got {written:?}");
    let text = std::fs::read_to_string(written[0].path()).unwrap();
    assert!(text.contains("ACLineSegment"), "{text}");
    // The shape of the output is not the shape of the input, so it says so.
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("no input file declares a profile"),
        "the fallback was silent: {:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    common::assert_well_formed("fallback export", &text);

    // And the flag the note names does what the note says: the file comes back as itself,
    // under its own name, with a header declaring the profile the caller supplied.
    let named = dir.join("named");
    let result = cim()
        .args(["export"])
        .arg(&input)
        .args(["--assume-profile", "EQ"])
        .arg("--out")
        .arg(&named)
        .output()
        .unwrap();
    assert!(result.status.success());
    let text = std::fs::read_to_string(named.join("model.xml")).expect("model.xml");
    assert!(text.contains("<md:FullModel"), "{text}");
    assert!(
        text.contains("CoreEquipment-EU"),
        "the header does not declare the assumed profile:\n{text}"
    );
}

/// `diff` and `apply` are halves of one operation, so the tool is tested as one.
///
/// The library could read and apply a `dm:DifferenceModel` from the start and the tool
/// could only produce one, which made the shell a one-way door: the receiving half of IEC
/// 61970-552's incremental exchange — the half a consumer actually runs — had no command.
#[test]
fn a_change_set_computed_by_the_tool_can_be_applied_by_the_tool() {
    /// A one-object Equipment file — a scalar change, which is what a statement *can*
    /// carry. (`location_file`'s compound is deliberately the one that cannot.)
    fn named(dir: &Path, name: &str) {
        let text = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}"
         xmlns:md="http://iec.ch/TC57/61970-552/ModelDescription/1#">
  <md:FullModel rdf:about="urn:uuid:11111111-1111-4111-8111-111111111111">
    <md:Model.profile>http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0</md:Model.profile>
  </md:FullModel>
  <cim:Substation rdf:ID="_{LOCATION}">
    <cim:IdentifiedObject.mRID>{LOCATION}</cim:IdentifiedObject.mRID>
    <cim:IdentifiedObject.name>{name}</cim:IdentifiedObject.name>
  </cim:Substation>
</rdf:RDF>
"##
        );
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("EQ.xml"), text).unwrap();
    }

    let dir = scratch("apply");
    let base = dir.join("base");
    let target = dir.join("target");
    named(&base, "before");
    named(&target, "after");

    let change = dir.join("change_DIFF.xml");
    let made = cim()
        .args(["diff"])
        .arg(&base)
        .arg(&target)
        .arg("--out")
        .arg(&change)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let out = dir.join("out");
    let applied = cim()
        .args(["apply"])
        .arg(&base)
        .args(["--change"])
        .arg(&change)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );

    // The result is the target: same postal code, and a document a parser that is not ours
    // accepts.
    let written = std::fs::read_to_string(out.join("EQ.xml")).expect("EQ.xml");
    common::assert_well_formed("applied", &written);
    assert!(
        written.contains("<cim:IdentifiedObject.name>after<"),
        "{written}"
    );
    assert!(!written.contains("before"), "{written}");

    // And a change set is required rather than assumed.
    let missing = cim()
        .args(["apply"])
        .arg(&base)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("--change"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

/// A safe default is only safe if hitting it tells the operator what to do next: the
/// message names the flag and a value to try, and the next run with it succeeds.
#[test]
fn an_input_over_the_budget_names_the_flag_that_raises_it() {
    let root = scratch("max-input");
    location_file(&root.join("model"), "1000");

    let out = cim()
        .args(["info"])
        .arg(root.join("model"))
        .args(["--max-input", "256B"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("input budget"), "{stderr}");
    assert!(
        stderr.contains("--max-input 1KiB"),
        "suggests a value: {stderr}"
    );
    assert!(stderr.contains("GL.xml"), "names the file: {stderr}");
    assert!(
        !stderr.contains("ReadOptions"),
        "the library's remedy is not the operator's: {stderr}"
    );

    let out = cim()
        .args(["info"])
        .arg(root.join("model"))
        .args(["--max-input", "1KiB"])
        .output()
        .unwrap();
    // 1 is "the model has findings": the read itself succeeded.
    assert_ne!(
        out.status.code(),
        Some(2),
        "the suggested value works: {out:?}"
    );
}

/// An export that ran out of budget is a partial model, so it must not be written as if
/// it were the whole one.
#[test]
fn an_export_over_the_budget_writes_nothing() {
    let root = scratch("max-input-export");
    location_file(&root.join("model"), "1000");
    let dest = root.join("out");

    let out = cim()
        .args(["export"])
        .arg(root.join("model"))
        .arg("--out")
        .arg(&dest)
        .args(["--max-input", "100B"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let written = std::fs::read_dir(&dest).map_or(0, Iterator::count);
    assert_eq!(written, 0, "no file is written after the budget is hit");
}

#[test]
fn max_input_takes_sizes_the_way_people_write_them() {
    let root = scratch("max-input-forms");
    location_file(&root.join("model"), "1000");
    for size in ["8GiB", "512MB", "4096", "4kib", "unlimited", "0"] {
        let out = cim()
            .args(["info"])
            .arg(root.join("model"))
            .args(["--max-input", size])
            .output()
            .unwrap();
        assert_ne!(out.status.code(), Some(2), "{size}: {out:?}");
    }
    for size in ["banana", "1.5GiB", "12XB", "-1", ""] {
        let out = cim()
            .args(["info"])
            .arg(root.join("model"))
            .args(["--max-input", size])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{size} is refused");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("GiB") && stderr.contains("unlimited"),
            "{stderr}"
        );
    }
}

/// A change set names the model it was computed against, so applying it to another one is
/// refused — and the tool says so, exits 1, and writes nothing rather than handing back the
/// unchanged input under the name of a result.
#[test]
fn a_change_set_applied_to_the_wrong_model_is_refused() {
    let root = scratch("apply-wrong-base");
    location_file_as(
        &root.join("base"),
        "1000",
        "aaaaaaaa-1111-4111-8111-111111111111",
    );
    location_file_as(
        &root.join("target"),
        "2000",
        "bbbbbbbb-2222-4222-8222-222222222222",
    );
    let change = root.join("change.xml");
    let out = cim()
        .arg("diff")
        .arg(root.join("base"))
        .arg(root.join("target"))
        .arg("--out")
        .arg(&change)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let dest = root.join("result");
    let out = cim()
        .arg("apply")
        .arg(root.join("target"))
        .arg("--change")
        .arg(&change)
        .arg("--out")
        .arg(&dest)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("not applied") && stderr.contains("aaaaaaaa"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read_dir(&dest).map_or(0, Iterator::count),
        0,
        "nothing written"
    );

    let out = cim()
        .arg("apply")
        .arg(root.join("base"))
        .arg("--change")
        .arg(&change)
        .arg("--out")
        .arg(&dest)
        .output()
        .unwrap();
    assert_ne!(
        out.status.code(),
        Some(2),
        "onto its own base it applies: {out:?}"
    );
    assert!(std::fs::read_dir(&dest).map_or(0, Iterator::count) > 0);
}

#[test]
fn a_truncated_file_is_named_with_where_it_stops() {
    let dir = scratch("truncated");
    location_file(&dir, "1000");
    let whole = std::fs::read_to_string(dir.join("GL.xml")).unwrap();
    let cut = whole.find("</cim:Location>").unwrap();
    std::fs::write(dir.join("GL_cut.xml"), &whole[..cut]).unwrap();
    std::fs::remove_file(dir.join("GL.xml")).unwrap();
    location_file_as(&dir, "1000", "33333333-3333-4333-8333-333333333333");

    // Lenient: the file is reported, nothing of it is used, and the run says so.
    let out = cim().arg("validate").arg(&dir).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("error[CIM0022] GL_cut.xml@") && stdout.contains("truncated"),
        "{stdout}"
    );

    // Strict: the load itself fails, naming the file and the element left open.
    let out = cim()
        .args(["validate", "--strict"])
        .arg(&dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("truncated document GL_cut.xml") && stderr.contains("<cim:Location>"),
        "{stderr}"
    );
}

#[test]
fn single_description_reports_an_object_described_twice() {
    let dir = scratch("single-description");
    let file = dir.join("EQ.xml");
    std::fs::write(
        &file,
        format!(
            r##"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}">
  <cim:Terminal rdf:ID="_{LOCATION}"/>
  <cim:Terminal rdf:about="#_{LOCATION}"/>
</rdf:RDF>"##
        ),
    )
    .unwrap();
    let run = |flag: Option<&str>| {
        let out = cim()
            .args(["validate", "--rule", "CIM0005"])
            .args(flag)
            .arg(&file)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(!run(None).contains("error[CIM0005]"));
    let flagged = run(Some("--single-description"));
    assert!(
        flagged.contains("error[CIM0005] EQ.xml@") && flagged.contains("described again"),
        "{flagged}"
    );
}

/// A file cut short would read as "everything after the cut was deleted".
#[test]
fn diff_and_apply_refuse_an_input_they_cannot_read_whole() {
    let root = scratch("partial");
    location_file(&root.join("base"), "1000");
    location_file(&root.join("cut"), "1000");
    let file = root.join("cut/GL.xml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, &text[..text.len() - 20]).unwrap();
    let written = root.join("change.xml");
    let run = |args: &[&str]| {
        let out = cim().current_dir(&root).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("GL.xml"), "{args:?}: {stderr}");
        assert!(!written.exists() && !root.join("out").exists(), "{args:?}");
    };
    run(&["diff", "base", "cut", "--out", "change.xml"]);
    run(&["diff", "cut", "base", "--out", "change.xml"]);
    run(&["diff", "base", "cut"]);
    run(&["apply", "cut", "--change", "cut/GL.xml", "--out", "out"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_input_that_is_not_there_is_an_error_that_names_it() {
    let root = scratch("missing");
    location_file(&root.join("base"), "1000");
    for args in [
        ["validate", "base", "typo"],
        ["info", "typo", "base"],
        ["diff", "base", "typo"],
    ] {
        let out = cim().current_dir(&root).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("typo"), "{args:?}: {stderr}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// `--json` is one document on standard output, whatever the names in it, and the exit
/// status is what it is without.
#[test]
fn json_output_is_one_document() {
    let root = scratch("json");
    location_file(&root, "1000");
    let awkward = root.join("quote\" and \\ tab\t.xml");
    std::fs::rename(root.join("GL.xml"), &awkward).unwrap();
    let text = std::fs::read_to_string(&awkward).unwrap();
    let broken = text.replace("StreetAddress.postalCode", "StreetAddress.noSuchField");
    std::fs::write(&awkward, broken).unwrap();

    for command in ["validate", "info"] {
        let run = |json: &[&str]| {
            let out = cim().arg(command).arg(&awkward).args(json).output();
            out.unwrap()
        };
        let (plain, json) = (run(&[]), run(&["--json"]));
        assert_eq!(plain.status.code(), json.status.code());
        let text = String::from_utf8(json.stdout).unwrap();
        assert!(common::json_is_well_formed(&text), "one document: {text}");
        assert!(text.contains(r#""rule":"CIM"#), "{text}");
        assert!(text.contains(r#"quote\" and \\ tab\u0009.xml"#), "{text}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Warnings that come first hide neither the error behind them nor their own number.
#[test]
fn errors_are_listed_first_and_totals_are_exact() {
    let root = scratch("crowded");
    let mut text = format!(
        r##"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:cim="{NS}">"##
    );
    text.push_str(&"<cim:NoSuchClass/>".repeat(1_500));
    text.push_str(&format!(
        r##"<cim:ACLineSegment rdf:ID="_{LOCATION}"><cim:ACLineSegment.r>abc</cim:ACLineSegment.r></cim:ACLineSegment></rdf:RDF>"##
    ));
    std::fs::write(root.join("EQ.xml"), text).unwrap();
    let run = |args: &[&str]| {
        let out = cim().arg("validate").arg(&root).args(args).output();
        let out = out.unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };

    let (code, plain) = run(&[]);
    assert_eq!(code, Some(1));
    assert!(plain.contains("  CIM0001     1500\n"), "{plain}");
    let first = plain.lines().find(|l| l.contains('[')).unwrap();
    assert!(first.starts_with("  error["), "{first}");
    assert!(plain.contains("error[CIM0003]"), "{plain}");
    let listed = plain.lines().filter(|l| l.contains("[CIM")).count();
    assert_eq!(listed, 20);

    let (_, few) = run(&["--limit", "5", "--json"]);
    let (_, all) = run(&["--json"]);
    for json in [&few, &all] {
        assert!(common::json_is_well_formed(json), "{json}");
        assert!(json.contains(r#""CIM0001":1500"#), "{json}");
    }
    let findings = |json: &str| json.matches(r#""severity":"#).count();
    assert_eq!(findings(&few), 5);
    let totals = |json: &str| json[..json.find(r#""findings":"#).unwrap()].to_owned();
    assert_eq!(totals(&few), totals(&all));
    assert!(findings(&all) > 1_500);

    let (code, one) = run(&["--rule", "CIM0001"]);
    assert_eq!(code, Some(0), "only warnings are left");
    assert!(one.contains("… 1480 more"), "{one}");
    let _ = std::fs::remove_dir_all(&root);
}
