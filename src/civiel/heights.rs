//! A height reference is evidence from the source. Neither the horizontal
//! CRS, the drawing's location nor the interface language establishes one.

use std::collections::BTreeSet;

use ocs_plugin_api::host::codec::EntityType;

use crate::lang::tr;

// A point and every mesh of a surface carry their own reference. The
// record travels with the entity through clipboard and file operations.
const DATUM: &str = "oi.height.v1.datum";
const SYSTEM: &str = "oi.height.v1.system";

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeightReference {
    pub datum: String,
    pub system: String,
}

impl HeightReference {
    pub fn new(datum: &str, system: &str) -> Result<Self, String> {
        // Never silently shorten two distinct datums to the same XDATA value.
        for (key, value) in [(DATUM, datum.trim()), (SYSTEM, system.trim())] {
            if key.len() + 1 + value.len() > 255 || value.chars().any(char::is_control) {
                return Err(tr("hoogtereferentie past niet in de objectgegevens", "height reference cannot be stored in the object data").into());
            }
        }
        Ok(Self { datum: datum.trim().into(), system: system.trim().into() })
    }

    pub(super) fn nap() -> Self {
        Self { datum: "NAP".into(), system: "NAP height (EPSG:5709)".into() }
    }

    pub fn known(&self) -> bool {
        !self.datum.is_empty() || !self.system.is_empty()
    }

    pub(super) fn write(&self, pairs: &mut Vec<(&'static str, String)>) {
        if !self.datum.is_empty() {
            pairs.push((DATUM, self.datum.clone()));
        }
        if !self.system.is_empty() {
            pairs.push((SYSTEM, self.system.clone()));
        }
    }

    fn label(&self) -> String {
        match (self.datum.is_empty(), self.system.is_empty()) {
            (false, true) => self.datum.clone(),
            (true, false) => self.system.clone(),
            (false, false) => format!("{} ({})", self.datum, self.system),
            (true, true) => tr("onbekend", "unknown").into(),
        }
    }
}

/// Includes "unknown" when any contributing height has no declaration.
/// No contributions (e.g. a planar alignment) is distinct from that.
#[derive(Clone, Debug, Default)]
pub struct HeightReferences(BTreeSet<HeightReference>);

impl From<HeightReference> for HeightReferences {
    fn from(reference: HeightReference) -> Self {
        Self(BTreeSet::from([reference]))
    }
}

impl HeightReferences {
    pub(crate) fn include(&mut self, e: &EntityType) {
        use crate::object_data::value;
        self.0.insert(HeightReference {
            datum: value(e, DATUM).unwrap_or_default().into(),
            system: value(e, SYSTEM).unwrap_or_default().into(),
        });
    }

    pub(super) fn unspecified(&mut self) {
        self.0.insert(HeightReference::default());
    }

    pub fn common(&self) -> Result<HeightReference, String> {
        // The optional system name may be missing in one delivery of
        // the same datum. Distinct nonempty system names still conflict.
        let Some(first) = self.0.first() else { return Ok(HeightReference::default()) };
        let mut common = first.clone();
        for value in self.0.iter().skip(1) {
            if common.datum == value.datum && !common.datum.is_empty() && common.system.is_empty() {
                common.system.clone_from(&value.system);
            } else {
                let names = self.0.iter().take(4).map(HeightReference::label).collect::<Vec<_>>().join(", ");
                let more = if self.0.len() > 4 { ", …" } else { "" };
                return Err(format!("{} ({names}{more})", tr("verschillende hoogtereferenties", "different height references")));
            }
        }
        Ok(common)
    }
}
