use crate::ast::*;
use ferro_core::intern::{Interner, Sym};

/// Canonical Blood/Ferro source formatter operating directly over the flat `AstArena`.
pub fn format_items(arena: &AstArena, interner: &Interner, items: &[ItemId]) -> String {
    let mut out = String::new();
    let mut last_ns: Option<Vec<Sym>> = None;

    for &item_id in items {
        let item = &arena.items[item_id];
        if last_ns.as_ref() != Some(&item.namespace) && !item.namespace.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("namespace ");
            out.push_str(&fmt_path(interner, &item.namespace));
            out.push('\n');
            last_ns = Some(item.namespace.clone());
        }
        if !out.is_empty() {
            out.push('\n');
        }
        fmt_item(&mut out, arena, interner, item);
    }
    out
}

fn fmt_path(interner: &Interner, segs: &[Sym]) -> String {
    segs.iter()
        .map(|&s| interner.resolve(s))
        .collect::<Vec<_>>()
        .join(".")
}

fn fmt_vis(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Pub => "pub ",
        Visibility::Priv => "priv ",
        Visibility::Bare => "",
    }
}

fn fmt_attrs(out: &mut String, interner: &Interner, attrs: &[Attr]) {
    for attr in attrs {
        out.push('@');
        out.push_str(&fmt_path(interner, &attr.path));
        if !attr.args.is_empty() {
            out.push('(');
            for (idx, arg) in attr.args.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                match arg {
                    AttrArg::Path(p) => out.push_str(&fmt_path(interner, p)),
                    AttrArg::Str(s) => out.push_str(&format!("{s:?}")),
                    AttrArg::Int(n) => out.push_str(&n.to_string()),
                    AttrArg::KeyValue { key, .. } => {
                        out.push_str(interner.resolve(*key));
                        out.push_str(": ...");
                    }
                }
            }
            out.push(')');
        }
        out.push('\n');
    }
}

fn fmt_item(out: &mut String, arena: &AstArena, interner: &Interner, item: &Item) {
    match &item.kind {
        ItemKind::Struct {
            attrs,
            docs,
            vis,
            is_linear,
            name,
            fields,
            ..
        } => {
            if !docs.is_empty() {
                for line in docs.lines() {
                    out.push_str("/// ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            fmt_attrs(out, interner, attrs);
            out.push_str(fmt_vis(*vis));
            if *is_linear {
                out.push_str("linear ");
            }
            out.push_str("struct ");
            out.push_str(interner.resolve(*name));
            out.push_str(" {\n");
            for f in fields {
                out.push_str("    ");
                out.push_str(fmt_vis(f.vis));
                out.push_str(interner.resolve(f.name));
                out.push_str(": ");
                out.push_str(&fmt_type(arena, interner, f.ty));
                out.push('\n');
            }
            out.push_str("}\n");
        }
        ItemKind::Fn(decl) => {
            if !decl.docs.is_empty() {
                for line in decl.docs.lines() {
                    out.push_str("/// ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            fmt_attrs(out, interner, &decl.attrs);
            out.push_str(fmt_vis(decl.sig.vis));
            out.push_str("fn ");
            if let Some(comp) = decl.sig.companion {
                out.push_str(interner.resolve(comp));
                out.push('.');
            }
            out.push_str(interner.resolve(decl.sig.name));
            out.push('(');
            for (i, p) in decl.sig.params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                match p.mode {
                    PassMode::Mut => out.push_str("mut "),
                    PassMode::Move => out.push_str("move "),
                    PassMode::View => out.push_str("view "),
                    PassMode::Borrow => {}
                }
                out.push_str(interner.resolve(p.name));
                out.push_str(": ");
                out.push_str(&fmt_type(arena, interner, p.ty));
            }
            out.push(')');
            if let Some(ret) = decl.sig.ret_ty {
                out.push_str(" -> ");
                out.push_str(&fmt_type(arena, interner, ret));
            }
            if let Some(body) = decl.body {
                out.push(' ');
                fmt_expr(out, arena, interner, body, 0);
                out.push('\n');
            } else {
                out.push('\n');
            }
        }
        ItemKind::Test { attrs, title, body } => {
            fmt_attrs(out, interner, attrs);
            out.push_str(&format!("test {title:?} "));
            fmt_expr(out, arena, interner, *body, 0);
            out.push('\n');
        }
        ItemKind::Const {
            attrs,
            vis,
            name,
            ty,
            value,
        } => {
            fmt_attrs(out, interner, attrs);
            out.push_str(fmt_vis(*vis));
            out.push_str("const ");
            out.push_str(interner.resolve(*name));
            out.push_str(": ");
            out.push_str(&fmt_type(arena, interner, *ty));
            out.push_str(" = ");
            fmt_expr(out, arena, interner, *value, 0);
            out.push('\n');
        }
        _ => {}
    }
}

pub fn fmt_type(arena: &AstArena, interner: &Interner, ty: TypeId) -> String {
    match &arena.types[ty].kind {
        TypeKind::Unit => "()".to_owned(),
        TypeKind::Never => "!".to_owned(),
        TypeKind::Path { segments, args } => {
            let base = fmt_path(interner, segments);
            if args.is_empty() {
                base
            } else {
                let rendered: Vec<String> =
                    args.iter().map(|&a| fmt_type(arena, interner, a)).collect();
                format!("{base}<{}>", rendered.join(", "))
            }
        }
        TypeKind::Slice { is_mut, elem } => {
            let inner = fmt_type(arena, interner, *elem);
            if *is_mut {
                format!("mut [{inner}]")
            } else {
                format!("[{inner}]")
            }
        }
        TypeKind::Array { elem, len } => format!("[{}; {len}]", fmt_type(arena, interner, *elem)),
        TypeKind::View(inner) => format!("view {}", fmt_type(arena, interner, *inner)),
        TypeKind::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|&e| fmt_type(arena, interner, e)).collect();
            format!("({})", parts.join(", "))
        }
        TypeKind::Fn {
            params,
            ret,
            is_fn_ptr,
            ..
        } => {
            let ps: Vec<String> = params
                .iter()
                .map(|(_, t)| fmt_type(arena, interner, *t))
                .collect();
            let r = fmt_type(arena, interner, *ret);
            if *is_fn_ptr {
                format!("fn({}) -> {r}", ps.join(", "))
            } else {
                format!("({}) -> {r}", ps.join(", "))
            }
        }
    }
}

fn fmt_expr(
    out: &mut String,
    arena: &AstArena,
    interner: &Interner,
    id: ExprId,
    indent: usize,
) {
    let pad = "    ".repeat(indent);
    let inner_pad = "    ".repeat(indent + 1);
    match &arena.exprs[id].kind {
        ExprKind::Unit => out.push_str("()"),
        ExprKind::Int { value, suffix } => {
            out.push_str(&value.to_string());
            if let Some(s) = suffix {
                out.push_str(interner.resolve(*s));
            }
        }
        ExprKind::Float { value, .. } => out.push_str(&value.to_string()),
        ExprKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        ExprKind::Char(c) => out.push_str(&format!("{:?}", *c as char)),
        ExprKind::Str(s) => out.push_str(&format!("{s:?}")),
        ExprKind::Path { segments, .. } => out.push_str(&fmt_path(interner, segments)),
        ExprKind::Binary { op, lhs, rhs } => {
            fmt_expr(out, arena, interner, *lhs, indent);
            let sym = match op {
                BinOp::Add => " + ",
                BinOp::Sub => " - ",
                BinOp::Mul => " * ",
                BinOp::Div => " / ",
                BinOp::Rem => " % ",
                BinOp::BitAnd => " & ",
                BinOp::BitOr => " | ",
                BinOp::BitXor => " ^ ",
                BinOp::Shl => " << ",
                BinOp::Shr => " >> ",
                BinOp::Eq => " == ",
                BinOp::Ne => " != ",
                BinOp::Lt => " < ",
                BinOp::Le => " <= ",
                BinOp::Gt => " > ",
                BinOp::Ge => " >= ",
                BinOp::And => " && ",
                BinOp::Or => " || ",
                BinOp::Coalesce => " ?? ",
            };
            out.push_str(sym);
            fmt_expr(out, arena, interner, *rhs, indent);
        }
        ExprKind::Call { callee, args, .. } => {
            fmt_expr(out, arena, interner, *callee, indent);
            out.push('(');
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                fmt_expr(out, arena, interner, a.expr, indent);
            }
            out.push(')');
        }
        ExprKind::Block { stmts, tail } => {
            if stmts.is_empty() && tail.is_none() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for &sid in stmts {
                out.push_str(&inner_pad);
                match &arena.stmts[sid].kind {
                    StmtKind::Let { pat, ty, init, .. } => {
                        out.push_str("let ");
                        if let PatKind::Bind { name, .. } = arena.pats[*pat].kind {
                            out.push_str(interner.resolve(name));
                        } else {
                            out.push('_');
                        }
                        if let Some(t) = ty {
                            out.push_str(": ");
                            out.push_str(&fmt_type(arena, interner, *t));
                        }
                        out.push_str(" = ");
                        fmt_expr(out, arena, interner, *init, indent + 1);
                    }
                    StmtKind::Assert { cond, .. } => {
                        out.push_str("assert ");
                        fmt_expr(out, arena, interner, *cond, indent + 1);
                    }
                    StmtKind::Defer { is_errdefer, expr } => {
                        out.push_str(if *is_errdefer { "errdefer " } else { "defer " });
                        fmt_expr(out, arena, interner, *expr, indent + 1);
                    }
                    StmtKind::Expr(e) => fmt_expr(out, arena, interner, *e, indent + 1),
                }
                out.push('\n');
            }
            if let Some(t) = tail {
                out.push_str(&inner_pad);
                fmt_expr(out, arena, interner, *t, indent + 1);
                out.push('\n');
            }
            out.push_str(&pad);
            out.push('}');
        }
        _ => out.push_str("..."),
    }
}
