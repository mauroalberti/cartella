# Changelog

All notable changes to Cartella. Versions follow [Semantic Versioning](https://semver.org);
the section of each version becomes the text of its release.

## [Unreleased]

### Changed
- Internal: the geographic parameters (CRS from WKT / EPSG, inverse projections) and
  the readers that do not draw (GeoTIFF headers, shapefile / dBase, GeoPackage, SEG-Y,
  delimited text, XYZ points) moved to two crates of the workspace, `crates/geocrs`
  and `crates/geoformats`; `geoformats` uses `geocrs`, never the reverse. No visible
  change.

## [0.2.0] — 2026-12-20

### Added
- Type filter next to the filter box: show only one type of dataset, kept while browsing
- *Find datasets* (Ctrl+Shift+F): search a folder and its subfolders by dataset type and
  by area (longitude / latitude box, overlapping or entirely inside, or the extent of the
  selected dataset); results with CRS, description, extent, size and date, sortable,
  click to show in the browser, export to CSV
- `sample_data/`: the synthetic files used for tests and screenshots, described file by file

### Changed
- Sample data: names of real wells, municipalities and companies used by mistake inside
  four files (and in `tools/make_samples.py`) replaced with invented ones; see
  `sample_data/README.md`

## [0.1.0] — 2026-12-19

First public release.

### Browsing
- Fast directory listing that keeps UNC paths (`\\server\share\…`); mapped drives are
  shown as UNC; copy paths as native, forward-slash, Python raw string, quoted or name only
- GIS datasets grouped with their sidecar files (shapefile, world files, .aux.xml…),
  expandable rows; layers and tables inside GeoPackages; layers of QGIS projects
  (.qgs, .qgz, .qlr) and ArcGIS Pro files (.aprx, .lyrx, .mapx) with their data sources
- Folder tree, favorites, recent folders, split view, filter with wildcards, type-ahead
- External disks and network mounts appear in the tree as soon as they are mounted

### Previews and metadata (no GDAL)
- Shapefile, GeoPackage, (Geo)Parquet / GeoArrow, GeoJSON, GeoTIFF / BigTIFF with
  overviews, ASCII grids, XYZ points and grids, CSV / text with coordinate columns,
  SEG-Y sections, LAS point clouds, PDF (first page), images
- CRS code and name, record counts, raster size, valid / NoData cells, extent, location
  on a world and a regional map
- Zoom, pan, back and full extent; sharp re-drawing of vector and point data;
  selectable color scales; values and attributes on hover, click to pin
- Statistics and histograms (rasters, attribute fields, SEG-Y amplitudes); histograms
  saved as PNG or SVG figures
- Large rasters without overviews rendered on request, with time estimate and progress

### Integration
- Open in QGIS (single instance, all selected datasets; sanitized environment), or add to
  the QGIS project already open through the bundled *Cartella Link* plugin
- Open with RustGIS, SAGA GIS, GRASS GIS (import into a dedicated GRASS project)
- Attribute tables exported to CSV (comma / semicolon / tab, UTF-8 BOM, X/Y for points)

### Appearance
- IBM Plex fonts, light and dark presets, accent color, background color or image
