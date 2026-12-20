//! Geographic parameters, kept apart from file formats: what a coordinate
//! reference system is (from WKT, an EPSG code or a name) and how to bring its
//! coordinates back to longitude / latitude.
//!
//! No file is read here and nothing outside the standard library is used.
//! Conversions to longitude / latitude apply no datum shift: they are meant for
//! location maps and searches by area, not for survey work.

pub mod crs;
pub mod proj;
