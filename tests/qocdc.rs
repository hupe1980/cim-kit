//! ENTSO-E's quality-check corpus: real exports, some broken on purpose.
//!
//! 100 model sets built for the Quality of CGMES Datasets Check from real TSO exports, each
//! with a conformant variant and non-conformant ones.
//!
//! What is asserted is robustness: every set is read, the deliberately unreadable files are
//! named rather than fatal, and nothing panics. The validation rules these sets exercise are
//! ENTSO-E's, and running them is a SHACL engine's job.

#![cfg(all(feature = "cgmes2", feature = "cgmes3", feature = "zip"))]

mod common;

use std::path::{Path, PathBuf};

use cim_kit::prelude::*;
use cim_kit::{Rule, Severity};

/// The outer archives `fetch-specs` leaves in place, smallest first.
///
/// TC1 and TC2 are 40 MiB together, cover every test case type, and run in about eight
/// seconds — a gate that takes a minute is a gate people turn off. TC3 and TC4 are 113 MiB
/// and 463 MiB of more of the same, which is worth running somewhere slower than every
/// `cargo test`: set `CIM_QOCDC_ALL=1` for all four, which CONTRIBUTING.md lists as a by-hand check.
const QUICK: [&str; 2] = ["TC1.zip", "TC2.zip"];
const ALL: [&str; 4] = ["TC1.zip", "TC2.zip", "TC3.zip", "TC4.zip"];

fn archives() -> &'static [&'static str] {
    if std::env::var_os("CIM_QOCDC_ALL").is_some() {
        &ALL
    } else {
        &QUICK
    }
}

fn corpus() -> Option<PathBuf> {
    let dir = common::references()?
        .join("test-models/qocdc-3.2.1")
        .join("QoCDC v3.2.1 test models");
    dir.is_dir().then_some(dir)
}

/// Every directory that directly holds instance files or per-file archives.
fn model_sets(root: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut has_input = false;
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("xml") || x.eq_ignore_ascii_case("zip"))
            {
                has_input = true;
            }
        }
        if has_input {
            out.push(d.to_path_buf());
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

#[test]
fn every_quality_check_model_set_is_read_and_none_of_them_is_fatal() {
    let Some(corpus) = corpus() else {
        eprintln!("skipping: QoCDC corpus not present (cargo xtask fetch-specs)");
        return;
    };

    let work = std::env::temp_dir().join(format!("cim-qocdc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let archives = archives();
    for name in archives {
        let path = corpus.join(name);
        let file = std::fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        zip::ZipArchive::new(std::io::BufReader::new(file))
            .unwrap()
            .extract(&work)
            .unwrap();
    }

    let sets = model_sets(&work);
    assert!(sets.len() > 80, "only {} model sets extracted", sets.len());

    let mut undetected = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    let mut repeats: Vec<String> = Vec::new();
    let mut duplicates: Vec<String> = Vec::new();
    let mut objects = 0usize;

    for dir in &sets {
        let files = cim_kit::instance_files(dir).unwrap();
        // Detection over the whole set, not its first file: one of these sets begins with
        // an archive that is deliberately not XML.
        let Some(schema) = cim_kit::load::detect_vintage(&files) else {
            undetected.push(dir.strip_prefix(&work).unwrap().display().to_string());
            continue;
        };
        let mut ds = Dataset::new(schema);
        let report = ds
            .load_files(&files, &ReadOptions::lenient())
            .unwrap_or_else(|e| panic!("{} was fatal: {e}", dir.display()));
        objects += ds.len();

        let set = dir.strip_prefix(&work).unwrap().display().to_string();
        // The set QoCDC breaks identifiers in on purpose: one `rdf:ID` defined twice, and
        // one shared by unrelated classes. Its value findings follow from that.
        let broken_ids = set.ends_with("NonConform_ID");
        for d in report.report.iter() {
            if broken_ids && d.rule == Rule::DuplicateMrid {
                duplicates.push(d.object.as_ref().map(|m| m.canonical()).unwrap_or_default());
            }
            if !broken_ids && matches!(d.rule, Rule::ConflictingValue | Rule::CardinalityExceeded) {
                repeats.push(format!(
                    "{}: {d}",
                    dir.strip_prefix(&work).unwrap().display()
                ));
            }
            if d.rule == Rule::UnreadableFile {
                assert_eq!(d.severity, Severity::Error, "{d}");
                let file = d.source.clone().unwrap_or_default();
                assert!(!file.is_empty(), "an unreadable file was not named: {d}");
                unreadable.push(format!(
                    "{}/{file}",
                    dir.strip_prefix(&work).unwrap().display()
                ));
            }
        }

        // Whatever it read, it must still be able to say what it holds and write it back.
        let _ = ds.validate();
    }
    std::fs::remove_dir_all(&work).ok();

    assert!(
        undetected.is_empty(),
        "no vintage detected for: {undetected:?}"
    );
    // ~41,900 across the two archives; a floor rather than the figure, since the
    // corpus is versioned and this is a "did it actually read anything" check.
    assert!(objects > 35_000, "only {objects} objects read");

    // Outside the broken-identifier set, no quality-check file gives one object a value
    // twice; the reader finding one would be a false positive or a new defect.
    assert!(repeats.is_empty(), "{repeats:#?}");
    if archives.contains(&"TC3.zip") {
        // Once per copy: the set holds the same file loose and zipped.
        duplicates.sort();
        duplicates.dedup();
        assert_eq!(
            duplicates,
            [
                "1bab071e-27a7-4db3-009f-caebc0c872e5",
                "946e6c6f-5e80-713d-00d8-7378a66f3a80"
            ],
            "the duplicated identifiers of TC3_T1_NonConform_ID"
        );
    }

    // Pinned by name, not by count: the files QoCDC breaks on purpose — an archive holding
    // the text `nonxmlfile`, a bare `&` in a header (loose and zipped), and an unclosed
    // `<cim:ConformLoadGroup>`. Archive entries are named by entry. A new one is a
    // regression; one disappearing means the check stopped looking.
    unreadable.sort();
    if archives.len() > QUICK.len() {
        // The larger archives bring their own broken files; what is pinned is the set the
        // quick run sees, so the full run asserts the weaker thing — that every one of
        // them was *named*, which the loop above already checked, and that the count did
        // not collapse to zero.
        assert!(
            unreadable.len() >= 3,
            "the deliberately broken files went missing: {unreadable:?}"
        );
        return;
    }
    assert_eq!(
        unreadable,
        [
            "TC1/TC1_T11_NonConform_L1/Combinations/Combination_6/20210125T1900Z_1D_ELIA_EQ_001.xml",
            "TC1/TC1_T2_NonConform/Combination1/20210125T1900Z_1D_ELIA_EQ_001.xml",
            "TC1/TC1_T4_NonConform/Combination_ModelDescription/20210125T1900Z_1D_ttn_EQ_001.xml",
            "TC1/TC1_T4_NonConform/Combination_ModelDescription/20210125T1900Z_1D_ttn_EQ_001.xml",
        ],
        "the set of deliberately unreadable files changed"
    );
}

/// Every file of the quality corpus that reads cleanly is re-exported as the document it
/// was. Real exports do what the conformity models do not:
///
/// * a boundary set introduces a node and says nothing else about it:
///   `<cim:ConnectivityNode rdf:ID="_x"/>`;
/// * a header under-declares its profiles, naming only `EquipmentCore/3/1` while carrying
///   `LoadArea`, which must still be written with `rdf:ID`;
/// * a boundary file writes `rdf:ID="7d06eea0-…"`, which is not an `NCName`. It is repaired on
///   write, and the repair must be reported.
///
/// Sets that do not read cleanly are skipped: a document not fully read says nothing about
/// how it is written.
#[test]
fn every_readable_quality_check_file_re_exports_as_the_document_it_was() {
    let Some(corpus) = corpus() else {
        eprintln!("skipping: QoCDC corpus not present (cargo xtask fetch-specs)");
        return;
    };
    let work = std::env::temp_dir().join(format!("cim-qocdc-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    for name in QUICK {
        let file = std::fs::File::open(corpus.join(name)).unwrap();
        zip::ZipArchive::new(std::io::BufReader::new(file))
            .unwrap()
            .extract(&work)
            .unwrap();
    }
    let out = std::env::temp_dir().join(format!("cim-qocdc-rt-out-{}", std::process::id()));

    let (mut sets, mut files) = (0usize, 0usize);
    let mut problems: Vec<String> = Vec::new();
    let mut repaired = 0usize;

    for dir in model_sets(&work) {
        let rel = dir.strip_prefix(&work).unwrap().display().to_string();
        let inputs = cim_kit::instance_files(&dir).unwrap();
        let Some(schema) = cim_kit::load::detect_vintage(&inputs) else {
            continue;
        };
        let mut ds = Dataset::new(schema);
        let Ok(report) = ds.load_files(&inputs, &ReadOptions::lenient()) else {
            continue;
        };
        // A set that did not read cleanly says nothing about how this crate writes.
        if report.report.iter().any(|d| d.severity == Severity::Error)
            || !ds.merge_conflicts().is_empty()
        {
            continue;
        }
        // Files whose identifiers had to be repaired: the input is not writable as it stands, so
        // the output is *supposed* to differ.
        let repaired_files: std::collections::BTreeSet<String> = report
            .report
            .iter()
            .filter(|d| d.rule == Rule::NonConformingMrid)
            .filter_map(|d| d.source.clone())
            .collect();
        repaired += repaired_files.len();

        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let saved = ds.save_as_loaded(&out).unwrap();
        sets += 1;

        for original in &inputs {
            if original
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                continue;
            }
            let name = original.file_name().unwrap().to_string_lossy().into_owned();
            let Some(written) = saved
                .written
                .iter()
                .find(|p| p.file_name().map(|n| n.to_string_lossy()) == Some(name.as_str().into()))
            else {
                continue;
            };
            let (Ok(src), Ok(dst)) = (
                std::fs::read_to_string(original),
                std::fs::read_to_string(written),
            ) else {
                continue;
            };
            files += 1;
            common::assert_well_formed(&format!("{rel}/{name}"), &dst);

            let (before, after) = (common::element_census(&src), common::element_census(&dst));
            if before != after {
                problems.push(format!(
                    "{rel}/{name}: {}",
                    common::census_diff(&before, &after)
                ));
            }
            let drift = common::value_census_diff(
                &common::value_census(&src),
                &common::value_census(&dst),
                3,
            );
            if !drift.is_empty() {
                problems.push(format!("{rel}/{name}: values {}", drift.join(" | ")));
            }
            if !repaired_files.contains(&name) {
                let (ib, ia) = (
                    common::identifier_census(&src),
                    common::identifier_census(&dst),
                );
                if ib != ia {
                    problems.push(format!(
                        "{rel}/{name}: identifiers lost {:?} gained {:?}",
                        ib.difference(&ia).take(3).collect::<Vec<_>>(),
                        ia.difference(&ib).take(3).collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_dir_all(&out);

    println!("quality corpus re-export: {sets} model sets, {files} files compared");
    assert!(
        problems.is_empty(),
        "{} real exports did not come back as themselves:\n  {}",
        problems.len(),
        problems.join("\n  ")
    );
    assert!(files > 200, "only {files} files compared");
    // Pinned rather than tolerated: one published boundary file writes an `rdf:ID` that is
    // not an `NCName`. If that stops happening the exclusion above is dead and should go.
    assert!(
        repaired > 0,
        "no identifier repair was reported — the exclusion above now hides nothing, \
         or the diagnostic stopped firing"
    );
}

/// A real export does not differ from itself, and its RDF export is valid N-Triples.
///
/// The grammar check matters here because most of QoCDC is CGMES 2.4.15, whose published
/// shapes files are all invalid SHACL.
#[test]
fn the_quality_corpus_does_not_differ_from_itself_and_exports_as_interchange() {
    let Some(corpus) = corpus() else {
        eprintln!("skipping: QoCDC corpus not present (cargo xtask fetch-specs)");
        return;
    };
    let work = std::env::temp_dir().join(format!("cim-qocdc-rdf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    for name in QUICK {
        let file = std::fs::File::open(corpus.join(name)).unwrap();
        zip::ZipArchive::new(std::io::BufReader::new(file))
            .unwrap()
            .extract(&work)
            .unwrap();
    }

    let (mut sets, mut triples) = (0usize, 0usize);
    let mut problems: Vec<String> = Vec::new();

    for dir in model_sets(&work) {
        let rel = dir.strip_prefix(&work).unwrap().display().to_string();
        let inputs = cim_kit::instance_files(&dir).unwrap();
        let Some(schema) = cim_kit::load::detect_vintage(&inputs) else {
            continue;
        };
        let mut ds = Dataset::new(schema);
        let Ok(report) = ds.load_files(&inputs, &ReadOptions::lenient()) else {
            continue;
        };
        if report.report.iter().any(|d| d.severity == Severity::Error)
            || !ds.merge_conflicts().is_empty()
        {
            continue;
        }
        sets += 1;

        // A model differs from itself by nothing — the identity law of the difference
        // machinery, over inputs nobody designed for it.
        if !ds
            .difference_to(&ds, &Default::default())
            .unwrap()
            .is_empty()
        {
            problems.push(format!("{rel}: a model differs from itself"));
        }

        let mut buf = Vec::new();
        if cim_kit::rdf::write(
            &ds,
            &mut buf,
            &cim_kit::RdfOptions::new(cim_kit::Syntax::NTriples),
        )
        .is_err()
        {
            problems.push(format!("{rel}: RDF export failed"));
            continue;
        }
        match common::check_ntriples(&String::from_utf8(buf).unwrap()) {
            Ok(n) => triples += n,
            Err(e) => problems.push(format!("{rel}: {e}")),
        }
    }
    let _ = std::fs::remove_dir_all(&work);

    println!("quality corpus: {sets} model sets, {triples} triples exported");
    assert!(problems.is_empty(), "{}", problems.join("\n  "));
    assert!(sets > 80, "only {sets} model sets qualified");
    assert!(triples > 200_000, "only {triples} triples exported");
}

/// The command line over the same corpus: whatever a set holds, `cim` reads it, says what it
/// found as one JSON document, and writes it back, with an exit status that means what the
/// documentation says.
#[cfg(feature = "cli")]
#[test]
fn the_command_line_survives_every_quality_check_model_set() {
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Some(corpus) = corpus() else {
        eprintln!("skipping: QoCDC corpus not present (cargo xtask fetch-specs)");
        return;
    };
    let work = std::env::temp_dir().join(format!("cim-qocdc-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    for name in archives() {
        let file = std::fs::File::open(corpus.join(name)).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).unwrap();
        zip.extract(work.join("in")).unwrap();
    }
    let sets = model_sets(&work.join("in"));
    let problems = std::sync::Mutex::new(Vec::new());
    let (next, run) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(set) = sets.get(n) else { break };
                    let out = work.join(format!("out-{n}"));
                    let commands: [(&str, Vec<&std::ffi::OsStr>); 3] = [
                        ("validate", vec!["--json".as_ref()]),
                        ("info", vec!["--json".as_ref()]),
                        ("export", vec!["--out".as_ref(), out.as_os_str()]),
                    ];
                    for (command, rest) in commands {
                        let cim = Command::new(env!("CARGO_BIN_EXE_cim"))
                            .arg(command)
                            .arg(set)
                            .args(rest)
                            .output()
                            .unwrap();
                        run.fetch_add(1, Ordering::Relaxed);
                        let stdout = String::from_utf8_lossy(&cim.stdout);
                        let errors = !stdout.contains("\"errors\":0,");
                        let expected = match command {
                            "export" => matches!(cim.status.code(), Some(0 | 1)),
                            _ => cim.status.code() == Some(i32::from(errors)),
                        };
                        if !expected || !common::json_is_well_formed(&stdout) && command != "export"
                        {
                            let stderr = String::from_utf8_lossy(&cim.stderr);
                            problems.lock().unwrap().push(format!(
                                "cim {command} {}: {:?}: {}",
                                set.strip_prefix(&work).unwrap().display(),
                                cim.status.code(),
                                stderr.lines().next().unwrap_or("bad output"),
                            ));
                        }
                    }
                    let _ = std::fs::remove_dir_all(&out);
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&work);
    let mut problems = problems.into_inner().unwrap();
    problems.sort();
    println!("{} runs over {} model sets", run.into_inner(), sets.len());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
