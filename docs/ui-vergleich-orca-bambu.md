# UI-Vergleich mit OrcaSlicer und Bambu Studio

Stand 13.12.2026, Spaghetti Slicer auf `main` (Commit `e3e0f89`) plus die noch
nicht committeten UI-Änderungen für Ctrl+A und die sechs Kameraansichten
(P1-1, P1-2). Geprüft wurde `crates/slicer-ui` (rund 17.600 Zeilen) am Code;
`cargo test --workspace`, `cargo fmt --check` und `cargo clippy -D warnings`
liefen am 13.12. grün. Die Fenster und der Web-Build wurden nicht gestartet.
Die erste Fassung vom 12.12. bezog sich auf Commit `714f360`.

**Abgrenzung.** [vergleich-orca-bambu.md](vergleich-orca-bambu.md) vergleicht
Einstellungen und Slicer-Verhalten. Diese Datei vergleicht die Oberfläche und
den Arbeitsablauf: was man sieht, wo man es bedient und was dabei fehlt. Beide
Dokumente ergänzen sich; Einstellungszahlen stehen nur hier auf dem aktuellen
Stand. Die Schnittstelle, die die Oberfläche vom Slicer-Kern erwartet, steht in
[ui-engine-interface.md](ui-engine-interface.md); sie begründet die Lücken bei
Malen, variabler Schichthöhe und Geometriewerkzeugen.

**Quellen und Maßstab.**

- Der Code in `crates/slicer-ui`, `docs/settings.md`,
  [Entscheidung 0003](decisions/0003-license-agpl.md) und die vorhandenen
  Projektdateien.
- OrcaSlicer und Bambu Studio aus ihren öffentlichen Quellen und Dokumentationen
  (AGPL-3.0). Einzelne Funktionen sind aus der Oberfläche und den Handbüchern
  abgeleitet, nicht Zeile für Zeile portiert.
- Spaghetti Slicer hat 251 Einstellungen in `docs/settings.md`, davon 109 in den
  fünf Tabs der Seitenleiste (Quality, Strength, Speed, Support, Others). Orca
  zeigt für FDM rund 618 Optionen, Bambu Studio rund 795 (Orca insgesamt: 1029).
- „Parität“ heißt hier: der Arbeitsablauf ist vorhanden und endet mit einem
  brauchbaren Ergebnis. Es heißt nicht, dass jeder Dialog und jeder Randfall
  gleich aussieht.

## Kurzfassung

Die Fensterhülle, der Objektbaum und der Weg vom Modell zum G-code sind weit
gediehen. Der größte Unterschied liegt nicht im Slicen, sondern im Vorbereiten:
Orca und Bambu sind Geometrie- und Malwerkbänke mit mehreren Ebenen von
Einstellungen; Spaghetti ist bisher ein schlanker Slicer mit gutem
Projektformat.

**Neu seit dem 12.12.:** Der Slicer-Kern liefert inzwischen alles, was die
Oberfläche für Malen, Schichtplan, Geometriewerkzeuge, genaue Vorschau und
weitere Formate braucht ([Schnittstelle, Abschnitt 9](ui-engine-interface.md#9-closure-of-phase-1)).
Die Oberfläche ruft diese Funktionen aber noch nicht auf. Die meisten Lücken
unten sind deshalb jetzt reine Oberflächenarbeit. Die Spalte „Kern“ zeigt das.

| Bereich | Oberfläche | Kern | Kurzurteil |
|---|---|---|---|
| Fensterhülle, Tabs, 3D-Ansicht | vorhanden | – | nah an beiden |
| Objektbaum, Teile, Volumen, Höhenbereiche | vorhanden | vorhanden | nah an Orca |
| Schneiden, Auf-Fläche-Legen, Ausrichten, Spiegeln | vorhanden | vorhanden | Kern abgedeckt |
| Boolesch, Teilen, Messen | fehlt | bereit | nur noch Oberfläche |
| Malen (Naht, Farbe, Stütze) | fehlt | bereit, inkl. Import | größte Lücke der Oberfläche |
| Global-/Objekt-/Teil-Einstellungen | teilweise | Geltungsbereiche bereit | Objektwerte ja, Umschalter nein |
| Variabler Schichthöhen-Editor | fehlt | Schichtplan bereit, kein Profil je Objekt | Anzeige möglich, Editor wartet auf F5 |
| Plattenverwaltung | teilweise | – | mehrere Platten, aber wenig Verwaltung |
| Vorschau-Analyse | teilweise | Werte je Pfad und Statistik bereit | Schichten und Linientypen, wenig Messwerte |
| Einstellungsbreite und Profile | teilweise | – | 251 statt 618/795, Import vorhanden |
| Geräte und Drucken | teilweise | – | Moonraker/OctoPrint, kein Bambu-Netzwerk |
| Kalibrierung | teilweise | – | Fenster vorhanden, weniger Drucke |
| Dateiformate | teilweise | OBJ/AMF/SVG bereit, STEP abgelehnt | Dateidialog bietet nur STL/3MF |
| Web-Build | vorhanden | – | Orca/Bambu haben keinen Web-Slicer |

„bereit“ heißt: Die Kernfunktion existiert und ist getestet, die Oberfläche
nutzt sie noch nicht. F- und U-Nummern verweisen auf Abschnitt 9 der
[Schnittstelle](ui-engine-interface.md).

## Was heute umgesetzt ist

Die folgenden Angaben sind aus dem Code abgeleitet; die genannten Funktionen
sind der Einstiegspunkt, keine vollständige Zeilenangabe.

| Oberflächenbereich | Umsetzung | Beleg |
|---|---|---|
| Fenster und Haupttabs | Prepare, Preview, Device, Project; dunkle Farben; Deutsch/Englisch | `app.rs` (`top_bar`, `Tab`), `theme.rs`, `i18n.rs` |
| Dateimenü | Projekt öffnen/speichern/speichern unter, Modelle und Einstellungsdateien hinzufügen, Setup-Assistent, G-code und `.gcode.3mf` exportieren | `app.rs` (`top_bar`) |
| Objektbaum | Objekte, Teile, Modifikatoren, Negativvolumen, Stützblocker/-erzwinge, Höhenbereiche; Auswahl und Umbenennen | `app.rs` (`side_panel`), `plate.rs` |
| Platzieren und Transformieren | Verschieben, Drehen, Skalieren, Kippen mit Ringen, Zentrieren, Duplizieren, Löschen, Rückgängig/Wiederholen | `app.rs` (`toolbar`), `view3d.rs` |
| Geometrie-Werkzeuge | Auf Fläche legen, automatisch ausrichten, Spiegeln, Anordnen, Schneiden mit Neigung und Dübelbohrungen | `app.rs` (`object_menu`, `cut_window`), `plate.rs` |
| 3D-Navigation | Orbit, Pan, Zoom, ganzes Bett; sechs Ansichten über Ansicht-Menü, 3D-Schaltflächen und Tasten 1–6 (noch nicht committet) | `camera.rs` (`CameraView`), `view3d.rs`, `app.rs` (`shortcuts`) |
| Auswahl | Einzel- und Mehrfachauswahl mit Ctrl/Shift; Ctrl+A für alle Modelle (noch nicht committet) | `plate.rs` (`select_all`), `app.rs` (`shortcuts`) |
| Projektdatei | Eigenes 3MF mit Modellen, Platzierungen, Objektwerten, Volumen und Bereichen; Lesen und Schreiben. Naht- und Stützmalerei speichert der Kern im eigenen Namensraum mit | `project.rs`, `app.rs`, `slicer-formats/src/threemf.rs` |
| Orca-/Bambu-Import | Einstellungen, Objekte, Höhenbereiche, Modifikatoren und Volumen. Naht-, Stütz- und Farbmalerei von Orca, Bambu und PrusaSlicer liest der Kern mit (teilweise bemalte Dreiecke als `model.paint_approximated`); in der Oberfläche ist sie weder sichtbar noch bearbeitbar | `project.rs` (`parse_3mf_plate_parts`), `orca.rs` |
| Slicen | Start, Fortschritt, Abbrechen, mehrere Platten nacheinander; im Browser im Web Worker | `app.rs`, `job.rs`, `worker.rs` |
| Vorschau | Schichtregler, Linientyp-Legende, G-code-Ansicht, Farbe nach Typ, Geschwindigkeit, Schichthöhe oder Linienbreite, Bewegungsregler | `app.rs` (`layer_slider`, `legend`, `gcode_view`), `view.rs` |
| Einstellungen | Fünf Tabs, Suche, Werteprüfung, alle Einstellungen, Objektwerte, Werte je Volumen und Bereich | `settings_list.rs`, `settings_ui.rs`, `app.rs` |
| Profile | Setup-Assistent mit Druckern, Düsen und Filamenten; Prozessprofile; Orca-Profile importieren | `profiles.rs`, `wizard.rs`, `settings_ui.rs` |
| Filamente | Plätze, Farben, Spülmengen, Werkzeugwechsel, extruderbezogene Werte | `filaments.rs`, `app.rs` |
| Platten | Mehrere Platten mit Leiste, Wechsel und gemeinsamer Rückgängig-Historie | `plates.rs`, `app.rs` (`plate_bar`) |
| Gerät | Moonraker/OctoPrint: hochladen, Status abfragen, Temperaturen und Fortschritt | `app/device.rs` |
| Kalibrierung | Kalibrierfenster und G-code-Erzeugung für Kalibrierdrucke | `app/calibrate.rs`, `slicer-gcode/src/calibration.rs` |
| Projektseite | Titel, Designer, Lizenz, Notizen und Modellliste je Platte | `app/project_page.rs` |
| Web-Build | WASM, lokale Profile, Slicen im Worker, kein Upload | `web/`, `worker.rs` |

## Delta-Matrix

Legende: **gleich** = Arbeitsablauf vorhanden und vergleichbar; **nah** = Kern
vorhanden, einzelne Bedienschritte oder Randfälle fehlen; **Lücke** = der
Arbeitsablauf fehlt oder ist nur über Umwege erreichbar.

| Bereich | Orca Slicer | Bambu Studio | Spaghetti Slicer | Delta |
|---|---|---|---|---|
| Hauptfenster | Prepare/Preview/Device, Calibration, Projektseite; linke Leiste, 3D, untere Statusleiste | Prepare/Preview/Device, Kalibrierung im Menü; ähnliche Hülle | Prepare/Preview/Device/Project, linke Leiste, 3D, Meldungen | **nah**: Statusleiste, Preferences und Hilfe fehlen |
| Datei-Lifecycle | Neu, Öffnen, Zuletzt geöffnet, Speichern, Speichern unter, Import, Export, Projekt zusammenführen | dito, plus Bambu-Cloud und Drucksendung | Öffnen, Speichern, Speichern unter, Import, Export | **nah**: „Neu“ und „Zuletzt geöffnet“ fehlen; Cloud bewusst nicht |
| Prepare-Werkzeugleiste | Hinzufügen, Text, Messen, Teilen, Boolesch, Zusammenbauen, Schneiden, Malen, Stützen, mehr | ähnlich, mit Bambu-spezifischen Werkzeugen | Hinzufügen, Anordnen, Undo/Redo, Duplizieren, Auf Fläche, Auto-Ausrichten, Spiegeln, Schneiden, Zentrieren, Drehen, Löschen | **Lücke**: Text, Messen, Teilen, Boolesch, Zusammenbauen fehlen; für Boolesch, Teilen und Messen ist der Kern bereit (U7) |
| Transformieren | Numerische Felder, Ringe, Platzieren auf Fläche, Sperren, „umbenennen“ | numerische Felder und Griffe | Ringe und Griffe, Positions-/Dreh-/Skalierfelder, Größe, Spiegel, Auto-Ausrichten | **nah**: absolute Werte und einige Sperren fehlen |
| Geometrie | Schneiden mit Profil, Boolesch, Teilen, Messen, Reparieren, Vereinfachen, Text | ähnlich | Schneiden (auch geneigt, Dübel), Auf Fläche, Auto-Ausrichten, Spiegeln; im Kern zusätzlich Vereinigung, Differenz, Schnittmenge, Teilen in zusammenhängende Stücke, Strahltreffer und nächster Punkt | **nah** beim Schneiden, **Lücke** beim Rest; Boolesch/Teilen/Messen brauchen nur noch die Oberfläche |
| Malen | Naht, Farbe, Stützblocker, Stützverstärker, Höhenbereich, Werkzeuggröße und Undo | gleiche Familie, Bambu-spezifische Farbzuordnung | keine Malwerkzeuge; Stützblocker und Volumen als Objekte. Der Kern hat Naht-, Stütz- und Farbmalerei je Dreieck, liest sie aus Orca-/Bambu-/Prusa-Projekten und behält sie bei Schneiden, Zusammenfügen, Reparatur und Boolesch | **Lücke**, größte Einzellücke der Oberfläche; Datenmodell und Import fertig (U5) |
| Variable Schichthöhe | Interaktiver Profil-Editor, Glätten, adaptive Schichten, Bereichsgrenzen | interaktiver Editor und adaptive Schichten | adaptive Schichten und Höhenbereiche, kein visueller Editor; der Kern gibt mit `plan_layers` die Schichten aus, die gedruckt werden | **Lücke** beim Editor; Anzeige des Plans möglich (U6), ein Profil je Objekt fehlt noch im Kern (F5) |
| Einstellungsumfang | 618 sichtbare FDM-Optionen, viele Untergruppen | 795 Optionen | 251 gesamt, 109 in fünf Tabs | **Lücke**: Breite und Tiefe, nicht nur Anzahl |
| Einstellungsebenen | Global/Objekt/Teil, Vererbung und Overrides | Global/Objekt/Teil, AMS- und Prozesswerte | Plattenwerte, Objekt-Overrides, Werte je Volumen und Bereich; der Kern sagt mit `setting_entries` für jede Einstellung, wo sie gesetzt werden darf und welche Grenzen gelten | **nah** bei Objekt/Teil, **Lücke** beim Umschalter Global/Objekt/Teil; die Listen der Oberfläche sind noch fest im Code (U10) |
| Objektbaum | Objekte, Teile, Volumen, Bereiche, Malerei, Sichtbarkeit, Sperren | ähnlich | Objekte, Teile, vier Volumenarten, Höhenbereiche | **nah**: Sichtbarkeit, Sperren, Reihenfolge fehlen |
| Platten | Vorschaubilder, Namen, Sperren, Reihenfolge, Hinzufügen/Entfernen, Druckfolge | ähnlich, AMS je Platte | Mehrere Platten, Leiste, Wechsel, gemeinsame Historie | **Lücke**: Vorschaubilder, Umbenennen, Sperren, Reihenfolge, Druckfolge |
| Vorschau | Schichten, Linientypen, Geschwindigkeit, Fluss, Temperatur, Naht, Rückzug, Bereichsauswahl, Schätzungen | ähnlich, plus Bambu-spezifische Anzeigen | Schichtregler, Linientypen, G-code, Farbe nach Typ/Geschwindigkeit/Schichthöhe/Linienbreite, Bewegungsregler; die markierte G-code-Zeile ist noch geschätzt | **nah**: Fluss-, Temperatur-, Naht- und Rückzugsansicht, Bereichsauswahl und Kennzahlen fehlen. Der Kern liefert die genauen Zeilen und je Pfad Geschwindigkeit, Fluss, Temperatur, Lüfter und Beschleunigung, dazu Zeit und Filament je Schicht und Objekt (U1–U3, U9) |
| Profile | System-/Benutzerprofile, Vererbung, Import/Export, Umbenennen, Löschen, Duplizieren | plus Cloud und AMS-Profile | Setup-Assistent, Prozessprofile, Orca-Import, Speichern | **nah**: Umbenennen/Löschen/Duplizieren und Profilbaum fehlen |
| Mehrmaterial | Werkzeugwechsel, Spülturm, Spülmengen, AMS-Mapping | AMS/AMS Lite, Spülen, Turm, dynamische Zuordnung | Filamentplätze, Spülmengen, Werkzeugwechsel, extruderbezogene Werte | **nah** beim Slicen, **Lücke** bei AMS-Bedienung und Profilen je Platz |
| Kalibrierung | Fluss, Temperatur, Retraktion, Maximalfluss, Pressure Advance, Input Shaping, mehrere Modelle | ähnlich, Bambu-Drucke | Kalibrierfenster und G-code-Erzeugung | **teilweise**: weniger Verfahren und keine geführte Auswertung |
| Gerät/Drucken | Orca-Netzwerk, PrusaLink, Klipper, OctoPrint, Kamera, Firmware | Bambu-Netzwerk, Cloud, Kamera, AMS, Firmware | Moonraker/OctoPrint, Status und Upload | **Lücke**: kein Bambu-Netzwerk (proprietäres Plugin), keine Kamera/Firmware |
| Dateiformate | STL, 3MF, STEP, OBJ, AMF, SVG, G-code, Projekt | STL, 3MF, STEP, OBJ, AMF, SVG, G-code, Projekt | STL, 3MF, Orca-/Bambu-Projekt, G-code, `.gcode.3mf`; der Kern liest zusätzlich OBJ, AMF und SVG (extrudiert), STEP lehnt er mit `model.unsupported_format` ab | **nah** im Kern, **Lücke** in der Oberfläche: der Dateidialog bietet nur STL/3MF (U11); STEP bewusst offen |
| Ansicht und Tastatur | Orbit/Pan/Zoom, orthografisch, viele Ansichten, Kamera-Menü, Shortcut-Übersicht, Mausbelegung | ähnlich | Orbit/Pan/Zoom, Fit, sechs Ansichten (1–6, noch nicht committet), Ctrl+A (noch nicht committet), Undo/Redo, Duplizieren, Löschen, Pfeiltasten | **nah**: Orthografie, Shortcut-Übersicht und Mausbelegung fehlen |
| Erscheinungsbild/Sprache | Mehrere Themes, viele Sprachen, Skalierung | mehrere Themes und Sprachen | dunkles Theme, Deutsch/Englisch, Systemsprache beim Start | **Lücke**: helles Theme, weitere Sprachen, UI-Skalierung |
| Projektmetadaten | Titel, Designer, Beschreibung, Lizenz, Notizen | ähnlich | Titel, Designer, Lizenz, Notizen, Modellliste | **gleich** für den vorgesehenen Umfang |
| Undo/Redo | Für die meisten Bearbeitungen | für die meisten Bearbeitungen | Plattenzustand inklusive Objekte, Volumen, Bereiche | **nah**: Malerei und Einstellungsdialoge sind nicht vollständig abgedeckt |
| Suche | Einstellungen und Profile | Einstellungen und Profile | Einstellungen nach Name und Beschreibung | **nah**: Profilsuche fehlt |
| Menüs und Preferences | Datei, Bearbeiten, Ansicht, Hilfe, Preferences, Recent | ähnlich | Datei und Ansicht; Einstellungen in der Seitenleiste | **Lücke**: Bearbeiten/Hilfe/Preferences/Recent |
| Web | kein Web-Slicer | kein Web-Slicer | WASM, Worker, lokale Profile | **Vorsprung** gegenüber beiden |


## Parität und bewusste Nicht-Ziele

**Heute auf Augenhöhe oder besser:**

- Fensterhülle mit Prepare/Preview/Device/Project und durchgehendem Slicen.
- Objektbaum mit Teilen, vier Volumenarten und Höhenbereichen.
- Schneiden mit Neigung und Dübelbohrungen; Auf-Fläche-Legen, Auto-Ausrichten,
  Spiegeln, Anordnen und Rückgängig.
- Eigenes 3MF-Projektformat mit Objektwerten, Volumen und Bereichen.
- Import von Orca-/Bambu-Projekten für Einstellungen, Objekte, Bereiche und
  Volumen; die Malerei liest der Kern mit, die Oberfläche zeigt sie noch nicht.
- Suchbare, geprüfte Einstellungen und Objekt-Overrides.
- Web-Build mit Slicen im Worker; das haben Orca und Bambu nicht.

**Bewusst außerhalb der ersten Stufen:**

- Bambu-Cloud, Bambu-Netzwerkplugin, Firmware und Kamera. Das Plugin ist
  proprietär und nach [Entscheidung 0003](decisions/0003-license-agpl.md) nicht
  portierbar; ein eigener Client wäre ein separates Projekt.
- Orcas Design-/SLA-Teil und dessen Modellierwerkzeuge.
- Vollständige Portierung aller 618/795 Optionen. Ziel ist ein dokumentierter
  FDM-Kern mit klarer Liste der fehlenden Schlüssel, nicht Zahlengleichheit.

## Abnahmekriterien

Ein Kriterium gilt als erfüllt, wenn der genannte Ablauf im Desktop- und im
Web-Build funktioniert, die Daten das Speichern und Laden überstehen und ein
automatisierter Test den Kern abdeckt. „Test“ heißt hier ein Rust-Test; für
Bedienabläufe kommt ein UI-Test hinzu, sobald ein Framework dafür im Projekt
vorhanden ist (heute gibt es keinen `egui_kittest`- oder Browser-UI-Test).

### Phase 0: Entscheidung und Dokument

- [x] **P0-1** Diese Datei beschreibt den UI-Unterschied und verweist auf die
  Verhaltensvergleichsdatei; die alte Datei verweist zurück.
- [x] **P0-2** Die Lizenzfrage ist mit AGPL-3.0-or-later entschieden; Herkunft
  und Urheberrecht werden in `CONTRIBUTING.md` geführt.
- [ ] **P0-3** Das Ziel ist festgelegt: FDM-Kernparität mit dokumentiertem
  Funktionsumfang, nicht vollständige Orca- oder Bambu-Parität. Der Beschluss
  gehört in eine Entscheidungsdatei.

### Phase 1: Fensterhülle und schnelle Bediengewinne

- [ ] **P1-1** Ctrl+A wählt auf Prepare alle Modelle aus; in Textfeldern hat es
  keine Wirkung. `Plate::select_all` hat einen Test. *Umgesetzt im
  Arbeitsverzeichnis, noch nicht committet; der Test
  `select_all_takes_every_model` lief am 13.12. grün. Offen: Commit und ein
  Blick ins Fenster und in den Web-Build.*
- [ ] **P1-2** Sechs Kameraansichten (oben, unten, vorne, hinten, links, rechts)
  sind über das Ansicht-Menü, die 3D-Schaltflächen und die Tasten 1–6 erreichbar;
  `CameraView` hat einen Test für alle Richtungen. *Umgesetzt im
  Arbeitsverzeichnis, noch nicht committet; der Test
  `every_view_looks_from_its_side` lief am 13.12. grün. Offen wie bei P1-1.*
- [ ] **P1-3** Datei-Menü enthält Neu, Öffnen, Zuletzt geöffnet, Speichern,
  Speichern unter und Beenden. „Neu“ fragt bei ungespeicherten Änderungen nach
  und setzt Platte, Auswahl, Historie und Vorschau zurück; die letzten zehn
  Projekte werden gespeichert und fehlende Pfade still entfernt.
- [ ] **P1-4** Bearbeiten-Menü enthält Rückgängig, Wiederholen, Ausschneiden,
  Kopieren, Einfügen, Löschen und Alles auswählen mit denselben Tastenkürzeln
  wie die 3D-Ansicht.
- [ ] **P1-5** Ansicht-Menü enthält Fit, die sechs Ansichten, Orthografie/
  Perspektive, Seitenleisten ein-/ausblenden und ein helles Theme. Die Wahl
  überlebt einen Neustart.
- [ ] **P1-6** Hilfe-Menü enthält Über, Lizenz, Dokumentation und eine
  Tastenkürzel-Übersicht; `?` öffnet sie, Escape schließt sie.
- [ ] **P1-7** Preferences bündelt Sprache, Theme, Einheiten, Kamera und
  Standardordner; die Werte werden gespeichert und sofort angewandt.
- [ ] **P1-8** Plattenleiste zeigt Name, Vorschaubild, Modellzahl und eine
  Sperre; Umbenennen, Sperren und Löschen fragen bei Bedarf nach.

### Phase 2: Prepare-Werkbank

- [ ] **P2-1** Malwerkzeuge für Naht, Farbe, Stützblocker/-verstärker und
  Höhenbereiche: Pinselgröße, Undo, Sichtbarkeit der Malerei, Speichern im
  eigenen 3MF und Übernahme aus Orca-/Bambu-Projekten. Abnahmetest: ein
  zweifarbiges Objekt behält nach Speichern/Laden und nach erneutem Slicen
  dieselben Farbgrenzen. *Kern bereit (UI-G04): Malerei je Dreieck, Import
  und Speichern; offen sind die Werkzeuge (U5). Höhenbereich-Malerei gehört
  nicht zum Kernumfang.*
- [ ] **P2-2** Visueller Editor für variable Schichthöhen: Höhenprofil,
  Ziehen mit der Maus, Glätten, adaptive Schichten, Mindest-/Maximalhöhe und
  Rückgabe an den Slicer. Abnahmetest: die erzeugten Schichthöhen entsprechen
  dem Profil auf 0,001 mm; ein Projekt mit Profil lädt und slict identisch.
  *Kern teilweise bereit (UI-G05): `plan_layers` liefert die gedruckten
  Schichten; ein Profil je Objekt fehlt noch (F5), beim Raft weicht der Plan
  in einem Randfall ab (F4).*
- [ ] **P2-3** Umschalter Global/Objekt/Teil mit Vererbungsanzeige, Suche und
  „auf geerbten Wert zurücksetzen“. Abnahmetest: ein Teilwert überschreibt den
  Objektwert, der Objektwert den Plattenwert; Zurücksetzen stellt jede Stufe
  wieder her und wird gespeichert. *Kern bereit (UI-G10): `setting_entries`
  nennt Geltungsbereich und Grenzen jeder Einstellung (U10).*
- [ ] **P2-4** Teilen in mehrere Objekte, Messen (Abstand, Winkel, Wanddicke),
  Text als Volumen und boolesche Vereinigung/Differenz/Schnitt. Jede Aktion ist
  rückgängig zu machen, erzeugt gültige geschlossene Netze und überlebt das
  eigene 3MF. Abnahmetest: Volumen und Wasserundurchlässigkeit bleiben erhalten.
  *Kern bereit für Teilen, Messen und Boolesch (UI-G06), mit Tests auf
  geschlossene Ergebnisse; Text als Volumen fehlt auch im Kern.*

### Phase 3: Platten, Vorschau und Formate

- [ ] **P3-1** Plattenverwaltung: hinzufügen, entfernen, umbenennen, sperren,
  duplizieren, Reihenfolge ändern, Vorschaubild und Druckfolge. Abnahmetest:
  „Alle Platten slicen“ erzeugt für jede Platte die richtige Datei und
  überspringt gesperrte Platten.
- [ ] **P3-2** Vorschau-Farben nach Geschwindigkeit, Fluss, Temperatur, Naht und
  Rückzug; Bereichsauswahl für Schichten; Kennzahlen für Zeit, Material und
  Kosten je Platte und gesamt. Abnahmetest: die Summen stimmen mit der
  G-code-Ausgabe überein. *Kern bereit (UI-G02, G03, G09): genaue Zeilen,
  Werte je Pfad, Zeit und Filament je Schicht und Objekt (U1–U3, U9).*
- [ ] **P3-3** Import von STEP, OBJ, AMF und SVG; Export mindestens als STL, 3MF
  und G-code. Abnahmetest: jedes Format öffnet ein Modell mit erwarteter
  Größe, Ausrichtung und geschlossener Oberfläche; Fehler werden gemeldet, nicht
  still ignoriert. *Kern bereit für OBJ, AMF und SVG (UI-G11), mit
  `model.*`-Codes bei kaputten Dateien; STEP wird abgelehnt. Offen: Dateidialog
  (U11).*

### Phase 4: Geräte, Mehrmaterial und Kalibrierung

- [ ] **P4-1** Geräteverwaltung mit mehreren gespeicherten Druckern, Testverbindung,
  Upload, Status, Kamera (soweit der Host sie anbietet) und einer klaren Meldung,
  wenn ein Protokoll nicht unterstützt wird. Bambu-Netzwerk bleibt ausgenommen,
  bis eine Lizenz- und Protokollentscheidung vorliegt.
- [ ] **P4-2** AMS-/Mehrmaterial-Bedienung: Slot-Zuordnung je Objekt und Teil,
  Profile je Slot, Spülmengen, Spülturm und dynamische Zuordnung. Abnahmetest:
  ein Projekt mit vier Farben erzeugt die erwarteten Werkzeugwechsel und
  Spülmengen, auch nach einem Neustart.
- [ ] **P4-3** Kalibrierung für Fluss, Temperatur, Retraktion, Maximalfluss und
  Pressure Advance mit geführter Auswertung und Übernahme ins Profil.
  Abnahmetest: jeder Kalibrierdruck hat einen dokumentierten Messpunkt und
  schreibt den Wert nur nach Bestätigung.

### Phase 5: Orca-Erweiterungen

- [ ] **P5-1** Optionale Orca-Extras, die nicht zum FDM-Kern gehören:
  Design-/Modellierwerkzeuge, SLA-Oberfläche und weitere Assistenten. Sie
  werden nur aufgenommen, wenn sie den Kern nicht verlangsamen und klar
  abgegrenzt bleiben.

## Empfohlene Reihenfolge

1. **Shell zuerst** (Phase 1): Neu, Recent, Bearbeiten-/Hilfe-Menü, Preferences,
   helles Theme. Das ist wenig Risiko, macht die vorhandenen Funktionen aber
   erst auffindbar.
2. **Kernfunktionen anbinden** (neu): Abbrechen beim G-code-Schreiben, genaue
   G-code-Zeilen, Vorschauwerte und Vorabprüfung (U1–U4 der
   [Schnittstelle](ui-engine-interface.md)). Der Kern ist fertig; das sind
   kleine, gut testbare Schritte mit sofortigem Nutzen.
3. **Malen und Schichthöhe** (Phase 2): Das sind die Funktionen, wegen denen
   Nutzer heute zu Orca greifen. Datenmodell und Import der Malerei sind im Kern
   fertig; es fehlen die Werkzeuge. Für den Schichthöhen-Editor fehlt im Kern
   noch das Profil je Objekt (F5).
4. **Einstellungsebenen** (Phase 2): Global/Objekt/Teil ist die Voraussetzung
   dafür, dass Malerei und Variable Schichthöhe verständlich bleiben.
5. **Platten und Vorschau** (Phase 3): sichtbarer Nutzen für Mehrplattenprojekte
   und die tägliche Kontrolle vor dem Druck.
6. **Formate** (Phase 3): OBJ/AMF/SVG liest der Kern schon; es fehlt nur der
   Dateidialog. STEP bleibt außen vor, bis über einen CAD-Kern entschieden ist.
7. **Geräte, Mehrmaterial, Kalibrierung** (Phase 4): größter Aufwand und stärkste
   Abhängigkeit von Protokollen und Profilen.
8. **Orca-Extras** (Phase 5): nur nach Entscheidung und nur, wenn der FDM-Kern
   stabil bleibt.

## Risiken und offene Annahmen

- **UI-Änderungen noch nicht committet.** Die Änderungen an `camera.rs`,
  `view3d.rs`, `plate.rs`, `app.rs` und `i18n.rs` (P1-1, P1-2) liegen nur im
  Arbeitsverzeichnis. Am 13.12. liefen mit ihnen `cargo fmt --check`, Clippy
  mit `-D warnings` und die Workspace-Tests grün (724 bestanden, 6
  Korpus-Tests übersprungen). Das Fenster und der Web-Build wurden nicht
  gestartet.
- **Kern weiter als Oberfläche.** Die neuen Kernfunktionen sind getestet, aber
  noch an keiner Stelle der Oberfläche angebunden. Bis dahin sieht der
  Nutzer davon nichts. Eine Ausnahme dürfte importierte Malerei sein: Sie
  kommt über den gemeinsamen 3MF-Leser mit dem Netz in die Platte und kann
  damit beim Slicen wirken, ohne im Fenster sichtbar zu sein. Ein Test über
  die Oberfläche hinweg fehlt dafür.
- **Keine UI-Snapshot-Tests.** Für neue Bedienabläufe fehlt eine automatische
  Prüfung der Oberfläche. Ein kleiner `egui_kittest`- oder Browser-Test für
  Auswahl, Kamera und Menüs sollte mit Phase 1 entstehen.
- **Zahlen sind Momentaufnahmen.** 251 Einstellungen in `docs/settings.md` und
  109 in der Seitenleiste wurden am aktuellen Stand gezählt; Orcas 618 und
  Bambus 795 sind gerundete Vergleichszahlen aus den öffentlichen Oberflächen.
- **Bambu-Parität ist keine reine UI-Frage.** Cloud, AMS und Kamera hängen am
  proprietären Plugin. Wenn Bambu-Parität gewünscht ist, braucht es zuerst eine
  Entscheidung zu Protokoll, Lizenz und eigenem Client.
- **AGPL hilft, ersetzt aber keine Prüfung.** Portierter Code braucht
  Urheberrechtshinweis, Datei- und Lizenzangabe sowie einen Eintrag in der
  Herkunftstabelle; reine Ideen und Bedienabläufe bleiben davon unberührt.
