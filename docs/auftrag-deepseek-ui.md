# Auftrag an DeepSeek: Oberfläche und Bambu-Lab-Anbindung

Stand: 16.12.2026

## Zuständigkeit

Du übernimmst die gesamte Oberfläche (`crates/slicer-ui`) einschließlich der
Anbindung an Bambu-Lab-Drucker.

## Stand (16.12.2026)

Alles Folgende ist in `main` gemergt und auf GitHub, siehe
[Stand 16.12.](stand-2026-12-16.md). Offene Zweige gibt es nicht. Dazu gehören
die Modi „Nur verschieben“ (M) und „Drehen“ (R) aus `feature/move-only`; sie
schalten beim Wählen auch das Messwerkzeug aus. Am Bildschirm sind sie noch
nicht abgenommen.

## U6: gebaut und gemergt am 16.12.

Das Schichtprofil des gewählten Objekts lässt sich in der Schichthöhen-Ansicht
bearbeiten (`slicer_ui::layer_edit`, `app/layer_plot.rs`,
`app/layer_panel.rs`). Offen: am Bildschirm ansehen, vor allem die Höhe der
Ansicht in einem kleinen Fenster. Bekannt: Der Schichtplan wird weiter im
UI-Thread gerechnet, wie bisher erst bei losgelassener Maustaste.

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

## Druckerwahl mit den Voreinstellungen von Orca und Bambu: gebaut und gemergt am 16.12.

„Alle Drucker…“ in der Drucker-Sektion öffnet die Suche über alle 1215
Voreinstellungen (`app/printer_picker.rs`). Ein Preset ist eine eingebaute
Settings-Datei `preset:<Name>` (`slicer_ui::profiles`); Filament- und
Prozessprofile liegen darüber, ein Druckerprofil ersetzt es.

Offen: am Bildschirm ansehen, auch die runden Betten (`bed_round`), die die
3D-Ansicht jetzt als Kreis zeichnet. Der Einrichtungsassistent bietet die
Presets nicht an und lässt ein gewähltes unverändert.

## Nicht überschreiben

Der volle Schlüsselsatz für die X1C (`crates/slicer-formats`) ist am Drucker
bestätigt (Test 19 und 20, siehe [Teststand](bambu-x1c-farbwechsel-teststand.md)).
Der Skirt läuft nur um die Objekte. Das gehört der Engine, nicht der Oberfläche.

Zeilenenden: Das Repository ist auf LF festgelegt (`.gitattributes`). Neue Dateien
mit LF schreiben.
