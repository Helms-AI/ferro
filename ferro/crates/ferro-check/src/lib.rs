pub mod derive;
pub mod types;

use std::collections::{HashMap, HashSet};

use derive::{expand_derives, BuiltinDerive, DerivePlan, TypeSchema};
use ferro_core::diag::{Diagnostic, FileId, Span};
use ferro_core::intern::{DefId, Interner, Sym};
use ferro_resolve::{join_syms, DefKind, SymbolIndex};
use ferro_syntax::ast::*;
use types::{Ty, TyId, TypeTable};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CheckedFnSig {
    pub def_id: DefId,
    pub name: String,
    pub params: Vec<(PassMode, Sym, TyId)>,
    pub ret: TyId,
    pub needs: Vec<String>,
    pub fails: Vec<TyId>,
    pub requires: Option<ExprId>,
    pub ensures: Option<(Sym, ExprId)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServiceDef {
    pub def_id: DefId,
    pub name: String,
    pub default_layer: Option<String>,
    pub ops: HashMap<String, (Vec<TyId>, TyId)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LayerDef {
    pub def_id: DefId,
    pub name: String,
    pub services: Vec<String>,
    pub needs: Vec<String>,
    pub state_fields: Vec<(Sym, TyId, ExprId)>,
    pub ops: HashMap<String, ItemId>,
}

#[derive(Clone, Debug)]
pub struct TypedProgram {
    pub types: TypeTable,
    pub expr_types: HashMap<ExprId, TyId>,
    pub fn_sigs: HashMap<DefId, CheckedFnSig>,
    pub const_types: HashMap<DefId, TyId>,
    pub struct_fields: HashMap<DefId, Vec<(String, TyId)>>,
    pub enum_variants: HashMap<DefId, Vec<(String, Vec<(Option<String>, TyId)>)>>,
    pub services: HashMap<String, ServiceDef>,
    pub layers: HashMap<String, LayerDef>,
    /// Static zero-vtable service-call dispatch map: `Call ExprId -> (layer_name, op_name)`
    pub static_service_calls: HashMap<ExprId, (String, String)>,
    pub catch_err_types: HashMap<ExprId, TyId>,
    pub derive_plans: HashMap<DefId, DerivePlan>,
    pub derived_traits: HashMap<DefId, HashSet<BuiltinDerive>>,
}

pub struct TypeChecker<'a> {
    pkg_name: String,
    arena: &'a AstArena,
    interner: &'a Interner,
    index: &'a SymbolIndex,
    pub prog: TypedProgram,
    pub diags: Vec<Diagnostic>,
    cur_ns: String,
    cur_file: FileId,
    locals: Vec<HashMap<Sym, TyId>>,
    active_needs: HashSet<String>,
    provided_layers: Vec<HashMap<String, String>>, // service_name -> layer_name
    active_fails: Vec<TyId>,
    in_root_or_test: bool,
    in_catch_depth: usize,
    cur_ret_ty: TyId,
    type_params: HashMap<Sym, TyId>,
}

impl<'a> TypeChecker<'a> {
    pub fn new(
        pkg_name: impl Into<String>,
        arena: &'a AstArena,
        interner: &'a Interner,
        index: &'a SymbolIndex,
    ) -> Self {
        Self {
            pkg_name: pkg_name.into(),
            arena,
            interner,
            index,
            prog: TypedProgram {
                types: TypeTable::new(),
                expr_types: HashMap::new(),
                fn_sigs: HashMap::new(),
                const_types: HashMap::new(),
                struct_fields: HashMap::new(),
                enum_variants: HashMap::new(),
                services: HashMap::new(),
                layers: HashMap::new(),
                static_service_calls: HashMap::new(),
                catch_err_types: HashMap::new(),
                derive_plans: HashMap::new(),
                derived_traits: HashMap::new(),
            },
            diags: Vec::new(),
            cur_ns: String::new(),
            cur_file: FileId(0),
            locals: vec![HashMap::new()],
            active_needs: HashSet::new(),
            provided_layers: vec![HashMap::new()],
            active_fails: Vec::new(),
            in_root_or_test: false,
            in_catch_depth: 0,
            cur_ret_ty: TypeTable::UNIT,
            type_params: HashMap::new(),
        }
    }

    pub fn check_items(mut self, items: &[ItemId]) -> Result<TypedProgram, Vec<Diagnostic>> {
        // Pass 1: Collect nominal structs, enums, services, layers, and function signatures
        for &item_id in items {
            self.collect_item_header(item_id);
        }
        // Pass 2: Type-check function, layer, const, and test bodies
        for &item_id in items {
            self.check_item_body(item_id);
        }
        // Normalize all recorded expression & catch-error types
        for map in [&mut self.prog.expr_types, &mut self.prog.catch_err_types] {
            let keys: Vec<ExprId> = map.keys().copied().collect();
            for k in keys {
                let norm = self.prog.types.normalize(map[&k]);
                map.insert(k, norm);
            }
        }

        if self.diags.is_empty() {
            Ok(self.prog)
        } else {
            Err(self.diags)
        }
    }

    fn collect_item_header(&mut self, item_id: ItemId) {
        let item = &self.arena.items[item_id];
        self.cur_ns = join_syms(self.interner, &item.namespace);
        self.cur_file = item.span.file;
        self.type_params.clear();

        match &item.kind {
            ItemKind::Struct {
                name,
                generics,
                fields,
                ..
            } => {
                for g in generics {
                    let pid = self.prog.types.intern(Ty::Param(g.name));
                    self.type_params.insert(g.name, pid);
                }
                let sname = self.interner.resolve(*name).to_owned();
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &sname);
                let mut ftypes = Vec::with_capacity(fields.len());
                for f in fields {
                    let fty = self.lower_type(f.ty);
                    ftypes.push((self.interner.resolve(f.name).to_owned(), fty));
                }
                self.prog.struct_fields.insert(def_id, ftypes.clone());
                if let Some(def) = self.index.defs.get(&def_id) {
                    let schema = TypeSchema::Struct {
                        def: def_id,
                        name: sname,
                        fields: ftypes,
                    };
                    let mut set = HashSet::new();
                    for d in &def.derives {
                        if let Some(bd) = BuiltinDerive::from_name(d) {
                            set.insert(bd);
                        }
                    }
                    self.prog.derived_traits.insert(def_id, set);
                    self.prog
                        .derive_plans
                        .insert(def_id, expand_derives(&schema, &def.derives));
                }
            }
            ItemKind::Enum {
                name,
                generics,
                variants,
                ..
            } => {
                for g in generics {
                    let pid = self.prog.types.intern(Ty::Param(g.name));
                    self.type_params.insert(g.name, pid);
                }
                let ename = self.interner.resolve(*name).to_owned();
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &ename);
                let mut vlist = Vec::with_capacity(variants.len());
                let mut schema_vars = Vec::with_capacity(variants.len());
                for v in variants {
                    let vname = self.interner.resolve(v.name).to_owned();
                    let mut fields = Vec::new();
                    let mut flat_tys = Vec::new();
                    for &pt in &v.positional {
                        let t = self.lower_type(pt);
                        fields.push((None, t));
                        flat_tys.push(t);
                    }
                    for nf in &v.named {
                        let t = self.lower_type(nf.ty);
                        fields.push((Some(self.interner.resolve(nf.name).to_owned()), t));
                        flat_tys.push(t);
                    }
                    vlist.push((vname.clone(), fields));
                    schema_vars.push((vname, flat_tys));
                }
                self.prog.enum_variants.insert(def_id, vlist);
                if let Some(def) = self.index.defs.get(&def_id) {
                    let schema = TypeSchema::Enum {
                        def: def_id,
                        name: ename,
                        variants: schema_vars,
                    };
                    let mut set = HashSet::new();
                    for d in &def.derives {
                        if let Some(bd) = BuiltinDerive::from_name(d) {
                            set.insert(bd);
                        }
                    }
                    self.prog.derived_traits.insert(def_id, set);
                    self.prog
                        .derive_plans
                        .insert(def_id, expand_derives(&schema, &def.derives));
                }
            }
            ItemKind::Const { name, ty, .. } => {
                let cname = self.interner.resolve(*name).to_owned();
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &cname);
                let cty = self.lower_type(*ty);
                self.prog.const_types.insert(def_id, cty);
            }
            ItemKind::Fn(decl) => {
                for g in &decl.sig.generics {
                    let pid = self.prog.types.intern(Ty::Param(g.name));
                    self.type_params.insert(g.name, pid);
                }
                let mname = self.interner.resolve(decl.sig.name);
                let full_name = match decl.sig.companion {
                    Some(c) => format!("{}.{mname}", self.interner.resolve(c)),
                    None => mname.to_owned(),
                };
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &full_name);
                let params = decl
                    .sig
                    .params
                    .iter()
                    .map(|p| (p.mode, p.name, self.lower_type(p.ty)))
                    .collect();
                let ret = decl
                    .sig
                    .ret_ty
                    .map(|t| self.lower_type(t))
                    .unwrap_or(TypeTable::UNIT);
                let needs = decl
                    .sig
                    .needs
                    .iter()
                    .map(|&t| self.type_ref_name(t))
                    .collect();
                let fails = decl.sig.fails.iter().map(|&t| self.lower_type(t)).collect();
                self.prog.fn_sigs.insert(
                    def_id,
                    CheckedFnSig {
                        def_id,
                        name: full_name,
                        params,
                        ret,
                        needs,
                        fails,
                        requires: decl.sig.requires,
                        ensures: decl.sig.ensures,
                    },
                );
            }
            ItemKind::Service {
                name,
                default_layer,
                ops,
                ..
            } => {
                let sname = self.interner.resolve(*name).to_owned();
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &sname);
                let mut op_map = HashMap::new();
                for op in ops {
                    let oname = self.interner.resolve(op.sig.name).to_owned();
                    let pts = op.sig.params.iter().map(|p| self.lower_type(p.ty)).collect();
                    let rty = op
                        .sig
                        .ret_ty
                        .map(|t| self.lower_type(t))
                        .unwrap_or(TypeTable::UNIT);
                    op_map.insert(oname, (pts, rty));
                }
                let def_layer = default_layer.as_ref().map(|p| join_syms(self.interner, p));
                self.prog.services.insert(
                    sname.clone(),
                    ServiceDef {
                        def_id,
                        name: sname,
                        default_layer: def_layer,
                        ops: op_map,
                    },
                );
            }
            ItemKind::Layer {
                name,
                services,
                needs,
                lets,
                ..
            } => {
                let lname = join_syms(self.interner, name);
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &lname);
                let svcs: Vec<String> = services.iter().map(|&t| self.type_ref_name(t)).collect();
                let nds: Vec<String> = needs.iter().map(|&t| self.type_ref_name(t)).collect();
                let mut state_fields = Vec::new();
                for &(fname, fty_opt, finit) in lets {
                    let fty = fty_opt
                        .map(|t| self.lower_type(t))
                        .unwrap_or_else(|| self.prog.types.fresh_var());
                    state_fields.push((fname, fty, finit));
                }
                self.prog.layers.insert(
                    lname.clone(),
                    LayerDef {
                        def_id,
                        name: lname,
                        services: svcs,
                        needs: nds,
                        state_fields,
                        ops: HashMap::new(),
                    },
                );
            }
            _ => {}
        }
    }

    fn check_item_body(&mut self, item_id: ItemId) {
        let item = &self.arena.items[item_id];
        self.cur_ns = join_syms(self.interner, &item.namespace);
        self.cur_file = item.span.file;
        self.type_params.clear();

        match &item.kind {
            ItemKind::Const { ty, value, .. } => {
                let expected = self.lower_type(*ty);
                let actual = self.check_expr(*value, Some(expected));
                self.expect_unify(expected, actual, self.arena.exprs[*value].span);
            }
            ItemKind::Fn(decl) => {
                for g in &decl.sig.generics {
                    let pid = self.prog.types.intern(Ty::Param(g.name));
                    self.type_params.insert(g.name, pid);
                }
                let mname = self.interner.resolve(decl.sig.name);
                let full_name = match decl.sig.companion {
                    Some(c) => format!("{}.{mname}", self.interner.resolve(c)),
                    None => mname.to_owned(),
                };
                let def_id = DefId::from_canonical_name(&self.pkg_name, &self.cur_ns, &full_name);
                let sig = self.prog.fn_sigs[&def_id].clone();

                self.locals = vec![HashMap::new()];
                for &(_, pname, pty) in &sig.params {
                    self.bind_local(pname, pty);
                }
                self.active_needs = sig.needs.iter().cloned().collect();
                self.active_fails = sig.fails.clone();
                self.in_root_or_test = full_name == "main";
                self.cur_ret_ty = sig.ret;

                if let Some(req) = sig.requires {
                    let rty = self.check_expr(req, Some(TypeTable::BOOL));
                    self.expect_unify(TypeTable::BOOL, rty, self.arena.exprs[req].span);
                }
                if let Some((rname, ens)) = sig.ensures {
                    self.push_scope();
                    self.bind_local(rname, sig.ret);
                    let ety = self.check_expr(ens, Some(TypeTable::BOOL));
                    self.expect_unify(TypeTable::BOOL, ety, self.arena.exprs[ens].span);
                    self.pop_scope();
                }

                if let Some(body) = decl.body {
                    let bty = self.check_expr(body, Some(sig.ret));
                    if sig.ret != TypeTable::UNIT {
                        self.expect_unify(sig.ret, bty, self.arena.exprs[body].span);
                    }
                }
            }
            ItemKind::Layer { name, lets, ops, .. } => {
                let lname = join_syms(self.interner, name);
                self.locals = vec![HashMap::new()];
                for &(fname, fty_opt, finit) in lets {
                    let expected = fty_opt.map(|t| self.lower_type(t));
                    let actual = self.check_expr(finit, expected);
                    let final_ty = expected.unwrap_or(actual);
                    if let Some(exp) = expected {
                        self.expect_unify(exp, actual, self.arena.exprs[finit].span);
                    }
                    self.bind_local(fname, final_ty);
                }
                let layer_needs = self
                    .prog
                    .layers
                    .get(&lname)
                    .map(|l| l.needs.iter().cloned().collect())
                    .unwrap_or_default();
                self.active_needs = layer_needs;
                for op in ops {
                    self.push_scope();
                    for p in &op.sig.params {
                        let pty = self.lower_type(p.ty);
                        self.bind_local(p.name, pty);
                    }
                    let ret = op
                        .sig
                        .ret_ty
                        .map(|t| self.lower_type(t))
                        .unwrap_or(TypeTable::UNIT);
                    self.cur_ret_ty = ret;
                    if let Some(body) = op.body {
                        let bty = self.check_expr(body, Some(ret));
                        if ret != TypeTable::UNIT {
                            self.expect_unify(ret, bty, self.arena.exprs[body].span);
                        }
                    }
                    self.pop_scope();
                }
            }
            ItemKind::Test { body, .. } => {
                self.locals = vec![HashMap::new()];
                self.active_needs.clear();
                self.active_fails.clear();
                self.in_root_or_test = true;
                self.cur_ret_ty = TypeTable::UNIT;
                let _ = self.check_expr(*body, Some(TypeTable::UNIT));
            }
            _ => {}
        }
    }

    pub fn lower_type(&mut self, tid: TypeId) -> TyId {
        match &self.arena.types[tid].kind {
            TypeKind::Unit => TypeTable::UNIT,
            TypeKind::Never => TypeTable::NEVER,
            TypeKind::View(inner) => {
                let i = self.lower_type(*inner);
                self.prog.types.intern(Ty::View(i))
            }
            TypeKind::Slice { is_mut, elem } => {
                let e = self.lower_type(*elem);
                self.prog.types.intern(Ty::Slice {
                    is_mut: *is_mut,
                    elem: e,
                })
            }
            TypeKind::Array { elem, len } => {
                let e = self.lower_type(*elem);
                self.prog.types.intern(Ty::Array { elem: e, len: *len })
            }
            TypeKind::Tuple(elems) => {
                let es = elems.iter().map(|&e| self.lower_type(e)).collect();
                self.prog.types.intern(Ty::Tuple(es))
            }
            TypeKind::Fn {
                params, ret, fails, ..
            } => {
                let ps = params
                    .iter()
                    .map(|&(m, t)| (m, self.lower_type(t)))
                    .collect();
                let r = self.lower_type(*ret);
                let fs = fails
                    .as_ref()
                    .map(|v| v.iter().map(|&t| self.lower_type(t)).collect())
                    .unwrap_or_default();
                self.prog.types.intern(Ty::Fn {
                    params: ps,
                    ret: r,
                    fails: fs,
                })
            }
            TypeKind::Path { segments, args } => {
                if segments.len() == 1 && args.is_empty() {
                    let sym = segments[0];
                    if let Some(&tp) = self.type_params.get(&sym) {
                        return tp;
                    }
                    match self.interner.resolve(sym) {
                        "bool" => return TypeTable::BOOL,
                        "u8" => return TypeTable::U8,
                        "u16" => return TypeTable::U16,
                        "u32" => return TypeTable::U32,
                        "u64" => return TypeTable::U64,
                        "i8" => return TypeTable::I8,
                        "i16" => return TypeTable::I16,
                        "i32" => return TypeTable::I32,
                        "i64" => return TypeTable::I64,
                        "f32" => return TypeTable::F32,
                        "f64" => return TypeTable::F64,
                        "str" => return TypeTable::STR,
                        _ => {}
                    }
                }
                let seg_strs: Vec<&str> =
                    segments.iter().map(|&s| self.interner.resolve(s)).collect();
                let short_name = (*seg_strs.last().unwrap()).to_owned();
                let lowered_args: Vec<TyId> = args.iter().map(|&a| self.lower_type(a)).collect();
                let def = self
                    .index
                    .resolve_path(
                        &self.pkg_name,
                        &self.cur_ns,
                        self.cur_file,
                        &seg_strs,
                        self.arena.types[tid].span,
                    )
                    .unwrap_or_else(|_| {
                        DefId::from_canonical_name("std", "std", &seg_strs.join("."))
                    });
                self.prog.types.intern(Ty::Nominal {
                    def,
                    name: short_name,
                    args: lowered_args,
                })
            }
        }
    }

    fn type_ref_name(&self, tid: TypeId) -> String {
        match &self.arena.types[tid].kind {
            TypeKind::Path { segments, .. } => join_syms(self.interner, segments),
            _ => "_".to_owned(),
        }
    }

    fn check_expr(&mut self, expr_id: ExprId, expected: Option<TyId>) -> TyId {
        let span = self.arena.exprs[expr_id].span;
        let ty = match &self.arena.exprs[expr_id].kind {
            ExprKind::Unit => TypeTable::UNIT,
            ExprKind::Bool(_) => TypeTable::BOOL,
            ExprKind::ByteStr(b) => self.prog.types.intern(Ty::Array {
                elem: TypeTable::U8,
                len: b.len() as u64,
            }),
            ExprKind::Str(_) => TypeTable::STR,
            ExprKind::InterpStr(segs) => {
                for seg in segs {
                    if let StringSegment::Expr(sub) = seg {
                        self.check_expr(*sub, None);
                    }
                }
                TypeTable::STR
            }
            ExprKind::Char(_) => {
                if let Some(exp) = expected {
                    let r = self.prog.types.shallow_resolve(exp);
                    if self.prog.types.get(r).is_int() {
                        exp
                    } else {
                        self.prog.types.fresh_int_var()
                    }
                } else {
                    self.prog.types.fresh_int_var()
                }
            }
            ExprKind::Int { suffix, .. } => match suffix.map(|s| self.interner.resolve(s)) {
                Some("u8") => TypeTable::U8,
                Some("u16") => TypeTable::U16,
                Some("u32") => TypeTable::U32,
                Some("u64") => TypeTable::U64,
                Some("i8") => TypeTable::I8,
                Some("i16") => TypeTable::I16,
                Some("i32") => TypeTable::I32,
                Some("i64") => TypeTable::I64,
                _ => {
                    let v = self.prog.types.fresh_int_var();
                    if let Some(exp) = expected {
                        let r = self.prog.types.shallow_resolve(exp);
                        if self.prog.types.get(r).is_int() {
                            let _ = self.prog.types.unify(v, exp);
                        }
                    }
                    v
                }
            },
            ExprKind::Float { suffix, .. } => match suffix.map(|s| self.interner.resolve(s)) {
                Some("f32") => TypeTable::F32,
                Some("f64") => TypeTable::F64,
                _ => self.prog.types.fresh_float_var(),
            },
            ExprKind::Tuple(elems) => {
                let ts = elems.iter().map(|&e| self.check_expr(e, None)).collect();
                self.prog.types.intern(Ty::Tuple(ts))
            }
            ExprKind::ArrayLit(elems) => {
                let elem_ty = match expected.map(|e| self.prog.types.shallow_resolve(e)) {
                    Some(id) => match self.prog.types.get(id).clone() {
                        Ty::Nominal { name, args, .. } if name == "Vec" && args.len() == 1 => {
                            let inner = args[0];
                            for &e in elems {
                                let et = self.check_expr(e, Some(inner));
                                self.expect_unify(inner, et, self.arena.exprs[e].span);
                            }
                            return self.record_expr(expr_id, id);
                        }
                        Ty::Array { elem, .. } | Ty::Slice { elem, .. } => elem,
                        _ => self.prog.types.fresh_var(),
                    },
                    None => self.prog.types.fresh_var(),
                };
                for &e in elems {
                    let et = self.check_expr(e, Some(elem_ty));
                    self.expect_unify(elem_ty, et, self.arena.exprs[e].span);
                }
                let vec_def = self.index.prelude["Vec"];
                self.prog.types.intern(Ty::Nominal {
                    def: vec_def,
                    name: "Vec".to_owned(),
                    args: vec![elem_ty],
                })
            }
            ExprKind::ArrayRepeat { elem, count } => {
                let et = self.check_expr(*elem, None);
                let ct = self.check_expr(*count, Some(TypeTable::U64));
                self.expect_unify(TypeTable::U64, ct, self.arena.exprs[*count].span);
                let len = match self.arena.exprs[*count].kind {
                    ExprKind::Int { value, .. } => value as u64,
                    _ => 0,
                };
                self.prog.types.intern(Ty::Array { elem: et, len })
            }
            ExprKind::Path {
                segments,
                type_args,
            } => {
                if type_args.is_empty() {
                    if let Some(mut cur_ty) = self.lookup_local(segments[0]) {
                        for &fseg in &segments[1..] {
                            let fname = self.interner.resolve(fseg);
                            let r = self.prog.types.shallow_resolve(cur_ty);
                            cur_ty = match self.prog.types.get(r).clone() {
                                Ty::Str | Ty::Slice { .. } | Ty::Array { .. } if fname == "len" => {
                                    TypeTable::U64
                                }
                                Ty::Nominal { def, .. } => self
                                    .prog
                                    .struct_fields
                                    .get(&def)
                                    .and_then(|fs| fs.iter().find(|(n, _)| n == fname).map(|(_, t)| *t))
                                    .unwrap_or(TypeTable::UNKNOWN),
                                _ => TypeTable::UNKNOWN,
                            };
                        }
                        return self.record_expr(expr_id, cur_ty);
                    }
                }
                let seg_strs: Vec<&str> =
                    segments.iter().map(|&s| self.interner.resolve(s)).collect();
                if let Ok(def_id) = self.index.resolve_path(
                    &self.pkg_name,
                    &self.cur_ns,
                    self.cur_file,
                    &seg_strs,
                    span,
                ) {
                    if let Some(&cty) = self.prog.const_types.get(&def_id) {
                        return self.record_expr(expr_id, cty);
                    }
                    if let Some(sig) = self.prog.fn_sigs.get(&def_id).cloned() {
                        let ps = sig.params.iter().map(|&(m, _, t)| (m, t)).collect();
                        let fty = self.prog.types.intern(Ty::Fn {
                            params: ps,
                            ret: sig.ret,
                            fails: sig.fails,
                        });
                        return self.record_expr(expr_id, fty);
                    }
                    let def = &self.index.defs[&def_id];
                    if matches!(def.kind, DefKind::Struct | DefKind::Enum) {
                        let args = type_args.iter().map(|&t| self.lower_type(t)).collect();
                        let nty = self.prog.types.intern(Ty::Nominal {
                            def: def_id,
                            name: def.name.clone(),
                            args,
                        });
                        return self.record_expr(expr_id, nty);
                    }
                }
                TypeTable::UNKNOWN
            }
            ExprKind::StructLit {
                path,
                type_args,
                fields,
                spread,
            } => {
                let seg_strs: Vec<&str> = path.iter().map(|&s| self.interner.resolve(s)).collect();
                let lowered_args: Vec<TyId> =
                    type_args.iter().map(|&t| self.lower_type(t)).collect();
                let resolved_def = self
                    .index
                    .resolve_path(&self.pkg_name, &self.cur_ns, self.cur_file, &seg_strs, span)
                    .ok();
                let enum_def = if resolved_def.is_none() && seg_strs.len() >= 2 {
                    self.index
                        .resolve_path(&self.pkg_name, &self.cur_ns, self.cur_file, &seg_strs[..seg_strs.len() - 1], span)
                        .ok()
                } else {
                    None
                };
                let mut field_map: HashMap<String, TyId> = resolved_def
                    .and_then(|d| self.prog.struct_fields.get(&d))
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                if let Some(edef) = enum_def {
                    let vname = *seg_strs.last().unwrap();
                    if let Some(vars) = self.prog.enum_variants.get(&edef) {
                        if let Some((_, vfs)) = vars.iter().find(|(n, _)| n == vname) {
                            for (fn_opt, fty) in vfs {
                                if let Some(fn_str) = fn_opt {
                                    field_map.insert(fn_str.clone(), *fty);
                                }
                            }
                        }
                    }
                }

                for &(fname, fval_opt) in fields {
                    let fname_str = self.interner.resolve(fname);
                    let fexp = field_map.get(fname_str).copied().and_then(|t| {
                        (!matches!(self.prog.types.get(t), Ty::Param(_))).then_some(t)
                    });
                    if let Some(vid) = fval_opt {
                        let vt = self.check_expr(vid, fexp);
                        if let Some(fe) = fexp {
                            self.expect_unify(fe, vt, self.arena.exprs[vid].span);
                        }
                    } else if let Some(lt) = self.lookup_local(fname) {
                        if let Some(fe) = fexp {
                            self.expect_unify(fe, lt, span);
                        }
                    }
                }
                if let Some(sp) = spread {
                    self.check_expr(*sp, None);
                }
                if let Some(def_id) = resolved_def {
                    let short = (*seg_strs.last().unwrap()).to_owned();
                    self.prog.types.intern(Ty::Nominal { def: def_id, name: short, args: lowered_args })
                } else if let Some(edef) = enum_def {
                    let ename = seg_strs[seg_strs.len() - 2].to_owned();
                    self.prog.types.intern(Ty::Nominal { def: edef, name: ename, args: lowered_args })
                } else {
                    expected.unwrap_or(TypeTable::UNKNOWN)
                }
            }
            ExprKind::LeadingDotVariant {
                variant,
                args,
                named,
            } => {
                let vname = self.interner.resolve(*variant);
                for a in args {
                    self.check_expr(a.expr, None);
                }
                for &(_, e_opt) in named {
                    if let Some(e) = e_opt {
                        self.check_expr(e, None);
                    }
                }
                if let Some(exp) = expected {
                    exp
                } else if matches!(vname, "Some" | "None") {
                    let inner = args
                        .first()
                        .and_then(|a| self.prog.expr_types.get(&a.expr).copied())
                        .unwrap_or_else(|| self.prog.types.fresh_var());
                    let opt_def = self.index.prelude["Option"];
                    self.prog.types.intern(Ty::Nominal {
                        def: opt_def,
                        name: "Option".to_owned(),
                        args: vec![inner],
                    })
                } else if matches!(vname, "Ok" | "Err") {
                    let res_def = self.index.prelude["Result"];
                    let ok_t = self.prog.types.fresh_var();
                    let err_t = self.prog.types.fresh_var();
                    self.prog.types.intern(Ty::Nominal {
                        def: res_def,
                        name: "Result".to_owned(),
                        args: vec![ok_t, err_t],
                    })
                } else {
                    self.prog.types.fresh_var()
                }
            }
            ExprKind::Field { base, field } => {
                let bty = self.check_expr(*base, None);
                let fname = self.interner.resolve(*field);
                let rb = self.prog.types.shallow_resolve(bty);
                match self.prog.types.get(rb).clone() {
                    Ty::Str | Ty::Slice { .. } | Ty::Array { .. } if fname == "len" => {
                        TypeTable::U64
                    }
                    Ty::Nominal { def, .. } => self
                        .prog
                        .struct_fields
                        .get(&def)
                        .and_then(|fs| fs.iter().find(|(n, _)| n == fname).map(|(_, t)| *t))
                        .unwrap_or(TypeTable::UNKNOWN),
                    _ => TypeTable::UNKNOWN,
                }
            }
            ExprKind::TupleIndex { base, index } => {
                let bty = self.check_expr(*base, None);
                let rb = self.prog.types.shallow_resolve(bty);
                if let Ty::Tuple(elems) = self.prog.types.get(rb) {
                    elems.get(*index as usize).copied().unwrap_or(TypeTable::UNKNOWN)
                } else {
                    TypeTable::UNKNOWN
                }
            }
            ExprKind::Index { base, index } => {
                let bty = self.check_expr(*base, None);
                let ity = self.check_expr(*index, Some(TypeTable::U64));
                self.expect_unify(TypeTable::U64, ity, self.arena.exprs[*index].span);
                let rb = self.prog.types.shallow_resolve(bty);
                match self.prog.types.get(rb).clone() {
                    Ty::Slice { elem, .. } | Ty::Array { elem, .. } => elem,
                    Ty::Nominal { name, args, .. } if name == "Vec" && args.len() == 1 => args[0],
                    Ty::Nominal { name, .. } if name == "Bytes" => TypeTable::U8,
                    _ => TypeTable::UNKNOWN,
                }
            }
            ExprKind::Slice { base, start, end } => {
                let bty = self.check_expr(*base, None);
                if let Some(s) = start {
                    let st = self.check_expr(*s, Some(TypeTable::U64));
                    self.expect_unify(TypeTable::U64, st, self.arena.exprs[*s].span);
                }
                if let Some(e) = end {
                    let et = self.check_expr(*e, Some(TypeTable::U64));
                    self.expect_unify(TypeTable::U64, et, self.arena.exprs[*e].span);
                }
                let rb = self.prog.types.shallow_resolve(bty);
                match self.prog.types.get(rb).clone() {
                    Ty::Str => TypeTable::STR,
                    Ty::Array { elem, .. } | Ty::Slice { elem, .. } => self
                        .prog
                        .types
                        .intern(Ty::Slice { is_mut: false, elem }),
                    Ty::Nominal { name, args, .. } if name == "Vec" && args.len() == 1 => self
                        .prog
                        .types
                        .intern(Ty::Slice {
                            is_mut: false,
                            elem: args[0],
                        }),
                    _ => bty,
                }
            }
            ExprKind::Call { callee, args, .. } => self.check_call(expr_id, *callee, args, span),
            ExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
            } => self.check_method_call(expr_id, *receiver, *method, type_args, args, expected, span),
            ExprKind::Unary { op, expr: sub } => {
                let st = self.check_expr(*sub, expected);
                if *op == UnaryOp::Not {
                    self.expect_unify(TypeTable::BOOL, st, self.arena.exprs[*sub].span);
                    TypeTable::BOOL
                } else {
                    if *op == UnaryOp::Neg && expected.is_none() {
                        let rs = self.prog.types.shallow_resolve(st);
                        if matches!(self.prog.types.get(rs), Ty::InferInt(_)) {
                            let _ = self.prog.types.unify(st, TypeTable::I64);
                        }
                    }
                    st
                }
            }
            ExprKind::Binary { op, lhs, rhs } => self.check_binary(*op, *lhs, *rhs, span),
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.check_expr(*s, Some(TypeTable::U64));
                }
                if let Some(e) = end {
                    self.check_expr(*e, Some(TypeTable::U64));
                }
                TypeTable::U64
            }
            ExprKind::Assign { target, value, .. } => {
                let tt = self.check_expr(*target, None);
                let vt = self.check_expr(*value, Some(tt));
                self.expect_unify(tt, vt, span);
                TypeTable::UNIT
            }
            ExprKind::Is { expr: sub, pat } => {
                let st = self.check_expr(*sub, None);
                self.bind_pattern(*pat, st);
                TypeTable::BOOL
            }
            ExprKind::TryPropagate(inner) => {
                let it = self.check_expr(*inner, None);
                let r = self.prog.types.shallow_resolve(it);
                match self.prog.types.get(r).clone() {
                    Ty::Nominal { name, args, .. }
                        if (name == "Option" || name == "Result") && !args.is_empty() =>
                    {
                        args[0]
                    }
                    _ => it,
                }
            }
            ExprKind::TryExpr(inner) => {
                self.in_catch_depth += 1;
                let it = self.check_expr(*inner, None);
                self.in_catch_depth -= 1;
                let res_def = self.index.prelude["Result"];
                let err_var = self.prog.types.fresh_var();
                self.prog.types.intern(Ty::Nominal {
                    def: res_def,
                    name: "Result".to_owned(),
                    args: vec![it, err_var],
                })
            }
            ExprKind::Catch { expr: inner, arms } => {
                self.in_catch_depth += 1;
                let it = self.check_expr(*inner, expected);
                self.in_catch_depth -= 1;
                let err_var = self.prog.types.fresh_var();
                for arm in arms {
                    self.push_scope();
                    self.bind_pattern(arm.pat, err_var);
                    if let Some(g) = arm.guard {
                        let gt = self.check_expr(g, Some(TypeTable::BOOL));
                        self.expect_unify(TypeTable::BOOL, gt, self.arena.exprs[g].span);
                    }
                    let at = self.check_expr(arm.body, Some(it));
                    let _ = self.prog.types.unify(it, at);
                    self.pop_scope();
                }
                self.prog.catch_err_types.insert(expr_id, err_var);
                it
            }
            ExprKind::Fail(err_expr) => {
                let et = self.check_expr(*err_expr, None);
                if !self.in_root_or_test && self.in_catch_depth == 0 {
                    let allowed = self.active_fails.clone();
                    let mut matched = false;
                    for f in allowed {
                        let snap = self.prog.types.snapshot();
                        if self.prog.types.unify(f, et) {
                            matched = true;
                            break;
                        }
                        self.prog.types.rollback(snap);
                    }
                    if !matched {
                        self.diags.push(Diagnostic::error(
                            "unhandled_failure",
                            format!(
                                "failure of type `{}` is not declared in enclosing `fails` row",
                                self.prog.types.display(et)
                            ),
                            span,
                        ));
                    }
                }
                TypeTable::NEVER
            }
            ExprKind::Block { stmts, tail } => {
                self.push_scope();
                for &sid in stmts {
                    self.check_stmt(sid);
                }
                let out = if let Some(t) = tail {
                    self.check_expr(*t, expected)
                } else {
                    TypeTable::UNIT
                };
                self.pop_scope();
                out
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.push_scope();
                let ct = self.check_expr(*cond, Some(TypeTable::BOOL));
                self.expect_unify(TypeTable::BOOL, ct, self.arena.exprs[*cond].span);
                let tt = self.check_expr(*then_branch, expected);
                self.pop_scope();
                if let Some(eb) = else_branch {
                    let exp_else = if tt == TypeTable::NEVER { expected } else { Some(tt) };
                    let et = self.check_expr(*eb, exp_else);
                    self.expect_unify(tt, et, span);
                    if tt == TypeTable::NEVER { et } else { tt }
                } else {
                    TypeTable::UNIT
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let st = self.check_expr(*scrutinee, None);
                let out_ty = expected.unwrap_or_else(|| self.prog.types.fresh_var());
                for arm in arms {
                    self.push_scope();
                    self.bind_pattern(arm.pat, st);
                    if let Some(g) = arm.guard {
                        let gt = self.check_expr(g, Some(TypeTable::BOOL));
                        self.expect_unify(TypeTable::BOOL, gt, self.arena.exprs[g].span);
                    }
                    let at = self.check_expr(arm.body, Some(out_ty));
                    self.expect_unify(out_ty, at, arm.span);
                    self.pop_scope();
                }
                out_ty
            }
            ExprKind::While { cond, body } => {
                self.push_scope();
                let ct = self.check_expr(*cond, Some(TypeTable::BOOL));
                self.expect_unify(TypeTable::BOOL, ct, self.arena.exprs[*cond].span);
                let _ = self.check_expr(*body, Some(TypeTable::UNIT));
                self.pop_scope();
                TypeTable::UNIT
            }
            ExprKind::For {
                var,
                var_ty,
                iter,
                body,
                else_branch,
                ..
            } => {
                let ity = self.check_expr(*iter, None);
                let elem_ty = if let Some(vt) = var_ty {
                    self.lower_type(*vt)
                } else {
                    let r = self.prog.types.shallow_resolve(ity);
                    match self.prog.types.get(r).clone() {
                        Ty::Slice { elem, .. } | Ty::Array { elem, .. } => elem,
                        Ty::Nominal { name, args, .. } if name == "Vec" && args.len() == 1 => {
                            args[0]
                        }
                        _ => TypeTable::U64,
                    }
                };
                self.push_scope();
                self.bind_local(*var, elem_ty);
                let _ = self.check_expr(*body, Some(TypeTable::UNIT));
                self.pop_scope();
                if let Some(eb) = else_branch {
                    let _ = self.check_expr(*eb, None);
                }
                TypeTable::UNIT
            }
            ExprKind::Loop { bindings, body } => {
                self.push_scope();
                for b in bindings {
                    let exp = b.ty.map(|t| self.lower_type(t));
                    let it = self.check_expr(b.init, exp);
                    let final_t = exp.unwrap_or(it);
                    if let Some(e) = exp {
                        self.expect_unify(e, it, self.arena.exprs[b.init].span);
                    }
                    self.bind_local(b.name, final_t);
                }
                let out = self.check_expr(*body, expected);
                self.pop_scope();
                expected.unwrap_or(out)
            }
            ExprKind::Provide { bindings, body } => {
                let mut layer_frame = HashMap::new();
                for b in bindings {
                    let lname = join_syms(self.interner, &b.layer);
                    for a in &b.args {
                        self.check_expr(a.expr, None);
                    }
                    if let Some(svc_path) = &b.service {
                        layer_frame.insert(join_syms(self.interner, svc_path), lname);
                    } else if let Some(ldef) = self.prog.layers.get(&lname) {
                        for svc in &ldef.services {
                            layer_frame.insert(svc.clone(), lname.clone());
                        }
                    } else {
                        layer_frame.insert(lname.clone(), lname);
                    }
                }
                self.provided_layers.push(layer_frame);
                let out = self.check_expr(*body, expected);
                self.provided_layers.pop();
                out
            }
            ExprKind::Closure {
                params,
                ret_ty,
                body,
            } => {
                self.push_scope();
                let mut p_tys = Vec::with_capacity(params.len());
                for p in params {
                    let pt = p
                        .ty
                        .map(|t| self.lower_type(t))
                        .unwrap_or_else(|| self.prog.types.fresh_var());
                    self.bind_local(p.name, pt);
                    p_tys.push((p.mode, pt));
                }
                let r_exp = ret_ty.map(|t| self.lower_type(t));
                let bt = self.check_expr(*body, r_exp);
                if let Some(re) = r_exp {
                    self.expect_unify(re, bt, self.arena.exprs[*body].span);
                }
                self.pop_scope();
                self.prog.types.intern(Ty::Fn {
                    params: p_tys,
                    ret: r_exp.unwrap_or(bt),
                    fails: Vec::new(),
                })
            }
            ExprKind::Return(val) => {
                if let Some(v) = val {
                    let ret = self.cur_ret_ty;
                    let vt = self.check_expr(*v, Some(ret));
                    self.expect_unify(ret, vt, span);
                }
                TypeTable::NEVER
            }
            ExprKind::Break(val) => {
                if let Some(v) = val {
                    self.check_expr(*v, None);
                }
                TypeTable::NEVER
            }
            ExprKind::Continue(args) => {
                for &a in args {
                    self.check_expr(a, None);
                }
                TypeTable::NEVER
            }
        };
        self.record_expr(expr_id, ty)
    }

    fn check_stmt(&mut self, sid: StmtId) {
        match &self.arena.stmts[sid].kind {
            StmtKind::Let {
                pat,
                ty,
                init,
                else_block,
            } => {
                let exp = ty.map(|t| self.lower_type(t));
                let it = self.check_expr(*init, exp);
                if let Some(e) = exp {
                    self.expect_unify(e, it, self.arena.stmts[sid].span);
                    self.record_expr(*init, e);
                }
                let bind_ty = exp.unwrap_or(it);
                self.bind_pattern(*pat, bind_ty);
                if let Some(eb) = else_block {
                    let _ = self.check_expr(*eb, None);
                }
            }
            StmtKind::Defer { expr, .. } => {
                self.check_expr(*expr, None);
            }
            StmtKind::Assert { cond, msg } => {
                let ct = self.check_expr(*cond, Some(TypeTable::BOOL));
                self.expect_unify(TypeTable::BOOL, ct, self.arena.exprs[*cond].span);
                if let Some(m) = msg {
                    self.check_expr(*m, Some(TypeTable::STR));
                }
            }
            StmtKind::Expr(e) => {
                self.check_expr(*e, None);
            }
        }
    }

    fn check_call(
        &mut self,
        call_id: ExprId,
        callee: ExprId,
        args: &[CallArg],
        span: Span,
    ) -> TyId {
        // Check if callee is a direct function or service operation
        if let ExprKind::Path { segments, .. } = &self.arena.exprs[callee].kind {
            let seg_strs: Vec<&str> = segments.iter().map(|&s| self.interner.resolve(s)).collect();
            if seg_strs.len() == 1 && seg_strs[0] == "dbg" {
                if let Some(first) = args.first() {
                    return self.check_expr(first.expr, None);
                }
                return TypeTable::UNIT;
            }
            if let Ok(def_id) = self.index.resolve_path(
                &self.pkg_name,
                &self.cur_ns,
                self.cur_file,
                &seg_strs,
                span,
            ) {
                if let Some(sig) = self.prog.fn_sigs.get(&def_id).cloned() {
                    self.verify_callee_capabilities_and_contracts(&sig, args, span);
                    let generic_params: HashSet<Sym> = sig
                        .params
                        .iter()
                        .filter_map(|&(_, _, pt)| match self.prog.types.get(pt) {
                            Ty::Param(s) => Some(*s),
                            _ => None,
                        })
                        .collect();
                    let mut subst: HashMap<Sym, TyId> = HashMap::new();
                    for (idx, arg) in args.iter().enumerate() {
                        let exp = sig.params.get(idx).map(|&(_, _, pt)| pt);
                        let concrete_exp = exp.and_then(|pt| match self.prog.types.get(pt) {
                            Ty::Param(s) => subst.get(s).copied(),
                            _ => Some(pt),
                        });
                        let at = self.check_expr(arg.expr, concrete_exp);
                        if let Some(pt) = exp {
                            match self.prog.types.get(pt).clone() {
                                Ty::Param(s) if generic_params.contains(&s) => {
                                    if let Some(&prev) = subst.get(&s) {
                                        self.expect_unify(prev, at, self.arena.exprs[arg.expr].span);
                                    } else {
                                        subst.insert(s, at);
                                    }
                                }
                                _ => self.expect_unify(pt, at, self.arena.exprs[arg.expr].span),
                            }
                        }
                    }
                    return match self.prog.types.get(sig.ret).clone() {
                        Ty::Param(s) => subst.get(&s).copied().unwrap_or(TypeTable::UNKNOWN),
                        _ => sig.ret,
                    };
                }
            }
        }

        let cty = self.check_expr(callee, None);
        for a in args {
            self.check_expr(a.expr, None);
        }
        let r = self.prog.types.shallow_resolve(cty);
        match self.prog.types.get(r).clone() {
            Ty::Fn { ret, .. } => ret,
            _ => {
                let _ = call_id;
                TypeTable::UNKNOWN
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_method_call(
        &mut self,
        call_id: ExprId,
        receiver: ExprId,
        method: Sym,
        type_args: &[TypeId],
        args: &[CallArg],
        expected: Option<TyId>,
        span: Span,
    ) -> TyId {
        let mname = self.interner.resolve(method).to_owned();

        // Check static type constructors, stdlib modules & Service operation dispatch
        if let ExprKind::Path { segments, type_args: recv_targs } = &self.arena.exprs[receiver].kind {
            let svc_name = join_syms(self.interner, segments);
            if (svc_name == "Vec" || svc_name == "std.Vec") && matches!(mname.as_str(), "new" | "with_capacity" | "filled") {
                let elem = type_args
                    .first()
                    .or_else(|| recv_targs.first())
                    .map(|&t| self.lower_type(t))
                    .or_else(|| {
                        expected.and_then(|e| match self.prog.types.get(self.prog.types.shallow_resolve(e)) {
                            Ty::Nominal { name, args, .. } if name == "Vec" && args.len() == 1 => Some(args[0]),
                            _ => None,
                        })
                    })
                    .unwrap_or_else(|| self.prog.types.fresh_var());
                if !args.is_empty() {
                    let lt = self.check_expr(args[0].expr, Some(TypeTable::U64));
                    self.expect_unify(TypeTable::U64, lt, self.arena.exprs[args[0].expr].span);
                }
                if mname == "filled" && args.len() >= 2 {
                    let ft = self.check_expr(args[1].expr, Some(elem));
                    self.expect_unify(elem, ft, self.arena.exprs[args[1].expr].span);
                }
                let vec_def = self.index.prelude["Vec"];
                return self.prog.types.intern(Ty::Nominal { def: vec_def, name: "Vec".to_owned(), args: vec![elem] });
            }
            if (svc_name == "Bytes" || svc_name == "std.bytes.Bytes") && matches!(mname.as_str(), "new" | "with_capacity") {
                if let Some(a0) = args.first() {
                    let lt = self.check_expr(a0.expr, Some(TypeTable::U64));
                    self.expect_unify(TypeTable::U64, lt, self.arena.exprs[a0.expr].span);
                }
                let b_def = self.index.prelude["Bytes"];
                return self.prog.types.intern(Ty::Nominal { def: b_def, name: "Bytes".to_owned(), args: Vec::new() });
            }
            if svc_name == "std.slice" && mname == "new" && args.len() == 2 {
                let elem = type_args
                    .first()
                    .map(|&t| self.lower_type(t))
                    .unwrap_or_else(|| self.prog.types.fresh_var());
                let lt = self.check_expr(args[0].expr, Some(TypeTable::U64));
                self.expect_unify(TypeTable::U64, lt, self.arena.exprs[args[0].expr].span);
                let ft = self.check_expr(args[1].expr, Some(elem));
                self.expect_unify(elem, ft, self.arena.exprs[args[1].expr].span);
                return self.prog.types.intern(Ty::Slice { is_mut: false, elem });
            }
            if svc_name == "std.perf" && mname == "now_ns" {
                return TypeTable::U64;
            }
            if svc_name == "std.u64" && matches!(mname.as_str(), "popcount" | "leading_zeros" | "trailing_zeros") && args.len() == 1 {
                let xt = self.check_expr(args[0].expr, Some(TypeTable::U64));
                self.expect_unify(TypeTable::U64, xt, self.arena.exprs[args[0].expr].span);
                return TypeTable::U64;
            }
            if svc_name == "std.f64" && mname == "from_bits" && args.len() == 1 {
                let xt = self.check_expr(args[0].expr, Some(TypeTable::U64));
                self.expect_unify(TypeTable::U64, xt, self.arena.exprs[args[0].expr].span);
                return TypeTable::F64;
            }
            if svc_name == "std.num" && matches!(mname.as_str(), "parse_u64" | "parse_f64") && args.len() == 1 {
                let st = self.check_expr(args[0].expr, Some(TypeTable::STR));
                self.expect_unify(TypeTable::STR, st, self.arena.exprs[args[0].expr].span);
                return if mname == "parse_f64" { TypeTable::F64 } else { TypeTable::U64 };
            }
            if svc_name == "std.text" && mname == "push_f64_shortest" && args.len() == 2 {
                let st = self.check_expr(args[0].expr, Some(TypeTable::STR));
                let ft = self.check_expr(args[1].expr, Some(TypeTable::F64));
                self.expect_unify(TypeTable::STR, st, self.arena.exprs[args[0].expr].span);
                self.expect_unify(TypeTable::F64, ft, self.arena.exprs[args[1].expr].span);
                return TypeTable::UNIT;
            }
            if svc_name == "std.text" && mname == "join_into" && args.len() == 3 {
                let b_def = self.index.prelude["Bytes"];
                let bytes_ty = self.prog.types.intern(Ty::Nominal { def: b_def, name: "Bytes".to_owned(), args: Vec::new() });
                let str_slice = self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::STR });
                let a0 = self.check_expr(args[0].expr, Some(bytes_ty));
                let a1 = self.check_expr(args[1].expr, Some(str_slice));
                let a2 = self.check_expr(args[2].expr, Some(TypeTable::STR));
                self.expect_unify(bytes_ty, a0, self.arena.exprs[args[0].expr].span);
                self.expect_unify(str_slice, a1, self.arena.exprs[args[1].expr].span);
                self.expect_unify(TypeTable::STR, a2, self.arena.exprs[args[2].expr].span);
                return TypeTable::UNIT;
            }
            if svc_name == "std.compress" && mname == "zstd_decompress" && args.len() == 2 {
                let u8_slice = self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::U8 });
                let ct = self.check_expr(args[0].expr, Some(u8_slice));
                let mt = self.check_expr(args[1].expr, Some(TypeTable::U64));
                self.expect_unify(u8_slice, ct, self.arena.exprs[args[0].expr].span);
                self.expect_unify(TypeTable::U64, mt, self.arena.exprs[args[1].expr].span);
                let b_def = self.index.prelude["Bytes"];
                return self.prog.types.intern(Ty::Nominal { def: b_def, name: "Bytes".to_owned(), args: Vec::new() });
            }
            if svc_name == "std.hash" && matches!(mname.as_str(), "blake3" | "sha256") && args.len() == 1 {
                let u8_slice = self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::U8 });
                let dt = self.check_expr(args[0].expr, Some(u8_slice));
                self.expect_unify(u8_slice, dt, self.arena.exprs[args[0].expr].span);
                return self.prog.types.intern(Ty::Array { elem: TypeTable::U8, len: 32 });
            }
            if svc_name == "std.bytes" {
                let u8_slice = self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::U8 });
                match mname.as_str() {
                    "eq" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        let a1 = self.check_expr(args[1].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(u8_slice, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::BOOL;
                    }
                    "validate_utf8" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::UNIT;
                    }
                    "is_utf8" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::BOOL;
                    }
                    "from_str" | "read_file" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        let b_def = self.index.prelude["Bytes"];
                        return self.prog.types.intern(Ty::Nominal { def: b_def, name: "Bytes".to_owned(), args: Vec::new() });
                    }
                    "to_str" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    "load_u64_le" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::U64));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::U64, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::U64;
                    }
                    "find_byte" if args.len() == 4 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::U64));
                        let a2 = self.check_expr(args[2].expr, Some(TypeTable::U64));
                        let a3 = self.check_expr(args[3].expr, Some(TypeTable::U8));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::U64, a1, self.arena.exprs[args[1].expr].span);
                        self.expect_unify(TypeTable::U64, a2, self.arena.exprs[args[2].expr].span);
                        self.expect_unify(TypeTable::U8, a3, self.arena.exprs[args[3].expr].span);
                        return TypeTable::U64;
                    }
                    "find" if args.len() == 4 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::U64));
                        let a2 = self.check_expr(args[2].expr, Some(TypeTable::U64));
                        let a3 = self.check_expr(args[3].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::U64, a1, self.arena.exprs[args[1].expr].span);
                        self.expect_unify(TypeTable::U64, a2, self.arena.exprs[args[2].expr].span);
                        self.expect_unify(u8_slice, a3, self.arena.exprs[args[3].expr].span);
                        return TypeTable::U64;
                    }
                    _ => {}
                }
            }
            if svc_name == "std.enc" {
                let u8_slice = self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::U8 });
                let b_def = self.index.prelude["Bytes"];
                let bytes_ty = self.prog.types.intern(Ty::Nominal { def: b_def, name: "Bytes".to_owned(), args: Vec::new() });
                match mname.as_str() {
                    "hex_str" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    "push_hex_decoded" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(bytes_ty));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::STR));
                        self.expect_unify(bytes_ty, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::STR, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::U64;
                    }
                    "pack_varint" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(bytes_ty));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::U64));
                        self.expect_unify(bytes_ty, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::U64, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::UNIT;
                    }
                    "unpack_varint" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(u8_slice));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::U64));
                        self.expect_unify(u8_slice, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::U64, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::U64;
                    }
                    _ => {}
                }
            }
            if svc_name == "std.sys.Env" {
                match mname.as_str() {
                    "argc" if args.is_empty() => return TypeTable::U64,
                    "arg" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::U64));
                        self.expect_unify(TypeTable::U64, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    "var" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    "cwd" if args.is_empty() => return TypeTable::STR,
                    _ => {}
                }
            }
            if svc_name == "std.sys.Stdio" && mname == "write_err" && args.len() == 1 {
                let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                return TypeTable::UNIT;
            }
            if svc_name == "std.sys.Fs" {
                match mname.as_str() {
                    "exists" | "is_dir" | "mkdir_all" | "remove" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::BOOL;
                    }
                    "read_str" | "list_dir" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    "write_str" if args.len() == 2 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        let a1 = self.check_expr(args[1].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        self.expect_unify(TypeTable::STR, a1, self.arena.exprs[args[1].expr].span);
                        return TypeTable::BOOL;
                    }
                    _ => {}
                }
            }
            if svc_name == "std.sys.Process" {
                match mname.as_str() {
                    "exec_sh" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::I32;
                    }
                    "capture_sh" if args.len() == 1 => {
                        let a0 = self.check_expr(args[0].expr, Some(TypeTable::STR));
                        self.expect_unify(TypeTable::STR, a0, self.arena.exprs[args[0].expr].span);
                        return TypeTable::STR;
                    }
                    _ => {}
                }
            }
            if let Some(svc) = self.prog.services.get(&svc_name).cloned() {
                self.require_service(&svc_name, span);
                if let Some(layer_name) = self.lookup_provided_layer(&svc_name) {
                    self.prog
                        .static_service_calls
                        .insert(call_id, (layer_name, mname.clone()));
                } else if let Some(def_layer) = &svc.default_layer {
                    self.prog
                        .static_service_calls
                        .insert(call_id, (def_layer.clone(), mname.clone()));
                }
                if let Some((pts, rty)) = svc.ops.get(&mname) {
                    for (i, a) in args.iter().enumerate() {
                        let exp = pts.get(i).copied();
                        let at = self.check_expr(a.expr, exp);
                        if let Some(pt) = exp {
                            self.expect_unify(pt, at, self.arena.exprs[a.expr].span);
                        }
                    }
                    return *rty;
                }
            }

            // Companion static call (`Line.total(l)`, `Vec.with_capacity<u64>(8)`)
            if let Some(&comp_def) = self
                .index
                .companions
                .get(&(svc_name.clone(), mname.clone()))
            {
                if let Some(sig) = self.prog.fn_sigs.get(&comp_def).cloned() {
                    self.verify_callee_capabilities_and_contracts(&sig, args, span);
                    for (i, a) in args.iter().enumerate() {
                        let exp = sig.params.get(i).map(|p| p.2);
                        let at = self.check_expr(a.expr, exp);
                        if let Some(pt) = exp {
                            self.expect_unify(pt, at, self.arena.exprs[a.expr].span);
                        }
                    }
                    return sig.ret;
                }
            }
        }

        let rty = self.check_expr(receiver, None);
        let rr = self.prog.types.shallow_resolve(rty);
        let recv_ty_clone = self.prog.types.get(rr).clone();

        // Pass expected parameter types for builtin methods so unsuffixed integer arguments infer properly!
        for (idx, a) in args.iter().enumerate() {
            let arg_exp = match (&recv_ty_clone, mname.as_str(), idx) {
                (Ty::Nominal { name, args: vargs, .. }, "push", 0) if name == "Vec" && vargs.len() == 1 => Some(vargs[0]),
                (Ty::Nominal { name, .. }, "push_byte", 0) if name == "Bytes" => Some(TypeTable::U8),
                (Ty::Nominal { name, .. }, "byte" | "truncate" | "reserve", 0) if name == "Bytes" => Some(TypeTable::U64),
                (Ty::Nominal { name, .. }, "push_u64", 0) if name == "Bytes" => Some(TypeTable::U64),
                (Ty::Str, "byte" | "push_u64", 0) => Some(TypeTable::U64),
                (Ty::Str, "push_byte", 0) => Some(TypeTable::U8),
                (Ty::Str, "push", 0) => Some(TypeTable::STR),
                (t, "wrapping_add" | "wrapping_sub" | "wrapping_mul", 0) if t.is_int() => Some(rr),
                _ => None,
            };
            let at = self.check_expr(a.expr, arg_exp);
            if let Some(ae) = arg_exp {
                self.expect_unify(ae, at, self.arena.exprs[a.expr].span);
            }
        }

        // Built-in numeric, str, Vec, Bytes, Option, Result dot methods
        match (recv_ty_clone, mname.as_str()) {
            (_, "to_u64") => TypeTable::U64,
            (_, "to_u32" | "to_u32_sat") => TypeTable::U32,
            (_, "to_u16") => TypeTable::U16,
            (_, "to_u8") => TypeTable::U8,
            (_, "to_i64") => TypeTable::I64,
            (_, "to_i32" | "to_i32_sat") => TypeTable::I32,
            (_, "to_i16") => TypeTable::I16,
            (_, "to_i8") => TypeTable::I8,
            (_, "to_f64") => TypeTable::F64,
            (_, "to_f32") => TypeTable::F32,
            (_, "len") => TypeTable::U64,
            (_, "is_empty") => TypeTable::BOOL,
            (_, "clone") => rty,
            (t, "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "rotate_left" | "rotate_right" | "reverse_bits" | "swap_bytes") if t.is_int() => rty,
            (Ty::F64 | Ty::F32, "sqrt") => rty,
            (Ty::F64, "to_bits") => TypeTable::U64,
            (_, "cmp") => {
                let ord_def = self.index.prelude["Ordering"];
                self.prog.types.intern(Ty::Nominal { def: ord_def, name: "Ordering".to_owned(), args: Vec::new() })
            }
            (Ty::Str, "byte") => TypeTable::U8,
            (Ty::Str, "hash_fast") => TypeTable::U64,
            (Ty::Str, "push" | "push_byte" | "push_u64" | "clear") => TypeTable::UNIT,
            (Ty::Slice { .. }, "sort_u64") => TypeTable::UNIT,
            (Ty::Str, "trim" | "replace") => TypeTable::STR,
            (Ty::Str, "split" | "lines") => {
                let vec_def = self.index.prelude["Vec"];
                self.prog.types.intern(Ty::Nominal { def: vec_def, name: "Vec".to_owned(), args: vec![TypeTable::STR] })
            }
            (Ty::Nominal { name, .. }, "push" | "push_bytes" | "clear" | "sort" | "sort_u64" | "retain") if name == "Vec" => TypeTable::UNIT,
            (Ty::Nominal { name, args, .. }, "pop" | "get_cloned") if name == "Vec" && args.len() == 1 => {
                let opt_def = self.index.prelude["Option"];
                self.prog.types.intern(Ty::Nominal { def: opt_def, name: "Option".to_owned(), args: vec![args[0]] })
            }
            (Ty::Nominal { name, args, .. }, "view_of") if name == "Vec" && args.len() == 1 => {
                self.prog.types.intern(Ty::Slice { is_mut: false, elem: args[0] })
            }
            (Ty::Nominal { name, .. }, "push_byte" | "push_bytes" | "push_str" | "push_u64" | "truncate" | "reserve" | "clear") if name == "Bytes" => TypeTable::UNIT,
            (Ty::Nominal { name, .. }, "byte") if name == "Bytes" => TypeTable::U8,
            (Ty::Nominal { name, .. }, "view_of") if name == "Bytes" => {
                self.prog.types.intern(Ty::Slice { is_mut: false, elem: TypeTable::U8 })
            }
            (Ty::Nominal { def, name, .. }, _) => {
                if let Some(&comp_def) = self
                    .index
                    .companions
                    .get(&(name.clone(), mname.clone()))
                    .or_else(|| {
                        self.index
                            .companions
                            .get(&(format!("{}.{name}", self.cur_ns), mname))
                    })
                {
                    if let Some(sig) = self.prog.fn_sigs.get(&comp_def) {
                        return sig.ret;
                    }
                }
                let _ = def;
                TypeTable::UNKNOWN
            }
            _ => TypeTable::UNKNOWN,
        }
    }

    fn verify_callee_capabilities_and_contracts(
        &mut self,
        sig: &CheckedFnSig,
        args: &[CallArg],
        span: Span,
    ) {
        for svc in &sig.needs {
            self.require_service(svc, span);
        }
        // Static unsigned-literal `requires` check (`requires n <= 100` called with `150` -> `contract_violation_static`)
        if let Some(req_expr) = sig.requires {
            if let ExprKind::Binary { op, lhs, rhs } = &self.arena.exprs[req_expr].kind {
                if let (
                    ExprKind::Path { segments, .. },
                    ExprKind::Int {
                        value: bound_val, ..
                    },
                ) = (&self.arena.exprs[*lhs].kind, &self.arena.exprs[*rhs].kind)
                {
                    if segments.len() == 1 {
                        if let Some(p_idx) = sig
                            .params
                            .iter()
                            .position(|&(_, pname, _)| pname == segments[0])
                        {
                            if let Some(arg) = args.get(p_idx) {
                                if let ExprKind::Int { value: arg_val, .. } =
                                    self.arena.exprs[arg.expr].kind
                                {
                                    let ok = match op {
                                        BinOp::Le => arg_val <= *bound_val,
                                        BinOp::Lt => arg_val < *bound_val,
                                        BinOp::Ge => arg_val >= *bound_val,
                                        BinOp::Gt => arg_val > *bound_val,
                                        BinOp::Eq => arg_val == *bound_val,
                                        BinOp::Ne => arg_val != *bound_val,
                                        _ => true,
                                    };
                                    if !ok {
                                        self.diags.push(Diagnostic::error(
                                            "contract_violation_static",
                                            format!(
                                                "call to `{}` violates `requires` clause with constant `{arg_val}`",
                                                sig.name
                                            ),
                                            span,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn require_service(&mut self, svc_name: &str, span: Span) {
        if self.in_root_or_test
            || self.active_needs.contains(svc_name)
            || self.lookup_provided_layer(svc_name).is_some()
        {
            return;
        }
        self.diags.push(Diagnostic::error(
            "missing_capability",
            format!("service `{svc_name}` is required; add `needs {{ {svc_name} }}` or `provide` a layer"),
            span,
        ));
    }

    fn lookup_provided_layer(&self, svc_name: &str) -> Option<String> {
        for frame in self.provided_layers.iter().rev() {
            if let Some(l) = frame.get(svc_name) {
                return Some(l.clone());
            }
            if svc_name.starts_with("std.sys.") && frame.contains_key("std.sys.Host") {
                return Some("std.sys.Host".to_owned());
            }
        }
        None
    }

    fn check_binary(&mut self, op: BinOp, lhs: ExprId, rhs: ExprId, span: Span) -> TyId {
        match op {
            BinOp::And | BinOp::Or => {
                let lt = self.check_expr(lhs, Some(TypeTable::BOOL));
                let rt = self.check_expr(rhs, Some(TypeTable::BOOL));
                self.expect_unify(TypeTable::BOOL, lt, self.arena.exprs[lhs].span);
                self.expect_unify(TypeTable::BOOL, rt, self.arena.exprs[rhs].span);
                TypeTable::BOOL
            }
            BinOp::Coalesce => {
                let lt = self.check_expr(lhs, None);
                let rl = self.prog.types.shallow_resolve(lt);
                let payload = match self.prog.types.get(rl).clone() {
                    Ty::Nominal { name, args, .. }
                        if (name == "Option" || name == "Result") && !args.is_empty() =>
                    {
                        args[0]
                    }
                    _ => lt,
                };
                let rt = self.check_expr(rhs, Some(payload));
                self.expect_unify(payload, rt, span);
                rt
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let lt = self.check_expr(lhs, None);
                let rt = self.check_expr(rhs, Some(lt));
                let rl = self.prog.types.shallow_resolve(lt);
                let rr = self.prog.types.shallow_resolve(rt);
                // Blood implicit widening rule 1: unsigned comparisons zero-extend narrower unsigned ints
                let both_unsigned = self.prog.types.get(rl).is_unsigned_int()
                    && self.prog.types.get(rr).is_unsigned_int();
                if !both_unsigned {
                    self.expect_unify(lt, rt, span);
                }
                TypeTable::BOOL
            }
            BinOp::Shl | BinOp::Shr => {
                let lt = self.check_expr(lhs, None);
                let rt = self.check_expr(rhs, None);
                let rl = self.prog.types.shallow_resolve(lt);
                let rr = self.prog.types.shallow_resolve(rt);
                // Blood implicit widening rule 2: unsigned lhs allows narrower unsigned shift count
                let valid_widened_shift = self.prog.types.get(rl).is_unsigned_int()
                    && (self.prog.types.get(rr).is_unsigned_int()
                        || matches!(self.prog.types.get(rr), Ty::InferInt(_)))
                    && self.prog.types.get(rr).int_bits().unwrap_or(8)
                        <= self.prog.types.get(rl).int_bits().unwrap_or(64);
                if !valid_widened_shift {
                    self.expect_unify(lt, rt, span);
                }
                lt
            }
            _ => {
                let lt = self.check_expr(lhs, None);
                let rt = self.check_expr(rhs, Some(lt));
                self.expect_unify(lt, rt, span);
                lt
            }
        }
    }

    fn bind_pattern(&mut self, pat_id: PatId, ty: TyId) {
        match &self.arena.pats[pat_id].kind {
            PatKind::Bind { name, .. } => self.bind_local(*name, ty),
            PatKind::Tuple(pats) => {
                let r = self.prog.types.shallow_resolve(ty);
                let elems = match self.prog.types.get(r).clone() {
                    Ty::Tuple(es) => es,
                    _ => vec![TypeTable::UNKNOWN; pats.len()],
                };
                for (i, &p) in pats.iter().enumerate() {
                    self.bind_pattern(p, elems.get(i).copied().unwrap_or(TypeTable::UNKNOWN));
                }
            }
            PatKind::Variant {
                ty_path,
                variant,
                positional,
                named,
                ..
            } => {
                if !ty_path.is_empty() {
                    let segs: Vec<&str> = ty_path.iter().map(|&s| self.interner.resolve(s)).collect();
                    if let Ok(edef) = self.index.resolve_path(
                        &self.pkg_name,
                        &self.cur_ns,
                        self.cur_file,
                        &segs,
                        self.arena.pats[pat_id].span,
                    ) {
                        let nty = self.prog.types.intern(Ty::Nominal {
                            def: edef,
                            name: (*segs.last().unwrap()).to_owned(),
                            args: Vec::new(),
                        });
                        let _ = self.prog.types.unify(ty, nty);
                    }
                }
                let r = self.prog.types.shallow_resolve(ty);
                let vname = self.interner.resolve(*variant);
                let variant_fields: Vec<(Option<String>, TyId)> = match self.prog.types.get(r).clone() {
                    Ty::Nominal { name, args, .. }
                        if (name == "Option" && vname == "Some")
                            || (name == "Result" && vname == "Ok") =>
                    {
                        vec![(Some("value".to_owned()), args.first().copied().unwrap_or(TypeTable::UNKNOWN))]
                    }
                    Ty::Nominal { name, args, .. } if name == "Result" && vname == "Err" => {
                        vec![(Some("error".to_owned()), args.get(1).copied().unwrap_or(TypeTable::UNKNOWN))]
                    }
                    Ty::Nominal { def, .. } => self
                        .prog
                        .enum_variants
                        .get(&def)
                        .and_then(|vs| vs.iter().find(|(n, _)| n == vname).map(|(_, fs)| fs.clone()))
                        .or_else(|| self.prog.struct_fields.get(&def).map(|fs| fs.iter().map(|(n, t)| (Some(n.clone()), *t)).collect()))
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                for (i, &p) in positional.iter().enumerate() {
                    let fty = variant_fields.get(i).map(|(_, t)| *t).unwrap_or(TypeTable::UNKNOWN);
                    self.bind_pattern(p, fty);
                }
                for (i, nf) in named.iter().enumerate() {
                    let fname = self.interner.resolve(nf.name);
                    let fty = variant_fields
                        .iter()
                        .find(|(n, _)| n.as_deref() == Some(fname))
                        .or_else(|| variant_fields.get(i))
                        .map(|(_, t)| *t)
                        .unwrap_or(TypeTable::UNKNOWN);
                    if let Some(sub) = nf.pat {
                        self.bind_pattern(sub, fty);
                    } else {
                        self.bind_local(nf.name, fty);
                    }
                }
            }
            PatKind::Or(alts) => {
                for &a in alts {
                    self.bind_pattern(a, ty);
                }
            }
            _ => {}
        }
    }

    fn expect_unify(&mut self, expected: TyId, actual: TyId, span: Span) {
        if !self.prog.types.unify(expected, actual) {
            self.diags.push(Diagnostic::error(
                "type_mismatch",
                format!(
                    "expected `{}`, found `{}`",
                    self.prog.types.display(expected),
                    self.prog.types.display(actual)
                ),
                span,
            ));
        }
    }

    #[inline]
    fn record_expr(&mut self, id: ExprId, ty: TyId) -> TyId {
        self.prog.expr_types.insert(id, ty);
        ty
    }

    fn push_scope(&mut self) {
        self.locals.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.locals.pop();
    }

    fn bind_local(&mut self, name: Sym, ty: TyId) {
        if let Some(top) = self.locals.last_mut() {
            top.insert(name, ty);
        }
    }

    fn lookup_local(&self, name: Sym) -> Option<TyId> {
        for scope in self.locals.iter().rev() {
            if let Some(&ty) = scope.get(&name) {
                return Some(ty);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_syntax::parse_source_into;
    use std::fs;
    use std::path::PathBuf;

    fn check_src(src: &str) -> Result<TypedProgram, Vec<Diagnostic>> {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(FileId(0), src, &mut arena, &mut interner).unwrap();
        let mut index = SymbolIndex::new();
        index.index_package("test_pkg", &arena, &interner, &items)?;
        TypeChecker::new("test_pkg", &arena, &interner, &index).check_items(&items)
    }

    #[test]
    fn enforces_zero_vtable_services_layers_fails_and_static_contracts() {
        // 1. Valid `service` + stateful `layer` + `provide` records static layer dispatch
        let ok_prog = check_src(
            r#"
namespace bench
pub service Scorer {
    fn score(acc: u64, x: u64) -> u64
}
pub layer MixScorer: Scorer {
    let bias: u64 = 42
    fn score(acc: u64, x: u64) -> u64 { acc + x + bias }
}
priv fn run_loop(n: u64) -> u64 needs { Scorer } {
    Scorer.score(0, n)
}
pub fn entry() -> u64 {
    provide { MixScorer } {
        Scorer.score(1, 2) + run_loop(3)
    }
}
"#,
        )
        .expect("service + layer + provide must typecheck cleanly");
        assert!(
            ok_prog
                .static_service_calls
                .values()
                .any(|(layer, op)| layer == "MixScorer" && op == "score"),
            "must resolve Scorer.score statically to MixScorer without vtables"
        );

        // 2. Missing capability in non-root helper is rejected
        let cap_err = check_src(
            r#"
namespace bad_cap
pub service Clock { fn now() -> u64 }
pub fn leak() -> u64 { Clock.now() }
"#,
        )
        .expect_err("must reject unprovided service call");
        assert_eq!(cap_err[0].code, "missing_capability");

        // 3. Unhandled `fail` in non-`fails` function is rejected
        let fail_err = check_src(
            r#"
namespace bad_fail
pub struct Boom { pub code: u64 }
pub fn explode() -> u64 { fail Boom { code: 1 } }
"#,
        )
        .expect_err("must reject undeclared fail");
        assert_eq!(fail_err[0].code, "unhandled_failure");

        // 4. Static unsigned literal `requires` contract violation
        let req_err = check_src(
            r#"
namespace bad_req
pub fn set_pct(n: u64) -> u64 requires n <= 100 { n }
pub fn caller() -> u64 { set_pct(150) }
"#,
        )
        .expect_err("must reject constant literal violating requires");
        assert_eq!(req_err[0].code, "contract_violation_static");
    }

    #[test]
    fn typechecks_unsigned_widening_derives_and_real_blood_hello_and_tour() {
        // Unsigned comparison & shift widening (`u32 < u64` and `u64 >> u32`) + `@derive` plan
        let prog = check_src(
            r#"
namespace demo
@derive(Copy, Eq, Ord, Hash, Show, Default)
pub struct Pair { pub a: u64, pub b: u64 }
pub fn widen(i: u32, x: u64) -> bool {
    let shifted: u64 = x >> i
    i < shifted
}
"#,
        )
        .expect("unsigned widening & @derive must succeed");
        assert_eq!(prog.derive_plans.len(), 1);
        let plan = prog.derive_plans.values().next().unwrap();
        assert_eq!(plan.ops.len(), 5); // Eq, Ord, Hash, Show, Default (Copy is structural marker)

        // Real `hello.blood` and `tour.blood` from frozen `blood/`
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../blood");
        for rel in [
            "skills/blood/examples/hello.blood",
            "skills/blood/examples/tour.blood",
        ] {
            let src = fs::read_to_string(root.join(rel)).unwrap();
            check_src(&src).unwrap_or_else(|errs| {
                panic!("failed to typecheck {rel}: {errs:?}");
            });
        }
    }
}
