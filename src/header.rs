//! Model headers: `md:FullModel` and `dm:DifferenceModel` (IEC 61970-552).
//!
//! Every CIM/XML instance file starts with a header describing what the file contains,
//! which profiles it conforms to, and which other models it depends on. Assembling a
//! multi-file model correctly requires reading these, so headers are first-class here
//! rather than metadata to be skipped.

use crate::mrid::Mrid;
use crate::schema::{ProfileMask, Schema};

/// Namespace of the model description vocabulary.
pub const MD_NS: &str = "http://iec.ch/TC57/61970-552/ModelDescription/1#";
/// Namespace of the difference model vocabulary.
pub const DM_NS: &str = "http://iec.ch/TC57/61970-552/DifferenceModel/1#";

/// What kind of header a file carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ModelKind {
    /// `md:FullModel` — a complete model instance.
    #[default]
    Full,
    /// `dm:DifferenceModel` — a change set against a superseded model.
    Difference,
}

/// The header of one instance file.
#[derive(Clone, Debug, Default)]
pub struct ModelHeader {
    pub kind: ModelKind,
    /// Identifier of this model, written as `rdf:about="urn:uuid:..."`.
    pub id: Option<Mrid>,
    /// `md:Model.created`, in the file's lexical form.
    pub created: Option<String>,
    /// `md:Model.scenarioTime`.
    pub scenario_time: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub modeling_authority_set: Option<String>,
    /// `md:Model.profile`, repeatable: one file may serve several profiles, as CGMES 3.0
    /// does when Equipment, Operation and ShortCircuit share an instance file.
    pub profiles: Vec<String>,
    /// `md:Model.DependentOn` — models that must be loaded for this one to resolve.
    pub dependent_on: Vec<Mrid>,
    /// `md:Model.Supersedes` — models this one replaces.
    pub supersedes: Vec<Mrid>,
    /// Header properties outside the vocabulary above, preserved verbatim.
    ///
    /// CGMES 3.0 headers may carry W3C DCAT properties alongside `md:Model.*`, and
    /// producers add their own. Each keeps the prefix, namespace and value form it was
    /// read with, so a header round-trips through this crate unchanged rather than being
    /// flattened into `md:` element text.
    pub extra: Vec<HeaderProperty>,
    /// Name of the file this header came from, when read from disk or an archive.
    pub source: Option<String>,
}

/// A header property this crate does not model explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderProperty {
    /// Prefix as written in the source document, e.g. `dcat`.
    pub prefix: String,
    /// Namespace the prefix resolved to.
    pub ns: String,
    /// Local name, e.g. `Model.something`.
    pub local: String,
    pub value: HeaderValue,
}

/// Whether a header property was written as element text or as an `rdf:resource`.
///
/// The distinction matters: re-emitting a resource as text changes an IRI-valued property
/// into a literal, which no longer resolves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderValue {
    Text(String),
    Resource(String),
}

impl HeaderProperty {
    pub fn text(prefix: &str, ns: &str, local: &str, value: impl Into<String>) -> HeaderProperty {
        HeaderProperty {
            prefix: prefix.to_owned(),
            ns: ns.to_owned(),
            local: local.to_owned(),
            value: HeaderValue::Text(value.into()),
        }
    }

    pub fn resource(
        prefix: &str,
        ns: &str,
        local: &str,
        value: impl Into<String>,
    ) -> HeaderProperty {
        HeaderProperty {
            prefix: prefix.to_owned(),
            ns: ns.to_owned(),
            local: local.to_owned(),
            value: HeaderValue::Resource(value.into()),
        }
    }

    /// The value as text, whichever form it was written in.
    pub fn as_str(&self) -> &str {
        match &self.value {
            HeaderValue::Text(s) | HeaderValue::Resource(s) => s,
        }
    }
}

impl ModelHeader {
    pub fn new(kind: ModelKind) -> ModelHeader {
        ModelHeader {
            kind,
            ..Default::default()
        }
    }

    /// The declared profiles `schema` knows.
    pub fn profile_mask(&self, schema: &Schema) -> ProfileMask {
        self.profiles
            .iter()
            .filter_map(|iri| schema.profile_by_iri(iri))
            .fold(0, |acc, p| acc | p.mask())
    }

    /// Whether this header declares `profile_iri`, ignoring the version segment.
    pub fn declares_profile(&self, profile_iri: &str) -> bool {
        let stem = |s: &str| s.rsplit_once('/').map(|(a, _)| a).unwrap_or(s).to_owned();
        let want = stem(profile_iri);
        self.profiles
            .iter()
            .any(|p| p == profile_iri || stem(p) == want)
    }

    /// The short profile keyword, derived from the first declared profile IRI.
    ///
    /// For example `http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0` yields
    /// `CoreEquipment-EU`.
    pub fn primary_profile_name(&self) -> Option<&str> {
        let iri = self.profiles.first()?;
        let without_version = iri.rsplit_once('/').map(|(a, _)| a).unwrap_or(iri);
        without_version.rsplit('/').next()
    }
}

/// A difference model: what to retract from a model, then what to assert.
///
/// Each side is a list of [`Description`]s, which IEC 61970-552 writes with the elements of
/// an ordinary instance file. [`Dataset::difference_to`](crate::Dataset::difference_to)
/// computes one and [`Dataset::apply_difference`](crate::Dataset::apply_difference)
/// applies it; see [`diff`](mod@crate::diff).
#[derive(Clone, Debug, Default)]
pub struct DifferenceModel {
    pub header: ModelHeader,
    /// What must hold in the model before the change applies (`dm:preconditions`).
    pub preconditions: Vec<Description>,
    /// The previous state, to be retracted.
    pub reverse: Vec<Description>,
    /// The new state, to be asserted.
    pub forward: Vec<Description>,
}

/// What a difference model says about one object: one element of a statement set.
///
/// Kept unresolved (IRIs, raw text), because a difference may name objects and properties
/// the dataset does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description {
    /// mRID of the object described.
    pub subject: Mrid,
    /// The class, when the element is the class element rather than `rdf:Description`.
    ///
    /// The type is a statement like any other: asserted, it creates or reclassifies the
    /// object; retracted and not asserted again, it deletes it. An edit of an object that
    /// stays names none.
    pub class: Option<QualifiedName>,
    /// Whether the element introduces its object (`rdf:ID`) rather than referring to one
    /// another file introduces (`rdf:about`).
    pub introduces: bool,
    pub statements: Vec<Statement>,
}

/// One property of a [`Description`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// Namespace IRI of the property.
    pub ns: String,
    /// Its qualified name, e.g. `TapChangerTablePoint.x`.
    pub name: String,
    pub value: StatementValue,
}

/// A namespace-qualified name as it appeared in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualifiedName {
    pub ns: String,
    pub local: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementValue {
    /// Element text.
    Literal(String),
    /// An `rdf:resource` IRI: another object, or an enumeration literal.
    Resource(String),
    /// A compound, inline: `rdf:parseType="Resource"`.
    Compound(Vec<Statement>),
}

impl DifferenceModel {
    /// Whether the change set changes nothing.
    pub fn is_empty(&self) -> bool {
        self.reverse.is_empty() && self.forward.is_empty()
    }

    /// Objects this difference describes, in first-seen order.
    pub fn affected_objects(&self) -> Vec<Mrid> {
        let mut seen = std::collections::HashSet::new();
        self.reverse
            .iter()
            .chain(&self.forward)
            .filter(|d| seen.insert(&d.subject))
            .map(|d| d.subject.clone())
            .collect()
    }
}

impl Description {
    /// How many RDF statements this makes: its properties, and its type if it names one.
    pub fn len(&self) -> usize {
        self.statements.len() + usize::from(self.class.is_some())
    }

    /// Whether it says nothing but the identifier.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_matching_ignores_the_version_segment() {
        let h = ModelHeader {
            profiles: vec!["http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0".into()],
            ..Default::default()
        };
        assert!(h.declares_profile("http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/3.0"));
        assert!(h.declares_profile("http://iec.ch/TC57/ns/CIM/CoreEquipment-EU/4.0"));
        assert!(!h.declares_profile("http://iec.ch/TC57/ns/CIM/Topology-EU/3.0"));
        assert_eq!(h.primary_profile_name(), Some("CoreEquipment-EU"));
    }

    #[test]
    fn affected_objects_are_deduplicated_in_order() {
        let mk = |m: &str| Description {
            subject: Mrid::parse(m),
            class: None,
            introduces: false,
            statements: Vec::new(),
        };
        let a = "70c4656c-f7a0-4319-98bb-84fb5e2e9b37";
        let b = "c4e8eb3a-76b0-4192-91fe-c2f0a60af0df";
        let d = DifferenceModel {
            reverse: vec![mk(a), mk(b)],
            forward: vec![mk(a)],
            ..Default::default()
        };
        assert_eq!(d.affected_objects(), vec![Mrid::parse(a), Mrid::parse(b)]);
    }
}
