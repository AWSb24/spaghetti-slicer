# Contributing

## License and sources

Spaghetti Slicer is licensed under the GNU Affero General Public License, version 3 or later (AGPL-3.0-or-later); see [docs/decisions/0003-license-agpl.md](docs/decisions/0003-license-agpl.md). Until December 2026 it was licensed under MIT or Apache-2.0 and written under a clean-room rule; everything up to then was written without reference to other slicers' source code.

### What you may use

- Published papers, textbooks and articles on computational geometry and toolpath planning
- Documentation of other slicers, firmware (Marlin, Klipper, RepRap) and printer makers
- Observing the output of other slicers, for example comparing G-code or print results
- File format specifications (STL, 3MF)
- Your own experiments and measurements on a printer
- Code, profiles, start and end G-code and test data under a license that can be combined with AGPL-3.0: permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0), GPL-3.0, LGPL-3.0 and AGPL-3.0, each "or later" where the source says so. This includes Orca Slicer, Bambu Studio, PrusaSlicer, SuperSlicer and Slic3r (AGPL-3.0) and Cura (LGPL-3.0 and AGPL-3.0).

Not allowed: code under GPL-2.0 only or LGPL-2.1 only (they cannot be combined with AGPL-3.0), code without a license, and proprietary code such as Bambu Lab's network plugin or firmware.

### Record where things come from

When you add a non-trivial algorithm, profile values or printer G-code, say where they come from in the pull request description: a paper, a specification, a project and file with its license, or "own design". Code taken or translated from another project keeps its copyright notice; name the project, file and license in a comment above it and in the table below.

### Printer-specific G-code and profiles

Start sequences, end sequences and profile values may come from firmware documentation, manufacturer documentation, your own tests on the device or another slicer's profiles under a compatible license. State the source.

## Dependencies

New dependencies must be under a license that can be combined with AGPL-3.0 (MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0, Unicode, GPL-3.0, LGPL-3.0, AGPL-3.0). No GPL-2.0-only or LGPL-2.1-only dependencies. `slicer-core` must not gain dependencies on the file system, network or UI.

## Before you open a pull request

```bash
cargo fmt --all --check
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

All three must pass. New behaviour needs a test.

## Provenance of the existing code

| Area | Source |
|---|---|
| Mesh slicing (triangle–plane intersection, chaining by shared edges) | Standard computational geometry, own design |
| Mesh repair: closing holes (ear clipping after Meisters' two-ears theorem, plane normal by Newell's method), removing triangles without area (edge collapse and edge flip) | Textbook methods (O'Rourke, *Computational Geometry in C*; Botsch et al., *Polygon Mesh Processing*), own design |
| Mesh repair: checking hole patches against the rest of the mesh (uniform grid broad phase, edge-through-triangle test with orientation signs, pieces by union-find) | Standard computational geometry (uniform grids; segment–triangle intersection as in Möller–Trumbore / Ericson, *Real-Time Collision Detection*), own design |
| Polygon booleans and offsetting | `i_overlay` crate (MIT OR Apache-2.0); see `docs/decisions/0001-polygon-library.md` |
| Hatch infill (scanline with even-odd pairing) | Standard scanline fill, own design |
| Triangle infill (three hatchings 60° apart, the middle one shifted by half a spacing so that all three meet in points) | Own design |
| Gyroid infill (cross-section of sin x cos y + sin y cos z + sin z cos x = 0, traced with marching squares, saddles decided by the cell centre; length per area measured numerically) | Gyroid surface after A. H. Schoen (NASA TN D-5541, 1970) in its common trigonometric approximation; marching squares is the standard contouring method; own design. Clipping of the curves by `i_overlay` |
| Thinning gyroid polylines (Ramer-Douglas-Peucker on open lines) and turning the pattern by the infill angle | Douglas and Peucker, "Algorithms for the reduction of the number of points required to represent a digitized line or its caricature", The Canadian Cartographer 10(2), 1973; own design |
| Connected rectilinear infill (each line end joined to the next line end along the boundary of the area, if that stretch is at most two spacings long and its line is not yet taken) | Own design |
| Top/bottom detection (intersection with neighbouring layers) | Own design |
| Adaptive layer height (cusp height bounded with the triangle normals, layers ending on flat surfaces) | Cusp height from Dolenc and Mäkelä, "Slicing procedures for layered manufacturing techniques", Computer-Aided Design 26(2), 1994; planning own design |
| Extrusion amount (line width × layer height per millimetre) | Volume conservation, own design |
| STL parsing | Public STL format description |
| 3MF parsing | 3MF Core Specification and Production Extension (3MF Consortium, public); `zip` (MIT) and `quick-xml` (MIT) crates |
| Sliced project file for Bambu Lab printers (`.gcode.3mf`) | Worked out from a file exported by Bambu Studio (names of the parts, checksum file, description files). The X1C settings written into `Metadata/project_settings.config` (`crates/slicer-formats/src/bambu_x1c_settings.json`) are the values of an export of Bambu Studio 02.09 with its X1 Carbon, Standard 0.20 mm and Bambu PLA Basic profiles (`resources/profiles/BBL`, Copyright Bambu Lab, AGPL-3.0); which of them belong to every filament follows the filament option list of `src/libslic3r/Preset.cpp` (AGPL-3.0). MD5 from RFC 1321 |
| Build plates and object extruders of Bambu Studio projects | Worked out from the `Metadata/model_settings.config` part of project files written by the program; no source code read |
| Seam painting and `seam_points` | Idea (paint where the seam goes or must not go) from the user documentation of Orca Slicer and Bambu Studio (seam painting). Seams and supports are stored in an own documented form (`seam` and `support` attributes in namespace `urn:spaghetti-slicer:paint:2026`). Cutting painted triangles with each layer, following the lines within a reach, adding the nearest loop point, and the seam points: own design; no source code read |
| Project files of the desktop app (3MF objects and build items with transforms, own TOML part for settings and placements) | 3MF Core Specification and Open Packaging Conventions (content types, relationships); layout of the own part is an own design |
| HTTP server | `axum` and `tokio` (MIT), `uuid` (MIT OR Apache-2.0); API is an own design |
| Sending G-code to Moonraker and OctoPrint (`slicer-send`) | Public API documentation: Moonraker file manager and authorization pages (moonraker.readthedocs.io/en/latest/external_api/file_manager/, …/authorization/), OctoPrint file and general API pages (docs.octoprint.org/en/master/api/files.html, …/general.html); multipart body after RFC 7578; HTTP client `ureq` (MIT OR Apache-2.0) with `rustls`/`ring` (Apache-2.0/ISC/MIT) and the Mozilla root certificates from `webpki-roots` (CDLA-Permissive-2.0); never tried against a real printer |
| G-code commands | Marlin and RepRap G-code documentation |
| `;TYPE:` and `;LAYER_CHANGE` comments | Naming convention read by common G-code viewers, used for interoperability |
| Tree supports (contact points on a grid, branches leaning a bounded step per layer towards their nearest neighbour, pushed out of the model, merged when they touch, radius from the carried area; circles from own sine and cosine) | Idea of supports that start at sampled points and join on the way down within a bounded angle from Vanek, Galicia and Benes, "Clever Support: Efficient Support Structure Generation for Digital Fabrication", Computer Graphics Forum 33(5), 2014; algorithm own design |
| Support travels without retraction (travel round over supports and model if no longer than the travel a retraction takes as long as; branches joined over supports and model printed one after the other unless another one is nearer by that travel) | Own design |
| Support details: soluble supports reach upright walls under ledges (strip next to the wall only where the layer below the wall reaches as far), loops of interface pieces as interface, interface line direction by the depth in the interface stack (lowest layer across the support lines), columns kept out of blockers of every object (blockers grown upwards until the model ends them) | Own design |
| Several extruders: a region per extruder (the higher extruder takes overlaps), ordering that starts each layer with the extruder that ended the last one, tool change with `T<n>` and custom G-code, square prime tower shared line by line among the extruders changed to | `T<n>` from the Marlin G-code documentation; everything else own design |
| Rib wall, cone wall and rotation of the prime tower (`crates/slicer-fdm/src/tower_wall.rs`) | Ported from Orca Slicer (AGPL-3.0), `src/libslic3r/GCode/WipeTower2.cpp` (rib outline, corner rounding, cone base) and `GCode/WipeTower.cpp` (least depth by height), commit 73b509bae6e2c43388be1c17ec69117b35bbc3fa; rounded corners as Bézier curves instead of arcs |
| Order of the tool changes: cyclic order and first layer sequence (`crates/slicer-fdm/src/tool_order.rs`) | Follows Orca Slicer (AGPL-3.0), `src/libslic3r/GCode/ToolOrdering.cpp` (`parse_cyclic_order`, `reorder_extruders_for_minimum_flush_volume`), commit 73b509bae6e2c43388be1c17ec69117b35bbc3fa; the default order is our own |
| Thin walls and gap fill | Lines along the medial axis of a narrow region, as the Voronoi diagram of densely sampled outline points restricted to the region (discrete medial axis after Brandt and Algazi, "Continuous skeleton computation by Voronoi diagram", CVGIP: Image Understanding 55(3), 1992; medial axis after Blum 1967 and Lee, "Medial axis transformation of a planar shape", IEEE PAMI 4(4), 1982); Delaunay triangulation by incremental insertion (Bowyer, "Computing Dirichlet tessellations", and Watson, "Computing the n-dimensional Delaunay tessellation", both The Computer Journal 24(2), 1981) in Hilbert-curve order, with exact integer orientation and in-circle tests behind a floating-point filter whose error bound follows Shewchuk, "Adaptive precision floating-point arithmetic and fast robust geometric predicates", 1997; telling inside from outside by the sides of the outline edges, pruning spurs by how far they reach beyond the circle at their fork, joining forks within the larger circle, running free ends on, cutting where the region is narrower than half a line width, and widths from twice the distance to the outline scaled to the region's area: own design. Skip test by Steiner's formula for parallel sets; own design |
| Folded walls in regions one to two lines wide | Morphological opening (shrink, then grow back) of a wall's centre area finds where its loop's sides lie closer than a line; textbook mathematical morphology (Serra), own design |
| XY compensation of outlines and holes | Offsetting outer contours and holes separately after slicing; own design |
| Reading the painting of Orca Slicer, Bambu Studio and PrusaSlicer (`paint_seam`, `paint_supports`, `paint_color`, `custom_seam`, `custom_supports`, `mmu_segmentation`: hex string read from its end, four bits per node depth first, split sides in the low two bits, state in the upper two with 3 meaning 3 more than the next four bits) | Format of PrusaSlicer (`src/libslic3r/TriangleSelector.cpp`, `TriangleSelector::deserialize`; `src/libslic3r/Model.cpp`, `FacetsAnnotation`; AGPL-3.0), kept by Orca Slicer and Bambu Studio; a whole triangle taking the state that covers most of it own design |
| Mesh booleans, splitting into pieces, ray and closest-point queries | Own design from textbook methods: segment–triangle crossing by orientation signs (Möller and Trumbore 1997; Ericson, *Real-Time Collision Detection*), closest point on a triangle (Ericson 5.1.5), inside and outside by the generalized winding number (Jacobson et al. 2013, solid angle after Van Oosterom and Strackee 1983), degenerate cases resolved by a small perturbation in the spirit of Simulation of Simplicity (Edelsbrunner and Mücke 1990), faces of the plane graph and ear clipping; no slicer source code read |
| Reading OBJ, AMF and SVG; extruding flat shapes with holes (`slicer_core::primitives::extrude_shapes`) | Own design from the published formats: Wavefront OBJ (`v`, `f`, negative indices), AMF (ISO/ASTM 52915: units, volumes with materials, constellations with `deltax`… and `rx`…), SVG 1.1 and 2 (path data grammar, transforms, units, `fill-rule`; arcs after appendix B.2.4 of SVG 1.1, end point to centre parameterization). Holes joined to the outer ring by a visible edge before ear clipping (Eberly, *Triangulation by Ear Clipping*, 2002); no slicer source code read |
| Support painting | Idea from the user documentation of Orca Slicer and Bambu Studio (support painting); the painted part of each triangle per layer, seen from above, joining the areas of blockers and enforcers own design |
| Skirt and draft shield around the prime tower and on a raft | Orca's user documentation of skirt and prime tower (no option for the tower found, so it is always included); the shield standing on the raft's skirt through raft and model own design |
| Raft | Adhesion aid as described in slicer user documentation (base, sparse and solid layers under the model, a gap above); layer plan, densities and footprint own design |
| Raft with the extruders of the supports, soluble top | Orca's user documentation (raft printed with the support/raft filaments, raft contact distance ignored for a soluble interface); the prime tower reaching through a raft that changes tools own design |
| Infill combination with modifiers and height ranges | Own design: combined areas per sparse-infill setting class, groups split where a range changes the sparse infill |
| Accelerations per line type, per object and height range | Setting names as in Orca's user documentation; `M204 S` and `SET_VELOCITY_LIMIT ACCEL=` from the Marlin and Klipper command docs; which values follow the object (line types) and which stay the plate's (travel, first layer) own design |
| Line widths per line type | Setting names as in Orca's user documentation and profiles of the user; wall offsets and spacing own design |
| Thick bridges | Setting name and purpose (more reliable, rougher bridges) from Orca's user documentation; round strands of the nozzle diameter, their spacing and material own design |
| Brim types and ears | Setting names and values as in Orca's user documentation; holes from the outline less the slice, ears as discs at the sharpest point of every corner own design |
| Klipper corners in the time estimate following the acceleration set per line (junction deviation from `square_corner_velocity` and each move's own acceleration, the smaller a·d of the two moves at a corner) | 90° corner at the square corner velocity from Klipper's Config Reference; centripetal model ("approximated centripetal acceleration") named in Klipper's Kinematics document; per-move combination own design |
| Scarf joint seam | Idea, setting names, the start height above the layer below, no scarf on the first layer and in vase mode from Orca's user documentation (seam settings); the linear ramp with the flow following the height, the cover pass with the missing flow, the steps split at equal lengths and holes told by orientation own design; `scarf_joint_flow_ratio` and `seam_slope_entire_loop` named and described in Orca's user documentation, applied to both passes over the ramp own design; `seam_slope_conditional`, `scarf_angle_threshold` and `scarf_overhang_threshold` named and described in Orca's user documentation, the angle at each corner measured between the points one line width before and after it along the loop and compared by its cosine, and the overhang as the line middle against the layer below grown or shrunk by the share of the width own design |
| Combined sparse infill | Setting names as in Orca's user documentation; grouping the layers from the second one up and printing what is sparse on all of them on the topmost own design |
| Maximum volumetric speed | Setting name and meaning (volume of filament melted per second, caps the print speed) from Orca's user documentation; volume per line from the extruded cross-section (width, height, flows) and the order with the layer time slowdown own design; one limit per filament as Orca profiles list them, applied per extruder with the general limit for extruders without one own design |
| Maximum external volumetric speed | Setting name (`filament_max_external_volumetric_speed`), 0 = off and the line types it covers (outer walls, overhang walls, external bridges, top surfaces that are not ironed) from Orca's user documentation (material volumetric speed limitation); "not ironed" as "no ironing of the same object on that layer" own design |
| Extrusion rate smoothing (`max_volumetric_extrusion_rate_slope`, `..._segment_length`) | Setting names, unit mm³/s², 0 = off, the default segment length of 3 mm, splitting lines into pieces of that length and slowing them, ramps before and after the slower feature and arc fitting off while it is on from Orca's user documentation (speed settings, advanced); the chains of lines joined without travel, the forward and backward pass in q² (d(q²)/ds = 2·S·A, as in a motion planner's v² = v0² + 2·a·s), each piece at the flow of its middle and the ends of chains at travels own design; no source code read |
| Machine limits from Orca profiles; jerk of Z and E in the estimate | Key names (`machine_max_speed_*`, `machine_max_acceleration_*` incl. `_extruding`, `_retracting`, `_travel`, `machine_max_jerk_*`, `machine_max_junction_deviation`) from Orca's user documentation (motion ability) and the user's own project files in `corpus/`, read as data; the first value of each list is the normal mode as the task states; per-axis jerk of Z and E (`M205 Z`/`E`) from the Marlin documentation, the limit v·|Δaxis share| ≤ jerk own design |
| Wall speed by overhang band | Setting names, the four bands of the line width that hangs (10 %, 25 %, 50 %, 75 %), 0 meaning no slowdown and the `enable_overhang_speed` switch from Orca's user documentation (speed settings) and its settings labels; testing line middles against the layer below grown by (share − 0.5) line widths, evening out each band within the one below, and the precedence over `overhang_speed` own design |
| Only one wall on top surfaces | Setting name as in Orca's user documentation; trimming the inner walls by the area with nothing above and the three-width limit own design; joining the cut ends of neighbouring inner walls (shortest links first, no cycles, link inside the outer wall) own design |
| Avoid crossing walls: within an island the straight line, and the shorter way along the island's edge wherever it leaves the island; between islands (an island in the hole of another one) one hop over open air, straight from a thinned-out corner of one island to the nearest point of the other or bent once round a pushed-out corner of an island in the way, the shortest whole travel found with the straight distances as a lower bound; where every such hop is blocked, a shortest path (A* with the straight distance to the target as heuristic) through a visibility graph of the pushed-out corners of the islands in the way, limited to the corners nearest to the straight way, with legs that keep half the clearance from other islands (segment-to-segment distance); the travel at a layer change routed the same way in the new layer | Visibility graphs and A*: textbook motion planning (de Berg et al., *Computational Geometry*, ch. 15; Hart, Nilsson and Raphael 1968); use here own design |
| Desktop app | `eframe`/`egui` (MIT OR Apache-2.0), `rfd` (MIT); layout own design |
| Layout and colours of the desktop app | Observed as a user (screenshots of running programs, labels, workflows); colours measured by hand; own icons and own drawing; see `docs/decisions/0002-ui-clean-room-reference.md` |
| 3D view (orbit camera, look-at and perspective matrices, flat shading) | Textbook OpenGL matrices as documented for `gluLookAt`/`gluPerspective`; drawn with `glow`/`egui_glow` (MIT OR Apache-2.0, already used by eframe); own design |
| Browser build of the desktop app | eframe's web runner; `wasm-bindgen`, `wasm-bindgen-futures`, `js-sys`, `web-sys`, `web-time` (MIT OR Apache-2.0); downloads through a Blob URL and slicing in a module Web Worker after the MDN Web API documentation; own byte format between page and worker |
| Time estimate: jerk per axis (`M205 X`/`Y`, `max_jerk_x`/`_y`, combined as an ellipse), retraction acceleration (`M204 R`, `max_accel_retracting`), limits of tool change G-code holding for the layers after it, custom G-code starting at the writer's last acceleration and feed rate, the first travel from where the start G-code ends; Klipper's heater waits (`M109`/`M190` waiting both ways, `SET_HEATER_TEMPERATURE`, `TEMPERATURE_WAIT`) | Marlin `M204`/`M205` and Klipper G-Codes documentation; the ellipse and the rest of the model own design |
| Default start and end G-code | Generic Marlin commands, not taken from any profile |
| Calibration prints (temperature tower with `M104` per block, retraction length per band of height, flow per block; test models and the changes made to the written G-code) | Own design; `M104` from the Marlin G-code documentation |
| Resin layer images (scanline fill with non-zero winding, supersampling) | Standard scanline fill, own design |
| PNG writer for resin layers | PNG specification (ISO/IEC 15948); `flate2` and `crc32fast` crates (MIT OR Apache-2.0) |
| Resin print archive (`.sla.zip`) | Own design, described in `docs/sla-format.md` |
| JPEG texture decoder (Huffman, dequantisation, inverse DCT with a fixed table of cosines, linear chroma upsampling, YCbCr to RGB in fixed point) | ITU-T T.81 and the JFIF colour equations; own integer implementation. The test images were made with Pillow and compared with its (libjpeg) decoding; no decoder source code read |
| Photon Mono X print file (`.pwmx`) | Worked out only from six print files Anycubic Photon Workshop wrote for the user's printer (`corpus/`, not in the repository), described in `docs/pwmx-format.md`; no description or source code of others used |
| Extrusion rate smoothing on external walls only; machine limits not emitted for Klipper profiles; bottom interface layers counted from the top | Setting names and behaviour from Orca's user documentation; the walls that ramp, and the interface stacks standing on the model found by where they end without support below, own design |
| Extruder order per layer by the least purge (greedy nearest neighbour over `flush_volumes`) | Own design |
| Resin supports under cavity ceilings (found from the layers) and sideways drain holes | Own design |
| Anycubic Photon Mono X screen and build volume | Manufacturer's product page |
| Resin supports, raft and hollowing (grid support points, cone tips, 45° braces, hollowing as erosion by a ball, drain holes at cavity minima) | Own design; erosion from textbook mathematical morphology |
| Resin supports standing on the model (foot as an upside-down tip cone on the highest upward surface below) | Own design; the setting is named after "support on build plate only" in the PrusaSlicer and Orca Slicer user documentation |
| Resin drain holes at chosen points (vertical hole to the nearest cavity above or below, cavities joined across layers by union-find) | Own design; union-find from textbook disjoint-set forests |
| Automatic resin orientation (288 turns about Y and X in 15° steps, score = supported area + 10 mm × height) | Own design |
| Import of Orca Slicer profiles | Key names and value formats read from profiles a user saved in Orca Slicer, as data files; no source code or shipped profile read |
| Arranging objects on the plate (shelf packing of bounding boxes) | Next-fit decreasing height: Coffman, Garey, Johnson, Tarjan, "Performance bounds for level-oriented two-dimensional packing algorithms", SIAM J. Comput. 9(4), 1980 |
| Exact no-fit polygons of non-convex outlines | Minkowski sums by convex decomposition: Agarwal, Flato, Halperin, "Polygon decomposition for efficient construction of Minkowski sums", Computational Geometry 21(1-2), 2002; the cache per pair and turn and the shared crossing points own design |
| Slicing projects of the desktop app in the command line tool and the server (`slicer_fdm::project`) | Own design: the app's own project format and placement code, moved into `slicer-fdm` unchanged except for deterministic sine and cosine (`sin_cos_degrees`) in turns |
| Start, end and tool change G-code of the Bambu Lab X1C profile (`profiles/printers/bambu-x1c.toml`) | Adapted from Bambu Studio 02.09, `resources/profiles/BBL/machine/Bambu Lab X1 Carbon 0.4 nozzle template machine_start_gcode.json`, `machine_end_gcode.json` and `change_filament_gcode.json`, layer change, timelapse and pause G-code from `fdm_bbl_3dp_001_common.json`, Copyright Bambu Lab, AGPL-3.0; placeholders rewritten, sounds, first layer scan, flow calibration, AMS flush settings, fans during the change and flushing by colour left out |
| 3MF colours: gradients and textures to extruders, nearest filament colour, modifier extruders | 3MF Materials and Properties Extension 1.2.1 (texture space with (0, 0) lower left, `tilestyle` values, colour gradients linear in sRGB) and Core specification (`p1` for base materials); modifier extruders as `<metadata key="extruder">` of a `<part>` in the user's own Bambu Studio projects. Colour at the triangle centre, nearest colour by RGB distance and the region split are own design; PNG decoding by the `png` crate |
| Objects with layers of their own printed together (`slicer_fdm` stacks), per-object XY compensation, support distance and reached flat surfaces in adaptive layers | Own design: every stack of objects generated as on its own plate and the layers merged by height with per-line heights; the support gap as a layer boundary below flat surfaces facing down; no slicer source read |
| Regions of bodies whose triangles ask for several extruders (`slicer_fdm::painted`) | Own design: the body goes to the extruder with most of its surface; the others take bands of wall depth on the solid side of their cut segments (with a triangle between consecutive bands) and their triangles clipped to a slab of shell thickness, seen from above |
| Template language of custom G-code (`slicer_printers::template`) | Translation of `PlaceholderParser.cpp` of Orca Slicer (AGPL-3.0, Copyright the Orca Slicer, Bambu Studio and PrusaSlicer authors) |
| Variables of a print for custom G-code and temperatures around start G-code (`slicer_gcode::preset`, `with_temperatures`) | Meaning and formulas from `GCode.cpp` and `GCodeWriter.cpp` of Orca Slicer and Bambu Studio (AGPL-3.0) |
| Printer presets, option types and defaults (`crates/slicer-printers/data/printers.zip`) | `resources/profiles` and `PrintConfig.cpp` of Orca Slicer and Bambu Studio (AGPL-3.0, Copyright Bambu Lab and the authors of Orca Slicer and of the profiles); the commits are in the data's `index.json` |

The initial implementation was written with an AI coding assistant, without consulting the source code of other slicers.

## License of contributions

Contributions are licensed under AGPL-3.0-or-later, the license of the project.
