//! Checker IDs use the compiler's existing codes. Keep wording out of lookups.
use serde::Serialize;

mod a_d;
mod e_m;
mod n_z;

pub const SCHEMA: &str = "axiom.diagnostic.v1";

#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: &'static str,
    pub summary: &'static str,
    pub fix: &'static str,
}

impl Entry {
    const fn new(id: &'static str, summary: &'static str, fix: &'static str) -> Self {
        Self { id, summary, fix }
    }
}

pub fn catalog() -> impl Iterator<Item = &'static Entry> {
    a_d::ENTRIES.iter().chain(e_m::ENTRIES).chain(n_z::ENTRIES)
}

pub fn lookup(id: &str) -> Option<&'static Entry> {
    catalog().find(|entry| entry.id == id)
}

pub(super) const DOC_ADDED: Entry = Entry::new(
    "DOC_ADDED",
    "Public API added.",
    "Review the new public declaration and its docs before updating the baseline.",
);

pub(super) const DOC_CHANGED: Entry = Entry::new(
    "DOC_CHANGED",
    "Public API changed.",
    "Restore the previous API or review the changes and regenerate the baseline.",
);

pub(super) const DOC_EMPTY_EXAMPLE: Entry = Entry::new(
    "DOC_EMPTY_EXAMPLE",
    "Empty Axiom example.",
    "Add code inside the example or remove the empty fence.",
);

pub(super) const DOC_MISSING: Entry = Entry::new(
    "DOC_MISSING",
    "Public declaration has no documentation.",
    "Add a /// summary above the declaration.",
);

pub(super) const DOC_NO_EXAMPLE: Entry = Entry::new(
    "DOC_NO_EXAMPLE",
    "Public callable has no nonempty Axiom example.",
    "Add a fenced ```axiom example showing a call.",
);

pub(super) const DOC_REMOVED: Entry = Entry::new(
    "DOC_REMOVED",
    "Public API removed.",
    "Restore the public declaration or document the removal and update the baseline.",
);

pub(super) const DOC_UNKNOWN_PARAM: Entry = Entry::new(
    "DOC_UNKNOWN_PARAM",
    "A @param tag refers to an unknown parameter.",
    "Use a parameter name from the signature or remove the stale tag.",
);
