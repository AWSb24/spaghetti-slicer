# Profiles

Settings files to layer with `-c`, in the order printer, material, process:

```bash
spaghetti-slicer slice model.stl -c profiles/printers/generic-220.toml -c profiles/materials/pla.toml -c profiles/processes/standard-0.20.toml
```

Each file only sets the keys that belong to its role; everything else keeps its default (`spaghetti-slicer default-config` prints all keys). A test loads every file here and every combination of printer, material and process.

| File | Status |
|---|---|
| `printers/generic-220.toml` | Generic Marlin printer with a 220 x 220 mm bed. Not run on a printer. |
| `printers/bambu-x1c.toml` | Bambu Lab X1C. Start, end and tool change G-code adapted from Bambu Studio (source and commit in the head of the file). Printed on an X1C from the SD card in December 2026, with one filament and with one filament change ([test record](../docs/bambu-x1c-farbwechsel-teststand.md)); the flushing at filament changes was altered afterwards and **has not been printed since**. Watch the first print. Use `-o name.gcode.3mf` to get the project file the printer takes. |
| `materials/pla.toml`, `materials/petg.toml` | Typical temperatures from filament makers' data sheets and a typical highest volumetric speed for a standard hot end (`max_volumetric_speed`: PLA 15, PETG 10 mm³/s); adjust to your filament and hot end. |
| `processes/*.toml` | Layer heights 0.12, 0.20 and 0.28 mm for a 0.4 mm nozzle. |

Besides these files, the program has a catalog of printers, materials and processes built in (`crates/slicer-profiles/src/catalog.rs`), from which the setup assistant of the desktop and browser app picks. Build volumes, nozzle sizes and firmware are the makers' published data; speeds, retraction, temperatures and the highest volumetric speed of each material are general starting values per kind of machine and material. Only the X1C has run prints from this program, with the file above and not with the catalog.

Except for the G-code of `printers/bambu-x1c.toml` named above, the values in these files and in the built-in catalog were chosen for this project from manufacturers' public specifications and general practice. The presets of Orca Slicer and Bambu Studio that `--printer` takes are a separate, copied set; see [docs/printers.md](../docs/printers.md).
