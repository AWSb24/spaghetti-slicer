# PRD: Spaghetti Slicer

**Ein 3D-Druck-Slicer nach dem Vorbild von Orca Slicer, vollständig in Rust, für Desktop und Server.**

| | |
|---|---|
| Status | Entwurf v0.2 |
| Stand | 2027-01-01 (erste Fassung 2026-11-11) |
| Rahmen | Solo-Projekt, Open Source |
| Detailtiefe | Phase 0–1 ausspezifiziert, Phase 2–5 als Fahrplan; was davon gebaut ist, steht in [TICKETS.md](TICKETS.md) |
| Referenzhardware | Bambu Lab X1C (FDM) und Anycubic Photon Mono X (Resin); kein Marlin-/Klipper-Gerät |

---

## 1. Problem Statement

Die verbreiteten Open-Source-Slicer (Orca Slicer, Bambu Studio, PrusaSlicer) sind gewachsene C++-Desktop-Anwendungen, in denen Slicing-Kern und GUI eng verwoben sind. Wer Slicing automatisieren will (Druckfarm, Web-Dienst, CI für Druckteile, Homelab), muss eine GUI-Anwendung mit ihren Abhängigkeiten in einen Container zwängen und über eine nachträglich angebaute Kommandozeile steuern. Wer beitragen will, steht vor einer großen C++-Codebasis mit langer Build-Kette.

**Betroffen sind** Betreiber mehrerer Drucker und Automatisierer (bei jedem Druckauftrag), Homelab-Nutzer, die von jedem Gerät im Browser slicen wollen, sowie Entwickler, die Slicing als Bibliothek einbetten möchten.

**Kosten des Nichtlösens:** Automatisierung bleibt fragil, Server-Betrieb schwergewichtig, und es gibt keinen Slicer-Kern, der sich als Bibliothek, CLI, Dienst und App gleichermaßen nutzen lässt.

> **Evidenz-Hinweis:** Diese Problembeschreibung beruht auf der Projektidee und allgemeiner Kenntnis des Ökosystems, nicht auf eigener Nutzerforschung. Siehe offene Frage Q8.

## 2. Goals

| # | Ziel | Woran wir es erkennen |
|---|---|---|
| G1 | **Ein Kern, vier Auslieferungen.** Derselbe Slicing-Kern läuft als Bibliothek, CLI, Server-Dienst und UI (Desktop + Browser). | Kein Slicing-Code außerhalb der Kern-Crates; UI und Server rufen dieselbe öffentliche API auf. |
| G2 | **Druckbare Ergebnisse.** G-Code aus dem MVP druckt Referenzmodelle erfolgreich. | ≥ 9 von 10 Referenzdrucken ohne Abbruch und ohne sichtbare Fehlstellen (Definition in Abschnitt 6). |
| G3 | **Reproduzierbarkeit.** Gleiche Eingabe, gleiches Profil, gleiche Version ergeben auf Windows, Linux und macOS byte-identischen G-Code. | CI-Vergleich der Ausgabe über alle drei Plattformen. |
| G4 | **Leichter Server-Betrieb.** Der Container braucht keine GUI-Bibliotheken, keinen X-Server, keine GPU. | Image ≤ 50 MB (Ziel), startet in < 1 s, läuft als Nicht-Root. |
| G5 | **Konkurrenzfähige Geschwindigkeit.** Slicing der Referenzmodelle dauert nicht länger als in Orca bei vergleichbaren Einstellungen. | Benchmark-Suite in CI, Vergleichswerte dokumentiert. |
| G6 | **Alle Drucker von Orca Slicer und Bambu Studio.** Deren Druckervorlagen (Maße, Start-, Wechsel- und End-G-Code, Dateiformat) lassen sich wählen und erzeugen den G-Code, den der Drucker erwartet. | `slicer-printers` führt die Vorlagen beider Programme (Auswahl „Alle Drucker…“ in der Oberfläche); je Drucker eine Abnahme am Gerät, bisher nur am X1C. |
| G7 | **Mehrfarb- und Mehrmaterialdruck wie in Orca.** Werkzeugwechsel, Wischturm (Rechteck, Rippen, Kegel, Drehung), Spülen in Füllung, Objekte und Stützen, Reihenfolge der Wechsel, Filamentprofile je Platz, Bemalen feiner als ganze Dreiecke, Bambu-Projekte mit mehreren Platten. | Abnahme je Paket im [Auftrag](docs/auftrag-deepseek-mehrfarbe.md); Turm- und Wechsel-G-Code gilt bis zu einem Druck am Drucker als ungeprüft. |
| G8 | **Herkunft nachweisen.** Aus Orca, Bambu Studio und anderen verträglich lizenzierten Slicern darf Code und Daten übernommen werden (AGPL-3.0-or-later, [Entscheidung 0003](docs/decisions/0003-license-agpl.md)). | Übernommenes nennt Quelle und Commit im Dateikopf oder über der Stelle und steht in der Herkunftstabelle von `CONTRIBUTING.md`. |

G1–G4 sind Nutzerziele, G6 und G7 Ziele für Nutzer von Bambu- und Orca-Druckern. Projektziel (statt Geschäftsziel): eine Codebasis, die eine Einzelperson warten kann und in die Außenstehende einsteigen können.

*Ziele zuletzt angepasst am 2026-12-17. Am 2027-01-01 wurden Nicht-Ziele, Architektur, offene Fragen, Risiken und Parkplatz an den gebauten Stand angeglichen; die Anforderungen R1–R28 sind inhaltlich unverändert.*

## 3. Non-Goals

| Nicht-Ziel | Begründung |
|---|---|
| **Vollständige Feature-Parität mit Orca** | Orca enthält viele Personenjahre Arbeit. Gebaut werden die Bereiche der Ziele G6 und G7; alles andere nur bei Bedarf. |
| **Übernommener Code ohne Herkunftsangabe** | Übernehmen ist erlaubt (G8), aber nur mit Quelle, Commit und Eintrag in `CONTRIBUTING.md`. Code aus GPL-2.0-only, ohne Lizenz oder proprietär (etwa Bambus Netzwerk-Plugin) bleibt ausgeschlossen. |
| **Hersteller-Cloud-Anbindung** (Bambu Cloud, MakerWorld, Prusa Connect) | Proprietäre, instabile Schnittstellen; kein Beitrag zum Kernproblem. |
| **Drucker-Fernsteuerung und Farm-Management** (Warteschlangen über Drucker, Kamera, Steuern laufender Drucke) | Eigene Produktkategorie; dafür existieren Werkzeuge, die den Slicer per API ansprechen können. Kein Teil davon und gebaut: eine fertige Datei an Moonraker oder OctoPrint senden (`slicer-send`), auf Wunsch den Druck starten und den Zustand dieses einen Druckers anzeigen (Gerät-Tab). |
| **Benutzerverwaltung und Mandantenfähigkeit im Server** | Der Server ist ein Dienst hinter einem Reverse-Proxy bzw. im vertrauenswürdigen Netz. Nur einfache Token-Authentifizierung. |
| **Modellieren** (Formen entwerfen, Netze frei bearbeiten) | Großer Aufwand, für den Kernnutzen nicht nötig; dafür gibt es CAD-Programme. Kein Teil davon und gebaut: was die Druckvorbereitung braucht, also Platzieren, Skalieren, Drehen, Schneiden (auch mit Passstiften), Modelle vereinigen oder voneinander abziehen sowie das Bemalen von Farbe, Naht und Stützen. |

## 4. Personas und User Stories

### Automatisierer / Druckfarm-Betreiber (primär für Phase 1)

- Als Betreiber mehrerer Drucker möchte ich ein Modell und ein Profil an eine HTTP-API schicken und G-Code zurückbekommen, damit ich Aufträge ohne manuelles Slicen einplanen kann.
- Als Automatisierer möchte ich denselben Slicer als einzelnes CLI-Programm in Skripten nutzen, damit ich keinen Dienst betreiben muss.
- Als Betreiber möchte ich bei gleicher Eingabe immer gleichen G-Code erhalten, damit ich Ergebnisse cachen und Abweichungen nachvollziehen kann.
- Als Automatisierer möchte ich bei ungültigem Modell oder Profil eine maschinenlesbare Fehlermeldung mit Ursache erhalten, damit mein Ablauf sinnvoll reagieren kann.
- Als Betreiber möchte ich Druckzeit und Materialverbrauch als strukturierte Daten erhalten, damit ich kalkulieren kann.

### Hobby-Drucker am Desktop (Phase 2)

- Als Hobby-Drucker möchte ich ein Modell auf die Druckplatte ziehen, einen Drucker und ein Material wählen und slicen, damit ich ohne Vorwissen zu druckbarem G-Code komme.
- Als Hobby-Drucker möchte ich das Ergebnis Schicht für Schicht ansehen, damit ich Probleme vor dem Druck erkenne.
- Als Hobby-Drucker möchte ich gewarnt werden, wenn ein Modell nicht auf die Platte passt oder Mesh-Fehler hat, damit ich keinen Fehldruck starte.
- Als Umsteiger möchte ich meine Orca-Profile importieren, damit ich nicht bei null anfange. *(Phase 3)*

### Homelab-Nutzer im Browser (Phase 2)

- Als Homelab-Nutzer möchte ich die Slicer-Oberfläche im Browser öffnen, damit ich von jedem Gerät slicen kann, ohne etwas zu installieren.
- Als Homelab-Nutzer möchte ich den Dienst mit einem einzigen `docker run` starten, damit die Einrichtung in Minuten erledigt ist.

### Entwickler / Beitragende

- Als Rust-Entwickler möchte ich den Kern als Crate einbinden, damit ich Slicing in eigene Werkzeuge integrieren kann.
- Als Beitragender möchte ich das Projekt mit `cargo build` ohne weitere Systemabhängigkeiten bauen, damit der Einstieg unter zehn Minuten dauert.

### Bambu-Lab-Nutzer (Phase 4) und Resin-Nutzer (Phase 5)

- Als Bambu-Nutzer möchte ich mehrfarbige Drucke mit AMS slicen und im LAN an den Drucker senden, damit ich nicht auf Bambu Studio angewiesen bin.
- Als Resin-Nutzer möchte ich Modelle aushöhlen, stützen und in einem von meinem Drucker gelesenen Format ausgeben, damit ich ein Werkzeug für beide Technologien habe.

## 5. Requirements

### Architektur-Leitplanken

Ein Cargo-Workspace; der Kern kennt weder UI noch Netzwerk noch Dateisystem.

| Crate | Aufgabe |
|---|---|
| `slicer-core` | Geometrie, Mesh, Schichtung, Polygon-Operationen |
| `slicer-fdm` | Perimeter, Infill, Stützen, Pfadplanung |
| `slicer-gcode` | G-Code-Erzeugung mit austauschbaren Flavors |
| `slicer-sla` | Resin-Pipeline (Phase 5) |
| `slicer-printers` | Druckervorlagen von Orca Slicer und Bambu Studio samt Vorlagensprache ihres G-Codes (G6) |
| `slicer-send` | Dateien an Moonraker und OctoPrint senden, Druckerzustand abfragen |
| `slicer-formats` | Modell- und Projektformate lesen/schreiben |
| `slicer-profiles` | Drucker-, Material- und Prozessprofile |
| `slicer-cli` | Kommandozeile |
| `slicer-server` | HTTP-API, liefert die Web-UI aus |
| `slicer-ui` | Eine UI-Codebasis für Desktop (nativ) und Browser (WASM) |

- **UI-Technik (entschieden):** egui mit OpenGL über `glow` (im Browser WebGL) statt des zuerst empfohlenen wgpu: viel weniger zu kompilieren und für die 3D-Ansicht genug. Baut nativ für alle drei Betriebssysteme und nach WebAssembly, sodass Desktop-App und Web-UI derselbe Code sind und alles Rust bleibt (Q5).
- **Lizenz (entschieden):** AGPL-3.0-or-later seit Dezember 2026 (siehe `docs/decisions/0003-license-agpl.md`). Bis dahin MIT/Apache-2.0 dual unter einer Clean-Room-Regel ohne Code aus AGPL-Slicern.

### P0 – Must-Have (Phase 0 und 1: Headless-FDM-MVP)

**R1 Modellimport.** STL (binär und ASCII) und 3MF (Geometrie) werden gelesen.
- Given eine gültige STL- oder 3MF-Datei, when sie geladen wird, then stehen Dreiecksnetz und Abmessungen zur Verfügung.
- Given eine beschädigte oder leere Datei, when sie geladen wird, then gibt es einen Fehler mit Ursache und keinen Absturz.
- Given ein Modell mit Löchern oder umgedrehten Flächen, when es geladen wird, then wird eine Warnung mit Art und Anzahl der Fehler ausgegeben; einfache Fälle werden repariert.

**R2 Schichtung.** Das Netz wird in Schichten konstanter Höhe mit geschlossenen Konturen zerlegt; erste Schicht separat einstellbar.
- Given ein wasserdichtes Modell, when es geschichtet wird, then ist jede Kontur geschlossen und frei von Selbstüberschneidungen.
- Given ein Modell höher als der Bauraum, when gesliced wird, then bricht der Vorgang mit klarer Fehlermeldung ab.

**R3 Perimeter.** Einstellbare Anzahl Wandlinien mit fester Linienbreite, Reihenfolge innen/außen wählbar.
- [ ] Wandstärke am Kalibrierwürfel weicht höchstens ±0,05 mm vom Sollwert ab.
- [ ] Bereiche schmaler als eine Linienbreite führen nicht zu Absturz oder Überextrusion (dürfen in v1 ausgelassen werden, mit Warnung).

**R4 Infill.** Mindestens geradlinig (rectilinear) und Gitter (grid), Dichte 0–100 %.
- [ ] Extrudiertes Volumen entspricht bei 100 % dem Modellvolumen auf ±3 %.
- [ ] Infill überlappt Perimeter um einen einstellbaren Betrag.

**R5 Deck- und Bodenschichten.** Massive Schichten oben und unten, Anzahl einstellbar; nach oben oder unten freiliegende Flächen werden automatisch erkannt.
- [ ] Kein sichtbares Infill an Außenflächen der Referenzmodelle.

**R6 Haftungshilfen.** Skirt und Brim, Abstand und Linienzahl einstellbar.

**R7 Bewegungen.** Retraction (Länge, Geschwindigkeit), optionaler Z-Hop, Geschwindigkeiten je Linientyp, Lüftersteuerung, Temperaturen für Düse und Bett inklusive abweichender erster Schicht.
- [ ] Kein Leerweg über Außenflächen ohne Retraction.

**R8 G-Code-Ausgabe.** Flavors Bambu (X1C, ein Material, ohne AMS), Marlin und Klipper; benutzerdefinierter Start- und End-G-Code mit Platzhaltern, relative oder absolute Extrusion. Der Bambu-Flavor ist der an Hardware abgenommene; Marlin und Klipper werden in Phase 1 nur über Regressionstests und G-Code-Prüfung abgesichert und im Release als „nicht an Hardware verifiziert" gekennzeichnet.
- Given ein für den X1C geslictes Referenzmodell, when die Ausgabe per SD-Karte auf den Drucker gebracht und gestartet wird, then druckt der X1C es ohne Bambu Studio vollständig durch. *(Dateiform `.gcode.3mf`, siehe Q13.)*
- Given gleiche Eingabe, gleiches Profil, gleiche Version, when auf Windows, Linux und macOS gesliced wird, then ist der G-Code byte-identisch.
- [ ] Die Ausgabe enthält Kommentare zum Linientyp und einen Kopf mit Druckzeit-Schätzung und Materialverbrauch.
- [ ] Die Flavor-Schnittstelle ist so geschnitten, dass ein weiterer Flavor ohne Änderung an `slicer-fdm` ergänzt werden kann.

**R9 Profile.** Drei Ebenen (Drucker, Material, Prozess) in einem dokumentierten Textformat, mit Vererbung und Validierung.
- Given ein Profil mit unbekanntem Schlüssel oder Wert außerhalb des gültigen Bereichs, when es geladen wird, then nennt der Fehler Schlüssel, Wert und erlaubten Bereich.
- [ ] Mindestens ein mitgeliefertes, getestetes Profil pro Referenzdrucker.

**R10 CLI.** Ein einzelnes Programm ohne Laufzeitabhängigkeiten.
- Given Modell und Profile als Argumente, when `slice` ausgeführt wird, then entsteht eine G-Code-Datei und der Exit-Code ist 0.
- Given ein Fehler, when `slice` ausgeführt wird, then ist der Exit-Code ungleich 0 und die Ursache steht auf stderr; mit `--json` maschinenlesbar.
- [ ] Statistik (Zeit, Material, Schichtzahl) ist als JSON abrufbar.

**R11 HTTP-API.** Asynchrone Aufträge: anlegen (Modell + Profile), Status abfragen, Ergebnis und Statistik abholen, Auftrag abbrechen.
- Given ein gültiger Auftrag, when er angelegt wird, then antwortet der Server sofort mit einer Auftrags-ID und sliced im Hintergrund.
- Given ein Upload über dem konfigurierten Größenlimit, when er eintrifft, then wird er mit passendem HTTP-Status abgelehnt.
- Given ein konfiguriertes API-Token, when eine Anfrage ohne Token eintrifft, then wird sie abgelehnt.
- [ ] Gleichzeitige Aufträge sind auf eine konfigurierbare Zahl begrenzt, weitere warten.
- [ ] Die API ist als OpenAPI-Dokument beschrieben und versioniert (`/v1/...`).
- [ ] Health-Endpunkt für Container-Orchestrierung.

**R12 Docker-Image.** Mehrstufiger Build, minimales Laufzeit-Image, Nicht-Root, für amd64 und arm64.
- Given `docker run` mit Port-Freigabe und `SPAGHETTI_TOKEN`, when der Container startet, then ist die API erreichbar. Ohne Token startet der Server nur auf `127.0.0.1`/`::1` oder mit `SPAGHETTI_ALLOW_NO_TOKEN=1`, sonst bricht er mit einer Meldung ab (geändert am 20.12.2026 auf Wunsch des Nutzers: Startschutz ohne Token).
- [ ] Konfiguration ausschließlich über Umgebungsvariablen.

**R13 Plattformen und CI.** Build und Tests laufen bei jeder Änderung auf Windows, Linux und macOS; Release-Binaries für alle drei.
- [ ] Regressionstests vergleichen G-Code der Referenzmodelle gegen gespeicherte Sollausgaben.

### P1 – Nice-to-Have (Phase 2 und 3)

**Phase 2: Oberfläche**
- **R14** Druckplatte mit 3D-Ansicht: Modelle laden (Dialog und Drag-and-drop), verschieben, drehen, skalieren, duplizieren, löschen, automatisch anordnen.
- **R15** Profilauswahl und Bearbeitung der Einstellungen mit Suche; geänderte Werte sind erkennbar.
- **R16** Slicen mit Fortschritt und Abbruch; die Oberfläche bleibt bedienbar.
- **R17** Schichtvorschau mit Schieberegler, Einfärbung nach Linientyp/Geschwindigkeit, Anzeige von Zeit und Material.
- **R18** Web-UI aus derselben Codebasis, vom Server ausgeliefert. *Abnahme: Der Ablauf Laden → Einstellen → Slicen → Vorschau → Export funktioniert ohne CLI auf allen drei Betriebssystemen und in aktuellen Versionen von Firefox und Chromium.*
- **R19** Projekt speichern und laden (3MF mit Platzierung und Einstellungen).
- **R20** Installierbare Pakete je Betriebssystem. macOS-Signierung und Notarisierung: siehe Q7.

**Phase 3: Druckqualität**
- **R21** Stützstrukturen (zuerst normal, dann baumartig), automatisch und mit Überhangswinkel.
- **R22** Nahtplatzierung (ausgerichtet, hinten, nächstgelegen, zufällig).
- **R23** Brückenerkennung mit eigenen Fluss- und Lüfterwerten.
- **R24** Variable Linienbreite für dünne Wände.
- **R25** Adaptive Schichthöhe.
- **R26** Weitere Füllmuster (Gyroid, Waben), Raft, Bügeln (ironing).
- **R27** Import von Orca-Profilen (JSON) mit Bericht über nicht übernommene Einstellungen.
- **R28** Kalibrierhilfen (Fluss, Temperaturturm, Pressure Advance).

*Abnahme Phase 3: Vergleichsdrucke gegen Orca auf einem festgelegten Satz von Testmodellen, Bewertung nach dokumentierter Checkliste.*

### P2 – Future Considerations (Phase 4 und 5)

Ursprünglich nur Themen, die die Architektur zulassen muss. Inzwischen ist vieles davon vorgezogen; der genaue Stand steht in [TICKETS.md](TICKETS.md).

| Thema | Vorgabe an die Architektur | Stand 2027-01-01 |
|---|---|---|
| **Bambu Lab, erweitert** (kompatibles 3MF-Projekt, LAN-Versand; der einfarbige G-Code-Flavor ist bereits P0) | Ausgabe ist ein Container, nicht zwingend eine einzelne G-Code-Datei. | `.gcode.3mf` gebaut und auf dem X1C gedruckt; LAN-Versand offen (Q4) |
| **Mehrmaterial / AMS** (Werkzeugwechsel, Wischturm, Spülmengen) | Datenmodell führt von Anfang an eine Material-/Extruder-Zuordnung pro Objekt und Bereich, auch wenn v1 nur einen Extruder nutzt. | Gebaut (G7); am X1C bisher mit einem Farbwechsel je Druck geprüft |
| **Resin/SLA** (Schichtbilder, Resin-Stützen, Aushöhlen, Ablauflöcher) | `slicer-core` liefert technologieneutrale Schichtkonturen; alles FDM-Spezifische liegt in `slicer-fdm`. Profile haben eine Technologie-Kennung. | Gebaut, auch `.pwmx`; am Gerät ungeprüft |
| **Mesh-Bearbeitung** (Schneiden, Bemalen von Naht/Stützen) | Modifikatoren pro Bereich sind im Datenmodell vorgesehen. | Gebaut |
| **STEP-Import** | Importer sind über eine gemeinsame Schnittstelle austauschbar. | Nicht gebaut (Q11); STEP-Dateien werden mit einem Hinweis abgelehnt |

## 6. Success Metrics

Zielwerte sind **Hypothesen** und werden nach den ersten Messungen angepasst.

### Leading (pro Release messbar)

| Metrik | Erfolg | Stretch | Messung |
|---|---|---|---|
| Erfolgreiche Referenzdrucke | ≥ 9/10 | 10/10 | Benchy, 20-mm-Würfel und drei weitere Modelle, je zweimal auf dem Referenzdrucker; Erfolg = durchgedruckt, maßhaltig ±0,2 mm, keine Löcher/Fäden an Außenflächen |
| Slicing-Zeit Benchy (0,2 mm) | ≤ Orca | ≤ 50 % von Orca | Benchmark in CI, gleicher Rechner, vergleichbare Einstellungen |
| Speicherbedarf beim Slicen | ≤ Orca | ≤ 50 % von Orca | Spitzenwert im Benchmark |
| Plattformübergreifend identischer G-Code | 100 % der Referenzmodelle | – | CI-Vergleich |
| Docker-Image-Größe | ≤ 50 MB | ≤ 20 MB | Release-Pipeline |
| Robustheit | 0 Abstürze im Testkorpus | – | Korpus aus ≥ 200 frei lizenzierten Modellen plus Fuzzing der Importer |
| Build-Einstieg | `cargo build` ohne weitere Schritte | – | Frischer Checkout auf drei Betriebssystemen |

### Lagging (über Monate)

| Metrik | Ziel 6 Monate nach erstem Release | Ziel 12 Monate |
|---|---|---|
| Externe Beitragende mit gemergter Änderung | ≥ 3 | ≥ 10 |
| Getestete Druckerprofile | ≥ 5 | ≥ 20 |
| Meldungen „Fehldruck durch Slicer-Fehler" je Release | fallend | – |
| Bekannte Einbindungen der API/Bibliothek in andere Projekte | ≥ 1 | ≥ 3 |

## 7. Open Questions

| # | Frage | Wer | Blockierend? |
|---|---|---|---|
| Q1 | ~~Welche Drucker stehen als Referenz zur Verfügung?~~ **Beantwortet:** Bambu Lab X1C (FDM) und Anycubic Photon Mono X (Resin). Kein Marlin-/Klipper-Gerät. | Projektinhaber | Erledigt |
| Q13 | ~~In welcher Dateiform nimmt der X1C fremden G-Code von der SD-Karte an (reine `.gcode`-Datei oder `.gcode.3mf`-Container), und welche Start-/Endsequenz braucht er mindestens (Aufheizen, Homing, Bettnivellierung)?~~ **Beantwortet:** Der `.gcode.3mf`-Container dieses Programms druckt von der SD-Karte, auch mit Farbwechsel ([Teststand](docs/bambu-x1c-farbwechsel-teststand.md), Tests 19–21, Dezember 2026). Start- und Endsequenz sind aus Bambu Studio angepasst (erlaubt seit Entscheidung 0003). Nicht untersucht: reine `.gcode`-Dateien und die kürzeste mögliche Sequenz. | Engineering (Versuch am Gerät) | Erledigt |
| Q14 | Soll für die Hardware-Abnahme von Marlin/Klipper ein günstiger Zweitdrucker beschafft werden, oder reicht Verifikation durch die Community? | Projektinhaber | Nein |
| Q2 | ~~Polygon-Operationen: vorhandenes Rust-Crate oder Eigenbau?~~ **Beantwortet:** Crate `i_overlay` auf festem 10-nm-Raster, kein Eigenbau. Begründung und Messwerte in `docs/decisions/0001-polygon-library.md`. | Engineering | Erledigt |
| Q3 | ~~Lizenz endgültig: MIT/Apache-2.0 oder bewusst Copyleft?~~ **Beantwortet:** zuerst MIT oder Apache-2.0, seit 2026-12-12 AGPL-3.0-or-later ([Entscheidung 0003](docs/decisions/0003-license-agpl.md)). Die Clean-Room-Regel entfällt; die Herkunftsregeln stehen in `CONTRIBUTING.md`. | Projektinhaber | Erledigt |
| Q4 | Was ist an Bambu-Druckern ohne das proprietäre Netzwerk-Plugin möglich (LAN-Modus), und wie stabil ist das angesichts der Firmware- und Autorisierungsänderungen des Herstellers? Zwischenstand einer kurzen Recherche: wohl nur im LAN-Modus mit Entwicklermodus, ohne offiziell dokumentierte Schnittstelle ([Notizen](docs/auftrag-deepseek-ui.md#bambu-lab-anbindung)); nicht am Gerät geprüft. | Engineering (Recherche) | Ja, für Phase 4 |
| Q5 | ~~UI-Technik bestätigen: Reicht egui für eine Oberfläche mit sehr vielen Einstellungen, und ist die 3D-Leistung im Browser (WebGPU/WebGL-Fallback) ausreichend?~~ **Beantwortet:** egui mit `glow` (OpenGL, im Browser WebGL); Desktop- und Browser-App sind damit gebaut. Im Browser braucht die App beim Drehen 7 bis 13 ms je Bild (Median, bis 815.000 Dreiecke); die Bildrate mit Grafikkarte ist noch nicht gemessen ([Messung](docs/browser-benchmark.md)). | Engineering | Erledigt |
| Q6 | ~~Dürfen die mit Orca ausgelieferten Druckerprofile übernommen werden, oder nur der Import von Nutzerprofilen?~~ **Beantwortet:** ja, mit Herkunftsangabe, seit das Projekt unter AGPL-3.0-or-later steht ([Entscheidung 0003](docs/decisions/0003-license-agpl.md)); `slicer-printers` enthält sie (G6). | Recht/Lizenz | Erledigt |
| Q7 | macOS-Signierung/Notarisierung und Windows-Code-Signing kosten Geld. Budget vorhanden, oder unsignierte Builds? Bis zur Entscheidung sind die Builds unsigniert. | Projektinhaber | Nein (R20) |
| Q8 | Gibt es konkrete Nutzer (eigene Drucker, Bekannte, Community), deren Bedarf die Priorisierung prüfen kann? | Projektinhaber | Nein |
| Q9 | ~~Resin-Ausgabeformat: Durch den Photon Mono X ist das Zielformat das Anycubic-eigene Dateiformat dieses Druckers (nach aktuellem Kenntnisstand `.pwmx`, am Gerät zu bestätigen). Gibt es dafür eine frei nutzbare Formatbeschreibung, oder muss das Format aus eigenen Beispieldateien erschlossen werden? Vorhandene Community-Werkzeuge auf ihre Lizenz prüfen, bevor deren Quelltext gelesen wird (Clean-Room).~~ **Beantwortet:** aus sechs eigenen Beispieldateien von Anycubic Photon Workshop erschlossen (`docs/pwmx-format.md`), Schreiber umgesetzt (`slice-sla … -o model.pwmx`); Spiegelung und Druck am Gerät noch zu prüfen. | Engineering (Recherche) | Erledigt |
| Q10 | ~~Rechnet die Web-UI im Browser (WASM) oder schickt sie Aufträge an den Server? Beides hat Folgen für Speicherlimits und Offline-Fähigkeit.~~ **Beantwortet:** Sie rechnet im Browser, in einem Web Worker; Modelle werden nicht hochgeladen. Speicherbedarf mit einem STL von 41 MB: höchstens etwa 600 MB für Seite und Worker ([Messung](docs/browser-benchmark.md)). | Engineering | Erledigt |
| Q11 | STEP-Import gewünscht? In Rust derzeit nur eingeschränkt abgedeckt. | Projektinhaber | Nein |
| Q12 | Projektname: Bleibt es bei „Spaghetti Slicer"? | Projektinhaber | Nein |

## 8. Timeline Considerations

**Keine harten Termine.** Die Phasen sind eine Reihenfolge, kein Kalender.

| Phase | Inhalt | Abnahme | Abhängigkeiten |
|---|---|---|---|
| **0 Fundament** | Workspace, CI, Modellimport, Polygon-Grundlage | CI grün auf drei Plattformen, R1 erfüllt | Q2 |
| **1 Headless-FDM-MVP** | R2–R13, inklusive einfarbigem Bambu-Flavor | Referenzdrucke auf dem X1C bestanden (G2) | Q13 |
| **2 Oberfläche** | R14–R20 | Ablauf ohne CLI auf drei OS und im Browser | Q5, Q10 |
| **3 Druckqualität** | R21–R28 | Vergleichsdrucke gegen Orca | Phase 1 stabil |
| **4 Bambu Lab, erweitert** | 3MF-Projekt, AMS-Mehrfarbdruck, LAN-Versand | Mehrfarbdruck ohne Bambu Studio | Q4; AMS am X1C nötig |
| **5 Resin** | SLA-Pipeline, Ausgabe im Format des Photon Mono X | Erfolgreicher Druck auf dem Anycubic Photon Mono X | Q9 |

*Stand 2027-01-01: Teile der Phasen 2 bis 5 sind vorgezogen gebaut. Die Abnahme von Phase 1, die Referenzdrucke (G2), steht noch aus.*

### Risiken

- **Umfang für eine Person (größtes Risiko).** Der Gesamtumfang entspricht einem mehrjährigen Vorhaben. Gegenmaßnahme: Jede Phase liefert für sich Nutzen; nach Phase 1 existiert ein eigenständig brauchbares Produkt (Slicing-API/CLI). Phase 4 und 5 sind die ersten Streichkandidaten.
- **Geometrische Robustheit.** Reale Modelle sind fehlerhaft; die meisten Slicer-Fehler entstehen hier. Gegenmaßnahme: Testkorpus und Fuzzing ab Phase 0.
- **Herkunft und Lizenzverträglichkeit.** Übernommener Code aus einer nicht verträglichen Lizenz (GPL-2.0-only, ohne Lizenz, proprietär) oder ohne Herkunftsangabe gefährdet die AGPL-Lizenzierung. Gegenmaßnahme: Quelle und Commit im Dateikopf, Eintrag in der Herkunftstabelle von `CONTRIBUTING.md`, Prüfung im Review.
- **Bambu als bewegliches Ziel.** Der Hersteller kann Schnittstellen jederzeit ändern (Q4). Weil der X1C die einzige FDM-Referenzhardware ist, trifft das bereits das MVP: Er nimmt fremden G-Code von der SD-Karte an (Q13, Dezember 2026), eine neue Firmware kann das ändern.
- **Marlin/Klipper ohne Hardware-Abnahme.** Die generischen Flavors können Fehler enthalten, die erst an einem echten Gerät auffallen. Gegenmaßnahme: klare Kennzeichnung im Release, Prüfung durch Community-Tester oder Zweitdrucker (Q14).
- **Scope Creep.** Regel: Jede Ergänzung zu P0 braucht eine Streichung in P0 oder wandert nach P1. Ideen landen im Parkplatz unten.

### Parkplatz

Ideen außerhalb des aktuellen Umfangs: Plugin-System, Kostenkalkulation, G-Code-Viewer als eigenständiges Werkzeug, Belt-Drucker, nicht-planares Slicen (T-070).

Aus dem Parkplatz inzwischen gebaut: Nachbearbeitung durch eigene Programme (`--post-process`), Hochladen zu Moonraker und OctoPrint (`slicer-send`).
