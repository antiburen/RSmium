#!/usr/bin/env python3
"""Genera data/locale_info.txt: zonas horarias y calendarios habituales por region, y en que
sentido se lee cada escritura.

Uso: python gen_locale_info.py <cldr> <crate>, con los paquetes cldr-json ya descomprimidos en
<cldr> (CLDR 48.1). Son los datos de `Intl.Locale.prototype.getTimeZones`, `getCalendars` y `getTextInfo`.
"""
import json
import os
import sys

# Nombres de CLDR que en BCP 47 se escriben de otra manera.
CALENDARS = {"gregorian": "gregory", "ethiopic-amete-alem": "ethioaa"}


def load(cldr, name):
    with open(os.path.join(cldr, "core", "supplemental", name), encoding="utf-8") as f:
        return json.load(f)["supplemental"]


def main(cldr, crate):
    zones = {}
    for entry in load(cldr, "windowsZones.json")["windowsZones"]["mapTimezones"]:
        zone = entry["mapZone"]
        region = zone["_territory"]
        if region not in ("001", "ZZ"):
            zones.setdefault(region, set()).update(zone["_type"].split())
    lines = ["tz %s %s" % (r, " ".join(sorted(zones[r]))) for r in sorted(zones)]
    for region, names in sorted(load(cldr, "calendarPreferenceData.json")["calendarPreferenceData"].items()):
        lines.append("ca %s %s" % (region, " ".join(CALENDARS.get(n, n) for n in names)))
    with open(os.path.join(cldr, "core", "scriptMetadata.json"), encoding="utf-8") as f:
        scripts = json.load(f)["scriptMetadata"]
    for kind, value in (("ltr", "NO"), ("rtl", "YES")):
        lines.append("%s %s" % (kind, " ".join(sorted(k for k, v in scripts.items() if v.get("rtl") == value))))
    with open(os.path.join(crate, "data", "locale_info.txt"), "w", encoding="ascii", newline="\n") as f:
        f.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main(*sys.argv[1:3])
