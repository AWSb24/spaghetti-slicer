# Printers of Bambu Studio and Orca Slicer

The slicer knows the 1215 printer presets of both programs (70 from Bambu
Studio, 1145 from Orca Slicer):

```sh
spaghetti-slicer printers voron 2.4
spaghetti-slicer slice model.stl --printer "Voron 2.4 250 0.4 nozzle" -o model.gcode
spaghetti-slicer slice model.stl --printer "Bambu Lab A1 0.4 nozzle" -o model.gcode.3mf
```

`--printer` gives the settings of the preset with its default process and
filament; `-c` files and `--set` go over them. The custom G-code of the preset
is filled in as Orca Slicer and Bambu Studio do it (the setting
`printer_preset` switches this on). Orca's settings without a counterpart here
do not change how the model is sliced; custom G-code still sees them.

## Limits

- Only an X1 Carbon has printed a file of this program. Watch the first layer
  and keep a hand on the power switch.
- Bambu Lab printers with two nozzles (H2C, H2D, H2D Pro, X2D) print every
  filament with their main nozzle.
- Purge volumes come from `flush_volumes` or the filament colours, else
  280 mm³.
- Excluded areas of a bed (`bed_exclude_area`), such as the cutter corner of
  the X1: arranging keeps objects out of them and slicing warns about one
  that reaches in. Only the objects count, not their brim, skirt, supports or
  the prime tower.
- Some presets name a default process or filament that does not exist; they
  got the first compatible one (`tools/printers.py` lists them; no Bambu Lab
  preset is among them). 22 presets of Anycubic, Custom, Eryone, Kingroon and
  WEMAKE3D have no filament preset at all and slice with this program's
  default filament settings.
- In the browser app the date and time in custom G-code are zero.
- The X1 Carbon 0.4 mm container keeps the settings Bambu Studio saved for it,
  among them two-value lists such as `filament_max_volumetric_speed` whatever
  the number of filaments.
- Bambu Lab's presets do not say what nozzle a printer comes with; it is set
  for the models of the built-in catalog only.
- In the desktop and browser app "All printers…" in the printer section
  chooses a preset.

## Done means

For **every** printer preset in `crates/slicer-printers/data/printers.zip` one
end-to-end test passes:

1. The preset gives settings (`slicer_printers::Printer::settings`).
2. A sliced test cube is written as G-code with these settings: all custom
   G-code of the preset is filled in without an error, in the firmware's
   dialect.
3. Presets with several extruders are also written with two filaments.
4. Bambu Lab printers also give a `.gcode.3mf` whose
   `Metadata/project_settings.config` holds all settings, sized for the
   number of filaments.
5. The X1 Carbon file of the successful print (test 13) still comes out with
   the same settings.

"Done" says nothing about a real printer: only the X1 Carbon has printed a
file of this program.

## Updating the printer data

```sh
git clone https://github.com/bambulab/BambuStudio
git clone https://github.com/SoftFever/OrcaSlicer
python3 -I tools/printers.py BambuStudio OrcaSlicer
```

The script writes `crates/slicer-printers/data/printers.zip`: the resolved
presets, the type of every setting and the defaults of the settings no preset
gives, both read from `PrintConfig.cpp`. Then run

```sh
cargo test -p slicer-printers -p slicer-formats
cargo test -p slicer-gcode --test presets
```

The second test takes about two minutes; `PRESETS=Voron` limits it to the
presets with that in their names. A new variable in some custom G-code shows
up there.
