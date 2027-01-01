//! The language of the window: English, as the program is written, or
//! German. Texts are looked up by their English wording with [`tr`]; a text
//! without a translation stays English. Setting names, units and messages
//! from the slicer itself stay English, as in the documentation.

use std::sync::atomic::{AtomicBool, Ordering};

/// A language of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// English.
    English,
    /// German.
    German,
}

impl Language {
    /// All languages, with their names in themselves.
    pub const ALL: [(Language, &'static str); 2] = [
        (Language::English, "English"),
        (Language::German, "Deutsch"),
    ];

    /// The language of a code such as `de-DE` or `de_AT.UTF-8`; English for
    /// any other.
    pub fn from_code(code: &str) -> Self {
        if code.to_ascii_lowercase().starts_with("de") {
            Language::German
        } else {
            Language::English
        }
    }

    /// The code this program stores, `en` or `de`.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::German => "de",
        }
    }
}

static GERMAN: AtomicBool = AtomicBool::new(false);

/// Sets the language of the window.
pub fn set_language(language: Language) {
    GERMAN.store(language == Language::German, Ordering::Relaxed);
}

/// The language of the window.
pub fn language() -> Language {
    if GERMAN.load(Ordering::Relaxed) {
        Language::German
    } else {
        Language::English
    }
}

/// `text` in the language of the window; unchanged if it has no
/// translation.
pub fn tr(text: &str) -> &str {
    match language() {
        Language::English => text,
        Language::German => german(text).unwrap_or(text),
    }
}

/// The German wording of an English text of the window.
fn german(text: &str) -> Option<&'static str> {
    Some(match text {
        "  Calibration  " => "  Kalibrierung  ",
        "  File  " => "  Datei  ",
        "(none)" => "(keins)",
        "1 filament slot · flush volumes only with several" => {
            "1 Filamentplatz · Spülmengen erst ab mehreren"
        }
        "A tool change only purges with more than one filament slot; the \".gcode.3mf\" container still names one filament." => {
            "Ein Werkzeugwechsel spült nur mit mehr als einem Filamentplatz; der „.gcode.3mf“-Container nennt weiter ein Filament."
        }
        "API key" => "API-Schlüssel",
        "Acceleration" => "Beschleunigung",
        "Add" => "Hinzufügen",
        "Add a box" => "Einen Würfel hinzufügen",
        "Add a filament slot" => "Filamentplatz hinzufügen",
        "Add a part from a file" => "Ein Teil aus einer Datei hinzufügen",
        "Add a plate" => "Eine Platte hinzufügen",
        "Add a range from half the height up" => "Einen Bereich ab halber Höhe hinzufügen",
        "Add file…" => "Datei hinzufügen…",
        "Add models" => "Modelle hinzufügen",
        "Add models…" => "Modelle hinzufügen…",
        "Add setting" => "Einstellung hinzufügen",
        "Add settings file…" => "Einstellungsdatei hinzufügen…",
        "Add text" => "Text hinzufügen",
        "Added the part to the object" => "Das Teil wurde dem Objekt hinzugefügt",
        "Advanced" => "Erweitert",
        "All printers" => "Alle Drucker",
        "All printers…" => "Alle Drucker…",
        "All settings" => "Alle Einstellungen",
        "All settings…" => "Alle Einstellungen…",
        "Arrange" => "Anordnen",
        "Arrange all" => "Alle anordnen",
        "Auto orient" => "Automatisch ausrichten",
        "Back" => "Zurück",
        "Back to where the part or volume came from" => {
            "Zurück dorthin, wo das Teil oder Volumen herkam"
        }
        "Back view" => "Hinten",
        "Bambu Lab project (.gcode.3mf)" => "Bambu-Lab-Projekt (.gcode.3mf)",
        "Bed" => "Bett",
        "Bed first layer" => "Bett erste Schicht",
        "Block" => "Sperren",
        "Bottom surface" => "Unterseite",
        "Bottom view" => "Unten",
        "Bridge" => "Brücke",
        "Bridging" => "Brücken",
        "Brim" => "Rand",
        "Brush radius (mm)" => "Pinselradius (mm)",
        "Brush" => "Pinsel",
        "Fill" => "Füllen",
        "Circle" => "Kreis",
        "Drag on a model to paint the surface within the radius. Press Esc to stop." => {
            "Auf dem Modell ziehen, um die Fläche im Radius zu bemalen. Esc beendet."
        }
        "Height range" => "Höhenbereich",
        "Angle limit (°)" => "Winkelgrenze (°)",
        "Only through the same state" => "Nur durch gleichen Zustand",
        "Band height (mm)" => "Bandhöhe (mm)",
        "Click a small patch to paint it over." => "Kleinen Fleck anklicken, um ihn zu übermalen.",
        "Click on a model to fill the surface around the click. Press Esc to stop." => {
            "Auf ein Modell klicken, um die Fläche um den Klick zu füllen. Esc beendet."
        }
        "Click on a model to paint a band at that height. Press Esc to stop." => {
            "Auf ein Modell klicken, um ein Band in dieser Höhe zu malen. Esc beendet."
        }
        "Cancel" => "Abbrechen",
        "Cancelling" => "Wird abgebrochen",
        "Changed since this slice" => "Seit diesem Slice geändert",
        "Changed values are bold; edits apply after the settings files." => {
            "Geänderte Werte sind fett; Änderungen gelten nach den Einstellungsdateien."
        }
        "Choose a folder with printers, materials and processes" => {
            "Einen Ordner mit Druckern, Materialien und Prozessen wählen"
        }
        "Choose your printers and filaments" => "Drucker und Filamente wählen",
        "Clear" => "Leeren",
        "Clear all" => "Alles leeren",
        "Click to add a point, drag to move one, right-click to remove" => {
            "Klick legt einen Punkt an, Ziehen verschiebt ihn, Rechtsklick entfernt ihn"
        }
        "Close without changes" => "Ohne Änderungen schließen",
        "Colour" => "Farbe",
        "Colours, kinds, filament slots and flush volumes" => {
            "Farben, Sorten, Filamentplätze und Spülmengen"
        }
        "Convert profiles saved by Orca Slicer (JSON) into a settings file" => {
            "Von Orca Slicer gespeicherte Profile (JSON) in eine Einstellungsdatei umwandeln"
        }
        "Cooling" => "Kühlung",
        "Copy" => "Kopieren",
        "Custom G-code" => "Eigener G-Code",
        "Cut" => "Schneiden",
        "Cut at a height" => "In einer Höhe schneiden",
        "Cutting layers" => "Schichten werden geschnitten",
        "Cut…" => "Schneiden…",
        "Delete" => "Löschen",
        "Depth" => "Tiefe",
        "Derive from the filament colours" => "Aus den Filamentfarben ableiten",
        "Designer" => "Designer",
        "Device" => "Gerät",
        "Diameter" => "Durchmesser",
        "Done" => "Fertig",
        "Dowel holes and pins" => "Dübellöcher und Stifte",
        "Drag on a model to paint. Press Esc to stop." => {
            "Zum Malen auf einem Modell ziehen. Esc beendet."
        }
        "Drop model files (STL, 3MF, OBJ, AMF, SVG) here, or add them with + above the plate." => {
            "Modelldateien (STL, 3MF, OBJ, AMF, SVG) hier ablegen oder mit + über der Platte hinzufügen."
        }
        "Duplicate" => "Duplizieren",
        "Edit filament settings" => "Filamenteinstellungen bearbeiten",
        "Edit printer settings" => "Druckereinstellungen bearbeiten",
        "End" => "Ende",
        "Enforce" => "Erzwingen",
        "Erase" => "Radieren",
        "Even out the layer heights with the neighbours" => {
            "Die Schichthöhen mit den Nachbarn ausgleichen"
        }
        "Every setting with search, also printer and filament values" => {
            "Alle Einstellungen mit Suche, auch Drucker- und Filamentwerte"
        }
        "Export .gcode.3mf…" => ".gcode.3mf exportieren…",
        "Export G-code" => "G-Code exportieren",
        "Export G-code…" => "G-Code exportieren…",
        "Factor on every purge volume" => "Faktor auf jede Spülmenge",
        "Fan" => "Lüfter",
        "Filament" => "Filament",
        "Filament for the whole object; parts can differ" => {
            "Filament für das ganze Objekt; Teile können abweichen"
        }
        "Filament settings" => "Filamenteinstellungen",
        "Filament slots" => "Filamentplätze",
        "Filament:" => "Filament:",
        "Filament for features" => "Filament je Merkmal",
        "Filaments" => "Filamente",
        "Filaments and flush volumes" => "Filamente und Spülmengen",
        "Filaments…" => "Filamente…",
        "File" => "Datei",
        "Finish" => "Fertig",
        "First layer" => "Erste Schicht",
        "Flow" => "Fluss",
        "Flush volumes" => "Spülmengen",
        "For example CC BY 4.0" => "Zum Beispiel CC BY 4.0",
        "From" => "Von",
        "From parts or file" => "Aus Teilen oder Datei",
        "Front" => "Vorne",
        "Front view" => "Vorne",
        "Fuzzy skin" => "Rauhe Oberfläche",
        "G-code (.gcode)" => "G-Code (.gcode)",
        "Gap area" => "Lückenfläche",
        "Gap fill" => "Lückenfüllung",
        "Gap filler" => "Lückenfüller",
        "Generating paths" => "Pfade werden erzeugt",
        "Global" => "Global",
        "Has settings of its own" => "Hat eigene Einstellungen",
        "Height" => "Höhe",
        "Height above the bed in mm" => "Höhe über dem Bett in mm",
        "Height ranges" => "Höhenbereiche",
        "Hide" => "Verbergen",
        "Holes in both cut faces and a pin for each pair, placed in front of the model" => {
            "Löcher in beiden Schnittflächen und ein Stift je Paar, vor das Modell gelegt"
        }
        "How to print it, or how the parts go together" => {
            "Wie man es druckt oder wie die Teile zusammengehören"
        }
        "Import Orca profile…" => "Orca-Profil importieren…",
        "Infill" => "Füllung",
        "inherited:" => "geerbt:",
        "Inner wall" => "Innenwand",
        "Ironing" => "Glätten",
        "Its layers print with the object's settings" => {
            "Seine Schichten drucken mit den Einstellungen des Objekts"
        }
        "Its volume is taken out of the object, or keeps supports away from it." => {
            "Sein Volumen wird aus dem Objekt genommen oder hält Stützen fern."
        }
        "Keep lower part" => "Unteren Teil behalten",
        "Keep mine" => "Meinen behalten",
        "Keep upper part" => "Oberen Teil behalten",
        "Kept on this computer only, never written into a project" => {
            "Bleibt nur auf diesem Computer, kommt nie in ein Projekt"
        }
        "Kind" => "Sorte",
        "Language" => "Sprache",
        "Lay on face" => "Auf Fläche legen",
        "Layer and its height in mm" => "Schicht und ihre Höhe in mm",
        "Layer" => "Schicht",
        "Layer height" => "Schichthöhe",
        "Layer heights" => "Schichthöhen",
        "Layer height in mm" => "Schichthöhe in mm",
        "Layer profile" => "Schichtprofil",
        "Name" => "Name",
        "No points yet" => "Noch keine Punkte",
        "No prime tower" => "Kein Reinigungsturm",
        "Plate name" => "Plattenname",
        "Pixel size" => "Pixelgröße",
        "Points" => "Punkte",
        "Print object by object" => "Objekt für Objekt drucken",
        "Reset" => "Zurücksetzen",
        "Select an object to edit its layer profile." => {
            "Wähle ein Objekt, um sein Schichtprofil zu bearbeiten."
        }
        "Combine" => "Verbinden",
        "Join" => "Vereinigen",
        "Keep what they have in common" => "Nur den gemeinsamen Teil behalten",
        "Layer:" => "Schicht:",
        "Measure: click two points on the models, a third for the angle, Shift-click for the wall thickness (Esc to stop)" => {
            "Messen: zwei Punkte auf den Modellen anklicken, ein dritter für den Winkel, Umschalt+Klick für die Wanddicke (Esc beendet)"
        }
        "Layers" => "Schichten",
        "Object" => "Objekt",
        "Per object" => "Je Objekt",
        "Shown layer" => "Angezeigte Schicht",
        "Distance between the two" => "Abstand der beiden",
        "Split into pieces" => "In Teile trennen",
        "Subtract the others from the first" => "Die anderen vom ersten abziehen",
        "Skirt, supports, tower" => "Schürze, Stützen, Turm",
        "Smooth" => "Glätten",
        "Fan %" => "Lüfter %",
        "Fan off layers" => "Schichten ohne Lüfter",
        "Overhang fan %" => "Überhang-Lüfter %",
        "Min. layer time s" => "Min. Schichtzeit s",
        "Retraction mm" => "Rückzug mm",
        "Pressure advance" => "Pressure Advance",
        "Density g/cm³" => "Dichte g/cm³",
        "Temperatures, flow and cooling per slot" => "Temperaturen, Fluss und Kühlung je Slot",
        "The project was saved for {}. Without it the filament changes of that printer are missing." => {
            "Das Projekt wurde für {} gespeichert. Ohne diesen Drucker fehlen dessen Filamentwechsel."
        }
        "Time:" => "Zeit:",
        "No layers to show" => "Keine Schichten anzuzeigen",
        "Total height" => "Gesamthöhe",
        "Layer; arrow keys up and down" => "Schicht; Pfeiltasten auf und ab",
        "Layers:" => "Schichten:",
        "Left view" => "Von links",
        "Length" => "Länge",
        "Licence" => "Lizenz",
        "Line type" => "Linientyp",
        "Line width" => "Linienbreite",
        "Look at the whole bed" => "Das ganze Bett zeigen",
        "Look from above" => "Von oben ansehen",
        "Look from below" => "Von unten ansehen",
        "Look from the back" => "Von hinten ansehen",
        "Look from the front" => "Von vorne ansehen",
        "Look from the left" => "Von links ansehen",
        "Look from the right" => "Von rechts ansehen",
        "Material" => "Material",
        "Mirror" => "Spiegeln",
        "Models" => "Modelle",
        "Models, placements and settings in one 3MF file" => {
            "Modelle, Platzierung und Einstellungen in einer 3MF-Datei"
        }
        "Modifier" => "Modifikator",
        "More settings, one key = value per line:" => {
            "Weitere Einstellungen, eine Zeile key = value:"
        }
        "Move only: drag models to move them, never turn or scale (M or Esc to stop)" => {
            "Nur verschieben: Ziehen verschiebt Modelle, dreht und skaliert nie (M oder Esc beendet)"
        }
        "Move to plate" => "Auf Platte verschieben",
        "Move to the middle" => "In die Mitte setzen",
        "Move to the middle of the bed" => "In die Mitte des Betts setzen",
        "Multiplier" => "Faktor",
        "Multimaterial" => "Mehrfarbdruck",
        "Name of the project" => "Name des Projekts",
        "Negative volume" => "Negativvolumen",
        "New plate" => "Neue Platte",
        "New project" => "Neues Projekt",
        "Discard the models on the plates? Unsaved changes are lost." => {
            "Modelle auf den Druckplatten verwerfen? Nicht Gespeichertes geht verloren."
        }
        "Discard and start new" => "Verwerfen und neu beginnen",
        "Next" => "Weiter",
        "No printer matches the search." => "Kein Drucker passt zur Suche.",
        "No purge volumes; every tool change shares the solid tower layer" => {
            "Keine Spülmengen; jeder Werkzeugwechsel teilt sich die volle Turmschicht"
        }
        "No setting matches" => "Keine Einstellung passt",
        "No setting matches." => "Keine Einstellung passt.",
        "None yet: File > Setup assistant…" => "Noch keins: Datei > Einrichtungsassistent…",
        "Not asked yet." => "Noch nicht abgefragt.",
        "Not saved yet" => "Noch nicht gespeichert",
        "Not yet tested on a printer" => "Noch nicht an einem Drucker getestet",
        "Notes" => "Notizen",
        "Nothing to keep at that height" => "In dieser Höhe bleibt nichts übrig",
        "Nozzle" => "Düse",
        "Object name" => "Objektname",
        "Object settings" => "Objekteinstellungen",
        "Object's or the file's filament" => "Filament des Objekts oder der Datei",
        "Objects" => "Objekte",
        "Offset" => "Versatz",
        "One slot per extruder (extruder_count). Colours and kinds go into the G-code container; objects and parts print with the slot they name. Temperatures and flow can differ per slot, below; density comes from the material profile." => {
            "Ein Platz je Extruder (extruder_count). Farben und Sorten kommen in den G-Code-Container; Objekte und Teile drucken mit dem Platz, den sie nennen. Temperaturen und Fluss können je Platz abweichen, siehe unten; die Dichte kommt aus dem Materialprofil."
        }
        "Only changed" => "Nur geänderte",
        "Open project…" => "Projekt öffnen…",
        "Opening" => "Öffnet",
        "Ordering paths" => "Pfade werden geordnet",
        "Other layers speed" => "Geschwindigkeit weiterer Schichten",
        "Others" => "Sonstiges",
        "Outer wall" => "Außenwand",
        "Overhang speed" => "Überhanggeschwindigkeit",
        "Overhang wall" => "Überhangwand",
        "Overhang wall full" => "Überhangwand voll",
        "Paint" => "Malen",
        "Paint seams, supports and colours (Esc to stop)" => {
            "Nähte, Stützen und Farben malen (Esc beendet)"
        }
        "Part" => "Teil",
        "Parts" => "Teile",
        "Plate" => "Platte",
        "Plates" => "Platten",
        "Prepare" => "Vorbereiten",
        "Preparing the model" => "Modell wird vorbereitet",
        "Preview" => "Vorschau",
        "Prime tower" => "Reinigungsturm",
        "Printer" => "Drucker",
        "Printer settings" => "Druckereinstellungen",
        "Printer status" => "Druckerstatus",
        "Printers" => "Drucker",
        "Printing for" => "Druckt seit",
        "Prints with" => "Druckt mit",
        "Process" => "Prozess",
        "Profile folder…" => "Profilordner…",
        "Progress" => "Fortschritt",
        "Project" => "Projekt",
        "Home" => "Start",
        "Recently opened" => "Zuletzt geöffnet",
        "Projects you open or save appear here." => {
            "Geöffnete oder gespeicherte Projekte erscheinen hier."
        }
        "Remove from this list" => "Aus dieser Liste entfernen",
        "File is missing" => "Datei fehlt",
        "Recent" => "Zuletzt",
        "Create new project" => "Neues Projekt anlegen",
        "Open project" => "Projekt öffnen",
        "The browser cannot open a file again by itself." => {
            "Der Browser kann eine Datei nicht von selbst erneut öffnen."
        }
        "User manual" => "Handbuch",
        "Put on plate" => "Auf die Platte legen",
        "Quality" => "Qualität",
        "Ready" => "Fertig",
        "Redo" => "Wiederholen",
        "Refresh" => "Aktualisieren",
        "Reload" => "Neu laden",
        "Remove" => "Entfernen",
        "Remove part" => "Teil entfernen",
        "Remove plate" => "Platte entfernen",
        "Remove range" => "Bereich entfernen",
        "Remove the last filament slot" => "Letzten Filamentplatz entfernen",
        "Remove volume" => "Volumen entfernen",
        "Removes its triangles from the object" => "Entfernt seine Dreiecke aus dem Objekt",
        "Removes the plate with its models" => "Entfernt die Platte mit ihren Modellen",
        "Replace the plate and the settings with a saved project" => {
            "Platte und Einstellungen durch ein gespeichertes Projekt ersetzen"
        }
        "Replaces the models on the plate" => "Ersetzt die Modelle auf der Platte",
        "Reset rotation and scale" => "Drehung und Skalierung zurücksetzen",
        "Reset transform" => "Transformation zurücksetzen",
        "Retraction" => "Rückzug",
        "Right view" => "Von rechts",
        "Rotate" => "Drehen",
        "Rotation" => "Drehung",
        "Save as profile…" => "Als Profil speichern…",
        "Save project" => "Projekt speichern",
        "Save project as…" => "Projekt speichern unter…",
        "Save to the project opened or saved last; asks where the first time" => {
            "In das zuletzt geöffnete oder gespeicherte Projekt; fragt beim ersten Mal nach dem Ort"
        }
        "Saved with the project. Other programs that read 3MF see them as its title, designer, description and licence." => {
            "Wird mit dem Projekt gespeichert. Andere Programme, die 3MF lesen, sehen es als Titel, Designer, Beschreibung und Lizenz."
        }
        "Scale" => "Skalierung",
        "Seam" => "Naht",
        "Search" => "Suchen",
        "Search all printers" => "Alle Drucker durchsuchen",
        "Rotate: turn and tip a model with its rings, no scaling (R or Esc to stop)" => {
            "Drehen: Modell mit den Ringen drehen und kippen, nicht skalieren (R oder Esc beendet)"
        }
        "Search names and descriptions" => "Namen und Beschreibungen durchsuchen",
        "Search settings" => "Einstellungen suchen",
        "Segments of this layer shown, in printing order" => {
            "Gezeigte Abschnitte dieser Schicht, in Druckreihenfolge"
        }
        "Select a part, volume or height range in the object list." => {
            "In der Objektliste ein Teil, Volumen oder einen Höhenbereich wählen."
        }
        "Select all" => "Alle wählen",
        "Select an object to edit its own settings." => {
            "Ein Objekt wählen, um seine eigenen Einstellungen zu bearbeiten."
        }
        "Select none" => "Keine wählen",
        "Send G-code" => "G-Code senden",
        "Send the G-code of this plate to a printer that runs Moonraker (Klipper) or OctoPrint." => {
            "Den G-Code dieser Platte an einen Drucker mit Moonraker (Klipper) oder OctoPrint senden."
        }
        "Sending to a printer is available in the desktop app, not in the browser." => {
            "Senden an einen Drucker gibt es in der Desktop-App, nicht im Browser."
        }
        "Sending…" => "Wird gesendet…",
        "Settings" => "Einstellungen",
        "Settings in TOML; later files override earlier ones" => {
            "Einstellungen in TOML; spätere Dateien überschreiben frühere"
        }
        "Setup assistant" => "Einrichtungsassistent",
        "Setup assistant…" => "Einrichtungsassistent…",
        "Show" => "Zeigen",
        "Show or hide the G-code of this layer" => "G-Code dieser Schicht zeigen oder verbergen",
        "Size" => "Größe",
        "Skip" => "Überspringen",
        "Skirt" => "Skirt",
        "Slice all plates" => "Alle Platten slicen",
        "Slice plate" => "Platte slicen",
        "Slice the plate first; there is no G-code to send yet." => {
            "Erst die Platte slicen; es gibt noch keinen G-Code zum Senden."
        }
        "Slice the plate to see the layers." => "Die Platte slicen, um die Schichten zu sehen.",
        "Slicing cancelled" => "Slicen abgebrochen",
        "Slot" => "Platz",
        "Solid infill" => "Volle Füllung",
        "Sparse infill" => "Füllung",
        "Special mode" => "Sondermodus",
        "Speed" => "Geschwindigkeit",
        "Start" => "Start",
        "Start printing after the upload" => "Nach dem Hochladen drucken",
        "State" => "Zustand",
        "Step" => "Schritt",
        "Strength" => "Festigkeit",
        "Support" => "Stützen",
        "Support blocker" => "Stützblocker",
        "Support enforcer" => "Stützerzwinger",
        "Support interface" => "Stützschnittstelle",
        "Temperature" => "Temperatur",
        "Text" => "Text",
        "The cut face has no room for a dowel hole with its wall" => {
            "Die Schnittfläche hat keinen Platz für ein Dübelloch mit seiner Wand"
        }
        "The file is uploaded to the printer's own G-code folder. Sending does not save a project." => {
            "Die Datei kommt in den G-Code-Ordner des Druckers. Senden speichert kein Projekt."
        }
        "The object is printed without it" => "Das Objekt wird ohne es gedruckt",
        "The slice is older than the plate. Slice again to send the current version." => {
            "Der Slice ist älter als die Platte. Neu slicen, um den aktuellen Stand zu senden."
        }
        "This object has a filament set; painted colours do not apply to it." => {
            "Für dieses Objekt ist ein Filament festgelegt; gemalte Farben wirken nicht."
        }
        "Time" => "Zeit",
        "Tower width" => "Turmbreite",
        "Use the project's values" => "Werte des Projekts verwenden",
        "Use this printer" => "Diesen Drucker verwenden",
        "Vase mode on this plate" => "Vasenmodus auf dieser Platte",
        "Weight" => "Gewicht",
        "Title" => "Titel",
        "To" => "Bis",
        "Top" => "Oben",
        "Top surface" => "Oberseite",
        "Top view" => "Oben",
        "Top/bottom shells" => "Ober- und Unterseiten",
        "Total estimation" => "Gesamtschätzung",
        "Total time:" => "Gesamtzeit:",
        "Travel and retraction" => "Leerfahrt und Rückzug",
        "Triangles" => "Dreiecke",
        "Turn it upside down" => "Umdrehen",
        "Turn left" => "Nach links drehen",
        "Turn left by 90°" => "Um 90° nach links drehen",
        "Turn right" => "Nach rechts drehen",
        "Turn right by 90°" => "Um 90° nach rechts drehen",
        "Turn the model for the least overhang" => "Das Modell für möglichst wenig Überhang drehen",
        "Turned the model for the least overhang" => {
            "Das Modell für möglichst wenig Überhang gedreht"
        }
        "Undo" => "Rückgängig",
        "Use the plate's settings" => "Einstellungen der Platte verwenden",
        "Used by" => "Benutzt von",
        "Values for this model only; the rest come from the plate." => {
            "Werte nur für dieses Modell; der Rest kommt von der Platte."
        }
        "View" => "Ansicht",
        "Volume" => "Volumen",
        "Volumetric speed" => "Volumenstrom",
        "Wall generator" => "Wandgenerator",
        "Walls" => "Wände",
        "Welcome" => "Willkommen",
        "Welcome to Spaghetti Slicer" => "Willkommen bei Spaghetti Slicer",
        "Which filaments do you print? Each is a starting point; adjust it to the maker's data sheet." => {
            "Welche Filamente druckst du? Jedes ist ein Ausgangspunkt; passe es an das Datenblatt des Herstellers an."
        }
        "While no volumes are given: a dark colour shows through a light one, so the change to a lighter colour purges more" => {
            "Solange keine Mengen angegeben sind: Eine dunkle Farbe scheint durch eine helle, daher spült der Wechsel zu einer helleren Farbe mehr"
        }
        "Who made the models" => "Wer die Modelle gemacht hat",
        "Whole bed (double-click)" => "Ganzes Bett (Doppelklick)",
        "Write these settings to a profile file, for example in the profile folder" => {
            "Diese Einstellungen in eine Profildatei schreiben, zum Beispiel im Profilordner"
        }
        "Writing G-code" => "G-Code wird geschrieben",
        "Your own settings files and imported Orca Slicer profiles work as before." => {
            "Eigene Einstellungsdateien und importierte Orca-Slicer-Profile funktionieren wie bisher."
        }
        "empty" => "leer",
        "mm³ before the multiplier, from the row's slot to the column's" => {
            "mm³ vor dem Faktor, vom Platz der Zeile zum Platz der Spalte"
        }
        "model(s)" => "Modell(e)",
        "moonraker://host:port or octoprint://host:port; add +https for TLS" => {
            "moonraker://host:port oder octoprint://host:port; +https für TLS"
        }
        "objects selected" => "Objekte gewählt",
        "optional" => "optional",
        "reset" => "zurücksetzen",
        "{} filament slots · flush volumes between them" => {
            "{} Filamentplätze · Spülmengen dazwischen"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_follow_the_language() {
        assert_eq!(Language::from_code("de_AT.UTF-8"), Language::German);
        assert_eq!(Language::from_code("en-US"), Language::English);
        set_language(Language::German);
        assert_eq!(tr("Cancel"), "Abbrechen");
        assert_eq!(tr("no such text"), "no such text");
        set_language(Language::English);
        assert_eq!(tr("Cancel"), "Cancel");
    }
}
