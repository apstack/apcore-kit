//! Register a typed date-formatting handler through a YAML binding.

use std::{collections::HashMap, path::Path};

use apcore::{ErrorCode, ModuleError, Registry};
use apcore_kit::toolkit::{typed_handler, BindingLoader};
use chrono::{format::Item, format::StrftimeItems, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
struct FormatDateInput {
    date_string: String,
    output_format: String,
}

#[derive(Serialize, JsonSchema)]
struct FormatDateOutput {
    formatted: String,
}

fn format_date(input: FormatDateInput) -> Result<FormatDateOutput, ModuleError> {
    let date = NaiveDate::parse_from_str(&input.date_string, "%Y-%m-%d")
        .map_err(|error| ModuleError::new(ErrorCode::GeneralInvalidInput, error.to_string()))?;
    let format = StrftimeItems::new(&input.output_format);
    if format.clone().any(|item| matches!(item, Item::Error)) {
        return Err(ModuleError::new(
            ErrorCode::GeneralInvalidInput,
            "Invalid output format",
        ));
    }
    Ok(FormatDateOutput {
        formatted: date.format_with_items(format).to_string(),
    })
}

fn main() -> Result<(), ModuleError> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bindings/format_date.binding.yaml");
    let registry = Registry::new();
    let handlers = HashMap::from([(
        "format_date:format_date_string".to_owned(),
        typed_handler(format_date),
    )]);
    for module_id in BindingLoader::new().register_into(&path, &registry, &handlers, false, None)? {
        println!("Registered {module_id}");
    }
    Ok(())
}
