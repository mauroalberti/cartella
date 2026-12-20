//! File formats: where each format keeps its information, and reading it.
//! What a coordinate reference system *is* belongs to `geocrs`; the readers here
//! only find the CRS text or code in the file and hand it over.

pub mod gpkg;
pub mod gtiff_write;
pub mod hfa;
pub mod mosaic;
pub mod points;
pub mod segy;
pub mod shp;
pub mod text;
pub mod tiff;
