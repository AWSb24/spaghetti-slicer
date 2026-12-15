# Auftrag an DeepSeek: Oberfläche und Bambu-Lab-Anbindung

Stand: 15.12.2026

## Zuständigkeit

Du übernimmst die gesamte Oberfläche (`crates/slicer-ui`) einschließlich der
Anbindung an Bambu-Lab-Drucker.

## Stand (15.12.2026)

`main` baut und alle Tests laufen (`cargo test --workspace`). Die Schichthöhen-
Ansicht (U6, nur lesend) ist gemergt, ebenso der Test für Malen über
Transformationen (F3). `feature/move-only` (PR 4) ist noch offen und gehört dir.

## Aufgaben

1. **U6 bis U11** aus [ui-engine-interface.md](ui-engine-interface.md),
   Abschnitt 9.3, weiter abarbeiten. Die Lücken zu Orca Slicer und Bambu Studio
   stehen in [ui-vergleich-orca-bambu.md](ui-vergleich-orca-bambu.md).
   - U6: Die Ansicht liest nur. Das Bearbeiten der Schichthöhen wartet auf F5
     (Engine, noch offen).
   - U7 Boolesche, Teilen- und Messwerkzeuge. U8 Worker mit `preview_gcode` und
     `write_gcode_to`. U9 Legende mit Zeit und Filament je Schicht und Objekt.
     U10 `settings_ui.rs` aus `setting_entries` aufbauen. U11 Dateidialog um
     `obj`, `amf` und `svg`.
2. **Einklappbare Abschnitte im rechten Menü.** Die Abschnitte der rechten Leiste
   (`side_panel` in `crates/slicer-ui/src/app.rs`: Drucker, Filament, Objekte,
   Prozess, dazu Einstellungsdateien und Objekteinstellungen) sollen sich ein-
   und ausklappen lassen.
   - Der Kopf (`section_head`, Symbol und Titel) wird zum Schalter, mit
     Pfeil für den Zustand. Ein Klick auf den ganzen Kopf klappt um.
   - Der Zustand bleibt beim Neuzeichnen und möglichst über Neustarts erhalten
     (egui-Speicher, `CollapsingState`). Standard: alle offen.
   - Ein eingeklappter Abschnitt zeigt eine Zeile mit dem Wichtigsten, etwa den
     Druckernamen, damit man sieht, was gewählt ist.
   - Tastatur und Beschriftung wie bei den übrigen Bedienelementen, Texte über
     `tr()` (Deutsch und Englisch).

## Bambu-Lab-Anbindung

Es gibt nach einer kurzen Websuche (vor allem Community-Seiten, nicht gegen
Bambus Wiki geprüft) **keine öffentliche, offiziell dokumentierte API**.

- **LAN-Modus mit Entwicklermodus:** Am Drucker einzuschalten. Steuerung über
  MQTT, Dateiübertragung über FTP. Das Protokoll ist von der Community
  nachvollzogen, etwa in OpenBambuAPI.
- **Ungeprüft, aus dem Gedächtnis:** MQTT auf Port 8883 (TLS), FTPS auf Port
  990, Anmeldung mit dem Zugangscode des Druckers. Vor dem Bauen prüfen.
- Ohne Entwicklermodus lehnt Firmware seit Januar 2025 Steuerbefehle von
  Drittsoftware ab. Mit ihm ist der Drucker von Bambu Cloud und der Handy-App
  getrennt. Die Oberfläche sollte beides sagen.
- **Nicht verwenden:** Bambus Netzwerk-Plugin (proprietär, siehe
  [Entscheidung 0003](decisions/0003-license-agpl.md)). Die Cloud-Anbindung ist
  laut PRD kein Ziel.
- Vorhandener Platz dafür: `crates/slicer-send` (heute Moonraker und OctoPrint)
  und der Gerät-Tab in `crates/slicer-ui/src/app/device.rs`.
- Hochgeladen wird die `.gcode.3mf` aus `slicer_formats::write_gcode_3mf`. Eine
  beim Senden übergebene AMS-Zuordnung muss zur Filamentliste dieser Datei
  passen. Was die X1C von der Datei braucht, steht im
  [Teststand](bambu-x1c-farbwechsel-teststand.md).
- Die PRD-Frage Q4 ist damit erst zum Teil beantwortet. Getestet wird an einer
  X1 Carbon mit AMS.

## Druckerwahl mit den Voreinstellungen von Orca und Bambu

Die Engine kennt 1215 Drucker ([printers.md](printers.md)), die Oberfläche
bietet sie noch nicht an. Dafür vorhanden:

- `slicer_printers::index()` listet Hersteller, Name, Modell und Düse.
- `slicer_printers::printer(name)?.settings()?` liefert die vollständigen
  `Settings`, einschließlich `printer_preset`. Nur `printer_preset` zu setzen
  reicht nicht.
- Neue Einstellungen: `printer_preset`, `dialect`, `bed_origin_x`,
  `bed_origin_y`, `bed_round`, `extruder_offsets`. Die 3D-Ansicht muss runde
  Betten (`bed_round`) selbst zeichnen; die Koordinaten im Programm zählen
  weiter ab der vorderen linken Ecke.
- Neue Fehler: `GcodeError::Template`, `UnknownPrinter`, `OutsideRoundBed`.

## Nicht überschreiben

Der volle Schlüsselsatz für die X1C (`crates/slicer-formats`) ist am Drucker
bestätigt (Test 19 und 20, siehe [Teststand](bambu-x1c-farbwechsel-teststand.md)).
Der Skirt läuft nur um die Objekte. Das gehört der Engine, nicht der Oberfläche.

Zeilenenden: Das Repository ist auf LF festgelegt (`.gitattributes`). Neue Dateien
mit LF schreiben.
