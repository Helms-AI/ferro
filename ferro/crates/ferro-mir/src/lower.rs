use std::cell::RefCell;
use std::collections::HashMap;

use crate::ir::*;
use ferro_check::derive::BuiltinDerive;
use ferro_check::types::{Ty, TyId, TypeTable};
use ferro_check::TypedProgram;
use ferro_core::diag::Span;
use ferro_core::intern::{DefId, Interner, Sym};
use ferro_resolve::{join_syms, SymbolIndex};
use ferro_syntax::ast::*;

#[derive(Clone)]
struct LoopCtx {
    header_bb: BlockId,
    exit_bb: BlockId,
    state_locals: Vec<LocalId>,
    result_local: Option<LocalId>,
}

#[derive(Clone)]
struct TryCatchCtx {
    err_local: LocalId,
    err_ty: TyId,
    catch_bb: BlockId,
}

pub struct MirLowerer<'a> {
    pkg_name: &'a str,
    arena: &'a AstArena,
    interner: &'a Interner,
    index: &'a SymbolIndex,
    typed: &'a TypedProgram,
    fn_decls: HashMap<String, (Option<DefId>, bool, FnSig, ExprId)>,
    specialized_fns: RefCell<HashMap<String, MirFn>>,
}

impl<'a> MirLowerer<'a> {
    pub fn new(
        pkg_name: &'a str,
        arena: &'a AstArena,
        interner: &'a Interner,
        index: &'a SymbolIndex,
        typed: &'a TypedProgram,
    ) -> Self {
        Self {
            pkg_name,
            arena,
            interner,
            index,
            typed,
            fn_decls: HashMap::new(),
            specialized_fns: RefCell::new(HashMap::new()),
        }
    }

    pub fn lower_package(mut self, items: &[ItemId]) -> MirModule {
        for &item_id in items {
            let item = &self.arena.items[item_id];
            let ns = join_syms(self.interner, &item.namespace);
            if let ItemKind::Fn(decl) = &item.kind {
                if let Some(body) = decl.body {
                    let mname = self.interner.resolve(decl.sig.name);
                    let full = match decl.sig.companion {
                        Some(c) => format!("{}.{mname}", self.interner.resolve(c)),
                        None => mname.to_owned(),
                    };
                    let def_id = DefId::from_canonical_name(self.pkg_name, &ns, &full);
                    let wrap = has_overflow_wrap(self.interner, &decl.attrs);
                    self.fn_decls
                        .insert(full.clone(), (Some(def_id), wrap, decl.sig.clone(), body));
                }
            }
        }
        let mut module = MirModule {
            pkg_name: self.pkg_name.to_owned(),
            functions: Vec::new(),
        };

        for &item_id in items {
            let item = &self.arena.items[item_id];
            let ns = join_syms(self.interner, &item.namespace);
            match &item.kind {
                ItemKind::Fn(decl) => {
                    if let Some(body) = decl.body {
                        let mname = self.interner.resolve(decl.sig.name);
                        let full = match decl.sig.companion {
                            Some(c) => format!("{}.{mname}", self.interner.resolve(c)),
                            None => mname.to_owned(),
                        };
                        let def_id = DefId::from_canonical_name(self.pkg_name, &ns, &full);
                        let symbol = self.export_or_mangled_symbol(&ns, &full, &decl.attrs);
                        let is_export = has_attr(self.interner, &decl.attrs, "export");
                        let wrap = has_overflow_wrap(self.interner, &decl.attrs);
                        module.functions.push(self.lower_fn(
                            Some(def_id),
                            symbol,
                            is_export,
                            false,
                            wrap,
                            &decl.sig,
                            body,
                        ));
                    }
                }
                ItemKind::Layer { name, lets, ops, .. } => {
                    let lname = join_syms(self.interner, name);
                    for op in ops {
                        if let Some(body) = op.body {
                            let op_name = self.interner.resolve(op.sig.name);
                            let sym = format!("{}__layer__{lname}__{op_name}", self.pkg_name);
                            let wrap = has_overflow_wrap(self.interner, &op.attrs);
                            let mut f =
                                self.lower_fn_with_layer_lets(sym, wrap, lets, &op.sig, body);
                            f.is_export = false;
                            module.functions.push(f);
                        }
                    }
                }
                ItemKind::Test { attrs, title, body } => {
                    let sym = format!("__ferro_test_{}", item_id.0);
                    let wrap = has_overflow_wrap(self.interner, attrs);
                    let dummy_sig = FnSig {
                        vis: Visibility::Priv,
                        companion: None,
                        name: self.interner_lookup_or_dummy(title),
                        generics: Vec::new(),
                        params: Vec::new(),
                        ret_ty: None,
                        needs: Vec::new(),
                        fails: Vec::new(),
                        requires: None,
                        ensures: None,
                        span: item.span,
                    };
                    module.functions.push(self.lower_fn(
                        None,
                        sym,
                        false,
                        true,
                        wrap,
                        &dummy_sig,
                        *body,
                    ));
                }
                _ => {}
            }
        }

        for (_, spec_fn) in self.specialized_fns.into_inner() {
            module.functions.push(spec_fn);
        }

        module
    }

    fn interner_lookup_or_dummy(&self, _title: &str) -> Sym {
        Sym(0)
    }

    fn export_or_mangled_symbol(&self, ns: &str, name: &str, attrs: &[Attr]) -> String {
        for attr in attrs {
            let aname = join_syms(self.interner, &attr.path);
            if aname == "c_symbol" {
                if let Some(AttrArg::Str(s)) = attr.args.first() {
                    return s.clone();
                }
            }
            if aname == "export" {
                return name.replace('.', "_");
            }
        }
        if name == "main" {
            return "ferro_user_main".to_owned();
        }
        if ns.is_empty() {
            name.replace('.', "__")
        } else {
            format!("{}.{name}", ns).replace('.', "__")
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_fn(
        &self,
        def_id: Option<DefId>,
        symbol: String,
        is_export: bool,
        is_test: bool,
        wrap_overflow: bool,
        sig: &FnSig,
        body: ExprId,
    ) -> MirFn {
        self.lower_fn_core(def_id, symbol, is_export, is_test, wrap_overflow, sig, body, HashMap::new())
    }

    fn lower_fn_with_evidence(
        &self,
        def_id: Option<DefId>,
        symbol: String,
        wrap_overflow: bool,
        sig: &FnSig,
        body: ExprId,
        evidence: HashMap<String, String>,
    ) -> MirFn {
        self.lower_fn_core(def_id, symbol, false, false, wrap_overflow, sig, body, evidence)
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_fn_core(
        &self,
        def_id: Option<DefId>,
        symbol: String,
        is_export: bool,
        is_test: bool,
        wrap_overflow: bool,
        sig: &FnSig,
        body: ExprId,
        evidence: HashMap<String, String>,
    ) -> MirFn {
        let ret_ty = def_id
            .and_then(|d| self.typed.fn_sigs.get(&d).map(|s| s.ret))
            .unwrap_or(TypeTable::UNIT);
        let fail_ty = def_id
            .and_then(|d| self.typed.fn_sigs.get(&d))
            .and_then(|s| s.fails.first().copied());

        let mut func = MirFn {
            def_id,
            symbol,
            is_export,
            is_test,
            wrap_overflow,
            param_count: sig.params.len(),
            ret_ty,
            fail_ty,
            locals: Vec::new(),
            blocks: Vec::new(),
            span: sig.span,
        };

        let mut builder = FnBuilder {
            lowerer: self,
            func: &mut func,
            cur_bb: BlockId(0),
            scopes: vec![HashMap::new()],
            loops: Vec::new(),
            try_scopes: Vec::new(),
            next_arena_id: 1,
            evidence,
        };
        builder.cur_bb = builder.func.new_block();

        if let Some(d) = def_id {
            if let Some(csig) = self.typed.fn_sigs.get(&d) {
                for &(mode, pname, pty) in &csig.params {
                    let cls = self.classify_ty(pty);
                    let lid = builder.func.new_local(
                        Some(pname),
                        pty,
                        cls,
                        true,
                        mode == PassMode::Mut,
                        sig.span,
                    );
                    builder.bind(pname, lid);
                }
                if let Some(req) = csig.requires {
                    let cond = builder.lower_expr(req);
                    builder.push_stmt(MirStmt::Assert {
                        cond,
                        msg: "RequiresViolation",
                        span: self.arena.exprs[req].span,
                    });
                }
            }
        }

        let ret_op = builder.lower_expr(body);
        if let Some(d) = def_id {
            if let Some(csig) = self.typed.fn_sigs.get(&d) {
                if let Some((rname, ens)) = csig.ensures {
                    let rloc = builder.temp_local(ret_ty, self.arena.exprs[ens].span);
                    builder.push_stmt(MirStmt::Assign {
                        dst: Place::local(rloc),
                        rvalue: MirRvalue::Use(ret_op.clone()),
                        span: self.arena.exprs[ens].span,
                    });
                    builder.push_scope();
                    builder.bind(rname, rloc);
                    let econd = builder.lower_expr(ens);
                    builder.push_stmt(MirStmt::Assert {
                        cond: econd,
                        msg: "EnsuresViolation",
                        span: self.arena.exprs[ens].span,
                    });
                    builder.pop_scope();
                }
            }
        }

        if matches!(
            builder.func.blocks[builder.cur_bb.0 as usize].term,
            Terminator::Unreachable
        ) {
            let final_val = if ret_ty == TypeTable::UNIT {
                Operand::Unit
            } else {
                ret_op
            };
            builder.func.blocks[builder.cur_bb.0 as usize].term = Terminator::Return {
                value: final_val,
                span: self.arena.exprs[body].span,
            };
        }

        func
    }

    fn lower_fn_with_layer_lets(
        &self,
        symbol: String,
        wrap_overflow: bool,
        lets: &[(Sym, Option<TypeId>, ExprId)],
        sig: &FnSig,
        body: ExprId,
    ) -> MirFn {
        let ret_ty = self
            .typed
            .expr_types
            .get(&body)
            .copied()
            .unwrap_or(TypeTable::U64);
        let mut func = MirFn {
            def_id: None,
            symbol,
            is_export: false,
            is_test: false,
            wrap_overflow,
            param_count: sig.params.len(),
            ret_ty,
            fail_ty: None,
            locals: Vec::new(),
            blocks: Vec::new(),
            span: sig.span,
        };
        let mut builder = FnBuilder {
            lowerer: self,
            func: &mut func,
            cur_bb: BlockId(0),
            scopes: vec![HashMap::new()],
            loops: Vec::new(),
            try_scopes: Vec::new(),
            next_arena_id: 1,
            evidence: HashMap::new(),
        };
        builder.cur_bb = builder.func.new_block();

        for p in &sig.params {
            let pty = self.resolve_ast_param_ty(p.ty);
            let lid = builder.func.new_local(
                Some(p.name),
                pty,
                self.classify_ty(pty),
                true,
                p.mode == PassMode::Mut,
                p.span,
            );
            builder.bind(p.name, lid);
        }
        for &(lname, _, linit) in lets {
            let lty = self
                .typed
                .expr_types
                .get(&linit)
                .copied()
                .unwrap_or(TypeTable::U64);
            let init_op = builder.lower_expr(linit);
            let lid = builder.func.new_local(
                Some(lname),
                lty,
                self.classify_ty(lty),
                false,
                false,
                self.arena.exprs[linit].span,
            );
            builder.push_stmt(MirStmt::Assign {
                dst: Place::local(lid),
                rvalue: MirRvalue::Use(init_op),
                span: self.arena.exprs[linit].span,
            });
            builder.bind(lname, lid);
        }

        let ret_op = builder.lower_expr(body);
        if matches!(
            builder.func.blocks[builder.cur_bb.0 as usize].term,
            Terminator::Unreachable
        ) {
            builder.func.blocks[builder.cur_bb.0 as usize].term = Terminator::Return {
                value: ret_op,
                span: self.arena.exprs[body].span,
            };
        }
        func
    }

    fn resolve_ast_param_ty(&self, tid: TypeId) -> TyId {
        if let TypeKind::Path { segments, .. } = &self.arena.types[tid].kind {
            if segments.len() == 1 {
                return match self.interner.resolve(segments[0]) {
                    "bool" => TypeTable::BOOL,
                    "u8" => TypeTable::U8,
                    "u16" => TypeTable::U16,
                    "u32" => TypeTable::U32,
                    "u64" => TypeTable::U64,
                    "i8" => TypeTable::I8,
                    "i16" => TypeTable::I16,
                    "i32" => TypeTable::I32,
                    "i64" => TypeTable::I64,
                    "f32" => TypeTable::F32,
                    "f64" => TypeTable::F64,
                    "str" => TypeTable::STR,
                    _ => TypeTable::U64,
                };
            }
        }
        TypeTable::U64
    }

    pub fn classify_ty(&self, ty: TyId) -> OwnershipClass {
        let r = self.typed.types.shallow_resolve(ty);
        match self.typed.types.get(r) {
            Ty::Unit
            | Ty::Never
            | Ty::Bool
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::F32
            | Ty::F64
            | Ty::Slice { is_mut: false, .. }
            | Ty::View(_)
            | Ty::Fn { .. }
            | Ty::InferInt(_)
            | Ty::InferFloat(_) => OwnershipClass::Copy,
            Ty::Array { elem, .. } => self.classify_ty(*elem),
            Ty::Tuple(es) => {
                if es.iter().any(|&e| self.classify_ty(e) == OwnershipClass::Linear) {
                    OwnershipClass::Linear
                } else if es.iter().all(|&e| self.classify_ty(e) == OwnershipClass::Copy) {
                    OwnershipClass::Copy
                } else {
                    OwnershipClass::Affine
                }
            }
            Ty::Nominal { def, .. } => {
                if let Some(d) = self.index.defs.get(def) {
                    if d.is_linear {
                        return OwnershipClass::Linear;
                    }
                    if d.copy_derived
                        || self
                            .typed
                            .derived_traits
                            .get(def)
                            .is_some_and(|s| s.contains(&BuiltinDerive::Copy))
                    {
                        return OwnershipClass::Copy;
                    }
                }
                OwnershipClass::Affine
            }
            _ => OwnershipClass::Affine,
        }
    }
}

fn has_attr(interner: &Interner, attrs: &[Attr], target: &str) -> bool {
    attrs
        .iter()
        .any(|a| join_syms(interner, &a.path) == target)
}

fn has_overflow_wrap(interner: &Interner, attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| {
        join_syms(interner, &a.path) == "overflow"
            && a.args.iter().any(|arg| match arg {
                AttrArg::Path(p) => join_syms(interner, p) == "wrap",
                _ => false,
            })
    })
}

struct FnBuilder<'a, 'b> {
    lowerer: &'a MirLowerer<'a>,
    func: &'b mut MirFn,
    cur_bb: BlockId,
    scopes: Vec<HashMap<Sym, LocalId>>,
    loops: Vec<LoopCtx>,
    try_scopes: Vec<TryCatchCtx>,
    next_arena_id: u32,
    evidence: HashMap<String, String>,
}

impl<'a, 'b> FnBuilder<'a, 'b> {
    fn expr_ty(&self, id: ExprId) -> TyId {
        self.lowerer.typed.expr_types.get(&id).copied().unwrap_or(TypeTable::U64)
    }

    fn temp_local(&mut self, ty: TyId, span: Span) -> LocalId {
        self.func.new_local(None, ty, self.lowerer.classify_ty(ty), false, false, span)
    }

    fn push_stmt(&mut self, stmt: MirStmt) {
        self.func.blocks[self.cur_bb.0 as usize].stmts.push(stmt);
    }

    fn assign_place(&mut self, dst: Place, rvalue: MirRvalue, span: Span) {
        self.push_stmt(MirStmt::Assign { dst, rvalue, span });
    }

    fn assign_local(&mut self, dst: LocalId, rvalue: MirRvalue, span: Span) {
        self.assign_place(Place::local(dst), rvalue, span);
    }

    fn eval_to_temp(&mut self, ty: TyId, span: Span, rvalue: MirRvalue) -> Operand {
        let dst = self.temp_local(ty, span);
        self.assign_local(dst, rvalue, span);
        Operand::Copy(Place::local(dst))
    }

    fn bind_new_local(&mut self, name: Sym, ty: TyId, rvalue: MirRvalue, span: Span) -> LocalId {
        let lid = self.func.new_local(Some(name), ty, self.lowerer.classify_ty(ty), false, false, span);
        self.assign_local(lid, rvalue, span);
        self.bind(name, lid);
        lid
    }

    fn goto_if_open(&mut self, target: BlockId) {
        if matches!(self.func.blocks[self.cur_bb.0 as usize].term, Terminator::Unreachable) {
            self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(target);
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, sym: Sym, id: LocalId) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(sym, id);
        }
    }

    fn lookup(&self, sym: Sym) -> Option<LocalId> {
        self.scopes.iter().rev().find_map(|s| s.get(&sym).copied())
    }

    fn lower_expr(&mut self, expr_id: ExprId) -> Operand {
        let expr = &self.lowerer.arena.exprs[expr_id];
        let span = expr.span;
        let ty = self.expr_ty(expr_id);

        match &expr.kind {
            ExprKind::Unit => Operand::Unit,
            ExprKind::Bool(b) => Operand::ConstBool(*b),
            ExprKind::Char(c) => Operand::ConstInt(i128::from(*c), ty),
            ExprKind::Int { value, .. } => Operand::ConstInt(*value as i128, ty),
            ExprKind::Float { value, .. } => Operand::ConstFloat(*value, ty),
            ExprKind::Str(s) => Operand::ConstStr(s.clone()),
            ExprKind::ByteStr(b) => Operand::ConstBytes(b.clone()),
            ExprKind::InterpStr(segs) => {
                let dst = self.temp_local(TypeTable::STR, span);
                self.assign_local(dst, MirRvalue::Use(Operand::ConstStr(String::new())), span);
                for seg in segs {
                    let (intr, arg) = match seg {
                        StringSegment::Literal(lit) => ("str_push_str", Operand::ConstStr(lit.clone())),
                        StringSegment::Expr(sub) => {
                            let op = self.lower_expr(*sub);
                            let intr = if self.expr_ty(*sub) == TypeTable::STR { "str_push_str" } else { "str_push_u64" };
                            (intr, op)
                        }
                    };
                    self.push_stmt(MirStmt::Call {
                        dst: None,
                        failable: None,
                        callee: MirCallee::Intrinsic(intr.to_owned()),
                        args: vec![Operand::MutAddr(Place::local(dst)), arg],
                        span,
                    });
                }
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Path { segments, .. } => {
                if let Some(place) = self.try_lower_place(expr_id) {
                    return Operand::Copy(place);
                }
                let last = self.lowerer.interner.resolve(*segments.last().unwrap());
                for (_, item) in self.lowerer.arena.items.iter() {
                    if let ItemKind::Const { name, value, .. } = &item.kind {
                        if self.lowerer.interner.resolve(*name) == last {
                            return self.lower_expr(*value);
                        }
                    }
                }
                Operand::Unit
            }
            ExprKind::Unary { op, expr: sub } => {
                let operand = self.lower_expr(*sub);
                self.eval_to_temp(ty, span, MirRvalue::Unary { op: *op, operand })
            }
            ExprKind::Binary { op: op @ (BinOp::And | BinOp::Or), lhs, rhs } => {
                // Short-circuit `&&` and `||` CFG lowering so guarded indexing (`i + 1 < n && a[i + 1]`) never evaluates RHS out-of-bounds!
                let l_val = self.lower_expr(*lhs);
                let res_loc = self.temp_local(TypeTable::BOOL, span);
                let rhs_bb = self.func.new_block();
                let short_bb = self.func.new_block();
                let join_bb = self.func.new_block();
                let (then_bb, else_bb, short_val) = if *op == BinOp::And {
                    (rhs_bb, short_bb, false)
                } else {
                    (short_bb, rhs_bb, true)
                };
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Branch { cond: l_val, then_bb, else_bb, span };
                self.cur_bb = short_bb;
                self.assign_local(res_loc, MirRvalue::Use(Operand::ConstBool(short_val)), span);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(join_bb);

                self.cur_bb = rhs_bb;
                let r_val = self.lower_expr(*rhs);
                self.assign_local(res_loc, MirRvalue::Use(r_val), span);
                self.goto_if_open(join_bb);
                self.cur_bb = join_bb;
                Operand::Copy(Place::local(res_loc))
            }
            ExprKind::Binary { op: BinOp::Coalesce, lhs, rhs } => {
                let l_place = self.lower_to_place(*lhs);
                let tag_op = self.eval_to_temp(TypeTable::U32, span, MirRvalue::EnumTag(l_place.clone()));
                let is_some = self.eval_to_temp(
                    TypeTable::BOOL,
                    span,
                    MirRvalue::Binary {
                        op: BinOp::Ne,
                        lhs: tag_op,
                        rhs: Operand::ConstInt(0, TypeTable::U32),
                        checked: false,
                        proven_no_overflow: true,
                    },
                );
                let (some_bb, none_bb, join_bb) = (self.func.new_block(), self.func.new_block(), self.func.new_block());
                let res_loc = self.temp_local(ty, span);
                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::Branch { cond: is_some, then_bb: some_bb, else_bb: none_bb, span };
                self.cur_bb = some_bb;
                self.assign_local(
                    res_loc,
                    MirRvalue::EnumPayload { place: l_place, variant: "Some".to_owned(), field_idx: 0 },
                    span,
                );
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(join_bb);
                self.cur_bb = none_bb;
                let r_val = self.lower_expr(*rhs);
                self.assign_local(res_loc, MirRvalue::Use(r_val), span);
                self.goto_if_open(join_bb);
                self.cur_bb = join_bb;
                Operand::Copy(Place::local(res_loc))
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l, r) = (self.lower_expr(*lhs), self.lower_expr(*rhs));
                let checked = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul)
                    && self.lowerer.typed.types.get(ty).is_int()
                    && !self.func.wrap_overflow;
                self.eval_to_temp(
                    ty,
                    span,
                    MirRvalue::Binary { op: *op, lhs: l, rhs: r, checked, proven_no_overflow: !checked },
                )
            }
            ExprKind::Assign { op, target, value } => {
                if *op == AssignOp::Assign
                    && self.expr_ty(*target) == TypeTable::STR
                    && matches!(&self.lowerer.arena.exprs[*value].kind, ExprKind::Str(s) if s.is_empty())
                {
                    if let Some(place) = self.try_lower_place(*target) {
                        self.push_stmt(MirStmt::Call {
                            dst: None,
                            failable: None,
                            callee: MirCallee::Intrinsic("str_clear".to_owned()),
                            args: vec![Operand::MutAddr(place)],
                            span,
                        });
                        return Operand::Unit;
                    }
                }
                let val_op = self.lower_expr(*value);
                if let Some(place) = self.try_lower_place(*target) {
                    if *op == AssignOp::Assign {
                        self.assign_place(place, MirRvalue::Use(val_op), span);
                    } else {
                        let bin = match op {
                            AssignOp::AddAssign => BinOp::Add,
                            AssignOp::SubAssign => BinOp::Sub,
                            AssignOp::MulAssign => BinOp::Mul,
                            AssignOp::DivAssign => BinOp::Div,
                            AssignOp::RemAssign => BinOp::Rem,
                            AssignOp::BitOrAssign => BinOp::BitOr,
                            AssignOp::BitAndAssign => BinOp::BitAnd,
                            AssignOp::BitXorAssign => BinOp::BitXor,
                            AssignOp::ShlAssign => BinOp::Shl,
                            AssignOp::ShrAssign => BinOp::Shr,
                            AssignOp::Assign => unreachable!(),
                        };
                        let t_ty = self.expr_ty(*target);
                        let checked = matches!(bin, BinOp::Add | BinOp::Sub | BinOp::Mul)
                            && self.lowerer.typed.types.get(t_ty).is_int()
                            && !self.func.wrap_overflow;
                        let tmp = self.eval_to_temp(
                            t_ty,
                            span,
                            MirRvalue::Binary {
                                op: bin,
                                lhs: Operand::Copy(place.clone()),
                                rhs: val_op,
                                checked,
                                proven_no_overflow: !checked,
                            },
                        );
                        self.assign_place(place, MirRvalue::Use(tmp), span);
                    }
                }
                Operand::Unit
            }
            ExprKind::StructLit { path, fields, spread, .. } => {
                let sname = join_syms(self.lowerer.interner, path);
                let _ = spread.map(|s| self.lower_expr(s));
                let mut ops = Vec::with_capacity(fields.len());
                let mut named_ops: HashMap<String, Operand> = HashMap::new();
                for &(fname, v_opt) in fields {
                    let op = if let Some(vid) = v_opt {
                        self.lower_expr(vid)
                    } else if let Some(lid) = self.lookup(fname) {
                        Operand::Copy(Place::local(lid))
                    } else {
                        Operand::Unit
                    };
                    named_ops.insert(self.lowerer.interner.resolve(fname).to_owned(), op.clone());
                    ops.push(op);
                }
                let def = match self.lowerer.typed.types.get(self.lowerer.typed.types.shallow_resolve(ty)) {
                    Ty::Nominal { def, .. } => Some(*def),
                    _ => None,
                };
                if let Some(edef) = def {
                    if let Some(vars) = self.lowerer.typed.enum_variants.get(&edef) {
                        let vname = self.lowerer.interner.resolve(*path.last().unwrap()).to_owned();
                        let (_, ename, discr) = self.resolve_variant_discriminant(ty, &vname);
                        if let Some((_, vfs)) = vars.iter().find(|(n, _)| *n == vname) {
                            let ordered: Vec<Operand> = vfs
                                .iter()
                                .enumerate()
                                .map(|(i, (fn_opt, _))| {
                                    fn_opt
                                        .as_ref()
                                        .and_then(|n| named_ops.get(n).cloned())
                                        .or_else(|| ops.get(i).cloned())
                                        .unwrap_or(Operand::Unit)
                                })
                                .collect();
                            return self.eval_to_temp(
                                ty,
                                span,
                                MirRvalue::AggregateEnum { def: Some(edef), enum_name: ename, variant: vname, discriminant: discr, fields: ordered },
                            );
                        }
                    }
                }
                self.eval_to_temp(ty, span, MirRvalue::AggregateStruct { def, name: sname, fields: ops })
            }
            ExprKind::LeadingDotVariant { variant, args, named } => {
                let vname = self.lowerer.interner.resolve(*variant).to_owned();
                let mut fops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                for &(_, e_opt) in named {
                    if let Some(e) = e_opt {
                        fops.push(self.lower_expr(e));
                    }
                }
                let (def, ename, discr) = self.resolve_variant_discriminant(ty, &vname);
                self.eval_to_temp(
                    ty,
                    span,
                    MirRvalue::AggregateEnum { def, enum_name: ename, variant: vname, discriminant: discr, fields: fops },
                )
            }
            ExprKind::Tuple(elems) => {
                let ops = elems.iter().map(|&e| self.lower_expr(e)).collect();
                self.eval_to_temp(ty, span, MirRvalue::AggregateTuple(ops))
            }
            ExprKind::ArrayLit(elems) => {
                let ops = elems.iter().map(|&e| self.lower_expr(e)).collect();
                self.eval_to_temp(ty, span, MirRvalue::AggregateArray(ops))
            }
            ExprKind::ArrayRepeat { elem, count } => {
                let e = self.lower_expr(*elem);
                let n = match self.lowerer.arena.exprs[*count].kind {
                    ExprKind::Int { value, .. } => value as usize,
                    _ => 1,
                };
                self.eval_to_temp(ty, span, MirRvalue::AggregateArray(vec![e; n.min(65_536)]))
            }
            ExprKind::Field { base, field } => {
                let fname = self.lowerer.interner.resolve(*field).to_owned();
                let b_place = self.lower_to_place(*base);
                if fname == "len" {
                    self.eval_to_temp(ty, span, MirRvalue::Len(b_place))
                } else {
                    let fidx = self.field_index(self.expr_ty(*base), &fname);
                    let mut p = b_place;
                    p.proj.push(Projection::Field(fidx, fname));
                    self.eval_to_temp(ty, span, MirRvalue::Use(Operand::Copy(p)))
                }
            }
            ExprKind::Index { base, index } => {
                let b_place = self.lower_to_place(*base);
                let idx_op = self.lower_expr(*index);
                let idx_loc = self.materialize_in_local(idx_op, TypeTable::U64, span);
                let len_op = self.eval_to_temp(TypeTable::U64, span, MirRvalue::Len(b_place.clone()));
                self.push_stmt(MirStmt::BoundsCheck {
                    index: Operand::Copy(Place::local(idx_loc)),
                    len: len_op,
                    proven_safe: false,
                    span,
                });
                let mut elem_place = b_place;
                elem_place.proj.push(Projection::Index(idx_loc));
                self.eval_to_temp(ty, span, MirRvalue::Use(Operand::Copy(elem_place)))
            }
            ExprKind::Call { callee, args, .. } => self.lower_call(expr_id, *callee, args, ty, span),
            ExprKind::MethodCall { receiver, method, args, .. } => {
                self.lower_method_call(expr_id, *receiver, *method, args, ty, span)
            }
            ExprKind::Block { stmts, tail } => {
                self.push_scope();
                for &sid in stmts {
                    self.lower_stmt(sid);
                }
                let out = tail.map(|t| self.lower_expr(t)).unwrap_or(Operand::Unit);
                self.pop_scope();
                out
            }
            ExprKind::If { cond, then_branch, else_branch } => {
                let cond_op = self.lower_expr(*cond);
                let (then_bb, else_bb, join_bb) = (self.func.new_block(), self.func.new_block(), self.func.new_block());
                let res_loc = (ty != TypeTable::UNIT).then(|| self.temp_local(ty, span));

                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::Branch { cond: cond_op, then_bb, else_bb, span };

                self.cur_bb = then_bb;
                let tv = self.lower_expr(*then_branch);
                if let Some(rl) = res_loc {
                    self.assign_local(rl, MirRvalue::Use(tv), span);
                }
                self.goto_if_open(join_bb);

                self.cur_bb = else_bb;
                if let Some(eb) = else_branch {
                    let ev = self.lower_expr(*eb);
                    if let Some(rl) = res_loc {
                        self.assign_local(rl, MirRvalue::Use(ev), span);
                    }
                }
                self.goto_if_open(join_bb);

                self.cur_bb = join_bb;
                res_loc.map(|r| Operand::Copy(Place::local(r))).unwrap_or(Operand::Unit)
            }
            ExprKind::While { cond, body } => {
                let (header_bb, body_bb, exit_bb) = (self.func.new_block(), self.func.new_block(), self.func.new_block());
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                let c = self.lower_expr(*cond);
                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::Branch { cond: c, then_bb: body_bb, else_bb: exit_bb, span };

                self.loops.push(LoopCtx { header_bb, exit_bb, state_locals: Vec::new(), result_local: None });
                self.cur_bb = body_bb;
                let _ = self.lower_expr(*body);
                self.goto_if_open(header_bb);
                self.loops.pop();
                self.cur_bb = exit_bb;
                Operand::Unit
            }
            ExprKind::For { var, iter, body, .. } => {
                let (start_op, end_loc, slice_place) = match &self.lowerer.arena.exprs[*iter].kind {
                    ExprKind::Range { start, end, inclusive } => {
                        let s = start.map(|st| self.lower_expr(st)).unwrap_or(Operand::ConstInt(0, TypeTable::U64));
                        let e_raw = end.map(|en| self.lower_expr(en)).unwrap_or(Operand::ConstInt(0, TypeTable::U64));
                        let e_loc = if *inclusive {
                            let tmp = self.temp_local(TypeTable::U64, span);
                            self.assign_local(
                                tmp,
                                MirRvalue::Binary {
                                    op: BinOp::Add,
                                    lhs: e_raw,
                                    rhs: Operand::ConstInt(1, TypeTable::U64),
                                    checked: false,
                                    proven_no_overflow: true,
                                },
                                span,
                            );
                            tmp
                        } else {
                            self.materialize_in_local(e_raw, TypeTable::U64, span)
                        };
                        (s, e_loc, None)
                    }
                    _ => {
                        let sp = self.lower_to_place(*iter);
                        let len_loc = self.temp_local(TypeTable::U64, span);
                        self.assign_local(len_loc, MirRvalue::Len(sp.clone()), span);
                        (Operand::ConstInt(0, TypeTable::U64), len_loc, Some(sp))
                    }
                };

                let idx_loc = self.temp_local(TypeTable::U64, span);
                self.assign_local(idx_loc, MirRvalue::Use(start_op), span);

                let (header_bb, body_bb, exit_bb) = (self.func.new_block(), self.func.new_block(), self.func.new_block());
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                let cond_op = self.eval_to_temp(
                    TypeTable::BOOL,
                    span,
                    MirRvalue::Binary {
                        op: BinOp::Lt,
                        lhs: Operand::Copy(Place::local(idx_loc)),
                        rhs: Operand::Copy(Place::local(end_loc)),
                        checked: false,
                        proven_no_overflow: true,
                    },
                );
                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::Branch { cond: cond_op, then_bb: body_bb, else_bb: exit_bb, span };

                self.cur_bb = body_bb;
                self.push_scope();
                if let Some(mut ep) = slice_place {
                    let elem_ty = match self.lowerer.typed.types.get(self.expr_ty(*iter)) {
                        Ty::Slice { elem, .. } | Ty::Array { elem, .. } => *elem,
                        Ty::Nominal { args, .. } if !args.is_empty() => args[0],
                        _ => TypeTable::U64,
                    };
                    ep.proj.push(Projection::Index(idx_loc));
                    self.bind_new_local(*var, elem_ty, MirRvalue::Use(Operand::Copy(ep)), span);
                } else {
                    self.bind(*var, idx_loc);
                }

                self.loops.push(LoopCtx { header_bb, exit_bb, state_locals: Vec::new(), result_local: None });
                let _ = self.lower_expr(*body);
                self.loops.pop();
                self.pop_scope();

                if matches!(self.func.blocks[self.cur_bb.0 as usize].term, Terminator::Unreachable) {
                    let next_op = self.eval_to_temp(
                        TypeTable::U64,
                        span,
                        MirRvalue::Binary {
                            op: BinOp::Add,
                            lhs: Operand::Copy(Place::local(idx_loc)),
                            rhs: Operand::ConstInt(1, TypeTable::U64),
                            checked: !self.func.wrap_overflow,
                            proven_no_overflow: self.func.wrap_overflow,
                        },
                    );
                    self.assign_local(idx_loc, MirRvalue::Use(next_op), span);
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                }

                self.cur_bb = exit_bb;
                Operand::Unit
            }
            ExprKind::Loop { bindings, body } => {
                self.push_scope();
                let mut state_locals = Vec::with_capacity(bindings.len());
                for b in bindings {
                    let init_op = self.lower_expr(b.init);
                    let bty = self.expr_ty(b.init);
                    state_locals.push(self.bind_new_local(b.name, bty, MirRvalue::Use(init_op), span));
                }
                let res_loc = (ty != TypeTable::UNIT).then(|| self.temp_local(ty, span));
                let (header_bb, exit_bb) = (self.func.new_block(), self.func.new_block());
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                self.loops.push(LoopCtx { header_bb, exit_bb, state_locals, result_local: res_loc });
                let _ = self.lower_expr(*body);
                self.loops.pop();
                self.goto_if_open(header_bb);
                self.pop_scope();
                self.cur_bb = exit_bb;
                res_loc.map(|r| Operand::Copy(Place::local(r))).unwrap_or(Operand::Unit)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr_place = self.lower_to_place(*scrutinee);
                let tag_op = self.eval_to_temp(TypeTable::U32, span, MirRvalue::EnumTag(scr_place.clone()));
                let scr_ty = self.expr_ty(*scrutinee);
                let join_bb = self.func.new_block();
                let res_loc = (ty != TypeTable::UNIT).then(|| self.temp_local(ty, span));

                let mut targets = Vec::new();
                let mut otherwise_bb = None;
                let mut arm_blocks = Vec::with_capacity(arms.len());

                for arm in arms {
                    let abb = self.func.new_block();
                    arm_blocks.push((abb, arm));
                    match &self.lowerer.arena.pats[arm.pat].kind {
                        PatKind::Variant { variant, .. } => {
                            let vname = self.lowerer.interner.resolve(*variant);
                            let (_, _, discr) = self.resolve_variant_discriminant(scr_ty, vname);
                            targets.push((i128::from(discr), abb));
                        }
                        PatKind::LitInt(v) => targets.push((*v, abb)),
                        _ if otherwise_bb.is_none() => otherwise_bb = Some(abb),
                        _ => {}
                    }
                }
                let fallback = otherwise_bb.or_else(|| arm_blocks.last().map(|&(b, _)| b)).unwrap_or(join_bb);
                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::SwitchInt { discr: tag_op, targets, otherwise: fallback, span };

                for (abb, arm) in arm_blocks {
                    self.cur_bb = abb;
                    self.push_scope();
                    self.bind_arm_pattern(arm.pat, &scr_place, scr_ty, span);
                    let av = self.lower_expr(arm.body);
                    if let Some(rl) = res_loc {
                        self.assign_local(rl, MirRvalue::Use(av), arm.span);
                    }
                    self.goto_if_open(join_bb);
                    self.pop_scope();
                }

                self.cur_bb = join_bb;
                res_loc.map(|r| Operand::Copy(Place::local(r))).unwrap_or(Operand::Unit)
            }
            ExprKind::Provide { bindings, body } => {
                let prev_ev = self.evidence.clone();
                for b in bindings {
                    let lname = join_syms(self.lowerer.interner, &b.layer);
                    if let Some(svc_path) = &b.service {
                        self.evidence.insert(join_syms(self.lowerer.interner, svc_path), lname);
                    } else if let Some(ldef) = self.lowerer.typed.layers.get(&lname) {
                        for svc in &ldef.services {
                            self.evidence.insert(svc.clone(), lname.clone());
                        }
                    }
                }
                let uses_arena = bindings.iter().any(|b| {
                    matches!(join_syms(self.lowerer.interner, &b.layer).as_str(), "Arena" | "std.mem.Arena")
                });
                let region = uses_arena.then(|| {
                    let r = self.next_arena_id;
                    self.next_arena_id += 1;
                    self.push_stmt(MirStmt::ArenaEnter { region: r, span });
                    r
                });
                let out = self.lower_expr(*body);
                if let Some(r) = region {
                    self.push_stmt(MirStmt::ArenaLeave { region: r, span });
                }
                self.evidence = prev_ev;
                out
            }
            ExprKind::Return(val) => {
                let value = val.map(|v| self.lower_expr(v)).unwrap_or(Operand::Unit);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Return { value, span };
                self.cur_bb = self.func.new_block();
                Operand::Unit
            }
            ExprKind::Break(val) => {
                let v = val.map(|e| self.lower_expr(e));
                if let Some(lctx) = self.loops.last().cloned() {
                    if let (Some(rl), Some(op)) = (lctx.result_local, v) {
                        self.assign_local(rl, MirRvalue::Use(op), span);
                    }
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(lctx.exit_bb);
                    self.cur_bb = self.func.new_block();
                }
                Operand::Unit
            }
            ExprKind::Continue(args) => {
                let next_vals: Vec<Operand> = args.iter().map(|&a| self.lower_expr(a)).collect();
                if let Some(lctx) = self.loops.last().cloned() {
                    for (loc, op) in lctx.state_locals.iter().zip(next_vals) {
                        self.assign_local(*loc, MirRvalue::Use(op), span);
                    }
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(lctx.header_bb);
                    self.cur_bb = self.func.new_block();
                }
                Operand::Unit
            }
            ExprKind::Fail(err) => {
                let error = self.lower_expr(*err);
                if let Some(tctx) = self.try_scopes.last().cloned() {
                    if tctx.err_ty == self.expr_ty(*err) {
                        self.assign_local(tctx.err_local, MirRvalue::Use(error), span);
                    }
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(tctx.catch_bb);
                } else {
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Fail { error, span };
                }
                self.cur_bb = self.func.new_block();
                Operand::Unit
            }
            ExprKind::TryPropagate(inner) => self.lower_expr(*inner),
            ExprKind::Catch { expr: inner, arms } => {
                let raw_err_ty = self
                    .lowerer
                    .typed
                    .catch_err_types
                    .get(&expr_id)
                    .copied()
                    .map(|t| self.lowerer.typed.types.shallow_resolve(t))
                    .unwrap_or(TypeTable::U8);
                let err_ty = if matches!(self.lowerer.typed.types.get(raw_err_ty), Ty::InferVar(_) | Ty::Unknown) {
                    TypeTable::U8
                } else {
                    raw_err_ty
                };
                let err_local = self.temp_local(err_ty, span);
                self.assign_local(err_local, MirRvalue::Use(Operand::ConstInt(0, TypeTable::U8)), span);
                let res_loc = (ty != TypeTable::UNIT).then(|| self.temp_local(ty, span));
                let (catch_bb, join_bb) = (self.func.new_block(), self.func.new_block());

                self.try_scopes.push(TryCatchCtx { err_local, err_ty, catch_bb });
                let ok_val = self.lower_expr(*inner);
                self.try_scopes.pop();
                if let Some(rl) = res_loc {
                    self.assign_local(rl, MirRvalue::Use(ok_val), span);
                }
                self.goto_if_open(join_bb);

                self.cur_bb = catch_bb;
                let scr_place = Place::local(err_local);
                let tag_op = self.eval_to_temp(TypeTable::U32, span, MirRvalue::EnumTag(scr_place.clone()));
                let mut targets = Vec::new();
                let mut otherwise_bb = None;
                let mut arm_blocks = Vec::with_capacity(arms.len());
                for arm in arms {
                    let abb = self.func.new_block();
                    arm_blocks.push((abb, arm));
                    match &self.lowerer.arena.pats[arm.pat].kind {
                        PatKind::Variant { variant, .. } => {
                            let vname = self.lowerer.interner.resolve(*variant);
                            let (_, _, discr) = self.resolve_variant_discriminant(err_ty, vname);
                            targets.push((i128::from(discr), abb));
                        }
                        PatKind::LitInt(v) => targets.push((*v, abb)),
                        _ if otherwise_bb.is_none() => otherwise_bb = Some(abb),
                        _ => {}
                    }
                }
                let fallback = otherwise_bb.or_else(|| arm_blocks.last().map(|&(b, _)| b)).unwrap_or(join_bb);
                self.func.blocks[self.cur_bb.0 as usize].term =
                    Terminator::SwitchInt { discr: tag_op, targets, otherwise: fallback, span };

                for (abb, arm) in arm_blocks {
                    self.cur_bb = abb;
                    self.push_scope();
                    self.bind_arm_pattern(arm.pat, &scr_place, err_ty, arm.span);
                    let av = self.lower_expr(arm.body);
                    if let Some(rl) = res_loc {
                        self.assign_local(rl, MirRvalue::Use(av), arm.span);
                    }
                    self.goto_if_open(join_bb);
                    self.pop_scope();
                }

                self.cur_bb = join_bb;
                res_loc.map(|r| Operand::Copy(Place::local(r))).unwrap_or(Operand::Unit)
            }
            _ => Operand::Unit,
        }
    }

    fn emit_failable_call(
        &mut self,
        ret_ty: TyId,
        err_ty: TyId,
        callee: MirCallee,
        args: Vec<Operand>,
        span: Span,
    ) -> Operand {
        let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
        let flag_loc = self.temp_local(TypeTable::BOOL, span);
        let err_loc = self.temp_local(err_ty, span);
        self.push_stmt(MirStmt::Call {
            dst: dst.map(Place::local),
            failable: Some((flag_loc, err_loc)),
            callee,
            args,
            span,
        });
        let (err_bb, ok_bb) = (self.func.new_block(), self.func.new_block());
        self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Branch {
            cond: Operand::Copy(Place::local(flag_loc)),
            then_bb: err_bb,
            else_bb: ok_bb,
            span,
        };
        self.cur_bb = err_bb;
        if let Some(tctx) = self.try_scopes.last().cloned() {
            if tctx.err_ty == err_ty {
                self.assign_local(tctx.err_local, MirRvalue::Use(Operand::Copy(Place::local(err_loc))), span);
            }
            self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(tctx.catch_bb);
        } else {
            self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Fail {
                error: Operand::Copy(Place::local(err_loc)),
                span,
            };
        }
        self.cur_bb = ok_bb;
        dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit)
    }

    fn lower_stmt(&mut self, sid: StmtId) {
        let stmt = &self.lowerer.arena.stmts[sid];
        match &stmt.kind {
            StmtKind::Let { pat, init, .. } => {
                let val = self.lower_expr(*init);
                let ty = self.expr_ty(*init);
                if let PatKind::Bind { name, .. } = self.lowerer.arena.pats[*pat].kind {
                    self.bind_new_local(name, ty, MirRvalue::Use(val), stmt.span);
                }
            }
            StmtKind::Assert { cond, .. } => {
                let c = self.lower_expr(*cond);
                self.push_stmt(MirStmt::Assert { cond: c, msg: "AssertionFailed", span: stmt.span });
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => {
                let _ = self.lower_expr(*expr);
            }
        }
    }

    fn lower_call(
        &mut self,
        _call_id: ExprId,
        callee: ExprId,
        args: &[CallArg],
        ret_ty: TyId,
        span: Span,
    ) -> Operand {
        let mut arg_ops = Vec::with_capacity(args.len());
        for a in args {
            let op = if a.mode == PassMode::Move {
                if let Some(p) = self.try_lower_place(a.expr) {
                    Operand::Move(p)
                } else {
                    self.lower_expr(a.expr)
                }
            } else if a.mode == PassMode::Mut {
                let aty = self.lowerer.typed.types.shallow_resolve(self.expr_ty(a.expr));
                if !matches!(self.lowerer.typed.types.get(aty), Ty::Slice { .. }) {
                    if let Some(p) = self.try_lower_place(a.expr) {
                        Operand::MutAddr(p)
                    } else {
                        self.lower_expr(a.expr)
                    }
                } else {
                    self.lower_expr(a.expr)
                }
            } else {
                self.lower_expr(a.expr)
            };
            arg_ops.push(op);
        }

        let mut callee_def = None;
        let sym = if let ExprKind::Path { segments, .. } = &self.lowerer.arena.exprs[callee].kind {
            let raw_name = join_syms(self.lowerer.interner, segments);
            if let Some((def_opt, _, _, _)) = self.lowerer.fn_decls.get(&raw_name) {
                callee_def = *def_opt;
            }
            if !self.evidence.is_empty() {
                if let Some((def_opt, wrap, decl_sig, decl_body)) =
                    self.lowerer.fn_decls.get(&raw_name).cloned()
                {
                    if !decl_sig.needs.is_empty() {
                        let mut ev_pairs: Vec<_> = self.evidence.iter().collect();
                        ev_pairs.sort_by_key(|(k, _)| (*k).clone());
                        let ev_tag = ev_pairs
                            .iter()
                            .map(|(_, l)| l.replace('.', "_"))
                            .collect::<Vec<_>>()
                            .join("_");
                        let spec_sym = format!("{}__ev__{ev_tag}", raw_name.replace('.', "__"));
                        if !self.lowerer.specialized_fns.borrow().contains_key(&spec_sym) {
                            let placeholder = MirFn {
                                def_id: def_opt,
                                symbol: spec_sym.clone(),
                                param_count: 0,
                                ret_ty: TypeTable::UNIT,
                                fail_ty: None,
                                locals: Vec::new(),
                                blocks: Vec::new(),
                                wrap_overflow: wrap,
                                is_test: false,
                                is_export: false,
                                span,
                            };
                            self.lowerer.specialized_fns.borrow_mut().insert(spec_sym.clone(), placeholder);
                            let spec_fn = self.lowerer.lower_fn_with_evidence(
                                def_opt,
                                spec_sym.clone(),
                                wrap,
                                &decl_sig,
                                decl_body,
                                self.evidence.clone(),
                            );
                            self.lowerer.specialized_fns.borrow_mut().insert(spec_sym.clone(), spec_fn);
                        }
                        spec_sym
                    } else {
                        raw_name.replace('.', "__")
                    }
                } else {
                    raw_name.replace('.', "__")
                }
            } else {
                raw_name.replace('.', "__")
            }
        } else {
            "indirect_call".to_owned()
        };

        let callee_fail_ty = callee_def
            .and_then(|d| self.lowerer.typed.fn_sigs.get(&d))
            .and_then(|s| s.fails.first().copied());
        if let Some(err_ty) = callee_fail_ty {
            return self.emit_failable_call(
                ret_ty,
                err_ty,
                MirCallee::Direct { def: callee_def, symbol: sym },
                arg_ops,
                span,
            );
        }

        let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
        self.push_stmt(MirStmt::Call {
            dst: dst.map(Place::local),
            failable: None,
            callee: MirCallee::Direct { def: callee_def, symbol: sym },
            args: arg_ops,
            span,
        });
        dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit)
    }

    fn lower_method_call(
        &mut self,
        call_id: ExprId,
        receiver: ExprId,
        method: Sym,
        args: &[CallArg],
        ret_ty: TyId,
        span: Span,
    ) -> Operand {
        let mname = self.lowerer.interner.resolve(method).to_owned();

        // Zero-vtable static service -> layer dispatch (both direct `provide` and monomorphized evidence)!
        let resolved_layer_op = self
            .lowerer
            .typed
            .static_service_calls
            .get(&call_id)
            .cloned()
            .or_else(|| {
                if let ExprKind::Path { segments, .. } = &self.lowerer.arena.exprs[receiver].kind {
                    let svc_name = join_syms(self.lowerer.interner, segments);
                    self.evidence.get(&svc_name).map(|lname| (lname.clone(), mname.clone()))
                } else {
                    None
                }
            });
        if let Some((layer_name, op_name)) = resolved_layer_op {
            let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
            let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
            self.push_stmt(MirStmt::Call {
                dst: dst.map(Place::local),
                failable: None,
                callee: MirCallee::StaticLayerOp {
                    layer: layer_name,
                    op: op_name,
                    state_args: Vec::new(),
                },
                args: arg_ops,
                span,
            });
            return dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit);
        }

        // Static constructors & stdlib modules (`Vec.*`, `Bytes.*`, `std.slice.*`, `std.u64.*`, `std.num.*`, `std.bytes.*`, `std.hash.*`)
        if let ExprKind::Path { segments, .. } = &self.lowerer.arena.exprs[receiver].kind {
            let recv_path = join_syms(self.lowerer.interner, segments);
            if (recv_path == "Vec" || recv_path == "std.Vec" || recv_path == "Bytes" || recv_path == "std.bytes.Bytes")
                && matches!(mname.as_str(), "new" | "with_capacity" | "filled")
            {
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                let intr = match mname.as_str() {
                    "new" => "vec_new",
                    "with_capacity" => "vec_with_cap",
                    _ => "vec_filled",
                };
                let dst = self.temp_local(ret_ty, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic(intr.to_owned()),
                    args: arg_ops,
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if recv_path == "std.slice" && mname == "new" && args.len() == 2 {
                let len_op = self.lower_expr(args[0].expr);
                let fill_op = self.lower_expr(args[1].expr);
                let elem_ty = match self.lowerer.typed.types.get(ret_ty) {
                    Ty::Slice { elem, .. } => *elem,
                    _ => TypeTable::U64,
                };
                return self.eval_to_temp(
                    ret_ty,
                    span,
                    MirRvalue::ArenaSliceAlloc {
                        region: self.next_arena_id.saturating_sub(1).max(1),
                        elem_ty,
                        len: len_op,
                        fill: fill_op,
                    },
                );
            }
            if recv_path == "std.perf" && mname == "now_ns" {
                let dst = self.temp_local(TypeTable::U64, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic("perf_now_ns".to_owned()),
                    args: Vec::new(),
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if (recv_path == "std.sys.Stdio" || recv_path == "Stdio") && mname == "write_out" {
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    failable: None,
                    callee: MirCallee::Intrinsic("stdio_write_out".to_owned()),
                    args: arg_ops,
                    span,
                });
                return Operand::Unit;
            }
            if (recv_path == "std.sys.Stdio" || recv_path == "Stdio") && mname == "write_err" && args.len() == 1 {
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    failable: None,
                    callee: MirCallee::Intrinsic("stdio_write_err".to_owned()),
                    args: arg_ops,
                    span,
                });
                return Operand::Unit;
            }
            if recv_path == "std.sys.Env" {
                let intr = match (mname.as_str(), args.len()) {
                    ("argc", 0) => Some("env_argc"),
                    ("arg", 1) => Some("env_arg"),
                    ("var", 1) => Some("env_var"),
                    ("cwd", 0) => Some("env_cwd"),
                    _ => None,
                };
                if let Some(name) = intr {
                    let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                    let dst = self.temp_local(ret_ty, span);
                    self.push_stmt(MirStmt::Call {
                        dst: Some(Place::local(dst)),
                        failable: None,
                        callee: MirCallee::Intrinsic(name.to_owned()),
                        args: arg_ops,
                        span,
                    });
                    return Operand::Copy(Place::local(dst));
                }
            }
            if recv_path == "std.sys.Fs" {
                let intr = match (mname.as_str(), args.len()) {
                    ("exists", 1) => Some("fs_exists"),
                    ("is_dir", 1) => Some("fs_is_dir"),
                    ("read_str", 1) => Some("fs_read_str"),
                    ("write_str", 2) => Some("fs_write_str"),
                    ("mkdir_all", 1) => Some("fs_mkdir_all"),
                    ("remove", 1) => Some("fs_remove"),
                    ("list_dir", 1) => Some("fs_list_dir"),
                    _ => None,
                };
                if let Some(name) = intr {
                    let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                    let dst = self.temp_local(ret_ty, span);
                    self.push_stmt(MirStmt::Call {
                        dst: Some(Place::local(dst)),
                        failable: None,
                        callee: MirCallee::Intrinsic(name.to_owned()),
                        args: arg_ops,
                        span,
                    });
                    return Operand::Copy(Place::local(dst));
                }
            }
            if recv_path == "std.sys.Process" {
                let intr = match (mname.as_str(), args.len()) {
                    ("exec_sh", 1) => Some("process_exec_sh"),
                    ("capture_sh", 1) => Some("process_capture_sh"),
                    _ => None,
                };
                if let Some(name) = intr {
                    let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                    let dst = self.temp_local(ret_ty, span);
                    self.push_stmt(MirStmt::Call {
                        dst: Some(Place::local(dst)),
                        failable: None,
                        callee: MirCallee::Intrinsic(name.to_owned()),
                        args: arg_ops,
                        span,
                    });
                    return Operand::Copy(Place::local(dst));
                }
            }
            if recv_path == "std.u64" && mname == "popcount" && args.len() == 1 {
                let arg0 = self.lower_expr(args[0].expr);
                let dst = self.temp_local(TypeTable::U64, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic("u64_popcount".to_owned()),
                    args: vec![arg0],
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if recv_path == "std.f64" && mname == "from_bits" && args.len() == 1 {
                let arg0 = self.lower_expr(args[0].expr);
                let dst = self.temp_local(TypeTable::F64, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic("f64_from_bits".to_owned()),
                    args: vec![arg0],
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if recv_path == "std.num" && matches!(mname.as_str(), "parse_u64" | "parse_f64") && args.len() == 1 {
                let arg0 = self
                    .try_lower_place(args[0].expr)
                    .map(Operand::MutAddr)
                    .unwrap_or_else(|| self.lower_expr(args[0].expr));
                let (ok_ty, intr) = if mname == "parse_f64" {
                    (TypeTable::F64, "num_parse_f64")
                } else {
                    (TypeTable::U64, "num_parse_u64")
                };
                return self.emit_failable_call(
                    ok_ty,
                    TypeTable::U8,
                    MirCallee::Intrinsic(intr.to_owned()),
                    vec![arg0],
                    span,
                );
            }
            if recv_path == "std.text" && mname == "join_into" && args.len() == 3 {
                let bp = self.lower_to_place(args[0].expr);
                let parts_op = self.lower_expr(args[1].expr);
                let sep_op = self
                    .try_lower_place(args[2].expr)
                    .map(Operand::MutAddr)
                    .unwrap_or_else(|| self.lower_expr(args[2].expr));
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    failable: None,
                    callee: MirCallee::Intrinsic("text_join_into".to_owned()),
                    args: vec![Operand::MutAddr(bp), parts_op, sep_op],
                    span,
                });
                return Operand::Unit;
            }
            if recv_path == "std.text" && mname == "push_f64_shortest" && args.len() == 2 {
                let sp = self.lower_to_place(args[0].expr);
                let v_op = self.lower_expr(args[1].expr);
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    failable: None,
                    callee: MirCallee::Intrinsic("text_push_f64_shortest".to_owned()),
                    args: vec![Operand::MutAddr(sp), v_op],
                    span,
                });
                return Operand::Unit;
            }
            if recv_path == "std.compress" && mname == "zstd_decompress" && args.len() == 2 {
                let c_op = self.lower_expr(args[0].expr);
                let m_op = self.lower_expr(args[1].expr);
                let dst = self.temp_local(ret_ty, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic("compress_zstd_decompress".to_owned()),
                    args: vec![c_op, m_op],
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if recv_path == "std.hash" && matches!(mname.as_str(), "blake3" | "sha256") && args.len() == 1 {
                let arg0 = self.lower_expr(args[0].expr);
                let dst = self.temp_local(ret_ty, span);
                self.push_stmt(MirStmt::Call {
                    dst: Some(Place::local(dst)),
                    failable: None,
                    callee: MirCallee::Intrinsic(format!("hash_{mname}")),
                    args: vec![arg0],
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if recv_path == "std.bytes" {
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                if mname == "validate_utf8" && arg_ops.len() == 1 {
                    return self.emit_failable_call(
                        TypeTable::UNIT,
                        TypeTable::U8,
                        MirCallee::Intrinsic("bytes_validate_utf8".to_owned()),
                        arg_ops,
                        span,
                    );
                }
                let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
                self.push_stmt(MirStmt::Call {
                    dst: dst.map(Place::local),
                    failable: None,
                    callee: MirCallee::Intrinsic(format!("bytes_{mname}")),
                    args: arg_ops,
                    span,
                });
                return dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit);
            }
            if recv_path == "std.enc" {
                if mname == "hex_str" && args.len() == 1 {
                    let arg0 = self.lower_expr(args[0].expr);
                    let dst = self.temp_local(TypeTable::STR, span);
                    self.push_stmt(MirStmt::Call {
                        dst: Some(Place::local(dst)),
                        failable: None,
                        callee: MirCallee::Intrinsic("enc_hex_str".to_owned()),
                        args: vec![arg0],
                        span,
                    });
                    return Operand::Copy(Place::local(dst));
                }
                if mname == "push_hex_decoded" && args.len() == 2 {
                    let bp = self.lower_to_place(args[0].expr);
                    let s_op = self.lower_expr(args[1].expr);
                    return self.emit_failable_call(
                        TypeTable::U64,
                        TypeTable::U8,
                        MirCallee::Intrinsic("enc_push_hex_decoded".to_owned()),
                        vec![Operand::MutAddr(bp), s_op],
                        span,
                    );
                }
                if mname == "pack_varint" && args.len() == 2 {
                    let bp = self.lower_to_place(args[0].expr);
                    let v_op = self.lower_expr(args[1].expr);
                    self.push_stmt(MirStmt::Call {
                        dst: None,
                        failable: None,
                        callee: MirCallee::Intrinsic("enc_pack_varint".to_owned()),
                        args: vec![Operand::MutAddr(bp), v_op],
                        span,
                    });
                    return Operand::Unit;
                }
                if mname == "unpack_varint" && args.len() == 2 {
                    let s_op = self.lower_expr(args[0].expr);
                    let at_p = self.lower_to_place(args[1].expr);
                    let dst = self.temp_local(TypeTable::U64, span);
                    self.push_stmt(MirStmt::Call {
                        dst: Some(Place::local(dst)),
                        failable: None,
                        callee: MirCallee::Intrinsic("enc_unpack_varint".to_owned()),
                        args: vec![s_op, Operand::MutAddr(at_p)],
                        span,
                    });
                    return Operand::Copy(Place::local(dst));
                }
            }
        }

        let recv_ty = self.lowerer.typed.types.shallow_resolve(self.expr_ty(receiver));
        let recv_ty_kind = self.lowerer.typed.types.get(recv_ty).clone();

        // Place-addressed container & 24B SSO `str` methods (zero unnecessary copies; mutates receiver in-place!)
        match (&recv_ty_kind, mname.as_str()) {
            (Ty::Str, "push" | "push_byte" | "push_u64" | "clear" | "byte" | "hash_fast") => {
                let rp = self.lower_to_place(receiver);
                let mut call_args = vec![Operand::MutAddr(rp)];
                for a in args {
                    call_args.push(self.lower_expr(a.expr));
                }
                let intr = match mname.as_str() {
                    "push" => "str_push_str",
                    "push_byte" => "str_push_byte",
                    "push_u64" => "str_push_u64",
                    "clear" => "str_clear",
                    "hash_fast" => "str_hash_fast",
                    _ => "str_byte",
                };
                let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
                self.push_stmt(MirStmt::Call {
                    dst: dst.map(Place::local),
                    failable: None,
                    callee: MirCallee::Intrinsic(intr.to_owned()),
                    args: call_args,
                    span,
                });
                return dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit);
            }
            (Ty::Slice { .. }, "sort_u64") => {
                let s_op = self.lower_expr(receiver);
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    failable: None,
                    callee: MirCallee::Intrinsic("slice_sort_u64".to_owned()),
                    args: vec![s_op],
                    span,
                });
                return Operand::Unit;
            }
            (Ty::Nominal { name, .. }, "push" | "push_byte" | "push_bytes" | "pop" | "sort_u64" | "sort" | "view_of" | "byte" | "truncate" | "reserve" | "clear")
                if name == "Vec" || name == "Bytes" =>
            {
                let rp = self.lower_to_place(receiver);
                let mut call_args = vec![Operand::MutAddr(rp)];
                for a in args {
                    call_args.push(self.lower_expr(a.expr));
                }
                let intr = match mname.as_str() {
                    "push" | "push_byte" => "vec_push",
                    "push_bytes" => "bytes_push_bytes",
                    "pop" => "vec_pop",
                    "sort_u64" | "sort" => "vec_sort_u64",
                    "view_of" => "vec_view_of",
                    "byte" => "bytes_byte",
                    "truncate" => "bytes_truncate",
                    "reserve" => "bytes_reserve",
                    _ => "vec_clear",
                };
                let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
                self.push_stmt(MirStmt::Call {
                    dst: dst.map(Place::local),
                    failable: None,
                    callee: MirCallee::Intrinsic(intr.to_owned()),
                    args: call_args,
                    span,
                });
                return dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit);
            }
            _ => {}
        }

        if mname == "len" && args.is_empty() {
            let p = self.lower_to_place(receiver);
            return self.eval_to_temp(TypeTable::U64, span, MirRvalue::Len(p));
        }

        let mut all_args = vec![self.lower_expr(receiver)];
        for a in args {
            all_args.push(self.lower_expr(a.expr));
        }

        if matches!(
            mname.as_str(),
            "to_u64" | "to_u32" | "to_u16" | "to_u8" | "to_i64" | "to_i32" | "to_i16" | "to_i8" | "to_f64"
        ) && args.is_empty()
        {
            return self.eval_to_temp(ret_ty, span, MirRvalue::Cast { operand: all_args.remove(0), target_ty: ret_ty });
        }

        if matches!(mname.as_str(), "wrapping_add" | "wrapping_sub" | "wrapping_mul") && all_args.len() == 2 {
            let bin = match mname.as_str() {
                "wrapping_add" => BinOp::Add,
                "wrapping_sub" => BinOp::Sub,
                _ => BinOp::Mul,
            };
            return self.eval_to_temp(
                ret_ty,
                span,
                MirRvalue::Binary { op: bin, lhs: all_args[0].clone(), rhs: all_args[1].clone(), checked: false, proven_no_overflow: true },
            );
        }

        let dst = (ret_ty != TypeTable::UNIT).then(|| self.temp_local(ret_ty, span));
        self.push_stmt(MirStmt::Call {
            dst: dst.map(Place::local),
            failable: None,
            callee: MirCallee::Intrinsic(format!("method_{mname}")),
            args: all_args,
            span,
        });
        dst.map(|d| Operand::Copy(Place::local(d))).unwrap_or(Operand::Unit)
    }

    fn bind_arm_pattern(&mut self, pat_id: PatId, scr_place: &Place, scr_ty: TyId, span: Span) {
        match &self.lowerer.arena.pats[pat_id].kind {
            PatKind::Bind { name, .. } => {
                self.bind_new_local(*name, scr_ty, MirRvalue::Use(Operand::Copy(scr_place.clone())), span);
            }
            PatKind::Variant { variant, positional, named, .. } => {
                let vname = self.lowerer.interner.resolve(*variant).to_owned();
                for (i, &sub) in positional.iter().enumerate() {
                    if let PatKind::Bind { name, .. } = self.lowerer.arena.pats[sub].kind {
                        let pty = self.variant_field_ty(scr_ty, &vname, i);
                        self.bind_new_local(
                            name,
                            pty,
                            MirRvalue::EnumPayload { place: scr_place.clone(), variant: vname.clone(), field_idx: i as u32 },
                            span,
                        );
                    }
                }
                for (i, nf) in named.iter().enumerate() {
                    let fname = self.lowerer.interner.resolve(nf.name);
                    let fidx = self.variant_field_index(scr_ty, &vname, fname, i);
                    let pty = self.variant_field_ty(scr_ty, &vname, fidx);
                    let bind_sym = match nf.pat {
                        Some(sub) => match self.lowerer.arena.pats[sub].kind {
                            PatKind::Bind { name, .. } => Some(name),
                            _ => None,
                        },
                        None => Some(nf.name),
                    };
                    if let Some(sym) = bind_sym {
                        self.bind_new_local(
                            sym,
                            pty,
                            MirRvalue::EnumPayload { place: scr_place.clone(), variant: vname.clone(), field_idx: fidx as u32 },
                            span,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn resolve_variant_discriminant(&self, ty: TyId, vname: &str) -> (Option<DefId>, String, u32) {
        let r = self.lowerer.typed.types.shallow_resolve(ty);
        if let Ty::Nominal { def, name, .. } = self.lowerer.typed.types.get(r) {
            if name == "Option" {
                let d = if vname == "None" { 0 } else { 1 };
                return (Some(*def), name.clone(), d);
            }
            if name == "Result" {
                let d = if vname == "Ok" { 0 } else { 1 };
                return (Some(*def), name.clone(), d);
            }
            if let Some(vars) = self.lowerer.typed.enum_variants.get(def) {
                if let Some(pos) = vars.iter().position(|(n, _)| n == vname) {
                    return (Some(*def), name.clone(), pos as u32);
                }
            }
            return (Some(*def), name.clone(), 0);
        }
        (None, "Enum".to_owned(), 0)
    }

    fn variant_field_index(&self, ty: TyId, vname: &str, fname: &str, fallback: usize) -> usize {
        let r = self.lowerer.typed.types.shallow_resolve(ty);
        if let Ty::Nominal { def, .. } = self.lowerer.typed.types.get(r) {
            if let Some(vars) = self.lowerer.typed.enum_variants.get(def) {
                if let Some((_, fs)) = vars.iter().find(|(n, _)| n == vname) {
                    if let Some(pos) = fs.iter().position(|(n, _)| n.as_deref() == Some(fname)) {
                        return pos;
                    }
                }
            }
        }
        fallback
    }

    fn variant_field_ty(&self, ty: TyId, vname: &str, idx: usize) -> TyId {
        let r = self.lowerer.typed.types.shallow_resolve(ty);
        if let Ty::Nominal { def, name, args } = self.lowerer.typed.types.get(r) {
            if name == "Option" && vname == "Some" {
                return args.first().copied().unwrap_or(TypeTable::U64);
            }
            if let Some(vars) = self.lowerer.typed.enum_variants.get(def) {
                if let Some((_, fs)) = vars.iter().find(|(n, _)| n == vname) {
                    if let Some(&(_, fty)) = fs.get(idx) {
                        return fty;
                    }
                }
            }
        }
        TypeTable::U64
    }

    fn field_index(&self, ty: TyId, fname: &str) -> u32 {
        let r = self.lowerer.typed.types.shallow_resolve(ty);
        if let Ty::Nominal { def, .. } = self.lowerer.typed.types.get(r) {
            if let Some(fs) = self.lowerer.typed.struct_fields.get(def) {
                if let Some(pos) = fs.iter().position(|(n, _)| n == fname) {
                    return pos as u32;
                }
            }
        }
        0
    }

    fn struct_field_ty(&self, ty: TyId, idx: u32) -> TyId {
        let r = self.lowerer.typed.types.shallow_resolve(ty);
        if let Ty::Nominal { def, .. } = self.lowerer.typed.types.get(r) {
            if let Some(fs) = self.lowerer.typed.struct_fields.get(def) {
                if let Some(&(_, fty)) = fs.get(idx as usize) {
                    return fty;
                }
            }
        }
        TypeTable::UNKNOWN
    }

    fn materialize_in_local(&mut self, op: Operand, ty: TyId, span: Span) -> LocalId {
        if let Operand::Copy(p) = &op {
            if p.proj.is_empty() {
                return p.local;
            }
        }
        let loc = self.temp_local(ty, span);
        self.push_stmt(MirStmt::Assign {
            dst: Place::local(loc),
            rvalue: MirRvalue::Use(op),
            span,
        });
        loc
    }

    fn lower_to_place(&mut self, expr_id: ExprId) -> Place {
        if let Some(p) = self.try_lower_place(expr_id) {
            return p;
        }
        let span = self.lowerer.arena.exprs[expr_id].span;
        let ty = self.expr_ty(expr_id);
        let op = self.lower_expr(expr_id);
        Place::local(self.materialize_in_local(op, ty, span))
    }

    fn try_lower_place(&mut self, expr_id: ExprId) -> Option<Place> {
        match &self.lowerer.arena.exprs[expr_id].kind {
            ExprKind::Path { segments, .. } if !segments.is_empty() => {
                let lid = self.lookup(segments[0])?;
                let mut p = Place::local(lid);
                let mut cur_ty = self.func.locals[lid.0 as usize].ty;
                for &fseg in &segments[1..] {
                    let fname = self.lowerer.interner.resolve(fseg).to_owned();
                    let fidx = self.field_index(cur_ty, &fname);
                    p.proj.push(Projection::Field(fidx, fname));
                    cur_ty = self.struct_field_ty(cur_ty, fidx);
                }
                Some(p)
            }
            ExprKind::Field { base, field } => {
                let mut p = self.try_lower_place(*base)?;
                let fname = self.lowerer.interner.resolve(*field).to_owned();
                let fidx = self.field_index(self.expr_ty(*base), &fname);
                p.proj.push(Projection::Field(fidx, fname));
                Some(p)
            }
            ExprKind::Index { base, index } => {
                let mut p = self.try_lower_place(*base)?;
                let span = self.lowerer.arena.exprs[*index].span;
                let idx_op = self.lower_expr(*index);
                let idx_loc = self.materialize_in_local(idx_op, TypeTable::U64, span);
                let len_loc = self.temp_local(TypeTable::U64, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(len_loc),
                    rvalue: MirRvalue::Len(p.clone()),
                    span,
                });
                self.push_stmt(MirStmt::BoundsCheck {
                    index: Operand::Copy(Place::local(idx_loc)),
                    len: Operand::Copy(Place::local(len_loc)),
                    proven_safe: false,
                    span,
                });
                p.proj.push(Projection::Index(idx_loc));
                Some(p)
            }
            _ => None,
        }
    }
}
