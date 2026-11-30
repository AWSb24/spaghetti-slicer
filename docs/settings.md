# Settings

Generated from the code by `cargo test -p slicer-profiles --test reference`; do not edit by hand.

Numbers are in the unit of the Unit column (empty for counts and factors). A settings file is TOML and only needs the keys it changes. Limits marked with * depend on other settings; the values shown hold for the defaults.

| Key | Default | Unit | Allowed | Meaning |
|---|---|---|---|---|
| `technology` | fdm |  | `fdm` | The kind of printer these settings are for. Only filament printers exist so far; settings for anything else are rejected. |
| `bed_size_x` | 220 | mm | 10 to 2000 | Printable bed width (X). |
| `bed_size_y` | 220 | mm | 10 to 2000 | Printable bed depth (Y). |
| `max_print_height` | 250 | mm | 1 to 2000 | Maximum print height (Z). |
| `nozzle_diameter` | 0.4 | mm | 0.1 to 2 | Nozzle diameter. |
| `flavor` | marlin |  | `marlin`, `klipper` | G-code dialect. |
| `extrusion_mode` | relative |  | `relative`, `absolute` | Whether extrusion amounts in the G-code are relative or absolute. |
| `arc_fitting` | false |  | `true`, `false` | Whether runs of short extrusion moves that lie on a circle are written as one arc (`G2` clockwise, `G3` counter-clockwise) instead of many straight `G1` lines: smaller files and smoother curves. Klipper needs `[gcode_arcs]` in `printer.cfg` for it. |
| `arc_tolerance` | 0.01 | mm | 0.001 to 0.5 | With `arc_fitting`: how far any point of the original lines (and the middle of every line) may lie from the arc that replaces them. |
| `label_objects` | false |  | `true`, `false` | Whether the G-code names the objects on the plate, so that the printer can leave one out while printing (Klipper's `EXCLUDE_OBJECT_DEFINE`/`_START`/`_END`, Marlin's `M486`). The objects are called `object_1`, `object_2` and so on, in the order they were given. |
| `thumbnails` |  | px | sizes like `48x48,300x300`, empty for none | Pictures of the plate to put into the G-code header, as sizes in pixels separated by commas, such as `48x48,300x300`; empty for none. They are PNG images in the comment blocks (`; thumbnail begin`) that Klipper front-ends (Mainsail, Fluidd), OctoPrint plugins and many printer screens show. |
| `extruder_count` | 1 |  | 1 to 16 | Number of extruders (tools or filament slots) of the printer. With more than one, every object prints with the extruder it names (Bambu Studio projects) and the G-code changes tools with `T<n>`; with one, everything prints with the lowest extruder the objects name. |
| `filament_diameter` | 1.75 | mm | 1 to 3.5 | Filament diameter. |
| `filament_density` | 1.24 | g/cm³ | 0.1 to 20 | Filament density in g/cm³, used for the weight estimate. |
| `flow_ratio` | 1 |  | 0.5 to 2 | Multiplier on the extruded amount. |
| `nozzle_temp` | 210 | °C | 0 to 500 | Nozzle temperature after the first layer. |
| `nozzle_temp_first_layer` | 215 | °C | 0 to 500 | Nozzle temperature on the first layer. |
| `bed_temp` | 60 | °C | 0 to 200 | Bed temperature after the first layer. |
| `bed_temp_first_layer` | 60 | °C | 0 to 200 | Bed temperature on the first layer. |
| `fan_speed` | 100 | % | 0 to 100 | Part cooling fan speed in percent. |
| `fan_off_layers` | 1 |  | 0 or more | Number of initial layers printed with the fan off. |
| `full_fan_speed_layer` | 0 |  | 0 to 10000 | Layer, counted from 1, from which the fan runs at full speed: on the layers between `fan_off_layers` and this one it rises evenly, so that the first layers cool gently. 0 turns the fan full on right after `fan_off_layers`. |
| `bridge_fan_speed` | 100 | % | 0 to 100 | Part cooling fan speed in percent while printing bridges. |
| `fan_layer_time` | 0 | s | 0 to 600 | Layers that take less than this many seconds get more fan than `fan_speed`, the more the shorter they are, up to `fan_max_speed` at `min_layer_time` (or at no time at all without it). 0 turns it off. |
| `fan_max_speed` | 100 | % | 0 to 100 | Fan speed in percent for the shortest layers, see `fan_layer_time`. |
| `overhang_fan_speed` | 100 | % | 0 to 100 | Fan speed in percent while printing overhanging walls, see `overhang_speed`. |
| `support_interface_fan_speed` | -1 | % | -1 to 100 | Fan speed in percent while printing the dense support interface, for example 100 so that it bonds less to the model and comes off more easily; -1 keeps the fan of the layer. |
| `min_layer_time` | 0 | s | 0 to 600 | Shortest time in seconds a layer may take, so that it can cool before the next one goes on top; smaller layers are printed slower. 0 turns it off. |
| `min_print_speed` | 10 | mm/s | 1 to 1000 | Slowest speed in mm/s that `min_layer_time` slows extrusion down to. |
| `max_volumetric_speed` | 0 | mm³/s | 0 to 1000 | Most filament in mm³/s the hot end can melt: every extruding move is slowed down so that its line (width times height, with the flow of bridges, ironing and `flow_ratio`) takes no more volume per second. 0 sets no limit. |
| `filament_max_volumetric_speed` |  | mm³/s | numbers from 0 to 1000 like `15,8`, one per extruder, empty for none | `max_volumetric_speed` of every extruder in mm³/s, separated by commas in the order of the extruders, for filaments that melt at different rates; 0 sets no limit for that extruder. Extruders without an entry keep `max_volumetric_speed`, entries beyond `extruder_count` are ignored. |
| `max_external_volumetric_speed` | 0 | mm³/s | 0 to 1000 | Most filament in mm³/s for the visible outside of the part, which many materials print glossy only below a certain flow: outer walls, overhanging walls, bridges and top surfaces that are not ironed (on a layer where no ironing of their object follows) are slowed down so that they take no more volume per second, on top of `max_volumetric_speed`. 0 sets no limit. |
| `filament_max_external_volumetric_speed` |  | mm³/s | numbers from 0 to 1000 like `15,8`, one per extruder, empty for none | `max_external_volumetric_speed` of every extruder in mm³/s, separated by commas in the order of the extruders; 0 sets no limit for that extruder. Extruders without an entry keep `max_external_volumetric_speed`. |
| `max_volumetric_extrusion_rate_slope` | 0 | mm³/s² | 0 to 100000 | Fastest change of the volume extruded per second, in mm³/s² (extrusion rate smoothing): where a line follows another without a travel between them and takes filament at a different rate, the faster one is cut into pieces of `max_volumetric_extrusion_rate_slope_segment_length` that slow down towards the slower one and speed up again after it, so that the flow changes by no more than this per second. Only slows down; arcs are not fitted while it is on. 0 turns it off. |
| `max_volumetric_extrusion_rate_slope_segment_length` | 3 | mm | 0.5 to 100 | Length in mm of the pieces of `max_volumetric_extrusion_rate_slope`: shorter pieces give smoother ramps and more G-code. |
| `pressure_advance` | 0 |  | 0 to 2 | Pressure advance (linear advance) factor written at the start of the print: `M900 K` for Marlin, `SET_PRESSURE_ADVANCE` for Klipper. 0 leaves the printer's own value. |
| `filament_colours` |  |  | colours like `#FF8000,#202020`, one per extruder, empty for none | Colour of the filament of every extruder, as `#RRGGBB` separated by commas in the order of the extruders, such as `#FF8000,#202020`; empty for none. With more than one extruder (`extruder_count`) at most one colour per extruder; extruders without one keep their colour from the built-in palette. With one extruder any number is accepted (as projects of Bambu Studio bring them) and the first one is used. Thumbnails draw every object in the colour of its extruder, a `.gcode.3mf` names the colour of every filament, and `flush_from_colours` derives purge volumes from them. Changes nothing in the G-code itself. |
| `filament_type` |  |  | kinds like `PLA,PETG`, one per extruder, empty for none | Kind of the filament of every extruder, such as `PLA` or `PETG`, separated by commas in the order of the extruders; empty for none. Letters, digits, spaces and `+-_.` only; at most one per extruder as with `filament_colours`. Only written to the `.gcode.3mf` container (`PLA` where none is given). |
| `layer_height` | 0.2 | mm | 0.02 to 0.4 * | Layer height. |
| `first_layer_height` | 0.2 | mm | 0.02 to 0.4 * | Height of the first layer. |
| `adaptive_layers` | false |  | `true`, `false` | Whether layers after the first one get thinner where the surface of the model is shallow and thicker where it is steep, between `min_layer_height` and `max_layer_height`. `layer_height` then only sets the thickness of the top and bottom shells (`top_layers` or `bottom_layers` times `layer_height`) and the steepest overhang that needs no support. |
| `min_layer_height` | 0.1 | mm | 0.02 to 0.3 * | Thinnest layer with adaptive layers, used where the surface is nearly flat. On a sloped surface layers are only so thick that the steps they leave are no higher than on a flat one printed at this height. |
| `max_layer_height` | 0.3 | mm | 0.02 to 0.4 * | Thickest layer with adaptive layers, used where the walls are steep. |
| `adaptive_layer_quality` | 100 | % | 0 to 100 | How closely adaptive layers follow a sloped surface, in percent: 100 keeps the steps on a slope no higher than on a flat surface printed at `min_layer_height`; 0 allows steps as high as `max_layer_height`, so that layers only get thinner to end on flat surfaces. In between, the allowed step height lies in proportion between the two. |
| `layer_height_max_change` | 0 | % | 0 to 100 | Largest change of the layer height from one layer to the next with adaptive layers or layer heights of height ranges, in percent of the thinner of the two: at 20 a layer is at most 1.2 times as thick or as thin as the one below, so that a change from thick to thin layers is spread over several layers, which get thinner before thin ones are needed, never thicker than asked for. 0 sets no limit. The first layer keeps its own height and is not included. |
| `line_width` | 0.45 | mm | 0.24 to 1 * | Width of one extruded line. |
| `first_layer_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the first layer, usually a little wider than `line_width` so that it sticks better; on a raft the width of its lowest layer. 0 prints the first layer at `line_width`. |
| `outer_wall_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the outer wall; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `inner_wall_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the inner walls; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `sparse_infill_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the sparse infill; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `solid_infill_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the solid infill inside the model and of the bottom surface; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `top_surface_line_width` | 0 | mm | 0 to 1 * | Width of the lines of the top surfaces; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `support_line_width` | 0 | mm | 0 to 1 * | Width of the lines of supports and their interface layers; 0 takes `line_width`. The first layer prints at `first_layer_line_width` instead, if that is set. |
| `wall_loops` | 2 |  | 1 to 50 | Number of wall loops. |
| `wall_order` | inner_outer |  | `inner_outer`, `outer_inner` | Order in which the walls of a layer are printed. |
| `seam_position` | rear |  | `rear`, `corner`, `nearest`, `random` | Where the walls of a layer start and end. |
| `seam_slope_type` | none |  | `none`, `external`, `all` | Scarf joint seam: which closed wall loops start low and rise to the height of their layer over `seam_slope_min_length` with the flow growing in proportion to the height above the layer below, and at their end go over that ramp again with the flow shrinking, so that the two ends overlap like a scarf joint and no seam shows. Never on the first layer or in vase mode. |
| `seam_slope_start_height` | 0 | mm | 0 to 10 | Height in millimetres above the layer below where the ramp of a scarf joint starts; 0 starts on the layer below, the layer height or more turns the ramp off. |
| `seam_slope_min_length` | 20 | mm | 0 to 1000 | Length in millimetres of the ramp of a scarf joint along the loop, at most the whole loop; 0 turns the scarf joint off. |
| `seam_slope_steps` | 10 |  | 1 to 1000 | Number of equal steps the ramp of a scarf joint is divided into; the flow follows the height from step to step. |
| `seam_slope_inner_walls` | false |  | `true`, `false` | Whether closed inner walls also get a scarf joint, as `seam_slope_type` says for the outer walls. |
| `scarf_joint_speed` | 0 | mm/s | 0 to 1000 | Highest speed in mm/s on the ramp of a scarf joint and where the end of the loop goes over it again; 0 keeps the speed of the wall. |
| `scarf_joint_flow_ratio` | 1 |  | 0.5 to 2 | Multiplier on the material of both passes over the ramp of a scarf joint, on top of `flow_ratio`. |
| `seam_slope_entire_loop` | false |  | `true`, `false` | Whether the ramp of a scarf joint runs round the whole loop instead of `seam_slope_min_length`. |
| `seam_slope_conditional` | false |  | `true`, `false` | Whether scarf joints go only on smooth loops, where no sharp corner hides the seam: none of their corners sharper than `scarf_angle_threshold` and nowhere hanging over the layer below by more than `scarf_overhang_threshold`. |
| `scarf_angle_threshold` | 155 | ° | 0 to 180 | Sharpest corner in degrees (180 runs straight on) a loop may have to get a scarf joint with `seam_slope_conditional`. |
| `scarf_overhang_threshold` | 40 | % | 0 to 100 | Largest share in percent of its line width a loop may hang over the edge of the layer below anywhere to get a scarf joint with `seam_slope_conditional`. |
| `only_one_wall_top` | false |  | `true`, `false` | Whether top surfaces get only the outer wall: where nothing of the model lies on the layer above, the inner walls give way to the top surface, which reaches out to the outer wall. Strips narrower than three line widths keep their walls. |
| `min_width_top_surface` | 0 | mm | 0 to 100 | Narrowest top surface in mm that gets only the outer wall with `only_one_wall_top`; narrower strips keep their walls. 0 takes three line widths. |
| `avoid_crossing_walls` | false |  | `true`, `false` | Whether travel moves go round holes and notches inside the part instead of crossing them over open air, which also spares their retraction. |
| `fuzzy_skin` | false |  | `true`, `false` | Whether the outer wall gets a rough, textured surface: its points are moved in and out at random. |
| `fuzzy_skin_thickness` | 0.3 | mm | 0 to 2 | How far fuzzy skin moves the points of the outer wall, in and out together. |
| `fuzzy_skin_point_distance` | 0.8 | mm | 0.1 to 10 | Distance between the moved points of fuzzy skin. |
| `top_layers` | 5 |  | 0 to 1000 | Number of solid layers at the top. |
| `bottom_layers` | 4 |  | 0 to 1000 | Number of solid layers at the bottom. |
| `top_surface_pattern` | rectilinear |  | `rectilinear`, `monotonic`, `concentric` | Pattern of the solid infill of top surfaces: the parts of a layer with nothing above them. Other solid infill and bridges keep rectilinear lines. |
| `bottom_surface_pattern` | rectilinear |  | `rectilinear`, `monotonic`, `concentric` | Pattern of the solid infill of the first layer, the bottom surface on the bed. |
| `spiral_vase` | false |  | `true`, `false` | Vase mode: above the solid bottom layers, the outer wall alone is printed as one line rising continuously, without seams, infill or top layers. With several islands each one rises as a spiral of its own, with a travel between them; holes of the outline are left out. One wall loop, no supports. |
| `infill_density` | 15 | % | 0 to 100 | Sparse infill density in percent. |
| `infill_pattern` | grid |  | `rectilinear`, `grid`, `triangles`, `gyroid`, `honeycomb`, `cubic`, `concentric`, `lightning` | Sparse infill pattern. |
| `infill_angle` | 45 | ° | 0 to 180 | Direction of the infill lines in degrees from the X axis; every other layer is turned by 90 degrees. Triangles, the gyroid, honeycomb and cubic keep it on every layer; concentric loops and lightning have no direction. |
| `infill_connect` | true |  | `true`, `false` | Whether the lines of rectilinear sparse infill are joined into zig-zags along the walls. Saves travel moves and retractions but uses more material (on small areas up to a third more infill). Along solid infill and bridges the lines stay apart. |
| `infill_overlap` | 15 | % | 0 to 50 | How far infill reaches into the innermost wall, in percent of the line width. |
| `min_sparse_infill_area` | 0 | mm² | 0 to 10000 | Pieces of sparse infill smaller than this many square millimetres get solid infill instead: in narrow corners and small parts sparse lines carry nothing and cost travels. 0 turns it off. |
| `infill_combination` | false |  | `true`, `false` | Whether sparse infill is combined over several layers: printed on every second or third layer only, with the material of all of them. Saves time; the walls and solid infill keep every layer. |
| `infill_combination_max_layer_height` | 0 | mm | 0 to 0.8 * | How thick combined sparse infill may get in mm, the layers it combines together; 0 takes the nozzle diameter. |
| `ironing` | false |  | `true`, `false` | Whether top surfaces are ironed: the hot nozzle passes over them once more with very little material to smooth them. |
| `ironing_type` | all |  | `top`, `all` | Which top surfaces are ironed: only the topmost one of every part (`top`) or every one (`all`). |
| `ironing_flow` | 10 | % | 0 to 100 | Material extruded while ironing, in percent of a normal line. |
| `ironing_spacing` | 0.1 | mm | 0.01 to 2 | Distance between the lines of ironing. |
| `skirt_loops` | 2 |  | 0 to 20 | Number of skirt loops around the first layer. |
| `skirt_distance` | 4 | mm | 0 to 50 | Distance between skirt and model. |
| `skirt_height` | 1 |  | 1 to 10000 | Number of layers the skirt goes up, the same loops on every one. |
| `draft_shield` | false |  | `true`, `false` | Whether the skirt goes up the whole height of the print as a wall against draughts (a draft shield), around everything the print covers on any layer. |
| `brim_width` | 0 | mm | 0 to 50 | Width of the brim attached to the first layer; 0 disables it. |
| `brim_type` | outer |  | `outer`, `inner`, `outer_and_inner`, `ears` | Where the brim goes: around the outside, inside the holes, both, or as ears at the sharp corners of the outside. |
| `brim_ears_max_angle` | 125 | ° | 0 to 180 | Largest angle in degrees between the edges of a corner of the outside that gets an ear with `brim_type = ears`: 90 for right angles and sharper ones, 180 for every corner. |
| `brim_ears_detection_length` | 1 | mm | 0.01 to 20 | How far along the outline on either side of a corner its angle is measured for brim ears, in mm, so that a corner rounded off by many short edges counts like a sharp one. |
| `brim_object_gap` | 0 | mm | 0 to 10 | Gap between the brim and the model in mm, so that the brim comes off more easily. |
| `raft_layers` | 0 |  | 0 to 20 | Number of layers of a raft under the model and its supports; 0 prints the model straight on the bed. A raft replaces the brim, the skirt goes around the raft, and the model starts `raft_contact_distance` above the raft. |
| `raft_expansion` | 1.5 | mm | 0 to 50 | How far the raft reaches beyond the outline of the first layer of the model and its supports. |
| `raft_contact_distance` | 0.1 | mm | 0 to 1 | Gap between the top of the raft and the first layer of the model, so that the raft comes off. |
| `elephant_foot_compensation` | 0 | mm | 0 to 0.45 | How far the outline of the first layer is moved inwards, against the first layer squashing out wider than the model (elephant foot). 0 turns it off. |
| `xy_contour_compensation` | 0 | mm | -2 to 2 | How far the outer outline of every layer moves outwards (negative: inwards), against parts printing larger or smaller than modelled. |
| `xy_hole_compensation` | 0 | mm | -2 to 2 | How far the holes of every layer grow (negative: shrink), against holes printing smaller than modelled. |
| `supports` | false |  | `true`, `false` | Whether to print supports under overhangs and bridges. |
| `support_style` | normal |  | `normal`, `tree` | Shape of the supports: straight columns (`normal`) or branches that merge into trunks (`tree`). |
| `support_spacing` | 2.5 | mm | 0.5 to 20 | Distance between the lines of a support. A tree branch that carries this much overhang squared is as thick as a tip (see `tree_tip_diameter`); one carrying more has as much more cross-section. |
| `tree_branch_angle` | 45 | ° | 0 to 75 | Tree supports: the steepest a branch leans from the vertical on its way down, in degrees from 0 (straight down) to 75. Branches lean towards each other at this angle to merge. |
| `tree_tip_diameter` | 0 | mm | 0 to 20 | Tree supports: diameter of a branch where it touches the surface it carries, in millimetres, at least two line widths; 0 means two line widths. |
| `tree_branch_diameter` | 0 | mm | 0 to 100 | Tree supports: diameter of the thickest trunk, in millimetres, at least `tree_tip_diameter`; 0 means 20 line widths. |
| `tree_contact_spacing` | 5 | mm | 0.5 to 50 | Tree supports: distance between the points where branches touch the surface they carry, in millimetres. Farther apart there are fewer branches, which saves time and material; the dense interface spans the gaps between them. |
| `support_interface_layers` | 2 |  | 0 to 10 | Number of densely filled support layers right under the surface they carry. |
| `support_bottom_interface_layers` | 0 |  | 0 to 10 | Number of densely filled support layers where a support stands on the model (bottom interface), so that it leaves a smoother surface there; 0 turns them off. |
| `support_interface_pattern` | lines |  | `lines`, `concentric`, `grid` | Pattern of the dense interface layers: `lines`, `concentric` or `grid`. |
| `support_interface_spacing` | 0 | mm | 0 to 20 | Distance between the lines (or loops) of the dense interface, at least one line width; 0 means two line widths. |
| `support_bridge_length` | 10 | mm | 0 to 1000 | Bridges up to this length in millimetres get no supports; 0 supports every bridge. |
| `support_top_z_distance` | 0 | mm | 0 to 10 | Gap between the top of a support and the surface it carries, in millimetres, rounded to whole layers, at least one layer; 0 means one layer, whatever its thickness. Where the layers differ in height (`adaptive_layers`, layer heights of height ranges) the layers right below the surface are counted until their heights add up to the distance, otherwise layers of `layer_height`. With `support_soluble` 0 means no gap and the distance may round to no layer at all. |
| `support_bottom_z_distance` | 0 | mm | 0 to 10 | Gap between the model a support stands on and the support, in millimetres, rounded to whole layers like `support_top_z_distance`, at least one layer; 0 means one layer, whatever its thickness. With `support_soluble` 0 means no gap and the distance may round to no layer at all. |
| `support_xy_distance` | 0 | mm | 0 to 10 | Distance between a support and the sides of the model, in millimetres; 0 means one line width, or no gap with `support_soluble`. |
| `support_soluble` | false |  | `true`, `false` | Whether the supports are printed in a material that dissolves (or otherwise comes off without a gap), so that they may touch the model: 0 in `support_top_z_distance`, `support_bottom_z_distance` and `support_xy_distance` then means no gap at all, and the dense interface lies right under the surface it carries. The loop around a support that lies under a surface is printed as interface too. Usually goes with `support_extruder` or `support_interface_extruder`. |
| `support_extruder` | 0 |  | 0 to 16 | Extruder that prints the supports (counted from 1, like the extruders of objects); 0 keeps the extruder that prints skirt and brim, the lowest one the objects use. Only with more than one extruder (`extruder_count`); a number above it is reported and counts as 0. |
| `support_interface_extruder` | 0 |  | 0 to 16 | Extruder that prints the dense support interface (counted from 1); 0 takes the one of `support_extruder`. With an interface extruder of its own, the loop around a support that lies under a surface is printed as interface too, so that only the interface material touches the model there. |
| `prime_tower_width` | 15 | mm | 0 to 100 | Side of the square tower that every tool change primes the new extruder into, on every layer up to the last tool change; 0 disables it. Only used with more than one extruder. |
| `prime_tower_x` | 190 | mm | 0 to 2000 * | X of the centre of the prime tower on the bed. |
| `prime_tower_y` | 190 | mm | 0 to 2000 * | Y of the centre of the prime tower on the bed. |
| `flush_volumes` |  | mm³ | `extruder_count`² numbers of at least 0 in mm³, empty for none | How much a tool change purges into the prime tower, in mm³ of filament, for every pair of extruders: `extruder_count` × `extruder_count` numbers separated by commas, row by row, row i being the change from extruder i (counted from 0) and column j the change to extruder j, such as `0,50,200,0` for two extruders; a `;` may end a row (`0,50;200,0`). The diagonal is ignored. With one extruder any square table is accepted and not used. Empty: every tool change shares the solid tower layer with the other changes of its layer. |
| `flush_multiplier` | 1 |  | 0 to 10 | Factor on every value of `flush_volumes`, also on the volumes that `flush_from_colours` derives. |
| `flush_from_colours` | false |  | `true`, `false` | Whether, while `flush_volumes` is empty and there is more than one extruder, the purge volumes are derived from `filament_colours`, which then needs a colour for every extruder. A change from colour A to colour B purges 50 + 500 × max(0, L(B) − L(A)) + 100 × D mm³ (times `flush_multiplier`), where L is the lightness of a colour from 0 (black) to 1 (white), the square root of 0.2126 r² + 0.7152 g² + 0.0722 b² with r, g, b from 0 to 1, and D the distance of the two colours from 0 (same) to 1 (black and white), the square root of the mean of the squared differences of r, g and b. So black to white purges 650 mm³, white to black 150 and a change between equal colours 50: a dark colour shows through a light one. Own rule of thumb, not measured. |
| `sequential_print` | false |  | `true`, `false` | Whether every object on the plate is printed completely, all its layers, before the next one starts, lowest first; between objects the nozzle rises above everything printed. The objects must stand `extruder_clearance_radius` apart, and all but the last one printed must be no taller than `gantry_height`. Every object gets its own brim; the skirt goes round the first object only, and there is no prime tower. |
| `extruder_clearance_radius` | 35 | mm | 0 to 500 | With `sequential_print`: radius around the nozzle that the print head takes up below the height of the objects; objects must be at least this far apart. |
| `gantry_height` | 20 | mm | 0 to 2000 | With `sequential_print`: height of the lowest part of the gantry (the X axis) above the tip of the nozzle; every object but the last one printed must be lower. |
| `arrange_outlines` | false |  | `true`, `false` | Whether arranging packs the objects by their convex outlines seen from above instead of their bounding rectangles, so round, slanted and triangular objects stand closer together. Off, arranging fills rows of rectangles as before. |
| `arrange_rotation` | false |  | `true`, `false` | Whether arranging may also turn objects about Z in steps of 45° where that packs them closer; the slicer turns the models it arranges, the desktop app adds the turn to their rotation. Packs by outlines even without `arrange_outlines`. |
| `arrange_nonconvex` | false |  | `true`, `false` | Whether arranging packs the objects by their real outlines seen from above, not their convex ones, so that L- and U-shapes reach into each other and small objects stand in the hollow of large ones; the overlap warning then compares the real outlines as well. Packs by outlines even without `arrange_outlines`. With `sequential_print` the convex outlines stay, as the print head needs its clearance around them. |
| `outer_wall_speed` | 40 | mm/s | 1 to 1000 | Speed of the outermost wall. |
| `inner_wall_speed` | 60 | mm/s | 1 to 1000 | Speed of inner walls. |
| `infill_speed` | 80 | mm/s | 1 to 1000 | Speed of solid and sparse infill. |
| `bridge_speed` | 30 | mm/s | 1 to 1000 | Speed of bridges: solid infill with nothing below it. |
| `top_surface_speed` | 0 | mm/s | 0 to 1000 | Speed of top surfaces: the solid infill with nothing above it, which stays visible ("Top surface" in the G-code). 0 prints them at `infill_speed`. |
| `gap_infill_speed` | 0 | mm/s | 0 to 1000 | Speed of gap infill: lines in gaps too narrow for another wall. 0 prints them at `inner_wall_speed`. |
| `small_perimeter_speed` | 0 | mm/s | 0 to 1000 | Speed of small wall loops, around holes, pins and fine details, so that they keep their shape; walls print no faster than this where their loop is no longer than a circle of `small_perimeter_threshold` radius. 0 turns it off. |
| `small_perimeter_threshold` | 5 | mm | 0 to 100 | Radius in millimetres of the largest circle whose wall loop counts as small (see `small_perimeter_speed`). |
| `overhang_speed` | 0 | mm/s | 0 to 1000 | Speed of walls where more than half the line hangs over the edge of the layer below; these parts of walls are printed as overhang walls with `overhang_fan_speed`. 0 turns it off: walls keep their speed. |
| `overhang_speed_full` | 0 | mm/s | 0 to 1000 | Speed of walls that hang free entirely, the middle of the line more than half a line width beyond the edge of the layer below; only with `overhang_speed`. 0 turns it off: they print at `overhang_speed`. |
| `overhang_1_4_speed` | 0 | mm/s | 0 to 1000 | Speed of walls where more than a tenth and up to a quarter of the line width hangs over the edge of the layer below (Orca's band from 10 % to 25 %). Like the other three bands it takes precedence over `overhang_speed` and `overhang_speed_full` where set; 0 leaves the band to them, or to the wall speed. |
| `overhang_2_4_speed` | 0 | mm/s | 0 to 1000 | Speed of walls where more than a quarter and up to half of the line width hangs over the layer below, see `overhang_1_4_speed`. |
| `overhang_3_4_speed` | 0 | mm/s | 0 to 1000 | Speed of walls where more than half and up to three quarters of the line width hangs over the layer below, see `overhang_1_4_speed`. |
| `overhang_4_4_speed` | 0 | mm/s | 0 to 1000 | Speed of walls where more than three quarters of the line width hangs over the layer below, up to walls that hang free entirely, see `overhang_1_4_speed`. |
| `ironing_speed` | 20 | mm/s | 1 to 1000 | Speed of ironing. |
| `support_speed` | 0 | mm/s | 0 to 1000 | Speed of supports; 0 prints them at `infill_speed`. |
| `support_interface_speed` | 0 | mm/s | 0 to 1000 | Speed of the dense support interface layers; 0 prints them at `support_speed`. |
| `bridge_flow` | 1 |  | 0.5 to 2 | Multiplier on the extruded amount of bridges, on top of `flow_ratio`. |
| `thick_bridges` | false |  | `true`, `false` | Whether bridges are round strands as thick as the nozzle: `nozzle_diameter` wide and that far apart, with the material of a round strand. They hang more reliably over long gaps than flat lines of the layer height, but look rougher from below. |
| `first_layer_speed` | 25 | mm/s | 1 to 1000 | Speed of all extrusion on the first layer. |
| `travel_speed` | 150 | mm/s | 1 to 2000 | Speed of moves without extrusion. |
| `acceleration` | 1000 | mm/s² | 10 to 100000 | Acceleration of the printer in mm/s². Only used to estimate the print time; it is not written to the G-code, unless an acceleration of a line type below is set and this one stands in for the others. |
| `outer_wall_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of outer walls and overhanging walls in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `inner_wall_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of inner walls and gap infill in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `top_surface_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of top surfaces in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `infill_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of sparse and solid infill and the bottom surface in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `bridge_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of bridges in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `travel_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of travel moves in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `first_layer_acceleration` | 0 | mm/s² | 0 to 100000 | Acceleration of everything printed on the first layer in mm/s², written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes `acceleration`. Only with one of these set are accelerations written at all. |
| `jerk` | 8 | mm/s | 0 to 1000 | Largest speed change in mm/s the printer makes at once, for example at a corner. Only used to estimate the print time. |
| `homing_time` | 10 | s | 0 to 600 | Seconds one `G28` (homing) in the start and end G-code takes. Only used to estimate the print time. |
| `nozzle_heat_rate` | 0 | °C/s | 0 to 100 | How fast the nozzle heats up (and cools down), in °C per second. Only used to estimate the print time: waits for the nozzle (`M109`, `M116`) count with this rate. 0 leaves heating the nozzle out of the estimate. |
| `bed_heat_rate` | 0 | °C/s | 0 to 100 | How fast the bed heats up (and cools down), in °C per second. Only used to estimate the print time: waits for the bed (`M190`, `M116`) count with this rate. 0 leaves heating the bed out of the estimate. |
| `ambient_temp` | 25 | °C | -20 to 80 | Temperature of the nozzle and the bed before the print, for the time estimate of heating. |
| `max_speed_x` | 0 | mm/s | 0 to 2000 | Highest speed of the X axis in mm/s (Marlin `M203 X`); 0 for no limit. The time estimate slows every move so that its share along X stays within it. With Klipper the smaller of this and `max_speed_y` is the speed limit of the nozzle in any direction (`max_velocity`). |
| `max_speed_y` | 0 | mm/s | 0 to 2000 | Highest speed of the Y axis in mm/s (`M203 Y`); 0 for no limit. |
| `max_speed_z` | 0 | mm/s | 0 to 2000 | Highest speed of the Z axis in mm/s (`M203 Z`, Klipper `max_z_velocity`); 0 for no limit. |
| `max_speed_e` | 0 | mm/s | 0 to 2000 | Highest speed of the filament in mm/s (`M203 E`, Klipper `max_extrude_only_velocity`, there only for moves of the filament alone); 0 for no limit. |
| `max_accel_x` | 0 | mm/s² | 0 to 100000 | Highest acceleration of the X axis in mm/s² (`M201 X`); 0 for no limit. The time estimate lowers the acceleration of every move so that its share along X stays within it. |
| `max_accel_y` | 0 | mm/s² | 0 to 100000 | Highest acceleration of the Y axis in mm/s² (`M201 Y`); 0 for no limit. |
| `max_accel_z` | 0 | mm/s² | 0 to 100000 | Highest acceleration of the Z axis in mm/s² (`M201 Z`, Klipper `max_z_accel`); 0 for no limit. |
| `max_accel_e` | 0 | mm/s² | 0 to 100000 | Highest acceleration of the filament in mm/s² (`M201 E`, Klipper `max_extrude_only_accel`, there only for moves of the filament alone); 0 for no limit. |
| `max_accel_extruding` | 0 | mm/s² | 0 to 100000 | Highest acceleration of moves that extrude, in mm/s² (`M204 P`); 0 for no limit beyond `acceleration`. Klipper has one acceleration for all moves, the smallest of `acceleration`, this and `max_accel_travel`. |
| `max_accel_travel` | 0 | mm/s² | 0 to 100000 | Highest acceleration of moves without extrusion, in mm/s² (`M204 T`); 0 for no limit beyond `acceleration`. |
| `max_accel_retracting` | 0 | mm/s² | 0 to 100000 | With `flavor = marlin`: acceleration of moves of the filament alone (retraction and its undoing) in mm/s² (`M204 R`); 0 for none, when they accelerate like travel. |
| `max_jerk_x` | 0 | mm/s | 0 to 1000 | With `flavor = marlin`: the most the velocity along X changes at once, in mm/s (`M205 X`); 0 for no limit beyond `jerk`. The time estimate takes corners with the smaller of the two. |
| `max_jerk_y` | 0 | mm/s | 0 to 1000 | With `flavor = marlin`: the most the velocity along Y changes at once, in mm/s (`M205 Y`); 0 for no limit beyond `jerk`. |
| `max_jerk_z` | 0 | mm/s | 0 to 1000 | With `flavor = marlin` and corners by jerk (`junction_deviation` = 0): the most the velocity along Z changes at once, in mm/s (`M205 Z`); the time estimate slows the junctions of moves that start or stop Z. 0 for no limit. |
| `max_jerk_e` | 0 | mm/s | 0 to 1000 | With `flavor = marlin` and corners by jerk: the most the velocity of the filament changes at once, in mm/s (`M205 E`), for example where a retraction starts or a line begins to extrude. 0 for no limit. |
| `square_corner_velocity` | 5 | mm/s | 0 to 100 | With `flavor = klipper`: the speed in mm/s at which the printer takes a 90° corner at `acceleration` (Klipper's `square_corner_velocity`); the time estimate takes the corners of Klipper with it instead of `jerk`. |
| `minimum_cruise_ratio` | 0.5 |  | 0 to 0.99 | With `flavor = klipper`: the share of every move that is at least travelled at its top speed (Klipper's `minimum_cruise_ratio`); short moves reach a lower top speed. 0 turns it off. |
| `junction_deviation` | 0 | mm | 0 to 1 | With `flavor = marlin`: the junction deviation in mm (`M205 J`); the time estimate takes corners with it instead of `jerk`. 0 keeps `jerk`. |
| `emit_machine_limits` | false |  | `true`, `false` | Writes the machine limits above before the start G-code, so the printer runs as the estimate assumes: for Marlin `max_speed_*`, `max_accel_*`, `acceleration`, `jerk` or `junction_deviation` as `M201`, `M203`, `M204` and `M205`; for Klipper the speed limit of the nozzle, the acceleration, `square_corner_velocity` and `minimum_cruise_ratio` as `SET_VELOCITY_LIMIT` (the limits of Z and of the filament stay those of `printer.cfg`). Limits that the start G-code itself sets hold for the estimate from there on. |
| `retraction_length` | 0.8 | mm | 0 to 20 | Filament length pulled back before a travel move; 0 disables retraction. |
| `retraction_speed` | 35 | mm/s | 1 to 200 | Speed of retraction and unretraction. |
| `deretraction_speed` | 0 | mm/s | 0 to 200 | Speed of pushing the filament forward again after a retraction; 0 takes `retraction_speed`. |
| `retract_restart_extra` | 0 | mm | -2 to 10 | Filament pushed forward after a retraction beyond what was pulled back, in millimetres, against a thin start of the next line; negative values push less. |
| `retraction_min_travel` | 1.5 | mm | 0 to 100 | Travel moves shorter than this do not retract. |
| `z_hop` | 0 | mm | 0 to 10 | Nozzle lift during retracted travel moves; 0 disables it. |
| `wipe_distance` | 0 | mm | 0 to 20 | Before a travel, the nozzle goes back this far along the line just printed while it retracts, wiping off what oozes; 0 turns it off. |
| `start_gcode` | see `default-config` |  | text with `{key}` placeholders | G-code inserted before the print. `{setting_name}` placeholders are replaced. |
| `end_gcode` | see `default-config` |  | text with `{key}` placeholders | G-code inserted after the print. `{setting_name}` placeholders are replaced. |
| `toolchange_gcode` | see `default-config` |  | text with `{key}` placeholders | G-code inserted at every tool change, after the old extruder has retracted and before `T<n>` selects the new one. Besides `{setting_name}`, `{previous_extruder}` and `{next_extruder}` are replaced, counted from 0 as in `T<n>`. |
