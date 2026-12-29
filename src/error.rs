//! Errors and structured diagnostics.

use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

/// A hard failure: the operation could not be completed.
///
/// Problems that leave the data usable (an unknown class, an unresolved reference) are [`Diagnostic`]s instead.
///
/// `#[non_exhaustive]`: match with a wildcard arm.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    Io(std::io::Error),
    /// The document is not well-formed XML: an end tag that does not match, a second
    /// document element, text outside it, a broken attribute.
    Xml {
        message: String,
        /// The document being read: a file name or an archive entry.
        source: Option<String>,
        /// Byte offset of the offending markup.
        position: Option<u64>,
    },
    /// The input ended before the document did — typically an interrupted transfer.
    ///
    /// Distinct from [`Error::Xml`] so a pipeline can fetch the file again rather than
    /// reject its producer.
    Truncated {
        /// The innermost element still open, as written (`cim:ACLineSegment`).
        open: Option<String>,
        source: Option<String>,
        /// Byte offset where the unfinished construct starts: the open element's `<`, or
        /// the `<` or `&` of markup the input cut through.
        position: u64,
    },
    /// The document is well-formed XML but not a CIM/XML document (or, under
    /// [`Strictness::Strict`](crate::reader::Strictness::Strict), names something the
    /// schema does not define).
    NotCimXml {
        message: String,
        source: Option<String>,
        position: Option<u64>,
    },
    /// A change set was not applied, and the dataset is unchanged: the model it supersedes
    /// is not the one loaded, or one of its preconditions does not hold.
    NotApplicable {
        reason: String,
    },
    /// Two models built from different CIM vintages cannot be combined.
    ///
    /// Class and attribute identifiers index one vintage's tables and mean something else
    /// in another.
    SchemaMismatch {
        left: &'static str,
        right: &'static str,
    },
    /// No file under the given path declares a CIM vocabulary this build recognises.
    ///
    /// Either the input is not CIM/XML, or it is a vintage this build has no feature for.
    UnknownVintage {
        path: String,
        /// The vintages that *are* compiled in.
        known: Vec<&'static str>,
    },
    /// A zip archive could not be read.
    #[cfg(feature = "zip")]
    Zip(String),
    /// The input exceeded [`ReadOptions::max_input_bytes`](crate::reader::ReadOptions::max_input_bytes).
    ///
    /// The budget covers one load call, every file and decompressed archive entry of it.
    /// Never downgraded to a diagnostic by lenient reading: the dataset is incomplete and
    /// should be discarded.
    InputTooLarge {
        /// The budget in force, in bytes.
        limit: u64,
        /// Bytes accepted, across the whole load call, when the budget was exceeded.
        read: u64,
        /// The document being read: a file name or an archive entry.
        source: Option<String>,
    },
}

impl Error {
    /// The byte offset in the source document this error concerns, when it has one.
    pub fn position(&self) -> Option<u64> {
        match self {
            Error::Xml { position, .. } | Error::NotCimXml { position, .. } => *position,
            Error::Truncated { position, .. } => Some(*position),
            _ => None,
        }
    }

    pub(crate) fn xml(message: impl Into<String>) -> Error {
        Error::Xml {
            message: message.into(),
            source: None,
            position: None,
        }
    }

    pub(crate) fn not_cim(message: impl Into<String>) -> Error {
        Error::NotCimXml {
            message: message.into(),
            source: None,
            position: None,
        }
    }

    /// Fill in where a document error happened, keeping what is already known.
    pub(crate) fn locate(mut self, at_source: Option<&str>, at: u64) -> Error {
        if let Error::Xml {
            source, position, ..
        }
        | Error::NotCimXml {
            source, position, ..
        } = &mut self
        {
            position.get_or_insert(at);
            if source.is_none() {
                *source = at_source.map(str::to_owned);
            }
        }
        if let Error::Truncated { source, .. } = &mut self
            && source.is_none()
        {
            *source = at_source.map(str::to_owned);
        }
        self
    }

    /// What went wrong, without the source and position, for a [`Diagnostic`] that
    /// carries both as fields.
    pub(crate) fn detail(&self) -> String {
        match self {
            Error::Xml { message, .. } => format!("malformed XML: {message}"),
            Error::NotCimXml { message, .. } => format!("not a CIM/XML document: {message}"),
            Error::Truncated { open, .. } => match open {
                Some(open) => format!("truncated: the input ends inside <{open}>"),
                None => "truncated: the input ends inside markup".to_owned(),
            },
            other => other.to_string(),
        }
    }
}

/// ` in EQ.xml at byte 120`, from whatever is known.
fn write_location(
    f: &mut fmt::Formatter<'_>,
    source: Option<&str>,
    position: Option<u64>,
) -> fmt::Result {
    if let Some(s) = source {
        write!(f, " in {s}")?;
    }
    if let Some(p) = position {
        write!(f, " at byte {p}")?;
    }
    Ok(())
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Xml {
                message,
                source,
                position,
            } => {
                f.write_str("malformed XML")?;
                write_location(f, source.as_deref(), *position)?;
                write!(f, ": {message}")
            }
            Error::NotCimXml {
                message,
                source,
                position,
            } => {
                f.write_str("not a CIM/XML document")?;
                write_location(f, source.as_deref(), *position)?;
                write!(f, ": {message}")
            }
            Error::Truncated {
                open,
                source,
                position,
            } => {
                f.write_str("truncated document")?;
                if let Some(s) = source {
                    write!(f, " {s}")?;
                }
                match open {
                    Some(open) => write!(
                        f,
                        ": the input ends inside <{open}>, unfinished from byte {position}"
                    )?,
                    None => write!(f, ": the input ends inside markup at byte {position}")?,
                }
                f.write_str("; was the transfer interrupted?")
            }
            Error::NotApplicable { reason } => write!(f, "change set not applied: {reason}"),
            Error::SchemaMismatch { left, right } => write!(
                f,
                "cannot combine a {left} model with a {right} one: class and attribute \
                 identifiers belong to one vintage's tables"
            ),
            Error::UnknownVintage { path, known } => write!(
                f,
                "no CIM vintage recognised in {path}: not a CIM/XML input, or a vocabulary \
                 this build has no feature for (it has {known:?})"
            ),
            #[cfg(feature = "zip")]
            Error::Zip(m) => write!(f, "zip archive error: {m}"),
            Error::InputTooLarge {
                limit,
                read,
                source,
            } => {
                write!(
                    f,
                    "input exceeds the {} input budget after reading {}",
                    human_bytes(*limit),
                    human_bytes(*read)
                )?;
                if let Some(source) = source {
                    write!(f, " (while reading {source})")?;
                }
                write!(
                    f,
                    "; raise it with ReadOptions::with_max_input_bytes, or pass 0 for no limit"
                )
            }
        }
    }
}

/// A byte count the way a person reads one: `2 GiB`, `512 KiB`, `17 B`.
///
/// Exact multiples print as integers, everything else to one decimal.
pub(crate) fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut unit = 0;
    let mut value = n;
    while unit + 1 < UNITS.len() && value >= 1024 && value.is_multiple_of(1024) {
        value /= 1024;
        unit += 1;
    }
    if unit > 0 || n < 1024 {
        return format!("{value} {}", UNITS[unit]);
    }
    #[allow(clippy::cast_precision_loss)] // one decimal of a human-facing figure
    let mut f = n as f64;
    let mut unit = 0;
    while unit + 1 < UNITS.len() && f >= 1024.0 {
        f /= 1024.0;
        unit += 1;
    }
    format!("{f:.1} {}", UNITS[unit])
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<quick_xml::events::attributes::AttrError> for Error {
    fn from(e: quick_xml::events::attributes::AttrError) -> Error {
        Error::xml(e.to_string())
    }
}

/// How much a diagnostic matters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    /// Violates the standard; the model is not conforming.
    Error,
    /// Legal but suspect, or a tolerated deviation.
    Warning,
    /// Informational, e.g. a deprecated attribute in use.
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        })
    }
}

/// A stable identifier for the rule that produced a diagnostic.
///
/// Rule codes let a pipeline filter, suppress or fail on specific classes of problem
/// without matching message text.
///
/// One macro declares the variants, their codes and [`Rule::ALL`], so they cannot drift.
macro_rules! rules {
    ($($(#[$doc:meta])* $name:ident => $code:literal,)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
        #[non_exhaustive]
        pub enum Rule {
            $($(#[$doc])* $name,)*
        }

        impl Rule {
            /// Short stable code, e.g. `CIM0007`, suitable for CI filters.
            pub const fn code(self) -> &'static str {
                match self {
                    $(Rule::$name => $code,)*
                }
            }

            /// Every rule, so tooling can enumerate the catalogue.
            pub const ALL: &'static [Rule] = &[$(Rule::$name,)*];
        }
    };
}

rules! {
    /// An element names a class the schema does not define.
    UnknownClass => "CIM0001",
    /// An element names an attribute the schema does not define for its class.
    UnknownAttribute => "CIM0002",
    /// An attribute value could not be parsed as its declared type.
    InvalidValue => "CIM0003",
    /// An identifier is not a UUID, as IEC 61970-552 requires.
    NonConformingMrid => "CIM0004",
    /// An identifier is used where it must be unique: by objects of unrelated classes,
    /// defined twice with `rdf:ID` in one document, or — with
    /// [`ReadOptions::single_description`](crate::reader::ReadOptions::single_description)
    /// — described twice in one document.
    DuplicateMrid => "CIM0005",
    /// A reference points at an object not present in the dataset.
    DanglingReference => "CIM0006",
    /// A required attribute is missing.
    MissingRequired => "CIM0007",
    /// An attribute occurs more often than its multiplicity permits; from the reader, a
    /// single-valued one given again with the same value.
    CardinalityExceeded => "CIM0008",
    /// A reference points at an object of the wrong class.
    WrongReferenceTarget => "CIM0009",
    /// An attribute is used outside the profiles that declare it.
    AttributeNotInProfile => "CIM0010",
    /// An abstract class was instantiated.
    AbstractInstantiated => "CIM0011",
    /// A deprecated element is in use.
    Deprecated => "CIM0012",
    /// The file header is missing or incomplete.
    MalformedHeader => "CIM0013",
    /// A header depends on a model that is not loaded, nor superseded by one that is.
    UnsatisfiedDependency => "CIM0014",
    /// A structural problem in the document that did not prevent reading.
    Structure => "CIM0015",
    /// A stored value does not have the shape its attribute declares.
    ///
    /// CIM/XML carries no datatype information, so this is only detectable against the
    /// schema (e.g. text where a float is declared, or another enumeration's literal).
    DatatypeMismatch => "CIM0016",
    /// An attribute the schema pins with `cims:isFixed` carries a different value.
    FixedValueMismatch => "CIM0017",
    /// One single-valued attribute was given two different values.
    ///
    /// By two loaded files: merging keeps the later and discards the other; see
    /// [`Dataset::merge_conflicts`]. Twice in one document, in one element or in two
    /// descriptions of the object: the reader keeps the later and reports an error with
    /// [`Diagnostic::related_position`] at the first.
    ///
    /// [`Dataset::merge_conflicts`]: crate::Dataset::merge_conflicts
    ConflictingValue => "CIM0018",
    /// A value, identifier or reference holds a character XML 1.0 cannot represent.
    ///
    /// XML's `Char` production excludes most of the C0 range, even as a character
    /// reference, so it cannot be written at all. The reader strips such characters and
    /// reports them; validation also flags values set through the API.
    IllegalXmlCharacter => "CIM0019",
    /// A file or archive entry in the model set could not be read; it contributes nothing.
    ///
    /// Under [`Strictness::Lenient`](crate::reader::Strictness::Lenient) the load records
    /// this and reads the remaining files; under `Strict` it is an [`Error`].
    UnreadableFile => "CIM0022",
    /// The document is written against a different schema vintage than the one reading it.
    ///
    /// Detected from the root's namespaces (`…/CIM100#` for CGMES 3.0,
    /// `…/CIM-schema-cim16#` for 2.4.15), reported once instead of one `CIM0001` per element.
    WrongVintage => "CIM0021",
    /// An identifier has no valid RDF/XML serialization.
    ///
    /// `rdf:ID` is an XML `NCName` and `rdf:about` an IRI reference; every UUID is fine.
    /// An identifier that is neither (one containing a space, say) is still written, but
    /// the document is not valid RDF/XML, though it is well-formed XML.
    UnserializableIdentifier => "CIM0020",
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A structured finding, usable by CI and tooling rather than only printable.
///
/// The object and attribute fields hold the identifier and the schema's name, not
/// rendered text, so callers can group or look up findings without parsing messages.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Diagnostic {
    pub severity: Severity,
    pub rule: Rule,
    /// Identifier of the object concerned, when the finding is object-scoped.
    pub object: Option<crate::mrid::Mrid>,
    /// Class name of that object.
    pub class: Option<&'static str>,
    /// Qualified attribute name, when the finding is attribute-scoped.
    pub attribute: Option<&'static str>,
    /// Source file the finding came from.
    pub source: Option<String>,
    /// Byte offset in the source document, when the finding came from parsing.
    ///
    /// An offset, not a line, because the reader streams; [`line_and_column`] converts.
    /// The reader records the start of the element concerned: its `<`.
    pub position: Option<u64>,
    /// Byte offset of an earlier occurrence the finding refers to, such as the first of
    /// two conflicting values.
    pub related_position: Option<u64>,
    pub message: String,
}

/// Convert a byte offset in `source` to a 1-based line and column.
///
/// Pairs with [`Diagnostic::position`], which the streaming reader records instead of a
/// line number. Reads `source` up to `position` only.
pub fn line_and_column(source: &str, position: u64) -> (u64, u64) {
    let upto = &source.as_bytes()[..(position as usize).min(source.len())];
    let line = upto.iter().filter(|&&b| b == b'\n').count() as u64 + 1;
    let col = match upto.iter().rposition(|&b| b == b'\n') {
        Some(i) => (upto.len() - i) as u64,
        None => upto.len() as u64 + 1,
    };
    (line, col)
}

impl Diagnostic {
    pub fn new(severity: Severity, rule: Rule, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            severity,
            rule,
            object: None,
            class: None,
            attribute: None,
            source: None,
            position: None,
            related_position: None,
            message: message.into(),
        }
    }

    pub fn error(rule: Rule, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Severity::Error, rule, message)
    }
    pub fn warning(rule: Rule, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Severity::Warning, rule, message)
    }
    pub fn info(rule: Rule, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(Severity::Info, rule, message)
    }

    pub(crate) fn with_message(mut self, message: impl Into<String>) -> Diagnostic {
        self.message = message.into();
        self
    }

    pub fn with_object(mut self, mrid: impl Into<crate::mrid::Mrid>) -> Diagnostic {
        self.object = Some(mrid.into());
        self
    }
    pub fn with_class(mut self, class: &'static str) -> Diagnostic {
        self.class = Some(class);
        self
    }
    pub fn with_attribute(mut self, attr: &'static str) -> Diagnostic {
        self.attribute = Some(attr);
        self
    }
    pub fn with_source(mut self, source: impl Into<String>) -> Diagnostic {
        self.source = Some(source.into());
        self
    }
    /// Record the byte offset in the source document the finding came from.
    pub fn with_position(mut self, position: u64) -> Diagnostic {
        self.position = Some(position);
        self
    }
    /// Record the byte offset of an earlier occurrence the finding refers to.
    pub fn with_related_position(mut self, position: u64) -> Diagnostic {
        self.related_position = Some(position);
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}[{}]", self.severity, self.rule.code())?;
        if let Some(src) = &self.source {
            write!(f, " {src}")?;
        }
        if let Some(pos) = self.position {
            // `@` rather than `:` so the number is not mistaken for a line.
            let gap = if self.source.is_some() { "" } else { " " };
            write!(f, "{gap}@{pos}")?;
        }
        write!(f, ": {}", self.message)?;
        if let Some(class) = self.class {
            write!(f, " [{class}")?;
            match &self.object {
                Some(o) => write!(f, " {o}]")?,
                None => write!(f, "]")?,
            }
        } else if let Some(o) = &self.object {
            write!(f, " [{o}]")?;
        }
        Ok(())
    }
}

/// Findings of one rule and severity that a limit kept out of a [`Report`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Omitted {
    pub rule: Rule,
    pub severity: Severity,
    pub count: usize,
}

/// The findings of a read or a validation.
///
/// Reading and validating record a limited number of findings **per rule and severity**
/// ([`Report::DEFAULT_MAX_PER_RULE`]) and count the rest in [`Report::omitted`], so no rule
/// hides another. [`Report::total`], [`count`](Report::count),
/// [`summary`](Report::summary) and [`has_errors`](Report::has_errors) include what was
/// omitted: their answers do not depend on the limit.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Report {
    /// The findings recorded.
    pub diagnostics: Vec<Diagnostic>,
    /// How many more were found; empty when every finding is recorded.
    pub omitted: Vec<Omitted>,
}

impl Report {
    /// How many findings of one rule and severity a read or a validation records by default.
    pub const DEFAULT_MAX_PER_RULE: usize = 1_000;

    pub fn push(&mut self, d: Diagnostic) {
        self.diagnostics.push(d);
    }

    /// Append another report; what each omitted adds up.
    pub fn extend(&mut self, other: Report) {
        self.diagnostics.extend(other.diagnostics);
        for o in other.omitted {
            self.omit(o);
        }
    }

    fn omit(&mut self, o: Omitted) {
        let same = |x: &&mut Omitted| (x.rule, x.severity) == (o.rule, o.severity);
        match self.omitted.iter_mut().find(same) {
            Some(x) => x.count += o.count,
            None => self.omitted.push(o),
        }
    }

    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty() && self.omitted.is_empty()
    }

    /// Number of findings recorded; [`Report::total`] is the number found.
    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    /// Number of findings, recorded or omitted.
    pub fn total(&self) -> usize {
        self.len() + self.omitted.iter().map(|o| o.count).sum::<usize>()
    }

    /// Number of findings of one severity, recorded or omitted.
    pub fn count(&self, severity: Severity) -> usize {
        let recorded = self.iter().filter(|d| d.severity == severity).count();
        let omitted = self.omitted.iter().filter(|o| o.severity == severity);
        recorded + omitted.map(|o| o.count).sum::<usize>()
    }

    /// Whether any finding is an error, i.e. the model is non-conforming.
    pub fn has_errors(&self) -> bool {
        self.iter().any(|d| d.severity == Severity::Error)
            || self.omitted.iter().any(|o| o.severity == Severity::Error)
    }

    /// The findings recorded.
    pub fn iter(&self) -> std::slice::Iter<'_, Diagnostic> {
        self.diagnostics.iter()
    }

    /// The findings recorded for one rule.
    pub fn by_rule(&self, rule: Rule) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter().filter(move |d| d.rule == rule)
    }

    /// Number of findings per rule, recorded or omitted, most frequent first.
    pub fn summary(&self) -> Vec<(Rule, usize)> {
        let mut counts: Vec<(Rule, usize)> = Vec::new();
        let recorded = self.iter().map(|d| (d.rule, 1));
        for (rule, n) in recorded.chain(self.omitted.iter().map(|o| (o.rule, o.count))) {
            match counts.iter_mut().find(|(r, _)| *r == rule) {
                Some((_, sum)) => *sum += n,
                None => counts.push((rule, n)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts
    }
}

/// A [`Report`] being made: applies the limit per rule and severity, and builds only the
/// findings it keeps.
#[derive(Debug)]
pub(crate) struct Recorder {
    report: Report,
    /// Zero for no limit.
    max_per_rule: usize,
    /// How many were found, by rule and severity.
    found: [[usize; 3]; Rule::ALL.len()],
}

impl Recorder {
    pub(crate) fn new(max_per_rule: usize) -> Recorder {
        Recorder {
            report: Report::default(),
            max_per_rule,
            found: [[0; 3]; Rule::ALL.len()],
        }
    }

    /// Count a finding, and say whether to record it.
    fn admit(&mut self, severity: Severity, rule: Rule) -> bool {
        let found = &mut self.found[rule as usize][severity as usize];
        *found += 1;
        self.max_per_rule == 0 || *found <= self.max_per_rule
    }

    pub(crate) fn push(&mut self, d: Diagnostic) {
        if self.admit(d.severity, d.rule) {
            self.report.push(d);
        }
    }

    fn record(
        &mut self,
        severity: Severity,
        rule: Rule,
        fill: impl FnOnce(Diagnostic) -> Diagnostic,
    ) {
        if self.admit(severity, rule) {
            self.report
                .push(fill(Diagnostic::new(severity, rule, String::new())));
        }
    }

    pub(crate) fn error(&mut self, rule: Rule, fill: impl FnOnce(Diagnostic) -> Diagnostic) {
        self.record(Severity::Error, rule, fill);
    }

    pub(crate) fn warning(&mut self, rule: Rule, fill: impl FnOnce(Diagnostic) -> Diagnostic) {
        self.record(Severity::Warning, rule, fill);
    }

    pub(crate) fn info(&mut self, rule: Rule, fill: impl FnOnce(Diagnostic) -> Diagnostic) {
        self.record(Severity::Info, rule, fill);
    }

    /// Take the report out, with what it omits.
    pub(crate) fn finish(&mut self) -> Report {
        if self.max_per_rule != 0 {
            for &rule in Rule::ALL {
                for severity in [Severity::Error, Severity::Warning, Severity::Info] {
                    let found = self.found[rule as usize][severity as usize];
                    let count = found.saturating_sub(self.max_per_rule);
                    if count > 0 {
                        self.report.omitted.push(Omitted {
                            rule,
                            severity,
                            count,
                        });
                    }
                }
            }
        }
        self.found = [[0; 3]; Rule::ALL.len()];
        std::mem::take(&mut self.report)
    }
}

impl IntoIterator for Report {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;
    fn into_iter(self) -> Self::IntoIter {
        self.diagnostics.into_iter()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for d in &self.diagnostics {
            writeln!(f, "{d}")?;
        }
        for o in &self.omitted {
            writeln!(
                f,
                "{}[{}]: {} more, not listed",
                o.severity, o.rule, o.count
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_applies_per_rule_and_severity_and_totals_do_not_depend_on_it() {
        let make = |max| {
            let mut r = Recorder::new(max);
            for _ in 0..5 {
                r.warning(Rule::ConflictingValue, |d| d.with_message("w"));
            }
            r.error(Rule::ConflictingValue, |d| d.with_message("e"));
            r.push(Diagnostic::info(Rule::Deprecated, "i"));
            r.finish()
        };
        let (two, all) = (make(2), make(0));
        assert_eq!((two.len(), two.total()), (4, 7));
        assert_eq!((all.len(), all.total()), (7, 7));
        assert!(all.omitted.is_empty());
        assert_eq!(two.summary(), all.summary());
        for s in [Severity::Error, Severity::Warning, Severity::Info] {
            assert_eq!(two.count(s), all.count(s));
        }
        assert!(
            two.to_string()
                .ends_with("warning[CIM0018]: 3 more, not listed\n")
        );

        let mut both = make(2);
        both.extend(make(2));
        assert_eq!((both.total(), both.omitted.len()), (14, 1));
        assert_eq!(both.omitted[0].count, 6);
    }

    #[test]
    fn a_finding_over_the_limit_is_never_built() {
        let mut r = Recorder::new(1);
        r.error(Rule::MissingRequired, |d| d);
        r.error(Rule::MissingRequired, |_| unreachable!());
        assert!(r.finish().has_errors());
    }

    #[test]
    fn an_omitted_error_is_an_error() {
        let mut r = Report::default();
        r.omit(Omitted {
            rule: Rule::InvalidValue,
            severity: Severity::Error,
            count: 1,
        });
        assert!(r.has_errors() && !r.is_empty());
    }

    #[test]
    fn byte_counts_read_the_way_a_budget_was_written() {
        assert_eq!(human_bytes(2 << 30), "2 GiB");
        assert_eq!(human_bytes(512 << 10), "512 KiB");
        assert_eq!(human_bytes(17), "17 B");
        assert_eq!(human_bytes((1 << 20) + 1), "1.0 MiB");
        assert_eq!(human_bytes(1536 << 20), "1536 MiB");
    }

    #[test]
    fn rule_codes_are_unique() {
        let mut codes: Vec<&str> = Rule::ALL.iter().map(|r| r.code()).collect();
        codes.sort_unstable();
        let n = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), n, "duplicate rule codes");

        // Contiguous from CIM0001, because the codes are a published catalogue and a hole
        // in it means a rule was removed and every citation after it now means something
        // else — the same reasoning the `concepts/` registers are held to.
        let expected: Vec<String> = (1..=n).map(|i| format!("CIM{i:04}")).collect();
        assert_eq!(
            codes, expected,
            "the rule codes are not contiguous from CIM0001"
        );
    }

    #[test]
    fn byte_offsets_convert_to_lines_and_columns() {
        let src = "one\ntwo\nthree";
        assert_eq!(line_and_column(src, 0), (1, 1));
        assert_eq!(line_and_column(src, 4), (2, 1));
        assert_eq!(line_and_column(src, 6), (2, 3));
        // Past the end clamps rather than panicking.
        assert_eq!(line_and_column(src, 9_999).0, 3);
    }

    #[test]
    fn report_summarizes_by_rule() {
        let mut r = Report::default();
        r.push(Diagnostic::error(Rule::MissingRequired, "a"));
        r.push(Diagnostic::error(Rule::MissingRequired, "b"));
        r.push(Diagnostic::warning(Rule::Deprecated, "c"));
        assert!(r.has_errors());
        assert_eq!(r.count(Severity::Error), 2);
        assert_eq!(
            r.summary(),
            vec![(Rule::MissingRequired, 2), (Rule::Deprecated, 1)]
        );
    }

    #[test]
    fn diagnostic_display_includes_location_and_code() {
        let d = Diagnostic::error(Rule::MissingRequired, "missing name")
            .with_class("ACLineSegment")
            .with_object("abc")
            .with_source("EQ.xml")
            .with_position(1234);
        let s = d.to_string();
        assert!(s.contains("error[CIM0007]"), "{s}");
        assert!(s.contains("EQ.xml@1234"), "{s}");
        assert!(s.contains("[ACLineSegment abc]"), "{s}");

        // A read given no source name still says where.
        let d = Diagnostic::warning(Rule::Structure, "x").with_position(7);
        assert_eq!(d.to_string(), "warning[CIM0015] @7: x");
    }

    #[test]
    fn document_errors_say_where() {
        let e = Error::xml("expected `</rdf:RDF>`").locate(Some("EQ.xml"), 120);
        assert_eq!(e.position(), Some(120));
        assert_eq!(
            e.to_string(),
            "malformed XML in EQ.xml at byte 120: expected `</rdf:RDF>`"
        );
        // A position already known is kept.
        let e = Error::xml("x").locate(None, 5).locate(Some("a"), 9);
        assert_eq!(e.position(), Some(5));
        let t = Error::Truncated {
            open: Some("cim:Terminal".into()),
            source: None,
            position: 40,
        };
        assert_eq!(t.position(), Some(40));
        assert!(
            t.to_string()
                .contains("inside <cim:Terminal>, unfinished from byte 40")
        );
    }
}
