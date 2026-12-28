use std::collections::{HashMap, HashSet};

use crate::ir::*;
use ferro_core::diag::{Diagnostic, Span};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Occ {
    Uninit,
    Init,
    Moved,
    MaybeMoved,
}

impl Occ {
    fn join(self, other: Self) -> Self {
        if self == other {
            self
        } else {
            match (self, other) {
                (Self::Uninit, Self::Uninit) => Self::Uninit,
                (Self::Moved, Self::Moved) => Self::Moved,
                _ => Self::MaybeMoved,
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct ActiveLoan {
    holder: LocalId,
    kind: LoanKind,
    origin: LoanOrigin,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct FlowState {
    occ: Vec<Occ>,
    loans: Vec<ActiveLoan>,
    closed_arenas: HashSet<u32>,
}

/// Single canonical ownership, borrow, linearity, arena-containment, and ForkCell verifier.
/// Replaces Blood's dual `compiler/own` + `prove/verify_bir_own` + `s2_*` bridge and closes
/// Blood's single-unit `CellDrop` verification bypass.
pub fn verify_ownership(func: &MirFn) -> Result<(), Vec<Diagnostic>> {
    let n_locals = func.locals.len();
    let mut entry_occ = vec![Occ::Uninit; n_locals];
    for local in &func.locals {
        if local.is_param {
            entry_occ[local.id.0 as usize] = Occ::Init;
        }
    }

    let init_state = FlowState {
        occ: entry_occ,
        loans: Vec::new(),
        closed_arenas: HashSet::new(),
    };

    // Compute last-use position `(block_idx, stmt_idx)` for NLL-style loan termination
    let last_uses = compute_last_uses(func);

    let mut in_states: Vec<Option<FlowState>> = vec![None; func.blocks.len()];
    if !func.blocks.is_empty() {
        in_states[0] = Some(init_state);
    }

    let mut diags = Vec::new();
    let mut changed = true;
    let mut rounds = 0usize;

    while changed && rounds < 128 {
        changed = false;
        rounds += 1;

        for (b_idx, block) in func.blocks.iter().enumerate() {
            let Some(mut state) = in_states[b_idx].clone() else {
                continue;
            };
            let emit_errors = rounds == 1;

            for (s_idx, stmt) in block.stmts.iter().enumerate() {
                step_stmt(
                    func,
                    &mut state,
                    stmt,
                    (b_idx, s_idx),
                    &last_uses,
                    emit_errors,
                    &mut diags,
                );
            }

            let succs = step_terminator(func, &mut state, &block.term, emit_errors, &mut diags);
            for succ in succs {
                let s_i = succ.0 as usize;
                match &mut in_states[s_i] {
                    None => {
                        in_states[s_i] = Some(state.clone());
                        changed = true;
                    }
                    Some(existing) => {
                        let merged = join_states(existing, &state);
                        if &merged != existing {
                            *existing = merged;
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

fn join_states(a: &FlowState, b: &FlowState) -> FlowState {
    let occ = a
        .occ
        .iter()
        .zip(&b.occ)
        .map(|(&x, &y)| x.join(y))
        .collect();
    let mut loans = a.loans.clone();
    for l in &b.loans {
        if !loans.contains(l) {
            loans.push(l.clone());
        }
    }
    let mut closed_arenas = a.closed_arenas.clone();
    closed_arenas.extend(&b.closed_arenas);
    FlowState {
        occ,
        loans,
        closed_arenas,
    }
}

fn step_stmt(
    func: &MirFn,
    state: &mut FlowState,
    stmt: &MirStmt,
    pos: (usize, usize),
    last_uses: &HashMap<LocalId, (usize, usize)>,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) {
    match stmt {
        MirStmt::Assign { dst, rvalue, span } => {
            // Check reads/moves in rvalue first
            match rvalue {
                MirRvalue::Use(op) | MirRvalue::Unary { operand: op, .. } | MirRvalue::Cast { operand: op, .. } => {
                    consume_operand(func, state, op, *span, emit, diags);
                }
                MirRvalue::Binary { lhs, rhs, .. } => {
                    consume_operand(func, state, lhs, *span, emit, diags);
                    consume_operand(func, state, rhs, *span, emit, diags);
                }
                MirRvalue::AggregateStruct { fields, .. }
                | MirRvalue::AggregateEnum { fields, .. }
                | MirRvalue::AggregateTuple(fields)
                | MirRvalue::AggregateArray(fields) => {
                    for f in fields {
                        consume_operand(func, state, f, *span, emit, diags);
                    }
                }
                MirRvalue::Len(p)
                | MirRvalue::EnumTag(p)
                | MirRvalue::EnumPayload { place: p, .. } => {
                    check_read_place(func, state, p, *span, emit, diags);
                }
                MirRvalue::Borrow {
                    kind,
                    place,
                    origin,
                } => {
                    check_borrow_place(func, state, *kind, place, *span, emit, diags);
                    state.loans.retain(|l| l.holder != dst.local);
                    state.loans.push(ActiveLoan {
                        holder: dst.local,
                        kind: *kind,
                        origin: *origin,
                    });
                }
                MirRvalue::ArenaSliceAlloc {
                    region, len, fill, ..
                } => {
                    consume_operand(func, state, len, *span, emit, diags);
                    consume_operand(func, state, fill, *span, emit, diags);
                    state.loans.retain(|l| l.holder != dst.local);
                    state.loans.push(ActiveLoan {
                        holder: dst.local,
                        kind: LoanKind::Mut,
                        origin: LoanOrigin::Arena(*region),
                    });
                }
            }

            // Writing to `dst`: refuse if `dst.local` has an active loan held by another live local
            if state.loans.iter().any(|l| {
                l.origin == LoanOrigin::Local(dst.local)
                    && l.holder != dst.local
                    && is_holder_still_live(l.holder, pos, last_uses)
            }) {
                if emit {
                    diags.push(Diagnostic::error(
                        "borrow_conflict",
                        "cannot mutate or overwrite local while an active borrow of it is still live",
                        *span,
                    ));
                }
            }
            // Refuse overwriting an unconsumed linear value
            if dst.proj.is_empty() {
                let class = func.locals[dst.local.0 as usize].class;
                let prev_occ = state.occ[dst.local.0 as usize];
                if matches!(class, OwnershipClass::Linear | OwnershipClass::ForkCell)
                    && matches!(prev_occ, Occ::Init | Occ::MaybeMoved)
                    && emit
                {
                    diags.push(Diagnostic::error(
                        "linear_not_consumed",
                        "cannot overwrite an unconsumed linear value or ForkCell",
                        *span,
                    ));
                }
                state.occ[dst.local.0 as usize] = Occ::Init;
            }
        }
        MirStmt::BoundsCheck { index, len, span, .. } => {
            consume_operand(func, state, index, *span, emit, diags);
            consume_operand(func, state, len, *span, emit, diags);
        }
        MirStmt::Call { dst, failable, args, span, .. } => {
            for a in args {
                consume_operand(func, state, a, *span, emit, diags);
            }
            if let Some(d) = dst {
                state.occ[d.local.0 as usize] = Occ::Init;
            }
            if let Some((flag_loc, err_loc)) = failable {
                state.occ[flag_loc.0 as usize] = Occ::Init;
                state.occ[err_loc.0 as usize] = Occ::Init;
            }
        }
        MirStmt::ArenaEnter { region, .. } => {
            state.closed_arenas.remove(region);
        }
        MirStmt::ArenaLeave { region, span } => {
            state.closed_arenas.insert(*region);
            // Any loan sourced from `Arena(*region)` whose holder is used AFTER this point is an arena escape!
            for loan in &state.loans {
                if loan.origin == LoanOrigin::Arena(*region)
                    && is_holder_still_live(loan.holder, pos, last_uses)
                    && emit
                {
                    diags.push(Diagnostic::error(
                        "arena_escape",
                        format!("arena-allocated value escapes `provide {{ Arena }}` scope #{region}"),
                        *span,
                    ));
                }
            }
        }
        MirStmt::ForkCellAlloc {
            cell,
            payload,
            span,
        } => {
            consume_operand(func, state, payload, *span, emit, diags);
            let prev = state.occ[cell.0 as usize];
            if matches!(prev, Occ::Init | Occ::MaybeMoved) && emit {
                diags.push(Diagnostic::error(
                    "fork_cell_leak",
                    "ForkCell slot overwritten before join/drop",
                    *span,
                ));
            }
            state.occ[cell.0 as usize] = Occ::Init;
        }
        MirStmt::ForkCellJoinDrop { cell, span } => {
            let cur = state.occ[cell.0 as usize];
            if cur != Occ::Init && emit {
                diags.push(Diagnostic::error(
                    "fork_cell_invalid_join",
                    "ForkCell joined/dropped when not definitely initialized",
                    *span,
                ));
            }
            state.occ[cell.0 as usize] = Occ::Moved;
        }
        MirStmt::Assert { cond, span, .. } => {
            consume_operand(func, state, cond, *span, emit, diags);
        }
        MirStmt::Drop { local, .. } => {
            let class = func.locals[local.0 as usize].class;
            if class == OwnershipClass::Affine && state.occ[local.0 as usize] == Occ::Init {
                state.occ[local.0 as usize] = Occ::Moved;
            }
        }
    }

    // Expire NLL loans whose holder reached its final use at `pos`
    state
        .loans
        .retain(|l| is_holder_still_live(l.holder, pos, last_uses));
}

fn step_terminator(
    func: &MirFn,
    state: &mut FlowState,
    term: &Terminator,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) -> Vec<BlockId> {
    match term {
        Terminator::Goto(target) => vec![*target],
        Terminator::Branch {
            cond,
            then_bb,
            else_bb,
            span,
        } => {
            consume_operand(func, state, cond, *span, emit, diags);
            vec![*then_bb, *else_bb]
        }
        Terminator::SwitchInt {
            discr,
            targets,
            otherwise,
            span,
        } => {
            consume_operand(func, state, discr, *span, emit, diags);
            let mut out: Vec<BlockId> = targets.iter().map(|&(_, b)| b).collect();
            out.push(*otherwise);
            out
        }
        Terminator::Return { value, span } => {
            // Check arena escape on return value
            if let Operand::Copy(p) | Operand::Move(p) = value {
                for loan in &state.loans {
                    if loan.holder == p.local {
                        if let LoanOrigin::Arena(reg) = loan.origin {
                            if emit {
                                diags.push(Diagnostic::error(
                                    "arena_escape",
                                    format!("cannot return arena-allocated reference from region #{reg}"),
                                    *span,
                                ));
                            }
                        }
                    }
                }
            }
            consume_operand(func, state, value, *span, emit, diags);
            check_no_unconsumed_linear_or_fork_cells(func, state, *span, emit, diags);
            Vec::new()
        }
        Terminator::Fail { error, span } => {
            consume_operand(func, state, error, *span, emit, diags);
            check_no_unconsumed_linear_or_fork_cells(func, state, *span, emit, diags);
            Vec::new()
        }
        Terminator::Unreachable => Vec::new(),
    }
}

fn check_no_unconsumed_linear_or_fork_cells(
    func: &MirFn,
    state: &FlowState,
    span: Span,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) {
    if !emit {
        return;
    }
    for local in &func.locals {
        let occ = state.occ[local.id.0 as usize];
        match local.class {
            OwnershipClass::Linear if matches!(occ, Occ::Init | Occ::MaybeMoved) => {
                diags.push(Diagnostic::error(
                    "linear_not_consumed",
                    "linear value must be consumed exactly once before function exit",
                    local.span.merge(span),
                ));
            }
            OwnershipClass::ForkCell if matches!(occ, Occ::Init | Occ::MaybeMoved) => {
                diags.push(Diagnostic::error(
                    "fork_cell_leak",
                    "ForkCell must be joined and dropped on every exit path (enforced in single-unit and multi-unit modes)",
                    local.span.merge(span),
                ));
            }
            _ => {}
        }
    }
}

fn consume_operand(
    func: &MirFn,
    state: &mut FlowState,
    op: &Operand,
    span: Span,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) {
    match op {
        Operand::Copy(p) | Operand::MutAddr(p) => check_read_place(func, state, p, span, emit, diags),
        Operand::Move(p) => {
            check_read_place(func, state, p, span, emit, diags);
            let class = func.locals[p.local.0 as usize].class;
            if class != OwnershipClass::Copy {
                if state
                    .loans
                    .iter()
                    .any(|l| l.origin == LoanOrigin::Local(p.local))
                    && emit
                {
                    diags.push(Diagnostic::error(
                        "borrow_conflict",
                        "cannot move out of local while it is borrowed",
                        span,
                    ));
                }
                if p.proj.is_empty() {
                    state.occ[p.local.0 as usize] = Occ::Moved;
                }
            }
        }
        _ => {}
    }
}

fn check_read_place(
    _func: &MirFn,
    state: &FlowState,
    place: &Place,
    span: Span,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) {
    if !emit {
        return;
    }
    match state.occ[place.local.0 as usize] {
        Occ::Moved | Occ::MaybeMoved => {
            diags.push(Diagnostic::error(
                "use_after_move",
                "use of moved value",
                span,
            ));
        }
        Occ::Uninit => {
            diags.push(Diagnostic::error(
                "uninitialized_use",
                "use of uninitialized binding",
                span,
            ));
        }
        Occ::Init => {}
    }
}

fn check_borrow_place(
    func: &MirFn,
    state: &FlowState,
    kind: LoanKind,
    place: &Place,
    span: Span,
    emit: bool,
    diags: &mut Vec<Diagnostic>,
) {
    check_read_place(func, state, place, span, emit, diags);
    if !emit {
        return;
    }
    for loan in &state.loans {
        if loan.origin == LoanOrigin::Local(place.local)
            && (kind == LoanKind::Mut || loan.kind == LoanKind::Mut)
        {
            diags.push(Diagnostic::error(
                "borrow_conflict",
                "conflicting mutable and active borrow of the same local",
                span,
            ));
            break;
        }
    }
}

fn is_holder_still_live(
    holder: LocalId,
    pos: (usize, usize),
    last_uses: &HashMap<LocalId, (usize, usize)>,
) -> bool {
    match last_uses.get(&holder) {
        Some(&last_pos) => last_pos > pos,
        None => false,
    }
}

fn compute_last_uses(func: &MirFn) -> HashMap<LocalId, (usize, usize)> {
    let mut map = HashMap::new();
    for (b_idx, block) in func.blocks.iter().enumerate() {
        for (s_idx, stmt) in block.stmts.iter().enumerate() {
            let pos = (b_idx, s_idx);
            record_stmt_uses(stmt, pos, &mut map);
        }
        let term_pos = (b_idx, block.stmts.len() + 1);
        record_term_uses(&block.term, term_pos, &mut map);
    }
    map
}

fn record_op_use(op: &Operand, pos: (usize, usize), map: &mut HashMap<LocalId, (usize, usize)>) {
    if let Operand::Copy(p) | Operand::Move(p) | Operand::MutAddr(p) = op {
        let entry = map.entry(p.local).or_insert(pos);
        if pos > *entry {
            *entry = pos;
        }
    }
}

fn record_stmt_uses(
    stmt: &MirStmt,
    pos: (usize, usize),
    map: &mut HashMap<LocalId, (usize, usize)>,
) {
    match stmt {
        MirStmt::Assign { rvalue, .. } => match rvalue {
            MirRvalue::Use(op)
            | MirRvalue::Unary { operand: op, .. }
            | MirRvalue::Cast { operand: op, .. } => record_op_use(op, pos, map),
            MirRvalue::Binary { lhs, rhs, .. } => {
                record_op_use(lhs, pos, map);
                record_op_use(rhs, pos, map);
            }
            MirRvalue::AggregateStruct { fields, .. }
            | MirRvalue::AggregateEnum { fields, .. }
            | MirRvalue::AggregateTuple(fields)
            | MirRvalue::AggregateArray(fields) => {
                for f in fields {
                    record_op_use(f, pos, map);
                }
            }
            MirRvalue::Len(p)
            | MirRvalue::EnumTag(p)
            | MirRvalue::EnumPayload { place: p, .. }
            | MirRvalue::Borrow { place: p, .. } => {
                let entry = map.entry(p.local).or_insert(pos);
                if pos > *entry {
                    *entry = pos;
                }
            }
            MirRvalue::ArenaSliceAlloc { len, fill, .. } => {
                record_op_use(len, pos, map);
                record_op_use(fill, pos, map);
            }
        },
        MirStmt::BoundsCheck { index, len, .. } => {
            record_op_use(index, pos, map);
            record_op_use(len, pos, map);
        }
        MirStmt::Call { args, .. } => {
            for a in args {
                record_op_use(a, pos, map);
            }
        }
        MirStmt::ForkCellAlloc { payload, .. } => record_op_use(payload, pos, map),
        MirStmt::Assert { cond, .. } => record_op_use(cond, pos, map),
        _ => {}
    }
}

fn record_term_uses(
    term: &Terminator,
    pos: (usize, usize),
    map: &mut HashMap<LocalId, (usize, usize)>,
) {
    match term {
        Terminator::Branch { cond, .. } => record_op_use(cond, pos, map),
        Terminator::SwitchInt { discr, .. } => record_op_use(discr, pos, map),
        Terminator::Return { value, .. } => record_op_use(value, pos, map),
        Terminator::Fail { error, .. } => record_op_use(error, pos, map),
        Terminator::Goto(_) | Terminator::Unreachable => {}
    }
}
