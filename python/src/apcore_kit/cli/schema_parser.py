"""Schema Parser — JSON Schema to Click options mapping (FE-02)."""

from __future__ import annotations

import json
import logging
import math
from copy import deepcopy
from pathlib import Path
from typing import Any, NoReturn

import click
from click.core import ParameterSource

from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.input_limits import DEFAULT_INPUT_LIMIT, read_input_text
from apcore_kit.cli.module_errors import InvalidCliInputError
from apcore_kit.cli.security.sandbox import SchemaValidationError

logger = logging.getLogger("apcore_kit.cli.schema_parser")

# Sentinel for boolean flag marker
_BOOLEAN_FLAG = object()
_JSON_CONTAINER_TYPES = {"object", "array"}
_POSITIONAL_TYPES = {"string", "integer", "number"}
_SCALAR_ITEM_TYPES = _POSITIONAL_TYPES | {"boolean"}


class _SensitivePath(click.Path):
    """Keep Click's path checks without exposing filenames in diagnostics."""

    def fail(
        self, message: str, param: click.Parameter | None = None, ctx: click.Context | None = None
    ) -> NoReturn:
        raise click.BadParameter("Invalid path.", ctx=ctx, param=param) from None


class _SensitiveChoice(click.ParamType):
    name = "choice"

    def __init__(self, values: list[str]) -> None:
        self._values = frozenset(values)

    def convert(self, value: Any, param: click.Parameter | None, ctx: click.Context | None) -> str:
        if value not in self._values:
            self.fail("Invalid choice.", param, ctx)
        return str(value)


class _SensitiveIntParamType(click.ParamType):
    name = "integer"

    def convert(self, value: Any, param: click.Parameter | None, ctx: click.Context | None) -> Any:
        if isinstance(value, int) and not isinstance(value, bool):
            return value
        try:
            return int(value)
        except (TypeError, ValueError):
            self.fail("Invalid integer value.", param, ctx)


class _SensitiveFloatParamType(click.ParamType):
    name = "float"

    def convert(self, value: Any, param: click.Parameter | None, ctx: click.Context | None) -> Any:
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return float(value)
        try:
            return float(value)
        except (TypeError, ValueError):
            self.fail("Invalid number value.", param, ctx)


_SENSITIVE_INT = _SensitiveIntParamType()
_SENSITIVE_FLOAT = _SensitiveFloatParamType()

# Property names that collide with built-in CLI options — schema_to_click_options
# rejects these early so the error surfaces at schema-parse time, not at invocation.
RESERVED_PROPERTY_NAMES: frozenset[str] = frozenset(
    {
        "format",
        "input",
        "yes",
        "large_input",
        "max_input_bytes",
        "max-input-bytes",
        "fields",
        "sandbox",
        "all_options",
        "dry_run",
        "trace",
        "stream",
        "strict_stream",
        "strategy",
        "approval_timeout",
        "approval_token",
    }
)


def _resolve_type_from_any_of(prop_schema: dict) -> str | None:
    """Extract the dominant non-null type from an anyOf schema.

    Pydantic v2 emits Optional[X] as {"anyOf": [<X-schema>, {"type": "null"}]}.
    We pick the first non-null branch and return its type string so the caller
    can avoid a "no type" warning for what is effectively a typed optional field.
    $ref entries (nested models) are treated as "object".
    """
    branches = [b for b in prop_schema.get("anyOf", []) if b.get("type") != "null"]
    if not branches:
        return None
    first = branches[0]
    branch_type = first.get("type")
    if isinstance(branch_type, str):
        return branch_type
    if isinstance(branch_type, list):
        # JSON Schema list-form type (e.g. ["string", "null"]): first non-null string.
        return next((t for t in branch_type if isinstance(t, str) and t != "null"), None)
    if "$ref" in first:  # nested model
        return "object"
    return None


def _map_type(prop_name: str, prop_schema: dict) -> Any:
    """Map JSON Schema type to Click parameter type."""
    schema_type = prop_schema.get("type")

    # JSON Schema allows a list-form type (e.g. ["string", "null"]). Reduce it to
    # the first non-null string so it maps cleanly and never reaches the
    # (hashable-key) type_map lookup below as an unhashable list.
    if isinstance(schema_type, list):
        schema_type = next((t for t in schema_type if isinstance(t, str) and t != "null"), None)

    # Pydantic v2 generates Optional[X] as {"anyOf": [<X-schema>, {"type": "null"}]}
    # rather than {"type": "X"}.  Resolve the dominant branch so we don't fall
    # through to the "no type specified" warning for every optional field.
    if schema_type is None and "anyOf" in prop_schema:
        schema_type = _resolve_type_from_any_of(prop_schema)

    # Check file convention
    if schema_type == "string" and (prop_name.endswith("_file") or prop_schema.get("x-cli-file") is True):
        path_type = _SensitivePath if prop_schema.get("x-sensitive") is True else click.Path
        return path_type(exists=True)

    type_map = {
        "string": click.STRING,
        "integer": click.INT,
        "number": click.FLOAT,
        "boolean": _BOOLEAN_FLAG,
        "object": click.STRING,
        "array": click.STRING,
    }

    if schema_type is None:
        logger.warning(
            "No type specified for property '%s', defaulting to string.",
            prop_name,
        )
        return click.STRING

    result = type_map.get(schema_type)
    if result is None:
        logger.warning(
            "Unknown schema type '%s' for property '%s', defaulting to string.",
            schema_type,
            prop_name,
        )
        return click.STRING

    return result


def _is_structured_option(prop_schema: dict[str, Any]) -> bool:
    """Detect a container-shaped option while keeping mixed scalar unions as text."""
    schema_type = prop_schema.get("type")
    if isinstance(schema_type, str):
        return schema_type in _JSON_CONTAINER_TYPES
    if isinstance(schema_type, list):
        types = {value for value in schema_type if isinstance(value, str) and value != "null"}
        return bool(types) and types <= _JSON_CONTAINER_TYPES
    branches = [
        branch for branch in prop_schema.get("anyOf", []) if isinstance(branch, dict) and branch.get("type") != "null"
    ]
    return bool(branches) and all(_is_structured_option(branch) for branch in branches)


def _extract_help(prop_schema: dict, max_length: int = 1000) -> str | None:
    """Extract help text from schema property, preferring x-llm-description."""
    text = prop_schema.get("x-llm-description")
    if not text:
        text = prop_schema.get("description")
    if not text:
        return None
    if max_length > 0 and len(text) > max_length:
        return text[: max_length - 3] + "..."
    return text


def schema_to_click_options(schema: dict, max_help_length: int = 1000) -> list[click.Option]:
    """Convert JSON Schema properties to a list of Click options."""
    properties = schema.get("properties", {})
    required_list = schema.get("required", [])
    options: list[click.Option] = []
    flag_names: dict[str, str] = {}

    # Warn about required properties not found in properties
    for req_name in required_list:
        if req_name not in properties:
            logger.warning(
                "Required property '%s' not found in properties, skipping.",
                req_name,
            )

    for prop_name, prop_schema in properties.items():
        if prop_name.replace("-", "_") in RESERVED_PROPERTY_NAMES:
            # Cross-SDK parity: align with neighbour flag-collision behaviour
            # (sys.exit(48)) and TS / Rust schema_parser. Audit D11-NEW-005
            # (2026-05-08). Spec: docs/features/schema-parser.md Contract:
            # schema_to_click_options Errors.
            click.echo(
                f"Error: Schema property '{prop_name}' is reserved and "
                "conflicts with a built-in CLI option. Rename the property.",
                err=True,
            )
            exit_with(48)

        flag_name = "--" + prop_name.replace("_", "-")

        # Collision detection
        if flag_name in flag_names:
            click.echo(
                f"Error: Flag name collision: properties '{prop_name}' and "
                f"'{flag_names[flag_name]}' both map to '{flag_name}'.",
                err=True,
            )
            exit_with(48)

        flag_names[flag_name] = prop_name

        click_type = _map_type(prop_name, prop_schema)

        # Cross-SDK parity (D11-005): Rust schema_parser.rs:272 also registers
        # the auto-synthesized ``--no-<flag>`` form into the collision map for
        # boolean properties, so a schema pairing a boolean ``force`` with a
        # non-boolean ``no_force`` is rejected at parse time. Without this,
        # the second property silently shadows the negation flag.
        if click_type is _BOOLEAN_FLAG:
            flag_base = prop_name.replace("_", "-")
            no_flag = f"--no-{flag_base}"
            if no_flag in flag_names:
                click.echo(
                    f"Error: Flag name collision: boolean property '{prop_name}' "
                    f"auto-generates '{no_flag}' which is already used by property "
                    f"'{flag_names[no_flag]}'.",
                    err=True,
                )
                exit_with(48)
            flag_names[no_flag] = prop_name
        is_required = prop_name in required_list
        is_sensitive = prop_schema.get("x-sensitive") is True
        _help_base = _extract_help(prop_schema, max_length=max_help_length)
        # Append [required] to help text for user clarity; do NOT set required=True
        # at the Click level because that would block --input - (STDIN) from working.
        # Schema-level required validation happens in the callback via jsonschema.validate().
        help_text = ((_help_base + " ") if _help_base else "") + "[required]" if is_required else _help_base
        default = prop_schema.get("default", None)

        if click_type is _BOOLEAN_FLAG:
            # Boolean flag pair
            flag_base = prop_name.replace("_", "-")
            option = click.Option(
                [f"--{flag_base}/--no-{flag_base}"],
                default=default,
                help=help_text,
                show_default="default" in prop_schema,
            )
        elif _is_structured_option(prop_schema):
            # Keep native schema defaults intact and let the module callback
            # decode user input via its existing schema error/exit handling.
            item = prop_schema.get("items")
            item_type = item.get("type") if prop_schema.get("type") == "array" and isinstance(item, dict) else None
            repeated = isinstance(item_type, str) and item_type in _SCALAR_ITEM_TYPES
            allow_file = prop_schema.get("type") == "object"
            metavar = "VALUE|JSON" if repeated else "JSON|@FILE" if allow_file else "JSON"
            option = click.Option(
                [flag_name],
                type=click.UNPROCESSED,
                metavar=metavar,
                multiple=repeated,
                default=None if repeated else default,
                help=help_text,
            )
            option._structured_default = default
            option._item_type = item_type if repeated else None
            option._allow_file = allow_file
        elif "enum" in prop_schema and click_type is not _BOOLEAN_FLAG:
            enum_values = prop_schema["enum"]
            if not enum_values:
                logger.warning(
                    "Empty enum for property '%s', no values allowed.",
                    prop_name,
                )
                option = click.Option(
                    [flag_name],
                    type=click.STRING,
                    required=False,
                    default=default,
                    help=help_text,
                )
            else:
                string_values = [str(v) for v in enum_values]
                enum_type: click.ParamType = _SensitiveChoice(string_values) if is_sensitive else click.Choice(string_values)
                option = click.Option(
                    [flag_name],
                    type=enum_type,
                    required=False,
                    default=str(default) if default is not None else None,
                    help=help_text,
                )
                # Store original enum members by CLI string key for source-aware reconversion
                option._enum_original_types = {str(v): type(v) for v in enum_values}
                members_by_str: dict[str, list[Any]] = {}
                for v in enum_values:
                    members_by_str.setdefault(str(v), []).append(v)
                option._enum_members = members_by_str
        else:
            effective_type = click_type
            if is_sensitive and click_type is click.INT:
                effective_type = _SENSITIVE_INT
            elif is_sensitive and click_type is click.FLOAT:
                effective_type = _SENSITIVE_FLOAT
            option = click.Option(
                [flag_name],
                type=effective_type,
                required=False,
                default=default,
                help=help_text,
            )

        # Click normalizes dashes and case. The executor needs the original JSON key.
        option.name = prop_name
        options.append(option)

    return options


def build_positionals(schema: dict, options: list[click.Option]) -> list[tuple[click.Argument, click.Option]]:
    """Bind opted-in scalar properties to contiguous, optional arguments."""
    by_flag = {option.opts[0]: option for option in options}
    names = {option.name for option in options}
    indexed: dict[int, tuple[click.Argument, click.Option]] = {}
    for property_name, prop_schema in schema.get("properties", {}).items():
        if "x-cli-positional" not in prop_schema:
            continue
        index = prop_schema["x-cli-positional"]
        if type(index) is not int or index < 1 or index in indexed:
            raise ValueError("x-cli-positional indices must be unique positive integers.")
        prop_type = prop_schema.get("type")
        if not isinstance(prop_type, str) or prop_type not in _POSITIONAL_TYPES:
            raise ValueError(f"x-cli-positional is only supported on scalar property '{property_name}'.")
        flag_name = property_name.replace("_", "-")
        option = by_flag[f"--{flag_name}"]
        name = f"_apcore_positional_{index}"
        while name in names:
            name = f"_{name}"
        argument = click.Argument([name], required=False, type=option.type, metavar=f"[{flag_name}]")
        indexed[index] = argument, option
    if sorted(indexed) != list(range(1, len(indexed) + 1)):
        raise ValueError("x-cli-positional indices must be consecutive starting at 1.")
    return [indexed[index] for index in sorted(indexed)]


def extract_scalar_defaults(
    values: dict[str, Any], options: list[click.Option], schema: dict[str, Any]
) -> dict[str, Any]:
    """Keep Click's implicit False out of module input and let JSON override defaults."""
    context = click.get_current_context()
    defaults = {}
    for option in options:
        name = option.name
        if name is None or option.type is click.UNPROCESSED:
            continue
        source = context.get_parameter_source(name)
        if source in (ParameterSource.DEFAULT, ParameterSource.DEFAULT_MAP):
            value = values.pop(name, None)
            if source == ParameterSource.DEFAULT_MAP:
                defaults[name] = value
            elif "default" in schema.get("properties", {}).get(name, {}):
                defaults[name] = deepcopy(schema["properties"][name]["default"])
    return defaults


def merge_positionals(values: dict[str, Any], positionals: list[tuple[click.Argument, click.Option]]) -> None:
    context = click.get_current_context()
    for argument, option in positionals:
        value = values.pop(argument.name, None)
        if value is None:
            continue
        if context.get_parameter_source(option.name) == ParameterSource.COMMANDLINE:
            raise SchemaValidationError(f"Provide '{option.opts[0]}' either as a flag or a positional argument.")
        values[option.name] = value


def _reject_json_constant(constant: str) -> NoReturn:
    raise ValueError(f"Invalid JSON constant: {constant}")


def extract_structured_flags(
    values: dict[str, Any], options: list[click.Option], input_limit: int | None = DEFAULT_INPUT_LIMIT
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Pop structured options and return their decoded values and native defaults."""
    context = click.get_current_context(silent=True)
    explicit: dict[str, Any] = {}
    defaults: dict[str, Any] = {}
    for option in options:
        name = option.name
        if option.type is not click.UNPROCESSED or name is None:
            continue
        value = values.pop(name, None)
        source = context.get_parameter_source(name) if context is not None else None
        if source == ParameterSource.DEFAULT:
            value = getattr(option, "_structured_default", value)
            if value is not None:
                defaults[name] = deepcopy(value)
            continue
        if value is None:
            continue
        if source == ParameterSource.DEFAULT_MAP:
            if getattr(option, "_item_type", None) and isinstance(value, tuple):
                value = list(value)
            defaults[name] = deepcopy(value)
            continue
        try:
            item_type = getattr(option, "_item_type", None)
            if item_type and isinstance(value, tuple):
                if len(value) == 1 and value[0].lstrip().startswith("["):
                    explicit[name] = json.loads(value[0], parse_constant=_reject_json_constant)
                else:
                    explicit[name] = [_parse_scalar_item(item, item_type) for item in value]
                continue
            if isinstance(value, str) and getattr(option, "_allow_file", False) and value.startswith("@"):
                path = str(Path(value[1:]).absolute())
                value = read_input_text(path, f"file for '{option.opts[0]}'", input_limit)
            explicit[name] = (
                json.loads(value, parse_constant=_reject_json_constant) if isinstance(value, str) else value
            )
        except InvalidCliInputError as error:
            raise SchemaValidationError(str(error)) from error
        except (ValueError, RecursionError) as error:
            raise SchemaValidationError(f"Option '{option.opts[0]}' must contain valid JSON.") from error
    return explicit, defaults


def _parse_scalar_item(value: str, item_type: str) -> Any:
    if item_type == "string":
        return value
    parsed = json.loads(value, parse_constant=_reject_json_constant)
    valid_types = {"integer": (int, float), "number": (int, float), "boolean": (bool,)}
    if type(parsed) not in valid_types[item_type]:
        raise ValueError(f"Expected a JSON {item_type}.")
    if isinstance(parsed, float) and (not math.isfinite(parsed) or item_type == "integer" and not parsed.is_integer()):
        raise ValueError(f"Expected a finite {item_type}.")
    return parsed


def reconvert_enum_values(kwargs: dict[str, Any], options: list[click.Option]) -> dict[str, Any]:
    """Reconvert explicit CLI string enum values back to their unique original enum members.

    Only ``str`` values are reconverted; already-typed values (from JSON, defaults,
    or structured inputs) are preserved untouched. Ambiguous members (e.g., ``1`` and
    ``"1"``) raise ``click.BadParameter`` directing the caller to use JSON input.
    """
    result = dict(kwargs)
    for opt in options:
        members_by_str = getattr(opt, "_enum_members", None)
        original_types = getattr(opt, "_enum_original_types", None)
        if members_by_str is None and original_types is None:
            continue
        param_name = opt.name
        if param_name not in result or result[param_name] is None:
            continue
        raw_val = result[param_name]
        # Never re-parse already-typed values (JSON numbers, lists, bools, etc.)
        if not isinstance(raw_val, str):
            continue
        if members_by_str is not None:
            matches = members_by_str.get(raw_val)
            if matches is None:
                continue
            if len(matches) > 1:
                raise click.BadParameter(
                    f"Ambiguous enum value for '--{param_name.replace('_', '-')}'; use --input JSON to specify the exact type.",
                    param=opt,
                )
            if matches[0] is None:
                raise click.BadParameter("Use --input JSON to specify null.", param=opt)
            result[param_name] = matches[0]
        elif original_types is not None and raw_val in original_types:
            orig_type = original_types[raw_val]
            if orig_type is int:
                result[param_name] = int(raw_val)
            elif orig_type is float:
                result[param_name] = float(raw_val)
            elif orig_type is bool:
                result[param_name] = raw_val.lower() == "true"
    return result
