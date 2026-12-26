use std::collections::{BTreeMap, BTreeSet, HashSet};

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::XDataValue;

use crate::{bridge, object_data};
use crate::lang::tr;

const DATUM: &str = "oi.height.v1.datum";
const SYSTEM: &str = "oi.height.v1.system";
const PRIOR_DATUM: &str = "oi.height.v1.prior.datum";
const PRIOR_SYSTEM: &str = "oi.height.v1.prior.system";
const INPUT_DATUM: &str = "oi.height.v1.input.datum";
const INPUT_SYSTEM: &str = "oi.height.v1.input.system";
const FIXED_DATUM: &str = "oi.height.v1.fixed.datum";
const FIXED_SYSTEM: &str = "oi.height.v1.fixed.system";
const FOLLOWS: &str = "oi.height.v1.follows";
const FOLLOWS_GROUND: &str = "ground";
pub(super) const OBSERVATIONS: &str = "punt_handles";

pub(super) fn observation_key(h: Handle) -> String {
    format!("{:X}", u64::from(h))
}

pub(crate) fn keep_declared(now: &EntityType, arriving: &mut EntityType) {
    let declared = HeightReference::from_object(now);
    let corrected = HeightReference::read(now, PRIOR_DATUM, PRIOR_SYSTEM).known();
    if declared.known() && (corrected || !HeightReference::from_object(arriving).known()) {
        declared.correct(arriving);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeightReference {
    pub datum: String,
    pub system: String,
    pub(super) partial: bool,
    as_ground: bool,
}

impl HeightReference {
    pub fn declared(datum: &str) -> Result<Self, String> {
        if datum.trim().is_empty() {
            return Err(tr("vul de hoogtereferentie in", "enter the height reference").into());
        }
        Self::new(datum, "")
    }

    pub fn new(datum: &str, system: &str) -> Result<Self, String> {
        for (key, value) in [(INPUT_DATUM, datum.trim()), (INPUT_SYSTEM, system.trim())] {
            if key.len() + 1 + value.len() > 255 || value.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
                return Err(tr("hoogtereferentie past niet in de objectgegevens", "height reference cannot be stored in the object data").into());
            }
        }
        Ok(Self { datum: datum.trim().into(), system: system.trim().into(), ..Self::default() })
    }

    pub(crate) fn nap() -> Self {
        Self { datum: "NAP".into(), system: "NAP height (EPSG:5709)".into(), ..Self::default() }
    }

    pub(crate) fn as_ground() -> Self {
        Self { as_ground: true, ..Self::default() }
    }

    pub(super) fn or_as_ground(&self) -> Self {
        if self.known() { self.clone() } else { Self::as_ground() }
    }

    fn is_lacking(&self) -> bool {
        self.partial || (!self.known() && !self.as_ground)
    }

    pub fn known(&self) -> bool {
        !self.datum.is_empty() || !self.system.is_empty()
    }

    pub(super) fn name(&self) -> &str {
        if self.datum.is_empty() { &self.system } else { &self.datum }
    }

    fn correct(&self, e: &mut EntityType) -> bool {
        let current = Self::from_object(e);
        if !current.partial && current.datum == self.datum {
            return false;
        }
        let mut pairs = Vec::new();
        if !Self::read(e, PRIOR_DATUM, PRIOR_SYSTEM).known() {
            current.write_as(&mut pairs, PRIOR_DATUM, PRIOR_SYSTEM);
        }
        self.write(&mut pairs);
        let data = &mut e.common_mut().extended_data;
        let mut record = data.get_record(bridge::XDATA_APP).cloned().unwrap_or_else(|| super::record(&[]));
        record.values.retain(|v| !matches!(v, XDataValue::String(s)
            if matches!(s.split_once('='), Some((DATUM | SYSTEM | INPUT_DATUM | INPUT_SYSTEM | FOLLOWS, _)))));
        record.values.extend(super::record(&pairs).values);
        data.upsert_record(record);
        true
    }

    fn read(e: &EntityType, datum: &str, system: &str) -> Self {
        let read = |key| crate::object_data::value(e, key).unwrap_or_default().trim().to_owned();
        Self { datum: read(datum), system: read(system), ..Self::default() }
    }

    pub(crate) fn from_object(e: &EntityType) -> Self {
        let mut r = Self::read(e, DATUM, SYSTEM);
        if !r.known() {
            r = Self::read(e, INPUT_DATUM, INPUT_SYSTEM);
            r.partial = r.known();
        }
        r.as_ground = !r.known()
            && (crate::object_data::value(e, FOLLOWS) == Some(FOLLOWS_GROUND)
                || ["corridor", "zijweg", "rotonde"].iter().any(|k| crate::object_data::value(e, k).is_some()));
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
        if self.as_ground {
            pairs.push((FOLLOWS, FOLLOWS_GROUND.into()));
        } else if self.partial {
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
        HeightReferences { stated: BTreeSet::from([self.clone(), other.clone()]), ..Default::default() }.for_calculation().map(|_| ())
    }

    pub(super) fn permits_fill(&self, source: &Self) -> bool {
        !self.known() || (source.known() && self.agrees(source))
    }

    pub(super) fn agrees(&self, other: &Self) -> bool {
        fn name(s: &str) -> String {
            let s = s.to_lowercase();
            if s.trim_end_matches('.').split('.').all(|t| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic()) {
                s.replace('.', "")
            } else {
                s
            }
        }
        if !self.datum.is_empty() && !other.datum.is_empty() {
            name(&self.datum) == name(&other.datum)
        } else {
            !self.system.is_empty() && name(&self.system) == name(&other.system)
        }
    }
}

pub struct HeightSelection {
    objects: Vec<EntityType>,
    points: usize,
    lines: Vec<(EntityType, Vec<HeightReference>)>,
    terrains: usize,
    current: HeightReference,
}

impl HeightSelection {
    pub fn read(handles: &[Handle]) -> Result<Self, String> {
        let mut references = HeightReferences::default();
        let mut objects = Vec::new();
        let mut points = 0;
        let mut terrains = HashSet::new();
        let terrain_key = |e: &EntityType| {
            (matches!(e, EntityType::Mesh(_) | EntityType::Polyline3D(_))
                && object_data::value(e, "terrein").is_some() && object_data::value(e, "driehoeken").is_some())
                .then(|| super::uitwisseling::record_key(e))
        };
        for entity in bridge::entities(handles)? {
            let e = entity.ok_or_else(|| tr("de selectie is gewijzigd", "the selection has changed"))?;
            if object_data::DrawingPoint::is_survey(&e) {
                points += 1;
            } else if let Some(key) = terrain_key(&e) {
                terrains.insert(key);
            } else {
                continue;
            }
            references.include(&e);
            objects.push(e);
        }
        if objects.is_empty() {
            return Err(tr("selecteer eerst meetpunten of een volledig terrein met grens", "select survey points or a complete terrain with its boundary first").into());
        }
        let current = references.resolve()?;
        if !terrains.is_empty() {
            let selected: HashSet<_> = handles.iter().copied().collect();
            if bridge::snapshot()?.model_space_entities().any(|e| !selected.contains(&e.common().handle)
                && terrain_key(e).is_some_and(|key| terrains.contains(&key))) {
                return Err(tr("selecteer alle delen van het terrein, inclusief de grens", "select every part of the terrain, including its boundary").into());
            }
        }
        let lines = if points > 0 { Self::coded_lines(&objects, handles)? } else { Vec::new() };
        Ok(Self { objects, points, lines, terrains: terrains.len(), current })
    }

    fn coded_lines(objects: &[EntityType], handles: &[Handle]) -> Result<Vec<(EntityType, Vec<HeightReference>)>, String> {
        let doc = super::document(&["punten", "codes"], handles)?;
        let selected: HashSet<_> = handles.iter().copied().collect();
        let named = |source: &EntityType, number: &str| format!("{}\u{1f}{number}", object_data::value(source, "bron").unwrap_or_default());
        let keys = |e: &EntityType| {
            let mut keys = vec![observation_key(e.common().handle)];
            keys.extend(object_data::value(e, "puntnummer").map(|n| named(e, n)));
            keys
        };
        let corrected: HashSet<_> = objects.iter().filter(|e| object_data::DrawingPoint::is_survey(e)).flat_map(keys).collect();
        let mut others = std::collections::HashMap::<_, Vec<HeightReference>>::new();
        for e in doc.model_space_entities().filter(|e| !selected.contains(&e.common().handle) && object_data::DrawingPoint::is_survey(e)) {
            for key in keys(e) {
                others.entry(key).or_default().push(HeightReference::from_object(e));
            }
        }
        let mut lines = Vec::new();
        for e in doc.model_space_entities().filter(|e| matches!(e, EntityType::Polyline3D(_)) && object_data::value(e, "code").is_some()) {
            let names: Vec<_> = match (object_data::value(e, OBSERVATIONS), object_data::value(e, "punten")) {
                (Some(ids), _) => ids.split(';').map(str::to_owned).collect(),
                (None, Some(numbers)) => numbers.split(';').map(|n| named(e, n)).collect(),
                (None, None) => continue,
            };
            let known = names.iter().all(|n| corrected.contains(n) || others.contains_key(n));
            if known && names.iter().any(|n| corrected.contains(n)) {
                let rest = names.iter().filter_map(|n| others.get(n)).flatten().cloned().collect();
                lines.push((e.clone(), rest));
            }
        }
        Ok(lines)
    }

    pub fn name(&self) -> &str {
        self.current.name()
    }

    pub fn description(&self) -> String {
        let current = if self.current.partial {
            format!("{} ({})", self.current.label(), tr("deels onbekend", "partly unknown"))
        } else {
            self.current.label()
        };
        let mut parts = Vec::new();
        if self.points > 0 {
            let unit = if self.points == 1 { tr("meetpunt", "survey point") } else { tr("meetpunten", "survey points") };
            parts.push(format!("{} {unit}", self.points));
        }
        if self.terrains > 0 {
            let unit = if self.terrains == 1 { tr("terrein", "terrain") } else { tr("terreinen", "terrains") };
            parts.push(format!("{} {unit}", self.terrains));
        }
        format!("{}  ·  {} {current}", parts.join(tr(" en ", " and ")), tr("Huidig peil", "Current reference"))
    }

    pub fn update(handles: &[Handle], previous: Option<&str>, datum: &str, unlock: bool) -> Result<String, String> {
        bridge::with_writes_held(|| Self::read(handles)?.apply(previous, datum, unlock))
    }

    fn apply(mut self, previous: Option<&str>, datum: &str, unlock: bool) -> Result<String, String> {
        let reference = HeightReference::declared(datum)?;
        let old = self.name();
        if previous.map_or(!old.is_empty() && old != reference.datum, |expected| expected != old) {
            let escaped = old.replace('"', "\"\"");
            return Err(format!("{} {}. {} VAN=\"{escaped}\".", tr("Huidig peil", "Current reference"), self.current.label(),
                tr("Controleer de bron en bevestig met", "Check the source and confirm with")));
        }
        let follows = |rest: &[HeightReference]| rest.iter().all(|r| !r.partial && r.datum == reference.datum);
        let lines = std::mem::take(&mut self.lines);
        self.objects.extend(lines.into_iter().filter(|(_, rest)| follows(rest)).map(|(e, _)| e));
        self.objects.retain_mut(|e| reference.correct(e));
        let label = tr("Hoogtereferentie", "Height reference");
        let n = if unlock && !self.objects.is_empty() {
            bridge::with_import_layers(label, None, |layers| {
                layers.unlock(self.objects.iter().map(|e| e.common().layer.clone()))?;
                bridge::update_entities(label, self.objects)
            })?
        } else {
            bridge::update_entities(label, self.objects).map_err(|why| {
                if why.contains("locked layer") {
                    tr("De selectie bevat vergrendelde lagen. Geef ze tijdelijk vrij voor deze correctie (ONTGRENDEL=ja).",
                       "The selection includes locked layers. Unlock them temporarily for this correction (ONTGRENDEL=yes).").into()
                } else {
                    why
                }
            })?
        };
        super::api::note("gewijzigd", n);
        super::api::note("hoogtereferentie", reference.datum.clone());
        Ok(format!("{} · {n} {}", reference.datum, tr("objecten bijgewerkt. Hoogtes zijn ongewijzigd.", "objects updated. Elevations are unchanged.")))
    }
}

const NAMED_LAYERS: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeightReferences {
    stated: BTreeSet<HeightReference>,
    lacking: BTreeMap<String, usize>,
}

impl From<HeightReference> for HeightReferences {
    fn from(reference: HeightReference) -> Self {
        Self { stated: BTreeSet::from([reference]), ..Self::default() }
    }
}

impl HeightReferences {
    pub(crate) fn include(&mut self, e: &EntityType) {
        self.add_for(e, HeightReference::from_object(e));
    }

    pub(crate) fn add_for(&mut self, e: &EntityType, reference: HeightReference) {
        if reference.is_lacking() {
            *self.lacking.entry(e.common().layer.clone()).or_default() += 1;
        }
        self.add(reference);
    }

    pub(crate) fn add(&mut self, reference: HeightReference) {
        self.stated.insert(reference);
    }

    pub(super) fn permit_fill(&self, source: &HeightReference) -> bool {
        self.stated.iter().all(|r| r.permits_fill(source))
    }

    pub(super) fn extend(&mut self, other: &Self) {
        self.stated.extend(other.stated.iter().cloned());
        for (layer, n) in &other.lacking {
            *self.lacking.entry(layer.clone()).or_default() += n;
        }
    }

    pub(super) fn resolve(&self) -> Result<HeightReference, String> {
        let known = self.stated.iter().filter(|r| r.known());
        let Some(first) = known.clone().max_by_key(|r| (!r.datum.is_empty(), !r.system.is_empty())) else {
            let only_designs = !self.stated.is_empty() && self.stated.iter().all(|r| r.as_ground);
            return Ok(if only_designs { HeightReference::as_ground() } else { HeightReference::default() });
        };
        let mut result = first.clone();
        for r in known {
            let linked = r.datum.is_empty() && !first.datum.is_empty()
                && self.stated.iter().any(|d| !d.datum.is_empty() && d.agrees(r));
            if !first.agrees(r) && !linked {
                return Err(format!("{} ({}, {})", tr("verschillende hoogtereferenties", "different height references"), first.label(), r.label()));
            }
            if !r.system.is_empty() && !r.system.eq_ignore_ascii_case(&first.system) {
                result.system.clear();
            }
        }
        result.partial = self.stated.iter().any(HeightReference::is_lacking);
        Ok(result)
    }

    fn missing(&self) -> String {
        let said = tr("Voor een deel van de hoogtes is de hoogtereferentie onbekend", "Some heights have no declared reference");
        if self.lacking.is_empty() {
            return format!("{said}.");
        }
        let mut layers: Vec<(&String, &usize)> = self.lacking.iter().collect();
        layers.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        let mut named: Vec<String> = layers.iter().take(NAMED_LAYERS).map(|(layer, n)| format!("{n}× {layer}")).collect();
        if layers.len() > NAMED_LAYERS {
            named.push(crate::lang::tr_format!("en {} andere lagen", "and {} other layers", layers.len() - NAMED_LAYERS));
        }
        format!("{said}: {}.", named.join(", "))
    }

    pub(crate) fn for_calculation(&self) -> Result<HeightReference, String> {
        let reference = self.resolve()?;
        if reference.partial {
            super::api::note("hoogtereferentie_melding", self.missing());
        }
        Ok(reference)
    }

    pub fn common(&self) -> Result<HeightReference, String> {
        let reference = self.resolve()?;
        if reference.partial {
            return Err(self.missing());
        }
        Ok(reference)
    }
}
