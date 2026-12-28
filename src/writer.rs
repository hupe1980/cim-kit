//! Writer for CIM/XML instance documents (IEC 61970-552).
//!
//! Output is deterministic: objects in ascending mRID order, attributes in schema order,
//! so an unchanged model re-writes byte-identically.

use std::io::Write;

use crate::dataset::{Dataset, ObjectId};
use crate::error::{Error, Result};
use crate::header::{
    DM_NS, Description, DifferenceModel, HeaderValue, MD_NS, ModelHeader, ModelKind, Statement,
    StatementValue,
};
use crate::mrid::Mrid;
use crate::object::Object;
use crate::schema::{AttrKind, ClassDef, ClassId, NsId, Primitive, ProfileId, ProfileMask, Schema};
use crate::value::Value;

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// How to identify objects in the output.
///
/// IEC 61970-552 distinguishes the file that *introduces* an object (`rdf:ID`) from one
/// that adds to it (`rdf:about`); the RDFS marks a class a profile only refers to with
/// `cims:stereotype Description`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum IdStyle {
    /// Decide per object from the schema (the default).
    ///
    /// `rdf:ID` when some profile in the write set *defines* the class
    /// ([`ClassDef::defined_in`](crate::schema::ClassDef::defined_in)), `rdf:about`
    /// otherwise. Per class, not per file: a Topology file writes `TopologicalNode` with
    /// `rdf:ID` and `Terminal` with `rdf:about`.
    #[default]
    Auto,
    /// Force `rdf:ID="_<uuid>"` for every object.
    RdfId,
    /// Force `rdf:about="#_<uuid>"` for every object.
    RdfAbout,
}

/// Where a document's `md:FullModel` header comes from.
///
/// IEC 61970-552 gives every instance file a header declaring its profiles and
/// dependencies, so deriving one is the default.
#[derive(Clone, Debug, Default)]
pub enum HeaderSource {
    /// Derive one from the dataset: identified by its content, declaring the profiles
    /// actually written.
    ///
    /// Deterministic and clock-free: the identifier is an RFC 4122 v5 UUID over the
    /// model's content.
    #[default]
    Derive,
    /// Write this header, which is how a model is written back as the file set it came
    /// from. An identifier is filled in from the model's content if it has none.
    ///
    /// Boxed: a `ModelHeader` is large and this enum sits in every `WriteOptions`.
    Given(Box<ModelHeader>),
    /// Write no header. Not a conforming instance file.
    Omit,
}

/// Options controlling serialization.
#[derive(Clone, Debug)]
pub struct WriteOptions {
    /// Write only attributes belonging to these profiles; zero means "everything".
    ///
    /// A set, because one file often serves several (e.g. Equipment, Operation and
    /// ShortCircuit together).
    pub profiles: ProfileMask,
    pub id_style: IdStyle,
    /// Indent nested elements. Off produces smaller files.
    pub pretty: bool,
    /// Where the document's `md:FullModel` comes from.
    pub header: HeaderSource,
    /// Emit the XML declaration.
    pub xml_declaration: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions {
            profiles: 0,
            id_style: IdStyle::Auto,
            pretty: true,
            header: HeaderSource::default(),
            xml_declaration: true,
        }
    }
}

impl WriteOptions {
    /// Write one profile's attributes, as a conforming instance file.
    pub fn profile(profile: ProfileId) -> WriteOptions {
        WriteOptions::profiles(profile.mask())
    }

    /// Write the attributes of every profile in `profiles`.
    pub fn profiles(profiles: ProfileMask) -> WriteOptions {
        WriteOptions {
            profiles,
            ..Default::default()
        }
    }

    /// Write `header` rather than a derived one.
    pub fn with_header(mut self, header: ModelHeader) -> Self {
        self.header = HeaderSource::Given(Box::new(header));
        self
    }

    /// Write no header at all.
    ///
    /// The result is not a conforming instance file. Use it for a fragment, or where the
    /// caller assembles the document itself.
    pub fn headerless(mut self) -> Self {
        self.header = HeaderSource::Omit;
        self
    }
    pub fn with_id_style(mut self, style: IdStyle) -> Self {
        self.id_style = style;
        self
    }
    pub fn compact(mut self) -> Self {
        self.pretty = false;
        self
    }
}

/// Write every object of `dataset` as one CIM/XML document.
pub fn write<W: Write>(dataset: &Dataset, out: W, options: &WriteOptions) -> Result<()> {
    let ids: Vec<_> = dataset.iter().map(|(id, _)| id).collect();
    write_objects(dataset, ids.into_iter(), out, options)
}

/// Write a chosen subset of objects as one CIM/XML document.
pub fn write_objects<W: Write, I>(
    dataset: &Dataset,
    objects: I,
    out: W,
    options: &WriteOptions,
) -> Result<()>
where
    I: Iterator<Item = ObjectId>,
{
    write_entries(dataset, objects.map(|id| (id, None)), out, options)
}

/// [`write_objects`], where the form each object is identified in may be known: `true` for
/// `rdf:ID`, `false` for `rdf:about`.
pub(crate) fn write_entries<W: Write>(
    dataset: &Dataset,
    objects: impl Iterator<Item = (ObjectId, Option<bool>)>,
    out: W,
    options: &WriteOptions,
) -> Result<()> {
    let schema = dataset.schema();
    let mut w = Writer::new(out, schema, options.pretty);

    // Deterministic order: sort by mRID so output does not depend on load order.
    let mut list: Vec<(&Object, Option<bool>)> = objects
        .filter_map(|(id, form)| Some((dataset.get(id)?, form)))
        .collect();
    list.sort_unstable_by(|a, b| a.0.mrid().cmp(b.0.mrid()));

    w.start_document(options)?;
    // 552 requires `md:FullModel rdf:about`; a hand-built header without one gets the
    // model's content identifier.
    match &options.header {
        HeaderSource::Omit => {}
        HeaderSource::Given(h) if h.id.is_some() => w.header(h)?,
        HeaderSource::Given(h) => {
            let mut h = h.clone();
            h.id = Some(dataset.content_id());
            w.header(&h)?;
        }
        HeaderSource::Derive => w.header(&derive_header(dataset, options.profiles))?,
    }
    for (obj, introduces) in list {
        w.object(obj, introduces, options)?;
    }
    w.end_document()
}

/// Write one profile's slice of a dataset.
pub fn write_profile<W: Write>(
    dataset: &Dataset,
    profile: ProfileId,
    out: W,
    options: &WriteOptions,
) -> Result<()> {
    write_profiles(dataset, profile.mask(), out, options)
}

/// Write the slice of a dataset belonging to a set of profiles.
///
/// E.g. an Equipment file that declared Equipment, Operation and ShortCircuit is rebuilt
/// by passing all three.
pub fn write_profiles<W: Write>(
    dataset: &Dataset,
    profiles: ProfileMask,
    out: W,
    options: &WriteOptions,
) -> Result<()> {
    let schema = dataset.schema();
    let mut opts = options.clone();
    opts.profiles = profiles;

    let ids: Vec<_> = dataset
        .iter()
        .filter(|(_, o)| object_in_profiles(schema, o, profiles))
        .map(|(id, _)| id)
        .collect();
    write_objects(dataset, ids.into_iter(), out, &opts)
}

/// Write a difference model (IEC 61970-552 `dm:DifferenceModel`).
///
/// The counterpart of [`read_difference`](crate::reader::read_difference): each
/// description as one element, preconditions, then reverse, then forward differences.
///
/// The difference's own header is used unless `options` supplies one.
pub fn write_difference<W: Write>(
    schema: &'static Schema,
    diff: &DifferenceModel,
    out: W,
    options: &WriteOptions,
) -> Result<()> {
    let mut header = match &options.header {
        HeaderSource::Given(h) => (**h).clone(),
        // `Derive` and `Omit` both use the difference's own header: there is no data to
        // derive from, and `dm:DifferenceModel` is the document's content.
        _ => diff.header.clone(),
    };
    header.kind = ModelKind::Difference;

    let mut w = Writer::new(out, schema, options.pretty);
    // Names may be outside the schema (vendor extensions); bind their namespaces before
    // the root element.
    for d in diff
        .preconditions
        .iter()
        .chain(&diff.reverse)
        .chain(&diff.forward)
    {
        if let Some(q) = &d.class {
            w.ns.bind(suggest_prefix(&q.ns), &q.ns);
        }
        w.bind_statement_namespaces(&d.statements);
    }
    let mut opts = options.clone();
    opts.header = HeaderSource::Given(Box::new(header.clone()));
    w.start_document(&opts)?;

    w.header_open(&header)?;
    w.header_body(&header)?;
    // Published order: what must hold, what goes, what comes.
    w.statements("preconditions", &diff.preconditions)?;
    w.statements("reverseDifferences", &diff.reverse)?;
    w.statements("forwardDifferences", &diff.forward)?;
    w.header_close(&header)?;
    w.end_document()
}

/// Whether a stored value belongs in an instance file serving `profiles`.
///
/// See [`Schema::effective_profiles`] for the rule. A zero mask means "no filtering".
#[inline]
fn slot_belongs_to(schema: &Schema, slot: &crate::object::Slot, profiles: ProfileMask) -> bool {
    profiles == 0 || schema.effective_profiles(slot.attr, slot.profiles) & profiles != 0
}

/// Whether an object would serialize any attribute in `profiles`.
pub fn object_has_content_in(schema: &Schema, obj: &Object, profiles: ProfileMask) -> bool {
    obj.slots()
        .iter()
        .any(|s| slot_belongs_to(schema, s, profiles))
}

/// Whether an object belongs in a file serving `profiles`: the rule every export by
/// profile shares, CIM/XML and RDF alike.
///
/// It does where one of its values has its [home](Schema::home_profiles), and where a
/// profile introduces its class and a file serving it mentioned the object, even with no
/// values: `<cim:ConnectivityNode rdf:ID="_x"/>` in a boundary set is content. An
/// object built in memory with no values belongs wherever its class is introduced.
pub fn object_in_profiles(schema: &Schema, obj: &Object, profiles: ProfileMask) -> bool {
    profiles == 0 || object_profiles(schema, obj) & profiles != 0
}

/// Every profile whose files `obj` belongs in; see [`object_in_profiles`].
pub(crate) fn object_profiles(schema: &Schema, obj: &Object) -> ProfileMask {
    let mentioned = match obj.profiles() {
        0 if obj.is_empty() => ProfileMask::MAX,
        by => by,
    };
    obj.slots().iter().fold(
        mentioned & schema.class(obj.class()).defined_in,
        |acc, s| acc | schema.home_profiles(obj.class(), s.attr, s.profiles),
    )
}

/// The prefix bindings of one output document.
///
/// Resolved once, up front, so each prefix is declared exactly once (a duplicate `xmlns:md`
/// is not well-formed) and exists before use (a header property read from a default
/// namespace has no prefix). A prefix is minted where the preferred one is taken.
#[derive(Debug, Default)]
struct Namespaces {
    /// `(prefix, IRI)` in declaration order.
    decls: Vec<(String, String)>,
    /// Prefix chosen for each [`NsId`] of the schema.
    by_ns: Vec<usize>,
}

impl Namespaces {
    /// Bind `iri`, preferring `want` as its prefix, and return the binding's index.
    ///
    /// An IRI already bound keeps its existing prefix.
    fn bind(&mut self, want: &str, iri: &str) -> usize {
        if let Some(i) = self.decls.iter().position(|(_, n)| n == iri) {
            return i;
        }
        // `xml`/`xmlns` are reserved and an empty prefix is unusable: generate a name.
        let base = match want {
            "" | "xml" | "xmlns" => "ns",
            other => other,
        };
        let mut prefix = base.to_owned();
        let mut n = 1;
        while self.decls.iter().any(|(p, _)| *p == prefix) {
            n += 1;
            prefix = format!("{base}{n}");
        }
        self.decls.push((prefix, iri.to_owned()));
        self.decls.len() - 1
    }

    /// Bindings for a document written against `schema`.
    ///
    /// Declares the schema's full namespace set, used or not, so output is stable.
    fn for_schema(schema: &Schema) -> Namespaces {
        let mut ns = Namespaces::default();
        // `rdf` first and by that name: the one prefix 552 fixes.
        ns.bind("rdf", RDF_NS);
        ns.by_ns = schema
            .namespaces
            .iter()
            .map(|n| ns.bind(n.prefix, n.iri))
            .collect();
        ns
    }

    fn prefix(&self, ns: NsId) -> &str {
        self.by_ns
            .get(ns.index())
            .map_or("ns", |&i| self.decls[i].0.as_str())
    }

    fn prefix_at(&self, index: usize) -> &str {
        &self.decls[index].0
    }

    /// The prefix bound to `iri`, if the document declares it.
    fn prefix_of_iri(&self, iri: &str) -> Option<&str> {
        self.decls
            .iter()
            .find(|(_, n)| n == iri)
            .map(|(p, _)| p.as_str())
    }
}

struct Writer<W: Write> {
    out: W,
    schema: &'static Schema,
    pretty: bool,
    ns: Namespaces,
    /// Prefix index for each entry of the header's `extra` list, in order.
    extra_prefixes: Vec<usize>,
}

impl<W: Write> Writer<W> {
    fn new(out: W, schema: &'static Schema, pretty: bool) -> Writer<W> {
        Writer {
            out,
            schema,
            pretty,
            ns: Namespaces::for_schema(schema),
            extra_prefixes: Vec::new(),
        }
    }

    /// Register the namespaces difference statements mention.
    fn bind_statement_namespaces(&mut self, statements: &[Statement]) {
        for s in statements {
            self.ns.bind(suggest_prefix(&s.ns), &s.ns);
            if let StatementValue::Compound(fields) = &s.value {
                self.bind_statement_namespaces(fields);
            }
        }
    }

    /// The prefix under which the model-description vocabulary is written here.
    fn md(&self) -> String {
        self.ns.prefix_of_iri(MD_NS).unwrap_or("md").to_owned()
    }
    /// The prefix under which the difference-model vocabulary is written here.
    fn dm(&self) -> String {
        self.ns.prefix_of_iri(DM_NS).unwrap_or("dm").to_owned()
    }

    fn start_document(&mut self, options: &WriteOptions) -> Result<()> {
        // Resolve every prefix before writing anything.
        self.ns.bind("md", MD_NS);
        self.ns.bind("dm", DM_NS);
        // A given header may carry vendor properties in namespaces the schema knows
        // nothing about; a derived one never does.
        self.extra_prefixes = match &options.header {
            HeaderSource::Given(h) => h
                .extra
                .iter()
                .map(|p| self.ns.bind(&p.prefix, &p.ns))
                .collect(),
            _ => Vec::new(),
        };

        if options.xml_declaration {
            self.out
                .write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")?;
        }
        // `rdf` is bound first, so the literal `rdf:` prefix used below is correct.
        self.out.write_all(b"<rdf:RDF")?;
        let decls = std::mem::take(&mut self.ns.decls);
        for (prefix, iri) in &decls {
            write!(self.out, " xmlns:{prefix}=\"").map_err(Error::Io)?;
            self.escape_attr(iri)?;
            self.out.write_all(b"\"")?;
        }
        self.ns.decls = decls;
        self.out.write_all(b">\n")?;
        Ok(())
    }

    fn end_document(&mut self) -> Result<()> {
        self.out.write_all(b"</rdf:RDF>\n")?;
        self.out.flush()?;
        Ok(())
    }

    fn header(&mut self, h: &ModelHeader) -> Result<()> {
        self.header_open(h)?;
        self.header_body(h)?;
        self.header_close(h)
    }

    fn header_element(&self, h: &ModelHeader) -> (String, &'static str) {
        match h.kind {
            ModelKind::Full => (self.md(), "FullModel"),
            ModelKind::Difference => (self.dm(), "DifferenceModel"),
        }
    }

    /// Open the header element.
    ///
    /// Callers normally fill in a missing identifier first; the nil UUID is the last
    /// resort, since `validate` reports it and an absent `rdf:about` is unreadable.
    fn header_open(&mut self, h: &ModelHeader) -> Result<()> {
        let (prefix, elem) = self.header_element(h);
        let about =
            h.id.as_ref()
                .map(Mrid::to_urn)
                .unwrap_or_else(|| Mrid::nil().to_urn());
        self.indent(1)?;
        write!(self.out, "<{prefix}:{elem} rdf:about=\"").map_err(Error::Io)?;
        self.escape_attr(&about)?;
        self.out.write_all(b"\">\n")?;
        Ok(())
    }

    fn header_close(&mut self, h: &ModelHeader) -> Result<()> {
        let (prefix, elem) = self.header_element(h);
        self.indent(1)?;
        writeln!(self.out, "</{prefix}:{elem}>").map_err(Error::Io)?;
        Ok(())
    }

    fn header_body(&mut self, h: &ModelHeader) -> Result<()> {
        // Fixed order so headers are diffable across writes.
        self.header_text(h.created.as_deref(), "Model.created")?;
        self.header_text(h.scenario_time.as_deref(), "Model.scenarioTime")?;
        self.header_text(h.description.as_deref(), "Model.description")?;
        self.header_text(h.version.as_deref(), "Model.version")?;
        self.header_text(
            h.modeling_authority_set.as_deref(),
            "Model.modelingAuthoritySet",
        )?;
        for p in &h.profiles {
            self.header_text(Some(p), "Model.profile")?;
        }
        for d in &h.dependent_on {
            self.header_resource(&d.to_urn(), "Model.DependentOn")?;
        }
        for s in &h.supersedes {
            self.header_resource(&s.to_urn(), "Model.Supersedes")?;
        }
        // Prefixes resolved at `start_document`; the schema may not know them.
        let prefixes: Vec<String> = self
            .extra_prefixes
            .iter()
            .map(|&i| self.ns.prefix_at(i).to_owned())
            .collect();
        for (p, prefix) in h.extra.iter().zip(&prefixes) {
            match &p.value {
                HeaderValue::Text(v) => self.header_prop_text(prefix, &p.local, v)?,
                HeaderValue::Resource(v) => self.header_prop_resource(prefix, &p.local, v)?,
            }
        }
        Ok(())
    }

    /// Write one `dm:preconditions` / `dm:reverseDifferences` / `dm:forwardDifferences`
    /// statement set.
    fn statements(&mut self, local: &str, set: &[Description]) -> Result<()> {
        if set.is_empty() {
            return Ok(());
        }
        let dm = self.dm();
        self.indent(2)?;
        writeln!(self.out, "<{dm}:{local} rdf:parseType=\"Statements\">").map_err(Error::Io)?;
        for d in set {
            let name = match &d.class {
                Some(q) => self.qualified(&q.ns, &q.local),
                None => "rdf:Description".to_owned(),
            };
            self.indent(3)?;
            // As for objects: an absolute-IRI identifier has no `rdf:ID` form.
            if d.introduces && d.subject.form_in_xml() != crate::xml::IdentifierForm::Iri {
                write!(self.out, "<{name} rdf:ID=\"").map_err(Error::Io)?;
                self.escape_attr(&d.subject.to_rdf_id())?;
            } else {
                write!(self.out, "<{name} rdf:about=\"").map_err(Error::Io)?;
                self.escape_attr(&d.subject.to_rdf_reference())?;
            }
            if d.statements.is_empty() {
                self.out.write_all(b"\"/>\n")?;
                continue;
            }
            self.out.write_all(b"\">\n")?;
            self.properties(&d.statements, 4)?;
            self.indent(3)?;
            writeln!(self.out, "</{name}>").map_err(Error::Io)?;
        }
        self.indent(2)?;
        writeln!(self.out, "</{dm}:{local}>").map_err(Error::Io)
    }

    fn properties(&mut self, statements: &[Statement], depth: usize) -> Result<()> {
        for s in statements {
            let name = self.qualified(&s.ns, &s.name);
            self.indent(depth)?;
            match &s.value {
                StatementValue::Resource(iri) => {
                    write!(self.out, "<{name} rdf:resource=\"").map_err(Error::Io)?;
                    self.escape_attr(iri)?;
                    self.out.write_all(b"\"/>\n")?;
                }
                StatementValue::Literal(text) => {
                    write!(self.out, "<{name}>").map_err(Error::Io)?;
                    self.escape_text(text)?;
                    writeln!(self.out, "</{name}>").map_err(Error::Io)?;
                }
                StatementValue::Compound(fields) if fields.is_empty() => {
                    writeln!(self.out, "<{name} rdf:parseType=\"Resource\"/>")
                        .map_err(Error::Io)?;
                }
                StatementValue::Compound(fields) => {
                    writeln!(self.out, "<{name} rdf:parseType=\"Resource\">").map_err(Error::Io)?;
                    self.properties(fields, depth + 1)?;
                    self.indent(depth)?;
                    writeln!(self.out, "</{name}>").map_err(Error::Io)?;
                }
            }
        }
        Ok(())
    }

    /// `prefix:local`, for a namespace bound before the root was written.
    fn qualified(&self, ns: &str, local: &str) -> String {
        format!("{}:{local}", self.ns.prefix_of_iri(ns).unwrap_or("ns"))
    }

    fn header_text(&mut self, value: Option<&str>, local: &str) -> Result<()> {
        let Some(v) = value else { return Ok(()) };
        let md = self.md();
        self.header_prop_text(&md, local, v)
    }

    fn header_resource(&mut self, value: &str, local: &str) -> Result<()> {
        let md = self.md();
        self.header_prop_resource(&md, local, value)
    }

    fn header_prop_text(&mut self, prefix: &str, local: &str, value: &str) -> Result<()> {
        self.indent(2)?;
        write!(self.out, "<{prefix}:{local}>").map_err(Error::Io)?;
        self.escape_text(value)?;
        writeln!(self.out, "</{prefix}:{local}>").map_err(Error::Io)?;
        Ok(())
    }

    fn header_prop_resource(&mut self, prefix: &str, local: &str, value: &str) -> Result<()> {
        self.indent(2)?;
        write!(self.out, "<{prefix}:{local} rdf:resource=\"").map_err(Error::Io)?;
        self.escape_attr(value)?;
        self.out.write_all(b"\"/>\n")?;
        Ok(())
    }

    /// Write one object element.
    ///
    /// Fields are destructured so prefixes can be borrowed while the sink is mutable,
    /// avoiding an allocation per attribute.
    fn object(
        &mut self,
        obj: &Object,
        introduces: Option<bool>,
        options: &WriteOptions,
    ) -> Result<()> {
        let Writer {
            out,
            schema,
            pretty,
            ns,
            ..
        } = self;
        let pretty = *pretty;
        let all_attrs = schema.class(obj.class()).all_attrs;
        let class = schema.class(element_class(schema, obj, obj.class(), options.profiles));
        let prefix = ns.prefix(class.ns);

        indent(out, pretty, 1)?;
        write!(out, "<{}:{}", prefix, class.name).map_err(Error::Io)?;
        // An absolute-IRI identifier has no `rdf:ID` (`NCName`) form: use `rdf:about`.
        let mrid = obj.mrid();
        match (
            match (options.id_style, introduces) {
                (IdStyle::Auto, Some(true)) => IdStyle::RdfId,
                (IdStyle::Auto, Some(false)) => IdStyle::RdfAbout,
                _ => resolve_id_style(options, class),
            },
            mrid.form_in_xml() == crate::xml::IdentifierForm::Iri,
        ) {
            (_, true) | (IdStyle::RdfAbout, false) => {
                out.write_all(b" rdf:about=\"")?;
                escape_attr(out, &mrid.to_rdf_reference())?;
            }
            // `Auto` is resolved above; anything left is the explicit `rdf:ID` form.
            _ => {
                out.write_all(b" rdf:ID=\"")?;
                escape_attr(out, &mrid.to_rdf_id())?;
            }
        }
        // Iterate the object's slots, not the class's attributes: far fewer.
        if !object_has_content_in(schema, obj, options.profiles) {
            out.write_all(b"\"/>\n")?;
            return Ok(());
        }
        out.write_all(b"\">\n")?;

        // Schema order, from the object's own class rather than the element's (an SSH
        // file writes `<cim:Equipment>` for an `ACLineSegment`).
        for attr_id in all_attrs {
            let def = schema.attr(*attr_id);
            let attr_prefix = ns.prefix(def.ns);
            let prim = lexical_primitive(schema, def.kind);
            for slot in obj.get_all(*attr_id) {
                if !slot_belongs_to(schema, slot, options.profiles) {
                    continue;
                }
                property(
                    out,
                    schema,
                    ns,
                    pretty,
                    attr_prefix,
                    def.name,
                    &slot.value,
                    prim,
                    2,
                )?;
            }
        }

        indent(out, pretty, 1)?;
        writeln!(out, "</{}:{}>", prefix, class.name).map_err(Error::Io)?;
        Ok(())
    }

    fn indent(&mut self, level: usize) -> Result<()> {
        indent(&mut self.out, self.pretty, level)
    }

    fn escape_text(&mut self, s: &str) -> Result<()> {
        escape_text(&mut self.out, s)
    }

    fn escape_attr(&mut self, s: &str) -> Result<()> {
        escape_attr(&mut self.out, s)
    }
}

/// Write one property element, recursing into compounds.
///
/// `prim` is the primitive the schema gives the attribute, which decides the lexical
/// form: `Decimal` has no exponent notation, `Float` does.
#[allow(clippy::too_many_arguments)]
fn property<W: Write>(
    out: &mut W,
    schema: &'static Schema,
    ns: &Namespaces,
    pretty: bool,
    prefix: &str,
    name: &str,
    value: &Value,
    prim: Primitive,
    depth: usize,
) -> Result<()> {
    indent(out, pretty, depth)?;
    match value {
        Value::Reference(m) => {
            write!(out, "<{prefix}:{name} rdf:resource=\"").map_err(Error::Io)?;
            escape_attr(out, &m.to_rdf_reference())?;
            out.write_all(b"\"/>\n")?;
        }
        Value::Enum(e) => {
            let ev = schema.enum_value(*e);
            write!(out, "<{prefix}:{name} rdf:resource=\"").map_err(Error::Io)?;
            escape_attr(out, schema.namespace(ev.ns).iri)?;
            escape_attr(out, ev.name)?;
            out.write_all(b"\"/>\n")?;
        }
        // A compound is written inline as a blank node (`rdf:parseType="Resource"`).
        Value::Compound(c) => {
            if c.is_empty() {
                writeln!(out, "<{prefix}:{name} rdf:parseType=\"Resource\"/>")
                    .map_err(Error::Io)?;
                return Ok(());
            }
            writeln!(out, "<{prefix}:{name} rdf:parseType=\"Resource\">").map_err(Error::Io)?;
            for (attr, v) in c.values() {
                let def = schema.attr(*attr);
                property(
                    out,
                    schema,
                    ns,
                    pretty,
                    ns.prefix(def.ns),
                    def.name,
                    v,
                    lexical_primitive(schema, def.kind),
                    depth + 1,
                )?;
            }
            indent(out, pretty, depth)?;
            writeln!(out, "</{prefix}:{name}>").map_err(Error::Io)?;
        }
        other => {
            write!(out, "<{prefix}:{name}>").map_err(Error::Io)?;
            if let Some(text) = other.to_lexical_as(prim) {
                escape_text(out, &text)?;
            }
            writeln!(out, "</{prefix}:{name}>").map_err(Error::Io)?;
        }
    }
    Ok(())
}

fn indent<W: Write>(out: &mut W, pretty: bool, level: usize) -> Result<()> {
    if pretty {
        for _ in 0..level {
            out.write_all(b"  ")?;
        }
    }
    Ok(())
}

/// Escape a value for element content.
///
/// Escapes `&`, `<` and `>` (so `]]>` cannot occur); quotes are left alone. CR is escaped
/// numerically, since parsers normalize a literal CR to LF.
fn escape_text<W: Write>(out: &mut W, s: &str) -> Result<()> {
    escape(out, s, |b| match b {
        b'&' => Some(b"&amp;".as_slice()),
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'\r' => Some(b"&#13;"),
        _ => None,
    })
}

/// Escape a value for a double-quoted attribute.
///
/// Tab, LF and CR are escaped numerically too, since attribute-value normalization would
/// turn them into spaces.
fn escape_attr<W: Write>(out: &mut W, s: &str) -> Result<()> {
    escape(out, s, |b| match b {
        b'&' => Some(b"&amp;".as_slice()),
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'"' => Some(b"&quot;"),
        b'\t' => Some(b"&#9;"),
        b'\n' => Some(b"&#10;"),
        b'\r' => Some(b"&#13;"),
        _ => None,
    })
}

/// Copy `s`, replacing the bytes `rep` names, and dropping what XML cannot represent.
///
/// Replaced bytes are all ASCII, so multi-byte characters are untouched. Characters
/// outside XML 1.0's `Char` (most of C0) have no representation even as a reference, so
/// they are dropped; [`Rule::IllegalXmlCharacter`] reports them on read and in validation.
///
/// [`Rule::IllegalXmlCharacter`]: crate::Rule::IllegalXmlCharacter
fn escape<W: Write>(out: &mut W, s: &str, rep: fn(u8) -> Option<&'static [u8]>) -> Result<()> {
    // One byte test per byte on the common path, and no allocation unless it fires.
    let cleaned = crate::xml::strip_illegal(s);
    let bytes = cleaned.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let Some(r) = rep(b) else { continue };
        out.write_all(&bytes[start..i])?;
        out.write_all(r)?;
        start = i + 1;
    }
    out.write_all(&bytes[start..])?;
    Ok(())
}

/// The primitive an attribute's values are written as.
///
/// A datatype such as `Money` serializes as the primitive it wraps; enumerations,
/// references and compounds never reach the text path, so `String` stands in.
fn lexical_primitive(schema: &Schema, kind: AttrKind) -> Primitive {
    match kind {
        AttrKind::Primitive(p) => p,
        AttrKind::Datatype(d) => schema.datatype(d).value,
        _ => Primitive::String,
    }
}

/// A prefix to suggest for a namespace the schema does not know, derived from its IRI.
///
/// `http://example.com/vendor#` yields `vendor`; anything unusable yields `ns`, which
/// [`Namespaces::bind`] then makes unique.
fn suggest_prefix(iri: &str) -> &str {
    let trimmed = iri.trim_end_matches(['#', '/']);
    let last = trimmed.rsplit(['#', '/', ':']).next().unwrap_or_default();
    let usable = !last.is_empty()
        && last.starts_with(|c: char| c.is_ascii_alphabetic())
        && last
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if usable { last } else { "ns" }
}

/// The class an object is written as in a file serving `profiles`.
///
/// Its own, where the profiles introduce it. Otherwise the most specific class (its own or an
/// ancestor) that they declare and whose mandatory attributes the model supplies: an SSH file thus
/// writes `<cim:Equipment rdf:about="…">` for an `ACLineSegment`, which SSH does not
/// declare and whose shapes it would fail. Falls back to the object's own class.
pub fn element_class(
    schema: &Schema,
    obj: &Object,
    class: ClassId,
    profiles: ProfileMask,
) -> ClassId {
    // Writing everything into one document imposes no profile, so the real class stands; in
    // the file that introduces the object, a base class would lose its type.
    if profiles == 0 || schema.class(class).defined_in & profiles != 0 {
        return class;
    }
    let declared = |c: ClassId| {
        let d = schema.class(c);
        d.concrete && !d.compound && d.profiles & profiles != 0
    };
    // Mandatory attributes must be supplied by the *model* (`obj.has(a)`), not by this
    // file: published SSH files omit the mandatory `IdentifiedObject.mRID`, so the
    // stricter rule would reject every candidate.
    let complete = |c: ClassId| {
        schema.class(c).all_attrs.iter().all(|&a| {
            let def = schema.attr(a);
            !(def.mult.is_required() && def.used_in & profiles != 0) || obj.has(a)
        })
    };
    std::iter::once(class)
        .chain(schema.class(class).ancestors.iter().copied())
        .find(|&c| declared(c) && complete(c))
        .unwrap_or(class)
}

/// The header a document gets when the caller supplies none.
///
/// Adjust it (modelling authority set, scenario time, ...) and pass it back through
/// [`WriteOptions::with_header`].
///
/// Declares exactly the profiles being written: the mask when one is given, otherwise
/// every profile the data covers. The identifier is an RFC 4122 v5 UUID over the vintage,
/// those profiles and the model's content identifier. `Model.created` is left out, since
/// this crate reads no clock.
pub fn derive_header(dataset: &Dataset, profiles: ProfileMask) -> ModelHeader {
    derive_header_with(
        dataset.schema(),
        if profiles == 0 {
            dataset.profiles()
        } else {
            profiles
        },
        &dataset.content_id(),
    )
}

/// The same, from an already-computed content identifier.
///
/// `Dataset::content_id` walks the whole model, so a multi-file export computes it once.
pub(crate) fn derive_header_with(
    schema: &'static Schema,
    covered: ProfileMask,
    content: &Mrid,
) -> ModelHeader {
    let iris: Vec<String> = schema
        .profiles
        .iter()
        .enumerate()
        .filter(|(i, _)| covered & (1u64 << i) != 0)
        .map(|(_, p)| p.version_iri.to_owned())
        .collect();

    let mut name = format!("{}\u{1e}", schema.vintage);
    for iri in &iris {
        name.push_str(iri);
        name.push('\u{1e}');
    }
    name.push_str(&content.to_string());

    ModelHeader {
        kind: ModelKind::Full,
        id: Some(Mrid::new_v5(&Dataset::DERIVED_NS, name.as_bytes())),
        profiles: iris,
        version: Some("1".to_owned()),
        ..Default::default()
    }
}

/// How an object of `class` is identified in a file serving `options.profiles`.
///
/// Exposed so tooling can predict the output without rendering it.
pub fn id_style_for(schema: &Schema, class: ClassId, profiles: ProfileMask) -> IdStyle {
    resolve_id_style(
        &WriteOptions {
            profiles,
            ..Default::default()
        },
        schema.class(class),
    )
}

fn resolve_id_style(options: &WriteOptions, class: &ClassDef) -> IdStyle {
    match options.id_style {
        IdStyle::Auto => {
            // Writing everything into one document makes that document the definition.
            if options.profiles == 0 || class.defined_in & options.profiles != 0 {
                IdStyle::RdfId
            } else if class.profiles & options.profiles == 0 {
                // No profile this file serves mentions the class (an under-declaring
                // header), so this file must introduce it.
                IdStyle::RdfId
            } else {
                IdStyle::RdfAbout
            }
        }
        forced => forced,
    }
}

/// Classes that a profile may contain, for callers building per-profile exports.
pub fn classes_in_profile(
    schema: &Schema,
    profile: ProfileId,
) -> impl Iterator<Item = ClassId> + '_ {
    let mask = profile.mask();
    schema
        .classes
        .iter()
        .enumerate()
        .filter(move |(_, c)| c.concrete && !c.compound && c.profiles & mask != 0)
        .map(|(i, _)| ClassId(i as u16))
}
