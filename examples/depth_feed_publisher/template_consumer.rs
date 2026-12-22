//! Template loading and the field names used by publisher and subscriber.

use std::io::ErrorKind;

use crate::fast::TemplateRegistry;

/// Template file used when no `-t` option is given.
pub const DEFAULT_TEMPLATE_FILE: &str = "./templates/depth.xml";

/// The C++ example's `templates/depth.xml`, used when the default template
/// file is not found relative to the working directory.
const BUILTIN_TEMPLATES: &str =
    include_str!("../../../examples/depth_feed_publisher/templates/depth.xml");

// Trade field identities
pub const ID_QTY: &str = "Quantity";
pub const ID_COST: &str = "Cost";

// Common field identities
pub const ID_SEQ_NUM: &str = "SequenceNumber";
pub const ID_MSG_TYPE: &str = "MessageType";
pub const ID_TIMESTAMP: &str = "Timestamp";
pub const ID_SYMBOL: &str = "Symbol";

// Depth field identities
pub const ID_BIDS: &str = "Bids";
pub const ID_ASKS: &str = "Asks";
pub const ID_LEVEL_NUM: &str = "LevelNum";
pub const ID_ORDER_COUNT: &str = "OrderCount";
pub const ID_PRICE: &str = "Price";
pub const ID_SIZE: &str = "AggregateQty";

pub fn parse_templates(template_filename: &str) -> Result<TemplateRegistry, String> {
    match std::fs::read_to_string(template_filename) {
        Ok(text) => {
            TemplateRegistry::parse(&text).map_err(|e| format!("{template_filename}: {e}"))
        }
        Err(e) if e.kind() == ErrorKind::NotFound && template_filename == DEFAULT_TEMPLATE_FILE => {
            println!("{template_filename} not found, using built-in depth.xml templates");
            TemplateRegistry::parse(BUILTIN_TEMPLATES)
        }
        Err(e) => Err(format!("cannot read {template_filename}: {e}")),
    }
}
