"""Covers generate_figure.py: the committed fixture is what it writes, and
the seam and weights the tests rely on are really there."""

import json
import pathlib
import struct

import generate_figure

FIXTURE = pathlib.Path(__file__).parents[2] / "crates/engine-assets/tests/fixtures/figure.glb"


def chunks(glb):
    size = struct.unpack_from("<I", glb, 12)[0]
    return json.loads(glb[20 : 20 + size]), glb[28 + size :]


def test_the_fixture_is_the_generators():
    made, committed = generate_figure.figure(), FIXTURE.read_bytes()
    # The meshes, to a float's last bits (another libm) and leaving out
    # the images (another zlib).
    (a, a_bin), (b, b_bin) = chunks(made), chunks(committed)
    assert [m["name"] for m in a["meshes"]] == [m["name"] for m in b["meshes"]]
    end = a["bufferViews"][a["images"][0]["bufferView"]]["byteOffset"]
    assert end == b["bufferViews"][b["images"][0]["bufferView"]]["byteOffset"]
    for accessor in a["accessors"]:
        if accessor["componentType"] != 5126:
            continue
        view = a["bufferViews"][accessor["bufferView"]]
        count, start = view["byteLength"] // 4, view["byteOffset"]
        ours = struct.unpack_from(f"<{count}f", a_bin, start)
        theirs = struct.unpack_from(f"<{count}f", b_bin, start)
        assert all(abs(x - y) < 1e-6 for x, y in zip(ours, theirs))


def test_the_head_starts_on_the_bodys_last_ring():
    body, head = generate_figure.body(), generate_figure.head()
    ring = generate_figure.SEGMENTS + 1
    assert body["p"][-ring:] == head["p"][:ring]
    assert body["w"][-ring:] == head["w"][:ring]


def test_weights_sum_to_one():
    for mesh in (generate_figure.body(), generate_figure.head(), generate_figure.hair()):
        assert all(abs(sum(w) - 1) < 1e-9 for w in mesh["w"])
