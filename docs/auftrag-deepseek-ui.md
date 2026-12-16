# Auftrag an DeepSeek: Oberfläche und Bambu-Lab-Anbindung

Stand: 15.12.2026

## Zuständigkeit

Du übernimmst die gesamte Oberfläche (`crates/slicer-ui`) einschließlich der
Anbindung an Bambu-Lab-Drucker.

## Stand (15.12.2026)

`main` ist auf GitHub bei `001cb81`. Die Schichthöhen-Ansicht (U6, nur lesend)
ist gemergt, F5 (Schichtprofil je Objekt, `bd50f21`) in der Engine auch.
`feature/move-only` (PR 4) ist noch offen und gehört dir.

## U6: gebaut am 16.12.

Das Schichtprofil des gewählten Objekts lässt sich in der Schichthöhen-Ansicht
bearbeiten (`slicer_ui::layer_edit`, `app/layer_plot.rs`,
`app/layer_panel.rs`). Offen: am Bildschirm ansehen, vor allem die Höhe der
Ansicht in einem kleinen Fenster. Bekannt: Der Schichtplan wird weiter im
UI-Thread gerechnet, seit U6 nur noch bei losgelassener Maustaste.

Arbeitsweise: Über `omniroute-flash` `run_agent` kannst du die Dateien selbst
lesen und, mit `allow_write`, ändern. Gearbeitet wird auf einem eigenen Branch,
nicht auf `main`. Claude prüft danach mit `git diff`, Format, Clippy (nativ und
wasm32) und Tests.

## Übrige Punkte aus Abschnitt 9.3

- **Erledigt:** U9, U10, U11 und die einklappbaren Abschnitte im rechten Menü.
- **U7:** erledigt bis auf den kürzesten Abstand zweier Modelle
  (`closest_point`).
- **U8:** nur die kleine Fassung (Speichern kopiert den G-Code nicht mehr). Die
  Vorschau ohne Text und der gestreamte Export sind offen, siehe UI-G08.

Die Lücken zu Orca Slicer und Bambu Studio stehen in
[ui-vergleich-orca-bambu.md](ui-vergleich-orca-bambu.md).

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
