//! Host-free GIS engine: coordinate systems, services and geometry. Nothing in
//! here knows about Open CAD Studio; `crate::emit` turns its output into
//! drawing entities.

pub mod ahn;
pub mod arcgis;
pub mod bag3d;
pub mod bgt;
pub mod bro;
pub mod caps;
pub mod catalog;
pub mod citygml;
pub mod cityjson;
pub mod crs;
pub mod files;
pub mod foto;
pub mod geocode;
pub mod geodata;
pub mod gwsw;
pub mod http;
pub mod klic;
pub mod klic_aanvraag;
pub mod klic_extra;
pub mod mvt;
pub mod ogcapi;
pub mod openfreemap;
pub mod osm;
pub mod pointcloud;
pub mod planning;
pub mod qgis;
pub mod raster;
pub mod rdnap;
pub mod rasterbestand;
pub mod servers;
pub mod site;
pub mod terrain;
pub mod vector;
pub mod wfs;
