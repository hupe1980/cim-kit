//! Compute the change set between two model states, and prove it by applying it.
//!
//! ```text
//! cargo run --example changes --features cgmes3 -- <base-dir> <target-dir> [PROFILE]
//! ```
//!
//! IEC 61970-552's `dm:DifferenceModel` holds the descriptions to retract and those to
//! assert. Applying the computed change set to the base must reproduce the target.

use cim_kit::cgmes3::SCHEMA;
use cim_kit::diff::DiffOptions;
use cim_kit::prelude::*;

fn main() -> cim_kit::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [base_dir, target_dir, rest @ ..] = args.as_slice() else {
        eprintln!("usage: changes <base-dir> <target-dir> [PROFILE]");
        std::process::exit(2);
    };

    let base = Dataset::load_dir(SCHEMA, base_dir)?;
    let target = Dataset::load_dir(SCHEMA, target_dir)?;

    // Restricting the comparison to a profile uses the same rule the CIM/XML writer does,
    // so a change set limited to Steady State Hypothesis holds exactly what an SSH file
    // would and no equipment change leaks into it.
    let mut options = DiffOptions::default();
    if let Some(keyword) = rest.first() {
        let Some(p) = SCHEMA.profile_by_keyword(keyword) else {
            eprintln!("no profile {keyword:?}");
            std::process::exit(2);
        };
        options = options.profiles(p.mask());
    }

    let change = base.difference_to(&target, &options)?;
    eprintln!(
        "{} added, {} removed, {} changed — {} description(s) to retract, {} to assert",
        change.added,
        change.removed,
        change.changed,
        change.model.reverse.len(),
        change.model.forward.len()
    );
    // Apply it to a fresh copy of the base and check we arrive at the target.
    let mut replayed = Dataset::load_dir(SCHEMA, base_dir)?;
    let applied = replayed.apply_difference(&change.model)?;
    eprintln!("applied with {} finding(s)", applied.total());
    if options.profiles == 0 {
        // Only a whole-model change set is expected to reproduce the whole target.
        assert_eq!(replayed.content_id(), target.content_id());
        eprintln!("applied to the base, the change set gives the target");
    }

    cim_kit::writer::write_difference(
        SCHEMA,
        &change.model,
        std::io::BufWriter::new(std::io::stdout().lock()),
        &Default::default(),
    )
}
