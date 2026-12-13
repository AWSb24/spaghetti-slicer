# Teststand: AMS-Farbwechsel auf der Bambu Lab X1 Carbon

Stand: 2026-12-13. Mit diesem Dokument kann eine neue Session nahtlos weiterarbeiten.

## Problem

Ein zweifarbiger Würfel soll bei Z = 10 mm von AMS-Slot 1 auf Slot 4 wechseln.
Slot 2 ist defekt, in Slot 3 liegt PETG, deshalb werden Slot 1 und 4 verwendet.

Die `.gcode.3mf`-Datei, die Spaghetti Slicer schreibt, druckt auf der X1C, aber
die Farbe wechselt nicht. Mit der Referenzdatei aus Bambu Studio klappt der Wechsel.

## Testdateien

Die Dateien liegen in `corpus/bambu-test/`. Der Ordner ist git-ignoriert und darf
nie committet werden.

| Test | Datei | Inhalt | Ergebnis am Drucker |
|---|---|---|---|
| 1 | `bambu-test-1-cube.gcode.3mf` | einfarbiger Würfel | gedruckt, sauber |
| 2 | `bambu-test-2-two-colours-slots-1-4.gcode.3mf` | zweifarbig, älterer Container | durch Test 4 ersetzt |
| 3 | `bambu-test-3-bambu-studio-reference.gcode.3mf` | Referenz aus Bambu Studio | **Farbwechsel bei 10 mm ok** |
| 4 | `bambu-test-4-two-colours-new-container.gcode.3mf` | unser G-Code + unser Container | **kein Farbwechsel** |
| 5 | `bambu-test-5-reference-container-our-gcode.gcode.3mf` | Referenz-Container + unser G-Code (bytegleich zu Test 4) | **Farbwechsel ok** |
| 6 | `bambu-test-6-new-container-bambu-filament-list.gcode.3mf` | Test 4, nur Filamentliste in `slice_info.config` wie Referenz | nicht gedruckt, nicht nötig |
| 7 | `bambu-test-7-new-container-bambu-project-settings.gcode.3mf` | Test 4, nur `Metadata/project_settings.config` aus der Referenz | **Farbwechsel ok** |
| 8 | `bambu-test-8-new-container-bambu-rest.gcode.3mf` | Test 4 mit allem aus der Referenz außer G-Code und project_settings | nicht gedruckt, nicht nötig |
| 9 | `bambu-test-9-new-container-printer-settings.gcode.3mf` | **neuer Writer** (siehe unten), G-Code bytegleich zu Test 4 | gestartet am 13.12.: **Filamentanzeige am Drucker falsch** (bei Test 7 ok); Farbwechsel noch offen |
| 10 | `bambu-test-10-slot-colours.gcode.3mf` | wie Test 9, aber die unbenutzten Slots 2 und 3 mit ihren eingestellten Farben | **noch offen** |
| 11 | `bambu-test-11-bambu-filament-ids.gcode.3mf` | Test 9, nur `filament_ids`, `filament_settings_id` und `filament_vendor` wie in Test 7 (von Hand geändert, nicht vom Writer) | **noch offen** |

Die MD5 des G-Codes ist in Test 4, 5, 9, 10 und 11 identisch: `AE1E20AF035D2F5FE36C7D31311AC243`.

## Erkenntnisse

- **Der G-Code ist nicht die Ursache** (Test 5). Der Werkzeugwechsel bei Z 10.2
  (`M620 S3A … T3 … M621 S3A`) stimmt Befehl für Befehl mit der Referenz überein.
- **Die Ursache liegt in `Metadata/project_settings.config`** (Test 7).
  - Unser Writer schrieb dort bisher nur 14 Schlüssel, Bambu Studio schreibt 637.
  - Die Referenz enthält unter anderem `filament_settings_id`, `filament_vendor`,
    `filament_self_index`, `filament_extruder_variant`, `filament_nozzle_map`,
    `printer_settings_id`, `print_settings_id`, die `extruder_*`-Listen,
    `physical_extruder_map`, `master_extruder_id` und `flush_volumes_matrix`.
  - Die Referenz schreibt `filament_ids` = `GFA00` (Bambu PLA Basic), wir `GFL99` (Generic PLA).
  - Die Referenz enthält keinen Schlüssel `nozzle_type`, wir schreiben `["hardened_steel"]`.
  - Welcher Schlüssel genau fehlt, ist noch nicht eingegrenzt.

## Änderung im Code (Test 9)

`crates/slicer-formats/src/bambu.rs`:

- `project_settings()` schreibt jetzt zusätzlich die Schlüssel, die Drucker,
  Extruder und Filamentprofile benennen (35 statt 14 Schlüssel):
  - `filament_settings_id`, `filament_vendor`, `filament_self_index`,
    `filament_extruder_variant`, `filament_nozzle_map`
  - `physical_extruder_map`, `extruder_type`, `extruder_variant_list`,
    `extruder_nozzle_count`, `extruder_max_nozzle_count`, `extruder_nozzle_diameter`,
    `extruder_nozzle_volume_type`, `nozzle_volume_type`, `default_nozzle_volume_type`
  - `print_extruder_id`, `print_extruder_variant`, `printer_extruder_id`,
    `printer_extruder_variant`, `master_extruder_id`, `printer_technology`,
    `printer_settings_id`, `printer_variant`
- Neue Funktion `Machine::profile_suffix()`. Sie liefert die Druckerkennung in den
  Bambu-Profilnamen, zum Beispiel `X1C` in `Generic PLA @BBL X1C`.
- Der Test `container_names_printer_nozzle_plate_and_filaments` prüft die neuen Schlüssel.

## Filamentanzeige (Test 9 → Test 10)

- In `project_settings.config` von Test 9 standen für die unbenutzten Slots 2 und 3
  Art, Farbe und ID des ersten Filaments (`#0A2989` statt `#808080`). Test 7 hatte
  dort die Werte der Referenz, also Grau.
- Der Writer nimmt für unbenutzte Slots jetzt `filament_colours` und
  `filament_type` (`Machine::slots`).
- Noch nicht bestätigt, dass das die falsche Anzeige erklärt. Weitere Unterschiede
  zu Test 7: `filament_ids` `GFL99` statt `GFA00`, `filament_settings_id`
  „Generic PLA“ statt „Bambu PLA Basic“, `filament_vendor`.
- **Prüfen ohne zu drucken:** Druck starten, die Filamentzuordnung auf dem
  Bildschirm ablesen, abbrechen. Festhalten: Farben, Namen und vor allem, welchem
  AMS-Fach jedes Filament zugeordnet ist (Filament 4 muss auf A4 zeigen, sonst
  lädt `T3` das falsche Fach).
- In Slot 3 liegt PETG. Dafür beim Erzeugen
  `-s "filament_type=PLA,PLA,PETG,PLA"` angeben (ändert den G-Code-Kopf).

## Nächste Schritte

1. **Test 10 und 11 auf der X1C starten**, die Filamentzuordnung ablesen und
   abbrechen (siehe „Filamentanzeige“).
2. **Die Datei mit richtiger Anzeige drucken**, mit AMS-Slot 1 und 4.
3. **Wenn die Farbe wechselt:** Der Farbwechsel-Fix ist bestätigt. Die Tabelle
   oben aktualisieren.
4. **Wenn die Farbe nicht wechselt:** Die übrigen Schlüssel der Referenz weiter
   eingrenzen. Dazu `project_settings.config` aus Test 7 in zwei Hälften teilen,
   jeweils zu unseren Schlüsseln hinzufügen und drucken. Erste Kandidaten:
   - `filament_ids` = `GFA00`
   - `nozzle_type` weglassen
   - `enable_prime_tower`
   - `flush_volumes_matrix`
   - `print_settings_id`
   - `filament_map` mit nur einem Eintrag `["1"]` wie in der Referenz
5. Noch offen ist, wie der Druck gestartet wird: über Bambu Studio, die Handy-App
   oder direkt am Drucker. Das beeinflusst, wer den Container liest.

## Testdateien neu erzeugen

In Git Bash, im Projektordner:

```sh
export PATH="/c/Users/Anton/.cargo/bin:$PATH"
cargo build --release -p slicer-cli
B=corpus/bambu-test
<target>/release/spaghetti-slicer.exe slice $B/two-colour-cube-slots-1-4.3mf \
  -c profiles/printers/bambu-x1c.toml -c profiles/materials/pla.toml \
  -s extruder_count=4 -s "filament_colours=#0A2989,#808080,#808080,#F55A74" \
  -o $B/bambu-test-N-<name>.gcode.3mf
```

`<target>` ist das Cargo-Zielverzeichnis. Weil das Projekt auf einem Netzlaufwerk
liegt, steht es lokal (`CARGO_TARGET_DIR`).

Zum Vergleichen: `unzip -p <datei> Metadata/project_settings.config`.

## Weitere offene Punkte außerhalb dieses Tests

- Testdruck auf dem Anycubic Mono X: `corpus/spaghetti-benchy-test.pwmx`. Noch kein Ergebnis.
- Ein Orca- oder Bambu-Projekt mit gemalter Naht, Stützen und Brim-Ohren zum Testen.
- Projektdateien mit eigenen Extrudern für Teile und Modifier.
- UI-Anbindung (Dateiauswahl für OBJ/AMF/SVG, Statistik-Legende, Vorschau und
  Speichern). Daran arbeitet DeepSeek.
