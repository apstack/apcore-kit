// Formatting utilities.

mod markdown;

pub use crate::surface_format::surface::{
    format_module, format_modules, format_schema, FormatError, FormatOutput, GroupBy, ModuleStyle,
    SchemaStyle,
};
pub use crate::tabular::{format_csv, format_jsonl};
pub use markdown::{to_markdown, MarkdownError, MarkdownOptions};
