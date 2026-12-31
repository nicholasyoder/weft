"""Covers what a tools/asset-fetch manifest entry passes on to `engine
import` (ADR-0097, ADR-0102, ADR-0103, ADR-0106)."""

import pathlib
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).parents[1] / "asset-fetch"))
import direct  # noqa: E402
import polyhaven  # noqa: E402


def test_an_entry_asks_for_nothing_by_default():
    assert direct.import_options({"id": "a"}, "/m") == []
    assert direct.import_options({"id": "a", "lod": False}, "/m") == []


def test_every_option_becomes_its_flag():
    entry = {"id": "a", "like": "../store", "lod": True, "max_texture_size": 1024,
             "compress_textures": True, "texture_use": "normal"}
    assert direct.import_options(entry, "/m/src") == [
        "--like", "/m/store", "--lod", "--max-texture-size", "1024",
        "--compress-textures", "--texture-use", "normal",
    ]


@pytest.mark.parametrize("bad", [
    {"max_texture_size": 0}, {"max_texture_size": -1}, {"max_texture_size": "1024"},
    {"max_texture_size": 10.5}, {"max_texture_size": True}, {"lod": "yes"},
    {"compress_textures": 1}, {"texture_use": "colour"},
])
def test_a_bad_value_names_the_asset(bad):
    with pytest.raises(SystemExit, match="asset a: "):
        direct.import_options({"id": "a", **bad}, "/m")


def test_a_poly_haven_texture_is_compressed_as_what_each_map_holds():
    entry = {"id": "rocky_trail", "kind": "texture", "compress_textures": True}
    for key, use in {"Diffuse": "color", "arm": "data", "nor_gl": "normal"}.items():
        path = f"/cache/rocky_trail_{key}_1k.jpg"
        assert polyhaven.compress_options(entry, path) == ["--compress-textures", "--texture-use", use]
        assert polyhaven.compress_options({**entry, "compress_textures": False}, path) == []
    model = {"id": "fir", "kind": "model", "compress_textures": True}
    assert polyhaven.compress_options(model, "/cache/fir.gltf") == ["--compress-textures"]
    for bad in ({"compress_textures": "yes"}, {"kind": "hdri"}):
        with pytest.raises(SystemExit, match="rocky_trail: "):
            polyhaven.compress_options({**entry, **bad}, "/cache/x")


def test_a_like_stores_blobs_reach_the_assets_dir(tmp_path):
    # A mesh that drifted in the import is stored as another; the scene
    # still names the reference's.
    for shard, name in [("ab", "ab01"), ("cd", "cd02")]:
        (tmp_path / "like" / shard).mkdir(parents=True)
        (tmp_path / "like" / shard / name).write_text(name)
    (tmp_path / "assets" / "ab").mkdir(parents=True)
    (tmp_path / "assets" / "ab" / "ab03").write_text("the import's own")
    direct.keep_reference(tmp_path / "like", tmp_path / "assets")
    assert (tmp_path / "assets/ab/ab01").read_text() == "ab01"
    assert (tmp_path / "assets/cd/cd02").read_text() == "cd02"
    assert (tmp_path / "assets/ab/ab03").read_text() == "the import's own"
