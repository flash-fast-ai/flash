//! Backends turn FIR into an executable.

mod link;
pub mod llvm;

use std::path::Path;

pub use link::{cache_dir, cached, Key, Program};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptLevel {
    O0,
    O1,
    O2,
    O3,
}

impl OptLevel {
    pub fn flag(self) -> &'static str {
        match self {
            OptLevel::O0 => "-O0",
            OptLevel::O1 => "-O1",
            OptLevel::O2 => "-O2",
            OptLevel::O3 => "-O3",
        }
    }
}

/// Builds `program` into an executable at `out`. With `tests`, it runs the
/// test whose number is its first argument.
pub fn build(program: &crate::ir::Program, tests: bool, opt: OptLevel, out: &Path) -> Result<(), String> {
    link::build(&llvm::emit(program, tests), opt, out)
}
