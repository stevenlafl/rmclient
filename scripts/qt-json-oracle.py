#!/usr/bin/env python3
"""Write test vectors for rmclient's QJsonDocument writer (src/content.rs) using PyQt6.

Usage: scripts/qt-json-oracle.py   (writes tests/data/qtjson/; needs python3-pyqt6)
The app links Qt 6.10.3; record the PyQt6 Qt version in the output so a drift shows.
"""
import json
import os
import random

from PyQt6.QtCore import QByteArray, QJsonDocument, QT_VERSION_STR

out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "data", "qtjson")
os.makedirs(out, exist_ok=True)

rng = random.Random(1)
vals = [0.5, 1e-4, 1e-3, 1e-5, 1e6, 1e15, 1e21, 1.7e12, 1700000000123.0, 523.25, 12345678900.0, -2.5e-9, 1e100, 1e-300]
for _ in range(3000):
    k = rng.choice(["int", "ms", "frac", "exp"])
    if k == "int":
        v = float(rng.randrange(1, 10**rng.randrange(1, 18)))
    elif k == "ms":
        v = float(rng.randrange(1_500_000_000, 1_800_000_000) * 10 ** rng.randrange(0, 4))
    elif k == "frac":
        v = rng.randrange(1, 10**6) / 10 ** rng.randrange(1, 12)
    else:
        v = rng.uniform(1, 10) * 10.0 ** rng.randrange(-30, 30)
    vals.append(-v if rng.random() < 0.2 else v)
# Exact ties between two shortest candidates (Qt takes the even digit).
vals += [612980825720966.75, 612980825720966.25, 87916674410941.125, 87916674410941.375, 0.0, -0.0, 2.0**53, 2.0**63, 9.999999999999998e18, 1e19, -1e19, 2.0**64]


def as_json(v):
    """The text QJsonDocument::toJson gives for QJsonValue(double v)."""
    t = bytes(QJsonDocument.fromVariant({"t": v}).toJson(QJsonDocument.JsonFormat.Compact)).decode()
    return t[len('{"t":'):-1]


with open(os.path.join(out, "doubles.tsv"), "w") as f:
    f.write(f"# QJsonValue(double) as QJsonDocument::toJson writes it, Qt {QT_VERSION_STR}; repr(d)\tQt text\n")
    for v in vals:
        f.write(f"{v!r}\t{as_json(v)}\n")

# Whole documents: the input JSON and QJsonDocument::toJson(Indented) of it.
docs = {
    "content": {
        "formatVersion": 2, "fileType": "notebook", "zoomScale": 1.5, "margins": 125, "empty": {}, "list": [],
        "cPages": {"pages": [{"id": "a", "idx": {"timestamp": "1:2", "value": "ba"}}], "uuids": [{"first": "x", "second": 1}]},
        "tags": [{"name": "ü \"q\" \\ \t\n\u0001 /", "timestamp": 1700000000000.0}], "b": True, "n": None, "neg": -3,
    },
    "nested": {"a": [[], [{}], [1, [2.25, "s"]]], "Z": 1, "_": 2, "aa": {"b": {"c": {}}}},
}
for name, d in docs.items():
    with open(os.path.join(out, f"{name}.in.json"), "w") as f:
        json.dump(d, f, ensure_ascii=False)
    with open(os.path.join(out, f"{name}.in.json"), "rb") as f:
        doc = QJsonDocument.fromJson(QByteArray(f.read()))
    with open(os.path.join(out, f"{name}.qt.json"), "wb") as f:
        f.write(bytes(doc.toJson(QJsonDocument.JsonFormat.Indented)))
print("Qt", QT_VERSION_STR, "->", out)
