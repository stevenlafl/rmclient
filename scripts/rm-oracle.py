#!/usr/bin/env python3
"""Dump rmscene's reading of each .rm fixture as JSON, as an independent check on rmclient's
own reader (src/lines.rs, tests in that file compare against these dumps).

rmscene is only an oracle here: nothing in rmclient is built from it. Writes
tests/data/rm/<name>.oracle.json next to each fixture. Rerun after adding a fixture:

    scripts/rm-oracle.py            # RMSCENE defaults to /media/Data3/Packages/rmscene

Needs Python 3.10+ with `packaging`, and a clone of github.com/ricklupton/rmscene (d7d86ca).
"""
import json
import os
import sys
from pathlib import Path

RMSCENE = Path(os.environ.get("RMSCENE", "/media/Data3/Packages/rmscene"))
sys.path.insert(0, str(RMSCENE / "src"))

from rmscene import scene_stream as ss  # noqa: E402
from rmscene import scene_items as si  # noqa: E402
from rmscene.tagged_block_common import CrdtId  # noqa: E402

HERE = Path(__file__).resolve().parent.parent / "tests" / "data" / "rm"


def cid(x):
    return None if x is None else f"{x.part1}:{x.part2}"


def lww(v, f=lambda x: x):
    return None if v is None else [cid(v.timestamp), f(v.value)]


def point(p):
    return [p.x, p.y, p.speed, p.direction, p.width, p.pressure]


def item_value(v):
    if isinstance(v, si.Line):
        return {"line": {
            "tool": int(v.tool), "color": int(v.color),
            "thickness": v.thickness_scale, "start": v.starting_length,
            "n": len(v.points),
            "first": point(v.points[0]) if v.points else None,
            "last": point(v.points[-1]) if v.points else None,
            "move_id": cid(v.move_id),
        }}
    if isinstance(v, si.Group):
        return {"group": cid(v.node_id)}
    if isinstance(v, CrdtId):  # a group item's value is the node id
        return {"group": cid(v)}
    if isinstance(v, si.GlyphRange):
        return {"glyph": {
            "start": v.start, "length": v.length, "color": int(v.color),
            "text": v.text, "rects": [[r.x, r.y, r.w, r.h] for r in v.rectangles],
        }}
    return None


def block(b):
    if isinstance(b, ss.AuthorIdsBlock):
        return {"kind": "authors", "authors": {str(k): str(u) for k, u in b.author_uuids.items()}}
    if isinstance(b, ss.MigrationInfoBlock):
        return {"kind": "conversion", "id": cid(b.migration_id), "is_device": b.is_device}
    if isinstance(b, ss.PageInfoBlock):
        return {"kind": "pagestats", "stats": [b.loads_count, b.merges_count, b.text_chars_count,
                                              b.text_lines_count, b.type_folio_use_count]}
    if isinstance(b, ss.SceneInfo):
        return {"kind": "sceneinfo", "current_layer": lww(b.current_layer, cid),
                "background_visible": lww(b.background_visible),
                "root_document_visible": lww(b.root_document_visible),
                "paper_size": list(b.paper_size) if b.paper_size else None}
    if isinstance(b, ss.SceneTreeBlock):
        return {"kind": "treemove", "tree": cid(b.tree_id), "node": cid(b.node_id),
                "is_update": b.is_update, "parent": cid(b.parent_id)}
    if isinstance(b, ss.TreeNodeBlock):
        g = b.group
        return {"kind": "treenode", "id": cid(g.node_id), "label": lww(g.label),
                "visible": lww(g.visible), "anchor_id": lww(g.anchor_id, cid),
                "anchor_type": lww(g.anchor_type), "anchor_threshold": lww(g.anchor_threshold),
                "anchor_origin_x": lww(g.anchor_origin_x)}
    if isinstance(b, ss.SceneTextItemBlock):
        return {"kind": "raw", "tag": 6}
    if isinstance(b, ss.SceneItemBlock):
        it = b.item
        return {"kind": "item", "tag": b.BLOCK_TYPE, "parent": cid(b.parent_id),
                "id": cid(it.item_id), "left": cid(it.left_id), "right": cid(it.right_id),
                "deleted": it.deleted_length, "value": item_value(it.value)}
    if isinstance(b, ss.RootTextBlock):
        t = b.value
        return {"kind": "roottext", "id": cid(b.block_id), "pos": [t.pos_x, t.pos_y],
                "width": t.width,
                "items": [[cid(i.item_id), cid(i.left_id), cid(i.right_id), i.deleted_length,
                           i.value] for i in t.items.sequence_items()],
                "styles": {cid(k): [cid(v.timestamp), int(v.value)] for k, v in t.styles.items()}}
    return {"kind": "other", "type": type(b).__name__}


def main():
    for f in sorted(HERE.glob("*.rm")):
        with f.open("rb") as fh:
            blocks = [block(b) for b in ss.read_blocks(fh)]
        out = f.with_suffix(".oracle.json")
        out.write_text(json.dumps(blocks, indent=1) + "\n")
        print(out.name, len(blocks))


if __name__ == "__main__":
    main()
