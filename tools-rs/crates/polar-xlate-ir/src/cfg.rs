// SPDX-License-Identifier: MIT
//! IR function container (`IntermediateRepresentation/Function.cs`).

use crate::BlockId;

/// IR function holding an ordered list of basic blocks (`Function.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrFunction {
    pub blocks: Vec<BlockId>,
    pub name: String,
    pub returns_value: bool,
    pub in_arguments_count: i32,
    pub out_arguments_count: i32,
}

impl IrFunction {
    pub fn new(
        blocks: Vec<BlockId>,
        name: impl Into<String>,
        returns_value: bool,
        in_arguments_count: i32,
        out_arguments_count: i32,
    ) -> Self {
        Self {
            blocks,
            name: name.into(),
            returns_value,
            in_arguments_count,
            out_arguments_count,
        }
    }
}
