#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause
"""Writes the catalog of the Danphe App Store from the packages of one suite.

Every application whose desktop entry has X-Danphe-Store=true is listed with
its name, summary, description, category, icon and sizes. The catalog sits
next to the package indexes, so the suite's signed Release covers it, and
APT on each computer downloads it with the package lists.

    store-catalog.py [--screenshots DESKTOP] POOL CATALOG.json

With --screenshots, each application's PNG screenshots, from the screenshots
folder of its project in DESKTOP (the folder that holds packaging/), are
copied next to the catalog under screenshots/<package>/, and the catalog
gives each one's SHA-256, which the store checks before showing it.
"""

import base64
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile

STORE_KEY = "X-Danphe-Store"
DEVELOPER = "Chaulagain OS"
WEBSITE = "https://github.com/c-bibek/chaulagain-os"

# The freedesktop main categories, as the store groups applications.
MAIN_CATEGORIES = {
    "AudioVideo": "AudioVideo", "Audio": "AudioVideo", "Video": "AudioVideo",
    "Development": "Development", "Education": "Education", "Game": "Game",
    "Graphics": "Graphics", "Network": "Network", "Office": "Office",
    "Science": "Science", "Settings": "Settings", "System": "System",
    "Utility": "Utility",
}

PNG_SIGNATURE = bytes([0x89]) + b"PNG\r\n" + bytes([0x1A]) + b"\n"

# Icon themes searched after the application's own package, best first.
THEMES = ["Danphe", "hicolor"]


def control_field(deb, field):
    return subprocess.run(["dpkg-deb", "-f", deb, field], check=True,
                          capture_output=True, text=True).stdout.rstrip("\n")


def parse_description(text):
    """A Debian Description: the synopsis, and the extended description as
    paragraphs separated by a blank line."""
    lines = text.split("\n")
    synopsis = lines[0].strip()
    paragraphs, current = [], []
    for line in lines[1:]:
        line = line[1:] if line.startswith(" ") else line
        if line.strip() == ".":
            if current:
                paragraphs.append(" ".join(current))
            current = []
        else:
            current.append(line.strip())
    if current:
        paragraphs.append(" ".join(current))
    return synopsis, "\n\n".join(p for p in paragraphs if p)


def parse_desktop_entry(path):
    """The keys of the [Desktop Entry] group, localized ones included."""
    entry, group = {}, None
    with open(path, encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("[") and line.endswith("]"):
                group = line[1:-1]
                continue
            if group != "Desktop Entry" or "=" not in line:
                continue
            key, value = line.split("=", 1)
            entry[key.strip()] = value.strip()
    return entry


def resolve(root, path):
    """The file at `path` inside the unpacked package at `root`, following
    symbolic links as the installed system would; None when it isn't there."""
    for _ in range(16):
        if not os.path.lexists(path):
            return None
        if not os.path.islink(path):
            return path if os.path.isfile(path) else None
        target = os.readlink(path)
        if os.path.isabs(target):
            path = os.path.join(root, target.lstrip("/"))
        else:
            path = os.path.normpath(os.path.join(os.path.dirname(path), target))
        if not os.path.abspath(path).startswith(os.path.abspath(root) + os.sep):
            return None
    return None


def icon_candidates(root):
    """name -> [(rank, path)] for the application icons in one unpacked
    package; a lower rank is better."""
    found = {}
    icons = os.path.join(root, "usr/share/icons")
    if os.path.isdir(icons):
        for theme in os.listdir(icons):
            theme_rank = THEMES.index(theme) if theme in THEMES else len(THEMES)
            for dirpath, _, files in os.walk(os.path.join(icons, theme)):
                parts = os.path.relpath(dirpath, icons).split(os.sep)
                if "apps" not in parts:
                    continue
                size = next((p for p in parts if p == "scalable" or p.split("x")[0].isdigit()), "0")
                for name in files:
                    stem, ext = os.path.splitext(name)
                    if ext not in (".svg", ".png") or stem.endswith("-symbolic"):
                        continue
                    if ext == ".svg":
                        quality = 0 if size == "scalable" else 1
                    else:
                        pixels = size.split("x")[0]
                        quality = 2 + max(0, 512 - (int(pixels) if pixels.isdigit() else 0))
                    found.setdefault(stem, []).append(((theme_rank, quality), os.path.join(dirpath, name)))
    pixmaps = os.path.join(root, "usr/share/pixmaps")
    if os.path.isdir(pixmaps):
        for name in os.listdir(pixmaps):
            stem, ext = os.path.splitext(name)
            if ext in (".svg", ".png"):
                found.setdefault(stem, []).append(((len(THEMES) + 1, 0 if ext == ".svg" else 600), os.path.join(pixmaps, name)))
    return found


def icon_data(candidates, own_root, name):
    """The icon `name` as {"format", "data"}, from the application's own
    package first, then from any other package of the suite."""
    best = None
    for root, icons in candidates.items():
        for rank, path in icons.get(name, []):
            key = (0 if root == own_root else 1, rank)
            real = resolve(root, path)
            if real and (best is None or key < best[0]):
                best = (key, real)
    if best is None:
        return None
    path = best[1]
    with open(path, "rb") as f:
        data = f.read()
    if path.endswith(".svg"):
        return {"format": "svg", "data": data.decode("utf-8")}
    return {"format": "png", "data": base64.b64encode(data).decode("ascii")}


def projects_of_packages(desktop):
    """package -> project folder, from the control files under packaging/."""
    result = {}
    packaging = os.path.join(desktop, "packaging", "debian")
    for project in sorted(os.listdir(packaging)):
        control = os.path.join(packaging, project, "debian", "control")
        if not os.path.isfile(control):
            continue
        with open(control, encoding="utf-8") as f:
            for line in f:
                if line.startswith("Package:"):
                    result[line.split(":", 1)[1].strip()] = project
    return result


def png_size(path):
    with open(path, "rb") as f:
        head = f.read(24)
    if head[:8] != PNG_SIGNATURE or head[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", head[16:24])


def publish_screenshots(desktop, project, package, catalog_dir):
    """Copies the project's PNG screenshots next to the catalog and lists
    them, with their SHA-256, as the catalog gives them."""
    folder = os.path.join(desktop, project, "screenshots")
    if not os.path.isdir(folder):
        return []
    shots = []
    for name in sorted(os.listdir(folder)):
        source = os.path.join(folder, name)
        size = png_size(source) if name.lower().endswith(".png") else None
        if not size:
            continue
        relative = f"screenshots/{package}/{len(shots) + 1}.png"
        target = os.path.join(catalog_dir, relative)
        os.makedirs(os.path.dirname(target), exist_ok=True)
        shutil.copyfile(source, target)
        with open(target, "rb") as f:
            digest = hashlib.sha256(f.read()).hexdigest()
        shots.append({"url": relative, "sha256": digest, "width": size[0], "height": size[1]})
    return shots


def newer(a, b):
    """Whether version a is newer than b, as dpkg orders versions."""
    return subprocess.run(["dpkg", "--compare-versions", a, "gt", b]).returncode == 0


def main():
    args = sys.argv[1:]
    desktop = None
    if args[:1] == ["--screenshots"] and len(args) >= 2:
        desktop, args = args[1], args[2:]
    if len(args) != 2:
        sys.exit("Usage: store-catalog.py [--screenshots DESKTOP] POOL CATALOG.json")
    pool, output = args
    projects = projects_of_packages(desktop) if desktop else {}
    catalog_dir = os.path.dirname(os.path.abspath(output))
    shutil.rmtree(os.path.join(catalog_dir, "screenshots"), ignore_errors=True)

    debs = sorted(os.path.join(d, f) for d, _, files in os.walk(pool)
                  for f in files if f.endswith(".deb") and "-dbgsym_" not in f)
    with tempfile.TemporaryDirectory() as tmp:
        roots = {}
        for i, deb in enumerate(debs):
            root = os.path.join(tmp, str(i))
            subprocess.run(["dpkg-deb", "-x", deb, root], check=True)
            roots[deb] = root
        candidates = {root: icon_candidates(root) for root in roots.values()}

        apps = []
        for deb, root in roots.items():
            applications = os.path.join(root, "usr/share/applications")
            if not os.path.isdir(applications):
                continue
            for name in sorted(os.listdir(applications)):
                if not name.endswith(".desktop"):
                    continue
                path = resolve(root, os.path.join(applications, name))
                if not path:
                    continue
                entry = parse_desktop_entry(path)
                if entry.get(STORE_KEY, "").lower() != "true":
                    continue
                package = control_field(deb, "Package")
                synopsis, extended = parse_description(control_field(deb, "Description"))
                categories = [c for c in entry.get("Categories", "").split(";") if c]
                category = next((MAIN_CATEGORIES[c] for c in categories if c in MAIN_CATEGORIES), "Utility")
                # A comment that only repeats the brand says nothing; the
                # package's synopsis does better then.
                comment = entry.get("Comment", "")
                from_comment = bool(comment) and not comment.startswith("Danphe ")
                # Debian synopses start in lower case; the store shows a sentence.
                summary = comment if from_comment else synopsis[:1].upper() + synopsis[1:]
                app = {
                    "package": package,
                    "version": control_field(deb, "Version"),
                    "name": entry.get("Name", package),
                    "summary": summary,
                    "description": extended or summary,
                    "category": category,
                    "desktopId": name,
                    "downloadSize": os.path.getsize(deb),
                    "installedSize": int(control_field(deb, "Installed-Size") or 0) * 1024,
                    "developer": DEVELOPER,
                    "website": WEBSITE,
                }
                icon = icon_data(candidates, root, entry.get("Icon", ""))
                if icon:
                    app["icon"] = icon
                translations = {}
                for key, value in entry.items():
                    match = re.fullmatch(r"(Name|Comment)\[([^\]]+)\]", key)
                    if match and (match.group(1) == "Name" or from_comment):
                        field = "name" if match.group(1) == "Name" else "summary"
                        translations.setdefault(match.group(2), {})[field] = value
                if translations:
                    app["translations"] = dict(sorted(translations.items()))
                apps.append(app)

    # One entry per application: the newest version when a pool holds several.
    newest = {}
    for app in apps:
        key = (app["package"], app["desktopId"])
        if key not in newest or newer(app["version"], newest[key]["version"]):
            newest[key] = app
    apps = sorted(newest.values(), key=lambda a: (a["name"].casefold(), a["package"]))
    for app in apps:
        if app["package"] in projects:
            shots = publish_screenshots(desktop, projects[app["package"]], app["package"], catalog_dir)
            if shots:
                app["screenshots"] = shots
    os.makedirs(catalog_dir, exist_ok=True)
    with open(output, "w", encoding="utf-8") as f:
        json.dump({"version": 1, "apps": apps}, f, ensure_ascii=False, separators=(",", ":"))
        f.write("\n")
    missing = [a["package"] for a in apps if "icon" not in a]
    shots = sum(len(a.get("screenshots", [])) for a in apps)
    print(f"store catalog: {len(apps)} apps, {shots} screenshots"
          + (f", no icon for {', '.join(missing)}" if missing else ""))


if __name__ == "__main__":
    main()
