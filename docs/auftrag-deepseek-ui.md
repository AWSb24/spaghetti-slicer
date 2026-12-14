# Auftrag an DeepSeek: Oberfläche und Bambu-Lab-Anbindung

Stand: 14.12.2026

## Zuständigkeit

Du übernimmst die gesamte Oberfläche (`crates/slicer-ui`) einschließlich der
Anbindung an Bambu-Lab-Drucker.

## Zuerst: Der Build ist kaputt

Die Schichthöhen-Ansicht (U6) liegt halb fertig und nicht committet im
Arbeitsverzeichnis. `slicer-ui` kompiliert nicht:

- `src/app.rs` bindet `mod layer_panel` ein, `src/app/layer_panel.rs` fehlt.
- `src/app.rs` verwendet `Icon::Layers`, das es in `src/icons.rs` nicht gibt.
- `src/layer_view.rs` (neu, nicht versioniert) ist vorhanden.

## Offene UI-Aufgaben

U6 bis U11 aus [ui-engine-interface.md](ui-engine-interface.md), Abschnitt 9.3.
Die Lücken zu Orca Slicer und Bambu Studio stehen in
[ui-vergleich-orca-bambu.md](ui-vergleich-orca-bambu.md). Das Bearbeiten der
Schichthöhen wartet auf F5 (Engine).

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

Der volle Schlüsselsatz für die X1C (`crates/slicer-formats`) ist als `cd8595d`
auf dem Zweig `feature/bambu-full-settings` committet, nicht gepusht. Das
Arbeitsverzeichnis steht auf diesem Zweig. Der Test am Drucker steht noch aus.

Nicht committet sind: `crates/slicer-fdm` (Skirt), die Schichthöhen-Ansicht und
Doku. Viele weitere Dateien unterscheiden sich nur in den Zeilenenden.
