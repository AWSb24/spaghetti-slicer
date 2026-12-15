# Vergleich mit OrcaSlicer und Bambu Studio

Stand 12.12.2026, Spaghetti Slicer auf `main` (Commit `714f360`). Die
Einstellungszahlen unten wurden zuletzt bei Commit `ebcaefd` erhoben;
`docs/settings.md` listet inzwischen 251 Einstellungen.

**Abgrenzung.** Diese Datei vergleicht Einstellungen und Slicer-Verhalten. Die
Oberfläche und der Arbeitsablauf stehen in
[ui-vergleich-orca-bambu.md](ui-vergleich-orca-bambu.md), die von der
Oberfläche benötigte Kern-Schnittstelle in
[ui-engine-interface.md](ui-engine-interface.md).

**Quellen.**
- Die Einstellungstabellen von OrcaSlicer (`OrcaSlicer/OrcaSlicer`, Zweig `main`, `src/libslic3r/PrintConfig.cpp`) und Bambu Studio (`bambulab/BambuStudio`, Zweig `master`, ebenfalls `PrintConfig.cpp`), beide AGPL-3.0.
- Orcas Seitenaufbau aus `src/slic3r/GUI/Tab.cpp`.
- Ein Bambu-Studio-2.08-Projekt mit allen 582 Projekteinstellungen.
- Unsere Seite: `docs/settings.md` (251 Einstellungen am aktuellen Stand), der Orca-Import `crates/slicer-profiles/src/orca.rs` und der Code.

**Zahlen.**
- Orca kennt 1029 Optionen, Bambu Studio 795.
- Orcas Oberfläche zeigt für FDM 618 davon; zu 155 gab es beim Stand `ebcaefd` ein Gegenstück, gleich benannt oder umbenannt. Die aktuelle Zuordnung steht in der UI-Datei.
- Nicht mitgezählt sind die SLA-Seiten, Profilabhängigkeiten, Notizen und Plugin-Seiten.

## A. Falsch oder anders umgesetzt

Geprüft am Code; beim Bambu-Container nur am Verhalten des Druckers abgeleitet.

| # | Was | Orca / Bambu Studio | Spaghetti Slicer | Stand |
|---|---|---|---|---|
| 1 | Deckschichten zwischen Farben | Schalen nur an der echten Ober-/Unterseite des Objekts (`interface_shells` = aus) | Jeder Farbbereich bekam eigene Deck- und Bodenschichten; Zweifarbtest auf dem X1C schloss die Fläche bei 10 mm | behoben in 50d61d2 |
| 2 | Filamentfarben im `.gcode.3mf` | Farbe jedes Filaments aus dem Projekt | Alle Filamente ohne Farbe als `#FFFFFF`; der Drucker ordnete beide Filamente demselben AMS-Slot zu, kein Farbwechsel | behoben in 50d61d2 (Farbe aus der Plattenvorschau) |
| 3 | Betttemperatur beim Projekt-/Profilimport | Nimmt die Temperatur der gewählten Platte (`curr_bed_type`): `cool_plate_temp`, `eng_plate_temp`, `hot_plate_temp`, `textured_plate_temp`, `supertack_plate_temp` … | `orca.rs` nimmt immer `hot_plate_temp`; `curr_bed_type` wird nicht übernommen | behoben: Temperatur und Plattentyp der Platte in `curr_bed_type`; ein Filamentprofil allein nimmt weiter die High Temp Plate |
| 4 | Bambu-Container `slice_info.config` | `X-BBL-Client-Version` gesetzt, Objektliste (`<object identify_id … skipped>`), `label_object_enabled`, `filament_maps`, Düsenvolumen-Typ, `group_id` | Version leer, keine Objektliste, kein `filament_maps` | teilweise behoben: Version `02.09.02.62`, `filament_maps`, Extruder- und Düsentyp, je Filament Düse und Verwendung (nach `bbs_3mf.cpp`). Offen: Objektliste und Objekte überspringen. Am Drucker nicht geprüft |
| 5 | Ab wann Stützen nötig sind | `support_threshold_angle` (Standard 30°), `support_threshold_overlap`, einstellbar | Fest: was mehr als eine halbe Linienbreite über die Schicht darunter hinausragt. Bei 0,2 mm Schicht und 0,45 mm Linie entspricht das etwa 42°; hängt von Schichthöhe und Linienbreite ab | **erledigt:** `support_threshold_angle` (0 = bisherige halbe Linienbreite, sonst wie Orca der Winkel zur Waagerechten; aus Orca-Projekten übernommen). Dabei behoben: Schrägen flacher als die Schwelle bekamen kammartige, zu dünne Stützen, die nicht gedruckt wurden |
| 6 | Bedeutung von `ironing_type = top` | Orca: `top` = alle Oberseiten, `topmost` = nur die oberste | Bei uns: `top` = nur die oberste, `all` = alle | Gleicher Name, andere Bedeutung; der Orca-Import übernimmt Bügeln gar nicht (Lücke statt Fehlimport) |
| 7 | Nahtposition `aligned` | Standard in Orca/Bambu: Naht übereinander ausgerichtet | `aligned` fehlt; der Import überspringt sie, dann gilt unser Standard `rear` | **erledigt:** `seam_position = aligned` folgt der Naht der Schicht darunter (an einer nahen Ecke, sonst am nächsten Punkt); der Import übernimmt `aligned` |
| 8 | Brückenrichtung und -dichte | `bridge_angle`, `bridge_density`, `thick_internal_bridges`, eigene Werte für innere Brücken | Brückenrichtung automatisch, innere Brücken wie äußere | Lücke, kein Fehler |

## B. Fehlende Funktionen, nach Bedeutung

Die Reihenfolge innerhalb der Stufen ist meine Einschätzung. Maßstab: was in üblichen Orca-/Bambu-Projekten und auf dem X1C gebraucht wird.

### Stufe 1: häufig benutzt oder für Bambu-Drucker nötig

- ~~**Pause auf einer Schicht**~~ **erledigt:** `pause_heights` und `pause_gcode` (X1C: `M400 U1`, sonst `M601`/`PAUSE`); Pausen aus `custom_gcode_per_layer.xml` der geslicten Platte werden übernommen. Farbwechsel von Hand (Typ 0, `colour_change_heights`, M600) und Filamentwechsel auf einer Schicht (Typ 2, `extruder_changes`) ebenfalls erledigt; nur eigener G-Code an Schichten wird gemeldet (`project.layer_gcode_skipped`).
- **G-Code-Haken**: ~~`before_layer_change_gcode`, `layer_change_gcode`, `time_lapse_gcode`~~ erledigt (`timelapse_gcode`; X1C mit Schichtanzeige und Zeitraffer); ~~`change_extrusion_role_gcode`, `filament_start_gcode`/`filament_end_gcode`~~ erledigt (eine Vorlage für alle Filamente, `{extruder}` und `{extrusion_role}`; Orcas Vorlagen werden wie alle G-Code-Vorlagen nicht übernommen); ~~`printing_by_object_gcode`~~ erledigt (zwischen den Objekten eines Drucks Objekt für Objekt, oben über allem Gedruckten); ~~`file_start_gcode`~~ erledigt (ganz oben in der Datei, mit Druckzeit und Filamentlänge); ~~Nachbearbeitungsskripte (`post_process`)~~ erledigt (als Option `--post-process` der Kommandozeile, nicht als Einstellung, damit keine fremde Projektdatei Programme startet; Einstellungen als `SLIC3R_*` wie bei Orca); ~~`filename_format`~~ erledigt (Name der Ausgabe auf der Kommandozeile ohne `-o`; Orcas Muster wird nicht übernommen, da es Orcas Index-Schreibweise nutzt).
- **Stützen**:
  - ~~`support_threshold_angle`~~, ~~`support_on_build_plate_only`~~ (erledigt), `support_threshold_overlap`, `support_critical_regions_only`, ~~`support_remove_small_overhang`~~ (erledigt, als `support_remove_small_overhangs`);
  - ~~Muster des Stützkörpers~~ (`support_pattern`: Linien, Gitter, hohl; Orcas Waben und Blitz fehlen); ~~sein Abstand~~ (`support_base_pattern_spacing` wird jetzt als `support_spacing` übernommen) und ~~der Musterwinkel~~ (`support_angle`) erledigt;
  - ~~`support_expansion`~~ (erledigt), `bridge_no_support`;
  - eigene Schichthöhe der Stützen: ~~dickere Stützlinien auf jeder n-ten Schicht~~ erledigt (`support_layer_height`, wie Curas „Support Infill Layer Thickness“); ~~Orcas `independent_support_layer_height`~~ erledigt für exakte Z-Abstände (beide Abstände werden auf ganze Schichten aufgerundet; auf jede Stützenoberseite kommt eine dünne Interface-Schicht eigener Höhe, und die unterste Schicht einer Stütze auf dem Modell reicht um den Rest tiefer; auch bei wechselnder Schichthöhe; dickere Stützschichten unabhängig vom Modell gibt es über `support_layer_height`);
  - ~~Bügeln der Stützoberseite~~ (erledigt, `support_ironing`; mit Fluss und Abstand des normalen Bügelns);
  - ~~Stützenart aus Projekten (`support_type`: normal/Baum, automatisch/manuell)~~ erledigt; vorher kamen Orca-Projekte mit Baumstützen als normale Stützen an;
  - Baumstützen-Varianten: ~~`organic`~~ erledigt (glatt gebogene Äste; Orcas eigene Werte für organische Bäume, `tree_support_*_organic`, werden übernommen); offen: `tree_slim`/`strong`/`hybrid` (werden als normale Bäume übernommen) und der Rand (`tree_support_auto_brim`).
- **Wandgenerator Arachne** (`wall_generator`, `min_bead_width`, `min_feature_size`, Übergangslängen). Bei uns sind die Wandschleifen klassisch mit fester Breite. Was keine Wand mehr fasst (dünne Wände, Lücken zwischen Wänden und zur Füllung), füllt eine Linie entlang der Mittelachse, deren Breite der Stelle folgt; das ist Arachnes Hauptnutzen. Mit `wall_generator = arachne` (aus Orca übernommen) wird eine solche Linie, die breiter als 1,5 Linienbreiten wäre, zu zwei halb so breiten Linien nebeneinander; wo sie als eine Linie weitergeht, laufen die beiden wie bei Arachne über `wall_transition_length` (aus Orca übernommen) allmählich aus ihr heraus. ~~Anzahl und Breite der Wandschleifen über die Dicke verteilen~~ erledigt für Streifen und Ringe gleichmäßiger Dicke, die die Wände ganz ausfüllen (z. B. eine 1-mm-Wand: eine Schleife aus zwei 0,5-mm-Linien statt zweier 0,45-mm-Linien und einer schmalen Mittellinie; bei ungerader Zahl mit gleich breiter Mittellinie). ~~Wände, deren Anzahl und Breite entlang einer sich verjüngenden Form wechseln~~ erledigt für sich verjüngende Streifen, die die Wände ganz ausfüllen: Entlang ihrer Mittelachse liegen stückweise so viele gleich breite Linien nebeneinander, wie die Dicke an der Stelle fasst (bis zur doppelten Wandzahl), die äußeren als Außenwand; wo sich die Anzahl ändert, wachsen die neuen Linien wie bei Arachne über `wall_transition_length` allmählich aus der Mitte heraus (bei uns in vier Stufen gleicher Breite, Arachne ändert die Breite entlang der Linie). Wie bei Orca verteilt `wall_distribution_count` die wechselnde Dicke auf die mittleren Linien, die äußeren behalten die Linienbreite. Wo sich die Form steiler verjüngt als ein Keil mit `wall_transition_angle` (aus Orca übernommen, z. B. in spitzen Ecken), gibt es wie bei Orca keinen Übergang: Die Linien behalten die Linienbreite, und die Mitte bleibt offen. Nicht übernommen ist `wall_transition_filter_deviation`. `min_feature_size` und `min_bead_width` gelten wie bei Orca für dünne Teile des Modells: Ab der Mindestgröße bekommen sie eine Linie, mindestens so breit wie die Mindestbreite.
- **Rückzug**:
  - ~~Rückzug beim Schichtwechsel~~ erledigt (`retract_on_layer_change`, X1C wie Bambu Studio);
  - ~~Z-Hop-Arten (schräg, spiralförmig: `z_hop_types`, `travel_slope`)~~ erledigt (`z_hop_type`, `travel_slope`; Orcas „Auto“ wird spiralförmig), ~~Z-Hop nur in einem Höhenbereich~~ erledigt (`z_hop_above`/`z_hop_below`);
  - ~~`retract_before_wipe`~~ erledigt, ~~`wipe_speed`~~ (erledigt, in mm/s), Wischen an Schleifen: ~~`wipe_on_loops`~~ erledigt (eine Düsenbreite nach innen am Ende jeder Wandschleife), ~~`wipe_before_external_loop`~~ erledigt (die Düse kommt zu jeder Außenwand von innen und schiebt dort vor);
  - ~~eigene Rückzugslänge beim Werkzeugwechsel~~ erledigt (`retraction_length_toolchange`, aus Orcas `retract_length_toolchange`), ~~Firmware-Rückzug~~ erledigt (`firmware_retraction`: `G10`/`G11`, ohne Wischen).
- **Platten-Temperaturen** je Plattentyp (siehe A3) und `curr_bed_type` beim Import.
- **Naht**: ~~`aligned`~~ (erledigt), ~~`staggered_inner_seams`~~ erledigt (je Wand eine Linienbreite zurück), ~~`seam_gap`~~ erledigt (in mm; Orcas Anteil der Düse wird umgerechnet; bei Schrägnähten wirkungslos), ~~Naht weg von Überhängen~~ erledigt (immer, wie bei Orca: Die Naht meidet Ecken über nichts, wenn die Schleife andere hat).
- **Muster**:
  - Füllung: ~~`crosshatch`, `alignedrectilinear`, `tri-hexagon`, `hilbertcurve`, `3dhoneycomb`~~ erledigt (`3dhoneycomb` angenähert); Bambus `zig-zag`, Orcas `rectilinear` und `line` werden als `rectilinear`, `adaptivecubic` als `cubic` übernommen (ohne Verdichtung an den Wänden); offen: `zigzag`, `quartercubic`, `supportcubic`, `tpmsd`/`tpmsfk`, `archimedeanchords`, `octagramspiral`, `lateral-lattice`;
  - Oberseite: ~~`monotonicline`~~, ~~`hilbertcurve`~~ erledigt (`monotonicline` ist Bambus Standard; wurde vorher beim Import übersprungen, unser `monotonic` entspricht ihm), offen: `archimedeanchords`, `octagramspiral`, `spiralinset`;
  - ~~Innere Vollfüllung: eigenes Muster (`internal_solid_infill_pattern`)~~ erledigt (`internal_solid_pattern`; bei 100 % Dichte bleibt die Füllung geradlinig).
- **Schalen**: ~~Mindestdicke (`top_shell_thickness`/`bottom_shell_thickness`)~~ erledigt (für die ganze Platte), ~~`ensure_vertical_shell_thickness`~~ erledigt (als Schalter; Orcas „moderate“ und „all“ schalten ihn ein, „none“ und „critical only“ aus), ~~`alternate_extra_wall`~~ erledigt, ~~Extrawände an Überhängen~~ erledigt (`extra_perimeters_on_overhangs`: Brücken, die sich in keiner Richtung an beiden Enden abstützen, wachsen wie bei Orca Linie für Linie von der Schicht darunter nach außen, vor den Wänden der Schicht, die sich dann daran anlehnen statt frei in der Luft zu hängen).

### Stufe 2: Feinsteuerung

- **Flussfaktoren je Linienart** (`set_other_flow_ratios`: Außen-/Innenwand, Ober-/Unterseite, Vollfüllung, Überhang, Spaltfüllung, Stützen), Fluss der ersten Schicht, Brim-Fluss.
- **Linienbreiten** für innere Vollfüllung und Brücken.
- **Geschwindigkeit**:
  - eigene Werte für Füllung und Fahrt auf der ersten Schicht, langsamer Anstieg über mehrere Schichten (`slow_down_layers`);
  - innere Vollfüllung, innere Brücken;
  - Volumenstrom je Linienart (`*_volumetric_flow`);
  - Beschleunigung für Vollfüllung und Fahrt auf der ersten Schicht, Jerk je Linienart, `accel_to_decel`.
- **Überhänge**:
  - `make_overhang_printable` (Kegel statt Überhang);
  - `overhang_reverse` (Wandrichtung abwechseln);
  - `slowdown_for_curled_perimeters`;
  - `detect_overhang_wall`, `unsupported_wall_last`.
- **Kühlung**:
  - `dont_slow_down_outer_wall`, `reduce_fan_stop_start_freq`, Schalter für das Verlangsamen;
  - Lüfter für innere Brücken und beim Bügeln;
  - Zusatzlüfter (`additional_cooling_fan_speed`), Kammertemperatur, Abluft;
  - Lüfter-Anlauf (`fan_kickstart`, `fan_speedup_time`).
- **Bügeln**: Muster, Winkel, Einzug (`ironing_pattern`, `ironing_angle`, `ironing_inset`).
- **Genauigkeit**:
  - `slice_closing_radius`, `resolution`;
  - Löcher als Polygone (`hole_to_polyhole`);
  - `precise_outer_wall`, `precise_z_height`;
  - Elefantenfuß über mehrere Schichten.
- **Mehrfarbig**:
  - Filament je Bauteil-Merkmal (Wände, Füllung, Ober-/Unterseite, Brim);
  - Spülen in Füllung, Objekt oder Stützen (`flush_into_*`);
  - `ooze_prevention` mit Standby-Temperatur;
  - Primeturm: Brim, Rippenwand, Kegelwinkel, Drehung, `prime_volume`;
  - Verzahnung zwischen Farben (`interlocking_beam`), `mmu_segmented_region_max_width`;
  - Werkzeugwechsel-Reihenfolge.
- **Skirt/Brim**: Skirt je Objekt, Mindestlänge, eigene Geschwindigkeit, Startwinkel; Brim-Zusammenfassung, zusätzliche Brimbreite.
- **Sondermodi**:
  - Druckreihenfolge nach Objekten (`print_order`);
  - Vase glätten (`spiral_mode_smooth`);
  - Zeitraffer-Art;
  - Fuzzy Skin mit Modus (außen, Löcher, alle Wände) und Rauscharten (Perlin, Billow, Ripple).
- **Drucker**:
  - Weitere G-Code-Dialekte: RepRapFirmware, Repetier, Smoothie, Mach3 und andere;
  - Bett-Sperrflächen (`bed_exclude_area`), nicht rechteckige Druckfläche, Z-Versatz;
  - Versatz mehrerer Düsen (`extruder_offset`);
  - Eingangsformung (`input_shaping_*`), adaptives Bettnetz, Zeilennummern und Kommentare im G-Code.
- **Filament**:
  - Schrumpfungsausgleich in XY und Z, Leerlauftemperatur, Temperaturbereich, `filament_soluble`/`filament_is_support`;
  - MMU-Parameter (Ramming, Kühlbewegungen, Lade- und Entladegeschwindigkeit).

### Stufe 3: nur in Bambu Studio

- Konforme Füllung (`conformal_infill`).
- Kreisausgleich (`enable_circle_compensation`, `circle_compensation_*`).
- Periodische Modifier.
- Primeturm mit Rippen und Seitenabstreifen (`prime_tower_rib_wall`, `prime_tower_side_scrape_*`).
- Filament je Merkmal (`wall_filament`, `sparse_infill_filament`, `solid_infill_filament`).
- `top_one_wall_type`.
- Scarf-Naht je Filament.
- Doppeldüsen-Logik von H2D/H2S (`filament_map`, `nozzle_volume_type`).
- Flussdynamik-Kalibrierung (`extrude_cali_flag`).
- Erstschicht-Scan.

## C. Was gleichwertig vorhanden ist

- Grundlagen: Schichthöhe und adaptive Schichten, Linienbreiten (allgemein, Wände, Füllung, Oberseite, Stützen, erste Schicht), Wandanzahl und -reihenfolge.
- Scarf-Naht mit allen Orca-Parametern, gemalte Nähte, Nur-eine-Wand oben.
- Füllung: kombinierte Füllung, Lightning; Bügeln (an/aus, Fluss, Abstand).
- Druckhilfen: Skirt, Draft Shield, Brim inklusive Mausohren, Raft, Elefantenfuß- und XY-Ausgleich.
- Stützen: normal und Baum, Interface oben und unten, Stützen-Extruder, Blocker und Enforcer.
- Mehrfarbig: Primeturm, Spülmatrix und Spülen aus Farben.
- Druckmodi: Sequenzdruck, Vase, Fuzzy Skin (nur Außenwand), Arc Fitting, Objektnamen (M486/EXCLUDE_OBJECT), Vorschaubilder.
- Geschwindigkeit und Kühlung: Überhanggeschwindigkeiten in vier Stufen, Beschleunigung je Linienart, Maschinengrenzen, Glättung der Extrusionsrate, Pressure Advance, Lüfterkurve nach Schichtzeit.
- Rückzug: Länge, Geschwindigkeiten, Mindestfahrt, Z-Hop, Wischen.

## Anhang: Orca-Einstellungen ohne Gegenstück, nach Orcas Seiten

Automatisch abgeglichen, nach Name, Import-Tabelle und einer Liste umbenannter Einstellungen. Die Druckerseite steht unter „Prozess/Drucker“, weil Orca sie im selben Code aufbaut. Einträge, die bei uns anders gelöst sind (z. B. `infill_anchor` gegen `infill_connect`), zählen als vorhanden.

| Seite / Gruppe | Orca-Einstellungen ohne Gegenstück |
|---|---|
| Prozess/Drucker: Quality / Layer height | `enable_mixed_color_sublayer` (Mixed color sublayer) |
| Prozess/Drucker: Quality / Line width | `bridge_line_width` (Bridge) |
| Prozess/Drucker: Quality / Seam | `staggered_inner_seams` (Staggered inner seams), `seam_gap` (Seam gap), `role_based_wipe_speed` (Role based wipe speed), `wipe_on_loops` (Wipe on loops), `wipe_inward` (Wipe inward), `wipe_inward_distance` (Wipe inward distance), `wipe_before_external_loop` (Wipe before external loop), `retract_after_outer_wall` (Retract after outer wall) |
| Prozess/Drucker: Quality / Precision | `slice_closing_radius` (Slice gap closing radius), `resolution` (Resolution), `elefant_foot_layers_density` (Elephant foot layers density), `elefant_foot_compensation_layers` (Elephant foot compensation layers), `precise_outer_wall` (Precise wall), `precise_z_height` (Precise Z height), `hole_to_polyhole` (Convert holes to polyholes), `hole_to_polyhole_threshold` (Polyhole detection margin), `hole_to_polyhole_twisted` (Polyhole twist), `hole_to_polyhole_max_edges` (Maximum Polyhole edge count) |
| Prozess/Drucker: Quality / Ironing | `ironing_pattern` (Ironing Pattern), `ironing_inset` (Ironing inset), `ironing_angle` (Ironing angle offset), `ironing_angle_fixed` (Fixed ironing angle) |
| Prozess/Drucker: Quality / Z contouring | `zaa_enabled` (Z contouring enabled), `zaa_minimize_perimeter_height` (Minimize wall height angle), `zaa_min_z` (Minimum Z height), `zaa_dont_alternate_fill_direction` (Don't alternate fill direction), `ironing_expansion` (Ironing expansion) |
| Prozess/Drucker: Quality / Wall generator | `wall_generator` (Wall generator), `wall_transition_angle` (Wall transitioning threshold angle), `wall_transition_filter_deviation` (Wall transitioning filter margin), `wall_transition_length` (Wall transition length), `wall_distribution_count` (Wall distribution count), `initial_layer_min_bead_width` (First layer minimum wall width), `min_bead_width` (Minimum wall width), `min_feature_size` (Minimum feature size), `min_length_factor` (Minimum wall length), `wall_maximum_resolution` (Maximum wall resolution), `wall_maximum_deviation` (Maximum wall deviation) |
| Prozess/Drucker: Quality / Walls and surfaces | `is_infill_first` (Print infill first), `wall_direction` (Wall loop direction), `print_flow_ratio` (Flow ratio), `top_solid_infill_flow_ratio` (Top surface flow ratio), `bottom_solid_infill_flow_ratio` (Bottom surface flow ratio), `set_other_flow_ratios` (Set other flow ratios), `first_layer_flow_ratio` (First layer flow ratio), `outer_wall_flow_ratio` (Outer wall flow ratio), `inner_wall_flow_ratio` (Inner wall flow ratio), `overhang_flow_ratio` (Overhang flow ratio), `sparse_infill_flow_ratio` (Sparse infill flow ratio), `internal_solid_infill_flow_ratio` (Internal solid infill flow ratio), `gap_fill_flow_ratio` (Gap fill flow ratio), `support_flow_ratio` (Support flow ratio), `support_interface_flow_ratio` (Support interface flow ratio), `only_one_wall_first_layer` (Only one wall on first layer), `only_one_wall_bottom` (Only one wall on bottom surfaces), `max_travel_detour_distance` (Avoid crossing walls - Max detour length), `small_area_infill_flow_compensation` (Small area flow compensation (beta)) |
| Prozess/Drucker: Quality / Bridging | `internal_bridge_flow` (Internal bridge flow ratio), `bridge_density` (External bridge density), `internal_bridge_density` (Internal bridge density), `thick_internal_bridges` (Thick internal bridges), `enable_extra_bridge_layer` (Extra bridge layers (beta)), `dont_filter_internal_bridges` (Filter out small internal bridges), `counterbore_hole_bridging` (Bridge counterbore holes) |
| Prozess/Drucker: Quality / Overhangs | `detect_overhang_wall` (Detect overhang walls), `unsupported_wall_last` (Print unsupported walls last), `make_overhang_printable` (Make overhangs printable), `make_overhang_printable_angle` (Make overhangs printable - Maximum angle), `make_overhang_printable_hole_size` (Make overhangs printable - Hole area), `extra_perimeters_on_overhangs` (Extra perimeters on overhangs), `overhang_reverse` (Reverse on even), `overhang_reverse_internal_only` (Reverse only internal perimeters), `overhang_reverse_threshold` (Reverse threshold) |
| Prozess/Drucker: Strength / Walls | `alternate_extra_wall` (Alternate extra wall) |
| Prozess/Drucker: Strength / Top/bottom shells | `top_color_penetration_layers` (Top paint penetration layers), `top_surface_density` (Top surface density), `top_surface_fill_order` (Top surface fill order), `top_surface_global_fill` (Top surface global fill), `top_layer_direction` (Top layer direction), `top_surface_expansion` (Top surface expansion), `top_surface_expansion_margin` (Top expansion wall margin), `top_surface_expansion_direction` (Top expansion direction), `bottom_color_penetration_layers` (Bottom paint penetration layers), `bottom_surface_density` (Bottom surface density), `bottom_surface_fill_order` (Bottom surface fill order), `bottom_surface_global_fill` (Bottom surface global fill), `bottom_layer_direction` (Bottom layer direction), `bottom_surface_expansion` (Bottom surface expansion), `bottom_surface_expansion_margin` (Bottom expansion wall margin), `bottom_surface_expansion_direction` (Bottom expansion direction), `center_of_surface_pattern` (Center surface pattern on), `top_bottom_infill_wall_overlap` (Top/Bottom solid infill/wall overlap) |
| Prozess/Drucker: Strength / Infill | `fill_multiline` (Fill Multiline), `sparse_infill_strategy` (Sparse infill strategy), `adaptive_infill_mode` (Adaptive density (experimental)), `adaptive_infill_interior_density` (Interior density), `adaptive_infill_gradient` (Adaptive gradient), `gyroid_optimized` (Z-buckling bias optimization (experimental)), `sparse_infill_smooth_factor` (Sparse infill smooth factor), `sparse_infill_rotate_template` (Sparse infill rotation template), `skin_infill_density` (Skin infill density), `skeleton_infill_density` (Skeleton infill density), `infill_lock_depth` (Infill lock depth), `skin_infill_depth` (Skin infill depth), `skin_infill_line_width` (Skin line width), `skeleton_infill_line_width` (Skeleton line width), `symmetric_infill_y_axis` (Symmetric infill Y axis), `infill_complete_top` (Fill pattern tops), `infill_shift_step` (Infill shift step), `lateral_lattice_angle_1` (Lateral lattice angle 1), `lateral_lattice_angle_2` (Lateral lattice angle 2), `infill_overhang_angle` (Infill overhang angle), `lightning_overhang_angle` (Lightning overhang angle), `lightning_prune_angle` (Prune angle), `lightning_straightening_angle` (Straightening angle), `internal_solid_infill_pattern` (Internal solid infill pattern), `solid_infill_direction` (Solid infill direction), `solid_infill_rotate_template` (Solid infill rotation template), `gap_fill_target` (Apply gap fill), `filter_out_gap_fill` (Filter out tiny gaps), `separated_infills` (Separated infills) |
| Prozess/Drucker: Strength / Advanced | `align_infill_direction_to_model` (Align directions to model), `extra_solid_infills` (Insert solid layers), `bridge_angle` (External bridge infill direction), `internal_bridge_angle` (Internal bridge infill direction), `relative_bridge_angle` (Relative bridge angle), `detect_narrow_internal_solid_infill` (Detect narrow internal solid infills), `ensure_vertical_shell_thickness` (Ensure vertical shell thickness) |
| Prozess/Drucker: Speed / Speed definition | `enable_volumetric_speeds` (Volumetric speeds) |
| Prozess/Drucker: Speed / First layer speed | `initial_layer_volumetric_flow` (First layer), `initial_layer_infill_speed` (First layer infill), `initial_layer_infill_volumetric_flow` (First layer infill), `initial_layer_travel_speed` (First layer travel speed), `slow_down_layers` (Number of slow layers) |
| Prozess/Drucker: Speed / Other layers speed | `outer_wall_volumetric_flow` (Outer wall), `inner_wall_volumetric_flow` (Inner wall), `sparse_infill_volumetric_flow` (Sparse infill), `internal_solid_infill_speed` (Internal solid infill), `internal_solid_infill_volumetric_flow` (Internal solid infill), `top_surface_volumetric_flow` (Top surface), `gap_infill_volumetric_flow` (Gap infill), `support_volumetric_flow` (Support), `support_interface_volumetric_flow` (Support interface), `small_support_perimeter_speed` (Small support perimeters), `small_support_perimeter_threshold` (Small support perimeters threshold) |
| Prozess/Drucker: Speed / Overhang speed | `slowdown_for_curled_perimeters` (Slow down for curled perimeters), `internal_bridge_speed` (Internal), `bridge_volumetric_flow` (External), `internal_bridge_volumetric_flow` (Internal) |
| Prozess/Drucker: Speed / Acceleration | `internal_solid_infill_acceleration` (Internal solid infill), `initial_layer_travel_acceleration` (First layer travel), `accel_to_decel_enable` (Enable accel_to_decel), `accel_to_decel_factor` (accel_to_decel) |
| Prozess/Drucker: Speed / Jerk(XY) | `outer_wall_jerk` (Outer wall), `inner_wall_jerk` (Inner wall), `infill_jerk` (Infill), `top_surface_jerk` (Top surface), `initial_layer_jerk` (First layer), `initial_layer_travel_jerk` (First layer travel), `travel_jerk` (Travel) |
| Prozess/Drucker: Support / Support | `support_threshold_overlap` (Threshold overlap), `raft_first_layer_density` (First layer density), `raft_first_layer_expansion` (First layer expansion), `support_critical_regions_only` (Support critical regions only), `enforce_support_layers` (Enforce support for the first) |
| Prozess/Drucker: Support / Filament for Supports | `support_interface_not_for_body` (Avoid interface filament for base) |
| Prozess/Drucker: Support / Support ironing | `support_ironing_pattern` (Support Ironing Pattern), `support_ironing_flow` (Support Ironing flow), `support_ironing_spacing` (Support Ironing line spacing) |
| Prozess/Drucker: Support / Advanced | `tree_support_wall_count` (Support wall loops), `support_bottom_interface_spacing` (Bottom interface spacing), `support_interface_loop_pattern` (Loop pattern interface), `support_object_first_layer_gap` (Support/object first layer gap), `bridge_no_support` (Don't support bridges), `max_bridge_length` (Max bridge length), `independent_support_layer_height` (Independent support layer height) |
| Prozess/Drucker: Support / Tree supports | `tree_support_branch_distance_organic` (Tree support branch distance), `tree_support_top_rate` (Branch Density), `tree_support_branch_diameter_organic` (Tree support branch diameter), `tree_support_branch_diameter_angle` (Branch Diameter Angle), `tree_support_branch_angle_organic` (Tree support branch angle), `tree_support_angle_slow` (Preferred Branch Angle), `tree_support_auto_brim` (Auto brim width), `tree_support_brim_width` (Tree support brim width) |
| Prozess/Drucker: Multimaterial / Prime tower | `prime_tower_skip_points` (Skip points), `enable_tower_interface_features` (Enable tower interface features), `enable_tower_interface_cooldown_during_tower` (Cool down from interface boost during prime tower), `prime_tower_enable_framework` (Internal ribs), `belt_purge_tower_width` (Belt purge tower width), `prime_volume` (Prime volume), `prime_tower_brim_width` (Brim width), `prime_tower_infill_gap` (Infill gap), `wipe_tower_rotation_angle` (Wipe tower rotation angle), `wipe_tower_bridging` (Maximal bridging distance), `wipe_tower_extra_spacing` (Wipe tower purge lines spacing), `wipe_tower_extra_flow` (Extra flow for purging), `wipe_tower_max_purge_speed` (Maximum wipe tower print speed), `wipe_tower_wall_type` (Wall type), `wipe_tower_cone_angle` (Stabilization cone apex angle), `wipe_tower_extra_rib_length` (Extra rib length), `wipe_tower_rib_width` (Rib width), `wipe_tower_fillet_wall` (Fillet wall), `wipe_tower_no_sparse_layers` (No sparse layers (beta)), `wipe_tower_sparse_layers_combination` (Combine sparse layers), `single_extruder_multi_material_priming` (Prime all printing extruders) |
| Prozess/Drucker: Multimaterial / Filament for Features | `outer_wall_filament_id` (Outer walls), `inner_wall_filament_id` (Inner walls), `sparse_infill_filament_id` (Infill), `internal_solid_filament_id` (Internal solid infill), `top_surface_filament_id` (Top surface), `bottom_surface_filament_id` (Bottom surface), `brim_filament_id` (Brim), `wipe_tower_filament` (Wipe tower) |
| Prozess/Drucker: Multimaterial / Ooze prevention | `ooze_prevention` (Enable), `standby_temperature_delta` (Temperature variation), `preheat_time` (Preheat time), `preheat_steps` (Preheat steps) |
| Prozess/Drucker: Multimaterial / Flush options | `flush_into_infill` (Flush into objects' infill), `flush_into_objects` (Flush into this object), `flush_into_support` (Flush into objects' support) |
| Prozess/Drucker: Multimaterial / Advanced | `interlocking_beam` (Use beam interlocking), `toolchange_ordering` (Toolchange ordering), `toolchange_cyclic_order` (Cyclic order), `toolchange_cyclic_first_layer` (Apply cyclic order to first layer), `interface_shells` (Interface shells), `mmu_segmented_region_max_width` (Maximum width of a segmented region), `mmu_segmented_region_interlocking_depth` (Interlocking depth of a segmented region), `interlocking_beam_width` (Interlocking beam width), `interlocking_orientation` (Interlocking direction), `interlocking_beam_layer_count` (Interlocking beam layers), `interlocking_depth` (Interlocking depth), `interlocking_boundary_avoidance` (Interlocking boundary avoidance) |
| Prozess/Drucker: Others / Skirt | `skirt_type` (Skirt type), `min_skirt_length` (Skirt minimum extrusion length), `skirt_start_angle` (Skirt start point), `skirt_speed` (Skirt speed), `single_loop_draft_shield` (Single loop after first layer) |
| Prozess/Drucker: Others / Brim | `leading_brim_length` (Leading brim length), `extra_brim_width` (Extra brim width), `brim_flow_ratio` (Brim flow ratio), `brim_use_efc_outline` (Brim follows compensated outline), `combine_brims` (Combine brims), `brim_ears_outer_only` (Brim ears outer only) |
| Prozess/Drucker: Others / Special mode | `slicing_mode` (Slicing Mode), `print_order` (Intra-layer order), `spiral_mode_smooth` (Smooth Spiral), `spiral_mode_max_xy_smoothing` (Max XY Smoothing), `spiral_starting_flow_ratio` (Spiral starting flow ratio), `spiral_finishing_flow_ratio` (Spiral finishing flow ratio), `timelapse_type` (Timelapse), `enable_wrapping_detection` (Enable clumping detection) |
| Prozess/Drucker: Others / Fuzzy skin | `fuzzy_skin_mode` (Fuzzy skin generator mode), `fuzzy_skin_noise_type` (Fuzzy skin noise type), `fuzzy_skin_scale` (Fuzzy skin feature size), `fuzzy_skin_octaves` (Fuzzy Skin Noise Octaves), `fuzzy_skin_persistence` (Fuzzy skin noise persistence), `fuzzy_skin_ripples_per_layer` (Number of ripples per layer), `fuzzy_skin_ripple_offset` (Ripple offset), `fuzzy_skin_layers_between_ripple_offset` (Layers between ripple offset), `fuzzy_skin_first_layer` (Apply fuzzy skin to first layer) |
| Prozess/Drucker: Others / G-code output | `reduce_infill_retraction` (Reduce infill retraction), `gcode_add_line_number` (Add line number), `gcode_comments` (Verbose G-code), `high_precision_gcode` (High precision G-code (experimental)), `exclude_object_tolerance` (Outline tolerance), `filename_format` (Filename format) |
| Prozess/Drucker: Others / Change extrusion role G-code | `process_change_extrusion_role_gcode` (Change extrusion role G-code (process)) |
| Prozess/Drucker: Others / Post-processing Scripts | `post_process` (Post-processing Scripts) |
| Prozess/Drucker: Plate Settings / Special mode | `range_spiral_mode` (Spiral vase), `range_spiral_mode_smooth` (Smooth Spiral), `range_spiral_max_xy_smoothing` (Max XY Smoothing), `range_spiral_starting_flow_ratio` (Spiral starting flow ratio), `range_spiral_finishing_flow_ratio` (Spiral finishing flow ratio) |
| Filament: Filament / Basic information | `filament_vendor` (Vendor), `filament_soluble` (Soluble material), `filament_is_support` (Support material), `filament_change_length` (Filament ramming length), `default_filament_colour` (Default color), `filament_adhesiveness_category` (Adhesiveness Category), `filament_shrink` (Shrinkage (XY)), `filament_shrinkage_compensation_z` (Shrinkage (Z)), `filament_cost` (Price), `temperature_vitrification` (Softening temperature), `idle_temperature` (Idle temperature), `nozzle_temperature_range_low` (Min), `nozzle_temperature_range_high` (Max) |
| Filament: Filament / Flow ratio and Pressure Advance | `pellet_flow_coefficient` (Pellet flow coefficient), `enable_pressure_advance` (Enable pressure advance), `adaptive_pressure_advance` (Enable adaptive pressure advance (beta)), `adaptive_pressure_advance_overhangs` (Enable adaptive pressure advance within features (beta)), `adaptive_pressure_advance_bridges` (Static pressure advance for bridges), `adaptive_pressure_advance_model` (Adaptive pressure advance measurements (beta)) |
| Filament: Filament / Print chamber temperature | `activate_chamber_temp_control` (Activate temperature control), `chamber_temperature` (Chamber temperature), `chamber_minimal_temperature` (Minimal) |
| Filament: Filament / Bed temperature | `supertack_plate_temp_initial_layer` (First layer), `supertack_plate_temp` (Other layers), `cool_plate_temp_initial_layer` (First layer), `cool_plate_temp` (Other layers), `textured_cool_plate_temp_initial_layer` (First layer), `textured_cool_plate_temp` (Other layers), `eng_plate_temp_initial_layer` (First layer), `eng_plate_temp` (Other layers), `textured_plate_temp_initial_layer` (First layer), `textured_plate_temp` (Other layers) |
| Filament: Filament / Volumetric speed limitation | `filament_adaptive_volumetric_speed` (Adaptive volumetric speed) |
| Filament: Cooling / Cooling for specific layer | `initial_layer_fan_speed` (First layer fan speed) |
| Filament: Cooling / Part cooling fan | `reduce_fan_stop_start_freq` (Keep fan always on), `slow_down_for_layer_cooling` (Slow printing down for better layer cooling), `dont_slow_down_outer_wall` (Don't slow down outer walls), `enable_overhang_bridge_fan` (Force cooling for overhangs and bridges), `overhang_fan_threshold` (Overhang cooling activation threshold), `internal_bridge_fan_speed` (Internal bridges fan speed), `ironing_fan_speed` (Ironing fan speed) |
| Filament: Cooling / Auxiliary part cooling fan | `additional_cooling_fan_speed` (Fan speed) |
| Filament: Cooling / Exhaust fan | `activate_air_filtration` (Activate air filtration), `activate_air_filtration_during_print`, `during_print_exhaust_fan_speed` (Fan speed), `activate_air_filtration_on_completion`, `complete_print_exhaust_fan_speed` (Fan speed) |
| Filament: Advanced / Filament start G-code | `filament_start_gcode` (Start G-code) |
| Filament: Advanced / Change extrusion role G-code | `filament_change_extrusion_role_gcode` (Change extrusion role G-code (filament)) |
| Filament: Advanced / Filament end G-code | `filament_end_gcode` (End G-code) |
| Filament: Multimaterial / Wipe tower parameters | `filament_minimal_purge_on_wipe_tower` (Minimal purge on wipe tower), `filament_tower_interface_pre_extrusion_dist` (Interface layer pre-extrusion distance), `filament_tower_interface_pre_extrusion_length` (Interface layer pre-extrusion length), `filament_tower_ironing_area` (Tower ironing area), `filament_tower_interface_purge_volume` (Interface layer purge length), `filament_tower_interface_print_temp` (Interface layer print temperature) |
| Filament: Multimaterial / Prime volume | `filament_prime_volume` (Filament change), `filament_prime_volume_nc` (Hotend change) |
| Filament: Multimaterial / Multi Filament | `filament_flush_temp` (Flush temperature), `filament_flush_volumetric_speed` (Flush volumetric speed), `long_retractions_when_ec` (Long retraction when extruder change), `retraction_distances_when_ec` (Retraction distance when extruder change) |
| Filament: Multimaterial / Tool change parameters with single extruder MM printers | `filament_loading_speed_start` (Loading speed at the start), `filament_loading_speed` (Loading speed), `filament_unloading_speed_start` (Unloading speed at the start), `filament_unloading_speed` (Unloading speed), `filament_toolchange_delay` (Delay after unloading), `filament_cooling_moves` (Number of cooling moves), `filament_cooling_initial_speed` (Speed of the first cooling move), `filament_cooling_final_speed` (Speed of the last cooling move), `filament_stamping_loading_speed` (Stamping loading speed), `filament_stamping_distance` (Stamping distance measured from the center of the cooling tube) |
| Filament: Multimaterial / Tool change parameters with multi extruder MM printers | `filament_multitool_ramming` (Enable ramming for multi-tool setups), `filament_multitool_ramming_volume` (Multi-tool ramming volume), `filament_multitool_ramming_flow` (Multi-tool ramming flow) |
| Prozess/Drucker: Basic information / Printable space | `parallel_printheads_count` (Parallel printheads count), `bed_exclude_area` (Excluded bed area), `bed_exclude_volumes` (Toolhead collision volumes), `bed_exclude_volume_mode` (Collision volume behavior), `support_multi_bed_types` (Support multi bed types), `best_object_pos` (Best object position), `z_offset` (Z offset), `preferred_orientation` (Preferred orientation) |
| Prozess/Drucker: Basic information / Advanced | `printer_structure` (Printer structure), `gcode_skip_config_block` (Skip G-code config block), `pellet_modded_printer` (Pellet Modded Printer), `bbl_use_printhost` (Use 3rd-party print host), `printer_agent` (Printer Agent), `use_3mf` (Use 3MF instead of G-code), `scan_first_layer` (Scan first layer), `enable_power_loss_recovery` (Power Loss Recovery), `wrapping_exclude_area` (Probing exclude area of clumping), `disable_m73` (Disable set remaining print time) |
| Prozess/Drucker: Basic information / Belt printer | `belt_printer` (Enable belt printing), `belt_printer_infinite_y` (Infinite Y axis), `belt_slice_rotation_angle` (Belt tilt angle), `belt_slice_rotation` (Belt tilt axis), `belt_support_floor_offset` (Support Floor Z offset) |
| Prozess/Drucker: Basic information / Machine frame transforms | `gcode_remap_x`, `gcode_remap_y`, `gcode_remap_z`, `belt_frame_tilt_decouple` (Decouple machine-frame tilt), `belt_frame_tilt_angle` (Machine-frame tilt angle), `thumbnails_format` (Format of G-code thumbnails), `use_firmware_retraction` (Use firmware retraction), `spaghetti_detector` (Enable spaghetti detector), `time_cost` (Time cost), `build_plate_tilt_x` (Build plate tilt X), `build_plate_tilt_y` (Build plate tilt Y) |
| Prozess/Drucker: Basic information / Cooling Fan | `fan_speedup_time` (Fan speed-up time), `fan_speedup_overhangs` (Only overhangs), `fan_kickstart` (Fan kick-start time), `part_cooling_fan_min_pwm` (Minimum non-zero part cooling fan speed) |
| Prozess/Drucker: Basic information / Extruder Clearance | `extruder_clearance_dist_to_rod` (Distance to rod) |
| Prozess/Drucker: Basic information / Adaptive bed mesh | `bed_mesh_min` (Bed mesh min), `bed_mesh_max` (Bed mesh max), `bed_mesh_probe_distance` (Probe point distance), `adaptive_bed_mesh_margin` (Mesh margin) |
| Prozess/Drucker: Basic information / Accessory | `nozzle_hrc` (Nozzle HRC), `auxiliary_fan` (Auxiliary part cooling fan), `fan_direction` (Fan direction), `support_chamber_temp_control` (Support controlling chamber temperature), `support_air_filtration` (Support air filtration), `cooling_filter_enabled` (Use cooling filter) |
| Prozess/Drucker: Machine G-code / File header G-code | `file_start_gcode` (File header G-code) |
| Prozess/Drucker: Machine G-code / Printing by object G-code | `printing_by_object_gcode` (Between Object G-code) |
| Prozess/Drucker: Machine G-code / Clumping Detection G-code | `wrapping_detection_gcode` (Clumping detection G-code) |
| Prozess/Drucker: Machine G-code / Change extrusion role G-code | `change_extrusion_role_gcode` (Change extrusion role G-code) |
| Prozess/Drucker: Machine G-code / Template Custom G-code | `template_custom_gcode` (Custom G-code) |
| Prozess/Drucker: Motion ability / Resonance Compensation | `resonance_avoidance` (Resonance avoidance), `min_resonance_avoidance_speed` (Min), `max_resonance_avoidance_speed` (Max), `input_shaping_emit` (Emit input shaping), `input_shaping_type` (Input shaper type), `input_shaping_freq_x`, `input_shaping_freq_y`, `input_shaping_damp_x`, `input_shaping_damp_y` |
| Prozess/Drucker: Multimaterial / Single extruder multi-material setup | `single_extruder_multi_material` (Single Extruder Multi Material), `manual_filament_change` (Manual Filament Change) |
| Prozess/Drucker: Multimaterial / Wipe tower | `wipe_tower_type` (Wipe tower type), `purge_in_prime_tower` (Purge in prime tower), `enable_filament_ramming` (Enable filament ramming), `tool_change_on_wipe_tower` (Tool change on wipe tower), `wait_for_temp_on_wipe_tower` (Wait for temperature on wipe tower) |
| Prozess/Drucker: Multimaterial / Belt purge tower | `enable_belt_purge_tower` (Enable belt purge tower) |
| Prozess/Drucker: Multimaterial / Single extruder multi-material parameters | `cooling_tube_retraction` (Cooling tube position), `cooling_tube_length` (Cooling tube length), `parking_pos_retraction` (Filament parking position), `extra_loading_move` (Extra loading distance), `high_current_on_filament_swap` (High extruder current on filament swap) |
| Prozess/Drucker: Multimaterial / Advanced | `machine_load_filament_time` (Filament load time), `machine_unload_filament_time` (Filament unload time), `machine_tool_change_time` (Tool change time) |
| Prozess/Drucker: Multimaterial / IDEX/IQEX Configuration | `is_imex` (IDEX/IQEX Printer), `imex_firmware_managed_zones` (Firmware-managed zones), `imex_gantry_count` (Gantry Count), `imex_tools_per_gantry` (Tools per Gantry), `imex_tool_layout` (Tool 1 Position), `imex_nozzle_clearance_x` (Nozzle Clearance X), `imex_nozzle_clearance_y` (Nozzle Clearance Y), `imex_carriage_margin` (Safety Margin), `imex_viz_theme` (Visualization Theme) |
| Prozess/Drucker: Extruder / Basic information | `nozzle_volume_type`, `nozzle_volume` (Nozzle volume), `extruder_printable_height` (Extruder printable height), `extruder_printable_area` (Extruder printable area), `extruder_bed_exclude_volumes` (Extruder collision volumes) |
| Prozess/Drucker: Extruder / Position | `extruder_offset` (Extruder offset) |
| Prozess/Drucker: Extruder / Retraction when switching material | `retract_length_toolchange` (Retraction Length (Toolchange)), `retract_restart_extra_toolchange` (Extra length on restart (Toolchange)), `long_retractions_when_cut` (Long retraction when cut (beta)), `retraction_distances_when_cut` (Retraction distance when cut) |
