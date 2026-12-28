//! Difference models: the change between two model states, computed and applied.
//!
//! IEC 61970-552's `dm:DifferenceModel` exchanges an update as descriptions to retract and
//! descriptions to assert. [`Dataset::difference_to`] computes one,
//! [`Dataset::apply_difference`] applies one, and
//! [`reader::read_difference`](crate::reader::read_difference) and
//! [`writer::write_difference`](crate::writer::write_difference) move it to and from a file.
//!
// An example has to name a vintage, and a vintage is a feature. See `Dataset::view`.
#![cfg_attr(
    feature = "cgmes3",
    doc = r#"
```no_run
use cim_kit::prelude::*;
use cim_kit::cgmes3::SCHEMA;
use cim_kit::diff::DiffOptions;

# fn main() -> cim_kit::Result<()> {
let mut base = Dataset::load(SCHEMA, ["base_EQ.xml", "base_SSH.xml"])?;
let updated = Dataset::load(SCHEMA, ["updated_EQ.xml", "updated_SSH.xml"])?;

let change = base.difference_to(&updated, &DiffOptions::default())?;
let out = std::fs::File::create("change_DIFF.xml")?;
cim_kit::writer::write_difference(SCHEMA, &change.model, out, &Default::default())?;

base.apply_difference(&change.model)?;
assert_eq!(base.content_id(), updated.content_id());
# Ok(())
# }
```
"#
)]
//!
//! # What the result guarantees
//!
//! Applying the change set to the base gives a model with the target's
//! [content](Dataset::content_id): objects added, deleted and reclassified, objects with no
//! properties, and compounds included. Tested over the published models.
//!
//! # How a deletion is written
//!
//! An object's type is a statement like any other. A class element in the reverse set whose
//! object the forward set gives no type withdraws the description; an edit of an object that
//! stays uses `rdf:Description`. Every change set ENTSO-E publishes follows this.
//!
//! A change set speaks for the files it supersedes: the profiles those declare, and those
//! its own header does. Deleting a breaker in an Equipment change set leaves its Steady
//! State Hypothesis values to the SSH change set, and [`Dataset::apply_difference`] reports
//! the object until that arrives. References to a deleted object are not followed;
//! [`validate`](mod@crate::validate) reports them.
//!
//! # What the model is called afterwards
//!
//! Changed data is a new model, and IEC 61970-552 gives a change set and a full model of the
//! same state one identifier. Applying a change set therefore gives the header of the model
//! it supersedes the change set's identifier, so change sets chain.

use std::collections::{HashMap, HashSet};

use crate::dataset::{Dataset, ObjectId};
use crate::error::{Diagnostic, Error, Report, Result, Rule};
use crate::header::{
    Description, DifferenceModel, ModelHeader, ModelKind, QualifiedName, Statement, StatementValue,
};
use crate::mrid::{Mrid, NameHash};
use crate::object::{Compound, Object, Slot};
use crate::schema::{AttrId, AttrKind, ClassId, Primitive, ProfileId, ProfileMask, Schema};
use crate::value::Value;
use crate::writer::{IdStyle, element_class, id_style_for, object_in_profiles};
use crate::xml::IdentifierForm;

/// Options controlling how a difference is computed.
#[derive(Clone, Debug, Default)]
pub struct DiffOptions {
    /// Compare only what files serving these profiles hold; zero means "everything".
    ///
    /// One change set per profile file is what other tools expect, and what the header can
    /// identify exactly.
    pub profiles: ProfileMask,
    /// Header to give the change set. Without one it is derived: the profiles that
    /// changed, superseding the models of the base that changed.
    pub header: Option<ModelHeader>,
}

impl DiffOptions {
    /// Restrict the comparison to a set of profiles.
    pub fn profiles(mut self, profiles: ProfileMask) -> Self {
        self.profiles = profiles;
        self
    }

    pub fn with_header(mut self, header: ModelHeader) -> Self {
        self.header = Some(header);
        self
    }
}

/// A computed change set, and what it amounts to.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DiffReport {
    pub model: DifferenceModel,
    /// Objects described only in the target.
    pub added: usize,
    /// Objects described only in the base.
    pub removed: usize,
    /// Objects described in both, differently.
    pub changed: usize,
}

impl DiffReport {
    /// Whether the two models describe the same thing.
    pub fn is_empty(&self) -> bool {
        self.model.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Computing
// ---------------------------------------------------------------------------

impl Dataset {
    /// The change set that turns this model into `target`.
    ///
    /// See the [module documentation](self) for what it guarantees.
    ///
    /// # Errors
    ///
    /// [`Error::SchemaMismatch`] when the two models are of different vintages.
    pub fn difference_to(&self, target: &Dataset, options: &DiffOptions) -> Result<DiffReport> {
        let schema = self.schema();
        if !std::ptr::eq(schema, target.schema()) {
            return Err(Error::SchemaMismatch {
                left: schema.vintage,
                right: target.schema().vintage,
            });
        }
        let scope = Scope {
            schema,
            profiles: options.profiles,
        };
        let mut out = DiffReport {
            model: DifferenceModel::default(),
            added: 0,
            removed: 0,
            changed: 0,
        };
        // The profiles whose files change, and the objects that do, for the header.
        let mut changed_profiles: ProfileMask = 0;
        let mut before_ids = HashSet::new();
        let mut after_ids = HashSet::new();

        // mRID order, so a change set is reproducible.
        for (before, after) in pairs(self, target) {
            let old = before.filter(|(_, o)| scope.describes(o));
            let new = after.filter(|(_, o)| scope.describes(o));
            let (reverse, forward) = match (old, new) {
                (None, None) => continue,
                (Some((_, o)), None) => {
                    out.removed += 1;
                    (Some(scope.whole(o)), None)
                }
                (None, Some((_, n))) => {
                    out.added += 1;
                    (None, Some(scope.whole(n)))
                }
                (Some((_, o)), Some((_, n))) => {
                    if o.class() == n.class() && o.slots() == n.slots() {
                        continue;
                    }
                    let (r, f) = if scope.class_of(o) != scope.class_of(n) {
                        // Both descriptions whole, as published change sets write a
                        // reclassification: it reads the same as "delete, then add".
                        (Some(scope.whole(o)), Some(scope.whole(n)))
                    } else {
                        scope.edit(o, n)
                    };
                    if r.is_none() && f.is_none() {
                        continue;
                    }
                    out.changed += 1;
                    (r, f)
                }
            };
            for (side, ids) in [(old, &mut before_ids), (new, &mut after_ids)] {
                let Some((id, o)) = side else { continue };
                changed_profiles |= scope.profiles_of(o);
                ids.insert(id);
            }
            out.model.reverse.extend(reverse);
            out.model.forward.extend(forward);
        }

        out.model.header = match &options.header {
            Some(h) => h.clone(),
            None => derived_header(
                (self, &before_ids),
                (target, &after_ids),
                match options.profiles {
                    0 => changed_profiles,
                    only => only,
                },
                &out.model,
            ),
        };
        out.model.header.kind = ModelKind::Difference;
        Ok(out)
    }
}

/// Every object of either model with its counterpart, in mRID order.
#[allow(clippy::type_complexity)]
fn pairs<'a>(
    a: &'a Dataset,
    b: &'a Dataset,
) -> Vec<(
    Option<(ObjectId, &'a Object)>,
    Option<(ObjectId, &'a Object)>,
)> {
    let mut out: Vec<_> = a
        .iter()
        .map(|x| {
            let other = b.find(x.1.mrid());
            (Some(x), other.and_then(|id| Some((id, b.get(id)?))))
        })
        .chain(
            b.iter()
                .filter(|(_, o)| a.find(o.mrid()).is_none())
                .map(|x| (None, Some(x))),
        )
        .collect();
    fn key<'a>(
        p: &(
            Option<(ObjectId, &'a Object)>,
            Option<(ObjectId, &'a Object)>,
        ),
    ) -> &'a Mrid {
        match (p.0, p.1) {
            (Some((_, o)), _) | (_, Some((_, o))) => o.mrid(),
            (None, None) => unreachable!("a pair has a member"),
        }
    }
    out.sort_unstable_by(|x, y| key(x).cmp(key(y)));
    out
}

/// What a comparison looks at.
struct Scope {
    schema: &'static Schema,
    profiles: ProfileMask,
}

impl Scope {
    fn describes(&self, o: &Object) -> bool {
        object_in_profiles(self.schema, o, self.profiles)
    }

    /// The profiles `slot` counts for: those of the files it came from, or its home.
    fn slot_profiles(&self, o: &Object, slot: &Slot) -> ProfileMask {
        self.schema
            .home_profiles(o.class(), slot.attr, slot.profiles)
    }

    fn holds(&self, o: &Object, slot: &Slot) -> bool {
        self.profiles == 0 || self.slot_profiles(o, slot) & self.profiles != 0
    }

    /// Every profile whose file mentions `o`.
    fn profiles_of(&self, o: &Object) -> ProfileMask {
        o.slots().iter().fold(o.profiles(), |acc, s| {
            acc | s.profiles | self.slot_profiles(o, s)
        })
    }

    /// The class a file serving these profiles writes `o` as.
    fn class_of(&self, o: &Object) -> ClassId {
        element_class(self.schema, o, o.class(), self.profiles)
    }

    /// Everything these profiles say about `o`, type included.
    fn whole(&self, o: &Object) -> Description {
        let class = self.class_of(o);
        let def = self.schema.class(class);
        Description {
            subject: o.mrid().clone(),
            class: Some(QualifiedName {
                ns: self.schema.namespace(def.ns).iri.to_owned(),
                local: def.name.to_owned(),
            }),
            // An absolute IRI has no `rdf:ID` form.
            introduces: o.mrid().form_in_xml() != IdentifierForm::Iri
                && id_style_for(self.schema, class, self.profiles) == IdStyle::RdfId,
            statements: o
                .slots()
                .iter()
                .filter(|s| self.holds(o, s))
                .map(|s| statement(self.schema, s.attr, &s.value))
                .collect(),
        }
    }

    /// What to retract from `old` and assert of it to get `new`, both of one class.
    fn edit(&self, old: &Object, new: &Object) -> (Option<Description>, Option<Description>) {
        // Statements are a set: a value given twice is said once.
        let only_in = |a: &Object, b: &Object| {
            let mut said: Vec<&Slot> = Vec::new();
            for s in a.slots().iter().filter(|s| self.holds(a, s)) {
                let kept = b
                    .get_all(s.attr)
                    .iter()
                    .any(|t| t.value == s.value && self.holds(b, t));
                if !kept && !said.iter().any(|t| t.attr == s.attr && t.value == s.value) {
                    said.push(s);
                }
            }
            (!said.is_empty()).then(|| Description {
                subject: a.mrid().clone(),
                class: None,
                introduces: false,
                statements: said
                    .into_iter()
                    .map(|s| statement(self.schema, s.attr, &s.value))
                    .collect(),
            })
        };
        (only_in(old, new), only_in(new, old))
    }
}

/// One stored value as a difference states it: what an instance file would hold.
fn statement(schema: &Schema, attr: AttrId, value: &Value) -> Statement {
    let def = schema.attr(attr);
    let prim = match def.kind {
        AttrKind::Primitive(p) => p,
        AttrKind::Datatype(d) => schema.datatype(d).value,
        _ => Primitive::String,
    };
    Statement {
        ns: schema.namespace(def.ns).iri.to_owned(),
        name: def.name.to_owned(),
        value: match value {
            Value::Reference(m) => StatementValue::Resource(m.to_rdf_reference()),
            Value::Enum(e) => {
                let ev = schema.enum_value(*e);
                StatementValue::Resource(format!("{}{}", schema.namespace(ev.ns).iri, ev.name))
            }
            Value::Compound(c) => StatementValue::Compound(
                c.values()
                    .iter()
                    .map(|(a, v)| statement(schema, *a, v))
                    .collect(),
            ),
            plain => StatementValue::Literal(plain.to_lexical_as(prim).unwrap_or_default()),
        },
    }
}

/// The header of a computed change set.
///
/// It declares the profiles that changed and supersedes the base's models of those
/// profiles. Where one model of the target changed, the change set is another document of
/// that model and takes its header (IEC 61970-552 §5.3); otherwise its identifier is derived
/// from what it supersedes and says, so the same change always gives the same file.
fn derived_header(
    base: (&Dataset, &HashSet<ObjectId>),
    target: (&Dataset, &HashSet<ObjectId>),
    profiles: ProfileMask,
    change: &DifferenceModel,
) -> ModelHeader {
    let schema = base.0.schema();
    let serving = |ds: &Dataset| -> Vec<usize> {
        (0..ds.headers().len())
            .filter(|&i| {
                ds.headers()[i].kind == ModelKind::Full && ds.source_profiles(i) & profiles != 0
            })
            .collect()
    };
    // Of several files serving a profile, those that hold a changed object, or share a
    // modelling authority with one that does.
    let holding = |(ds, ids): (&Dataset, &HashSet<ObjectId>)| -> Vec<usize> {
        serving(ds)
            .into_iter()
            .filter(|&i| ds.objects_from(i).any(|id| ids.contains(&id)))
            .collect()
    };
    let (in_base, in_target) = (holding(base), holding(target));
    let authorities: HashSet<&str> = in_base
        .iter()
        .map(|&i| &base.0.headers()[i])
        .chain(in_target.iter().map(|&i| &target.0.headers()[i]))
        .filter_map(|h| h.modeling_authority_set.as_deref())
        .collect();
    let affected = |ds: &'_ Dataset, held: Vec<usize>| -> Vec<usize> {
        let all = serving(ds);
        let some: Vec<usize> = all
            .iter()
            .copied()
            .filter(|i| {
                held.contains(i)
                    || ds.headers()[*i]
                        .modeling_authority_set
                        .as_deref()
                        .is_some_and(|a| authorities.contains(a))
            })
            .collect();
        if some.is_empty() { all } else { some }
    };
    let old: Vec<&ModelHeader> = affected(base.0, in_base)
        .into_iter()
        .map(|i| &base.0.headers()[i])
        .collect();
    let new: Vec<&ModelHeader> = affected(target.0, in_target)
        .into_iter()
        .map(|i| &target.0.headers()[i])
        .collect();

    let mut h = match new.as_slice() {
        [one] => (*one).clone(),
        several => {
            // What they agree on.
            let common = |field: fn(&ModelHeader) -> &Option<String>| {
                let first = several.first().and_then(|h| field(h).clone())?;
                several
                    .iter()
                    .all(|h| field(h).as_ref() == Some(&first))
                    .then_some(first)
            };
            ModelHeader {
                scenario_time: common(|h| &h.scenario_time),
                modeling_authority_set: common(|h| &h.modeling_authority_set),
                ..Default::default()
            }
        }
    };
    h.source = None;
    let declared = h.profile_mask(schema);
    for (i, p) in schema.profiles.iter().enumerate() {
        if ProfileId(i as u16).mask() & profiles & !declared != 0 {
            h.profiles.push(p.version_iri.to_owned());
        }
    }
    h.supersedes = old.iter().filter_map(|h| h.id.clone()).collect();
    if h.id.as_ref().is_none_or(|id| h.supersedes.contains(id)) {
        // The target is the base edited in place, or is several models: a new state that
        // no document names yet.
        h.id = Some(change_id(&h.supersedes, change));
        h.version = Some(next_version(old.first().and_then(|h| h.version.as_deref())));
        h.created = None;
    }
    h
}

fn next_version(old: Option<&str>) -> String {
    old.and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(1, |v| v.saturating_add(1))
        .to_string()
}

/// An identifier for a change, from what it supersedes and what it says.
fn change_id(supersedes: &[Mrid], change: &DifferenceModel) -> Mrid {
    fn text(h: &mut NameHash, s: &str) {
        h.update(&(s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    }
    fn statements(h: &mut NameHash, list: &[Statement]) {
        h.update(&(list.len() as u64).to_le_bytes());
        for s in list {
            text(h, &s.ns);
            text(h, &s.name);
            match &s.value {
                StatementValue::Literal(t) => {
                    h.update(&[0]);
                    text(h, t);
                }
                StatementValue::Resource(t) => {
                    h.update(&[1]);
                    text(h, t);
                }
                StatementValue::Compound(fields) => {
                    h.update(&[2]);
                    statements(h, fields);
                }
            }
        }
    }
    let mut h = NameHash::new(&Dataset::DERIVED_NS);
    h.update(b"change");
    for id in supersedes {
        text(&mut h, &id.canonical());
    }
    for (side, set) in [(b"-", &change.reverse), (b"+", &change.forward)] {
        for d in set {
            h.update(side);
            text(&mut h, &d.subject.canonical());
            if let Some(q) = &d.class {
                text(&mut h, &q.ns);
                text(&mut h, &q.local);
            }
            statements(&mut h, &d.statements);
        }
    }
    h.finish()
}

// ---------------------------------------------------------------------------
// Applying
// ---------------------------------------------------------------------------

impl Dataset {
    /// Apply a difference model (IEC 61970-552): retract what it reverses, then assert what
    /// it forwards.
    ///
    /// The headers it supersedes become the new model state: see the
    /// [module documentation](self#what-the-model-is-called-afterwards).
    ///
    /// The report holds what did not go to plan and was not fatal: a name the schema does
    /// not define, a value that cannot be read, a retraction of something not there, an
    /// assertion over a value not retracted, an object deleted here that other profiles
    /// still describe.
    ///
    /// # Errors
    ///
    /// [`Error::NotApplicable`], with the dataset unchanged, when a model named in
    /// `md:Model.Supersedes` is not among [`Dataset::model_ids`] or is the change set itself,
    /// or a `dm:preconditions` description does not hold. The base is not checked when the
    /// dataset has no header identifiers or the change set names none; clear
    /// `diff.header.supersedes` to skip it.
    pub fn apply_difference(&mut self, diff: &DifferenceModel) -> Result<Report> {
        self.check_applicable(diff)?;
        let targets = self.changed_models(&diff.header);
        // A file declaring three profiles marks its values with all three. A change set to
        // it that declares one still speaks for the file.
        let profiles = targets
            .iter()
            .map(|&i| self.source_profiles(i))
            .fold(diff.header.profile_mask(self.schema()), |acc, p| acc | p);
        let mut run = Application {
            schema: self.schema(),
            profiles,
            report: Report::default(),
        };

        // What the object was, what goes with it, then what it becomes.
        let mut retyped: HashMap<&Mrid, ClassId> = HashMap::new();
        let mut withdrawn: Vec<ObjectId> = Vec::new();
        let typed_again: HashSet<&Mrid> = diff
            .forward
            .iter()
            .filter(|d| d.class.is_some())
            .map(|d| &d.subject)
            .collect();
        for d in &diff.reverse {
            let Some(id) = run.retract(self, d) else {
                continue;
            };
            let Some(q) = &d.class else { continue };
            if typed_again.contains(&d.subject) {
                if let Some(class) = run.schema.find_class(&q.ns, &q.local) {
                    retyped.insert(&d.subject, class);
                }
            } else {
                withdrawn.push(id);
            }
        }
        run.withdraw(self, withdrawn);

        let mut described = Vec::with_capacity(diff.forward.len());
        for d in &diff.forward {
            if let Some(id) = run.assert(self, d, retyped.get(&d.subject).copied()) {
                described.push((id, d.introduces));
            }
        }

        if !diff.is_empty() {
            self.adopt_change(diff, &targets, described);
        }
        Ok(run.report)
    }

    /// Why `diff` must not be applied to this dataset, if it must not.
    fn check_applicable(&self, diff: &DifferenceModel) -> Result<()> {
        let header = &diff.header;
        if let Some(id) = header
            .id
            .as_ref()
            .filter(|id| header.supersedes.contains(id))
        {
            return Err(Error::NotApplicable {
                reason: format!(
                    "it supersedes itself ({}), which would leave two states under one identifier",
                    id.canonical()
                ),
            });
        }
        let held: HashSet<&Mrid> = self.model_ids().collect();
        if !held.is_empty()
            && let Some(missing) = diff.header.supersedes.iter().find(|id| !held.contains(id))
        {
            let mut held: Vec<String> = held.iter().map(|m| m.canonical()).collect();
            held.sort();
            return Err(Error::NotApplicable {
                reason: format!(
                    "it supersedes model {}, which is not loaded (this dataset holds {}); it \
                     was computed against another model",
                    missing.canonical(),
                    held.join(", ")
                ),
            });
        }
        let schema = self.schema();
        for d in &diff.preconditions {
            let fails = |what: &str| Error::NotApplicable {
                reason: format!(
                    "its precondition on {} does not hold: {what}",
                    d.subject.canonical()
                ),
            };
            let Some(o) = self.by_mrid(&d.subject) else {
                return Err(fails("no such object"));
            };
            if let Some(q) = &d.class
                && !schema
                    .find_class(&q.ns, &q.local)
                    .is_some_and(|c| schema.is_a(o.class(), c))
            {
                return Err(fails(&format!("it is no {}", q.local)));
            }
            for s in &d.statements {
                let holds = resolve(schema, s)
                    .is_ok_and(|(attr, v)| o.get_all(attr).iter().any(|slot| slot.value == v));
                if !holds {
                    return Err(fails(&s.name));
                }
            }
        }
        Ok(())
    }

    /// The loaded models a change set updates: those it supersedes, else those of its
    /// profiles.
    fn changed_models(&self, change: &ModelHeader) -> Vec<usize> {
        let profiles = change.profile_mask(self.schema());
        let full = || {
            let all = self.headers().iter().enumerate();
            all.filter(|(_, h)| h.kind == ModelKind::Full)
        };
        let named: Vec<usize> = full()
            .filter(|(_, h)| {
                h.id.as_ref()
                    .is_some_and(|id| change.supersedes.contains(id))
            })
            .map(|(i, _)| i)
            .collect();
        if !named.is_empty() {
            return named;
        }
        full()
            .filter(|(_, h)| profiles == 0 || h.profile_mask(self.schema()) & profiles != 0)
            .map(|(i, _)| i)
            .collect()
    }

    /// Give the models `diff` changed their new identity, and file what it described with
    /// them.
    fn adopt_change(
        &mut self,
        diff: &DifferenceModel,
        targets: &[usize],
        described: Vec<(ObjectId, bool)>,
    ) {
        let change = &diff.header;
        self.applied_mut()
            .retain(|id| !change.supersedes.contains(id));
        let id = change
            .id
            .clone()
            .unwrap_or_else(|| change_id(&change.supersedes, diff));
        if let [one] = *targets {
            // Objects the change introduces or first describes in this file.
            let here: HashSet<ObjectId> = self.objects_from(one).collect();
            for (id, introduces) in described {
                if !here.contains(&id) {
                    self.record_source(one, id, introduces);
                }
            }
        } else {
            self.applied_mut().push(id.clone());
        }

        for &i in targets {
            let h = &mut self.headers_mut()[i];
            let old = h.id.take();
            let sole = targets.len() == 1 && old.as_ref() != Some(&id);
            h.id = Some(if sole {
                id.clone()
            } else {
                // One identifier cannot name several files.
                let mut name = NameHash::new(&Dataset::DERIVED_NS);
                name.update(id.canonical().as_bytes());
                name.update(
                    old.as_ref()
                        .map(Mrid::canonical)
                        .unwrap_or_default()
                        .as_bytes(),
                );
                name.finish()
            });
            h.version = match &change.version {
                Some(v) if sole => Some(v.clone()),
                _ => Some(next_version(h.version.as_deref())),
            };
            h.supersedes = old.into_iter().collect();
            // This crate reads no clock, and the old time is not this model's.
            h.created = change.created.clone();
            if change.scenario_time.is_some() {
                h.scenario_time = change.scenario_time.clone();
            }
            if sole && change.description.is_some() {
                h.description = change.description.clone();
            }
            if sole && !change.dependent_on.is_empty() {
                h.dependent_on = change.dependent_on.clone();
            }
        }
    }
}

/// One change set being applied.
struct Application {
    schema: &'static Schema,
    /// The profiles the change set speaks for; zero when its header names none.
    profiles: ProfileMask,
    report: Report,
}

impl Application {
    fn note(&mut self, d: Diagnostic, subject: &Mrid) {
        self.report.push(d.with_object(subject.clone()));
    }

    /// Take back what a reverse description says. Returns the object, if there is one.
    fn retract(&mut self, ds: &mut Dataset, d: &Description) -> Option<ObjectId> {
        let Some(id) = ds.find(&d.subject) else {
            if !d.is_empty() {
                self.note(
                    Diagnostic::warning(
                        Rule::DanglingReference,
                        "the change set retracts from an object that is not in the dataset",
                    ),
                    &d.subject,
                );
            }
            return None;
        };
        for s in &d.statements {
            let (attr, value) = match resolve(self.schema, s) {
                Ok(v) => v,
                Err(e) => {
                    self.note(*e, &d.subject);
                    continue;
                }
            };
            let profiles = self.profiles;
            if !ds.get_mut(id)?.retract(attr, &value, profiles) {
                let name = self.schema.attr(attr).name;
                self.note(
                    Diagnostic::warning(
                        Rule::Structure,
                        format!(
                            "the change set retracts {name} {}, which the object does not have",
                            crate::value::display_value(self.schema, &value)
                        ),
                    )
                    .with_attribute(name),
                    &d.subject,
                );
            }
        }
        Some(id)
    }

    /// Withdraw the change set's profiles' description of each object, and the object where
    /// nothing else describes it.
    fn withdraw(&mut self, ds: &mut Dataset, objects: Vec<ObjectId>) {
        let withdrawn: HashSet<ObjectId> = objects.iter().copied().collect();
        ds.withdraw_sources(&withdrawn, self.profiles);
        let mut left: Option<(usize, Mrid, ProfileMask)> = None;
        for id in objects {
            let (schema, profiles) = (self.schema, self.profiles);
            let Some(o) = ds.get_mut(id) else { continue };
            let class = o.class();
            let unlisted = o.withdraw(profiles, |s| {
                schema.home_profiles(class, s.attr, s.profiles) & profiles != 0
            });
            let mrid = o.mrid().clone();
            if o.is_empty() && o.profiles() == 0 {
                ds.remove(id);
            } else {
                let by = o
                    .slots()
                    .iter()
                    .fold(o.profiles(), |acc, s| acc | s.profiles);
                let (n, _, all) = left.get_or_insert((0, mrid.clone(), 0));
                *n += 1;
                *all |= by;
            }
            if unlisted > 0 {
                self.note(
                    Diagnostic::warning(
                        Rule::Structure,
                        format!(
                            "the change set deletes this object without retracting \
                             {unlisted} of its values; they are removed with it"
                        ),
                    )
                    .with_class(schema.class(class).name),
                    &mrid,
                );
            }
        }
        // One finding for all: a deletion usually arrives in one change set per profile.
        if let Some((n, example, by)) = left {
            let keywords: Vec<&str> = (0..self.schema.profiles.len())
                .map(|i| ProfileId(i as u16))
                .filter(|p| p.mask() & by != 0)
                .map(|p| self.schema.profile(p).keyword)
                .collect();
            self.note(
                Diagnostic::warning(
                    Rule::Structure,
                    format!(
                        "{n} object(s) this change set deletes are still described by other \
                         profiles ({}), whose change sets must delete them too",
                        keywords.join(", ")
                    ),
                ),
                &example,
            );
        }
    }

    /// Say what a forward description says, creating or reclassifying the object.
    ///
    /// `was` is the class the reverse set retracted, if it did.
    fn assert(
        &mut self,
        ds: &mut Dataset,
        d: &Description,
        was: Option<ClassId>,
    ) -> Option<ObjectId> {
        let schema = self.schema;
        let class = match &d.class {
            None => None,
            Some(q) => {
                let found = schema
                    .find_class(&q.ns, &q.local)
                    .filter(|c| !schema.class(*c).compound);
                if found.is_none() {
                    self.note(
                        Diagnostic::error(
                            Rule::UnknownClass,
                            format!("the change set names unknown class {}", q.local),
                        ),
                        &d.subject,
                    );
                }
                found
            }
        };
        let mut values = Vec::with_capacity(d.statements.len());
        for s in &d.statements {
            match resolve(schema, s) {
                Ok(v) => values.push(v),
                Err(e) => self.note(*e, &d.subject),
            }
        }

        let id = match (ds.find(&d.subject), class) {
            (Some(id), None) => id,
            (Some(id), Some(class)) => {
                self.reclassify(ds, id, class, was);
                id
            }
            (None, class) => {
                // An element with no type says something of an object this dataset lacks.
                // Its properties name one: the most specific class that declares them.
                let Some(class) = class.or_else(|| implied_class(schema, &values)) else {
                    self.note(
                        Diagnostic::error(
                            Rule::DanglingReference,
                            "the change set describes an object that is not in the dataset and \
                             does not name its class; skipped",
                        ),
                        &d.subject,
                    );
                    return None;
                };
                if !schema.class(class).concrete {
                    self.note(
                        Diagnostic::error(
                            Rule::AbstractInstantiated,
                            format!("abstract class {} instantiated", schema.class(class).name),
                        ),
                        &d.subject,
                    );
                }
                ds.insert_new(Object::new(class, d.subject.clone()))
            }
        };

        let profiles = self.profiles;
        let class = ds.get(id)?.class();
        ds.get_mut(id)?.mark_profile(profiles);
        for (attr, value) in values {
            let def = schema.attr(attr);
            // As in the reader: never store an attribute the class lacks, which writer and
            // validation would never see.
            if !schema.is_a(class, def.owner) {
                self.note(
                    Diagnostic::warning(
                        Rule::UnknownAttribute,
                        format!(
                            "the change set gives {} to a {}, which does not have it",
                            def.name,
                            schema.class(class).name
                        ),
                    )
                    .with_class(schema.class(class).name)
                    .with_attribute(def.name),
                    &d.subject,
                );
                continue;
            }
            let slot = Slot::in_profiles(attr, profiles, value);
            if let Some(old) = ds.get_mut(id)?.assert(slot, def.mult.is_many()) {
                self.note(
                    Diagnostic::warning(
                        Rule::ConflictingValue,
                        format!(
                            "the change set replaces {} {} without retracting it",
                            def.name,
                            crate::value::display_value(schema, &old)
                        ),
                    )
                    .with_attribute(def.name),
                    &d.subject,
                );
            }
        }
        Some(id)
    }

    /// Give the object the class a change set names for it, where that changes anything.
    ///
    /// A profile may describe an object through a base class (`cim:Equipment` in Steady
    /// State Hypothesis), so a class the object already has replaces a more specific one only
    /// where the change set retracted that one and speaks for the profile that introduces
    /// classes of its kind.
    fn reclassify(&mut self, ds: &mut Dataset, id: ObjectId, to: ClassId, was: Option<ClassId>) {
        let schema = self.schema;
        let Some(o) = ds.get(id) else { return };
        let from = o.class();
        let introduces = self.profiles == 0 || schema.class(from).defined_in & self.profiles != 0;
        if from == to || schema.is_a(from, to) && !(introduces && was == Some(from)) {
            return;
        }
        let mrid = o.mrid().clone();
        let to_name = schema.class(to).name;
        if !schema.is_a(to, from) && was.is_none() {
            self.note(
                Diagnostic::warning(
                    Rule::Structure,
                    format!(
                        "the change set turns a {} into a {to_name} without retracting its class",
                        schema.class(from).name
                    ),
                )
                .with_class(to_name),
                &mrid,
            );
        }
        for slot in ds.reclassify(id, to) {
            let def = schema.attr(slot.attr);
            self.note(
                Diagnostic::warning(
                    Rule::Structure,
                    format!(
                        "{} was dropped: the change set makes this object a {to_name}, which \
                         does not have it",
                        def.name
                    ),
                )
                .with_class(to_name)
                .with_attribute(def.name),
                &mrid,
            );
        }
    }
}

/// The class that properties alone imply: the most specific one declaring any of them, if
/// it can have instances and has them all.
fn implied_class(schema: &Schema, values: &[(AttrId, Value)]) -> Option<ClassId> {
    let owner = |v: &(AttrId, Value)| schema.attr(v.0).owner;
    let class = values
        .iter()
        .map(owner)
        .max_by_key(|&c| schema.class(c).ancestors.len())?;
    (schema.class(class).concrete && values.iter().all(|v| schema.is_a(class, owner(v))))
        .then_some(class)
}

/// The attribute and value a statement names, resolved against the schema.
fn resolve(
    schema: &'static Schema,
    s: &Statement,
) -> std::result::Result<(AttrId, Value), Box<Diagnostic>> {
    let Some(attr) = schema.find_attr(&s.ns, &s.name) else {
        return Err(Box::new(Diagnostic::warning(
            Rule::UnknownAttribute,
            format!("the change set names unknown property {}", s.name),
        )));
    };
    let def = schema.attr(attr);
    let invalid = |message: String| {
        Err(Box::new(
            Diagnostic::error(Rule::InvalidValue, message).with_attribute(def.name),
        ))
    };
    let value = match (&s.value, def.kind) {
        (StatementValue::Resource(iri), AttrKind::Enumeration(_)) => {
            let literal = iri.rsplit_once('#').and_then(|(ns, local)| {
                schema
                    .find_enum_value(&format!("{ns}#"), local)
                    // As in the reader: a misplaced namespace is recoverable.
                    .or_else(|| schema.find_enum_value_any_ns(local))
            });
            match literal {
                Some(v) => Value::Enum(v),
                None => return invalid(format!("unknown enumeration literal {iri}")),
            }
        }
        (StatementValue::Compound(fields), AttrKind::Compound(class)) => {
            let mut c = Compound::new(class);
            for f in fields {
                let (a, v) = resolve(schema, f)?;
                if !schema.is_a(class, schema.attr(a).owner) {
                    return invalid(format!("{} is no part of {}", f.name, def.name));
                }
                if schema.attr(a).mult.is_many() {
                    c.push(a, v);
                } else {
                    c.set(a, v);
                }
            }
            Value::Compound(Box::new(c))
        }
        (_, AttrKind::Compound(_)) | (StatementValue::Compound(_), _) => {
            return invalid(format!("{} is written in the wrong form", def.name));
        }
        (StatementValue::Resource(iri), _) => Value::Reference(Mrid::parse(iri)),
        (StatementValue::Literal(text), kind) => {
            let prim = match kind {
                AttrKind::Primitive(p) => p,
                AttrKind::Datatype(d) => schema.datatype(d).value,
                _ => return invalid(format!("{} takes an rdf:resource, not text", def.name)),
            };
            match Value::parse_primitive(prim, text) {
                Ok(v) => v,
                Err(e) => return invalid(e.to_string()),
            }
        }
    };
    Ok((attr, value))
}
