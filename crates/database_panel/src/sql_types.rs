//! The schema shapes the completion engine reads.

/// A column of a table or view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub type_name: Option<String>,
    pub nullable: Option<bool>,
}

/// A table or view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
    pub kind: String,
    pub row_estimate: Option<u64>,
}
