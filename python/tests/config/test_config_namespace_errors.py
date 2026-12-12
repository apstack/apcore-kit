"""Namespace registration error contracts."""

import pytest

from apcore.errors import ErrorCodes
from apcore_kit.config.errors import ConfigNamespaceDuplicateError, ConfigNamespaceReservedError
from apcore_kit.config.config import Config, _GLOBAL_NS_REGISTRY, _GLOBAL_NS_REGISTRY_LOCK


def _cleanup_namespace(name: str) -> None:
    """Remove a namespace from the global registry — used in test teardowns."""
    with _GLOBAL_NS_REGISTRY_LOCK:
        _GLOBAL_NS_REGISTRY.pop(name, None)


# ===========================================================================
# Config.register_namespace — error contracts
# ===========================================================================


class TestConfigRegisterNamespaceErrors:
    """Contract tests for Config.register_namespace error codes."""

    def test_config_register_namespace_error_reserved_apcore(self) -> None:
        """Tests config.register_namespace.error.CONFIG_NAMESPACE_RESERVED

        The name 'apcore' is a reserved namespace. Attempting to register it
        must raise ConfigNamespaceReservedError with code CONFIG_NAMESPACE_RESERVED.
        """
        with pytest.raises(ConfigNamespaceReservedError) as exc_info:
            Config.register_namespace("apcore")
        assert exc_info.value.code == "CONFIG_NAMESPACE_RESERVED"

    def test_config_register_namespace_error_duplicate(self) -> None:
        """Tests config.register_namespace.error.CONFIG_NAMESPACE_DUPLICATE

        Registering the same namespace name twice must raise
        ConfigNamespaceDuplicateError with code CONFIG_NAMESPACE_DUPLICATE.
        """
        ns_name = "test_spec_dup_ns_unique_xyzzy"
        _cleanup_namespace(ns_name)
        try:
            Config.register_namespace(ns_name)
            with pytest.raises(ConfigNamespaceDuplicateError) as exc_info:
                Config.register_namespace(ns_name)
            assert exc_info.value.code == "CONFIG_NAMESPACE_DUPLICATE"
        finally:
            _cleanup_namespace(ns_name)
