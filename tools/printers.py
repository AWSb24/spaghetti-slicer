#!/usr/bin/env python3
"""Builds crates/slicer-printers/data/printers.zip from the profiles of
Bambu Studio and Orca Slicer (AGPL-3.0).

    python3 -I tools/printers.py BAMBUSTUDIO_CHECKOUT ORCASLICER_CHECKOUT

Every printer preset the vendor index files list is resolved (inheritance and
includes) together with its default process and filament. Bambu Lab's own
printers come from Bambu Studio, every other one from Orca Slicer. The data
files of the checkouts are only read; nothing from them is run.

The zip holds one JSON file per vendor: the settings all its printers share
and, per printer, what differs.
"""
import json
import pathlib
import re
import subprocess
import sys
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/slicer-printers/data/printers.zip"
# Keys that describe the preset file rather than a setting.
META = {
    "name", "inherits", "from", "instantiation", "type", "setting_id", "include",
    "compatible_printers", "compatible_printers_condition", "compatible_prints",
    "compatible_prints_condition", "filament_id", "description", "version",
    "is_custom_defined", "renamed_from", "url", "force_update",
}


def read(path):
    with open(path, encoding="utf-8-sig") as file:
        return json.load(file)


def load(root, vendor):
    """Every preset the vendor's index lists, by (kind, name)."""
    profiles = root / "resources/profiles"
    index = read(profiles / f"{vendor}.json")
    presets = {}
    for kind, key in (("machine", "machine_list"), ("process", "process_list"),
                      ("filament", "filament_list"), ("model", "machine_model_list")):
        for entry in index.get(key, []):
            path = profiles / vendor / entry["sub_path"]
            if not path.is_file():
                print(f"warning: {root.name}/{vendor}: index names {entry['sub_path']}, which is not there")
                continue
            presets[(kind, entry["name"])] = read(path)
    return presets


class Missing(Exception):
    pass


def resolve(presets, library, kind, name, seen=()):
    preset = presets.get((kind, name)) or library.get((kind, name))
    if preset is None:
        raise Missing(f"{kind} '{name}'")
    if name in seen:
        raise Missing(f"{kind} '{name}' inherits itself")
    result = {}
    for parent in [preset.get("inherits"), *(preset.get("include") or [])]:
        if parent:
            result.update(resolve(presets, library, kind, parent, (*seen, name)))
    result.update(preset)
    return result


def first(value):
    if isinstance(value, list):
        return value[0] if value else ""
    return value or ""


def default_of(presets, library, kind, machine_name, wanted, problems):
    """The preset the printer names as its default, else the first one that
    lists the printer as compatible."""
    for name in [n.strip() for n in first(wanted).split(";") if n.strip()]:
        if (kind, name) in presets or (kind, name) in library:
            return resolve(presets, library, kind, name)
    for source in (presets, library):
        for (k, name), preset in source.items():
            if k != kind or str(preset.get("instantiation")) != "true":
                continue
            if machine_name in resolve(presets, library, kind, name).get("compatible_printers", []):
                problems.append(f"default {kind} '{first(wanted)}' is not there, took '{name}'")
                return resolve(presets, library, kind, name)
    problems.append(f"no {kind} for it")
    return {}


def option_types(root):
    """The type of every setting, as PrintConfig.cpp declares it."""
    text = (root / "src/libslic3r/PrintConfig.cpp").read_text(encoding="utf-8", errors="replace")
    types = dict(re.findall(r'add(?:_nullable)?\(\s*"([A-Za-z0-9_]+)"\s*,\s*(co[A-Za-z]+)', text))
    if not types:
        sys.exit(f"no settings found in {root}/src/libslic3r/PrintConfig.cpp")
    return types


def option_defaults(root):
    """What the program takes for a setting no preset gives, for those with a
    plain number, truth value or text, as PrintConfig.cpp declares it."""
    text = (root / "src/libslic3r/PrintConfig.cpp").read_text(encoding="utf-8", errors="replace")
    added = list(re.finditer(r'add(?:_nullable)?\(\s*"([A-Za-z0-9_]+)"\s*,\s*co[A-Za-z]+', text))
    value = re.compile(r'set_default_value\(\s*new\s+ConfigOption(Bool|Int|Float|Percent|String)(s?)(?:Nullable)?'
                       r'\s*[({]+(.*?)[)}]+\s*\)\s*;', re.S)
    one = re.compile(r'"(?:[^"\\]|\\.)*"|true|false|-?\d+\.?\d*')
    defaults = {}
    for match, following in zip(added, [*added[1:], None]):
        block = text[match.end():following.start() if following else len(text)]
        found = value.search(block)
        if not found:
            continue
        kind, many, raw = found.groups()
        values = []
        for item in one.findall(raw):
            if item.startswith('"'):
                values.append(item[1:-1])
            elif item in ("true", "false"):
                values.append("1" if item == "true" else "0")
            else:
                values.append(item.rstrip("."))
        if not values:
            if kind != "String":
                continue
            values = [""]
        defaults[match.group(1)] = values if many else values[0]
    return defaults


def commit(root):
    out = subprocess.run(["git", "-C", str(root), "log", "-1", "--format=%H %cs"],
                         capture_output=True, text=True, check=True)
    return out.stdout.strip()


def main(bambu, orca):
    vendors = {}
    seen = set()
    counts = {"bambustudio": 0, "orcaslicer": 0}
    skipped = []
    fallbacks = []
    # Order matters: the first source to name a printer provides it.
    sources = [("bambustudio", bambu, ["BBL"])]
    orca_vendors = sorted(p.stem for p in (orca / "resources/profiles").glob("*.json") if p.stem != "blacklist")
    sources.append(("orcaslicer", orca, orca_vendors))
    bambu_vendors = sorted(p.stem for p in (bambu / "resources/profiles").glob("*.json") if p.stem != "blacklist")
    sources.append(("bambustudio", bambu, [v for v in bambu_vendors if v != "BBL"]))
    for source, root, names in sources:
        library = {}
        if (root / "resources/profiles/OrcaFilamentLibrary.json").is_file():
            library = load(root, "OrcaFilamentLibrary")
        for vendor in names:
            presets = load(root, vendor)
            for (kind, name), preset in presets.items():
                if kind != "machine" or str(preset.get("instantiation")) != "true" or name in seen:
                    continue
                problems = []
                try:
                    machine = resolve(presets, library, "machine", name)
                    process = default_of(presets, library, "process", name,
                                         machine.get("default_print_profile"), problems)
                    filament = default_of(presets, library, "filament", name,
                                          machine.get("default_filament_profile"), problems)
                except Missing as error:
                    skipped.append(f"{vendor}: {name}: {error} is missing")
                    continue
                config = {}
                for part in (filament, process, machine):
                    config.update({k: v for k, v in part.items() if k not in META})
                model = first(machine.get("printer_model"))
                model_preset = presets.get(("model", model), {})
                # Some presets write the corners of the bed as one text.
                for key in ("printable_area", "bed_exclude_area"):
                    if isinstance(config.get(key), str):
                        config[key] = config[key].split(",")
                # The plate the printer comes with.
                if model_preset.get("default_bed_type"):
                    config.setdefault("curr_bed_type", model_preset["default_bed_type"])
                seen.add(name)
                counts[source] += 1
                fallbacks.extend(f"{vendor}: {name}: {p}" for p in problems)
                vendors.setdefault(vendor, []).append({
                    "name": name,
                    "source": source,
                    "model": model,
                    "model_id": model_preset.get("model_id", ""),
                    "process": process.get("name", ""),
                    "filament": filament.get("name", ""),
                    "config": config,
                    "keys": list(config),
                })
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(OUT, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        def put(name, value):
            # A fixed time keeps the file the same for the same input.
            info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            text = json.dumps(value, ensure_ascii=False, separators=(",", ":"), sort_keys=True)
            archive.writestr(info, text.encode(), compresslevel=9)

        index = []
        for vendor in sorted(vendors):
            printers = vendors[vendor]
            common = dict(printers[0]["config"])
            for printer in printers[1:]:
                common = {k: v for k, v in common.items() if printer["config"].get(k) == v}
            for printer in printers:
                config = printer.pop("config")
                printer["config"] = {k: v for k, v in config.items() if k not in common or common[k] != v}
                index.append([vendor, printer["name"], printer["model"],
                              first(config.get("nozzle_diameter"))])
            put(f"{vendor}.json", {"common": common,
                                   "printers": [{k: v for k, v in p.items() if k != "keys"} for p in printers]})
        types = option_types(bambu)
        types.update(option_types(orca))
        # A filament may override what the printer says about retraction and
        # the like, under the same name with "filament_" before it.
        used = set()
        for printers in vendors.values():
            for printer in printers:
                used.update(printer["keys"])
        for key in used:
            base = key.removeprefix("filament_")
            if key not in types and base in types:
                types[key] = types[base] if types[base].endswith("s") else types[base] + "s"
        put("types.json", {k: v for k, v in types.items()})
        defaults = option_defaults(bambu)
        defaults.update(option_defaults(orca))
        put("defaults.json", defaults)
        put("index.json", {
            "bambustudio": commit(bambu),
            "orcaslicer": commit(orca),
            "counts": counts,
            "skipped": skipped,
            "printers": index,
        })
    for line in fallbacks:
        print("fallback:", line)
    for line in skipped:
        print("SKIPPED:", line)
    print(f"{sum(counts.values())} printers ({counts}), {len(vendors)} vendors, "
          f"{len(skipped)} skipped, {len(fallbacks)} fallbacks, {OUT.stat().st_size} bytes")


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]).resolve())
