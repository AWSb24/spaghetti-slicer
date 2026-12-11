# Entscheidung 0003: Lizenz AGPL-3.0-or-later

| | |
|---|---|
| Status | Entschieden |
| Datum | 2026-12-12 |
| Ersetzt | Lizenzentscheidung im PRD (MIT/Apache-2.0), [0002](0002-ui-clean-room-reference.md) |

## Entscheidung

1. **Lizenz.** Spaghetti Slicer steht ab jetzt unter der GNU Affero General Public
   License, Version 3 oder später (`AGPL-3.0-or-later`). Der Lizenztext liegt in
   [LICENSE](../../LICENSE). Die Dateien `LICENSE-MIT` und `LICENSE-APACHE` entfallen.
2. **Kein Clean-Room mehr.** Quelltext, mitgelieferte Profile, Start- und End-G-Code und
   Testdaten von Projekten mit verträglicher Lizenz dürfen gelesen, übernommen und
   übersetzt werden: Orca Slicer, Bambu Studio, PrusaSlicer, SuperSlicer, Slic3r
   (AGPL-3.0), Cura (LGPL-3.0, AGPL-3.0) und alles unter GPL-3.0 oder einer
   freizügigen Lizenz. Nicht verträglich sind GPL-2.0-only, LGPL-2.1-only, Code ohne
   Lizenz und proprietärer Code wie Bambu Labs Netzwerk-Plugin oder Firmware.
3. **Herkunft bleibt Pflicht.** Übernommener oder übersetzter Code behält den
   Urheberrechtshinweis des Originals. Projekt, Datei und Lizenz stehen in einem
   Kommentar darüber und in der Herkunftstabelle von
   [CONTRIBUTING.md](../../CONTRIBUTING.md).
4. **Bisheriger Stand.** Alles bis zu dieser Entscheidung ist ohne fremden Quelltext
   entstanden; die Herkunftstabelle gilt dafür weiter.

## Begründung

- Der Abschluss der Bambu-Unterstützung braucht Angaben, die nur in Bambus Profilen
  stehen, zum Beispiel die Lage von Abstreifer und Auswurfschacht des X1 für die
  Düsenreinigung vor dem Leveln. Eine Übersetzung dieses Codes nach Rust wäre ein
  abgeleitetes Werk und unter MIT/Apache-2.0 nicht erlaubt.
- Das Projekt wird nicht verkauft, sondern wie Orca Slicer kostenlos auf GitHub
  veröffentlicht. Der Vorteil der freizügigen Lizenz (Einbau in geschlossene Software)
  wird nicht gebraucht.
- Alle bisherigen Abhängigkeiten stehen unter MIT, Apache-2.0 oder ähnlich freizügigen
  Lizenzen und lassen sich mit AGPL-3.0 verbinden.

## Folgen

- Wer eine geänderte Fassung als Dienst für andere betreibt (HTTP-Server, Docker-Image,
  Browser-App), muss den Nutzern den Quelltext dieser Fassung anbieten (Abschnitt 13
  der Lizenz).
- Andere können den Kern nicht mehr in geschlossene Software einbauen.
- Beiträge stehen unter derselben Lizenz.
