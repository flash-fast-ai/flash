//! The FLASH compiler.
//!
//! Pipeline: source → [`lexer`] → [`parser`] → [`ast`] → [`sema`] → [`ir`] →
//! [`backend`]. Everything before `backend` is independent of LLVM.

pub mod ast;
pub mod backend;
pub mod demand;
pub mod diag;
pub mod ir;
pub mod lexer;
pub mod parser;
pub mod ranges;
pub mod sema;
pub mod types;
pub mod unique;

use diag::{Diag, Source};

/// The part of the standard library that is written in FLASH.
pub const STD: &str = concat!(
    include_str!("../../stdlib/std.fl"),
    include_str!("../../stdlib/screen.fl"),
    include_str!("../../stdlib/video.fl")
);

/// Checking recurses along the call graph and the syntax tree, so it runs on
/// a thread with a large (lazily committed) stack.
const STACK: usize = 512 << 20;

/// Parses and checks `src`. The program is `None` if there were errors. With
/// `tests`, a file that only has tests is a complete program.
pub fn analyze(src: &Source, tests: bool) -> (Option<ir::Program>, Vec<Diag>) {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(s, || analyze_here(src, tests))
            .expect("cannot start the compiler thread")
            .join()
            .unwrap_or_else(|p| std::panic::resume_unwind(p))
    })
}

fn analyze_here(src: &Source, tests: bool) -> (Option<ir::Program>, Vec<Diag>) {
    let (module, mut diags) = parser::parse(&src.text, src.user_len);
    if diags.iter().any(Diag::is_error) {
        // Check what could be read, and keep the errors that the missing
        // parts cannot have caused.
        let own = ["E0207", "E0209", "E0211", "E0301", "E0304", "E0307"];
        if !module.broken.iter().any(|n| sema::in_library(src, &module, n)) {
            let mut more = Vec::new();
            sema::check(src, &module, true, &mut more);
            diags.extend(more.into_iter().filter(|d| own.contains(&d.code)));
            tidy(&mut diags);
        }
        return (None, diags);
    }
    let mut program = sema::check(src, &module, tests, &mut diags);
    tidy(&mut diags);
    let ok = !diags.iter().any(Diag::is_error);
    if ok {
        demand::reduce(&mut program);
        unique::hoist(&mut program);
    }
    (ok.then_some(program), diags)
}

fn tidy(diags: &mut Vec<Diag>) {
    diags.sort_by_key(|d| (d.span.start, d.span.end, d.code));
    diags.dedup_by(|a, b| a.code == b.code && a.span == b.span);
}
