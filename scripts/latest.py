"""Writes latest.json, the file every installed app reads: latest.py <version> <folder> <url of that folder>"""
import json, pathlib, sys

version, folder, url = sys.argv[1:]
folder = pathlib.Path(folder)
platforms = {}
for name, keys in {
    f"RM-Server-{version}-Mac.app.tar.gz": ["darwin-aarch64", "darwin-x86_64"],
    f"RM-Server-{version}-Setup.exe": ["windows-x86_64"],
}.items():
    if (folder / name).exists():
        signature = (folder / f"{name}.sig").read_text().strip()
        platforms.update({k: {"signature": signature, "url": f"{url}/{name}"} for k in keys})
(folder / "latest.json").write_text(json.dumps({"version": version, "platforms": platforms}, indent=2))
print(version, *platforms)
