//! Streaming reader for CIM/XML instance documents (IEC 61970-552).
//!
//! IEC 61970-552 restricts RDF/XML to a flat `rdf:RDF` root holding a header and objects
//! whose properties are element text or one `rdf:resource`. A pull parser over that
//! subset is faster and simpler than a general RDF toolchain and never holds the document
//! text; it holds the document's objects until the document is complete.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, BufRead, Read};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::dataset::{Dataset, ObjectId};
use crate::error::{Diagnostic, Error, Report, Result, Rule};
use crate::header::{
    DM_NS, Description, DifferenceModel, HeaderProperty, MD_NS, ModelHeader, ModelKind,
    QualifiedName, Statement, StatementValue,
};
use crate::mrid::Mrid;
use crate::object::{Compound, Object};
use crate::schema::{AttrId, AttrKind, ClassId, Primitive, ProfileId, ProfileMask, Schema};
use crate::value::Value;

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
/// Bound to `xml` by definition; Namespaces in XML 1.0 §3.
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
/// Bound to `xmlns` by definition, and never declarable.
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// Stand-in identifier for a diagnostic raised where no object is under construction.
static UNKNOWN_MRID: Mrid = Mrid::nil();

/// How strictly to treat schema deviations while reading.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Strictness {
    /// Unknown classes and attributes are recorded as diagnostics and skipped.
    ///
    /// The default, because published models routinely carry vendor extensions.
    #[default]
    Lenient,
    /// Unknown classes or attributes make the read fail.
    ///
    /// Broken XML fails under either setting.
    Strict,
}

/// Options controlling a read.
#[derive(Clone, Debug)]
pub struct ReadOptions {
    pub strictness: Strictness,
    /// Profile to attribute the data to when the header does not declare one.
    pub assume_profile: Option<ProfileId>,
    /// Record `Info` diagnostics for deprecated classes and attributes.
    pub report_deprecated: bool,
    /// Record a diagnostic for every identifier that is not a UUID.
    pub report_non_conforming_mrids: bool,
    /// Stop recording after this many diagnostics. Zero means no limit.
    ///
    /// Bounds the report's memory on a corrupt or hostile document. Past the cap reading
    /// continues and the report ends with a note saying it was truncated.
    pub max_diagnostics: usize,
    /// Stop reading after this many bytes of input. Zero means no limit.
    ///
    /// Counts the bytes the parser accepts (for a zip archive, the *decompressed* bytes),
    /// summed across one load call, so all files of a directory or archive share one
    /// budget. Past it the read fails with [`Error::InputTooLarge`], never a diagnostic.
    /// Defaults to [`ReadOptions::DEFAULT_MAX_INPUT_BYTES`], so a small archive that
    /// inflates enormously cannot demand unbounded memory.
    pub max_input_bytes: u64,
    /// Report every second description of an object in one document as `CIM0005`.
    ///
    /// For exchanges that carry one self-contained `FullModel`, where describing an mRID
    /// twice is an export defect. Off by default: IEC 61970-552 lets a document refer with
    /// `rdf:about` to an object it defines, and such descriptions are combined either way.
    pub single_description: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions {
            strictness: Strictness::Lenient,
            assume_profile: None,
            report_deprecated: false,
            report_non_conforming_mrids: false,
            max_diagnostics: ReadOptions::DEFAULT_MAX_DIAGNOSTICS,
            max_input_bytes: ReadOptions::DEFAULT_MAX_INPUT_BYTES,
            single_description: false,
        }
    }
}

impl ReadOptions {
    /// How many diagnostics one read records before it stops recording.
    pub const DEFAULT_MAX_DIAGNOSTICS: usize = 10_000;

    /// How many bytes one load call accepts by default: 8 GiB.
    ///
    /// Four times the largest published model set — QoCDC's pan-European TC4 merge, about
    /// 2 GiB decompressed. Raise it with [`ReadOptions::with_max_input_bytes`].
    pub const DEFAULT_MAX_INPUT_BYTES: u64 = 8 << 30;

    /// Tolerant defaults, suitable for real-world exchange files.
    pub fn lenient() -> ReadOptions {
        ReadOptions::default()
    }

    /// Fail on anything the schema does not describe, and report every deviation.
    pub fn strict() -> ReadOptions {
        ReadOptions {
            strictness: Strictness::Strict,
            report_deprecated: true,
            report_non_conforming_mrids: true,
            ..ReadOptions::default()
        }
    }

    pub fn with_profile(mut self, profile: ProfileId) -> Self {
        self.assume_profile = Some(profile);
        self
    }

    /// Cap the number of diagnostics one read records. Zero means no limit.
    pub fn with_max_diagnostics(mut self, max: usize) -> Self {
        self.max_diagnostics = max;
        self
    }

    /// Cap the bytes one load call accepts. Zero means no limit.
    pub fn with_max_input_bytes(mut self, max: u64) -> Self {
        self.max_input_bytes = max;
        self
    }

    /// Report every second description of an object in one document; see
    /// [`ReadOptions::single_description`].
    pub fn with_single_description(mut self, on: bool) -> Self {
        self.single_description = on;
        self
    }
}

/// The input budget of one load call, shared by every document it reads.
///
/// Counted where the parser consumes input, so it measures decompressed bytes, never an
/// archive's claimed sizes. Overshoots by at most one byte.
#[derive(Debug)]
pub(crate) struct Budget {
    limit: u64,
    used: Cell<u64>,
    tripped: Cell<bool>,
}

impl Budget {
    pub(crate) fn new(options: &ReadOptions) -> Budget {
        Budget {
            limit: options.max_input_bytes,
            used: Cell::new(0),
            tripped: Cell::new(false),
        }
    }

    /// `input`, charged against this budget.
    pub(crate) fn meter<R: BufRead>(&self, input: R) -> Metered<'_, R> {
        Metered {
            inner: input,
            used: self.used.get(),
            // Zero is "no limit"; u64::MAX makes that the same comparison as any other.
            limit: if self.limit == 0 {
                u64::MAX
            } else {
                self.limit
            },
            budget: self,
        }
    }

    /// Turn the parser's error into `InputTooLarge` when the budget stopped it.
    ///
    /// quick-xml surfaces the refusal as a stringified I/O error, so a flag, not the
    /// message, identifies it.
    pub(crate) fn check<T>(&self, result: Result<T>, source: Option<&str>) -> Result<T> {
        match result {
            Err(_) if self.tripped.get() => Err(Error::InputTooLarge {
                limit: self.limit,
                read: self.used.get(),
                source: source.map(str::to_owned),
            }),
            other => other,
        }
    }

    pub(crate) fn tripped(&self) -> bool {
        self.tripped.get()
    }
}

/// A [`BufRead`] that refuses to hand out more input once its [`Budget`] is spent.
///
/// The count lives here and is written back to the budget on drop: `fill_buf`/`consume`
/// run for nearly every event, so this is the hot path.
pub(crate) struct Metered<'a, R> {
    inner: R,
    used: u64,
    limit: u64,
    budget: &'a Budget,
}

impl<R> Drop for Metered<'_, R> {
    fn drop(&mut self) {
        self.budget.used.set(self.used);
    }
}

impl<R: BufRead> Read for Metered<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Metered<'_, R> {
    #[inline]
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.used > self.limit {
            self.budget.tripped.set(true);
            self.budget.used.set(self.used);
            return Err(io::Error::other("input budget exceeded"));
        }
        // Offer at most one byte past the budget: an in-memory reader hands out all it
        // has at once, and the parser may consume it in one step.
        let room = self.limit - self.used;
        let buf = self.inner.fill_buf()?;
        Ok(match usize::try_from(room) {
            Ok(room) if room < buf.len() => &buf[..=room],
            _ => buf,
        })
    }

    #[inline]
    fn consume(&mut self, amt: usize) {
        self.used = self.used.saturating_add(amt as u64);
        self.inner.consume(amt);
    }
}

/// How much of a document [`sniff`] reads before concluding it names no known vocabulary.
const SNIFF_PREFIX: u64 = 1 << 20;

/// Result of reading one document.
#[derive(Debug)]
pub struct ReadOutcome {
    pub header: Option<ModelHeader>,
    /// Present when the document was a `dm:DifferenceModel`.
    pub difference: Option<DifferenceModel>,
    pub report: Report,
    /// Number of object elements read from this document.
    pub objects_read: usize,
}

/// Read a CIM/XML document into `dataset`, merging with what is already loaded.
///
/// The document is applied whole once it has been read to its end, so on `Err` the
/// dataset is unchanged.
///
/// # Errors
///
/// [`Error::Truncated`] when the input ends before the document does, [`Error::Xml`] when
/// it is not well-formed (namespaces included), under either strictness;
/// [`Error::NotCimXml`] when it is not CIM/XML or, strict, names what the schema does not
/// define; [`Error::InputTooLarge`] past the budget.
pub fn read_into<R: BufRead>(
    dataset: &mut Dataset,
    input: R,
    source: Option<&str>,
    options: &ReadOptions,
) -> Result<ReadOutcome> {
    let budget = Budget::new(options);
    read_into_within(dataset, input, source, options, &budget)
}

/// [`read_into`], charged against a budget the caller shares across documents.
pub(crate) fn read_into_within<R: BufRead>(
    dataset: &mut Dataset,
    input: R,
    source: Option<&str>,
    options: &ReadOptions,
    budget: &Budget,
) -> Result<ReadOutcome> {
    let schema = dataset.schema();
    let mut parser = Parser::new(schema, source, options, false);
    let outcome = parser.run(budget.meter(input), Some(dataset));
    budget.check(outcome, source)
}

/// Read only the header of a document, without storing objects.
///
/// Useful for planning a multi-file load: headers declare profiles and dependencies.
pub fn read_header<R: BufRead>(
    schema: &'static Schema,
    input: R,
    source: Option<&str>,
) -> Result<Option<ModelHeader>> {
    let options = ReadOptions::default();
    let budget = Budget::new(&options);
    let mut parser = Parser::new(schema, source, &options, true);
    let outcome = parser.run(budget.meter(input), None);
    Ok(budget.check(outcome, source)?.header)
}

/// Identify which schema vintage a document is written against, reading only its root.
///
/// Returns `None` when no compiled-in vintage recognises the namespaces: a vintage this
/// build has no feature for, or not CIM/XML at all.
///
/// ```no_run
/// # fn main() -> cim_kit::Result<()> {
/// let file = std::io::BufReader::new(std::fs::File::open("EQ.xml")?);
/// let schema = cim_kit::reader::sniff(file)?.expect("a known CIM vintage");
/// let mut ds = cim_kit::Dataset::new(schema);
/// # Ok(()) }
/// ```
///
/// Only the first MiB is read: the vocabulary is declared on the root element, and
/// [`detect_vintage`](crate::load::detect_vintage) sniffs every file before loading, so an
/// unbounded sniff would be a second, uncounted pass over the input.
pub fn sniff<R: BufRead>(input: R) -> Result<Option<&'static Schema>> {
    let mut reader = Reader::from_reader(input.take(SNIFF_PREFIX));
    reader.config_mut().check_end_names = false;
    let mut buf = Vec::new();
    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            // Cut off mid-token by the prefix: not a malformed document, just one whose
            // vocabulary is not declared where every producer declares it.
            Err(_) if reader.get_ref().limit() == 0 => return Ok(None),
            Err(e) => {
                return Err(Error::xml(shown(&e.to_string())).locate(None, reader.error_position()));
            }
        };
        let e = match ev {
            Event::Eof => return Ok(None),
            Event::Start(e) | Event::Empty(e) => e,
            _ => {
                buf.clear();
                continue;
            }
        };
        // Producers occasionally wrap `rdf:RDF`, so keep looking rather than giving up on
        // the first element — but only until something declares a namespace we know.
        let mut iris: Vec<String> = Vec::new();
        for attr in e.attributes().with_checks(false) {
            let attr = attr?;
            let key = attr.key.as_ref();
            if key == "xmlns" || key.starts_with("xmlns:") {
                iris.push(attr.value.into_owned());
            }
        }
        if let Some(schema) = Schema::detect(iris.iter().map(String::as_str)) {
            return Ok(Some(schema));
        }
        buf.clear();
    }
}

/// Read a difference model document, bounded by `options` like any instance file, and what
/// the reader had to say about it.
///
/// # Errors
///
/// Those of [`read_into`]; a document that is no `dm:DifferenceModel` is
/// [`Error::NotCimXml`].
pub fn read_difference<R: BufRead>(
    schema: &'static Schema,
    input: R,
    source: Option<&str>,
    options: &ReadOptions,
) -> Result<(DifferenceModel, Report)> {
    let budget = Budget::new(options);
    let mut parser = Parser::new(schema, source, options, false);
    let outcome = budget.check(parser.run(budget.meter(input), None), source)?;
    match outcome.difference {
        Some(d) => Ok((d, outcome.report)),
        None => Err(Error::NotCimXml {
            message: "it holds no dm:DifferenceModel".to_owned(),
            source: source.map(str::to_owned),
            position: None,
        }),
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// What an element name refers to, once resolved against the schema.
#[derive(Clone, Copy)]
enum Resolved {
    Class(ClassId),
    Attr(AttrId),
    /// A name the schema does not define — typically a vendor extension.
    Unknown,
}

/// Where the parser currently is in the document.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ctx {
    /// Outside `rdf:RDF`.
    Outside,
    /// Directly inside `rdf:RDF`.
    Body,
    /// Inside `md:FullModel` or `dm:DifferenceModel`.
    Header,
    /// Inside an object element.
    Object,
    /// Inside a compound value — an `rdf:parseType="Resource"` element.
    Compound,
    /// Inside `dm:forwardDifferences` / `dm:reverseDifferences`.
    DiffSet,
    /// Inside an element of a difference set: one object's description.
    DiffSubject,
    /// Inside a compound value within one.
    DiffCompound,
    /// Inside an element whose text content is being accumulated.
    ///
    /// Distinct from [`Ctx::Skip`] so a value is the text of its own element only:
    /// `<name><x>ignored</x></name>` (nested markup, not allowed by 552) reads as empty.
    Text,
    /// Inside an element that is being skipped wholesale.
    Skip,
}

/// What a resolved property element asks the parser to do.
enum Prop {
    /// Store this value immediately: it came from `rdf:resource` or an empty element.
    Value(AttrId, Value),
    /// Descend into a compound value of the named type.
    Enter(AttrId, ClassId),
    /// Accumulate the element's text for this attribute.
    Text(AttrId),
    /// Nothing to store.
    Skip,
}

/// Everything being assembled while the document is walked.
#[derive(Default)]
struct State {
    saw_root: bool,
    header: Option<ModelHeader>,
    difference: Option<DifferenceModel>,
    /// Object elements read so far, in document order. Held until the document is
    /// complete, so a read that fails never reaches the dataset.
    staged: Vec<Staged>,
    /// The single-valued attributes of every staged element, with where each was given;
    /// one buffer for all, so staging an object allocates nothing more.
    staged_seen: Vec<(AttrId, u64)>,
    /// Object under construction, where its element starts, and whether `rdf:ID` named it.
    object: Option<Object>,
    object_start: u64,
    object_defined: bool,
    /// The object's single-valued attributes stored so far, with where each was given.
    seen: Vec<(AttrId, u64)>,
    /// Compounds under construction, innermost last. Compounds nest: a `StreetAddress`
    /// holds a `StreetDetail`.
    compounds: Vec<Frame>,
    /// Property whose text is being accumulated.
    pending: Option<PendingText>,
    /// Profiles to attribute values to, taken from the header once it closes.
    profile_mask: ProfileMask,
    /// The description being read inside a difference set.
    description: Option<Description>,
    /// Its compounds under construction, innermost last.
    diff_compounds: Vec<Statement>,
    /// Which statement set of a difference model is being read.
    diff_set: DiffSet,
}

/// One object element of the document, held until the document is complete.
struct Staged {
    object: Object,
    /// Where the element starts.
    start: u64,
    /// Whether `rdf:ID` named it, which defines rather than refers.
    defined: bool,
    /// Its entries in `State::staged_seen`.
    seen: std::ops::Range<u32>,
}

/// What this document has said about one object so far, so that a second description
/// is checked against the first.
struct Described {
    start: u64,
    defined: bool,
    /// Its place in the list of objects this file contributed.
    entry: usize,
    /// Where each single-valued attribute's kept value was given: the first description's
    /// entries in `State::staged_seen`, then those later descriptions added.
    seen: std::ops::Range<u32>,
    more: Vec<(AttrId, u64)>,
}

impl Described {
    fn new(s: &Staged) -> Described {
        Described {
            start: s.start,
            defined: s.defined,
            entry: 0,
            seen: s.seen.clone(),
            more: Vec::new(),
        }
    }
}

/// The objects one document has committed, by handle: those it created are dense from
/// the first new handle, those it merged into are few.
struct DocumentObjects {
    base: usize,
    created: Vec<Described>,
    merged: HashMap<u32, Described>,
}

impl DocumentObjects {
    fn get_mut(&mut self, id: ObjectId) -> Option<&mut Described> {
        match id.index().checked_sub(self.base) {
            Some(i) => self.created.get_mut(i),
            None => self.merged.get_mut(&(id.index() as u32)),
        }
    }
}

/// A compound under construction: the attribute it is the value of, where it starts,
/// and its single-valued attributes stored so far.
struct Frame {
    attr: AttrId,
    compound: Compound,
    start: u64,
    seen: Vec<(AttrId, u64)>,
}

impl Frame {
    fn new(attr: AttrId, class: ClassId, start: u64) -> Frame {
        Frame {
            attr,
            compound: Compound::new(class),
            start,
            seen: Vec::new(),
        }
    }
}

/// The elements open at the current point, innermost last: their names in one buffer
/// and where each starts, so a truncated document can say what it was inside.
#[derive(Default)]
struct OpenElements {
    names: String,
    open: Vec<(usize, u64)>,
}

impl OpenElements {
    fn push(&mut self, qname: &str, start: u64) {
        self.open.push((self.names.len(), start));
        self.names.push_str(qname);
    }

    fn pop(&mut self) {
        if let Some((at, _)) = self.open.pop() {
            self.names.truncate(at);
        }
    }

    /// The innermost open element's name, made safe to print, and where it starts.
    fn innermost(&self) -> Option<(String, u64)> {
        let &(at, start) = self.open.last()?;
        Some((shown(&self.names[at..]).into_owned(), start))
    }
}

struct Parser<'a> {
    schema: &'static Schema,
    options: &'a ReadOptions,
    source: Option<String>,
    report: Report,
    header_only: bool,
    /// Whether the report has already been closed off at `max_diagnostics`.
    truncated: bool,
    /// The namespace bindings in scope, innermost last: the depth of the element that
    /// declared each, its prefix and its IRI. A document binds a handful, so a scan from
    /// the end is cheaper than hashing, and leaving an element truncates its bindings.
    ns: Vec<(usize, Box<str>, String)>,
    /// Where the current element's `rdf:ID`, `rdf:about` and `rdf:resource` values sit in
    /// its start tag, found while checking its prefixes, so reading them does not parse
    /// the attributes again. An empty span means absent.
    rdf_spans: Cell<[(u32, u32); 3]>,
    /// Raw element QName -> resolution. Instance documents repeat a small set of element
    /// names many thousands of times, so this cache removes nearly all lookup cost.
    cache: HashMap<Vec<u8>, Resolved>,
    /// Undefined entity references met in attribute values since the last element,
    /// reported once the element is handled. `attr` borrows the parser immutably so that
    /// it can lend from the element, hence the cell.
    undefined_entities: RefCell<Vec<String>>,
    /// The first character XML 1.0 cannot represent removed from an attribute value since
    /// the last element, reported with it.
    illegal_in_attribute: Cell<Option<char>>,
}

impl<'a> Parser<'a> {
    fn new(
        schema: &'static Schema,
        source: Option<&str>,
        options: &'a ReadOptions,
        header_only: bool,
    ) -> Parser<'a> {
        Parser {
            schema,
            options,
            source: source.map(str::to_owned),
            report: Report::default(),
            header_only,
            truncated: false,
            ns: Vec::new(),
            rdf_spans: Cell::new([(0, 0); 3]),
            cache: HashMap::new(),
            undefined_entities: RefCell::new(Vec::new()),
            illegal_in_attribute: Cell::new(None),
        }
    }

    /// Report what `attr_value` repaired in the element just handled. Hot and almost
    /// always a no-op, so the check is inline and the work is not.
    #[inline]
    fn flush_attribute_findings(&mut self, pos: u64) {
        if !self.undefined_entities.get_mut().is_empty()
            || self.illegal_in_attribute.get().is_some()
        {
            self.report_attribute_findings(pos);
        }
    }

    #[cold]
    #[inline(never)]
    fn report_attribute_findings(&mut self, pos: u64) {
        let names = std::mem::take(self.undefined_entities.get_mut());
        for name in names {
            self.diag(undefined_entity(&name), pos);
        }
        if let Some(c) = self.illegal_in_attribute.take() {
            self.diag(
                Diagnostic::warning(
                    Rule::IllegalXmlCharacter,
                    format!(
                        "an attribute value holds {}, which XML 1.0 cannot represent in any \
                         form; removed",
                        crate::xml::describe_char(c)
                    ),
                ),
                pos,
            );
        }
    }

    /// An attribute's value, normalized per XML 1.0, treated as element text is: undefined
    /// entities are kept literally and characters XML cannot represent are removed, both
    /// reported rather than failing the document. Unremoved, such a character in an
    /// identifier would be stripped on write and could collide with another object's.
    fn attr_value<'e>(
        &self,
        attr: &quick_xml::events::attributes::Attribute<'e>,
    ) -> Result<Cow<'e, str>> {
        let value = self.normalized_attr_value(attr)?;
        match crate::xml::find_illegal(&value) {
            None => Ok(value),
            Some((_, c)) => {
                if self.illegal_in_attribute.get().is_none() {
                    self.illegal_in_attribute.set(Some(c));
                }
                Ok(Cow::Owned(crate::xml::strip_illegal(&value).into_owned()))
            }
        }
    }

    fn normalized_attr_value<'e>(
        &self,
        attr: &quick_xml::events::attributes::Attribute<'e>,
    ) -> Result<Cow<'e, str>> {
        use quick_xml::escape::EscapeError;
        match attr.normalized_value(quick_xml::XmlVersion::Explicit1_0) {
            Ok(v) => Ok(v),
            Err(quick_xml::Error::Escape(EscapeError::UnrecognizedEntity(..))) => {
                let (escaped, names) = escape_undefined_entities(&attr.value);
                self.undefined_entities.borrow_mut().extend(names);
                let rewritten = quick_xml::events::attributes::Attribute {
                    key: attr.key,
                    value: Cow::Owned(escaped),
                };
                let value = rewritten
                    .normalized_value(quick_xml::XmlVersion::Explicit1_0)
                    .map_err(|e| Error::xml(e.to_string()))?;
                Ok(Cow::Owned(value.into_owned()))
            }
            Err(e) => Err(Error::xml(e.to_string())),
        }
    }

    fn diag(&mut self, d: Diagnostic, pos: u64) {
        let max = self.options.max_diagnostics;
        if max != 0 && self.report.len() >= max {
            if !self.truncated {
                self.truncated = true;
                self.report.push(Diagnostic::warning(
                    Rule::Structure,
                    format!(
                        "stopped recording after {max} diagnostics; reading continued \
                         (raise ReadOptions::max_diagnostics to see the rest)"
                    ),
                ));
            }
            return;
        }
        let mut d = d.with_position(pos);
        if let Some(s) = &self.source {
            d = d.with_source(s.clone());
        }
        self.report.push(d);
    }

    /// Expand an element QName to `(namespace IRI, local name)`, borrowing both.
    fn expand<'q>(&self, qname: &'q str) -> Option<(&str, &'q str)> {
        let (prefix, local) = match qname.split_once(':') {
            Some((prefix, local)) => (prefix, local),
            None => ("", qname),
        };
        Some((self.namespace(prefix)?, local))
    }

    /// Resolve an element name against the schema; an undeclared prefix is malformed.
    ///
    /// Every binding change empties the cache, so a name found there is still bound.
    fn resolve(&mut self, qname: &str) -> Result<Resolved> {
        if let Some(r) = self.cache.get(qname.as_bytes()) {
            return Ok(*r);
        }
        let resolved = match self.expand(qname) {
            // A dot separates class from property: `cim:ACLineSegment.r`.
            Some((ns, local)) if local.contains('.') => match self.schema.find_attr(ns, local) {
                Some(a) => Resolved::Attr(a),
                None => Resolved::Unknown,
            },
            Some((ns, local)) => match self.schema.find_class(ns, local) {
                Some(c) => Resolved::Class(c),
                None => Resolved::Unknown,
            },
            // Unprefixed with no default namespace is merely unknown; a prefix is unbound.
            None => {
                self.check_prefix(qname, qname)?;
                Resolved::Unknown
            }
        };
        self.cache.insert(qname.as_bytes().to_vec(), resolved);
        Ok(resolved)
    }

    fn run<R: BufRead>(&mut self, input: R, dataset: Option<&mut Dataset>) -> Result<ReadOutcome> {
        let mut reader = Reader::from_reader(input);
        reader.config_mut().trim_text(false);
        reader.config_mut().expand_empty_elements = false;
        reader.config_mut().check_end_names = true;

        let source = self.source.clone();
        let mut buf = Vec::new();
        let mut ctx = Ctx::Outside;
        // One entry per open element, so its length is the depth.
        let mut stack: Vec<Ctx> = Vec::with_capacity(8);
        let mut open = OpenElements::default();
        let mut root_closed = false;

        let mut st = State {
            profile_mask: self.options.assume_profile.map_or(0, |p| p.mask()),
            ..Default::default()
        };

        loop {
            // Taken before the event: with text untrimmed, exactly the event's first byte.
            let pos = reader.buffer_position();
            let ev = match reader.read_event_into(&mut buf) {
                Ok(ev) => ev,
                Err(e) => {
                    // Whether the input is spent: quick-xml reports a bare `&` and input
                    // cut inside a reference alike.
                    let at_end = reader.get_mut().fill_buf().is_ok_and(<[u8]>::is_empty);
                    return Err(parse_error(
                        e,
                        reader.error_position(),
                        at_end,
                        &open,
                        &source,
                    ));
                }
            };
            if stack.is_empty()
                && let Some(problem) = outside_document(&ev, root_closed)
            {
                return Err(Error::xml(problem).locate(source.as_deref(), pos));
            }

            match ev {
                Event::Eof => break,

                Event::Start(e) => {
                    let next = self
                        .on_open(&e, false, ctx, &mut st, pos, stack.len())
                        .map_err(|err| err.locate(source.as_deref(), pos))?;
                    self.flush_attribute_findings(pos);
                    open.push(e.name().as_ref(), pos);
                    stack.push(ctx);
                    ctx = next;
                }

                Event::Empty(e) => {
                    // Self-closing element: open and close in one step, so the context
                    // stack is untouched.
                    let saved = ctx;
                    let entered = self
                        .on_open(&e, true, ctx, &mut st, pos, stack.len())
                        .map_err(|err| err.locate(source.as_deref(), pos))?;
                    self.flush_attribute_findings(pos);
                    self.close_scope(stack.len());
                    match entered {
                        // `<cim:Class rdf:ID="…"/>`: complete now, or the next object
                        // would overwrite it.
                        Ctx::Object => self.stage(&mut st),
                        // An empty compound: `<cim:X.y rdf:parseType="Resource"/>`.
                        Ctx::Compound => self.close_compound(&mut st),
                        Ctx::DiffSubject => st.close_description(),
                        Ctx::DiffCompound => st.close_diff_compound(),
                        // `<md:FullModel rdf:about="…"/>` still declares profiles.
                        Ctx::Header => self.adopt_header(&mut st),
                        _ => {}
                    }
                    ctx = saved;
                    root_closed |= stack.is_empty();
                }

                // Text is taken only in `Ctx::Text`; markup nested in a property is skipped.
                Event::Text(t) if ctx == Ctx::Text => {
                    if let Some(p) = st.pending.as_mut() {
                        // XML 1.0: CR and CRLF normalize to LF. A literal CR is written
                        // `&#13;` and arrives as a reference event below.
                        let text = t.xml10_content();
                        p.text.push_str(&text);
                    }
                }

                // `&amp;`, `&#13;`, ...: a reference is its own event between text runs;
                // dropping it would silently delete the character.
                Event::GeneralRef(r) if ctx == Ctx::Text => {
                    let mut undefined = None;
                    if let Some(p) = st.pending.as_mut() {
                        match r.resolve_char_ref() {
                            // A numeric character reference: `&#13;` or `&#x0D;`.
                            Ok(Some(c)) => p.text.push(c),
                            // Only the five XML predefines exist (552 documents have no
                            // DTD); anything else is kept literally.
                            Ok(None) | Err(_) => {
                                let name = r.as_ref();
                                match quick_xml::escape::resolve_predefined_entity(name) {
                                    Some(text) => p.text.push_str(text),
                                    None => {
                                        p.text.push('&');
                                        p.text.push_str(name);
                                        p.text.push(';');
                                        undefined = Some(name.to_owned());
                                    }
                                }
                            }
                        }
                    }
                    if let Some(name) = undefined {
                        self.diag(undefined_entity(&name), pos);
                    }
                }

                Event::CData(t) if ctx == Ctx::Text => {
                    if let Some(p) = st.pending.as_mut() {
                        p.text.push_str(&t);
                    }
                }

                Event::End(_) => {
                    match ctx {
                        // The header precedes the objects it declares profiles for.
                        Ctx::Header => self.adopt_header(&mut st),
                        // A value ends with its own element, never with a nested one.
                        Ctx::Text => {
                            if let Some(p) = st.pending.take() {
                                self.finish_text(p, &mut st);
                            }
                        }
                        Ctx::Object => self.stage(&mut st),
                        Ctx::Compound => self.close_compound(&mut st),
                        Ctx::DiffSubject => st.close_description(),
                        Ctx::DiffCompound => st.close_diff_compound(),
                        _ => {}
                    }
                    ctx = stack.pop().unwrap_or(Ctx::Outside);
                    self.close_scope(stack.len());
                    open.pop();
                    root_closed |= stack.is_empty();
                }

                _ => {}
            }
            buf.clear();

            // Reading only the header: stop as soon as it is complete.
            if self.header_only && st.header.is_some() && ctx == Ctx::Body {
                break;
            }
        }

        // The input ended; anything still open means it ended early.
        if !self.header_only
            && let Some((name, start)) = open.innermost()
        {
            return Err(Error::Truncated {
                open: Some(name),
                source,
                position: start,
            });
        }
        if !st.saw_root {
            return Err(Error::NotCimXml {
                message: "no rdf:RDF root element found".to_owned(),
                source,
                position: None,
            });
        }

        let mut header = st.header;
        let mut difference = st.difference;
        if let Some(d) = difference.as_mut()
            && let Some(h) = header.clone()
        {
            d.header = h;
        }
        if let Some(h) = header.as_mut()
            && h.source.is_none()
        {
            h.source = self.source.clone();
        }

        // The document is complete: only now does it touch the dataset, so a read that
        // fails leaves it as it was.
        let objects_read = st.staged.len();
        if let Some(ds) = dataset {
            // One slot per document, headerless or not, so slots match `Dataset::headers`.
            let slot = ds.push_header(self.slot_header(header.as_ref()));
            let mut doc = DocumentObjects {
                base: ds.slot_count(),
                created: Vec::with_capacity(st.staged.len()),
                merged: HashMap::new(),
            };
            for s in st.staged {
                self.commit(s, &mut st.staged_seen, &mut doc, slot, ds);
            }
            // Not applied here (`Dataset::apply_difference` does that); kept so a model
            // set with change files can be written back whole.
            if let Some(d) = difference.as_ref() {
                ds.push_difference(d.clone());
            }
        }

        Ok(ReadOutcome {
            header,
            difference,
            report: std::mem::take(&mut self.report),
            objects_read,
        })
    }

    /// Report, once at the root, that this document belongs to a different schema vintage
    /// (instead of one "unknown class" warning per element).
    fn check_vintage(&mut self, pos: u64) {
        let declared: Vec<&str> = self.ns.iter().map(|(.., iri)| iri.as_str()).collect();
        // Comparative: the shared header vocabulary gives every vintage some score.
        let Some(actual) = Schema::detect(declared.iter().copied()) else {
            return;
        };
        if std::ptr::eq(actual, self.schema) {
            return;
        }
        self.diag(
            Diagnostic::error(
                Rule::WrongVintage,
                format!(
                    "this document is {} and is being read as {}; nothing in it will \
                     resolve. Use `{}::SCHEMA`, or `reader::sniff` to detect it",
                    actual.vintage, self.schema.vintage, actual.vintage
                ),
            ),
            pos,
        );
    }

    /// The header a document's slot records: its own, or for a document with no
    /// `md:FullModel` one named after the source. Either declares the assumed profile
    /// when it declares none, since export asks the header which profiles a file serves.
    fn slot_header(&self, header: Option<&ModelHeader>) -> ModelHeader {
        let mut h = header.cloned().unwrap_or_else(|| {
            let mut h = ModelHeader::new(ModelKind::Full);
            h.source = self.source.clone();
            h
        });
        if h.profiles.is_empty()
            && let Some(p) = self.options.assume_profile
        {
            h.profiles
                .push(self.schema.profile(p).version_iri.to_owned());
        }
        h
    }

    /// Attribute the values that follow to the profiles the just-parsed header declares.
    fn adopt_header(&mut self, st: &mut State) {
        let Some(h) = st.header.as_ref() else { return };
        let declared = h
            .profiles
            .iter()
            .filter_map(|iri| self.schema.profile_by_iri(iri))
            .fold(0, |acc, p| acc | p.mask());
        if declared != 0 {
            st.profile_mask = declared;
        }
    }

    /// The object under construction is complete: hold it until the document is.
    fn stage(&mut self, st: &mut State) {
        let Some(mut object) = st.object.take() else {
            return;
        };
        object.mark_profile(st.profile_mask);
        let from = st.staged_seen.len() as u32;
        st.staged_seen.extend_from_slice(&st.seen);
        st.staged.push(Staged {
            object,
            start: st.object_start,
            defined: st.object_defined,
            seen: from..st.staged_seen.len() as u32,
        });
    }

    /// Finish the innermost compound and attach it to whatever encloses it.
    fn close_compound(&mut self, st: &mut State) {
        let Some(frame) = st.compounds.pop() else {
            return;
        };
        let value = Value::Compound(Box::new(frame.compound));
        self.store(st, frame.attr, value, frame.start);
    }

    /// Store a value on the innermost thing under construction — a compound, else the
    /// object — reporting a single-valued attribute given more than once.
    ///
    /// The later value is kept, as merging keeps the later file's; the finding makes the
    /// order dependence visible.
    fn store(&mut self, st: &mut State, attr: AttrId, value: Value, pos: u64) {
        let many = self.schema.attr(attr).mult.is_many();
        if !many {
            let seen = match st.compounds.last_mut() {
                Some(frame) => &mut frame.seen,
                None => &mut st.seen,
            };
            match seen.iter().find(|(a, _)| *a == attr) {
                Some(&(_, first)) => self.report_repeat(st, attr, &value, first, pos),
                None => seen.push((attr, pos)),
            }
        }
        let mask = st.profile_mask;
        match st.compounds.last_mut() {
            Some(frame) if many => frame.compound.push(attr, value),
            Some(frame) => frame.compound.set(attr, value),
            None => {
                if let Some(obj) = st.object.as_mut() {
                    if many {
                        obj.push_in(mask, attr, value);
                    } else {
                        obj.set_in(mask, attr, value);
                    }
                }
            }
        }
    }

    #[cold]
    fn report_repeat(&mut self, st: &State, attr: AttrId, value: &Value, first: u64, pos: u64) {
        let earlier = match st.compounds.last() {
            Some(frame) => frame.compound.get(attr),
            None => st.object.as_ref().and_then(|o| o.get(attr)),
        };
        let Some(earlier) = earlier else { return };
        let schema = self.schema;
        let mut d = repeat_finding(schema, attr, earlier, value, first);
        if let Some(o) = st.object.as_ref() {
            d = d
                .with_class(schema.class(o.class()).name)
                .with_object(o.mrid().clone());
        }
        self.diag(d, pos);
    }

    /// Store a finished object: new, merged into another document's, or joined to an
    /// earlier description in this one.
    ///
    /// The same object across files is how profiles compose; the same identifier on
    /// *unrelated* classes is a defect.
    fn commit(
        &mut self,
        s: Staged,
        seen: &mut [(AttrId, u64)],
        doc: &mut DocumentObjects,
        slot: usize,
        ds: &mut Dataset,
    ) {
        let Some(id) = ds.find(s.object.mrid()) else {
            let mut described = Described::new(&s);
            let mut object = s.object;
            object.shrink_for_load();
            let id = ds.insert_new(object);
            described.entry = ds.record_source(slot, id, s.defined);
            doc.created.push(described);
            return;
        };
        if let Some(held) = doc.get_mut(id) {
            if s.defined && !held.defined {
                ds.introduce(slot, held.entry);
            }
            self.redescribe(ds, id, held, s, seen);
            return;
        }
        let mut described = Described::new(&s);
        let introduced = s.defined;
        let mut object = s.object;
        object.shrink_for_load();
        if let Some(existing) = ds.get(id) {
            let (incoming, held) = (object.class(), existing.class());
            if !self.schema.is_a(incoming, held) && !self.schema.is_a(held, incoming) {
                let d = Diagnostic::error(
                    Rule::DuplicateMrid,
                    format!(
                        "identifier {} is used by both {} and {}, which are unrelated classes",
                        object.mrid().canonical(),
                        self.schema.class(held).name,
                        self.schema.class(incoming).name
                    ),
                )
                .with_class(self.schema.class(incoming).name)
                .with_object(object.mrid().clone());
                self.diag(d, s.start);
            }
        }
        for c in ds.absorb(id, object) {
            ds.record_conflict(c);
        }
        described.entry = ds.record_source(slot, id, introduced);
        doc.merged.insert(id.index() as u32, described);
    }

    /// Join a second description of an object to the first, reporting what a single
    /// description would not have said: a value given twice, an identifier defined twice,
    /// two unrelated classes, or (opted in) the repeat itself.
    #[cold]
    fn redescribe(
        &mut self,
        ds: &mut Dataset,
        id: ObjectId,
        held: &mut Described,
        s: Staged,
        seen: &mut [(AttrId, u64)],
    ) {
        let schema = self.schema;
        let Some(current) = ds.get(id) else { return };
        let (held_class, class) = (current.class(), s.object.class());
        let name = schema.class(class).name;
        let mrid = s.object.mrid();
        let first = held.start;
        let twice = if s.defined && held.defined {
            Some(format!(
                "{} is defined again with rdf:ID; first defined at byte {first}",
                mrid.canonical()
            ))
        } else if !schema.is_a(class, held_class) && !schema.is_a(held_class, class) {
            Some(format!(
                "{} is described as {} at byte {first} and again as {name}, which are \
                 unrelated classes",
                mrid.canonical(),
                schema.class(held_class).name
            ))
        } else if self.options.single_description {
            Some(format!(
                "{} is described again; first described at byte {first}",
                mrid.canonical()
            ))
        } else {
            None
        };
        if let Some(message) = twice {
            let d = Diagnostic::error(Rule::DuplicateMrid, message)
                .with_class(name)
                .with_object(mrid.clone())
                .with_related_position(first);
            self.diag(d, s.start);
        }
        // What the document gave first is what the object holds now: a later value
        // replaces an earlier one, from this document or another.
        let mut reported = Vec::new();
        for k in s.seen.clone() {
            let (attr, pos) = seen[k as usize];
            let (first_seen, more) = (
                &mut seen[held.seen.start as usize..held.seen.end as usize],
                &mut held.more,
            );
            let Some(entry) = first_seen
                .iter_mut()
                .chain(more.iter_mut())
                .find(|(a, _)| *a == attr)
            else {
                held.more.push((attr, pos));
                continue;
            };
            if let (Some(earlier), Some(later)) = (current.get(attr), s.object.get(attr)) {
                let d = repeat_finding(schema, attr, earlier, later, entry.1)
                    .with_class(name)
                    .with_object(mrid.clone());
                self.diag(d, pos);
                reported.push(attr);
            }
            entry.1 = pos;
        }
        held.defined |= s.defined;
        // Those reported above carry positions; the rest are with another document.
        for c in ds.absorb(id, s.object) {
            if !reported.contains(&c.attr) {
                ds.record_conflict(c);
            }
        }
    }

    /// Handle an opening (or self-closing) element. Returns the context to enter.
    fn on_open(
        &mut self,
        e: &BytesStart<'_>,
        self_closing: bool,
        ctx: Ctx,
        st: &mut State,
        pos: u64,
        depth: usize,
    ) -> Result<Ctx> {
        let qname = e.name();
        let qname = qname.as_ref();

        // Namespaces normally sit on the root, but XML allows them anywhere; a cheap byte
        // scan for `xmlns` keeps the general case off the hot path.
        if !st.saw_root || declares_namespace(e) {
            self.collect_namespaces(e, depth)?;
        }
        // Body, object and compound elements are resolved, which checks their prefix.
        let resolves = st.saw_root
            && !self.header_only
            && match ctx {
                Ctx::Body => true,
                Ctx::Object => st.object.is_some(),
                Ctx::Compound => !st.compounds.is_empty(),
                _ => false,
            };
        if !resolves {
            self.check_prefix(qname, qname)?;
        }
        self.check_attribute_prefixes(e, qname)?;
        if !st.saw_root {
            if let Some((ns, local)) = self.expand(qname)
                && ns == RDF_NS
                && local == "RDF"
            {
                st.saw_root = true;
                self.check_vintage(pos);
                return Ok(Ctx::Body);
            }
            // Some producers put the namespaces on a wrapper; keep looking.
            return Ok(ctx);
        }

        match ctx {
            Ctx::Body => self.open_in_body(e, qname, st, pos),
            Ctx::Object => {
                let Some(obj) = st.object.as_ref() else {
                    return Ok(Ctx::Skip);
                };
                // Borrowed, not cloned: runs once per property element.
                let (class, mrid) = (obj.class(), obj.mrid());
                match self.property(e, self_closing, class, mrid, pos)? {
                    Prop::Value(attr, value) => {
                        self.store(st, attr, value, pos);
                        Ok(Ctx::Skip)
                    }
                    Prop::Enter(attr, class) => {
                        st.compounds.push(Frame::new(attr, class, pos));
                        Ok(Ctx::Compound)
                    }
                    Prop::Text(attr) => {
                        st.pending = Some(PendingText {
                            target: TextTarget::Attr(attr),
                            text: String::new(),
                            start: pos,
                        });
                        Ok(Ctx::Text)
                    }
                    Prop::Skip => Ok(Ctx::Skip),
                }
            }
            Ctx::Compound => {
                let Some(top) = st.compounds.last() else {
                    return Ok(Ctx::Skip);
                };
                let class = top.compound.class();
                let mrid = st.object.as_ref().map_or(&UNKNOWN_MRID, |o| o.mrid());
                match self.property(e, self_closing, class, mrid, pos)? {
                    Prop::Value(attr, value) => {
                        self.store(st, attr, value, pos);
                        Ok(Ctx::Skip)
                    }
                    Prop::Enter(attr, class) => {
                        st.compounds.push(Frame::new(attr, class, pos));
                        Ok(Ctx::Compound)
                    }
                    Prop::Text(attr) => {
                        st.pending = Some(PendingText {
                            target: TextTarget::Compound(attr),
                            text: String::new(),
                            start: pos,
                        });
                        Ok(Ctx::Text)
                    }
                    Prop::Skip => Ok(Ctx::Skip),
                }
            }
            Ctx::Header => self.open_in_header(e, qname, self_closing, st, pos),
            Ctx::DiffSet => {
                // Any element of an instance file: a class element, or `rdf:Description`
                // where the type is not part of the change.
                let id = self.attr(e, RDF_NS, "ID")?;
                let introduces = id.is_some();
                let Some(raw) = id.or(self.attr(e, RDF_NS, "about")?) else {
                    let name = shown(qname);
                    self.diag(
                        Diagnostic::error(
                            Rule::Structure,
                            format!(
                                "<{name}> in a difference has neither rdf:ID nor rdf:about; \
                                 skipped"
                            ),
                        ),
                        pos,
                    );
                    return Ok(Ctx::Skip);
                };
                let class = self.expand(qname).and_then(|(ns, local)| {
                    (!(ns == RDF_NS && local == "Description")).then(|| QualifiedName {
                        ns: ns.to_owned(),
                        local: local.to_owned(),
                    })
                });
                st.description = Some(Description {
                    subject: Mrid::parse(raw.trim()),
                    class,
                    introduces,
                    statements: Vec::new(),
                });
                Ok(Ctx::DiffSubject)
            }
            Ctx::DiffSubject | Ctx::DiffCompound => {
                let Some((ns, name)) = self
                    .expand(qname)
                    .map(|(n, l)| (n.to_owned(), l.to_owned()))
                else {
                    let name = shown(qname);
                    self.diag(
                        Diagnostic::warning(
                            Rule::UnknownAttribute,
                            format!("property <{name}> is in no namespace, skipped"),
                        ),
                        pos,
                    );
                    return Ok(Ctx::Skip);
                };
                if let Some(res) = self.attr(e, RDF_NS, "resource")? {
                    let res = res.trim();
                    // The type as a property says what a class element says.
                    if ctx == Ctx::DiffSubject && ns == RDF_NS && name == "type" {
                        if let (Some(d), Some((ns, local))) =
                            (st.description.as_mut(), res.rsplit_once('#'))
                        {
                            d.class.get_or_insert_with(|| QualifiedName {
                                ns: format!("{ns}#"),
                                local: local.to_owned(),
                            });
                        }
                        return Ok(Ctx::Skip);
                    }
                    let value = StatementValue::Resource(res.to_owned());
                    st.state_that(Statement { ns, name, value });
                    return Ok(Ctx::Skip);
                }
                // As for objects, the schema knows a compound where the producer does not
                // mark it.
                let compound = self
                    .attr(e, RDF_NS, "parseType")?
                    .is_some_and(|t| t == "Resource")
                    || matches!(self.schema.find_attr(&ns, &name),
                        Some(a) if matches!(self.schema.attr(a).kind, AttrKind::Compound(_)));
                if compound {
                    st.diff_compounds.push(Statement {
                        ns,
                        name,
                        value: StatementValue::Compound(Vec::new()),
                    });
                    return Ok(Ctx::DiffCompound);
                }
                if self_closing {
                    let value = StatementValue::Literal(String::new());
                    st.state_that(Statement { ns, name, value });
                    return Ok(Ctx::Skip);
                }
                st.pending = Some(PendingText {
                    target: TextTarget::Statement { ns, name },
                    text: String::new(),
                    start: pos,
                });
                Ok(Ctx::Text)
            }
            // Markup inside a value: 552 allows no mixed content. Skip it with its content.
            Ctx::Text => {
                let name = shown(qname);
                self.diag(
                    Diagnostic::warning(
                        Rule::Structure,
                        format!("unexpected element <{name}> inside a value; skipped"),
                    ),
                    pos,
                );
                Ok(Ctx::Skip)
            }
            Ctx::Skip | Ctx::Outside => Ok(Ctx::Skip),
        }
    }

    /// An element directly inside `rdf:RDF`: a header or an object.
    fn open_in_body(
        &mut self,
        e: &BytesStart<'_>,
        qname: &str,
        st: &mut State,
        pos: u64,
    ) -> Result<Ctx> {
        if let Some((ns, local)) = self.expand(qname)
            && ((ns == MD_NS && local == "FullModel")
                || (ns == DM_NS && local == "DifferenceModel"))
        {
            let kind = if ns == DM_NS {
                ModelKind::Difference
            } else {
                ModelKind::Full
            };
            let mut h = ModelHeader::new(kind);
            h.id = self
                .attr(e, RDF_NS, "about")?
                .map(|s| Mrid::parse(s.trim()));
            h.source = self.source.clone();
            st.header = Some(h);
            if kind == ModelKind::Difference {
                st.difference = Some(DifferenceModel::default());
            }
            return Ok(Ctx::Header);
        }

        if self.header_only {
            return Ok(Ctx::Skip);
        }

        match self.resolve(qname)? {
            Resolved::Class(class) => {
                let def = self.schema.class(class);
                // A compound has no identity; it only appears inside its property.
                if def.compound {
                    self.diag(
                        Diagnostic::error(
                            Rule::Structure,
                            format!(
                                "compound type {} has no identity and cannot be a top-level object",
                                def.name
                            ),
                        )
                        .with_class(def.name),
                        pos,
                    );
                    return Ok(Ctx::Skip);
                }
                if !def.concrete {
                    self.diag(
                        Diagnostic::error(
                            Rule::AbstractInstantiated,
                            format!("abstract class {} instantiated", def.name),
                        )
                        .with_class(def.name),
                        pos,
                    );
                }
                if self.options.report_deprecated && def.deprecated {
                    self.diag(
                        Diagnostic::info(
                            Rule::Deprecated,
                            format!("deprecated class {}", def.name),
                        )
                        .with_class(def.name),
                        pos,
                    );
                }
                let (mrid, defined) = self.object_identity(e, def.name, pos)?;
                let mut o = Object::new(class, mrid);
                o.mark_profile(st.profile_mask);
                st.object = Some(o);
                st.object_start = pos;
                st.object_defined = defined;
                st.seen.clear();
                Ok(Ctx::Object)
            }
            Resolved::Attr(_) | Resolved::Unknown => {
                let name = shown(qname);
                if self.options.strictness == Strictness::Strict {
                    return Err(Error::not_cim(format!("unknown class element <{name}>")));
                }
                self.diag(
                    Diagnostic::warning(
                        Rule::UnknownClass,
                        format!("unknown class element <{name}>, skipped"),
                    ),
                    pos,
                );
                Ok(Ctx::Skip)
            }
        }
    }

    /// An element inside `md:FullModel` or `dm:DifferenceModel`.
    fn open_in_header(
        &mut self,
        e: &BytesStart<'_>,
        qname: &str,
        self_closing: bool,
        st: &mut State,
        pos: u64,
    ) -> Result<Ctx> {
        let Some((ns, local)) = self
            .expand(qname)
            .map(|(n, l)| (n.to_owned(), l.to_owned()))
        else {
            return Ok(Ctx::Skip);
        };
        // Difference statement sets live inside the header element.
        let set = match (ns == DM_NS, local.as_str()) {
            (true, "forwardDifferences") => Some(DiffSet::Forward),
            (true, "reverseDifferences") => Some(DiffSet::Reverse),
            (true, "preconditions") => Some(DiffSet::Preconditions),
            _ => None,
        };
        if let Some(set) = set {
            st.diff_set = set;
            if st.difference.is_none() {
                st.difference = Some(DifferenceModel::default());
            }
            return Ok(Ctx::DiffSet);
        }
        let prefix = prefix_of(qname);
        if let Some(res) = self.attr(e, RDF_NS, "resource")? {
            let res = res.trim().to_owned();
            apply_header_resource(&mut st.header, &prefix, &ns, &local, res);
            return Ok(Ctx::Skip);
        }
        if self_closing {
            return Ok(Ctx::Skip);
        }
        st.pending = Some(PendingText {
            target: TextTarget::Header { prefix, ns, local },
            text: String::new(),
            start: pos,
        });
        Ok(Ctx::Text)
    }

    /// Resolve a property element of `class` and decide what to do with it.
    fn property(
        &mut self,
        e: &BytesStart<'_>,
        self_closing: bool,
        class: ClassId,
        owner: &Mrid,
        pos: u64,
    ) -> Result<Prop> {
        let qname = e.name();
        let qname = qname.as_ref();
        let Resolved::Attr(attr) = self.resolve(qname)? else {
            let name = shown(qname);
            if self.options.strictness == Strictness::Strict {
                return Err(Error::not_cim(format!("unknown property element <{name}>")));
            }
            self.diag(
                Diagnostic::warning(
                    Rule::UnknownAttribute,
                    format!("unknown property <{name}>, skipped"),
                )
                .with_object(owner.clone()),
                pos,
            );
            return Ok(Prop::Skip);
        };

        let def = self.schema.attr(attr);
        // Guard against a property being applied to the wrong class.
        if !self.schema.is_a(class, def.owner) {
            self.diag(
                Diagnostic::warning(
                    Rule::UnknownAttribute,
                    format!(
                        "{} does not apply to class {}",
                        def.name,
                        self.schema.class(class).name
                    ),
                )
                .with_attribute(def.name)
                .with_object(owner.clone()),
                pos,
            );
            return Ok(Prop::Skip);
        }
        if self.options.report_deprecated && def.deprecated {
            self.diag(
                Diagnostic::info(
                    Rule::Deprecated,
                    format!("deprecated attribute {}", def.name),
                )
                .with_attribute(def.name),
                pos,
            );
        }

        // Recognised from the schema, not `rdf:parseType`, which producers omit.
        if let AttrKind::Compound(target) = def.kind {
            if self.attr(e, RDF_NS, "resource")?.is_some() {
                self.diag(
                    Diagnostic::error(
                        Rule::InvalidValue,
                        format!(
                            "{} holds a compound, which has no identity, but is written as \
                             a reference",
                            def.name
                        ),
                    )
                    .with_attribute(def.name)
                    .with_object(owner.clone()),
                    pos,
                );
                return Ok(Prop::Skip);
            }
            return Ok(Prop::Enter(attr, target));
        }

        if let Some(res) = self.attr(e, RDF_NS, "resource")? {
            let res = res.trim();
            return Ok(match self.resource_value(attr, res, owner, pos) {
                Some(v) => Prop::Value(attr, v),
                None => Prop::Skip,
            });
        }
        if self_closing {
            // The same as `<x></x>`: an empty string, and no other type's value.
            return Ok(match self.parse_text(attr, "", owner, pos) {
                Some(v) => Prop::Value(attr, v),
                None => Prop::Skip,
            });
        }
        Ok(Prop::Text(attr))
    }

    /// Determine an object's mRID from `rdf:ID` or `rdf:about`, and whether `rdf:ID`
    /// (which defines rather than refers) gave it.
    fn object_identity(
        &mut self,
        e: &BytesStart<'_>,
        class: &'static str,
        pos: u64,
    ) -> Result<(Mrid, bool)> {
        for (name, raw) in [
            ("rdf:ID", self.attr(e, RDF_NS, "ID")?),
            ("rdf:about", self.attr(e, RDF_NS, "about")?),
        ] {
            let Some(raw) = raw else { continue };
            let raw = raw.trim();
            let m = Mrid::parse(raw);
            // `rdf:ID` is an XML `NCName` (hence 552's leading underscore). One that is
            // not gets written back conforming, which is a repair.
            let unwritable_id = name == "rdf:ID" && !crate::xml::is_ncname(raw);
            // The form report is opt-in; a repair changes the output, so it is always
            // reported.
            if unwritable_id || (self.options.report_non_conforming_mrids && !m.is_conforming()) {
                let complaint = if unwritable_id {
                    format!(
                        "is not an XML NCName and so cannot be written back as one; repaired to {:?}",
                        m.to_rdf_id()
                    )
                } else if m.is_uuid() {
                    // Hyphenless UUID: a matter of form, the reference still joins.
                    format!(
                        "is a UUID written without hyphens; IEC 61970-552 requires {:?}",
                        m.canonical()
                    )
                } else {
                    "is not a UUID as IEC 61970-552 requires".to_owned()
                };
                self.diag(
                    Diagnostic::warning(
                        Rule::NonConformingMrid,
                        format!("{name} {raw:?} {complaint}"),
                    )
                    .with_class(class),
                    pos,
                );
            }
            return Ok((m, name == "rdf:ID"));
        }
        // No identifier: the document position stands in, unique per file so such objects
        // do not merge. Deliberately not a UUID, so later checks still see the defect.
        let placeholder = match &self.source {
            Some(src) => format!("no-identifier-{src}-{pos}"),
            None => format!("no-identifier-{pos}"),
        };
        self.diag(
            Diagnostic::error(
                Rule::Structure,
                format!("<{class}> has neither rdf:ID nor rdf:about; kept as {placeholder:?}"),
            )
            .with_class(class),
            pos,
        );
        Ok((Mrid::parse(&placeholder), false))
    }

    /// Turn an `rdf:resource` IRI into a value for `attr`.
    fn resource_value(&mut self, attr: AttrId, res: &str, owner: &Mrid, pos: u64) -> Option<Value> {
        let def = self.schema.attr(attr);
        let AttrKind::Enumeration(_) = def.kind else {
            return Some(Value::Reference(Mrid::parse(res)));
        };
        // Enumeration literals are absolute IRIs: `<ns>#Enum.literal`.
        let Some((ns, local)) = res.rsplit_once('#') else {
            self.diag(
                Diagnostic::error(
                    Rule::InvalidValue,
                    format!("enumeration value {res:?} is not an IRI"),
                )
                .with_attribute(def.name),
                pos,
            );
            return None;
        };
        if let Some(v) = self.schema.find_enum_value(&format!("{ns}#"), local) {
            return Some(Value::Enum(v));
        }
        // The qualified name is unambiguous even when the namespace is wrong, so recover
        // the value and report the mismatch rather than drop data.
        match self.schema.find_enum_value_any_ns(local) {
            Some(v) => {
                let correct = self.schema.namespace(self.schema.enum_value(v).ns).iri;
                self.diag(
                    Diagnostic::warning(
                        Rule::InvalidValue,
                        format!(
                            "enumeration literal {local} is written in namespace {ns}# but is \
                             declared in {correct}; value recovered"
                        ),
                    )
                    .with_attribute(def.name)
                    .with_object(owner.clone()),
                    pos,
                );
                Some(Value::Enum(v))
            }
            None => {
                self.diag(
                    Diagnostic::error(
                        Rule::InvalidValue,
                        format!("unknown enumeration literal {res:?}"),
                    )
                    .with_attribute(def.name)
                    .with_object(owner.clone()),
                    pos,
                );
                None
            }
        }
    }

    /// Commit an accumulated text value.
    fn finish_text(&mut self, mut p: PendingText, st: &mut State) {
        let pos = p.start;
        // A character outside XML 1.0's `Char` has no escaped form, so it could never be
        // written back. quick-xml does not check this; drop it here and report the loss.
        if let Some((offset, c)) = crate::xml::find_illegal(&p.text) {
            self.diag(
                Diagnostic::warning(
                    Rule::IllegalXmlCharacter,
                    format!(
                        "value holds {}, which XML 1.0 cannot represent in any form; \
                         removed (first at byte {offset} of the value)",
                        crate::xml::describe_char(c)
                    ),
                ),
                pos,
            );
            p.text = crate::xml::strip_illegal(&p.text).into_owned();
        }
        match p.target {
            TextTarget::Attr(attr) => {
                let Some(obj) = st.object.as_ref() else {
                    return;
                };
                if let Some(v) = self.parse_text(attr, &p.text, obj.mrid(), pos) {
                    self.store(st, attr, v, pos);
                }
            }
            TextTarget::Compound(attr) => {
                let mrid = st.object.as_ref().map_or(&UNKNOWN_MRID, |o| o.mrid());
                if let Some(v) = self.parse_text(attr, &p.text, mrid, pos)
                    && !st.compounds.is_empty()
                {
                    self.store(st, attr, v, pos);
                }
            }
            TextTarget::Header { prefix, ns, local } => {
                if apply_header_text(&mut st.header, &prefix, &ns, &local, p.text) {
                    self.diag(
                        Diagnostic::warning(
                            Rule::MalformedHeader,
                            format!("header gives {local} twice; the later is kept"),
                        ),
                        pos,
                    );
                }
            }
            TextTarget::Statement { ns, name } => st.state_that(Statement {
                ns,
                name,
                value: StatementValue::Literal(p.text),
            }),
        }
    }

    fn parse_text(&mut self, attr: AttrId, text: &str, owner: &Mrid, pos: u64) -> Option<Value> {
        let def = self.schema.attr(attr);
        let prim = match def.kind {
            AttrKind::Primitive(prim) => prim,
            AttrKind::Datatype(dt) => self.schema.datatype(dt).value,
            AttrKind::Enumeration(_) | AttrKind::Association { .. } | AttrKind::Compound(_) => {
                // Kept, so that nothing is lost; `validate` reports the stored text too.
                let kept = if text.trim().is_empty() {
                    "it is empty; skipped"
                } else {
                    "it is text; kept as text"
                };
                self.diag(
                    Diagnostic::error(
                        Rule::InvalidValue,
                        format!("{} takes an rdf:resource, but {kept}", def.name),
                    )
                    .with_attribute(def.name)
                    .with_object(owner.clone()),
                    pos,
                );
                if text.trim().is_empty() {
                    return None;
                }
                Primitive::String
            }
        };
        match Value::parse_primitive(prim, text) {
            Ok(v) => Some(v),
            Err(e) => {
                let name = def.name;
                self.diag(
                    Diagnostic::error(Rule::InvalidValue, e.to_string())
                        .with_attribute(name)
                        .with_object(owner.clone()),
                    pos,
                );
                None
            }
        }
    }

    /// The namespace `prefix` is bound to here; `xml` is bound by definition.
    #[inline]
    fn namespace(&self, prefix: &str) -> Option<&str> {
        match self.ns.iter().rev().find(|(_, p, _)| **p == *prefix) {
            Some((.., iri)) => Some(iri),
            None => (prefix == "xml").then_some(XML_NS),
        }
    }

    /// Bring an element's namespace declarations into scope until it ends.
    ///
    /// A declaration below the root means nothing to the element's siblings; see
    /// [`Parser::close_scope`].
    fn collect_namespaces(&mut self, e: &BytesStart<'_>, depth: usize) -> Result<()> {
        for attr in e.attributes().with_checks(false) {
            let attr = attr?;
            let key = attr.key.as_ref();
            let prefix = match key.strip_prefix("xmlns:") {
                Some(prefix) => prefix,
                None if key == "xmlns" => "",
                None => continue,
            };
            let value = self.attr_value(&attr)?.into_owned();
            check_binding(prefix, &value)?;
            self.ns.push((depth, prefix.into(), value));
            // A cached resolution may rest on the binding just shadowed.
            self.cache.clear();
        }
        Ok(())
    }

    /// The element at `depth` has ended: its declarations go out of scope.
    #[inline]
    fn close_scope(&mut self, depth: usize) {
        if self.ns.last().is_some_and(|(d, ..)| *d >= depth) {
            self.end_scope(depth);
        }
    }

    #[cold]
    fn end_scope(&mut self, depth: usize) {
        let keep = self.ns.partition_point(|(d, ..)| *d < depth);
        self.ns.truncate(keep);
        self.cache.clear();
    }

    /// Refuse an attribute given twice or whose prefix is not in scope, noting where the `rdf:` values
    /// the reader asks for are on the way.
    #[inline]
    fn check_attribute_prefixes(&self, e: &BytesStart<'_>, qname: &str) -> Result<()> {
        let tag: &str = e;
        let mut spans = [(0, 0); 3];
        let mut count = 0;
        for attr in e.attributes().with_checks(false) {
            let attr = attr?;
            count += 1;
            let key = attr.key.as_ref();
            let Some((prefix, local)) = key.split_once(':') else {
                continue;
            };
            if prefix == "xmlns" {
                continue;
            }
            match self.namespace(prefix) {
                Some(RDF_NS) => {
                    if let (Some(i), Cow::Borrowed(value)) = (rdf_slot(local), &attr.value) {
                        if spans[i] != (0, 0) {
                            return Err(repeated_attribute(key, qname));
                        }
                        let at = value.as_ptr() as usize - tag.as_ptr() as usize;
                        spans[i] = (at as u32, (at + value.len()) as u32 + 1);
                    }
                }
                Some(_) => {}
                None => return Err(unbound_prefix(prefix, key, qname)),
            }
        }
        // Nearly every element has one attribute or none.
        if count > 1 {
            check_repeats(e, qname)?;
        }
        self.rdf_spans.set(spans);
        Ok(())
    }

    /// Refuse a name whose prefix is not in scope: the document is not
    /// namespace-well-formed (Namespaces in XML 1.0, "Prefix Declared").
    #[inline]
    fn check_prefix(&self, name: &str, element: &str) -> Result<()> {
        match name.split_once(':') {
            Some((prefix, _)) if self.namespace(prefix).is_none() => {
                Err(unbound_prefix(prefix, name, element))
            }
            _ => Ok(()),
        }
    }

    /// Read an attribute by namespace and local name, expanding its prefix.
    ///
    /// Borrows from the element where escaping allows, so the common case does not allocate.
    fn attr<'e>(
        &self,
        e: &'e BytesStart<'_>,
        ns: &str,
        local: &str,
    ) -> Result<Option<Cow<'e, str>>> {
        if ns == RDF_NS
            && let Some(i) = rdf_slot(local)
        {
            let (start, end) = self.rdf_spans.get()[i];
            if end == 0 {
                return Ok(None);
            }
            let tag: &'e str = e;
            let attr = quick_xml::events::attributes::Attribute {
                key: quick_xml::name::QName(["rdf:ID", "rdf:about", "rdf:resource"][i]),
                value: Cow::Borrowed(&tag[start as usize..end as usize - 1]),
            };
            return self.attr_value(&attr).map(Some);
        }
        for attr in e.attributes().with_checks(false) {
            let attr = attr?;
            let key = attr.key.as_ref();
            let Some((prefix, name)) = key.split_once(':') else {
                continue;
            };
            if name != local {
                continue;
            }
            if self.namespace(prefix) != Some(ns) {
                continue;
            }
            return Ok(Some(self.attr_value(&attr)?));
        }
        Ok(None)
    }
}

/// A parser failure as this crate's error, located.
///
/// Input that ends inside markup is [`Error::Truncated`], like input that ends inside an
/// element; a failure to *read* stays an I/O error rather than being reported as
/// malformed XML.
fn parse_error(
    e: quick_xml::Error,
    at: u64,
    at_end: bool,
    open: &OpenElements,
    source: &Option<String>,
) -> Error {
    use quick_xml::errors::{IllFormedError, SyntaxError};
    match e {
        quick_xml::Error::Io(io) => Error::Io(io::Error::new(io.kind(), io.to_string())),
        quick_xml::Error::Syntax(s) if !matches!(s, SyntaxError::InvalidBangMarkup) => {
            Error::Truncated {
                open: open.innermost().map(|(name, _)| name),
                source: source.clone(),
                position: at,
            }
        }
        quick_xml::Error::IllFormed(IllFormedError::UnclosedReference) if at_end => {
            Error::Truncated {
                open: open.innermost().map(|(name, _)| name),
                source: source.clone(),
                position: at,
            }
        }
        quick_xml::Error::IllFormed(IllFormedError::UnclosedReference) => Error::xml(
            "a `&` that starts no entity or character reference; a literal ampersand is \
             written `&amp;`",
        )
        .locate(source.as_deref(), at),
        // Its own text without quick-xml's "ill-formed document:" lead, which would
        // repeat what `Error::Xml` already says.
        quick_xml::Error::IllFormed(e) => {
            Error::xml(shown(&e.to_string())).locate(source.as_deref(), at)
        }
        other => Error::xml(shown(&other.to_string())).locate(source.as_deref(), at),
    }
}

/// What makes `ev`, met outside every element, ill-formed: XML has exactly one document
/// element, and only markup and whitespace around it.
fn outside_document(ev: &Event<'_>, root_closed: bool) -> Option<&'static str> {
    match ev {
        Event::Start(_) | Event::Empty(_) if root_closed => {
            Some("a second document element; XML allows exactly one")
        }
        Event::Text(t)
            if !t
                .as_ref()
                .bytes()
                .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) =>
        {
            Some("text outside the document element")
        }
        Event::CData(_) | Event::GeneralRef(_) => Some("text outside the document element"),
        _ => None,
    }
}

/// A name or message from the document, with control characters escaped so that it
/// cannot drive the terminal it is printed on. quick-xml does not check names against
/// XML's `Name` production, so an element name can carry any byte.
fn shown(text: &str) -> Cow<'_, str> {
    if text.chars().any(char::is_control) {
        Cow::Owned(
            text.chars()
                .map(|c| {
                    if c.is_control() {
                        c.escape_default().to_string()
                    } else {
                        c.to_string()
                    }
                })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

/// The diagnostic for an entity reference this reader keeps as text.
fn undefined_entity(name: &str) -> Diagnostic {
    Diagnostic::warning(
        Rule::InvalidValue,
        format!(
            "undefined entity &{name}; kept as text: CIM/XML documents declare no DTD, so \
             only the five predefined entities and character references are expanded"
        ),
    )
}

/// `raw` with every `&name;` that is neither predefined nor a character reference turned
/// into `&amp;name;`, so that normalizing it keeps the reference as text; and the names.
fn escape_undefined_entities(raw: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut names = Vec::new();
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = after.split_once(';').map(|(n, _)| n);
        match name {
            Some(n)
                if !n.starts_with('#')
                    && quick_xml::escape::resolve_predefined_entity(n).is_none() =>
            {
                out.push_str("&amp;");
                names.push(n.to_owned());
            }
            _ => out.push('&'),
        }
        rest = after;
    }
    out.push_str(rest);
    (out, names)
}

/// The slot an `rdf:` attribute has in `Parser::rdf_spans`; others are looked up.
#[inline]
fn rdf_slot(local: &str) -> Option<usize> {
    match local {
        "ID" => Some(0),
        "about" => Some(1),
        "resource" => Some(2),
        _ => None,
    }
}

/// Refuse an element that gives one attribute twice (XML 1.0, "Unique Att Spec").
fn check_repeats(e: &BytesStart<'_>, qname: &str) -> Result<()> {
    let mut keys = Vec::new();
    for attr in e.attributes().with_checks(false) {
        keys.push(attr?.key.into_inner());
    }
    keys.sort_unstable();
    match keys.windows(2).find(|w| w[0] == w[1]) {
        Some(w) => Err(repeated_attribute(w[0], qname)),
        None => Ok(()),
    }
}

#[cold]
fn repeated_attribute(name: &str, element: &str) -> Error {
    Error::xml(format!(
        "attribute {} is given twice on <{}>",
        shown(name),
        shown(element)
    ))
}

#[cold]
fn unbound_prefix(prefix: &str, name: &str, element: &str) -> Error {
    let what = if name == element {
        String::new()
    } else {
        format!(" of attribute {}", shown(name))
    };
    Error::xml(format!(
        "prefix {}{what} on <{}> is not declared",
        shown(prefix),
        shown(element)
    ))
}

/// Refuse a declaration Namespaces in XML 1.0 forbids: undeclaring a prefix, and any
/// binding that touches the reserved `xml` and `xmlns` names.
fn check_binding(prefix: &str, iri: &str) -> Result<()> {
    let problem = if prefix == "xmlns" {
        "the prefix xmlns cannot be declared"
    } else if prefix == "xml" && iri != XML_NS {
        "the prefix xml cannot be bound to another namespace"
    } else if prefix != "xml" && iri == XML_NS {
        "only the prefix xml can be bound to the XML namespace"
    } else if iri == XMLNS_NS {
        "the xmlns namespace cannot be bound"
    } else if !prefix.is_empty() && iri.is_empty() {
        "a prefixed namespace declaration cannot be empty"
    } else {
        return Ok(());
    };
    let attr = if prefix.is_empty() {
        "xmlns".to_owned()
    } else {
        format!("xmlns:{}", shown(prefix))
    };
    Err(Error::xml(format!("{attr}: {problem}")))
}

/// The finding for a single-valued attribute given `later` after `earlier` (at `first`):
/// `CIM0018` when they differ, `CIM0008` when they are equal.
fn repeat_finding(
    schema: &Schema,
    attr: AttrId,
    earlier: &Value,
    later: &Value,
    first: u64,
) -> Diagnostic {
    let def = schema.attr(attr);
    let shown = |v| crate::value::display_value(schema, v);
    let d = if earlier == later {
        Diagnostic::warning(
            Rule::CardinalityExceeded,
            format!(
                "{} is given again with the same value {}, first at byte {first}; it permits one",
                def.name,
                shown(later)
            ),
        )
    } else {
        Diagnostic::error(
            Rule::ConflictingValue,
            format!(
                "{} is given twice: {} at byte {first}, then {}; the later is kept",
                def.name,
                shown(earlier),
                shown(later)
            ),
        )
    };
    d.with_attribute(def.name).with_related_position(first)
}

/// Whether an element carries an `xmlns` declaration, without parsing its attributes.
fn declares_namespace(e: &BytesStart<'_>) -> bool {
    e.as_ref().contains("xmlns")
}

/// The prefix an element was written with, e.g. `md` for `md:Model.created`.
fn prefix_of(qname: &str) -> String {
    match qname.split_once(':') {
        Some((prefix, _)) => prefix.to_owned(),
        None => String::new(),
    }
}

/// A header property given as `rdf:resource`.
fn apply_header_resource(
    header: &mut Option<ModelHeader>,
    prefix: &str,
    ns: &str,
    local: &str,
    res: String,
) {
    let Some(h) = header.as_mut() else { return };
    match (ns, local) {
        (MD_NS, "Model.DependentOn") => h.dependent_on.push(Mrid::parse(&res)),
        (MD_NS, "Model.Supersedes") => h.supersedes.push(Mrid::parse(&res)),
        (MD_NS, "Model.profile") => h.profiles.push(res),
        _ => h
            .extra
            .push(HeaderProperty::resource(prefix, ns, local, res)),
    }
}

/// A header property given as element text. Returns whether it replaced an earlier one.
fn apply_header_text(
    header: &mut Option<ModelHeader>,
    prefix: &str,
    ns: &str,
    local: &str,
    text: String,
) -> bool {
    let Some(h) = header.as_mut() else {
        return false;
    };
    let single = match (ns, local) {
        (MD_NS, "Model.created") => &mut h.created,
        (MD_NS, "Model.scenarioTime") => &mut h.scenario_time,
        (MD_NS, "Model.description") => &mut h.description,
        (MD_NS, "Model.version") => &mut h.version,
        (MD_NS, "Model.modelingAuthoritySet") => &mut h.modeling_authority_set,
        _ => {
            match (ns, local) {
                (MD_NS, "Model.profile") => h.profiles.push(text),
                (MD_NS, "Model.DependentOn") => h.dependent_on.push(Mrid::parse(&text)),
                (MD_NS, "Model.Supersedes") => h.supersedes.push(Mrid::parse(&text)),
                _ => h.extra.push(HeaderProperty::text(prefix, ns, local, text)),
            }
            return false;
        }
    };
    single.replace(text).is_some()
}

/// The three statement sets of a `dm:DifferenceModel`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DiffSet {
    Preconditions,
    #[default]
    Reverse,
    Forward,
}

impl State {
    /// Add a statement to the innermost thing a difference is describing.
    fn state_that(&mut self, s: Statement) {
        let into = match self.diff_compounds.last_mut() {
            Some(Statement {
                value: StatementValue::Compound(fields),
                ..
            }) => fields,
            _ => match self.description.as_mut() {
                Some(d) => &mut d.statements,
                None => return,
            },
        };
        into.push(s);
    }

    fn close_diff_compound(&mut self) {
        if let Some(s) = self.diff_compounds.pop() {
            self.state_that(s);
        }
    }

    fn close_description(&mut self) {
        let Some(done) = self.description.take() else {
            return;
        };
        let d = self.difference.get_or_insert_default();
        match self.diff_set {
            DiffSet::Preconditions => d.preconditions.push(done),
            DiffSet::Reverse => d.reverse.push(done),
            DiffSet::Forward => d.forward.push(done),
        }
    }
}

struct PendingText {
    target: TextTarget,
    text: String,
    /// Where the property element starts, which is where its findings point.
    start: u64,
}

enum TextTarget {
    /// An attribute of the object under construction.
    Attr(AttrId),
    /// A field of the innermost compound under construction.
    Compound(AttrId),
    /// A header property, by prefix, namespace and local name.
    Header {
        prefix: String,
        ns: String,
        local: String,
    },
    /// A property in a difference set.
    Statement { ns: String, name: String },
}
