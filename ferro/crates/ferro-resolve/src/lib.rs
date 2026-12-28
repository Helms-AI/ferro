use std::collections::{HashMap, HashSet};

use ferro_core::diag::{Diagnostic, FileId, Span};
use ferro_core::intern::{DefId, Interner, Sym};
use ferro_syntax::ast::*;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum DefKind {
    Struct,
    Enum,
    TypeAlias,
    Const,
    Fn,
    Trait,
    Service,
    Layer,
    Bundle,
    Test,
    PreludeBuiltin,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HomeRealm {
    pub pkg: String,
    pub ns: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DefEntry {
    pub id: DefId,
    pub kind: DefKind,
    pub pkg: String,
    pub ns: String,
    pub name: String,
    pub vis: Visibility,
    pub file: FileId,
    pub item: Option<ItemId>,
    pub is_linear: bool,
    pub has_priv_fields: bool,
    pub copy_derived: bool,
    pub derives: Vec<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct SymbolIndex {
    pub defs: HashMap<DefId, DefEntry>,
    /// Keyed by `(ns, name)` -> list of candidate `DefId`s across loaded packages
    by_ns_name: HashMap<(String, String), Vec<DefId>>,
    /// Keyed by full qualified name `"ns.name"` or `"name"`
    by_fqn: HashMap<String, Vec<DefId>>,
    /// Companion methods keyed by `(type_fqn_or_short, method_name)` -> `DefId`
    pub companions: HashMap<(String, String), DefId>,
    /// Prelude bare names -> `DefId`
    pub prelude: HashMap<String, DefId>,
}

const PRELUDE_NAMES: &[(&str, DefKind)] = &[
    ("Option", DefKind::Enum),
    ("Result", DefKind::Enum),
    ("Ordering", DefKind::Enum),
    ("Vec", DefKind::Struct),
    ("Map", DefKind::Struct),
    ("Set", DefKind::Struct),
    ("Box", DefKind::Struct),
    ("Bytes", DefKind::Struct),
    ("Arena", DefKind::Service),
    ("NotFound", DefKind::Struct),
    ("Malformed", DefKind::Struct),
    ("Overflow", DefKind::Struct),
    ("IoError", DefKind::Struct),
    ("Eq", DefKind::Trait),
    ("Ord", DefKind::Trait),
    ("Copy", DefKind::Trait),
    ("Clone", DefKind::Trait),
    ("Discard", DefKind::Trait),
    ("Hash", DefKind::Trait),
    ("Show", DefKind::Trait),
    ("Default", DefKind::Trait),
    ("Shared", DefKind::Struct),
    ("Mutex", DefKind::Struct),
    ("Atomic", DefKind::Struct),
    ("Tape", DefKind::Struct),
    ("dbg", DefKind::Fn),
];

impl Default for SymbolIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SymbolIndex {
    pub fn new() -> Self {
        let mut idx = Self {
            defs: HashMap::new(),
            by_ns_name: HashMap::new(),
            by_fqn: HashMap::new(),
            companions: HashMap::new(),
            prelude: HashMap::new(),
        };
        idx.install_prelude();
        idx
    }

    fn install_prelude(&mut self) {
        for &(name, kind) in PRELUDE_NAMES {
            let id = DefId::from_canonical_name("std", "std", name);
            let entry = DefEntry {
                id,
                kind,
                pkg: "std".to_owned(),
                ns: "std".to_owned(),
                name: name.to_owned(),
                vis: Visibility::Pub,
                file: FileId(u32::MAX),
                item: None,
                is_linear: matches!(name, "Shared"),
                has_priv_fields: false,
                copy_derived: matches!(name, "Ordering" | "NotFound" | "Malformed" | "Overflow"),
                derives: Vec::new(),
                span: Span::default(),
            };
            self.defs.insert(id, entry);
            self.prelude.insert(name.to_owned(), id);
            self.by_fqn
                .entry(format!("std.{name}"))
                .or_default()
                .push(id);
            self.by_ns_name
                .entry(("std".to_owned(), name.to_owned()))
                .or_default()
                .push(id);
        }
    }

    pub fn index_package(
        &mut self,
        pkg_name: &str,
        arena: &AstArena,
        interner: &Interner,
        items: &[ItemId],
    ) -> Result<(), Vec<Diagnostic>> {
        let mut diags = Vec::new();
        let mut seen_in_pkg: HashSet<(String, String)> = HashSet::new();

        for &item_id in items {
            let item = &arena.items[item_id];
            let ns = join_syms(interner, &item.namespace);
            let file = item.span.file;

            let (kind, vis, name, is_linear, has_priv_fields, attrs, companion_owner) =
                match &item.kind {
                    ItemKind::Struct {
                        attrs,
                        vis,
                        is_linear,
                        name,
                        fields,
                        ..
                    } => {
                        let priv_f = fields.iter().any(|f| f.vis == Visibility::Priv);
                        (
                            DefKind::Struct,
                            *vis,
                            interner.resolve(*name).to_owned(),
                            *is_linear,
                            priv_f,
                            attrs.as_slice(),
                            None,
                        )
                    }
                    ItemKind::Enum {
                        attrs,
                        vis,
                        is_linear,
                        name,
                        ..
                    } => (
                        DefKind::Enum,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        *is_linear,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::TypeAlias {
                        attrs, vis, name, ..
                    } => (
                        DefKind::TypeAlias,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::Const {
                        attrs, vis, name, ..
                    } => (
                        DefKind::Const,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::Fn(decl) => {
                        let mname = interner.resolve(decl.sig.name).to_owned();
                        let (full_name, comp) = if let Some(c) = decl.sig.companion {
                            let cname = interner.resolve(c).to_owned();
                            (format!("{cname}.{mname}"), Some((cname, mname)))
                        } else {
                            (mname, None)
                        };
                        (
                            DefKind::Fn,
                            decl.sig.vis,
                            full_name,
                            false,
                            false,
                            decl.attrs.as_slice(),
                            comp,
                        )
                    }
                    ItemKind::Trait {
                        attrs, vis, name, ..
                    } => (
                        DefKind::Trait,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::Service {
                        attrs, vis, name, ..
                    } => (
                        DefKind::Service,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::Layer {
                        attrs, vis, name, ..
                    } => (
                        DefKind::Layer,
                        *vis,
                        join_syms(interner, name),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                    ItemKind::Bundle { vis, name, .. } => (
                        DefKind::Bundle,
                        *vis,
                        interner.resolve(*name).to_owned(),
                        false,
                        false,
                        &[][..],
                        None,
                    ),
                    ItemKind::Impl { .. } => continue,
                    ItemKind::Test { title, attrs, .. } => (
                        DefKind::Test,
                        Visibility::Priv,
                        format!("test::{title}@{}", item_id.0),
                        false,
                        false,
                        attrs.as_slice(),
                        None,
                    ),
                };

            let derives = extract_derives(interner, attrs, &mut diags);
            let copy_derived = derives.iter().any(|d| d == "Copy" || d == "std.Copy");

            if kind != DefKind::Test && !seen_in_pkg.insert((ns.clone(), name.clone())) {
                diags.push(Diagnostic::error(
                    "duplicate_definition",
                    format!(
                        "duplicate definition `{}` in namespace `{}` of package `{pkg_name}`",
                        name,
                        if ns.is_empty() { "<root>" } else { &ns }
                    ),
                    item.span,
                ));
                continue;
            }

            let def_id = DefId::from_canonical_name(pkg_name, &ns, &name);
            let fqn = if ns.is_empty() {
                name.clone()
            } else {
                format!("{ns}.{name}")
            };

            if vis != Visibility::Priv {
                if let Some(existing) = self.by_fqn.get(&fqn) {
                    if existing.iter().any(|eid| {
                        let e = &self.defs[eid];
                        e.vis != Visibility::Priv && e.pkg != pkg_name
                    }) {
                        diags.push(Diagnostic::error(
                            "duplicate_definition",
                            format!("public symbol `{fqn}` is already exported by another package"),
                            item.span,
                        ));
                        continue;
                    }
                }
            }

            if let Some((owner_ty, method)) = companion_owner {
                self.companions
                    .insert((owner_ty.clone(), method.clone()), def_id);
                if !ns.is_empty() {
                    self.companions
                        .insert((format!("{ns}.{owner_ty}"), method), def_id);
                }
            }

            let entry = DefEntry {
                id: def_id,
                kind,
                pkg: pkg_name.to_owned(),
                ns: ns.clone(),
                name: name.clone(),
                vis,
                file,
                item: Some(item_id),
                is_linear,
                has_priv_fields,
                copy_derived,
                derives,
                span: item.span,
            };
            self.defs.insert(def_id, entry);
            self.by_ns_name.entry((ns, name)).or_default().push(def_id);
            self.by_fqn.entry(fqn).or_default().push(def_id);
        }

        if diags.is_empty() {
            Ok(())
        } else {
            Err(diags)
        }
    }

    /// Resolves a dotted path from `(caller_pkg, caller_ns, caller_file)` using Blood's no-import rule:
    /// 1. Current namespace (`caller_ns.<path>`) including same-package `priv` items
    /// 2. Root / absolute qualified path (`<path>`) — public wins; `priv` allowed only in declaring file
    /// 3. `@prelude` bare symbol (`Option`, `Vec`, `Result`, etc.)
    pub fn resolve_path(
        &self,
        caller_pkg: &str,
        caller_ns: &str,
        caller_file: FileId,
        segments: &[&str],
        use_span: Span,
    ) -> Result<DefId, Diagnostic> {
        let joined = segments.join(".");

        // 1. Same namespace lookup (`caller_ns.<joined>`)
        if segments.len() == 1 {
            if let Some(cands) = self
                .by_ns_name
                .get(&(caller_ns.to_owned(), segments[0].to_owned()))
            {
                if let Some(&id) = cands
                    .iter()
                    .find(|&&id| self.defs[&id].pkg == caller_pkg)
                    .or_else(|| cands.iter().find(|&&id| self.defs[&id].vis != Visibility::Priv))
                    .or_else(|| cands.first())
                {
                    let def = &self.defs[&id];
                    self.check_item_visibility(caller_pkg, caller_ns, caller_file, def, false, use_span)?;
                    return Ok(id);
                }
            }
        } else if !caller_ns.is_empty() {
            let scoped_fqn = format!("{caller_ns}.{joined}");
            if let Some(cands) = self.by_fqn.get(&scoped_fqn) {
                if let Some(&id) = cands
                    .iter()
                    .find(|&&id| self.defs[&id].vis != Visibility::Priv || self.defs[&id].pkg == caller_pkg)
                {
                    let def = &self.defs[&id];
                    self.check_item_visibility(caller_pkg, caller_ns, caller_file, def, true, use_span)?;
                    return Ok(id);
                }
            }
        }

        // 2. Absolute / qualified lookup (`<joined>`)
        if let Some(cands) = self.by_fqn.get(&joined) {
            // Public match always wins qualified spelling
            if let Some(&pub_id) = cands.iter().find(|&&id| self.defs[&id].vis != Visibility::Priv)
            {
                return Ok(pub_id);
            }
            if let Some(&priv_id) = cands.first() {
                let def = &self.defs[&priv_id];
                self.check_item_visibility(
                    caller_pkg,
                    caller_ns,
                    caller_file,
                    def,
                    segments.len() > 1,
                    use_span,
                )?;
                return Ok(priv_id);
            }
        }

        // 3. `@prelude` lookup for bare 1-segment name
        if segments.len() == 1 {
            if let Some(&pre_id) = self.prelude.get(segments[0]) {
                return Ok(pre_id);
            }
        }

        Err(Diagnostic::error(
            "unbound_name",
            format!("cannot resolve `{joined}` in namespace `{caller_ns}`"),
            use_span,
        ))
    }

    fn check_item_visibility(
        &self,
        caller_pkg: &str,
        caller_ns: &str,
        caller_file: FileId,
        def: &DefEntry,
        qualified_lookup: bool,
        use_span: Span,
    ) -> Result<(), Diagnostic> {
        if def.vis != Visibility::Priv {
            return Ok(());
        }
        // Private companion (`priv fn Line.total`) is file-local even on dot calls
        if def.kind == DefKind::Fn && def.name.contains('.') && def.file != caller_file {
            return Err(Diagnostic::error(
                "privacy_violation",
                format!("private companion `{}` is visible only in its declaring file", def.name),
                use_span,
            ));
        }
        if qualified_lookup && def.file != caller_file {
            return Err(Diagnostic::error(
                "privacy_violation",
                format!(
                    "qualified access to private item `{}.{}` is restricted to its declaring file",
                    def.ns, def.name
                ),
                use_span,
            ));
        }
        if def.pkg != caller_pkg || def.ns != caller_ns {
            return Err(Diagnostic::error(
                "privacy_violation",
                format!("`{}` is private to `({}:{})`", def.name, def.pkg, def.ns),
                use_span,
            ));
        }
        Ok(())
    }

    /// Enforces Blood's home-sealing rule:
    /// - Constructing or destructuring any `linear struct` / `linear enum` is sealed strictly to `(def.pkg, def.ns)`.
    /// - Constructing or mutating a struct with `priv` fields is sealed strictly to `(def.pkg, def.ns)`.
    pub fn check_home_construction_or_destructure(
        &self,
        caller_pkg: &str,
        caller_ns: &str,
        target_id: DefId,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let Some(def) = self.defs.get(&target_id) else {
            return Ok(());
        };
        let is_home = def.pkg == caller_pkg && def.ns == caller_ns;
        if def.is_linear && !is_home {
            return Err(Diagnostic::error(
                "privacy_violation",
                format!(
                    "linear type `{}` is home-sealed to `({}:{})`; use its public constructors/consumers",
                    def.name, def.pkg, def.ns
                ),
                span,
            ));
        }
        if def.has_priv_fields && !is_home {
            return Err(Diagnostic::error(
                "privacy_violation",
                format!(
                    "type `{}` has private fields and can only be constructed or destructured in `({}:{})`",
                    def.name, def.pkg, def.ns
                ),
                span,
            ));
        }
        Ok(())
    }
}

pub fn join_syms(interner: &Interner, syms: &[Sym]) -> String {
    syms.iter()
        .map(|&s| interner.resolve(s))
        .collect::<Vec<_>>()
        .join(".")
}

fn extract_derives(interner: &Interner, attrs: &[Attr], diags: &mut Vec<Diagnostic>) -> Vec<String> {
    let mut out = Vec::new();
    for attr in attrs {
        let attr_name = join_syms(interner, &attr.path);
        if attr_name == "derive" {
            for arg in &attr.args {
                if let AttrArg::Path(p) = arg {
                    let d = join_syms(interner, p);
                    if d == "Clone" || d == "std.Clone" {
                        diags.push(Diagnostic::error(
                            "derive_attr",
                            "`Clone` is structural and automatic in Blood/Ferro; remove `Clone` from `@derive(...)`",
                            attr.span,
                        ));
                    } else {
                        out.push(d);
                    }
                }
            }
        }
    }
    out
}

/// Validates resolution and home-sealing rules across all parsed items in `pkg_name`.
pub fn validate_package_items(
    pkg_name: &str,
    arena: &AstArena,
    interner: &Interner,
    items: &[ItemId],
    index: &SymbolIndex,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    for &item_id in items {
        let item = &arena.items[item_id];
        let ns = join_syms(interner, &item.namespace);
        let file = item.span.file;
        match &item.kind {
            ItemKind::Fn(decl) => {
                if let Some(body) = decl.body {
                    check_expr_privacy(pkg_name, &ns, file, arena, interner, index, body, &mut diags);
                }
            }
            ItemKind::Test { body, .. } => {
                check_expr_privacy(pkg_name, &ns, file, arena, interner, index, *body, &mut diags);
            }
            _ => {}
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

fn check_expr_privacy(
    pkg: &str,
    ns: &str,
    file: FileId,
    arena: &AstArena,
    interner: &Interner,
    index: &SymbolIndex,
    expr_id: ExprId,
    diags: &mut Vec<Diagnostic>,
) {
    let expr = &arena.exprs[expr_id];
    match &expr.kind {
        ExprKind::StructLit { path, fields, spread, .. } => {
            let segs: Vec<&str> = path.iter().map(|&s| interner.resolve(s)).collect();
            if let Ok(def_id) = index.resolve_path(pkg, ns, file, &segs, expr.span) {
                if let Err(d) = index.check_home_construction_or_destructure(pkg, ns, def_id, expr.span) {
                    diags.push(d);
                }
            }
            for &(_, v) in fields {
                if let Some(vid) = v {
                    check_expr_privacy(pkg, ns, file, arena, interner, index, vid, diags);
                }
            }
            if let Some(sp) = spread {
                check_expr_privacy(pkg, ns, file, arena, interner, index, *sp, diags);
            }
        }
        ExprKind::Block { stmts, tail } => {
            for &sid in stmts {
                match &arena.stmts[sid].kind {
                    StmtKind::Let { init, else_block, .. } => {
                        check_expr_privacy(pkg, ns, file, arena, interner, index, *init, diags);
                        if let Some(eb) = else_block {
                            check_expr_privacy(pkg, ns, file, arena, interner, index, *eb, diags);
                        }
                    }
                    StmtKind::Defer { expr: e, .. } | StmtKind::Expr(e) => {
                        check_expr_privacy(pkg, ns, file, arena, interner, index, *e, diags);
                    }
                    StmtKind::Assert { cond, msg } => {
                        check_expr_privacy(pkg, ns, file, arena, interner, index, *cond, diags);
                        if let Some(m) = msg {
                            check_expr_privacy(pkg, ns, file, arena, interner, index, *m, diags);
                        }
                    }
                }
            }
            if let Some(t) = tail {
                check_expr_privacy(pkg, ns, file, arena, interner, index, *t, diags);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            check_expr_privacy(pkg, ns, file, arena, interner, index, *callee, diags);
            for a in args {
                check_expr_privacy(pkg, ns, file, arena, interner, index, a.expr, diags);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            check_expr_privacy(pkg, ns, file, arena, interner, index, *receiver, diags);
            for a in args {
                check_expr_privacy(pkg, ns, file, arena, interner, index, a.expr, diags);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Assign { target: lhs, value: rhs, .. } => {
            check_expr_privacy(pkg, ns, file, arena, interner, index, *lhs, diags);
            check_expr_privacy(pkg, ns, file, arena, interner, index, *rhs, diags);
        }
        ExprKind::If { cond, then_branch, else_branch } => {
            check_expr_privacy(pkg, ns, file, arena, interner, index, *cond, diags);
            check_expr_privacy(pkg, ns, file, arena, interner, index, *then_branch, diags);
            if let Some(eb) = else_branch {
                check_expr_privacy(pkg, ns, file, arena, interner, index, *eb, diags);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_syntax::parse_source_into;

    #[test]
    fn resolves_no_import_namespaces_prelude_and_companions() {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let f1 = parse_source_into(
            FileId(0),
            "namespace shop.cart\npub struct Line { pub qty: u64 }\npriv fn secret() -> u64 { 7 }\npub fn Line.total(l: Line) -> u64 { l.qty + secret() }\n",
            &mut arena,
            &mut interner,
        )
        .unwrap();
        let f2 = parse_source_into(
            FileId(1),
            "namespace shop.cart\npub fn sibling_uses_priv() -> u64 { secret() }\n",
            &mut arena,
            &mut interner,
        )
        .unwrap();

        let mut all = f1;
        all.extend(f2);
        let mut idx = SymbolIndex::new();
        idx.index_package("shop", &arena, &interner, &all).unwrap();

        // Sibling file in same `(pkg, ns)` resolves `secret` bare
        assert!(idx
            .resolve_path("shop", "shop.cart", FileId(1), &["secret"], Span::default())
            .is_ok());
        // Different package claiming same `namespace shop.cart` CANNOT access `secret`!
        let cross_pkg = idx.resolve_path("evil", "shop.cart", FileId(2), &["secret"], Span::default());
        assert_eq!(cross_pkg.unwrap_err().code, "privacy_violation");

        // `@prelude` bare `Vec` and `Option` resolve automatically
        assert!(idx
            .resolve_path("shop", "shop.cart", FileId(0), &["Vec"], Span::default())
            .is_ok());
        assert!(idx
            .resolve_path("shop", "shop.cart", FileId(0), &["Option"], Span::default())
            .is_ok());
        // Companion `Line.total` indexed
        assert!(idx
            .companions
            .contains_key(&("shop.cart.Line".to_owned(), "total".to_owned())));
    }

    #[test]
    fn enforces_home_sealing_on_linear_types_and_priv_fields_and_refuses_derive_clone() {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(
            FileId(0),
            "namespace core.token\npub linear struct Permit { pub id: u64 }\npub struct Sealed { priv raw: u64 }\nnamespace app\npub fn bad1() -> core.token.Permit { core.token.Permit { id: 1 } }\npub fn bad2() -> core.token.Sealed { core.token.Sealed { raw: 2 } }\n",
            &mut arena,
            &mut interner,
        )
        .unwrap();

        let mut idx = SymbolIndex::new();
        idx.index_package("demo", &arena, &interner, &items).unwrap();
        let errs = validate_package_items("demo", &arena, &interner, &items, &idx)
            .expect_err("must reject construction of linear & priv-field structs outside home ns");
        assert_eq!(errs.len(), 2);
        assert!(errs.iter().all(|e| e.code == "privacy_violation"));

        // Also refuse `@derive(Clone)` per Blood specification
        let mut arena2 = AstArena::new();
        let mut interner2 = Interner::new();
        let clone_items = parse_source_into(
            FileId(1),
            "namespace a\n@derive(Clone)\npub struct Foo { pub x: u64 }\n",
            &mut arena2,
            &mut interner2,
        )
        .unwrap();
        let mut idx2 = SymbolIndex::new();
        let derrs = idx2
            .index_package("demo", &arena2, &interner2, &clone_items)
            .expect_err("must refuse @derive(Clone)");
        assert_eq!(derrs[0].code, "derive_attr");
    }
}
