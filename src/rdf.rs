//! Standard RDF output: the profile-enriched graph, in N-Triples or Turtle.
//!
//! CIM/XML looks like RDF/XML and is not: `rdf:parseType="Statements"` is not RDF syntax,
//! `rdf:ID="_<uuid>"` denotes `urn:uuid:<uuid>` rather than a document fragment, and
//! **no datatype information is exchanged** (every value is element text). This module
//! writes ordinary RDF with every literal typed as the profile assigns, so the graph can
//! be loaded by any RDF toolchain and validated against ENTSO-E's SHACL shapes.
//!
// An example has to name a vintage, and a vintage is a feature. See `Dataset::view`.
#![cfg_attr(
    feature = "cgmes3",
    doc = r#"
```no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;
use cim_kit::rdf::{RdfOptions, Syntax};

# fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let ds = Dataset::load(SCHEMA, ["model_EQ.xml", "model_SSH.xml"])?;
let out = std::fs::File::create("model.ttl")?;
cim_kit::rdf::write(&ds, out, &RdfOptions::new(Syntax::Turtle))?;
# Ok(())
# }
```
"#
)]
//!
//! # The mapping
//!
//! | CIM | RDF |
//! |---|---|
//! | object with a UUID identifier | IRI `urn:uuid:<uuid>` (IEC 61970-552 §identification) |
//! | object identified by another absolute IRI | that IRI |
//! | object with any other identifier | blank node, or an IRI under [`RdfOptions::base`] |
//! | class | `rdf:type <namespace><ClassName>` |
//! | attribute | predicate `<namespace><Class.attr>` |
//! | primitive value | literal typed by [`Primitive::xsd_datatype`] |
//! | CIM datatype (`Resistance`, …) | literal of the primitive it serializes as |
//! | enumeration | IRI `<namespace><Enum.literal>` |
//! | association | IRI of the target object |
//! | compound (`rdf:parseType="Resource"`) | blank node, typed, with its fields |
//! | `md:FullModel` header | a resource with its `md:Model.*` properties |
//!
//! # What this is not
//!
//! Not an RDF store and not a SHACL engine: it writes a graph. This crate's own structural
//! checks are in [`validate`](mod@crate::validate).

use std::io::Write;

use crate::dataset::Dataset;
use crate::error::{Error, Result};
use crate::header::{HeaderValue, MD_NS, ModelHeader};
use crate::mrid::Mrid;
use crate::object::{Compound, Object};
use crate::schema::{AttrId, AttrKind, ClassId, Primitive, ProfileMask, Schema};
use crate::value::Value;

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema#";
/// `rdf:type` as a constant, not a per-triple `format!` of `RDF_NS` (hot path).
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// Which RDF syntax to write.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[non_exhaustive]
pub enum Syntax {
    /// One triple per line, no prefixes; every RDF tool reads it.
    #[default]
    NTriples,
    /// Prefixed and grouped by subject. The same graph, for a person to read.
    Turtle,
}

/// Options controlling RDF output.
#[derive(Clone, Debug)]
pub struct RdfOptions {
    pub syntax: Syntax,
    /// Write only values belonging to these profiles; zero means "everything".
    ///
    /// Filtering follows the CIM/XML writer ([`Schema::effective_profiles`]), so one
    /// profile's graph holds exactly what that profile's export would.
    pub profiles: ProfileMask,
    /// Emit `rdf:type` for every object and compound.
    ///
    /// On by default: SHACL shapes select targets by `sh:targetClass`.
    pub types: bool,
    /// Emit the loaded files' `md:FullModel` headers as resources.
    ///
    /// Restricted by [`RdfOptions::profiles`]: only headers of files that serve them.
    pub headers: bool,
    /// Base IRI for identifiers that are neither UUIDs nor absolute IRIs.
    ///
    /// A non-conforming identifier
    /// ([`Rule::NonConformingMrid`](crate::Rule::NonConformingMrid)) has no `urn:uuid:`
    /// form. With a base it becomes `{base}{identifier}`; without one, a stable **blank
    /// node**, which keeps the joins but gives no global name.
    pub base: Option<String>,
}

impl Default for RdfOptions {
    fn default() -> Self {
        RdfOptions {
            syntax: Syntax::default(),
            profiles: 0,
            types: true,
            headers: true,
            base: None,
        }
    }
}

impl RdfOptions {
    pub fn new(syntax: Syntax) -> RdfOptions {
        RdfOptions {
            syntax,
            ..Default::default()
        }
    }

    /// Restrict output to a set of profiles.
    pub fn profiles(mut self, profiles: ProfileMask) -> Self {
        self.profiles = profiles;
        self
    }

    /// Name non-conforming identifiers under `base` instead of emitting blank nodes.
    pub fn with_base(mut self, base: impl Into<String>) -> Self {
        self.base = Some(base.into());
        self
    }
}

/// Write `dataset` as RDF.
pub fn write<W: Write>(dataset: &Dataset, out: W, options: &RdfOptions) -> Result<()> {
    let schema = dataset.schema();
    let mut w = RdfWriter {
        out,
        schema,
        options,
        prefixes: turtle_prefixes(schema),
        blank: 0,
        subject_open: false,
    };
    w.prologue()?;
    if options.headers {
        for h in dataset.headers() {
            if header_serves(schema, h, options.profiles) {
                w.header(h)?;
            }
        }
    }
    // Load order: deterministic, and RDF defines no order to sort into.
    for (_, obj) in dataset.iter() {
        w.object(obj)?;
    }
    w.close_subject()?;
    w.out.flush()?;
    Ok(())
}

/// Write `dataset` as RDF into a string.
pub fn to_string(dataset: &Dataset, options: &RdfOptions) -> Result<String> {
    let mut buf = Vec::new();
    write(dataset, &mut buf, options)?;
    String::from_utf8(buf).map_err(|e| Error::not_cim(e.to_string()))
}

/// Whether a file's header belongs in a graph restricted to `profiles`.
///
/// It does when it declares a profile the export serves; a zero mask admits every header.
fn header_serves(schema: &Schema, header: &ModelHeader, profiles: ProfileMask) -> bool {
    profiles == 0
        || header
            .profiles
            .iter()
            .filter_map(|iri| schema.profile_by_iri(iri))
            .any(|p| p.mask() & profiles != 0)
}

/// Whether an export restricted to `profiles` would describe any object at all.
///
/// Distinguishes "profile absent from the model" from "profile conforms". Headers do not
/// count: a file may declare a profile it carries no data for.
pub fn has_content(dataset: &Dataset, profiles: ProfileMask) -> bool {
    let schema = dataset.schema();
    dataset
        .iter()
        .any(|(_, o)| crate::writer::object_in_profiles(schema, o, profiles))
}

/// One of the three things a triple's object can be.
enum Term<'a> {
    Iri(String),
    Blank(String),
    /// Lexical form and datatype IRI; an empty datatype means a plain string literal.
    Literal(String, &'a str),
}

struct RdfWriter<'a, W: Write> {
    out: W,
    schema: &'static Schema,
    options: &'a RdfOptions,
    /// Prefix to abbreviate each schema namespace with, or `None` where abbreviating it
    /// would be wrong. Resolved once, for the reason [`turtle_prefixes`] explains.
    prefixes: Vec<Option<&'static str>>,
    /// Counter for the blank nodes compounds need.
    blank: u64,
    /// Turtle groups triples by subject, so a subject stays open until the next one.
    subject_open: bool,
}

/// Which of a schema's namespaces may be abbreviated in Turtle, and under what name.
///
/// A `@prefix` bound to two namespaces silently changes meaning, so a namespace whose
/// prefix is already taken (`rdf`, `xsd`, `md`, or another schema namespace) is written
/// as full IRIs instead.
fn turtle_prefixes(schema: &Schema) -> Vec<Option<&'static str>> {
    const RESERVED: [&str; 3] = ["rdf", "xsd", "md"];
    let mut out: Vec<Option<&'static str>> = Vec::with_capacity(schema.namespaces.len());
    for (i, ns) in schema.namespaces.iter().enumerate() {
        // This writer's own vocabularies keep their canonical prefixes.
        if matches!(ns.iri, RDF_NS | MD_NS) {
            out.push(None);
            continue;
        }
        let clashes = RESERVED.contains(&ns.prefix)
            || schema.namespaces[..i]
                .iter()
                .any(|earlier| earlier.prefix == ns.prefix && earlier.iri != ns.iri);
        out.push((!clashes).then_some(ns.prefix));
    }
    out
}

impl<W: Write> RdfWriter<'_, W> {
    fn turtle(&self) -> bool {
        self.options.syntax == Syntax::Turtle
    }

    /// Turtle's prefix declarations. N-Triples has none and needs none.
    fn prologue(&mut self) -> Result<()> {
        if !self.turtle() {
            return Ok(());
        }
        writeln!(self.out, "@prefix rdf: <{RDF_NS}> .").map_err(Error::Io)?;
        writeln!(self.out, "@prefix xsd: <{XSD_NS}> .").map_err(Error::Io)?;
        writeln!(self.out, "@prefix md: <{MD_NS}> .").map_err(Error::Io)?;
        // Exactly the namespaces `write_abbreviated` will use.
        for (ns, prefix) in self.schema.namespaces.iter().zip(&self.prefixes) {
            let Some(prefix) = prefix else { continue };
            writeln!(self.out, "@prefix {}: <{}> .", prefix, ns.iri).map_err(Error::Io)?;
        }
        self.out.write_all(b"\n")?;
        Ok(())
    }

    // -- header ------------------------------------------------------------

    fn header(&mut self, h: &ModelHeader) -> Result<()> {
        let Some(id) = h.id.as_ref() else {
            // A header with no identifier has no subject to hang its properties on.
            return Ok(());
        };
        let subject = self.term_for(id);
        self.close_subject()?;
        if self.options.types {
            let kind = match h.kind {
                crate::header::ModelKind::Full => "FullModel",
                crate::header::ModelKind::Difference => "DifferenceModel",
            };
            let ty = Term::Iri(format!("{MD_NS}{kind}"));
            self.triple(&subject, RDF_TYPE, &ty)?;
        }
        for (local, value) in [
            ("Model.created", h.created.as_deref()),
            ("Model.scenarioTime", h.scenario_time.as_deref()),
            ("Model.description", h.description.as_deref()),
            ("Model.version", h.version.as_deref()),
            (
                "Model.modelingAuthoritySet",
                h.modeling_authority_set.as_deref(),
            ),
        ] {
            if let Some(v) = value {
                let term = self.header_literal(local, v);
                self.triple(&subject, &format!("{MD_NS}{local}"), &term)?;
            }
        }
        for p in &h.profiles {
            let term = self.header_literal("Model.profile", p);
            self.triple(&subject, &format!("{MD_NS}Model.profile"), &term)?;
        }
        for (local, ids) in [
            ("Model.DependentOn", &h.dependent_on),
            ("Model.Supersedes", &h.supersedes),
        ] {
            for m in ids {
                let target = self.term_for(m);
                self.triple(&subject, &format!("{MD_NS}{local}"), &target)?;
            }
        }
        for p in &h.extra {
            let term = match &p.value {
                HeaderValue::Text(v) => Term::Literal(v.clone(), ""),
                HeaderValue::Resource(v) => Term::Iri(v.clone()),
            };
            self.triple(&subject, &format!("{}{}", p.ns, p.local), &term)?;
        }
        self.close_subject()
    }

    /// Type a header value from the header profile's own vocabulary.
    ///
    /// The header is a profile too (CGMES 3.0's Header AP RDFS): `md:Model.created` is a
    /// `DateTime`, `md:Model.version` an `Integer`, and the header shapes check this.
    fn header_literal(&self, local: &str, text: &str) -> Term<'static> {
        let prim = self
            .schema
            .find_attr(MD_NS, local)
            .map(|a| match self.schema.attr(a).kind {
                AttrKind::Primitive(p) => p,
                AttrKind::Datatype(d) => self.schema.datatype(d).value,
                _ => Primitive::String,
            })
            .unwrap_or(Primitive::String);
        Term::Literal(text.to_owned(), prim.xsd_datatype())
    }

    // -- objects -----------------------------------------------------------

    fn object(&mut self, obj: &Object) -> Result<()> {
        let profiles = self.options.profiles;
        let keep = |s: &crate::object::Slot| {
            profiles == 0 || self.schema.effective_profiles(s.attr, s.profiles) & profiles != 0
        };
        if !crate::writer::object_in_profiles(self.schema, obj, profiles) {
            return Ok(());
        }

        let subject = self.term_for(obj.mrid());
        self.close_subject()?;

        if self.options.types {
            // The CIM/XML writer's element class: SSH types an `ACLineSegment` as
            // `cim:Equipment`.
            let class = crate::writer::element_class(self.schema, obj, obj.class(), profiles);
            let ty = Term::Iri(self.class_iri(class));
            self.triple(&subject, RDF_TYPE, &ty)?;
        }
        for slot in obj.slots() {
            if !keep(slot) {
                continue;
            }
            self.property(&subject, slot.attr, &slot.value)?;
        }
        self.close_subject()
    }

    /// Emit one attribute occurrence, recursing into compounds.
    fn property(&mut self, subject: &Term<'_>, attr: AttrId, value: &Value) -> Result<()> {
        let def = self.schema.attr(attr);
        let predicate = format!("{}{}", self.schema.namespace(def.ns).iri, def.name);

        // A compound is a blank node, written after the property pointing at it, so the
        // open subject is closed first.
        if let Value::Compound(c) = value {
            self.blank += 1;
            let node = Term::Blank(format!("_:c{}", self.blank));
            self.triple(subject, &predicate, &node)?;
            self.close_subject()?;
            self.compound(&node, c)?;
            self.close_subject()?;
            return Ok(());
        }

        let term = self.term_for_value(def.kind, value);
        self.triple(subject, &predicate, &term)
    }

    fn compound(&mut self, subject: &Term<'_>, c: &Compound) -> Result<()> {
        if self.options.types {
            let ty = Term::Iri(self.class_iri(c.class()));
            self.triple(subject, RDF_TYPE, &ty)?;
        }
        for (attr, v) in c.values() {
            self.property(subject, *attr, v)?;
        }
        Ok(())
    }

    // -- terms -------------------------------------------------------------

    fn class_iri(&self, class: ClassId) -> String {
        let def = self.schema.class(class);
        format!("{}{}", self.schema.namespace(def.ns).iri, def.name)
    }

    /// The subject or object term denoting `mrid`.
    fn term_for(&self, mrid: &Mrid) -> Term<'static> {
        if mrid.is_uuid() {
            return Term::Iri(mrid.to_urn());
        }
        // An absolute IRI is a global name already.
        if mrid.form_in_xml() == crate::xml::IdentifierForm::Iri {
            return Term::Iri(mrid.canonical());
        }
        match &self.options.base {
            Some(base) => Term::Iri(format!("{base}{}", mrid.canonical())),
            None => Term::Blank(blank_label(&mrid.canonical())),
        }
    }

    fn term_for_value(&self, kind: AttrKind, value: &Value) -> Term<'static> {
        // The declared kind decides the datatype, the stored value the lexical form.
        match (kind, value) {
            (_, Value::Reference(m)) => self.term_for(m),
            (_, Value::Enum(e)) => {
                let ev = self.schema.enum_value(*e);
                Term::Iri(format!("{}{}", self.schema.namespace(ev.ns).iri, ev.name))
            }
            (AttrKind::Primitive(p), _) => self.literal(p, value),
            (AttrKind::Datatype(dt), _) => self.literal(self.schema.datatype(dt).value, value),
            // Compounds are handled before this point; anything else left here is a
            // malformed value kept as text.
            _ => self.literal(Primitive::String, value),
        }
    }

    fn literal(&self, declared: Primitive, value: &Value) -> Term<'static> {
        // A value that does not fit the declared type (reported by `validate`) is typed
        // as what it actually is.
        let effective = if value.fits(declared) {
            declared
        } else {
            match value {
                Value::Boolean(_) => Primitive::Boolean,
                Value::Integer(_) => Primitive::Integer,
                Value::Float(_) => Primitive::Float,
                _ => Primitive::String,
            }
        };
        let lexical = value.to_lexical_as(effective).unwrap_or_default();
        Term::Literal(lexical, effective.xsd_datatype())
    }

    // -- syntax ------------------------------------------------------------

    fn triple(&mut self, subject: &Term<'_>, predicate: &str, object: &Term<'_>) -> Result<()> {
        if self.turtle() {
            if self.subject_open {
                self.out.write_all(b" ;\n    ")?;
            } else {
                self.write_term(subject)?;
                self.out.write_all(b"\n    ")?;
                self.subject_open = true;
            }
            // `a` is Turtle's keyword for rdf:type.
            if predicate == RDF_TYPE {
                self.out.write_all(b"a")?;
            } else {
                self.write_abbreviated(predicate)?;
            }
            self.out.write_all(b" ")?;
            self.write_term(object)?;
            return Ok(());
        }
        self.write_term(subject)?;
        self.out.write_all(b" ")?;
        self.write_iri(predicate)?;
        self.out.write_all(b" ")?;
        self.write_term(object)?;
        self.out.write_all(b" .\n")?;
        Ok(())
    }

    fn close_subject(&mut self) -> Result<()> {
        if self.subject_open {
            self.out.write_all(b" .\n")?;
            self.subject_open = false;
        }
        Ok(())
    }

    /// Write an IRI as a prefixed name where the schema knows its namespace.
    fn write_abbreviated(&mut self, iri: &str) -> Result<()> {
        if let Some((ns, local)) = split_iri(iri)
            && is_turtle_local_name(local)
            && let Some(prefix) = self.prefix_for(ns)
        {
            return write!(self.out, "{prefix}:{local}").map_err(Error::Io);
        }
        self.write_iri(iri)
    }

    fn prefix_for(&self, ns: &str) -> Option<&'static str> {
        match ns {
            RDF_NS => Some("rdf"),
            MD_NS => Some("md"),
            XSD_NS => Some("xsd"),
            _ => self
                .schema
                .namespaces
                .iter()
                .position(|n| n.iri == ns)
                .and_then(|i| self.prefixes[i]),
        }
    }

    fn write_term(&mut self, term: &Term<'_>) -> Result<()> {
        match term {
            Term::Iri(iri) if self.turtle() => self.write_abbreviated(iri),
            Term::Iri(iri) => self.write_iri(iri),
            Term::Blank(label) => self.out.write_all(label.as_bytes()).map_err(Error::Io),
            Term::Literal(lexical, datatype) => {
                self.out.write_all(b"\"")?;
                self.write_escaped_literal(lexical)?;
                self.out.write_all(b"\"")?;
                if datatype.is_empty() {
                    // RDF 1.1: a literal with no datatype *is* an `xsd:string`.
                    return Ok(());
                }
                if self.turtle()
                    && let Some(local) = datatype.strip_prefix(XSD_NS)
                {
                    return write!(self.out, "^^xsd:{local}").map_err(Error::Io);
                }
                self.out.write_all(b"^^")?;
                self.write_iri(datatype)
            }
        }
    }

    /// An IRI reference. The characters an IRIREF may not contain are escaped numerically
    /// rather than dropped, so a non-conforming value cannot break the syntax.
    fn write_iri(&mut self, iri: &str) -> Result<()> {
        self.out.write_all(b"<")?;
        for c in iri.chars() {
            match c {
                '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\' => {
                    write!(self.out, "\\u{:04X}", c as u32).map_err(Error::Io)?
                }
                c if (c as u32) <= 0x20 => {
                    write!(self.out, "\\u{:04X}", c as u32).map_err(Error::Io)?
                }
                c => {
                    let mut b = [0u8; 4];
                    self.out.write_all(c.encode_utf8(&mut b).as_bytes())?;
                }
            }
        }
        self.out.write_all(b">")?;
        Ok(())
    }

    fn write_escaped_literal(&mut self, s: &str) -> Result<()> {
        let bytes = s.as_bytes();
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            let rep: &[u8] = match b {
                b'\\' => b"\\\\",
                b'"' => b"\\\"",
                b'\n' => b"\\n",
                b'\r' => b"\\r",
                b'\t' => b"\\t",
                _ => continue,
            };
            self.out.write_all(&bytes[start..i])?;
            self.out.write_all(rep)?;
            start = i + 1;
        }
        self.out.write_all(&bytes[start..])?;
        Ok(())
    }
}

/// Split an IRI into `(namespace, local name)` at its last `#` or `/`.
fn split_iri(iri: &str) -> Option<(&str, &str)> {
    let at = iri.rfind(['#', '/'])?;
    Some((&iri[..=at], &iri[at + 1..]))
}

/// Whether `local` can be written after a Turtle prefix without escaping.
///
/// Deliberately narrower than Turtle's `PN_LOCAL`: CIM's property names are
/// `Class.attribute`, so an interior dot must be allowed, but a trailing one would end the
/// statement instead.
fn is_turtle_local_name(local: &str) -> bool {
    !local.is_empty()
        && !local.ends_with('.')
        && local.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// A stable blank-node label for a non-conforming identifier.
///
/// Stable, not merely unique, so every reference to the object joins.
fn blank_label(id: &str) -> String {
    let plain = !id.is_empty()
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if plain {
        return format!("_:id{id}");
    }
    let mut out = String::with_capacity(id.len() * 2 + 4);
    out.push_str("_:x");
    for b in id.bytes() {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0xf) as u32, 16).unwrap_or('0'));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_labels_are_stable_and_syntactically_valid() {
        // The same identifier must always give the same label, or references stop joining.
        let id = "c1d5c14b8f8011e08e4d00247eb1f55e";
        assert_eq!(blank_label(id), blank_label(id));
        assert_eq!(blank_label(id), format!("_:id{id}"));
        // Anything that is not a plain name is hex-encoded rather than passed through.
        for weird in ["a b", "é", "_lead", "-lead", ""] {
            let label = blank_label(weird);
            assert!(label.starts_with("_:"), "{weird:?} -> {label}");
            assert!(
                label[2..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{weird:?} -> {label}"
            );
        }
    }

    #[test]
    fn cim_property_names_survive_turtle_abbreviation() {
        // `Class.attribute` is a valid Turtle local name because the dot is interior.
        assert!(is_turtle_local_name("ACLineSegment.r"));
        assert!(is_turtle_local_name("IdentifiedObject.mRID"));
        assert!(is_turtle_local_name("PhaseCode.ABC"));
        // A trailing dot would end the statement.
        assert!(!is_turtle_local_name("Trailing."));
        assert!(!is_turtle_local_name("9leading"));
        assert!(!is_turtle_local_name(""));
    }

    #[test]
    fn iris_split_at_the_last_separator() {
        assert_eq!(
            split_iri("http://iec.ch/TC57/CIM100#ACLineSegment.r"),
            Some(("http://iec.ch/TC57/CIM100#", "ACLineSegment.r"))
        );
        assert_eq!(split_iri("urn:uuid:abc"), None);
    }
}
