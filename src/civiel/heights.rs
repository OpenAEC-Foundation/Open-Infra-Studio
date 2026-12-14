//! A height reference is evidence from the source. Neither the horizontal
//! CRS, the drawing's location nor the interface language establishes one.

use std::collections::BTreeSet;

use ocs_plugin_api::host::codec::EntityType;

use crate::lang::tr;

const DATUM: &str = "oi.height.v1.datum";
const SYSTEM: &str = "oi.height.v1.system";
// A breakline without metadata can be used alongside a declared survey.
// Keep that survey's constraint on later calculations without attributing
// a datum to the whole resulting surface.
const INPUT_DATUM: &str = "oi.height.v1.input.datum";
const INPUT_SYSTEM: &str = "oi.height.v1.input.system";
// A measured pipe invert or fixed manhole level can feed the next design.
// The last result may also contain estimates and manual overrides.
const FIXED_DATUM: &str = "oi.height.v1.fixed.datum";
const FIXED_SYSTEM: &str = "oi.height.v1.fixed.system";

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeightReference {
    pub datum: String,
    pub system: String,
    pub(super) partial: bool,
}

impl HeightReference {
    /// An explicit user declaration. A blank argument cannot silently
    /// turn a referenced import into an unreferenced one.
    pub fn declared(datum: &str) -> Result<Self, String> {
        if datum.trim().is_empty() {
            return Err(tr("vul de hoogtereferentie in", "enter the height reference").into());
        }
        Self::new(datum, "")
    }

    pub fn new(datum: &str, system: &str) -> Result<Self, String> {
        // Leave space for the longer keys even when a value first enters
        // on a point. Never truncate two different datums to the same name.
        for (key, value) in [(INPUT_DATUM, datum.trim()), (INPUT_SYSTEM, system.trim())] {
            if key.len() + 1 + value.len() > 255 || value.chars().any(char::is_control) {
                return Err(tr("hoogtereferentie past niet in de objectgegevens", "height reference cannot be stored in the object data").into());
            }
        }
        Ok(Self { datum: datum.trim().into(), system: system.trim().into(), partial: false })
    }

    pub(super) fn nap() -> Self {
        Self { datum: "NAP".into(), system: "NAP height (EPSG:5709)".into(), partial: false }
    }

    pub fn known(&self) -> bool {
        !self.datum.is_empty() || !self.system.is_empty()
    }

    fn read(e: &EntityType, datum: &str, system: &str) -> Self {
        let read = |key| crate::object_data::value(e, key).unwrap_or_default().trim().to_owned();
        Self { datum: read(datum), system: read(system), partial: false }
    }

    fn from_object(e: &EntityType) -> Self {
        let mut r = Self::read(e, DATUM, SYSTEM);
        if !r.known() {
            r = Self::read(e, INPUT_DATUM, INPUT_SYSTEM);
            r.partial = r.known();
        }
        r
    }

    pub(super) fn fixed(e: &EntityType) -> Self {
        Self::read(e, FIXED_DATUM, FIXED_SYSTEM)
    }

    fn write_as(&self, pairs: &mut Vec<(&'static str, String)>, datum: &'static str, system: &'static str) {
        if !self.datum.is_empty() {
            pairs.push((datum, self.datum.clone()));
        }
        if !self.system.is_empty() {
            pairs.push((system, self.system.clone()));
        }
    }

    pub(super) fn write(&self, pairs: &mut Vec<(&'static str, String)>) {
        if self.partial {
            self.write_as(pairs, INPUT_DATUM, INPUT_SYSTEM);
        } else {
            self.write_as(pairs, DATUM, SYSTEM);
        }
    }

    pub(super) fn write_fixed(&self, pairs: &mut Vec<(&'static str, String)>) {
        self.write_as(pairs, FIXED_DATUM, FIXED_SYSTEM);
    }

    pub(super) fn label(&self) -> String {
        match (self.datum.is_empty(), self.system.is_empty()) {
            (false, true) => self.datum.clone(),
            (true, false) => self.system.clone(),
            (false, false) => format!("{} ({})", self.datum, self.system),
            (true, true) => tr("onbekend", "unknown").into(),
        }
    }

    pub(super) fn check_against(&self, other: &Self) -> Result<(), String> {
        HeightReferences(BTreeSet::from([self.clone(), other.clone()])).for_calculation().map(|_| ())
    }

    /// A remote source may fill gaps in legacy drawings. With declared
    /// observations the source must establish the same reference.
    pub(super) fn permits_fill(&self, source: &Self) -> bool {
        !self.known() || (source.known() && self.agrees(source))
    }

    fn agrees(&self, other: &Self) -> bool {
        // Compare names without changing the spelling in the file. Only
        // initials lose their dots (N.A.P.). Numbers keep decimal points.
        fn name(s: &str) -> String {
            let s = s.to_lowercase();
            if s.trim_end_matches('.').split('.').all(|t| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic()) {
                s.replace('.', "")
            } else {
                s
            }
        }
        // A datum establishes the zero. Different display names for its
        // vertical CRS are common, e.g. with and without an EPSG suffix.
        // A system-only declaration needs a matching system on both sides.
        if !self.datum.is_empty() && !other.datum.is_empty() {
            name(&self.datum) == name(&other.datum)
        } else {
            !self.system.is_empty() && name(&self.system) == name(&other.system)
        }
    }
}

/// No contributions (a planar alignment) is distinct from a height with
/// no declaration. Multiple mesh tiles of a surface usually add just once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeightReferences(BTreeSet<HeightReference>);

impl From<HeightReference> for HeightReferences {
    fn from(reference: HeightReference) -> Self {
        Self(BTreeSet::from([reference]))
    }
}

impl HeightReferences {
    pub(crate) fn include(&mut self, e: &EntityType) {
        self.0.insert(HeightReference::from_object(e));
    }

    pub(crate) fn add(&mut self, reference: HeightReference) {
        self.0.insert(reference);
    }

    pub(super) fn extend(&mut self, other: &Self) {
        self.0.extend(other.0.iter().cloned());
    }

    pub(crate) fn unspecified(&mut self) {
        self.add(HeightReference::default());
    }

    fn resolve(&self) -> Result<HeightReference, String> {
        let known = self.0.iter().filter(|r| r.known());
        // Prefer an input declaring both names, so a datum-only and a
        // system-only delivery can be reconciled by explicit evidence.
        let Some(first) = known.clone().max_by_key(|r| (!r.datum.is_empty(), !r.system.is_empty())) else {
            return Ok(HeightReference::default());
        };
        let mut result = first.clone();
        for r in known {
            if !first.agrees(r) {
                return Err(format!("{} ({}, {})", tr("verschillende hoogtereferenties", "different height references"), first.label(), r.label()));
            }
            // Only advertise a system name shared by the contributors.
            if !r.system.is_empty() && !r.system.eq_ignore_ascii_case(&first.system) {
                result.system.clear();
            }
        }
        result.partial = self.0.iter().any(|r| !r.known() || r.partial);
        Ok(result)
    }

    fn missing() -> &'static str {
        tr("Voor een deel van de hoogtes is de hoogtereferentie onbekend.", "Some heights have no declared reference.")
    }

    /// Keep a hand-drawn breakline usable. Only explicit disagreement
    /// prevents a calculation. No height conversion is implied.
    pub(super) fn for_calculation(&self) -> Result<HeightReference, String> {
        let reference = self.resolve()?;
        if reference.partial {
            super::api::note("hoogtereferentie_melding", Self::missing());
        }
        Ok(reference)
    }

    /// A file-wide declaration needs positive evidence for every height.
    pub fn common(&self) -> Result<HeightReference, String> {
        let reference = self.resolve()?;
        if reference.partial {
            return Err(Self::missing().into());
        }
        Ok(reference)
    }
}
