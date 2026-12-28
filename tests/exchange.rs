//! Incremental exchange over the published models: whatever changes, the change set carries.
//!
//! Each model set is edited in every way a model can change, and the change set is computed,
//! written, read back and applied to the base. The result must have the edited model's
//! content — an equality over everything the model holds, not a list of things to look at.

#![cfg(all(feature = "cgmes2", feature = "cgmes3", feature = "zip"))]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use cim_kit::diff::DiffOptions;
use cim_kit::header::DifferenceModel;
use cim_kit::object::Object;
use cim_kit::prelude::*;
use cim_kit::schema::Schema;

/// A model set: its vintage and its files.
type Set = (&'static Schema, PathBuf, Vec<PathBuf>);

/// Every published model set of either vintage that holds full models.
fn model_sets() -> Vec<Set> {
    let Some(three) = common::cgmes3_models() else {
        return Vec::new();
    };
    let mut out: Vec<Set> = common::model_dirs(&three)
        .into_iter()
        .map(|d| {
            let files = common::xml_files(&d);
            (cim_kit::cgmes3::SCHEMA, d, files)
        })
        .collect();
    if let Some(two) = common::references().map(|r| r.join("test-models/cas-2.0")) {
        let archives = cim_kit::instance_files(two).unwrap_or_default();
        out.extend(
            archives
                .into_iter()
                .map(|a| (cim_kit::cgmes2::SCHEMA, a.clone(), vec![a])),
        );
    }
    out
}

/// Run `check` on every set, a few at a time. Collects what it says went wrong.
fn on_every_set(sets: &[Set], check: impl Fn(&Set) -> Result<(), String> + Sync) -> Vec<String> {
    let (next, failures) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(set) = sets.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = check(set) {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("{}: {e}", set.1.display()));
                    }
                }
            });
        }
    });
    failures.into_inner().unwrap()
}

fn load((schema, _, files): &Set) -> Dataset {
    let mut ds = Dataset::new(schema);
    ds.load_files(files, &ReadOptions::lenient()).unwrap();
    ds
}

/// SplitMix64: enough to spread edits, and the same edits on every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
}

fn derived(m: &Mrid, what: &str) -> Mrid {
    Mrid::new_v5(&Dataset::DERIVED_NS, format!("{what} {m}").as_bytes())
}

/// A different value of the same kind.
fn another(v: &Value) -> Value {
    match v {
        Value::Boolean(b) => Value::Boolean(!b),
        Value::Integer(i) => Value::Integer(i.wrapping_add(1)),
        Value::Float(f) => Value::from(f.get() * 2.0 + 1.0),
        Value::Text(t) => Value::from(format!("{t} <&> \u{e4}")),
        Value::Reference(m) => Value::Reference(derived(m, "elsewhere")),
        Value::Enum(e) => Value::Enum(*e),
        Value::Compound(c) => {
            let mut c = c.clone();
            if let Some((a, v)) = c.values().first().cloned() {
                c.set(a, another(&v));
            }
            Value::Compound(c)
        }
    }
}

/// Edit about one object in ten. Returns how often each kind of edit was made.
fn edit(ds: &mut Dataset, seed: u64) -> BTreeMap<&'static str, usize> {
    let schema = ds.schema();
    let mut dice = Dice(seed);
    let mut done = BTreeMap::new();
    let ids: Vec<_> = ds.iter().map(|(id, _)| id).collect();
    for id in ids {
        let kind = match dice.roll(60) {
            0 => {
                ds.remove(id);
                "deleted"
            }
            1 => {
                let o = ds.get(id).unwrap();
                if o.is_empty() {
                    continue;
                }
                let mut copy = Object::new(o.class(), derived(o.mrid(), "copy"));
                o.slots().iter().for_each(|s| copy.push_slot(s.clone()));
                ds.insert(copy);
                "added"
            }
            2 => {
                // A sibling class, keeping the values both have.
                let class = ds.get(id).unwrap().class();
                let parent = schema.class(class).ancestors.first().copied();
                let sibling = (0..schema.classes.len() as u16)
                    .map(cim_kit::ClassId)
                    .find(|&c| {
                        let def = schema.class(c);
                        c != class && def.concrete && def.ancestors.first().copied() == parent
                    });
                let (Some(_), Some(to)) = (parent, sibling) else {
                    continue;
                };
                ds.reclassify(id, to);
                "reclassified"
            }
            3 => {
                let o = ds.get_mut(id).unwrap();
                let attrs: Vec<_> = o.slots().iter().map(|s| s.attr).collect();
                attrs.into_iter().for_each(|a| {
                    o.remove(a);
                });
                "emptied"
            }
            4..=6 => {
                let o = ds.get_mut(id).unwrap();
                if o.is_empty() {
                    continue;
                }
                let mut slot = o.slots()[dice.roll(o.len())].clone();
                if slot.profiles == 0 {
                    continue;
                }
                o.remove_value(slot.attr, &slot.value);
                if dice.roll(3) == 0 {
                    "value removed"
                } else {
                    slot.value = another(&slot.value);
                    o.push_slot(slot);
                    "value changed"
                }
            }
            _ => continue,
        };
        *done.entry(kind).or_default() += 1;
    }
    done
}

/// `change` as its receiver has it: written, and read back.
fn delivered(schema: &'static Schema, change: &DifferenceModel) -> Result<DifferenceModel, String> {
    let mut xml = Vec::new();
    cim_kit::writer::write_difference(schema, change, &mut xml, &Default::default())
        .map_err(|e| format!("not written: {e}"))?;
    let (read, report) =
        cim_kit::reader::read_difference(schema, xml.as_slice(), None, &ReadOptions::default())
            .map_err(|e| format!("not read back: {e}"))?;
    if !report.is_empty() {
        return Err(format!("read back with findings: {report}"));
    }
    if read.reverse != change.reverse || read.forward != change.forward {
        return Err("read back as something else".into());
    }
    Ok(read)
}

fn apply(ds: &mut Dataset, change: &DifferenceModel) -> Result<(), String> {
    let report = ds.apply_difference(change).map_err(|e| e.to_string())?;
    match report.has_errors() {
        true => Err(report.to_string()),
        false => Ok(()),
    }
}

#[test]
fn a_change_set_turns_any_published_model_into_any_edit_of_it() {
    let sets = model_sets();
    if sets.is_empty() {
        eprintln!("skipping: corpora not present");
        return;
    }
    let done = Mutex::new(BTreeMap::new());
    let failures = on_every_set(&sets, |set| {
        let mut base = load(set);
        let mut target = base.clone();
        for (kind, n) in edit(&mut target, base.len() as u64) {
            *done.lock().unwrap().entry(kind).or_insert(0) += n;
        }
        let change = base
            .difference_to(&target, &DiffOptions::default())
            .map_err(|e| e.to_string())?;
        apply(&mut base, &delivered(set.0, &change.model)?)?;
        match base.content_id() == target.content_id() {
            true => Ok(()),
            false => Err("the result is not the target".into()),
        }
    });
    let done = done.into_inner().unwrap();
    println!("{} model sets; edits: {done:?}", sets.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(done.len(), 6, "every kind of edit was made: {done:?}");
}

/// One change set per file, as systems exchange them: an object deleted from four files
/// takes four, and only the last removes it.
#[test]
fn one_change_set_per_file_adds_up_to_the_whole_change() {
    let sets = model_sets();
    let failures = on_every_set(&sets, |set| {
        let mut base = load(set);
        let mut target = base.clone();
        edit(&mut target, !(base.len() as u64));
        // Without values, an object is content of the file that introduces it, and of none
        // that only refers to it.
        let unsaid: Vec<_> = target
            .iter()
            .filter(|(_, o)| o.is_empty() && o.profiles() & set.0.class(o.class()).defined_in == 0)
            .map(|(id, _)| id)
            .collect();
        unsaid.into_iter().for_each(|id| {
            target.remove(id);
        });

        // The profiles that share files.
        let mut groups: Vec<u64> = Vec::new();
        for h in base.headers() {
            let mut mask = h.profile_mask(set.0);
            groups.retain(|g| {
                let shared = g & mask != 0;
                if shared {
                    mask |= g;
                }
                !shared
            });
            if mask != 0 {
                groups.push(mask);
            }
        }
        for mask in groups {
            let options = DiffOptions::default().profiles(mask);
            let change = base
                .difference_to(&target, &options)
                .map_err(|e| e.to_string())?;
            apply(&mut base, &delivered(set.0, &change.model)?)?;
        }
        let left = base
            .difference_to(&target, &DiffOptions::default())
            .map_err(|e| e.to_string())?;
        match left.is_empty() {
            true => Ok(()),
            false => Err(format!(
                "{} added, {} removed, {} changed are missing, first {} {:?} / {:?}",
                left.added,
                left.removed,
                left.changed,
                left.model.affected_objects()[0],
                left.model.reverse.first().map(|d| (&d.class, d.len())),
                left.model.forward.first().map(|d| (&d.class, d.len()))
            )),
        }
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every change set published for either vintage, read, written, and applied where its base
/// is published too.
#[test]
fn every_published_change_set_is_reproduced_and_applies() {
    let sets = model_sets();
    if sets.is_empty() {
        eprintln!("skipping: corpora not present");
        return;
    }
    let work = std::env::temp_dir().join(format!("cim-exchange-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);

    // Each model file by its identifier, and every change set.
    let mut models: BTreeMap<String, (&'static Schema, PathBuf)> = BTreeMap::new();
    let mut changes: BTreeMap<String, (&'static Schema, DifferenceModel, PathBuf)> =
        BTreeMap::new();
    for (n, (schema, dir, files)) in sets.iter().enumerate() {
        let files = match files.as_slice() {
            [zip] if zip.extension().is_some_and(|e| e == "zip") => {
                let into = work.join(n.to_string());
                let file = std::fs::File::open(zip).unwrap();
                zip::ZipArchive::new(file).unwrap().extract(&into).unwrap();
                common::xml_files(&into)
            }
            files => files.to_vec(),
        };
        for path in files {
            let open = || std::io::BufReader::new(std::fs::File::open(&path).unwrap());
            let Ok(Some(h)) = cim_kit::reader::read_header(schema, open(), None) else {
                continue;
            };
            let Some(id) = h.id.as_ref().map(Mrid::canonical) else {
                continue;
            };
            if h.kind == cim_kit::ModelKind::Full {
                models.entry(id).or_insert((*schema, path));
            } else {
                let options = ReadOptions::default();
                let (diff, report) =
                    cim_kit::reader::read_difference(schema, open(), None, &options).unwrap();
                assert!(
                    !report.has_errors(),
                    "{} in {dir:?}: {report}",
                    path.display()
                );
                delivered(schema, &diff).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                changes.entry(id).or_insert((*schema, diff, path));
            }
        }
    }

    let mut applied = 0;
    for (schema, diff, path) in changes.values() {
        let base: Option<Vec<&Path>> = diff
            .header
            .supersedes
            .iter()
            .map(|id| Some(models.get(&id.canonical())?.1.as_path()))
            .collect();
        let Some(base) = base.filter(|b| !b.is_empty()) else {
            continue;
        };
        let mut ds = Dataset::new(schema);
        ds.load_files(&base, &ReadOptions::lenient()).unwrap();
        apply(&mut ds, diff).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for d in &diff.reverse {
            let again = diff.forward.iter().any(|f| f.subject == d.subject);
            if d.class.is_some() && !again {
                assert!(
                    ds.by_mrid(&d.subject).is_none(),
                    "{}: {} is deleted and still there",
                    path.display(),
                    d.subject
                );
            }
        }
        applied += 1;
    }
    let _ = std::fs::remove_dir_all(&work);
    println!(
        "{} change sets, {applied} applied to their base",
        changes.len()
    );
    assert!(applied > 20, "only {applied} of {} applied", changes.len());
}
