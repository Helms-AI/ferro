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
        let ret_ty = def_id
            .and_then(|d| self.typed.fn_sigs.get(&d).map(|s| s.ret))
            .unwrap_or(TypeTable::UNIT);

        let mut func = MirFn {
            def_id,
            symbol,
            is_export,
            is_test,
            wrap_overflow,
            param_count: sig.params.len(),
            ret_ty,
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
            next_arena_id: 1,
            evidence: HashMap::new(),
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

    fn lower_fn_with_evidence(
        &self,
        def_id: Option<DefId>,
        symbol: String,
        wrap_overflow: bool,
        sig: &FnSig,
        body: ExprId,
        evidence: HashMap<String, String>,
    ) -> MirFn {
        let ret_ty = def_id
            .and_then(|d| self.typed.fn_sigs.get(&d).map(|s| s.ret))
            .unwrap_or(TypeTable::UNIT);
        let mut func = MirFn {
            def_id,
            symbol,
            is_export: false,
            is_test: false,
            wrap_overflow,
            param_count: sig.params.len(),
            ret_ty,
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
            next_arena_id: 1,
            evidence,
        };
        builder.cur_bb = builder.func.new_block();
        if let Some(d) = def_id {
            if let Some(csig) = self.typed.fn_sigs.get(&d) {
                for &(mode, pname, pty) in &csig.params {
                    let lid = builder.func.new_local(
                        Some(pname),
                        pty,
                        self.classify_ty(pty),
                        true,
                        mode == PassMode::Mut,
                        sig.span,
                    );
                    builder.bind(pname, lid);
                }
            }
        }
        let ret_op = builder.lower_expr(body);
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
    next_arena_id: u32,
    evidence: HashMap<String, String>,
}

impl<'a, 'b> FnBuilder<'a, 'b> {
    fn expr_ty(&self, id: ExprId) -> TyId {
        self.lowerer
            .typed
            .expr_types
            .get(&id)
            .copied()
            .unwrap_or(TypeTable::U64)
    }

    fn temp_local(&mut self, ty: TyId, span: Span) -> LocalId {
        let cls = self.lowerer.classify_ty(ty);
        self.func.new_local(None, ty, cls, false, false, span)
    }

    fn push_stmt(&mut self, stmt: MirStmt) {
        self.func.blocks[self.cur_bb.0 as usize].stmts.push(stmt);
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
        for s in self.scopes.iter().rev() {
            if let Some(&id) = s.get(&sym) {
                return Some(id);
            }
        }
        None
    }

    fn operand_for_local(&self, id: LocalId) -> Operand {
        if self.func.locals[id.0 as usize].class == OwnershipClass::Copy {
            Operand::Copy(Place::local(id))
        } else {
            Operand::Copy(Place::local(id))
        }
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
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::Use(Operand::ConstStr(String::new())),
                    span,
                });
                for seg in segs {
                    match seg {
                        StringSegment::Literal(lit) => {
                            self.push_stmt(MirStmt::Call {
                                dst: None,
                                callee: MirCallee::Intrinsic("str_push_str".to_owned()),
                                args: vec![
                                    Operand::Copy(Place::local(dst)),
                                    Operand::ConstStr(lit.clone()),
                                ],
                                span,
                            });
                        }
                        StringSegment::Expr(sub) => {
                            let sub_op = self.lower_expr(*sub);
                            let sub_ty = self.expr_ty(*sub);
                            let intr = if sub_ty == TypeTable::STR {
                                "str_push_str"
                            } else {
                                "str_push_u64"
                            };
                            self.push_stmt(MirStmt::Call {
                                dst: None,
                                callee: MirCallee::Intrinsic(intr.to_owned()),
                                args: vec![Operand::Copy(Place::local(dst)), sub_op],
                                span,
                            });
                        }
                    }
                }
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Path { segments, .. } => {
                if segments.len() == 1 {
                    if let Some(lid) = self.lookup(segments[0]) {
                        return self.operand_for_local(lid);
                    }
                }
                // Check package/namespace `const` items
                let seg_strs: Vec<&str> = segments
                    .iter()
                    .map(|&s| self.lowerer.interner.resolve(s))
                    .collect();
                for (_, item) in self.lowerer.arena.items.iter() {
                    if let ItemKind::Const { name, value, .. } = &item.kind {
                        if self.lowerer.interner.resolve(*name) == *seg_strs.last().unwrap() {
                            return self.lower_expr(*value);
                        }
                    }
                }
                Operand::Unit
            }
            ExprKind::Unary { op, expr: sub } => {
                let sub_op = self.lower_expr(*sub);
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::Unary {
                        op: *op,
                        operand: sub_op,
                    },
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let l = self.lower_expr(*lhs);
                let r = self.lower_expr(*rhs);
                let dst = self.temp_local(ty, span);
                let checked = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul)
                    && self.lowerer.typed.types.get(ty).is_int()
                    && !self.func.wrap_overflow;
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::Binary {
                        op: *op,
                        lhs: l,
                        rhs: r,
                        checked,
                        proven_no_overflow: !checked,
                    },
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Assign { op, target, value } => {
                let val_op = self.lower_expr(*value);
                if let Some(place) = self.try_lower_place(*target) {
                    if *op == AssignOp::Assign {
                        self.push_stmt(MirStmt::Assign {
                            dst: place,
                            rvalue: MirRvalue::Use(val_op),
                            span,
                        });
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
                        let tmp = self.temp_local(t_ty, span);
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(tmp),
                            rvalue: MirRvalue::Binary {
                                op: bin,
                                lhs: Operand::Copy(place.clone()),
                                rhs: val_op,
                                checked,
                                proven_no_overflow: !checked,
                            },
                            span,
                        });
                        self.push_stmt(MirStmt::Assign {
                            dst: place,
                            rvalue: MirRvalue::Use(Operand::Copy(Place::local(tmp))),
                            span,
                        });
                    }
                }
                Operand::Unit
            }
            ExprKind::StructLit {
                path,
                fields,
                spread,
                ..
            } => {
                let sname = join_syms(self.lowerer.interner, path);
                let mut ops = Vec::with_capacity(fields.len());
                let spread_op = spread.map(|s| self.lower_expr(s));
                let _ = spread_op;
                for &(fname, v_opt) in fields {
                    if let Some(vid) = v_opt {
                        ops.push(self.lower_expr(vid));
                    } else if let Some(lid) = self.lookup(fname) {
                        ops.push(Operand::Copy(Place::local(lid)));
                    }
                }
                let def = match self.lowerer.typed.types.get(ty) {
                    Ty::Nominal { def, .. } => Some(*def),
                    _ => None,
                };
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::AggregateStruct {
                        def,
                        name: sname,
                        fields: ops,
                    },
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::LeadingDotVariant {
                variant,
                args,
                named,
            } => {
                let vname = self.lowerer.interner.resolve(*variant).to_owned();
                let mut fops = Vec::new();
                for a in args {
                    fops.push(self.lower_expr(a.expr));
                }
                for &(_, e_opt) in named {
                    if let Some(e) = e_opt {
                        fops.push(self.lower_expr(e));
                    }
                }
                let (def, ename, discr) = self.resolve_variant_discriminant(ty, &vname);
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::AggregateEnum {
                        def,
                        enum_name: ename,
                        variant: vname,
                        discriminant: discr,
                        fields: fops,
                    },
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Tuple(elems) => {
                let ops = elems.iter().map(|&e| self.lower_expr(e)).collect();
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::AggregateTuple(ops),
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::ArrayLit(elems) => {
                let ops = elems.iter().map(|&e| self.lower_expr(e)).collect();
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::AggregateArray(ops),
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::ArrayRepeat { elem, count } => {
                let e = self.lower_expr(*elem);
                let n = match self.lowerer.arena.exprs[*count].kind {
                    ExprKind::Int { value, .. } => value as usize,
                    _ => 1,
                };
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::AggregateArray(vec![e; n.min(64)]),
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Field { base, field } => {
                let fname = self.lowerer.interner.resolve(*field).to_owned();
                let b_place = self.lower_to_place(*base);
                let dst = self.temp_local(ty, span);
                if fname == "len" {
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(dst),
                        rvalue: MirRvalue::Len(b_place),
                        span,
                    });
                } else {
                    let bty = self.expr_ty(*base);
                    let fidx = self.field_index(bty, &fname);
                    let mut p = b_place;
                    p.proj.push(Projection::Field(fidx, fname));
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(dst),
                        rvalue: MirRvalue::Use(Operand::Copy(p)),
                        span,
                    });
                }
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Index { base, index } => {
                let b_place = self.lower_to_place(*base);
                let idx_op = self.lower_expr(*index);
                let idx_loc = self.materialize_in_local(idx_op, TypeTable::U64, span);
                let len_loc = self.temp_local(TypeTable::U64, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(len_loc),
                    rvalue: MirRvalue::Len(b_place.clone()),
                    span,
                });
                self.push_stmt(MirStmt::BoundsCheck {
                    index: Operand::Copy(Place::local(idx_loc)),
                    len: Operand::Copy(Place::local(len_loc)),
                    proven_safe: false,
                    span,
                });
                let mut elem_place = b_place;
                elem_place.proj.push(Projection::Index(idx_loc));
                let dst = self.temp_local(ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::Use(Operand::Copy(elem_place)),
                    span,
                });
                Operand::Copy(Place::local(dst))
            }
            ExprKind::Call { callee, args, .. } => self.lower_call(expr_id, *callee, args, ty, span),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.lower_method_call(expr_id, *receiver, *method, args, ty, span),
            ExprKind::Block { stmts, tail } => {
                self.push_scope();
                for &sid in stmts {
                    self.lower_stmt(sid);
                }
                let out = if let Some(t) = tail {
                    self.lower_expr(*t)
                } else {
                    Operand::Unit
                };
                self.pop_scope();
                out
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cond_op = self.lower_expr(*cond);
                let then_bb = self.func.new_block();
                let else_bb = self.func.new_block();
                let join_bb = self.func.new_block();
                let res_loc = if ty != TypeTable::UNIT {
                    Some(self.temp_local(ty, span))
                } else {
                    None
                };

                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Branch {
                    cond: cond_op,
                    then_bb,
                    else_bb,
                    span,
                };

                self.cur_bb = then_bb;
                let tv = self.lower_expr(*then_branch);
                if let Some(rl) = res_loc {
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(rl),
                        rvalue: MirRvalue::Use(tv),
                        span,
                    });
                }
                if matches!(
                    self.func.blocks[self.cur_bb.0 as usize].term,
                    Terminator::Unreachable
                ) {
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(join_bb);
                }

                self.cur_bb = else_bb;
                if let Some(eb) = else_branch {
                    let ev = self.lower_expr(*eb);
                    if let Some(rl) = res_loc {
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(rl),
                            rvalue: MirRvalue::Use(ev),
                            span,
                        });
                    }
                }
                if matches!(
                    self.func.blocks[self.cur_bb.0 as usize].term,
                    Terminator::Unreachable
                ) {
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(join_bb);
                }

                self.cur_bb = join_bb;
                res_loc
                    .map(|r| Operand::Copy(Place::local(r)))
                    .unwrap_or(Operand::Unit)
            }
            ExprKind::While { cond, body } => {
                let header_bb = self.func.new_block();
                let body_bb = self.func.new_block();
                let exit_bb = self.func.new_block();

                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                let c = self.lower_expr(*cond);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Branch {
                    cond: c,
                    then_bb: body_bb,
                    else_bb: exit_bb,
                    span,
                };

                self.loops.push(LoopCtx {
                    header_bb,
                    exit_bb,
                    state_locals: Vec::new(),
                    result_local: None,
                });
                self.cur_bb = body_bb;
                let _ = self.lower_expr(*body);
                if matches!(
                    self.func.blocks[self.cur_bb.0 as usize].term,
                    Terminator::Unreachable
                ) {
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                }
                self.loops.pop();
                self.cur_bb = exit_bb;
                Operand::Unit
            }
            ExprKind::For {
                var, iter, body, ..
            } => {
                // Lower `for i in start..end` or `for x in slice` into explicit CFG loop with visible `<` bound for the SPFA prover!
                let (start_op, end_loc, slice_place) = match &self.lowerer.arena.exprs[*iter].kind {
                    ExprKind::Range {
                        start,
                        end,
                        inclusive,
                    } => {
                        let s = start
                            .map(|st| self.lower_expr(st))
                            .unwrap_or(Operand::ConstInt(0, TypeTable::U64));
                        let e_raw = end
                            .map(|en| self.lower_expr(en))
                            .unwrap_or(Operand::ConstInt(0, TypeTable::U64));
                        let e_loc = if *inclusive {
                            let tmp = self.temp_local(TypeTable::U64, span);
                            self.push_stmt(MirStmt::Assign {
                                dst: Place::local(tmp),
                                rvalue: MirRvalue::Binary {
                                    op: BinOp::Add,
                                    lhs: e_raw,
                                    rhs: Operand::ConstInt(1, TypeTable::U64),
                                    checked: false,
                                    proven_no_overflow: true,
                                },
                                span,
                            });
                            tmp
                        } else {
                            self.materialize_in_local(e_raw, TypeTable::U64, span)
                        };
                        (s, e_loc, None)
                    }
                    _ => {
                        let sp = self.lower_to_place(*iter);
                        let len_loc = self.temp_local(TypeTable::U64, span);
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(len_loc),
                            rvalue: MirRvalue::Len(sp.clone()),
                            span,
                        });
                        (Operand::ConstInt(0, TypeTable::U64), len_loc, Some(sp))
                    }
                };

                let idx_loc = self.temp_local(TypeTable::U64, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(idx_loc),
                    rvalue: MirRvalue::Use(start_op),
                    span,
                });

                let header_bb = self.func.new_block();
                let body_bb = self.func.new_block();
                let exit_bb = self.func.new_block();

                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                let cond_loc = self.temp_local(TypeTable::BOOL, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(cond_loc),
                    rvalue: MirRvalue::Binary {
                        op: BinOp::Lt,
                        lhs: Operand::Copy(Place::local(idx_loc)),
                        rhs: Operand::Copy(Place::local(end_loc)),
                        checked: false,
                        proven_no_overflow: true,
                    },
                    span,
                });
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Branch {
                    cond: Operand::Copy(Place::local(cond_loc)),
                    then_bb: body_bb,
                    else_bb: exit_bb,
                    span,
                };

                self.cur_bb = body_bb;
                self.push_scope();
                if let Some(sp) = slice_place {
                    let elem_ty = match self.lowerer.typed.types.get(self.expr_ty(*iter)) {
                        Ty::Slice { elem, .. } | Ty::Array { elem, .. } => *elem,
                        Ty::Nominal { args, .. } if !args.is_empty() => args[0],
                        _ => TypeTable::U64,
                    };
                    let vloc = self.func.new_local(
                        Some(*var),
                        elem_ty,
                        self.lowerer.classify_ty(elem_ty),
                        false,
                        false,
                        span,
                    );
                    let mut ep = sp;
                    ep.proj.push(Projection::Index(idx_loc));
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(vloc),
                        rvalue: MirRvalue::Use(Operand::Copy(ep)),
                        span,
                    });
                    self.bind(*var, vloc);
                } else {
                    self.bind(*var, idx_loc);
                }

                self.loops.push(LoopCtx {
                    header_bb,
                    exit_bb,
                    state_locals: Vec::new(),
                    result_local: None,
                });
                let _ = self.lower_expr(*body);
                self.loops.pop();
                self.pop_scope();

                if matches!(
                    self.func.blocks[self.cur_bb.0 as usize].term,
                    Terminator::Unreachable
                ) {
                    let next_idx = self.temp_local(TypeTable::U64, span);
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(next_idx),
                        rvalue: MirRvalue::Binary {
                            op: BinOp::Add,
                            lhs: Operand::Copy(Place::local(idx_loc)),
                            rhs: Operand::ConstInt(1, TypeTable::U64),
                            checked: !self.func.wrap_overflow,
                            proven_no_overflow: self.func.wrap_overflow,
                        },
                        span,
                    });
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(idx_loc),
                        rvalue: MirRvalue::Use(Operand::Copy(Place::local(next_idx))),
                        span,
                    });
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
                    let lid = self.func.new_local(
                        Some(b.name),
                        bty,
                        self.lowerer.classify_ty(bty),
                        false,
                        false,
                        span,
                    );
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(lid),
                        rvalue: MirRvalue::Use(init_op),
                        span,
                    });
                    self.bind(b.name, lid);
                    state_locals.push(lid);
                }
                let res_loc = if ty != TypeTable::UNIT {
                    Some(self.temp_local(ty, span))
                } else {
                    None
                };
                let header_bb = self.func.new_block();
                let exit_bb = self.func.new_block();
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                self.cur_bb = header_bb;
                self.loops.push(LoopCtx {
                    header_bb,
                    exit_bb,
                    state_locals,
                    result_local: res_loc,
                });
                let _ = self.lower_expr(*body);
                self.loops.pop();
                if matches!(
                    self.func.blocks[self.cur_bb.0 as usize].term,
                    Terminator::Unreachable
                ) {
                    self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(header_bb);
                }
                self.pop_scope();
                self.cur_bb = exit_bb;
                res_loc
                    .map(|r| Operand::Copy(Place::local(r)))
                    .unwrap_or(Operand::Unit)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr_place = self.lower_to_place(*scrutinee);
                let tag_loc = self.temp_local(TypeTable::U32, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(tag_loc),
                    rvalue: MirRvalue::EnumTag(scr_place.clone()),
                    span,
                });
                let scr_ty = self.expr_ty(*scrutinee);
                let join_bb = self.func.new_block();
                let res_loc = if ty != TypeTable::UNIT {
                    Some(self.temp_local(ty, span))
                } else {
                    None
                };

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
                        _ => {
                            if otherwise_bb.is_none() {
                                otherwise_bb = Some(abb);
                            }
                        }
                    }
                }
                let fallback = otherwise_bb
                    .or_else(|| arm_blocks.last().map(|&(b, _)| b))
                    .unwrap_or(join_bb);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag_loc)),
                    targets,
                    otherwise: fallback,
                    span,
                };

                for (abb, arm) in arm_blocks {
                    self.cur_bb = abb;
                    self.push_scope();
                    self.bind_arm_pattern(arm.pat, &scr_place, scr_ty, span);
                    let av = self.lower_expr(arm.body);
                    if let Some(rl) = res_loc {
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(rl),
                            rvalue: MirRvalue::Use(av),
                            span: arm.span,
                        });
                    }
                    if matches!(
                        self.func.blocks[self.cur_bb.0 as usize].term,
                        Terminator::Unreachable
                    ) {
                        self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Goto(join_bb);
                    }
                    self.pop_scope();
                }

                self.cur_bb = join_bb;
                res_loc
                    .map(|r| Operand::Copy(Place::local(r)))
                    .unwrap_or(Operand::Unit)
            }
            ExprKind::Provide { bindings, body } => {
                let prev_ev = self.evidence.clone();
                for b in bindings {
                    let lname = join_syms(self.lowerer.interner, &b.layer);
                    if let Some(svc_path) = &b.service {
                        self.evidence
                            .insert(join_syms(self.lowerer.interner, svc_path), lname);
                    } else if let Some(ldef) = self.lowerer.typed.layers.get(&lname) {
                        for svc in &ldef.services {
                            self.evidence.insert(svc.clone(), lname.clone());
                        }
                    }
                }
                let uses_arena = bindings.iter().any(|b| {
                    let l = join_syms(self.lowerer.interner, &b.layer);
                    l == "Arena" || l == "std.mem.Arena"
                });
                let region = if uses_arena {
                    let r = self.next_arena_id;
                    self.next_arena_id += 1;
                    self.push_stmt(MirStmt::ArenaEnter { region: r, span });
                    Some(r)
                } else {
                    None
                };
                let out = self.lower_expr(*body);
                if let Some(r) = region {
                    self.push_stmt(MirStmt::ArenaLeave { region: r, span });
                }
                self.evidence = prev_ev;
                out
            }
            ExprKind::Return(val) => {
                let op = val
                    .map(|v| self.lower_expr(v))
                    .unwrap_or(Operand::Unit);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Return {
                    value: op,
                    span,
                };
                let dead = self.func.new_block();
                self.cur_bb = dead;
                Operand::Unit
            }
            ExprKind::Break(val) => {
                let v = val.map(|e| self.lower_expr(e));
                if let Some(lctx) = self.loops.last().cloned() {
                    if let (Some(rl), Some(op)) = (lctx.result_local, v) {
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(rl),
                            rvalue: MirRvalue::Use(op),
                            span,
                        });
                    }
                    self.func.blocks[self.cur_bb.0 as usize].term =
                        Terminator::Goto(lctx.exit_bb);
                    let dead = self.func.new_block();
                    self.cur_bb = dead;
                }
                Operand::Unit
            }
            ExprKind::Continue(args) => {
                let next_vals: Vec<Operand> = args.iter().map(|&a| self.lower_expr(a)).collect();
                if let Some(lctx) = self.loops.last().cloned() {
                    for (loc, op) in lctx.state_locals.iter().zip(next_vals) {
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(*loc),
                            rvalue: MirRvalue::Use(op),
                            span,
                        });
                    }
                    self.func.blocks[self.cur_bb.0 as usize].term =
                        Terminator::Goto(lctx.header_bb);
                    let dead = self.func.new_block();
                    self.cur_bb = dead;
                }
                Operand::Unit
            }
            ExprKind::Fail(err) => {
                let e = self.lower_expr(*err);
                self.func.blocks[self.cur_bb.0 as usize].term = Terminator::Fail {
                    error: e,
                    span,
                };
                let dead = self.func.new_block();
                self.cur_bb = dead;
                Operand::Unit
            }
            ExprKind::TryPropagate(inner) => self.lower_expr(*inner),
            ExprKind::Catch { expr: inner, .. } => self.lower_expr(*inner),
            _ => Operand::Unit,
        }
    }

    fn lower_stmt(&mut self, sid: StmtId) {
        let stmt = &self.lowerer.arena.stmts[sid];
        match &stmt.kind {
            StmtKind::Let { pat, init, .. } => {
                let val = self.lower_expr(*init);
                let ty = self.expr_ty(*init);
                if let PatKind::Bind { name, .. } = self.lowerer.arena.pats[*pat].kind {
                    let lid = self.func.new_local(
                        Some(name),
                        ty,
                        self.lowerer.classify_ty(ty),
                        false,
                        false,
                        stmt.span,
                    );
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(lid),
                        rvalue: MirRvalue::Use(val),
                        span: stmt.span,
                    });
                    self.bind(name, lid);
                }
            }
            StmtKind::Assert { cond, .. } => {
                let c = self.lower_expr(*cond);
                self.push_stmt(MirStmt::Assert {
                    cond: c,
                    msg: "AssertionFailed",
                    span: stmt.span,
                });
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
            } else {
                self.lower_expr(a.expr)
            };
            arg_ops.push(op);
        }

        let mut sym = if let ExprKind::Path { segments, .. } = &self.lowerer.arena.exprs[callee].kind {
            let raw_name = join_syms(self.lowerer.interner, segments);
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
                        let spec_sym =
                            format!("{}__ev__{ev_tag}", raw_name.replace('.', "__"));
                        if !self.lowerer.specialized_fns.borrow().contains_key(&spec_sym) {
                            let spec_fn = self.lowerer.lower_fn_with_evidence(
                                def_opt,
                                spec_sym.clone(),
                                wrap,
                                &decl_sig,
                                decl_body,
                                self.evidence.clone(),
                            );
                            self.lowerer
                                .specialized_fns
                                .borrow_mut()
                                .insert(spec_sym.clone(), spec_fn);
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
        let _ = &mut sym;

        let dst = if ret_ty != TypeTable::UNIT {
            Some(self.temp_local(ret_ty, span))
        } else {
            None
        };
        self.push_stmt(MirStmt::Call {
            dst: dst.map(Place::local),
            callee: MirCallee::Direct {
                def: None,
                symbol: sym,
            },
            args: arg_ops,
            span,
        });
        dst.map(|d| Operand::Copy(Place::local(d)))
            .unwrap_or(Operand::Unit)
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
                    self.evidence
                        .get(&svc_name)
                        .map(|lname| (lname.clone(), mname.clone()))
                } else {
                    None
                }
            });
        if let Some((layer_name, op_name)) = resolved_layer_op {
            let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
            let dst = if ret_ty != TypeTable::UNIT {
                Some(self.temp_local(ret_ty, span))
            } else {
                None
            };
            self.push_stmt(MirStmt::Call {
                dst: dst.map(Place::local),
                callee: MirCallee::StaticLayerOp {
                    layer: layer_name.clone(),
                    op: op_name.clone(),
                    state_args: Vec::new(),
                },
                args: arg_ops,
                span,
            });
            return dst
                .map(|d| Operand::Copy(Place::local(d)))
                .unwrap_or(Operand::Unit);
        }

        // Check `std.slice.new<T>(n, fill)` inside `provide { Arena }`
        if let ExprKind::Path { segments, .. } = &self.lowerer.arena.exprs[receiver].kind {
            let recv_path = join_syms(self.lowerer.interner, segments);
            if recv_path == "std.slice" && mname == "new" && args.len() == 2 {
                let len_op = self.lower_expr(args[0].expr);
                let fill_op = self.lower_expr(args[1].expr);
                let elem_ty = match self.lowerer.typed.types.get(ret_ty) {
                    Ty::Slice { elem, .. } => *elem,
                    _ => TypeTable::U64,
                };
                let dst = self.temp_local(ret_ty, span);
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(dst),
                    rvalue: MirRvalue::ArenaSliceAlloc {
                        region: self.next_arena_id.saturating_sub(1).max(1),
                        elem_ty,
                        len: len_op,
                        fill: fill_op,
                    },
                    span,
                });
                return Operand::Copy(Place::local(dst));
            }
            if (recv_path == "std.sys.Stdio" || recv_path == "Stdio") && mname == "write_out" {
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a.expr)).collect();
                self.push_stmt(MirStmt::Call {
                    dst: None,
                    callee: MirCallee::Intrinsic("stdio_write_out".to_owned()),
                    args: arg_ops,
                    span,
                });
                return Operand::Unit;
            }
        }

        let mut all_args = vec![self.lower_expr(receiver)];
        for a in args {
            all_args.push(self.lower_expr(a.expr));
        }

        // Builtin conversions & intrinsics
        if matches!(
            mname.as_str(),
            "to_u64" | "to_u32" | "to_u16" | "to_u8" | "to_i64" | "to_i32" | "to_i16" | "to_i8" | "to_f64"
        ) && args.is_empty()
        {
            let dst = self.temp_local(ret_ty, span);
            self.push_stmt(MirStmt::Assign {
                dst: Place::local(dst),
                rvalue: MirRvalue::Cast {
                    operand: all_args.remove(0),
                    target_ty: ret_ty,
                },
                span,
            });
            return Operand::Copy(Place::local(dst));
        }

        if mname == "len" && args.is_empty() {
            let p = self.lower_to_place(receiver);
            let dst = self.temp_local(TypeTable::U64, span);
            self.push_stmt(MirStmt::Assign {
                dst: Place::local(dst),
                rvalue: MirRvalue::Len(p),
                span,
            });
            return Operand::Copy(Place::local(dst));
        }

        if matches!(mname.as_str(), "wrapping_add" | "wrapping_sub" | "wrapping_mul")
            && all_args.len() == 2
        {
            let bin = match mname.as_str() {
                "wrapping_add" => BinOp::Add,
                "wrapping_sub" => BinOp::Sub,
                _ => BinOp::Mul,
            };
            let dst = self.temp_local(ret_ty, span);
            self.push_stmt(MirStmt::Assign {
                dst: Place::local(dst),
                rvalue: MirRvalue::Binary {
                    op: bin,
                    lhs: all_args[0].clone(),
                    rhs: all_args[1].clone(),
                    checked: false,
                    proven_no_overflow: true,
                },
                span,
            });
            return Operand::Copy(Place::local(dst));
        }

        let dst = if ret_ty != TypeTable::UNIT {
            Some(self.temp_local(ret_ty, span))
        } else {
            None
        };
        self.push_stmt(MirStmt::Call {
            dst: dst.map(Place::local),
            callee: MirCallee::Intrinsic(format!("method_{mname}")),
            args: all_args,
            span,
        });
        dst.map(|d| Operand::Copy(Place::local(d)))
            .unwrap_or(Operand::Unit)
    }

    fn bind_arm_pattern(&mut self, pat_id: PatId, scr_place: &Place, scr_ty: TyId, span: Span) {
        match &self.lowerer.arena.pats[pat_id].kind {
            PatKind::Bind { name, .. } => {
                let lid = self.func.new_local(
                    Some(*name),
                    scr_ty,
                    self.lowerer.classify_ty(scr_ty),
                    false,
                    false,
                    span,
                );
                self.push_stmt(MirStmt::Assign {
                    dst: Place::local(lid),
                    rvalue: MirRvalue::Use(Operand::Copy(scr_place.clone())),
                    span,
                });
                self.bind(*name, lid);
            }
            PatKind::Variant {
                variant,
                positional,
                named,
                ..
            } => {
                let vname = self.lowerer.interner.resolve(*variant).to_owned();
                for (i, &sub) in positional.iter().enumerate() {
                    if let PatKind::Bind { name, .. } = self.lowerer.arena.pats[sub].kind {
                        let pty = self.variant_field_ty(scr_ty, &vname, i);
                        let lid = self.func.new_local(
                            Some(name),
                            pty,
                            self.lowerer.classify_ty(pty),
                            false,
                            false,
                            span,
                        );
                        self.push_stmt(MirStmt::Assign {
                            dst: Place::local(lid),
                            rvalue: MirRvalue::EnumPayload {
                                place: scr_place.clone(),
                                variant: vname.clone(),
                                field_idx: i as u32,
                            },
                            span,
                        });
                        self.bind(name, lid);
                    }
                }
                for (i, nf) in named.iter().enumerate() {
                    let pty = self.variant_field_ty(scr_ty, &vname, i);
                    let lid = self.func.new_local(
                        Some(nf.name),
                        pty,
                        self.lowerer.classify_ty(pty),
                        false,
                        false,
                        span,
                    );
                    self.push_stmt(MirStmt::Assign {
                        dst: Place::local(lid),
                        rvalue: MirRvalue::EnumPayload {
                            place: scr_place.clone(),
                            variant: vname.clone(),
                            field_idx: i as u32,
                        },
                        span,
                    });
                    self.bind(nf.name, lid);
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
            ExprKind::Path { segments, .. } if segments.len() == 1 => {
                self.lookup(segments[0]).map(Place::local)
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
