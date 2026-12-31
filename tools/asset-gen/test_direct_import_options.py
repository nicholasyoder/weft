"""Covers what a tools/asset-fetch/direct.py manifest entry passes on to
`engine import` (ADR-0097, ADR-0102, ADR-0103)."""

import pathlib
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).parents[1] / "asset-fetch"))
import direct  # noqa: E402


def test_an_entry_asks_for_nothing_by_default():
    assert direct.import_options({"id": "a"}, "/m") == []
    assert direct.import_options({"id": "a", "lod": False}, "/m") == []


def test_every_option_becomes_its_flag():
    entry = {"id": "a", "like": "../store", "lod": True, "max_texture_size": 1024}
    assert direct.import_options(entry, "/m/src") == [
        "--like", "/m/store", "--lod", "--max-texture-size", "1024",
    ]


@pytest.mark.parametrize("bad", [
    {"max_texture_size": 0}, {"max_texture_size": -1}, {"max_texture_size": "1024"},
    {"max_texture_size": 10.5}, {"max_texture_size": True}, {"lod": "yes"},
])
def test_a_bad_value_names_the_asset(bad):
    with pytest.raises(SystemExit, match="asset a: "):
        direct.import_options({"id": "a", **bad}, "/m")
