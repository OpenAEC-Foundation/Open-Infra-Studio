use std::borrow::Cow;

use ocs_plugin_api::host::codec::{entities::Dimension, CadDocument, EntityType, Vector3};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};

use crate::recorded_measures;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Heights {
    metres_drawn_as_one: f64,
}

const GRID: f64 = 1e10;

impl Heights {
    pub(crate) fn drawn_with(metres_drawn_as_one: f64) -> Heights {
        Heights { metres_drawn_as_one }
    }

    fn same_as_plan(self) -> bool {
        self.metres_drawn_as_one == 1.0
    }

    pub(crate) fn to_drawing(self, z: f64) -> f64 {
        if self.same_as_plan() { z } else { (z * self.metres_drawn_as_one * GRID).round() / GRID }
    }

    pub(crate) fn from_drawing(self, z: f64) -> f64 {
        z / self.metres_drawn_as_one
    }

    pub(crate) fn of(self, mut e: EntityType) -> EntityType {
        if !self.same_as_plan() {
            self.read_entity(&mut e);
        }
        e
    }

    fn read_entity(self, e: &mut EntityType) {
        change_heights(e, |z| self.from_drawing(z));
        recorded_measures::of(e, |record| recorded_measures::read(record, self.metres_drawn_as_one));
    }

    fn write_entity(self, e: &mut EntityType) {
        change_heights(e, |z| self.to_drawing(z));
        recorded_measures::of(e, recorded_measures::write);
    }

    pub(crate) fn drawn(self, e: &EntityType) -> Cow<'_, EntityType> {
        self.changed(e, |z| z * self.metres_drawn_as_one)
    }

    fn changed(self, e: &EntityType, height: impl Fn(f64) -> f64) -> Cow<'_, EntityType> {
        if self.same_as_plan() {
            return Cow::Borrowed(e);
        }
        let mut e = e.clone();
        change_heights(&mut e, height);
        Cow::Owned(e)
    }

    pub(crate) fn print(self, e: &EntityType) -> u64 {
        print(&bincode::serialize(self.changed(e, |z| self.to_drawing(z)).as_ref()).unwrap_or_default())
    }

    pub(crate) fn printed(self, e: EntityType, bytes: &[u8]) -> (EntityType, u64) {
        if self.same_as_plan() {
            return (e, print(bytes));
        }
        let e = self.of(e);
        let print = self.print(&e);
        (e, print)
    }

    pub(crate) fn written(self, mut request: PluginRequest) -> PluginRequest {
        if !self.same_as_plan() {
            let write = |e: &mut EntityType| self.write_entity(e);
            match &mut request {
                PluginRequest::AddEntity(e) | PluginRequest::UpdateEntity(e) => write(e),
                PluginRequest::AddEntities(all) | PluginRequest::UpdateEntities(all) | PluginRequest::UpdateEntitiesTransaction { entities: all, .. } => all.iter_mut().for_each(write),
                PluginRequest::WriteRecord { record, .. } => recorded_measures::write(record),
                _ => {}
            }
        }
        request
    }

    pub(crate) fn read_document(self, doc: &mut CadDocument) {
        self.change_document(doc, |e| self.read_entity(e));
    }

    pub(crate) fn write_document(self, doc: &mut CadDocument) {
        self.change_document(doc, |e| self.write_entity(e));
    }

    fn change_document(self, doc: &mut CadDocument, change: impl Fn(&mut EntityType)) {
        if self.same_as_plan() {
            return;
        }
        let standing: Vec<_> = doc.model_space_entities().map(|e| e.common().handle).collect();
        for handle in standing {
            if let Some(e) = doc.get_entity_mut(handle) {
                change(e);
            }
        }
    }

    pub(crate) fn read(self, mut response: PluginResponse) -> PluginResponse {
        if !self.same_as_plan() {
            let read = |e: &mut EntityType| self.read_entity(e);
            match &mut response {
                PluginResponse::GetEntitiesBatchResult(Ok(all)) => all.iter_mut().flatten().for_each(read),
                PluginResponse::EntityPage(Ok(page)) => page.entities.iter_mut().for_each(read),
                PluginResponse::Document(doc) => self.read_document(doc),
                PluginResponse::Record(Some(record)) => recorded_measures::read(record, self.metres_drawn_as_one),
                _ => {}
            }
        }
        response
    }
}

fn print(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3))
}

fn change_heights(e: &mut EntityType, height: impl Fn(f64) -> f64) {
    let set = |z: &mut f64| *z = height(*z);
    let level = |normal: &Vector3| normal.x == 0.0 && normal.y == 0.0;
    match e {
        EntityType::Point(p) => {
            set(&mut p.location.z);
            set(&mut p.thickness);
        }
        EntityType::Line(l) => {
            set(&mut l.start.z);
            set(&mut l.end.z);
            set(&mut l.thickness);
        }
        EntityType::Circle(c) if level(&c.normal) => {
            set(&mut c.center.z);
            set(&mut c.thickness);
        }
        EntityType::Arc(a) if level(&a.normal) => {
            set(&mut a.center.z);
            set(&mut a.thickness);
        }
        EntityType::Ellipse(c) if level(&c.normal) => set(&mut c.center.z),
        EntityType::Polyline(p) => p.vertices.iter_mut().for_each(|v| set(&mut v.location.z)),
        EntityType::Polyline2D(p) if level(&p.normal) => {
            set(&mut p.elevation);
            set(&mut p.thickness);
            p.vertices.iter_mut().for_each(|v| set(&mut v.location.z));
        }
        EntityType::Polyline3D(p) => {
            set(&mut p.elevation);
            p.vertices.iter_mut().for_each(|v| set(&mut v.position.z));
        }
        EntityType::LwPolyline(p) if level(&p.normal) => {
            set(&mut p.elevation);
            set(&mut p.thickness);
        }
        EntityType::Text(t) if level(&t.normal) => {
            set(&mut t.insertion_point.z);
            set(&mut t.thickness);
            if let Some(at) = &mut t.alignment_point {
                set(&mut at.z);
            }
        }
        EntityType::MText(t) => set(&mut t.insertion_point.z),
        EntityType::Spline(s) => s.control_points.iter_mut().chain(&mut s.fit_points).for_each(|p| set(&mut p.z)),
        EntityType::Hatch(h) if level(&h.normal) => set(&mut h.elevation),
        EntityType::Solid(s) if level(&s.normal) => {
            [&mut s.first_corner, &mut s.second_corner, &mut s.third_corner, &mut s.fourth_corner].into_iter().for_each(|p| set(&mut p.z));
            set(&mut s.thickness);
        }
        EntityType::Face3D(f) => [&mut f.first_corner, &mut f.second_corner, &mut f.third_corner, &mut f.fourth_corner].into_iter().for_each(|p| set(&mut p.z)),
        EntityType::Insert(i) if level(&i.normal) => {
            set(&mut i.insert_point.z);
            for a in &mut i.attributes {
                set(&mut a.insertion_point.z);
                set(&mut a.alignment_point.z);
            }
        }
        EntityType::AttributeEntity(a) if level(&a.normal) => {
            set(&mut a.insertion_point.z);
            set(&mut a.alignment_point.z);
        }
        EntityType::Leader(l) => l.vertices.iter_mut().for_each(|p| set(&mut p.z)),
        EntityType::Mesh(m) => m.vertices.iter_mut().for_each(|p| set(&mut p.z)),
        EntityType::PolyfaceMesh(m) => m.vertices.iter_mut().for_each(|v| set(&mut v.location.z)),
        EntityType::PolygonMesh(m) => m.vertices.iter_mut().for_each(|v| set(&mut v.location.z)),
        EntityType::RasterImage(i) => set(&mut i.insertion_point.z),
        EntityType::Dimension(d) => {
            let base = d.base_mut();
            [&mut base.definition_point, &mut base.text_middle_point, &mut base.insertion_point].into_iter().for_each(|p| set(&mut p.z));
            match d.as_mut() {
                Dimension::Linear(l) => [&mut l.first_point, &mut l.second_point, &mut l.definition_point].into_iter().for_each(|p| set(&mut p.z)),
                Dimension::Aligned(l) => [&mut l.first_point, &mut l.second_point, &mut l.definition_point].into_iter().for_each(|p| set(&mut p.z)),
                _ => {}
            }
        }
        _ => {}
    }
}
