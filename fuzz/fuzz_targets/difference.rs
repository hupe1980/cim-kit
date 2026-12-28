//! Any change set that can be read can be applied, and means the same after a round trip.
//!
//! The input is a change set and a model at once: whatever full-model content it holds is
//! the base, so statements have objects to land on.
#![no_main]

use cim_kit::cgmes3::SCHEMA;
use cim_kit::prelude::*;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let options = ReadOptions::lenient();
    let Ok((diff, _)) = cim_kit::reader::read_difference(SCHEMA, data, None, &options) else {
        return;
    };
    let mut base = Dataset::new(SCHEMA);
    let _ = cim_kit::reader::read_into(&mut base, data, None, &options);

    let mut target = base.clone();
    if target.apply_difference(&diff).is_err() {
        assert_eq!(
            target.content_id(),
            base.content_id(),
            "refused, and changed"
        );
        return;
    }

    // Whatever the change set did, the difference between the two states says it.
    let change = base
        .difference_to(&target, &Default::default())
        .expect("one vintage");
    let mut xml = Vec::new();
    if cim_kit::writer::write_difference(SCHEMA, &change.model, &mut xml, &Default::default())
        .is_err()
    {
        return;
    }
    let (read, _) = cim_kit::reader::read_difference(SCHEMA, xml.as_slice(), None, &options)
        .expect("output of the writer must be readable");
    assert_eq!(read.reverse, change.model.reverse);
    assert_eq!(read.forward, change.model.forward);
});
