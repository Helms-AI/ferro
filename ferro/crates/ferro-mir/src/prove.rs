use std::collections::{HashMap, VecDeque};

use crate::ir::*;
use ferro_check::types::{Ty, TyId, TypeTable};
use ferro_syntax::ast::BinOp;

/// Blood's `CAP_LIMIT = 2^48` buffer/slice capacity ceiling.
pub const CAP_LIMIT: i128 = 1i128 << 48;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub const fn exact(v: i128) -> Self {
        Self { lo: v, hi: v }
    }

    pub const fn new(lo: i128, hi: i128) -> Self {
        Self { lo, hi }
    }

    pub fn join(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }
}

/// Difference-constraint system `var[u] - var[v] <= weight` solved via deterministic SPFA.
#[derive(Clone, Default, Debug)]
struct DiffGraph {
    /// Adjacency: `v -> Vec<(u, c)>` meaning `u - v <= c` (i.e. `dist[u] <= dist[v] + c`)
    edges: HashMap<u32, Vec<(u32, i128)>>,
}

impl DiffGraph {
    fn add_leq(&mut self, u: LocalId, v: LocalId, c: i128) {
        self.edges.entry(v.0).or_default().push((u.0, c));
    }

    /// Shortest-Path Faster Algorithm (SPFA) querying the tightest proven upper bound on `u - v`.
    fn max_diff(&self, u: LocalId, v: LocalId, max_nodes: usize) -> Option<i128> {
        if u == v {
            return Some(0);
        }
        let mut dist: HashMap<u32, i128> = HashMap::new();
        let mut in_queue: HashMap<u32, bool> = HashMap::new();
        let mut relax_count: HashMap<u32, usize> = HashMap::new();
        let mut q = VecDeque::new();

        dist.insert(v.0, 0);
        q.push_back(v.0);
        in_queue.insert(v.0, true);

        while let Some(cur) = q.pop_front() {
            in_queue.insert(cur, false);
            let d_cur = dist[&cur];
            let Some(neighbors) = self.edges.get(&cur) else {
                continue;
            };
            for &(next, w) in neighbors {
                let Some(cand) = d_cur.checked_add(w) else {
                    continue;
                };
                if dist.get(&next).is_none_or(|&old| cand < old) {
                    dist.insert(next, cand);
                    let cnt = relax_count.entry(next).or_insert(0);
                    *cnt += 1;
                    if *cnt > max_nodes + 2 {
                        return None; // Negative cycle guard
                    }
                    if !in_queue.get(&next).copied().unwrap_or(false) {
                        q.push_back(next);
                        in_queue.insert(next, true);
                    }
                }
            }
        }
        dist.get(&u.0).copied()
    }
}

#[derive(Clone, Default, Debug)]
struct ProofDomain {
    intervals: HashMap<LocalId, Interval>,
    diffs: DiffGraph,
    /// Records `bool_local -> (lhs, BinOp, rhs)` for path-sensitive branch refinement!
    cond_defs: HashMap<LocalId, (Operand, BinOp, Operand)>,
    /// Tracks `container_local -> canonical_len_local` (invalidated on mutation of `container_local`).
    len_of_local: HashMap<LocalId, LocalId>,
    /// Tracks statically known exact/bounded container lengths (`std.slice.new(4096, ...)` -> `[4096, 4096]`).
    known_container_len: HashMap<LocalId, Interval>,
}

#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
pub struct ProofStats {
    pub bounds_elided: usize,
    pub bounds_kept: usize,
    pub overflow_elided: usize,
    pub overflow_kept: usize,
}

/// Deterministic zero-SMT Interval + SPFA Difference-Constraint Prover over `MirFn`.
/// Runs strictly on `MirFn` prior to LLVM ABI lowering so zero LLVM `sret`/`%areg` homing aliases exist.
pub fn prove_and_elide_checks(func: &mut MirFn, types: &TypeTable) -> ProofStats {
    let mut stats = ProofStats::default();
    let n_blocks = func.blocks.len();
    if n_blocks == 0 {
        return stats;
    }

    let mut block_in: Vec<Option<ProofDomain>> = vec![None; n_blocks];
    let mut entry = ProofDomain::default();
    for local in &func.locals {
        if local.is_param {
            if let Some(iv) = type_limits(types, local.ty) {
                entry.intervals.insert(local.id, iv);
            }
        }
    }
    block_in[0] = Some(entry);

    // Propagate intervals & difference constraints in block order (acyclic + loop header widening)
    for b_idx in 0..n_blocks {
        let Some(mut dom) = block_in[b_idx].clone() else {
            continue;
        };
        let n_locals = func.locals.len();

        for stmt in &mut func.blocks[b_idx].stmts {
            match stmt {
                MirStmt::BoundsCheck {
                    index,
                    len,
                    proven_safe,
                    ..
                } => {
                    let idx_iv = operand_interval(&dom, index);
                    let len_iv = operand_interval(&dom, len);
                    let non_neg = idx_iv.is_some_and(|iv| iv.lo >= 0);
                    let lt_by_interval = match (idx_iv, len_iv) {
                        (Some(i), Some(l)) => i.hi < l.lo,
                        _ => false,
                    };
                    let lt_by_spfa = match (operand_local(index), operand_local(len)) {
                        (Some(i_loc), Some(l_loc)) => {
                            dom.diffs.max_diff(i_loc, l_loc, n_locals).is_some_and(|d| d <= -1)
                        }
                        _ => false,
                    };
                    if non_neg && (lt_by_interval || lt_by_spfa) {
                        *proven_safe = true;
                        stats.bounds_elided += 1;
                    } else {
                        *proven_safe = false;
                        stats.bounds_kept += 1;
                    }
                }
                MirStmt::Assign { dst, rvalue, .. } if dst.proj.is_empty() => {
                    let dloc = dst.local;
                    dom.len_of_local.remove(&dloc);
                    dom.known_container_len.remove(&dloc);
                    let dst_ty = func.locals[dloc.0 as usize].ty;
                    match rvalue {
                        MirRvalue::ArenaSliceAlloc { len, .. } => {
                            if let Some(liv) = operand_interval(&dom, len) {
                                dom.known_container_len.insert(dloc, liv);
                            }
                        }
                        MirRvalue::Use(op) => {
                            if let Some(iv) = operand_interval(&dom, op) {
                                dom.intervals.insert(dloc, iv);
                            }
                            if let Some(src) = operand_local(op) {
                                dom.diffs.add_leq(dloc, src, 0);
                                dom.diffs.add_leq(src, dloc, 0);
                            }
                        }
                        MirRvalue::Len(place) => {
                            let known_iv = if place.proj.is_empty() {
                                dom.known_container_len.get(&place.local).copied()
                            } else {
                                None
                            };
                            dom.intervals
                                .insert(dloc, known_iv.unwrap_or(Interval::new(0, CAP_LIMIT - 1)));
                            if place.proj.is_empty() {
                                if let Some(&prev_len) = dom.len_of_local.get(&place.local) {
                                    dom.diffs.add_leq(dloc, prev_len, 0);
                                    dom.diffs.add_leq(prev_len, dloc, 0);
                                } else {
                                    dom.len_of_local.insert(place.local, dloc);
                                }
                            }
                        }
                        MirRvalue::Binary {
                            op,
                            lhs,
                            rhs,
                            checked,
                            proven_no_overflow,
                        } => {
                            if matches!(
                                op,
                                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq
                            ) {
                                dom.cond_defs
                                    .insert(dloc, (lhs.clone(), *op, rhs.clone()));
                            }
                            if func.wrap_overflow || !*checked {
                                *proven_no_overflow = true;
                                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                                    stats.overflow_elided += 1;
                                }
                            } else if let (Some(liv), Some(riv), Some(lim)) = (
                                operand_interval(&dom, lhs),
                                operand_interval(&dom, rhs),
                                type_limits(types, dst_ty),
                            ) {
                                if let Some(res_iv) = eval_interval_binop(*op, liv, riv) {
                                    if res_iv.lo >= lim.lo && res_iv.hi <= lim.hi {
                                        *proven_no_overflow = true;
                                        dom.intervals.insert(dloc, res_iv);
                                        stats.overflow_elided += 1;
                                    } else {
                                        stats.overflow_kept += 1;
                                    }
                                } else if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                                    // Also check SPFA-bounded loop increment `i + 1` where `i - len <= -1` and `len <= CAP_LIMIT - 1`!
                                    if *op == BinOp::Add && riv == Interval::exact(1) && liv.lo >= 0
                                    {
                                        if let Some(l_loc) = operand_local(lhs) {
                                            let bounded_below_cap = dom
                                                .intervals
                                                .iter()
                                                .any(|(&other, &oiv)| {
                                                    oiv.hi < lim.hi
                                                        && dom
                                                            .diffs
                                                            .max_diff(l_loc, other, n_locals)
                                                            .is_some_and(|d| d <= 0)
                                                });
                                            if bounded_below_cap {
                                                *proven_no_overflow = true;
                                                dom.intervals.insert(
                                                    dloc,
                                                    Interval::new(liv.lo + 1, CAP_LIMIT),
                                                );
                                                stats.overflow_elided += 1;
                                            } else {
                                                stats.overflow_kept += 1;
                                            }
                                        }
                                    } else {
                                        stats.overflow_kept += 1;
                                    }
                                }
                            } else if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                                stats.overflow_kept += 1;
                            }

                            // Record difference constraint for `dloc = lhs + c` or `lhs - c`
                            if let (Some(l_loc), Some(riv)) =
                                (operand_local(lhs), operand_interval(&dom, rhs))
                            {
                                if riv.lo == riv.hi {
                                    if *op == BinOp::Add {
                                        dom.diffs.add_leq(dloc, l_loc, riv.lo);
                                        dom.diffs.add_leq(l_loc, dloc, -riv.lo);
                                    } else if *op == BinOp::Sub {
                                        dom.diffs.add_leq(dloc, l_loc, -riv.lo);
                                        dom.diffs.add_leq(l_loc, dloc, riv.lo);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                MirStmt::Assert { cond, .. } => {
                    if let Some(cloc) = operand_local(cond) {
                        if let Some((lhs, op, rhs)) = dom.cond_defs.get(&cloc).cloned() {
                            refine_branch(&mut dom, &lhs, op, &rhs, true);
                        }
                    }
                }
                MirStmt::Call {
                    dst: Some(dst),
                    callee: MirCallee::Intrinsic(iname),
                    args,
                    ..
                } if dst.proj.is_empty() && iname == "vec_filled" => {
                    if let Some(liv) = args.first().and_then(|a| operand_interval(&dom, a)) {
                        dom.known_container_len.insert(dst.local, liv);
                    }
                }
                _ => {}
            }
        }

        // Propagate path-sensitive refinements across CFG edges
        match func.blocks[b_idx].term.clone() {
            Terminator::Goto(target) => {
                propagate_domain(&mut block_in, b_idx, target.0 as usize, dom);
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
                ..
            } => {
                let mut then_dom = dom.clone();
                let mut else_dom = dom;
                if let Some(cloc) = operand_local(&cond) {
                    if let Some((lhs, op, rhs)) = then_dom.cond_defs.get(&cloc).cloned() {
                        refine_branch(&mut then_dom, &lhs, op, &rhs, true);
                        refine_branch(&mut else_dom, &lhs, op, &rhs, false);
                    }
                }
                propagate_domain(&mut block_in, b_idx, then_bb.0 as usize, then_dom);
                propagate_domain(&mut block_in, b_idx, else_bb.0 as usize, else_dom);
            }
            Terminator::SwitchInt {
                targets, otherwise, ..
            } => {
                for (_, t) in targets {
                    propagate_domain(&mut block_in, b_idx, t.0 as usize, dom.clone());
                }
                propagate_domain(&mut block_in, b_idx, otherwise.0 as usize, dom);
            }
            _ => {}
        }
    }

    stats
}

fn propagate_domain(
    block_in: &mut [Option<ProofDomain>],
    from_idx: usize,
    to_idx: usize,
    incoming: ProofDomain,
) {
    if to_idx <= from_idx {
        // Back-edge: keep already-established loop header invariants conservative
        return;
    }
    match &mut block_in[to_idx] {
        None => block_in[to_idx] = Some(incoming),
        Some(existing) => {
            // Intersect common facts at join point
            let mut merged_iv = HashMap::new();
            for (&k, &iv1) in &existing.intervals {
                if let Some(&iv2) = incoming.intervals.get(&k) {
                    merged_iv.insert(k, iv1.join(iv2));
                }
            }
            existing.intervals = merged_iv;
            existing.diffs = DiffGraph::default();
        }
    }
}

fn refine_branch(dom: &mut ProofDomain, lhs: &Operand, op: BinOp, rhs: &Operand, truth: bool) {
    let eff_op = match (op, truth) {
        (BinOp::Lt, true) | (BinOp::Ge, false) => BinOp::Lt,
        (BinOp::Le, true) | (BinOp::Gt, false) => BinOp::Le,
        (BinOp::Gt, true) | (BinOp::Le, false) => BinOp::Gt,
        (BinOp::Ge, true) | (BinOp::Lt, false) => BinOp::Ge,
        (BinOp::Eq, true) => BinOp::Eq,
        _ => return,
    };

    if let (Some(l_loc), Some(r_loc)) = (operand_local(lhs), operand_local(rhs)) {
        match eff_op {
            BinOp::Lt => dom.diffs.add_leq(l_loc, r_loc, -1),
            BinOp::Le => dom.diffs.add_leq(l_loc, r_loc, 0),
            BinOp::Gt => dom.diffs.add_leq(r_loc, l_loc, -1),
            BinOp::Ge => dom.diffs.add_leq(r_loc, l_loc, 0),
            BinOp::Eq => {
                dom.diffs.add_leq(l_loc, r_loc, 0);
                dom.diffs.add_leq(r_loc, l_loc, 0);
            }
            _ => {}
        }
    }

    if let (Some(l_loc), Some(riv)) = (operand_local(lhs), operand_interval(dom, rhs)) {
        let cur = dom
            .intervals
            .get(&l_loc)
            .copied()
            .unwrap_or(Interval::new(0, i128::from(u64::MAX)));
        let tightened = match eff_op {
            BinOp::Lt if riv.hi > cur.lo => Interval::new(cur.lo, cur.hi.min(riv.hi - 1)),
            BinOp::Le => Interval::new(cur.lo, cur.hi.min(riv.hi)),
            BinOp::Gt => Interval::new(cur.lo.max(riv.lo + 1), cur.hi),
            BinOp::Ge => Interval::new(cur.lo.max(riv.lo), cur.hi),
            BinOp::Eq if riv.lo == riv.hi => Interval::exact(riv.lo),
            _ => cur,
        };
        if tightened.lo <= tightened.hi {
            dom.intervals.insert(l_loc, tightened);
        }
    }
}

fn operand_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.proj.is_empty() => Some(p.local),
        _ => None,
    }
}

fn operand_interval(dom: &ProofDomain, op: &Operand) -> Option<Interval> {
    match op {
        Operand::ConstInt(v, _) => Some(Interval::exact(*v)),
        Operand::Copy(p) | Operand::Move(p) if p.proj.is_empty() => {
            dom.intervals.get(&p.local).copied()
        }
        _ => None,
    }
}

fn eval_interval_binop(op: BinOp, a: Interval, b: Interval) -> Option<Interval> {
    match op {
        BinOp::Add => Some(Interval::new(a.lo.checked_add(b.lo)?, a.hi.checked_add(b.hi)?)),
        BinOp::Sub => Some(Interval::new(a.lo.checked_sub(b.hi)?, a.hi.checked_sub(b.lo)?)),
        BinOp::Mul if a.lo >= 0 && b.lo >= 0 => {
            Some(Interval::new(a.lo.checked_mul(b.lo)?, a.hi.checked_mul(b.hi)?))
        }
        BinOp::BitAnd if a.lo >= 0 && b.lo >= 0 => Some(Interval::new(0, a.hi.min(b.hi))),
        _ => None,
    }
}

pub fn type_limits(types: &TypeTable, ty: TyId) -> Option<Interval> {
    let r = types.shallow_resolve(ty);
    Some(match types.get(r) {
        Ty::U8 => Interval::new(0, i128::from(u8::MAX)),
        Ty::U16 => Interval::new(0, i128::from(u16::MAX)),
        Ty::U32 => Interval::new(0, i128::from(u32::MAX)),
        Ty::U64 | Ty::InferInt(_) => Interval::new(0, i128::from(u64::MAX)),
        Ty::I8 => Interval::new(i128::from(i8::MIN), i128::from(i8::MAX)),
        Ty::I16 => Interval::new(i128::from(i16::MIN), i128::from(i16::MAX)),
        Ty::I32 => Interval::new(i128::from(i32::MIN), i128::from(i32::MAX)),
        Ty::I64 => Interval::new(i128::from(i64::MIN), i128::from(i64::MAX)),
        _ => return None,
    })
}
