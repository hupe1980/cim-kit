//! `cim` — a command line over the library, behind the `cli` feature.
//!
//! ```text
//! cargo install cim-kit --features cli
//! cim info     MicroGrid-BE/
//! cim validate MicroGrid-BE/ --rule CIM0007
//! cim rdf      MicroGrid-BE/ --out graphs/
//! cim diff     before/ after/ --out change_DIFF.xml
//! cim apply    before/ --change change_DIFF.xml --out updated/
//! ```
//!
//! A thin shell over the public API, with no dependencies of its own (argument parsing
//! included). Output goes through an explicit writer, not `println!`, which panics on a
//! closed pipe (`cim info big-model/ | head`).

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use cim_kit::VINTAGES;
use cim_kit::prelude::*;
use cim_kit::rdf::{RdfOptions, Syntax};
use cim_kit::schema::{ProfileId, Schema};

const USAGE: &str = "\
cim — IEC CIM / CGMES grid models

usage: cim <command> [options] <input>...

commands:
  info       <input>...              what a model set contains
  validate   <input>...              structural checks; exits 1 on any error
  export     <input>... --out DIR    write the model back as CIM/XML
  rdf        <input>... --out DIR    export as RDF, one graph per profile with data
  diff       <base> <target>         compute a dm:DifferenceModel
  apply      <input>... --change F    apply a change set and write the result
  schema                             what the built-in vintages declare

an <input> is a CIM/XML file, a zip archive, or a directory holding either; several are
loaded into one model, which is what a CGMES profile set is.

options:
  -o, --out PATH    where to write (a directory, or a file for `diff`)
  --vintage KEY     which schema to read against (default: detected from the input)
  --profile KEY     restrict `rdf` and `diff` to one profile, e.g. SSH
  --assume-profile KEY
                    profile to attribute values to when a file declares none
  --rule CODE       show only this rule in `validate`, e.g. CIM0007
  --ntriples        write N-Triples rather than Turtle
  --merged          `rdf` writes one graph for the whole model, not one per profile
  --strict          fail on anything the schema does not define
  --single-description
                    report an object described twice in one file (CIM0005)
  --max-input SIZE  stop reading after SIZE bytes, archives counted decompressed
                    (default 8GiB; e.g. 512MB, 16GiB, unlimited)
  --limit N         how many findings to list, errors first
                    (default 20, all with --json; 0 for all)
  --json            `info` and `validate` print one JSON document
  -q, --quiet       less chatter
  -h, --help        this text
  -V, --version     the version of this binary

exit status: 0 clean, 1 the model has errors, 2 the command could not be carried out.
`diff` and `apply` need every input whole: they stop at the first unreadable file.
";

fn main() -> ExitCode {
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let code = match run(&mut out) {
        Ok(code) => code,
        // A closed pipe is not a failure (`cim info … | head`).
        Err(Fail::Pipe) => ExitCode::SUCCESS,
        Err(Fail::Message(m)) => {
            let _ = writeln!(io::stderr(), "cim: {m}");
            ExitCode::from(2)
        }
    };
    match out.flush() {
        Ok(()) => code,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "cim: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(out: &mut dyn Write) -> Result<ExitCode, Fail> {
    let args = Args::parse(std::env::args().skip(1))?;
    if args.version {
        writeln!(out, "cim {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.help {
        write!(out, "{USAGE}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let Some(command) = args.command.as_deref() else {
        write!(out, "{USAGE}")?;
        return Ok(ExitCode::from(2));
    };

    match command {
        "schema" => schema_command(out, &args),
        "info" => info(out, &args),
        "validate" => validate(out, &args),
        "export" => export(out, &args),
        "rdf" => rdf(out, &args),
        "diff" => diff(out, &args),
        "apply" => apply(out, &args),
        other => Err(format!("unknown command {other:?}; `cim --help` lists them").into()),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn schema_command(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    if VINTAGES.is_empty() {
        return Err(no_vintage().into());
    }
    for schema in VINTAGES {
        writeln!(
            out,
            "{} — {} classes, {} attributes, {} enumerations, {} profiles",
            schema.vintage,
            schema.classes.len(),
            schema.attributes.len(),
            schema.enums.len(),
            schema.profiles.len()
        )?;
        if !args.quiet {
            for p in schema.profiles {
                writeln!(out, "  {:<6} {}", p.keyword, p.version_iri)?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn info(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let (ds, report) = args.load(schema)?;
    let mut all = report;
    let checks = cim_kit::ValidateOptions::default().with_max_per_rule(args.limit());
    all.extend(ds.validate_with(&checks));

    let files: Vec<(&cim_kit::ModelHeader, Vec<&str>)> = ds
        .headers()
        .iter()
        .map(|h| {
            let known = h
                .profiles
                .iter()
                .filter_map(|iri| schema.profile_by_iri(iri));
            (h, known.map(|p| schema.profile(p).keyword).collect())
        })
        .collect();
    let values: usize = ds.iter().map(|(_, o)| o.len()).sum();
    let mut coverage = cim_kit::validate::profile_coverage(&ds);
    coverage.retain(|c| c.objects > 0);
    // Looked up by local name, so this works on either vintage's namespace.
    let classes: Vec<(&str, usize)> = [
        "Substation",
        "ACLineSegment",
        "PowerTransformer",
        "SynchronousMachine",
        "EnergyConsumer",
        "Terminal",
    ]
    .into_iter()
    .filter_map(|name| Some((name, ds.count_class(schema.class_by_name(name)?))))
    .collect();

    if args.json {
        let files = files.iter().map(|(h, profiles)| {
            json::object([
                ("source", json::text(h.source.as_deref())),
                (
                    "id",
                    json::text(h.id.as_ref().map(|m| m.canonical()).as_deref()),
                ),
                (
                    "profiles",
                    json::array(profiles.iter().map(|p| json::text(Some(p)))),
                ),
                ("scenario_time", json::text(h.scenario_time.as_deref())),
                ("created", json::text(h.created.as_deref())),
            ])
        });
        let profiles = coverage.iter().map(|c| {
            json::object([
                ("profile", json::text(Some(c.keyword))),
                ("objects", c.objects.to_string()),
                ("values", c.attributes.to_string()),
            ])
        });
        let mut fields = vec![
            ("vintage", json::text(Some(schema.vintage))),
            ("content_id", json::text(Some(&ds.content_id().canonical()))),
            ("objects", ds.len().to_string()),
            ("values", values.to_string()),
            ("files", json::array(files)),
            (
                "classes",
                json::object(classes.iter().map(|(n, c)| (*n, c.to_string()))),
            ),
            ("profiles", json::array(profiles)),
        ];
        fields.extend(findings_json(&all, args.limit()));
        writeln!(out, "{}", json::object(fields))?;
        return Ok(exit_on_errors(&all));
    }

    writeln!(out, "== files ==")?;
    for (h, profiles) in &files {
        let profiles = match profiles.is_empty() {
            true => "(no profile)".to_owned(),
            false => profiles.join("+"),
        };
        writeln!(
            out,
            "  {:<44} {profiles:<18} {}",
            h.source.as_deref().unwrap_or("(unnamed)"),
            h.scenario_time.as_deref().unwrap_or("-")
        )?;
    }

    writeln!(out, "\n== model ==")?;
    writeln!(out, "  {:<20} {}", "objects", ds.len())?;
    writeln!(out, "  {:<20} {values}", "values")?;
    for (name, n) in classes {
        writeln!(out, "  {name:<20} {n}")?;
    }

    writeln!(out, "\n== profile coverage ==")?;
    for c in coverage {
        writeln!(
            out,
            "  {:<6} {:>8} objects {:>10} values",
            c.keyword, c.objects, c.attributes
        )?;
    }
    print_report(out, &all, args.limit(), "diagnostics")?;
    Ok(exit_on_errors(&all))
}

fn validate(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let wanted = match &args.rule {
        None => None,
        Some(code) => Some(
            *cim_kit::Rule::ALL
                .iter()
                .find(|r| r.code().eq_ignore_ascii_case(code))
                .ok_or_else(|| {
                    let known: Vec<&str> = cim_kit::Rule::ALL.iter().map(|r| r.code()).collect();
                    format!("no rule {code:?}; the codes are {}", known.join(", "))
                })?,
        ),
    };
    let (ds, report) = args.load(schema)?;
    let mut all = report;
    let checks = cim_kit::ValidateOptions::thorough().with_max_per_rule(args.limit());
    all.extend(ds.validate_with(&checks));
    if let Some(wanted) = wanted {
        all.diagnostics.retain(|d| d.rule == wanted);
        all.omitted.retain(|o| o.rule == wanted);
    }

    if args.json {
        let mut fields = vec![
            ("vintage", json::text(Some(schema.vintage))),
            ("objects", ds.len().to_string()),
        ];
        fields.extend(findings_json(&all, args.limit()));
        writeln!(out, "{}", json::object(fields))?;
    } else {
        print_report(out, &all, args.limit(), "findings")?;
    }
    Ok(exit_on_errors(&all))
}

fn export(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let dir = args.out_dir()?;
    let (ds, report) = args.load(schema)?;
    let mut saved = ds
        .save_as_loaded(&dir)
        .map_err(|e| format!("writing to {}: {e}", dir.display()))?;

    // An input that declared no profile has no file set to reproduce: write one file per
    // profile instead, and say so on stderr.
    if saved.unwritten > 0 && saved.written.is_empty() && !ds.is_empty() {
        let _ = writeln!(
            io::stderr(),
            "note: no input file declares a profile, so there is no file set to reproduce; \
             writing one file per profile instead (--assume-profile names one explicitly)"
        );
        let stem = args
            .inputs
            .first()
            .and_then(|p| p.file_stem())
            .map_or_else(|| "model".to_owned(), |s| s.to_string_lossy().into_owned());
        let written = ds
            .save_all_profiles(&dir, &stem)
            .map_err(|e| format!("writing to {}: {e}", dir.display()))?;
        saved = written;
    }

    // `--quiet` suppresses the file list, as in `rdf`; skipped files still go to stderr.
    if !args.quiet {
        for p in &saved.written {
            writeln!(out, "{}", p.display())?;
        }
    }
    for s in &saved.skipped {
        let _ = writeln!(io::stderr(), "skipped: {s}");
    }
    if saved.unwritten > 0 {
        let _ = writeln!(
            io::stderr(),
            "warning: {} object(s) belong to no exported file",
            saved.unwritten
        );
    }
    if saved.written.is_empty() && !ds.is_empty() {
        return Err("nothing was written".to_owned().into());
    }
    Ok(exit_on_errors(&report))
}

fn rdf(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let dir = args.out_dir()?;
    let (ds, report) = args.load(schema)?;
    let syntax = if args.ntriples {
        Syntax::NTriples
    } else {
        Syntax::Turtle
    };
    let extension = if args.ntriples { "nt" } else { "ttl" };

    // One graph per profile by default, since ENTSO-E's shapes are per profile; `--merged`
    // writes the whole model as one. Named profiles together form a *single* graph.
    let graphs: Vec<(String, cim_kit::ProfileMask)> = if args.merged {
        vec![("model".to_owned(), 0)]
    } else if !args.profile.is_empty() {
        vec![(args.profile_label(schema)?, args.profile_mask(schema)?)]
    } else {
        (0..schema.profiles.len())
            .map(|i| {
                let p = ProfileId(i as u16);
                (schema.profile(p).keyword.to_owned(), p.mask())
            })
            .collect()
    };

    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut empty: Vec<&str> = Vec::new();
    for (name, mask) in &graphs {
        let (name, mask) = (name.as_str(), *mask);
        // No file for a profile without data (headers alone would pass as an export);
        // `--merged` is exempt.
        if mask != 0 && !cim_kit::rdf::has_content(&ds, mask) {
            empty.push(name);
            continue;
        }
        let path = dir.join(format!("{name}.{extension}"));
        let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        cim_kit::rdf::write(
            &ds,
            io::BufWriter::with_capacity(1 << 16, file),
            &RdfOptions::new(syntax).profiles(mask),
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
        if !args.quiet {
            writeln!(out, "{}", path.display())?;
        }
    }
    if !empty.is_empty() {
        let _ = writeln!(
            io::stderr(),
            "no data for {} — no graph written",
            empty.join(", ")
        );
    }
    Ok(exit_on_errors(&report))
}

fn diff(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let [base, target] = match args.inputs.as_slice() {
        [a, b] => [a, b],
        _ => {
            return Err("diff takes exactly two inputs: <base> <target>"
                .to_owned()
                .into());
        }
    };
    let load = |input: &PathBuf| args.load_whole(schema, std::slice::from_ref(input));
    let ((before, _), (after, _)) = (load(base)?, load(target)?);

    let mut options = cim_kit::DiffOptions::default();
    if !args.profile.is_empty() {
        options = options.profiles(args.profile_mask(schema)?);
    }
    let change = before
        .difference_to(&after, &options)
        .map_err(|e| e.to_string())?;
    let said = |set: &[cim_kit::Description]| set.iter().map(|d| d.len()).sum::<usize>();
    let _ = writeln!(
        io::stderr(),
        "{} added, {} removed, {} changed — {} statements to retract, {} to assert",
        change.added,
        change.removed,
        change.changed,
        said(&change.model.reverse),
        said(&change.model.forward)
    );

    match &args.out {
        Some(path) => {
            let file =
                std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
            cim_kit::writer::write_difference(
                schema,
                &change.model,
                io::BufWriter::new(file),
                &Default::default(),
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
            writeln!(out, "{}", path.display())?;
        }
        // No `--out`: the change set goes to stdout, the summary to stderr.
        None => {
            cim_kit::writer::write_difference(schema, &change.model, &mut *out, &Default::default())
                .map_err(|e| e.to_string())?
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Apply one or more change sets to a model and write the result.
///
/// The counterpart of `diff`. Change sets are named with `--change` rather than found
/// among the inputs: whether a file is model or change is the caller's to state.
fn apply(out: &mut dyn Write, args: &Args) -> Result<ExitCode, Fail> {
    let schema = args.schema()?;
    let dir = args.out_dir()?;
    if args.change.is_empty() {
        return Err("apply needs at least one --change FILE".to_owned().into());
    }
    let (mut ds, report) = args.load_whole(schema, &args.inputs)?;

    let mut applied = cim_kit::Report::default();
    for path in &args.change {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let (diff, findings) = cim_kit::reader::read_difference(
            schema,
            std::io::BufReader::new(file),
            name.as_deref(),
            &args.read_options(schema)?,
        )
        .map_err(|e| format!("{}: {}", path.display(), load_error(e)))?;
        applied.extend(findings);
        // In the order given: each change set applies to the state the previous one left.
        // Refused, nothing is written: the model is not what was asked for.
        let report = ds
            .apply_difference(&diff)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        applied.extend(report);
    }

    let saved = ds
        .save_as_loaded(&dir)
        .map_err(|e| format!("writing to {}: {e}", dir.display()))?;
    if !args.quiet {
        for p in &saved.written {
            writeln!(out, "{}", p.display())?;
        }
    }
    print_report(&mut io::stderr(), &applied, args.limit(), "applying")?;
    if saved.unwritten > 0 {
        return Err(format!("{} object(s) belong to no exported file", saved.unwritten).into());
    }
    let mut all = report;
    all.extend(applied);
    Ok(exit_on_errors(&all))
}

// ---------------------------------------------------------------------------
// Shared plumbing
// ---------------------------------------------------------------------------

/// A command either failed with something to say, or was told to stop writing.
enum Fail {
    Message(String),
    Pipe,
}

impl From<String> for Fail {
    fn from(m: String) -> Fail {
        Fail::Message(m)
    }
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Fail {
        match e.kind() {
            io::ErrorKind::BrokenPipe => Fail::Pipe,
            _ => Fail::Message(e.to_string()),
        }
    }
}

/// Resolve a profile keyword, naming the ones that exist when it is not one.
fn profile_by_keyword(schema: &'static Schema, key: &str) -> Result<ProfileId, String> {
    schema.profile_by_keyword(key).ok_or_else(|| {
        let known: Vec<&str> = schema.profiles.iter().map(|p| p.keyword).collect();
        format!("no profile {key:?} in {}; it has {known:?}", schema.vintage)
    })
}

fn no_vintage() -> String {
    "this build has no CIM vintage compiled in; rebuild with --features cgmes3".to_owned()
}

/// A load error as the person at the terminal needs it.
///
/// A spent budget suggests a `--max-input` value instead of the library's remedy.
fn load_error(e: cim_kit::Error) -> String {
    match e {
        cim_kit::Error::InputTooLarge {
            limit,
            read,
            source,
        } => {
            let within = source
                .map(|s| format!(" while reading {s}"))
                .unwrap_or_default();
            format!(
                "input exceeds the {} input budget ({} read{within}); \
                 rerun with --max-input {}, or --max-input unlimited",
                flag_size(limit),
                flag_size(read),
                flag_size(limit.saturating_mul(4)),
            )
        }
        other => other.to_string(),
    }
}

const SIZE_UNITS: [(&str, u64); 9] = [
    ("tib", 1 << 40),
    ("gib", 1 << 30),
    ("mib", 1 << 20),
    ("kib", 1 << 10),
    ("tb", 1_000_000_000_000),
    ("gb", 1_000_000_000),
    ("mb", 1_000_000),
    ("kb", 1_000),
    ("b", 1),
];

/// `--max-input`'s argument: an integer with an optional unit, or `unlimited`.
///
/// Integers only: `1536MiB`, not `1.5GiB`.
fn parse_size(text: &str) -> Result<u64, String> {
    let t = text.trim().to_ascii_lowercase();
    if t == "unlimited" {
        return Ok(0);
    }
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, unit) = t.split_at(digits);
    let scale = match unit.trim() {
        "" => Some(1),
        u => SIZE_UNITS
            .iter()
            .find(|(name, _)| *name == u)
            .map(|(_, s)| *s),
    };
    number
        .parse::<u64>()
        .ok()
        .zip(scale)
        .and_then(|(n, s)| n.checked_mul(s))
        .ok_or_else(|| {
            format!(
                "--max-input takes a size such as 512MB, 8GiB or 1048576 (units B, KB, MB, GB, \
                 TB, KiB, MiB, GiB, TiB), or `unlimited`; not {text:?}"
            )
        })
}

/// A byte count in the form `--max-input` accepts, so it can be pasted back.
fn flag_size(n: u64) -> String {
    SIZE_UNITS[..4]
        .iter()
        .find(|(_, s)| n >= *s && n.is_multiple_of(*s))
        .map_or_else(
            || format!("{n}B"),
            |(name, s)| {
                let unit = format!("{}iB", name[..1].to_ascii_uppercase());
                format!("{}{unit}", n / s)
            },
        )
}

/// The findings to list, errors first; zero for all.
fn listed(report: &cim_kit::Report, limit: usize) -> Vec<&cim_kit::Diagnostic> {
    let mut all: Vec<_> = report.iter().collect();
    all.sort_by_key(|d| d.severity);
    all.truncate(if limit == 0 { usize::MAX } else { limit });
    all
}

/// The findings of a report, as fields of a JSON object.
fn findings_json(report: &cim_kit::Report, limit: usize) -> Vec<(&'static str, String)> {
    let number = |n: Option<u64>| n.map_or_else(|| "null".to_owned(), |n| n.to_string());
    let findings = listed(report, limit).into_iter().map(|d| {
        json::object([
            ("severity", json::text(Some(&d.severity.to_string()))),
            ("rule", json::text(Some(d.rule.code()))),
            ("message", json::text(Some(&d.message))),
            ("class", json::text(d.class)),
            (
                "object",
                json::text(d.object.as_ref().map(|o| o.canonical()).as_deref()),
            ),
            ("attribute", json::text(d.attribute)),
            ("source", json::text(d.source.as_deref())),
            ("position", number(d.position)),
            ("related_position", number(d.related_position)),
        ])
    });
    let rules = report.summary();
    let rules = rules.iter().map(|(rule, n)| (rule.code(), n.to_string()));
    vec![
        ("errors", report.count(Severity::Error).to_string()),
        ("warnings", report.count(Severity::Warning).to_string()),
        ("notes", report.count(Severity::Info).to_string()),
        ("rules", json::object(rules)),
        ("findings", json::array(findings)),
    ]
}

/// Just enough JSON to write one document: each function returns a serialized value.
mod json {
    pub fn text(s: Option<&str>) -> String {
        let Some(s) = s else {
            return "null".to_owned();
        };
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                // Escaped beyond what JSON asks: C1 controls can drive a terminal.
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    pub fn array(items: impl IntoIterator<Item = String>) -> String {
        format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
    }

    pub fn object<'a>(fields: impl IntoIterator<Item = (&'a str, String)>) -> String {
        let fields: Vec<String> = fields
            .into_iter()
            .map(|(k, v)| format!("{}:{v}", text(Some(k))))
            .collect();
        format!("{{{}}}", fields.join(","))
    }
}

fn print_report(
    out: &mut dyn Write,
    report: &cim_kit::Report,
    limit: usize,
    label: &str,
) -> Result<(), Fail> {
    writeln!(out, "\n== {label} ==")?;
    if report.is_empty() {
        writeln!(out, "  none")?;
        return Ok(());
    }
    for (rule, n) in report.summary() {
        writeln!(out, "  {rule}  {n:>7}")?;
    }
    writeln!(out)?;
    let shown = listed(report, limit);
    for d in &shown {
        writeln!(out, "  {d}")?;
    }
    let rest = report.total() - shown.len();
    if rest > 0 {
        writeln!(out, "  … {rest} more (--limit 0 for all)")?;
    }
    Ok(())
}

fn exit_on_errors(report: &cim_kit::Report) -> ExitCode {
    if report.has_errors() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[derive(Default)]
struct Args {
    command: Option<String>,
    inputs: Vec<PathBuf>,
    out: Option<PathBuf>,
    vintage: Option<String>,
    profile: Vec<String>,
    assume_profile: Option<String>,
    change: Vec<PathBuf>,
    rule: Option<String>,
    ntriples: bool,
    merged: bool,
    strict: bool,
    single_description: bool,
    quiet: bool,
    help: bool,
    version: bool,
    json: bool,
    limit: Option<usize>,
    max_input: Option<u64>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        fn value(raw: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
            raw.next().ok_or_else(|| format!("{flag} needs a value"))
        }

        let mut args = Args::default();
        let mut raw = raw;
        while let Some(a) = raw.next() {
            match a.as_str() {
                "-h" | "--help" => args.help = true,
                "-V" | "--version" => args.version = true,
                "-q" | "--quiet" => args.quiet = true,
                "--strict" => args.strict = true,
                "--single-description" => args.single_description = true,
                "--ntriples" => args.ntriples = true,
                "--merged" => args.merged = true,
                "--json" => args.json = true,
                "-o" | "--out" => args.out = Some(PathBuf::from(value(&mut raw, "--out")?)),
                "--vintage" => args.vintage = Some(value(&mut raw, "--vintage")?),
                "--profile" => args.profile.push(value(&mut raw, "--profile")?),
                "--change" => args
                    .change
                    .push(PathBuf::from(value(&mut raw, "--change")?)),
                "--assume-profile" => {
                    args.assume_profile = Some(value(&mut raw, "--assume-profile")?)
                }
                "--rule" => args.rule = Some(value(&mut raw, "--rule")?),
                "--max-input" => {
                    args.max_input = Some(parse_size(&value(&mut raw, "--max-input")?)?);
                }
                "--limit" => {
                    let v = value(&mut raw, "--limit")?;
                    args.limit = Some(
                        v.parse()
                            .map_err(|_| format!("--limit takes a number, not {v:?}"))?,
                    );
                }
                // Reject any unknown flag, short ones too, or it would be taken for an
                // input path and silently ignored. A bare `-` is kept for a future stdin.
                other if other.starts_with('-') && other != "-" => {
                    return Err(format!("unknown option {other:?}"));
                }
                _ if args.command.is_none() => args.command = Some(a),
                _ => args.inputs.push(PathBuf::from(a)),
            }
        }
        Ok(args)
    }

    /// Which schema to read against: what `--vintage` says, or what the files say.
    ///
    /// Detected by default, since the documents declare it.
    fn schema(&self) -> Result<&'static Schema, String> {
        if let Some(key) = &self.vintage {
            return VINTAGES
                .iter()
                .find(|s| s.vintage.eq_ignore_ascii_case(key))
                .copied()
                .ok_or_else(|| {
                    let known: Vec<&str> = VINTAGES.iter().map(|s| s.vintage).collect();
                    format!("no vintage {key:?} in this build; it has {known:?}")
                });
        }
        // Every input until one answers, not just the first.
        let files = files_of(&self.inputs)?;
        if let Some(schema) = cim_kit::load::detect_vintage(&files) {
            return Ok(schema);
        }
        VINTAGES.first().copied().ok_or_else(no_vintage)
    }

    /// The profiles named with `--profile`, as one mask.
    ///
    /// A set, because one file may serve several (`--profile EQ --profile OP --profile SC`).
    fn profile_mask(&self, schema: &'static Schema) -> Result<cim_kit::ProfileMask, String> {
        let mut mask = 0;
        for key in &self.profile {
            mask |= profile_by_keyword(schema, key)?.mask();
        }
        Ok(mask)
    }

    /// The keywords named with `--profile`, joined as a file name.
    fn profile_label(&self, schema: &'static Schema) -> Result<String, String> {
        let mut parts = Vec::new();
        for key in &self.profile {
            parts.push(schema.profile(profile_by_keyword(schema, key)?).keyword);
        }
        Ok(parts.join("_"))
    }

    fn read_options(&self, schema: &'static Schema) -> Result<ReadOptions, String> {
        let mut o = if self.strict {
            ReadOptions::strict()
        } else {
            ReadOptions::lenient()
        };
        // For files with no `md:FullModel`, which otherwise belong to no profile.
        if let Some(keyword) = &self.assume_profile {
            o.assume_profile = Some(profile_by_keyword(schema, keyword)?);
        }
        if let Some(max) = self.max_input {
            o.max_input_bytes = max;
        }
        // The first of each kind are enough to list the first of all; the totals count the rest.
        Ok(o.with_max_per_rule(self.limit())
            .with_single_description(self.single_description))
    }

    fn out_dir(&self) -> Result<PathBuf, String> {
        self.out
            .clone()
            .ok_or_else(|| "this command needs --out DIR".to_owned())
    }

    /// How many findings to list; zero for all.
    fn limit(&self) -> usize {
        self.limit.unwrap_or(if self.json { 0 } else { 20 })
    }

    /// Load every input into one dataset, reporting what could not be read.
    fn load(&self, schema: &'static Schema) -> Result<(Dataset, cim_kit::Report), String> {
        let (ds, load) = self.load_set(schema, &self.inputs)?;
        Ok((ds, load.report))
    }

    /// The same for a command whose result would be wrong, not merely smaller, without a
    /// file: a missing object reads as a deleted one.
    fn load_whole(
        &self,
        schema: &'static Schema,
        inputs: &[PathBuf],
    ) -> Result<(Dataset, cim_kit::Report), String> {
        let (ds, load) = self.load_set(schema, inputs)?;
        if let Some(d) = load.report.by_rule(cim_kit::Rule::UnreadableFile).next() {
            return Err(format!(
                "{}: {} (every input must be read whole)",
                d.source.as_deref().unwrap_or("an input"),
                d.message
            ));
        }
        Ok((ds, load.report))
    }

    fn load_set(
        &self,
        schema: &'static Schema,
        inputs: &[PathBuf],
    ) -> Result<(Dataset, cim_kit::LoadReport), String> {
        if inputs.is_empty() {
            return Err("no inputs given; `cim --help` shows the usage".to_owned());
        }
        let mut ds = Dataset::new(schema);
        let report = ds
            .load_files(files_of(inputs)?, &self.read_options(schema)?)
            .map_err(load_error)?;
        Ok((ds, report))
    }
}

/// Every CIM file the inputs name. An input that is missing or holds none is an error: a
/// typo among several must not pass as a smaller model.
fn files_of(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for input in inputs {
        let found = cim_kit::instance_files(input).map_err(|e| e.to_string())?;
        if found.is_empty() {
            return Err(format!("no CIM/XML or zip files under {}", input.display()));
        }
        files.extend(found);
    }
    Ok(files)
}
