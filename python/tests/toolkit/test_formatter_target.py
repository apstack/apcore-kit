"""The configuration resolver accepts old and current Toolkit formatter paths."""

import json

import pytest

from apcore_kit import toolkit
from apcore_kit.toolkit.formatting import markdown


@pytest.mark.parametrize("package", ["apcore_toolkit", "apcore_kit.toolkit"])
def test_formatters_resolve_through_both_package_names(package):
    assert toolkit.resolve_formatter_target(f"{package}.to_markdown") is toolkit.to_markdown
    assert toolkit.resolve_formatter_target(f"{package}.formatting.markdown.to_markdown") is markdown.to_markdown


def test_formatter_resolver_keeps_regular_dotted_targets_and_errors():
    assert toolkit.resolve_formatter_target("json.dumps") is json.dumps
    with pytest.raises(ValueError, match="dotted"):
        toolkit.resolve_formatter_target("unknown")
    with pytest.raises(ImportError):
        toolkit.resolve_formatter_target("apcore_toolkit_neighbor.to_markdown")
    with pytest.raises(AttributeError):
        toolkit.resolve_formatter_target("apcore_toolkit.unknown")
