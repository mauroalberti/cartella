# Cartella

A fast, slim, GIS-aware file browser in the spirit of the old ArcCatalog.
Single executable, no installation, no GDAL.

Built for working on Windows network shares: **UNC paths stay UNC**
(`\\server\share\...`), and mapped drives (`Z:\...`) are converted to their UNC
form, so every path you copy works for everyone.

![screenshot](docs/screenshot.png)

## Download

Ready-made binaries (Windows and Linux x86-64) are attached to each
[release](https://gitlab.com/mauroalberti/cartella/-/releases). Unpack and run
`cartella.exe` (Windows) or `cartella.sh` (Linux); nothing to install.
The Windows executable is not code-signed yet: SmartScreen may ask for confirmation
(*More info › Run anyway*).

## Features

- The address bar shows the selected dataset (main file) or the current folder;
  *Copy path* copies what is shown.
- **UNC first.** Paste or type `\\server\share\dir`, `Z:\dir`, `//server/share`,
  `file://...` or a quoted path; mapped drives are resolved to UNC
  (`WNetGetConnectionW`). Pasting a path anywhere in the window (Ctrl+V) goes there;
  if it is a file, its folder opens with the file selected.
- **Copy paths in the format you need:** native, forward slashes (Python/QGIS),
  Python raw string `r"..."`, quoted, name only, or all files of a dataset.
  Works on multiple selections (one path per line).
- **Datasets, not files.** Shapefiles are shown as one item (`.shx .dbf .prj .cpg .sbn ...`
  attached as sidecars), rasters with their world files / `.aux.xml` / `.ovr`,
  `.gdb` folders as File Geodatabases.
- **Virtual mosaics**: *⊞ Mosaic the N GeoTIFFs* (folder panel, or with several rasters
  selected) joins single-band GeoTIFFs with the same CRS and pixel size into one raster
  without writing anything: it appears in the list as *Virtual mosaic* with preview
  (re-rendered from the tiles when you zoom, values read at full resolution), statistics,
  location, CRS and *Open in QGIS*. Tiles on different grids (e.g. each with its own
  fractional origin) are put on a grid aligned to multiples of the pixel size and
  resampled bilinearly, as GDAL does; in overlaps the later tile wins and NoData never
  hides data. *Save mosaic…* writes it, only if you want, as a GDAL VRT (a small text
  file pointing to the tiles) or as one GeoTIFF (Float32, 256 × 256 tiles, Deflate with
  floating-point predictor, internal overviews). Saved VRTs open in Cartella as mosaics.
- **Inside zip archives**: a `.zip` opens like a folder (double click, or its path in
  the address bar: `…\delivery.zip\rasters`). Listing does not extract anything; the
  selected dataset is extracted with its sidecars into a temporary cache, so details,
  previews and statistics work as usual. QGIS receives `/vsizip/` paths.
- **Expandable datasets**: the triangle (or →/←) shows the files that make up a
  dataset (`.shx`, `.dbf`, `.prj`, `.tfw`, `.aux.xml`, `.ovr`, …) with a description;
  each one can be selected, previewed (e.g. the `.prj` text), opened or copied.
- **Key facts at a glance** above the details: CRS as EPSG code + full name,
  feature/record count, geometry type, fields; for rasters columns × rows, total cells,
  valid and NoData cells, bands, data type, pixel size.
- **Tabbed details**: Preview · Location · Info · Fields · Attributes · Layers ·
  Statistics · CRS · Files (only the ones that apply).
- **Statistics without GDAL**: raster bands are streamed tile by tile (exact counts,
  min/max/mean/std, median, histogram; overview-based or partial when the file is huge);
  attribute fields of shapefiles/dBase and GeoPackage layers (nulls, distinct values,
  numeric stats, histogram, most frequent values); SEG-Y amplitudes (incl. RMS).
- **Instant metadata** (only headers are read, so it stays fast on network shares):
  - Shapefile: geometry type, feature count, extent, CRS (with EPSG inferred from
    common ESRI names), encoding, fields, first 100 attribute rows
  - GeoPackage / SQLite: layers, geometry types, row counts, CRS, extent, row preview
  - GeoTIFF / BigTIFF: size, bands, data type, compression, tiling, overviews,
    EPSG, NoData, pixel size, extent; world files; `.prj` / `.aux.xml` CRS
  - ERDAS Imagine (`.img`, HFA; pure Rust): size, bands, data type, blocks and
    compression, NoData, map info, projection (WKT or EPSG from the projection
    parameters), statistics per band; uncompressed and run-length compressed data
  - ESRI ASCII grid header
  - SEG-Y: EBCDIC/ASCII textual header, binary header, trace count,
    inline/crossline and CDP X/Y of first and last trace
  - LAS: LiDAR header (version, points, extent) or well-log text
  - Parquet / GeoParquet (pure Rust, no Arrow/GDAL; Snappy, Gzip, Zstd, LZ4, Brotli):
    rows, row groups, schema with min/max/nulls from the footer statistics, GeoParquet
    `geo` metadata (CRS from PROJJSON, bbox, geometry types), first rows, WKB geometry
    preview, location and column statistics
  - XYZ point files (`.xyz`, `.pts`; space, tab, comma or semicolon; header lines
    skipped): points colored by Z, and DEM view with hillshade (regular grids detected
    automatically, scattered points binned with gap filling), Z statistics
  - Text / CSV / DAT: encoding detection (UTF-8, Windows-1252, ...),
    delimiter sniffing, text or table preview
- **Data preview** (rendered in the background, never blocks the UI):
  vector geometries of shapefiles and GeoPackage layers (one color per layer),
  GeoTIFF and ERDAS Imagine rasters (RGB, or color ramp + hillshade for single-band data such as DEMs,
  using internal overviews for large files), ESRI ASCII grids,
  SEG-Y sections (variable density), LAS point clouds (sampled, colored by elevation)
- **CSV / text with coordinates**: delimited files whose header has x/y[/z], lon/lat,
  easting/northing (also `Est`/`Nord`, `quota`, units like `Est (m)`, decimal commas) get a
  *Map* view (points colored by Z, plus an interpolated *Surface*) and a location map
- **Color scales** for value-colored previews (DEMs and single-band rasters, XYZ / CSV points,
  SEG-Y, LAS): Auto, Terrain, Viridis, Magma, Turbo, Spectral, Red-Yellow-Blue,
  Blue-White-Red, Blues, Greys (remembered between sessions)
- **Identify**: click on the preview to read the attributes of a feature (shapefile,
  GeoPackage, GeoParquet — the feature is highlighted), the full row of a CSV point, X/Y/Z of
  XYZ points, the cell value of rasters / DEM surfaces, or the amplitude of SEG-Y samples
- **Enlarge the preview**: *Enlarge* opens the preview in a window of its own, which can be
  maximized or moved to another screen; it follows the selection and keeps zoom, pan and
  the value read-out
- **Type filter**: the drop-down next to the filter box shows only one type of dataset
  (Shapefile, GeoTIFF, GeoPackage…; folders stay visible), and stays active while you move
  between folders
- **Find datasets** (*Find…*, Ctrl+Shift+F): search a folder and its subfolders for datasets
  of the chosen types and, optionally, those overlapping (or entirely inside) an area given
  in longitude / latitude, or the extent of the selected dataset. Results list type,
  folder, CRS, a short description, extent, size and date; a click shows the dataset in the
  browser, a double-click opens it, *Export CSV…* writes the table (paths, CRS, native and
  lon/lat extent, size, modification date)
- **Export table…**: attribute tables of shapefiles / dBase, GeoPackage layers and (Geo)Parquet
  to CSV (comma, semicolon or tab; optional UTF-8 BOM for Excel; X/Y columns for point layers)
- **Histogram figures**: *Save figure…* in the Statistics tab writes a PNG (1800 × 1120 px)
  or an SVG with axes, mean / median and summary statistics
- **Large rasters without overviews**: instead of reading gigabytes automatically, the
  Preview tab shows a *Render preview* button with the estimated time (measured by decoding a
  few blocks); only the strips / tiles that contain sampled pixels are read, with progress
  bar and Cancel
- **PDF**: first page preview, page count, page size (A4, A3… detected), title / author
- **External disks and network mounts** (USB / external drives under /media, /run/media,
  /mnt, CIFS / NFS / SSHFS shares, GVfs, macOS /Volumes, new Windows drive letters) appear
  in the folder tree as soon as they are mounted
- **Open with… RustGIS, SAGA GIS, GRASS GIS** (auto-detected, or set the path in ☰).
  GRASS: the datasets are imported (r.import / v.import) into the project
  `~/grassdata/cartella_<name>`, created with the CRS of the first file, then the GRASS GUI opens
- **Add to the running QGIS**: with the bundled *Cartella Link* QGIS plugin
  (☰ › Install QGIS plugin, then enable it once in QGIS), *Open in QGIS* adds the datasets
  to the project already open instead of starting a new QGIS. The plugin source is in
  `qgis_plugin/cartella_link`
- **Layers inside files**: GeoPackage rows expand (▸ / →) into their feature layers and
  tables; each layer can be selected on its own (preview, attributes, statistics of that
  layer), opened in QGIS alone (double-click) or its URI copied
- **Project layers**: QGIS projects (.qgs, .qgz, .qlr) and ArcGIS Pro files (.aprx, .lyrx,
  .mapx) expand into their layers, grouped as in the layer tree; selecting a layer shows the
  dataset behind it (relative paths resolved), missing sources are flagged, database / web
  layers show their connection string; double-click jumps to the source file
- **GeoJSON** (also .json and newline-delimited .geojsonl / .geojsons): preview, location,
  inferred field types, attribute table, statistics, identify and CSV export; CRS from the
  legacy `crs` member, with a warning when coordinates are not lon/lat
- **Identify on hover**: values of rasters / DEM / SEG-Y and attributes of features appear in a
  small tooltip under the pointer; click to pin them (with Copy) next to the point
- **Preview zoom**: mouse wheel (at the pointer) or the `+` / `−` buttons, drag to pan,
  *Back* (previous view) and *Full extent* (also double-click); vector data and point
  views (XYZ, CSV) are re-drawn sharply at every zoom level. The interpolated *Surface*
  is offered only when scattered points cover their area (not for lines of points)
- **Location map**: world view and regional zoom with the layer extent, plus the
  approximate lon/lat extent. Built-in inverse projections (no PROJ): geographic,
  Transverse Mercator / UTM (WGS84, ED50, ETRS89, RDN2008), Gauss-Boaga (Monte Mario),
  Web Mercator, Lambert Conformal Conic, from `.prj` WKT or EPSG codes
- **Appearance**: five themes (Paper — default —, Sand light; Slate, Midnight, Graphite dark),
  accent color, custom background color (text and accent colors adapt automatically so they stay readable), text size, *Reset changes* / *Restore defaults*, and an optional background image:
  right-click any GeoTIFF, PNG or JPEG → *Set as background* (softly blurred, with
  translucent panels and adjustable opacity). Typeface: IBM Plex Sans / Mono (embedded).
- Remote sensing: Landsat Collection 2 GeoTIFF bands (fill value 0 treated as NoData),
  Sentinel-2 COGs, Sentinel-1 GRD GeoTIFFs (extent from ground control points).
  Sentinel-2 `.jp2` (JPEG 2000) bands are not decoded yet.
- Files are opened with their default application (e.g. QGIS) in a **clean environment**:
  conda / virtualenv / Python variables of the terminal Cartella was started from are
  not passed on, so QGIS starts without sip / PyQt / PROJ errors.
- **Folder tree** in the sidebar (Explorer style): drives, UNC shares and the folders
  of the open panes; expands to the current folder by itself, lazy loading in the
  background, right-click to copy the path or add a favorite.
- **Split view** (button *Split* or F3): two folder panes side by side, Tab switches
  the active pane; the details panel follows the active one.
- Favorites (rename, reorder), drives (with UNC of network drives), recent folders
- Filter with text or wildcards (`*.shp *.tif`), "GIS datasets only" view
- Natural sorting, type-ahead, back/forward, mouse back/forward buttons,
  drag a file from Explorer onto the window to jump to it
- Light/dark theme, settings and window size remembered

What it deliberately does **not** do: read the content of File Geodatabases,
reproject data, or edit anything.

## Sample data

[`sample_data/`](sample_data/) holds small synthetic files in every supported format, the
same ones shown in the screenshots; its README describes each file.

## Keyboard

| Key | Action |
|---|---|
| Ctrl+C / Ctrl+Shift+C | Copy selected path(s) / with forward slashes |
| Ctrl+V | Go to the path in the clipboard |
| Ctrl+L / Ctrl+F | Address bar / filter |
| Ctrl+Shift+F | Find datasets (type, area) |
| Ctrl+D | Add current folder to favorites |
| Enter, double-click | Open (folders: enter) |
| Backspace, Alt+Up | Parent folder |
| Alt+Left / Alt+Right | Back / forward |
| F5 | Refresh |
| F3 / Tab | Split view / switch pane |
| → / ← | Show / hide the files of a dataset |
| Letters | Jump to name |

## Build (Windows)

1. Install Rust from <https://rustup.rs> (MSVC toolchain; it will offer to install
   the Visual Studio Build Tools if missing).
2. In the project folder:

   ```
   cargo build --release
   ```

3. The program is `target\release\cartella.exe` (one file, about 20 MB). Copy it anywhere.

The C runtime is linked statically (`.cargo/config.toml`), and SQLite is compiled in,
so the exe has no DLL dependencies beyond Windows itself.

**Without a local Rust install:** the CI pipelines build everything — GitLab
(`.gitlab-ci.yml`, Windows cross-compiled with MinGW) and GitHub
(`.github/workflows/build.yml`, native Windows build). See [RELEASING.md](RELEASING.md).

Linux/macOS builds also work (`cargo build --release`).

Optional: `cartella.exe "\\server\share\folder"` opens that folder (or selects that file).

## Settings

Stored by eframe in the user profile (on Windows under `%APPDATA%\Cartella`).

## Code layout

| File | Content |
|---|---|
| `src/app.rs` | UI (egui): toolbar, sidebar, file list, details panel |
| `src/paths.rs` | path normalization, mapped drive → UNC, copy formats, natural sort, filter |
| `src/scan.rs` | background directory listing, dataset grouping, type classification |
| `src/icons.rs` | vector icons painted with egui |
| `src/theme.rs` | fonts, color presets, accent, translucent panels |
| `src/launch.rs` | open files with the default application in a sanitized environment |
| `src/tree.rs` | sidebar folder tree |
| `src/meta/mosaic.rs` | virtual mosaics: building from list items, registry, preview and zoom re-rendering, statistics |
| `src/vfs.rs` | browsing inside zip archives: listing, extraction cache, `/vsizip/` paths |
| `src/background.rs` | background image decoding, downscaling and blur |
| `src/render.rs` | small software rasterizer, world basemap, locator maps, color ramps |
| `src/meta/stats.rs` | statistics: streaming raster bands, attribute fields, SEG-Y amplitudes |
| `src/meta/parquet.rs` | Parquet / GeoParquet reader |
| `src/meta/xyz.rs` | XYZ points / grids |
| `src/meta/preview.rs` | geometry readers (shp, GeoPackage WKB), raster/SEG-Y/LAS previews |
| `assets/world.bin` | Natural Earth 1:50m land and borders (public domain), simplified |
| `src/find.rs` | dataset search (types, lon/lat box) and CSV export of the results |
| `src/app/find_ui.rs` | *Find datasets* window and type filter |
| `src/meta/extent.rs` | CRS, extent and one-line description of a dataset |
| `src/meta/*` | metadata, previews and statistics per dataset (uses the two crates below) |
| `crates/geocrs` | geographic parameters: CRS from WKT / EPSG / name, inverse projections to lon/lat; no dependencies |
| `crates/geoformats` | file formats: GeoTIFF headers, raster mosaics (VRT read / write, rendering of any window), GeoTIFF writer, ERDAS Imagine (HFA), shapefile / dBase, GeoPackage, SEG-Y, delimited text, XYZ points; uses `geocrs` |

## License

MIT. IBM Plex fonts: SIL Open Font License (`assets/fonts/OFL-IBM-Plex.txt`). The world basemap is derived from [Natural Earth](https://www.naturalearthdata.com) (public domain).
