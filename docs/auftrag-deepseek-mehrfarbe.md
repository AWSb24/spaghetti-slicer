# Auftrag: Mehrfarbdruck wie in Orca Slicer

Stand: 16.12.2026

## Ziel und Zuständigkeit

Die Mehrfarb-Funktionen sollen sich verhalten wie in Orca Slicer, Kern und
Oberfläche. DeepSeek übernimmt die Umsetzung.

Vorlage ist der Orca-Quellcode in `/workspace/orca-ref` (außerhalb dieses
Repositorys, nur `src/libslic3r` und `src/slic3r/GUI`), Commit
`73b509bae6e2c43388be1c17ec69117b35bbc3fa` vom 16.12.2026. Orca steht unter
AGPL-3.0: Jede übernommene Datei nennt im Kopf Quelldatei und Commit, und
CONTRIBUTING.md führt sie auf.

## Schon vorhanden

Werkzeugwechsel mit `T<n>` und `toolchange_gcode`, einfacher Wischturm,
Spülmengen je Filamentpaar (auch aus den Farben abgeleitet), Filamentplätze mit
Farbe und Typ, Filament je Objekt und Teil, `support_extruder` und
`support_interface_extruder`, Import von Farbmalerei, Materialien und Texturen
aus 3MF. Einzelheiten in TICKETS.md, Zeile „Mehrere Extruder“.

## Pakete

| Nr. | Paket | Vorlage in Orca (`src/libslic3r`) | Abnahme |
|---|---|---|---|
| M0 | Veraltete Testerwartung: Der Drache ist zweifarbig bemalt | – | `project_extruders_of_real_files` grün. **Erledigt** |
| M1 | Vorschau in Filamentfarben mit Verbrauch je Filament | – | Ein Druck mit zwei Filamenten öffnet in deren Farben. **Gebaut**, am Bildschirm nicht abgenommen |
| M2 | Filament je Merkmal: Wände außen und innen, Füllung, massive Füllung, Ober- und Unterseite, Brim, Wischturm | `PrintConfig.cpp` (`outer_wall_filament_id` ab Zeile 6373, `sparse_infill_filament_id` ab 5454, `brim_filament_id` ab 2344, alte Namen ab 10174) | Zwei Filamente, Füllung auf Filament 2: nur die Füllung druckt mit `T1`. **Gebaut** außer dem Filament für den Wischturm; offen auch, ob `features.rs` eine Quellenangabe zu Orca braucht. Am Bildschirm und am Drucker ungeprüft |
| M3 | Spülen in Füllung, Objekt oder Stützen (`flush_into_*`) | `GCode/ToolOrdering.cpp`, `WipingExtrusions` ab Zeile 3427 | Mit `flush_into_infill` sinkt das Turmvolumen um das in die Füllung gespülte. **Gebaut** |
| M4 | Wischturm: Brim, Rippenwand, Kegel, Drehung, `prime_volume`; Turm in der Plattenansicht sichtbar und verschiebbar | `GCode/WipeTower2.cpp` (ab Zeile 1899, 2008, 2486), `PrintConfig.cpp` ab 8759 | Jede Option ändert den Turm sichtbar; Verschieben ändert `prime_tower_x`/`y`. **Gebaut**, auch die Plattenansicht; am Bildschirm ungeprüft |
| M5 | Reihenfolge der Werkzeugwechsel (`toolchange_ordering`, zyklisch, erste Schicht) | `GCode/ToolOrdering.cpp` ab Zeile 2941 | Gleiche Reihenfolge wie Orca bei vier Filamenten. **Gebaut**: zyklisch und erste Schicht; die Standardreihenfolge ist weiter unsere, nicht Orcas |
| M6 | Bemalen feiner als ganze Dreiecke, Werkzeuge Kreis, Kugel, Füllen, Höhenbereich, Pinselvorschau | `TriangleSelector.cpp`, `../slic3r/GUI/Gizmos/GLGizmoMmuSegmentation.cpp` | Ein Strich auf einer Würfelfläche färbt nur den Strich; bleibt nach Speichern und Laden. **Gebaut**: Teilen beim 3MF-Import, Kugelpinsel, Kreis, Füllen, Höhenbereich und Pinselring (am Bildschirm ungeprüft) |
| M7 | Filamentprofile je Platz (Temperaturen, Kühlung, Fluss) | – | Zwei Materialien drucken mit ihren eigenen Temperaturen. **Gebaut** |
| M8 | Farbbereiche wie Orca (`mmu_segmented_region_max_width`, Verzahnung) und Ooze Prevention | `MultiMaterialSegmentation.cpp` | eigene Abnahme je Teil. **Gebaut**, am Drucker ungeprüft |

Nicht möglich, solange die Bambu-Netzwerkschnittstelle fehlt: die Zuordnung
zu AMS-Plätzen beim Senden an den Drucker.

## Regeln

- Neue Einstellungen sind ab Werk aus: Bisherige Einstellungen ergeben denselben
  G-Code wie vorher.
- Werkzeugwechsel- und Turm-G-Code ist am X1C erprobt
  ([Teststand](bambu-x1c-farbwechsel-teststand.md)). Was ihn ändert, gilt bis
  zu einem neuen Druck als am Drucker ungeprüft.
- Gearbeitet wird je Paket auf einem eigenen Zweig. Claude prüft mit
  `git diff`, Format, Clippy (nativ und wasm32) und Tests.
- `slicer-fdm/src/lib.rs` (12 400 Zeilen) und `app.rs` sind zu groß für
  `run_agent`: Es liest bis ans Schrittlimit und schreibt wenig oder nichts.
  Bewährt hat sich eine neue Datei mit vollständig vorgegebener Schnittstelle.
