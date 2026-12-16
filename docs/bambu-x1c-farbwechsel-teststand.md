# Teststand: AMS-Farbwechsel auf der Bambu Lab X1 Carbon

Stand: 2026-12-15 (Test 19 und 20 erfolgreich). Mit diesem Dokument kann eine neue Session nahtlos weiterarbeiten.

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
| 10 | `bambu-test-10-slot-colours.gcode.3mf` | wie Test 9, aber die unbenutzten Slots 2 und 3 mit ihren eingestellten Farben | gestartet am 13.12.: **Filamentzuordnung falsch** |
| 11 | `bambu-test-11-bambu-filament-ids.gcode.3mf` | Test 9, nur `filament_ids`, `filament_settings_id` und `filament_vendor` wie in Test 7 (von Hand geändert, nicht vom Writer) | gestartet am 13.12.: **Filamentzuordnung falsch** |
| 12 | `bambu-test-12-our-keys-reference-values.gcode.3mf` | nur unsere Schlüssel (ohne `nozzle_type`), alle Werte wie in Test 7 | **kein Auswahlmenü** |
| 13 | `bambu-test-13-reference-keys-our-values.gcode.3mf` | alle Schlüssel aus Test 7, die abweichenden Werte und `nozzle_type` wie bei uns | **Auswahlmenü korrekt, gedruckt mit sauberem Farbwechsel** |
| 14 | `bambu-test-14-single-entry-filament-map.gcode.3mf` | Test 10, nur `filament_map` und `filament_nozzle_map` mit einem Eintrag wie in Test 7 | **kein Auswahlmenü** |
| 15 | `bambu-test-15-bambu-formatting-only.gcode.3mf` | Test 10, gleiche Werte, nur die Schreibweise wie Bambu (siehe unten) | **kein Auswahlmenü** |
| 16 | `bambu-test-16-plus-printer-identity.gcode.3mf` | unsere Schlüssel und Werte, dazu 19 Schlüssel zu Drucker, Bett und Profilen | nicht nötig, da Test 19 geht |
| 17 | `bambu-test-17-plus-ams-and-maps.gcode.3mf` | Test 16, dazu die Schlüssel zu AMS, Zuordnung, Spülen und Prime-Turm | nicht nötig, da Test 19 geht |
| 18 | `bambu-test-18-plus-filament-and-hardware.gcode.3mf` | Test 17, dazu die übrigen Schlüssel zu Filament, Düse, Extruder und Maschine | nicht nötig, da Test 19 geht |
| 19 | `bambu-test-19-full-settings-two-colours.gcode.3mf` | **Writer mit vollem Schlüsselsatz**; `project_settings.config` inhaltlich gleich Test 13 | per SD-Karte am 15.12.: **Anzeige richtig, Farbwechsel korrekt, Skirt nur um das Druckobjekt** |
| 20 | `bambu-test-20-full-settings-one-colour.gcode.3mf` | wie Test 19, einfarbiger Würfel | per SD-Karte am 15.12.: **erfolgreich** |
| 21 | `bambu-test-21-benchy-two-colours-slots-1-4.gcode.3mf` | **3DBenchy mit Farbwechsel** bei Z 20 mm (Slot 1, dann Slot 4), ohne Stützen: prüft Überhänge (Bug, Heck) und Bridges (Türen, Fenster, Dach). Eingabe `benchy-two-colours-slots-1-4.3mf`; Druckzeit etwa 45 min | **erfolgreich** (SD-Karte, X1C) |

Die MD5 des G-Codes ist in Test 4, 5 und 9 bis 18 identisch: `AE1E20AF035D2F5FE36C7D31311AC243`.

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

## Filamentanzeige (Test 9 bis 18)

- In `project_settings.config` von Test 9 standen für die unbenutzten Slots 2 und 3
  Art, Farbe und ID des ersten Filaments (`#0A2989` statt `#808080`). Test 7 hatte
  dort die Werte der Referenz, also Grau.
- Der Writer nimmt für unbenutzte Slots jetzt `filament_colours` und
  `filament_type` (`Machine::slots`).
- Das erklärt die falsche Anzeige **nicht**: Test 10 zeigt sie ebenfalls. Die
  grauen Werte bleiben, weil sie der Referenz entsprechen. Auch `filament_ids`,
  `filament_settings_id` und `filament_vendor` (Test 11) sind es nicht allein.
- Test 10 und 11 zeigen die Zuordnung weiterhin falsch. Test 7 unterscheidet sich
  von beiden nur in `project_settings.config`: 637 statt 35 Schlüssel, und zehn
  gemeinsame Werte weichen ab (`filament_map`, `filament_nozzle_map`,
  `filament_ids`, `filament_settings_id`, `filament_vendor`,
  `extruder_variant_list`, `print_extruder_id`, `print_extruder_variant`,
  `printer_extruder_id`, `printer_extruder_variant`).
- Ein weiterer Unterschied zu Test 7 ist die Schreibweise: Bambu schreibt jeden
  Listenwert in eine eigene Zeile und nutzt `CRLF`, unser Writer schreibt jede
  Liste in eine Zeile mit `LF`. Als JSON ist das gleich, für die Firmware
  vielleicht nicht. Test 12 bis 15 haben die Schreibweise von Bambu. Die
  Umsetzung gibt Test 7 bytegleich wieder.
- Zeigt Test 15 richtig an, lag es an der Schreibweise. Sonst trennen Test 12 und
  13 „falsche Werte“ von „fehlende Schlüssel“:

  | Test 12 | Test 13 | Ursache |
  |---|---|---|
  | richtig | falsch | einer der abweichenden Werte oder `nozzle_type` |
  | falsch | richtig | ein fehlender Schlüssel |
  | richtig | richtig | erst das Zusammenspiel von beidem |
  | falsch | falsch | beides |

- **Ergebnis Test 12 bis 15:** Nur Test 13 zeigt das Menü. Unsere Werte sind also
  brauchbar, es **fehlt mindestens ein Schlüssel**. Die Schreibweise allein ist es
  nicht. Ob sie zusätzlich nötig ist, ist noch offen.
- Test 16 bis 18 bauen aufeinander auf (Schreibweise wie Bambu). Der erste mit
  Menü zeigt, in welcher Gruppe der letzte nötige Schlüssel liegt. Zeigt keiner
  das Menü, liegt er im Rest aus Test 13.
- **Druck von Test 13:** sauber durchgelaufen, Farbwechsel ohne Probleme. Der
  Prime-Turm sieht anders aus als bei Orca Slicer. Die Skirt-Linie läuft um Würfel
  und Turm, erwartet war nur um die Druckobjekte (im Code bisher so gewollt,
  Commit `24ddbdb`).
- **Beobachtung am Drucker (13.12.):**
  - Test 7: Filamentansicht mit Auswahlmenü für den AMS-Slot je Filament, Slot 1
    und 4 richtig vorausgewählt.
  - Test 9, 10 und 11: nur zwei quadratische Kästchen ohne Auswahlmenü, dazu der
    Hinweis, die Filamente von links nach rechts einzulegen, weil keine
    Zuordnung zu den Slots möglich war.
- **Prüfen ohne zu drucken:** Druck starten, schauen, ob das Auswahlmenü für die
  Slots erscheint, abbrechen. „Richtig“ heißt: Menü da, Slot 1 und 4 gewählt.
- In Slot 3 liegt PETG. Dafür beim Erzeugen
  `-s "filament_type=PLA,PLA,PETG,PLA"` angeben (ändert den G-Code-Kopf).

## Voller Schlüsselsatz im Writer (14.12.)

- Für die X1 Carbon schreibt `bambu.rs` jetzt alle Schlüssel der Referenz und
  `nozzle_type`. Die Werte liegen in
  `crates/slicer-formats/src/bambu_x1c_settings.json`; was den Druck benennt
  (Drucker, Düse, Platte, Filamente), überschreibt der Writer.
- Die übrigen Werte (Temperaturen, Geschwindigkeiten, Start-G-Code) sind die von
  Bambu Studio mit PLA Basic und 0,20 mm, nicht die des Drucks, auch bei PETG
  oder einer anderen Schichthöhe. Gedruckt wird nach dem G-Code.
- Andere Drucker bekommen weiter nur die 35 Schlüssel. Für sie fehlt ein Export
  aus Bambu Studio. (Überholt durch `ecfd4eb`, siehe „Exports“ unten.)
- Der G-Code von Test 19 weicht von Test 13 ab (MD5 `94F65EEA…`), weil er mit
  der Skirt-Änderung (Commit `2d78ab4`) erzeugt ist. Am Drucker bestätigt: Der Skirt läuft nur um das Druckobjekt.
- Zeigt Test 19 kein Menü, zuerst hier suchen: Gegenüber Test 13 steht
  `nozzle_type` jetzt an seiner Stelle im Alphabet statt am Ende, und G-Code und
  `slice_info.config` sind wegen der Skirt-Änderung anders.
- Listenlängen bei anderer Filamentzahl: `inherits_group`,
  `different_settings_to_system` (n+2), `flush_volumes_vector` (2n) und
  `flush_volumes_matrix` (n²) sind an Bambu-Studio-Projekten mit 3, 4 und 9
  Filamenten belegt. Die `filament_dev_*`-Listen und 12 Werte je Düsenvariante (etwa
  `nozzle_temperature`, hier 2 Einträge) behalten die Länge der Referenz. Die X1C
  akzeptiert das mit einem Filament (Test 20, 15.12.); bei anderen Filamentzahlen
  ist es nicht geprüft.

## Nächste Schritte

**Ergebnis 15.12.: Test 19 und 20 sind erfolgreich** (Anzeige, Farbwechsel, Skirt; ein Filament). Der Farbwechsel-Test ist damit abgeschlossen. Test 16 bis 18 sind nicht mehr nötig, außer man will wissen, welche Schlüsselgruppe das Menü auslöst.

Stand vom 14.12.: **Zuerst Test 19 und 20** starten: Erscheint das Auswahlmenü, dann drucken.
Zeigen beide das Menü und druckt Test 19 mit Farbwechsel, sind Test 16 bis 18
nur noch nötig, um den Schlüsselsatz einzugrenzen. Die Schritte darunter sind
der Stand vom 13.12.

1. **Test 16, 17, 18 auf der X1C starten und wieder abbrechen**, der Reihe nach,
   bis das Auswahlmenü erscheint (siehe „Filamentanzeige“).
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
5. Die Dateien kommen per SD-Karte zum Drucker und werden am Drucker gestartet
   (Stand 15.12.). Den Container liest also die Firmware selbst, nicht Bambu
   Studio oder die Handy-App.

## Exports aus Bambu Studio für weitere Drucker (15.12.)

Bambu Studio lässt sich auf dieser Maschine nicht starten (das AppImage braucht
`libtiff.so.5`, hier gibt es nur `.so.6`). Die Exports kommen deshalb von Hand:

1. Bambu Studio öffnen und den Drucker wählen (A1, A1 mini, P1S, H2D …).
2. `corpus/bambu-test/benchy-two-colours-slots-1-4.3mf` laden. Die zwei Teile
   (Boot unter und ab 20 mm) liegen schon auf Filament 1 und 4. Beim Drucker ohne
   AMS oder mit weniger Plätzen die Filamente 1 und 2 nehmen.
3. Schneiden und als `.gcode.3mf` exportieren („Platte exportieren“), nicht als
   reines G-Code.
4. Die Dateien nach `corpus/bambu-test/export-<drucker>.gcode.3mf` legen.

**Stand 15.12.: offen.** Diese Exporte macht der Nutzer; es liegt noch keiner
vor.

Wozu (geprüft am 15.12.): Schlüssel fehlen dem Writer bei Bambu-Lab-Druckern
nicht mehr. Seit `ecfd4eb` nimmt er sie aus der Voreinstellung; die Datei für den
A1 (`--printer "Bambu Lab A1 0.4 nozzle"`) hat 650, darunter alle 638 des X1C.
Die Exporte dienen nun dem Vergleich der Werte mit Bambu Studio. Nur der X1C ist
am Drucker bestätigt, und zwar mit `profiles/printers/bambu-x1c.toml`, nicht mit
`--printer`. Drucker anderer Hersteller bekommen weiter nur die 35 Schlüssel.

Die Benchy-Eingabe entsteht mit `python3 -I tools/two-colour-benchy.py
corpus/3dbenchy/3dbenchy.stl OUT.3mf [CUT_MM LOWER UPPER]` (Standard 20 mm,
Extruder 1 und 4). Das Boot wird bei der Höhe in zwei Teile geschnitten; die
offenen Schnittflächen schließt die Netzreparatur. Test 21 entstand so:

```sh
spaghetti-slicer slice corpus/bambu-test/benchy-two-colours-slots-1-4.3mf --keep-positions \
  -c profiles/printers/bambu-x1c.toml -c profiles/materials/pla.toml \
  -s extruder_count=4 -s "filament_colours=#0A2989,#808080,#808080,#F55A74" \
  -o corpus/bambu-test/bambu-test-21-benchy-two-colours-slots-1-4.gcode.3mf
```

Ein Farbwechsel mit Modifier (Benchy ganz auf einem Extruder, ein Quader ab 20 mm
auf dem anderen) geht ebenfalls. Bis zum 16.12. plante er mit Primeturm 61
Werkzeugwechsel statt 1: Ein Flächenrest, zu klein zum Drucken, zählte als
Extruder auf der Schicht. Seit der Korrektur ist es ein Wechsel (nachgestellt mit
der Benchy und dem X1C-Profil). Nicht am Drucker geprüft.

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
