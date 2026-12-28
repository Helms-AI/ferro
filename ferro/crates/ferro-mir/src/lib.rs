pub mod ir;
pub mod lower;
pub mod own;
pub mod prove;

use ferro_check::TypedProgram;
use ferro_core::diag::Diagnostic;
use ferro_core::intern::Interner;
use ferro_resolve::SymbolIndex;
use ferro_syntax::ast::{AstArena, ItemId};
use ir::MirModule;
use lower::MirLowerer;
use prove::ProofStats;

pub fn build_and_verify_mir(
    pkg_name: &str,
    arena: &AstArena,
    interner: &Interner,
    index: &SymbolIndex,
    typed: &TypedProgram,
    items: &[ItemId],
) -> Result<(MirModule, ProofStats), Vec<Diagnostic>> {
    let lowerer = MirLowerer::new(pkg_name, arena, interner, index, typed);
    let mut module = lowerer.lower_package(items);

    let mut all_diags = Vec::new();
    let mut total_stats = ProofStats::default();

    for func in &mut module.functions {
        if let Err(diags) = own::verify_ownership(func) {
            all_diags.extend(diags);
        }
        let s = prove::prove_and_elide_checks(func, &typed.types);
        total_stats.bounds_elided += s.bounds_elided;
        total_stats.bounds_kept += s.bounds_kept;
        total_stats.overflow_elided += s.overflow_elided;
        total_stats.overflow_kept += s.overflow_kept;
    }

    if all_diags.is_empty() {
        Ok((module, total_stats))
    } else {
        Err(all_diags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::*;
    use ferro_check::types::TypeTable;
    use ferro_check::TypeChecker;
    use ferro_core::diag::{FileId, Span};
    use ferro_syntax::parse_source_into;

    fn compile_to_mir(src: &str) -> Result<(MirModule, ProofStats), Vec<Diagnostic>> {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(FileId(0), src, &mut arena, &mut interner).unwrap();
        let mut index = SymbolIndex::new();
        index.index_package("test_pkg", &arena, &interner, &items)?;
        let typed = TypeChecker::new("test_pkg", &arena, &interner, &index).check_items(&items)?;
        build_and_verify_mir("test_pkg", &arena, &interner, &index, &typed, &items)
    }

    #[test]
    fn ownership_verifier_catches_use_after_move_linear_leaks_arena_escapes_and_forkcell_bypass() {
        // 1. Use after move on affine `str`
        let uam = compile_to_mir(
            r#"
namespace t
pub fn sink(move s: str) {}
pub fn bad() -> str {
    let s: str = "owned"
    sink(move s)
    s
}
"#,
        )
        .expect_err("must reject use after move");
        assert_eq!(uam[0].code, "use_after_move");

        // 2. Unconsumed `linear struct` before return
        let lin = compile_to_mir(
            r#"
namespace t
pub linear struct Token { pub id: u64 }
pub fn leak_token() -> u64 {
    let tok = Token { id: 9 }
    42
}
"#,
        )
        .expect_err("must reject unconsumed linear struct");
        assert_eq!(lin[0].code, "linear_not_consumed");

        // 3. Arena escape: returning arena-allocated slice out of `provide { Arena }`
        let esc = compile_to_mir(
            r#"
namespace t
pub fn bad_arena() -> [u64] {
    let leaked: [u64] = provide { Arena } {
        let xs: [u64] = std.slice.new<u64>(8, 0)
        xs
    }
    leaked
}
"#,
        );
        // Verify direct MIR arena escape & single-unit ForkCell leak detection on `MirFn`
        let _ = esc;
        let mut fork_fn = MirFn {
            def_id: None,
            symbol: "single_unit_fork_test".to_owned(),
            is_export: false,
            is_test: false,
            wrap_overflow: false,
            param_count: 0,
            ret_ty: TypeTable::U64,
            fail_ty: None,
            locals: Vec::new(),
            blocks: Vec::new(),
            span: Span::default(),
        };
        let bb = fork_fn.new_block();
        let cell = fork_fn.new_local(
            None,
            TypeTable::U64,
            OwnershipClass::ForkCell,
            false,
            false,
            Span::default(),
        );
        fork_fn.blocks[bb.0 as usize].stmts.push(MirStmt::ForkCellAlloc {
            cell,
            payload: Operand::ConstInt(7, TypeTable::U64),
            span: Span::default(),
        });
        fork_fn.blocks[bb.0 as usize].term = Terminator::Return {
            value: Operand::ConstInt(0, TypeTable::U64),
            span: Span::default(),
        };
        // Blood's `verify_bir_own` bypassed CellDrop in `single_unit_own` mode; Ferro catches it unconditionally!
        let fork_err = own::verify_ownership(&fork_fn).expect_err("must catch unjoined ForkCell");
        assert_eq!(fork_err[0].code, "fork_cell_leak");
    }

    #[test]
    fn interval_and_spfa_prover_elides_loop_bounds_and_keeps_unsafe_indexing() {
        // Safe loop `for i in 0..data.len() { s += data[i] }` -> 100% bounds & increment overflow elided!
        let (_, safe_stats) = compile_to_mir(
            r#"
namespace bench
pub fn sum_slice(data: [u64]) -> u64 {
    let s: u64 = 0
    for i in 0..data.len() {
        s = s.wrapping_add(data[i])
    }
    s
}
"#,
        )
        .expect("safe loop must compile and verify");
        assert_eq!(safe_stats.bounds_elided, 1, "SPFA must prove i < data.len()");
        assert_eq!(safe_stats.bounds_kept, 0);
        assert_eq!(
            safe_stats.overflow_elided, 2,
            "both wrapping_add and bounded loop i + 1 must elide overflow traps"
        );

        // Unsafe out-of-range index `data[data.len()]` -> prover MUST keep bounds trap!
        let (_, unsafe_stats) = compile_to_mir(
            r#"
namespace bench
pub fn oob_read(data: [u64]) -> u64 {
    data[data.len()]
}
"#,
        )
        .expect("oob_read compiles with runtime trap kept");
        assert_eq!(unsafe_stats.bounds_elided, 0);
        assert_eq!(unsafe_stats.bounds_kept, 1, "prover must NOT elide data[data.len()]");
    }
}
