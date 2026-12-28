use crate::ast::*;
use crate::token::{lex, Kw, RawInterpPart, Token, TokenKind};
use ferro_core::diag::{Diagnostic, FileId, Span};
use ferro_core::intern::{Interner, Sym};

pub struct Parser<'a> {
    file: FileId,
    tokens: Vec<Token>,
    pos: usize,
    pub arena: &'a mut AstArena,
    pub interner: &'a mut Interner,
    cur_namespace: Vec<Sym>,
    no_struct_lit: bool,
}

impl<'a> Parser<'a> {
    pub fn new(
        file: FileId,
        tokens: Vec<Token>,
        arena: &'a mut AstArena,
        interner: &'a mut Interner,
    ) -> Self {
        Self {
            file,
            tokens,
            pos: 0,
            arena,
            interner,
            cur_namespace: Vec::new(),
            no_struct_lit: false,
        }
    }

    pub fn parse_file(&mut self) -> Result<Vec<ItemId>, Diagnostic> {
        let mut items = Vec::new();
        while !self.at_eof() {
            if self.eat_semi() {
                continue;
            }
            let docs = self.collect_docs();
            if self.at_eof() {
                break;
            }
            if self.eat_kw(Kw::Namespace) {
                self.cur_namespace = self.parse_sym_path()?;
                self.eat_semi();
                continue;
            }
            let attrs = self.parse_attrs()?;
            let more_docs = self.collect_docs();
            let full_docs = match (docs.is_empty(), more_docs.is_empty()) {
                (true, _) => more_docs,
                (_, true) => docs,
                _ => format!("{docs}\n{more_docs}"),
            };
            let item = self.parse_item(attrs, full_docs)?;
            items.push(self.arena.items.alloc(item));
            self.eat_semi();
        }
        Ok(items)
    }

    fn collect_docs(&mut self) -> String {
        let mut lines = Vec::new();
        while let TokenKind::DocComment(s) = &self.cur().kind {
            lines.push(s.clone());
            self.pos += 1;
        }
        lines.join("\n")
    }

    fn parse_attrs(&mut self) -> Result<Vec<Attr>, Diagnostic> {
        let mut attrs = Vec::new();
        while self.eat(&TokenKind::At) {
            let start = self.prev_span();
            let path = self.parse_sym_path()?;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    if let (TokenKind::Ident(k), Some(TokenKind::Colon)) =
                        (&self.cur().kind, self.peek_kind(1))
                    {
                        let key = self.interner.intern(&k.clone());
                        self.pos += 2;
                        let value = self.parse_expr()?;
                        args.push(AttrArg::KeyValue { key, value });
                    } else if let TokenKind::Str(s) = &self.cur().kind {
                        let v = s.clone();
                        self.pos += 1;
                        args.push(AttrArg::Str(v));
                    } else if let TokenKind::Int { value, .. } = self.cur().kind {
                        self.pos += 1;
                        args.push(AttrArg::Int(value as u64));
                    } else {
                        args.push(AttrArg::Path(self.parse_sym_path()?));
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
            }
            let span = start.merge(self.prev_span());
            attrs.push(Attr { path, args, span });
            let _ = self.collect_docs();
        }
        Ok(attrs)
    }

    fn parse_vis(&mut self) -> Visibility {
        if self.eat_kw(Kw::Pub) {
            Visibility::Pub
        } else if self.eat_kw(Kw::Priv) {
            Visibility::Priv
        } else {
            Visibility::Bare
        }
    }

    #[inline]
    fn mk_item(&self, start: Span, kind: ItemKind) -> Item {
        Item { namespace: self.cur_namespace.clone(), span: start.merge(self.prev_span()), kind }
    }

    #[inline]
    fn mk_expr(&mut self, span: Span, kind: ExprKind) -> ExprId {
        self.arena.exprs.alloc(Expr { kind, span })
    }

    #[inline]
    fn mk_ty(&mut self, span: Span, kind: TypeKind) -> TypeId {
        self.arena.types.alloc(TypeRef { kind, span })
    }

    #[inline]
    fn mk_pat(&mut self, span: Span, kind: PatKind) -> PatId {
        self.arena.pats.alloc(Pattern { kind, span })
    }

    #[inline]
    fn mk_stmt(&mut self, span: Span, kind: StmtKind) -> StmtId {
        self.arena.stmts.alloc(Stmt { kind, span })
    }

    fn parse_no_struct_expr(&mut self) -> Result<ExprId, Diagnostic> {
        let prev = self.no_struct_lit;
        self.no_struct_lit = true;
        let res = self.parse_expr();
        self.no_struct_lit = prev;
        res
    }

    fn parse_item(&mut self, attrs: Vec<Attr>, docs: String) -> Result<Item, Diagnostic> {
        let start = self.cur().span;
        if self.eat_kw(Kw::Test) {
            let TokenKind::Str(s) = &self.cur().kind else {
                return Err(self.err_here("expected string title after `test`"));
            };
            let title = s.clone();
            self.pos += 1;
            let body = self.parse_block_expr()?;
            return Ok(self.mk_item(start, ItemKind::Test { attrs, title, body }));
        }

        let vis = self.parse_vis();
        let _is_shareable = self.eat_kw(Kw::Shareable);
        let _is_extern = self.eat_kw(Kw::Extern);
        let is_linear = self.eat_kw(Kw::Linear);

        if self.eat_kw(Kw::Struct) {
            let name = self.parse_ident_sym()?;
            let generics = self.parse_generics()?;
            let fields = if self.eat(&TokenKind::LBrace) {
                let f = self.parse_field_decls()?;
                self.expect(&TokenKind::RBrace)?;
                f
            } else {
                Vec::new()
            };
            return Ok(self.mk_item(start, ItemKind::Struct { attrs, docs, vis, is_linear, name, generics, fields }));
        }

        if self.eat_kw(Kw::Enum) {
            let name = self.parse_ident_sym()?;
            let generics = self.parse_generics()?;
            self.expect(&TokenKind::LBrace)?;
            let mut variants = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let _ = self.collect_docs();
                let _ = self.parse_attrs()?;
                let vstart = self.cur().span;
                let vname = self.parse_ident_sym()?;
                let mut positional = Vec::new();
                let mut named = Vec::new();
                if self.eat(&TokenKind::LParen) {
                    while !self.at(&TokenKind::RParen) && !self.at_eof() {
                        positional.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen)?;
                } else if self.looks_like_brace_field_pat() && self.eat(&TokenKind::LBrace) {
                    named = self.parse_field_decls()?;
                    self.expect(&TokenKind::RBrace)?;
                }
                variants.push(VariantDecl { name: vname, positional, named, span: vstart.merge(self.prev_span()) });
                let _ = self.eat(&TokenKind::Comma) || self.eat_semi();
            }
            self.expect(&TokenKind::RBrace)?;
            return Ok(self.mk_item(start, ItemKind::Enum { attrs, docs, vis, is_linear, name, generics, variants }));
        }

        if self.eat_kw(Kw::Type) {
            let name = self.parse_ident_sym()?;
            let generics = self.parse_generics()?;
            self.expect(&TokenKind::Eq)?;
            let target = self.parse_type()?;
            let refinement = if self.eat_kw(Kw::Where) { Some(self.parse_expr()?) } else { None };
            return Ok(self.mk_item(start, ItemKind::TypeAlias { attrs, vis, name, generics, target, refinement }));
        }

        if self.eat_kw(Kw::Const) {
            let name = self.parse_ident_sym()?;
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            self.expect(&TokenKind::Eq)?;
            let value = self.parse_expr()?;
            return Ok(self.mk_item(start, ItemKind::Const { attrs, vis, name, ty, value }));
        }

        if self.at_kw(Kw::Fn) {
            let decl = self.parse_fn_decl(attrs, docs, vis)?;
            return Ok(self.mk_item(start, ItemKind::Fn(decl)));
        }

        if self.eat_kw(Kw::Trait) {
            let name = self.parse_ident_sym()?;
            let generics = self.parse_generics()?;
            self.expect(&TokenKind::LBrace)?;
            let methods = self.parse_member_fns()?;
            self.expect(&TokenKind::RBrace)?;
            return Ok(self.mk_item(start, ItemKind::Trait { attrs, vis, name, generics, methods }));
        }

        if self.eat_kw(Kw::Impl) {
            let generics = self.parse_generics()?;
            let first_ty = self.parse_type()?;
            let (trait_ref, target_ty) = if self.eat_kw(Kw::For) { (Some(first_ty), self.parse_type()?) } else { (None, first_ty) };
            self.expect(&TokenKind::LBrace)?;
            let methods = self.parse_member_fns()?;
            self.expect(&TokenKind::RBrace)?;
            return Ok(self.mk_item(start, ItemKind::Impl { attrs, generics, trait_ref, target_ty, methods }));
        }

        if self.eat_kw(Kw::Service) {
            let name = self.parse_ident_sym()?;
            let default_layer = if self.eat_kw(Kw::Default) { Some(self.parse_sym_path()?) } else { None };
            self.expect(&TokenKind::LBrace)?;
            let ops = self.parse_member_fns()?;
            self.expect(&TokenKind::RBrace)?;
            return Ok(self.mk_item(start, ItemKind::Service { attrs, vis, name, default_layer, ops }));
        }

        if self.eat_kw(Kw::Layer) {
            let name = self.parse_sym_path()?;
            let params = if self.eat(&TokenKind::LParen) {
                let p = self.parse_fn_params()?;
                self.expect(&TokenKind::RParen)?;
                p
            } else {
                Vec::new()
            };
            self.expect(&TokenKind::Colon)?;
            let mut services = vec![self.parse_type()?];
            while self.eat(&TokenKind::Plus) {
                services.push(self.parse_type()?);
            }
            let needs = if self.eat_kw(Kw::Needs) {
                self.parse_brace_type_list()?
            } else {
                Vec::new()
            };
            let fails = if self.eat_kw(Kw::Fails) {
                self.parse_brace_type_list()?
            } else {
                Vec::new()
            };
            self.expect(&TokenKind::LBrace)?;
            let mut lets = Vec::new();
            let mut defers = Vec::new();
            let mut ops = Vec::new();
            let mut forwards_rest = false;
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                if self.eat_semi() {
                    continue;
                }
                let m_docs = self.collect_docs();
                let m_attrs = self.parse_attrs()?;
                if self.eat(&TokenKind::DotDot) {
                    forwards_rest = true;
                    self.eat_semi();
                    continue;
                }
                if self.eat_kw(Kw::Let) {
                    let lname = self.parse_ident_sym()?;
                    let lty = if self.eat(&TokenKind::Colon) {
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    self.expect(&TokenKind::Eq)?;
                    let lval = self.parse_expr()?;
                    lets.push((lname, lty, lval));
                    self.eat_semi();
                    continue;
                }
                if self.eat_kw(Kw::Defer) {
                    defers.push((false, self.parse_expr()?));
                    self.eat_semi();
                    continue;
                }
                if self.eat_kw(Kw::Errdefer) {
                    defers.push((true, self.parse_expr()?));
                    self.eat_semi();
                    continue;
                }
                let m_vis = self.parse_vis();
                ops.push(self.parse_fn_decl(m_attrs, m_docs, m_vis)?);
                self.eat_semi();
            }
            self.expect(&TokenKind::RBrace)?;
            return Ok(Item {
                namespace: self.cur_namespace.clone(),
                span: start.merge(self.prev_span()),
                kind: ItemKind::Layer {
                    attrs,
                    vis,
                    name,
                    params,
                    services,
                    needs,
                    fails,
                    lets,
                    defers,
                    ops,
                    forwards_rest,
                },
            });
        }

        if self.eat_kw(Kw::Bundle) {
            let name = self.parse_ident_sym()?;
            self.expect(&TokenKind::Eq)?;
            self.expect(&TokenKind::LBrace)?;
            let mut members = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                members.push(self.parse_sym_path()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace)?;
            return Ok(Item {
                namespace: self.cur_namespace.clone(),
                span: start.merge(self.prev_span()),
                kind: ItemKind::Bundle { vis, name, members },
            });
        }

        Err(self.err_here(format!("unexpected item token `{:?}`", self.cur().kind)))
    }

    fn parse_member_fns(&mut self) -> Result<Vec<FnDecl>, Diagnostic> {
        let mut out = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat_semi() {
                continue;
            }
            let docs = self.collect_docs();
            let attrs = self.parse_attrs()?;
            let more_docs = self.collect_docs();
            let full = if docs.is_empty() { more_docs } else { docs };
            let vis = self.parse_vis();
            out.push(self.parse_fn_decl(attrs, full, vis)?);
            self.eat_semi();
        }
        Ok(out)
    }

    fn parse_fn_decl(
        &mut self,
        attrs: Vec<Attr>,
        docs: String,
        vis: Visibility,
    ) -> Result<FnDecl, Diagnostic> {
        let start = self.cur().span;
        self.expect_kw(Kw::Fn)?;
        let first = self.parse_ident_sym()?;
        let (companion, name) = if self.eat(&TokenKind::Dot) {
            (Some(first), self.parse_ident_sym()?)
        } else {
            (None, first)
        };
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LParen)?;
        let params = self.parse_fn_params()?;
        self.expect(&TokenKind::RParen)?;

        let ret_ty = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };

        let mut needs = Vec::new();
        let mut fails = Vec::new();
        let mut requires = None;
        let mut ensures = None;

        loop {
            if self.eat_kw(Kw::Needs) {
                needs = self.parse_brace_type_list()?;
            } else if self.eat_kw(Kw::Fails) {
                if self.at(&TokenKind::LBrace) {
                    fails = self.parse_brace_type_list()?;
                } else {
                    fails = vec![self.parse_type()?];
                }
            } else if self.eat_kw(Kw::From) {
                if self.eat(&TokenKind::LBrace) {
                    while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                        let _ = self.parse_ident_sym()?;
                        let _ = self.eat(&TokenKind::Comma);
                    }
                    self.expect(&TokenKind::RBrace)?;
                } else {
                    let _ = self.parse_ident_sym()?;
                }
            } else if self.eat_kw(Kw::Requires) {
                let prev = self.no_struct_lit;
                self.no_struct_lit = true;
                let r = self.parse_expr();
                self.no_struct_lit = prev;
                requires = Some(r?);
            } else if self.eat_kw(Kw::Ensures) {
                if self.eat(&TokenKind::LBrace) {
                    let rname = self.parse_ident_sym()?;
                    self.expect(&TokenKind::FatArrow)?;
                    let cond = self.parse_expr()?;
                    self.expect(&TokenKind::RBrace)?;
                    ensures = Some((rname, cond));
                } else if self.eat(&TokenKind::Pipe) {
                    let rname = self.parse_ident_sym()?;
                    self.expect(&TokenKind::Pipe)?;
                    let prev = self.no_struct_lit;
                    self.no_struct_lit = true;
                    let cond = self.parse_expr();
                    self.no_struct_lit = prev;
                    ensures = Some((rname, cond?));
                }
            } else {
                break;
            }
        }

        let sig_span = start.merge(self.prev_span());
        let body = if self.at(&TokenKind::LBrace) {
            Some(self.parse_block_expr()?)
        } else {
            self.eat_semi();
            None
        };

        Ok(FnDecl {
            attrs,
            docs,
            sig: FnSig {
                vis,
                companion,
                name,
                generics,
                params,
                ret_ty,
                needs,
                fails,
                requires,
                ensures,
                span: sig_span,
            },
            body,
        })
    }

    fn parse_fn_params(&mut self) -> Result<Vec<FnParam>, Diagnostic> {
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let pstart = self.cur().span;
            let mode = self.parse_pass_mode();
            let name = self.parse_ident_sym()?;
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            params.push(FnParam {
                mode,
                name,
                ty,
                span: pstart.merge(self.prev_span()),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(params)
    }

    fn parse_field_decls(&mut self) -> Result<Vec<FieldDecl>, Diagnostic> {
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let _ = self.collect_docs();
            let _ = self.parse_attrs()?;
            if self.at(&TokenKind::RBrace) {
                break;
            }
            let fstart = self.cur().span;
            let vis = self.parse_vis();
            let name = self.parse_ident_sym()?;
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            let default = if self.eat(&TokenKind::Eq) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            fields.push(FieldDecl {
                vis,
                name,
                ty,
                default,
                span: fstart.merge(self.prev_span()),
            });
            let _ = self.eat(&TokenKind::Comma) || self.eat_semi();
        }
        Ok(fields)
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>, Diagnostic> {
        if !self.eat(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        while !self.at_gt_like() && !self.at_eof() {
            let gstart = self.cur().span;
            let name = self.parse_ident_sym()?;
            let mut bounds = Vec::new();
            let mut maybe_discard = false;
            if self.eat(&TokenKind::Colon) {
                loop {
                    if self.eat(&TokenKind::Question) {
                        let b = self.parse_sym_path()?;
                        maybe_discard = true;
                        let _ = b;
                    } else {
                        bounds.push(self.parse_sym_path()?);
                    }
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            params.push(GenericParam {
                name,
                bounds,
                maybe_discard,
                span: gstart.merge(self.prev_span()),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_gt()?;
        Ok(params)
    }

    fn parse_brace_type_list(&mut self) -> Result<Vec<TypeId>, Diagnostic> {
        self.expect(&TokenKind::LBrace)?;
        let mut tys = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            tys.push(self.parse_type()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(tys)
    }

    pub fn parse_type(&mut self) -> Result<TypeId, Diagnostic> {
        let lhs = self.parse_type_atom()?;
        if self.eat(&TokenKind::Arrow) {
            let ret = self.parse_type()?;
            let fails = self.parse_optional_fn_type_tail()?;
            let span = self.arena.types[lhs].span.merge(self.prev_span());
            return Ok(self.mk_ty(span, TypeKind::Fn { params: vec![(PassMode::Borrow, lhs)], ret, is_fn_ptr: false, fails }));
        }
        Ok(lhs)
    }

    fn parse_optional_fn_type_tail(&mut self) -> Result<Option<Vec<TypeId>>, Diagnostic> {
        if self.eat_kw(Kw::From) && self.eat(&TokenKind::LBrace) {
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let _ = self.parse_ident_sym()?;
                let _ = self.eat(&TokenKind::Comma);
            }
            self.expect(&TokenKind::RBrace)?;
        }
        if self.eat_kw(Kw::Fails) {
            if self.at(&TokenKind::LBrace) {
                Ok(Some(self.parse_brace_type_list()?))
            } else {
                Ok(Some(vec![self.parse_type_atom()?]))
            }
        } else {
            Ok(None)
        }
    }

    fn parse_type_atom(&mut self) -> Result<TypeId, Diagnostic> {
        let start = self.cur().span;
        if self.eat(&TokenKind::Bang) {
            return Ok(self.mk_ty(start, TypeKind::Never));
        }
        if self.eat_kw(Kw::View) {
            let inner = self.parse_type_atom()?;
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::View(inner)));
        }
        if self.eat_kw(Kw::Mut) && self.at(&TokenKind::LBracket) {
            self.expect(&TokenKind::LBracket)?;
            let elem = self.parse_type()?;
            self.expect(&TokenKind::RBracket)?;
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Slice { is_mut: true, elem }));
        }
        if self.eat(&TokenKind::LBracket) {
            let elem = self.parse_type()?;
            if self.eat_semi() {
                let TokenKind::Int { value, .. } = self.cur().kind else {
                    return Err(self.err_here("expected integer array length after `;`"));
                };
                self.pos += 1;
                self.expect(&TokenKind::RBracket)?;
                return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Array { elem, len: value as u64 }));
            }
            self.expect(&TokenKind::RBracket)?;
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Slice { is_mut: false, elem }));
        }
        if self.eat_kw(Kw::Fn) && self.eat(&TokenKind::LParen) {
            let mut params = Vec::new();
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                params.push((self.parse_pass_mode(), self.parse_type()?));
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            let ret = if self.eat(&TokenKind::Arrow) { self.parse_type()? } else { self.mk_ty(self.prev_span(), TypeKind::Unit) };
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Fn { params, ret, is_fn_ptr: true, fails: None }));
        }
        if self.eat(&TokenKind::PipePipe) {
            self.expect(&TokenKind::Arrow)?;
            let (ret, fails) = (self.parse_type()?, self.parse_optional_fn_type_tail()?);
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Fn { params: Vec::new(), ret, is_fn_ptr: false, fails }));
        }
        if self.eat(&TokenKind::Pipe) {
            let mut params = Vec::new();
            while !self.at(&TokenKind::Pipe) && !self.at_eof() {
                params.push((self.parse_pass_mode(), self.parse_type()?));
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::Pipe)?;
            self.expect(&TokenKind::Arrow)?;
            let (ret, fails) = (self.parse_type()?, self.parse_optional_fn_type_tail()?);
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Fn { params, ret, is_fn_ptr: false, fails }));
        }
        if self.eat(&TokenKind::LParen) {
            if self.eat(&TokenKind::RParen) {
                let unit_id = self.mk_ty(start.merge(self.prev_span()), TypeKind::Unit);
                if self.eat(&TokenKind::Arrow) {
                    let (ret, fails) = (self.parse_type()?, self.parse_optional_fn_type_tail()?);
                    return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Fn { params: Vec::new(), ret, is_fn_ptr: false, fails }));
                }
                return Ok(unit_id);
            }
            let mut elems = Vec::new();
            let mut modes = Vec::new();
            let mut had_explicit_mode = false;
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                let mode = self.parse_pass_mode();
                had_explicit_mode |= mode != PassMode::Borrow;
                modes.push(mode);
                elems.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            if self.eat(&TokenKind::Arrow) || self.eat(&TokenKind::FatArrow) {
                let (ret, fails) = (self.parse_type()?, self.parse_optional_fn_type_tail()?);
                let params = modes.into_iter().zip(elems).collect();
                return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Fn { params, ret, is_fn_ptr: false, fails }));
            }
            if !had_explicit_mode && elems.len() == 1 {
                return Ok(elems[0]);
            }
            return Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Tuple(elems)));
        }

        let segments = self.parse_sym_path()?;
        let args = if self.at(&TokenKind::Lt) { self.parse_type_arg_list()? } else { Vec::new() };
        Ok(self.mk_ty(start.merge(self.prev_span()), TypeKind::Path { segments, args }))
    }

    pub fn parse_pattern(&mut self) -> Result<PatId, Diagnostic> {
        let first = self.parse_pattern_single()?;
        if !self.at(&TokenKind::Pipe) {
            return Ok(first);
        }
        let mut alts = vec![first];
        while self.eat(&TokenKind::Pipe) {
            alts.push(self.parse_pattern_single()?);
        }
        let span = self.arena.pats[first].span.merge(self.prev_span());
        Ok(self.mk_pat(span, PatKind::Or(alts)))
    }

    fn parse_pattern_single(&mut self) -> Result<PatId, Diagnostic> {
        let start = self.cur().span;
        if matches!(&self.cur().kind, TokenKind::Ident(s) if s == "_") {
            self.pos += 1;
            return Ok(self.mk_pat(start, PatKind::Wildcard));
        }
        if self.eat_kw(Kw::True) {
            return Ok(self.mk_pat(start, PatKind::LitBool(true)));
        }
        if self.eat_kw(Kw::False) {
            return Ok(self.mk_pat(start, PatKind::LitBool(false)));
        }
        if self.eat(&TokenKind::Minus) {
            if let TokenKind::Int { value, .. } = self.cur().kind {
                self.pos += 1;
                return Ok(self.mk_pat(start.merge(self.prev_span()), PatKind::LitInt(-(value as i128))));
            }
        }
        if let TokenKind::Int { value, .. } = self.cur().kind {
            self.pos += 1;
            return Ok(self.mk_pat(start, PatKind::LitInt(value as i128)));
        }
        if let TokenKind::Char(c) = self.cur().kind {
            self.pos += 1;
            return Ok(self.mk_pat(start, PatKind::LitChar(c)));
        }
        if let TokenKind::Str(s) = &self.cur().kind {
            let text = s.clone();
            self.pos += 1;
            return Ok(self.mk_pat(start, PatKind::LitStr(text)));
        }
        if self.eat(&TokenKind::LParen) {
            let mut pats = Vec::new();
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                pats.push(self.parse_pattern()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            return Ok(self.mk_pat(start.merge(self.prev_span()), PatKind::Tuple(pats)));
        }
        if self.eat(&TokenKind::Dot) {
            let variant = self.parse_ident_sym()?;
            return self.parse_variant_pat_tail(start, Vec::new(), variant);
        }

        let mode = self.parse_pass_mode();
        if mode != PassMode::Borrow {
            let name = self.parse_ident_sym()?;
            return Ok(self.mk_pat(start.merge(self.prev_span()), PatKind::Bind { mode, name }));
        }

        let path = self.parse_sym_path()?;
        if path.len() == 1 && !self.at(&TokenKind::LParen) && !self.at(&TokenKind::LBrace) {
            let is_upper = self.interner.resolve(path[0]).chars().next().is_some_and(|c| c.is_ascii_uppercase());
            let kind = if is_upper {
                PatKind::Variant { ty_path: Vec::new(), variant: path[0], positional: Vec::new(), named: Vec::new(), has_rest: false }
            } else {
                PatKind::Bind { mode: PassMode::Borrow, name: path[0] }
            };
            return Ok(self.mk_pat(start.merge(self.prev_span()), kind));
        }

        let variant = *path.last().unwrap();
        self.parse_variant_pat_tail(start, path[..path.len() - 1].to_vec(), variant)
    }

    fn parse_variant_pat_tail(&mut self, start: Span, ty_path: Vec<Sym>, variant: Sym) -> Result<PatId, Diagnostic> {
        let mut positional = Vec::new();
        let mut named = Vec::new();
        let mut has_rest = false;
        if self.eat(&TokenKind::LParen) {
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                if self.eat(&TokenKind::DotDot) {
                    has_rest = true;
                } else {
                    positional.push(self.parse_pattern()?);
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
        } else if self.looks_like_brace_field_pat() && self.eat(&TokenKind::LBrace) {
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                if self.eat(&TokenKind::DotDot) {
                    has_rest = true;
                } else {
                    let name = self.parse_ident_sym()?;
                    let pat = if self.eat(&TokenKind::Colon) { Some(self.parse_pattern()?) } else { None };
                    named.push(FieldPat { name, pat });
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace)?;
        }
        Ok(self.mk_pat(start.merge(self.prev_span()), PatKind::Variant { ty_path, variant, positional, named, has_rest }))
    }

    fn parse_stmts_until_rbrace(&mut self) -> Result<(Vec<StmtId>, Option<ExprId>), Diagnostic> {
        let mut stmts = Vec::new();
        let mut tail = None;
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat_semi() {
                continue;
            }
            let sstart = self.cur().span;
            if self.eat_kw(Kw::Let) {
                if self.at_kw(Kw::Mut) {
                    return Err(Diagnostic::error(
                        "old_syntax",
                        "`let` bindings are mutable by default in Blood/Ferro; remove `mut`",
                        sstart.merge(self.cur().span),
                    ));
                }
                let pat = self.parse_pattern()?;
                let ty = if self.eat(&TokenKind::Colon) { Some(self.parse_type()?) } else { None };
                self.expect(&TokenKind::Eq)?;
                let init = self.parse_expr()?;
                let else_block = if self.eat_kw(Kw::Else) { Some(self.parse_block_expr()?) } else { None };
                stmts.push(self.mk_stmt(sstart.merge(self.prev_span()), StmtKind::Let { pat, ty, init, else_block }));
                self.eat_semi();
                continue;
            }
            if self.eat_kw(Kw::Defer) || self.eat_kw(Kw::Errdefer) {
                let is_errdefer = self.tokens[self.pos - 1].kind == TokenKind::Kw(Kw::Errdefer);
                let expr = self.parse_expr()?;
                stmts.push(self.mk_stmt(sstart.merge(self.prev_span()), StmtKind::Defer { is_errdefer, expr }));
                self.eat_semi();
                continue;
            }
            if self.eat_kw(Kw::Assert) {
                let cond = self.parse_expr()?;
                let msg = if self.eat(&TokenKind::Comma) { Some(self.parse_expr()?) } else { None };
                stmts.push(self.mk_stmt(sstart.merge(self.prev_span()), StmtKind::Assert { cond, msg }));
                self.eat_semi();
                continue;
            }
            let expr = self.parse_expr()?;
            if self.eat_semi() || !self.at(&TokenKind::RBrace) {
                stmts.push(self.mk_stmt(sstart.merge(self.prev_span()), StmtKind::Expr(expr)));
            } else {
                tail = Some(expr);
                break;
            }
        }
        Ok((stmts, tail))
    }

    pub fn parse_block_expr(&mut self) -> Result<ExprId, Diagnostic> {
        let start = self.cur().span;
        self.expect(&TokenKind::LBrace)?;
        let (stmts, tail) = self.parse_stmts_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Block { stmts, tail }))
    }

    pub fn parse_expr(&mut self) -> Result<ExprId, Diagnostic> {
        self.parse_expr_bp(0)
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Result<ExprId, Diagnostic> {
        let mut lhs = self.parse_prefix_expr()?;

        loop {
            lhs = self.parse_postfix_chain(lhs)?;

            // Postfix `catch { ... }`
            if min_bp <= 5 && self.at_kw(Kw::Catch) {
                self.pos += 1;
                let arms = self.parse_match_arms()?;
                let span = self.arena.exprs[lhs].span.merge(self.prev_span());
                lhs = self.mk_expr(span, ExprKind::Catch { expr: lhs, arms });
                continue;
            }

            // Pattern test `expr is Pat` (precedence between `==` and `??`/`&&`)
            if min_bp <= 18 && self.at_kw(Kw::Is) {
                self.pos += 1;
                let pat = self.parse_pattern()?;
                let span = self.arena.exprs[lhs].span.merge(self.prev_span());
                lhs = self.mk_expr(span, ExprKind::Is { expr: lhs, pat });
                continue;
            }

            // Assignment & compound assignment (lowest precedence, right-associative)
            if min_bp <= 2 {
                if let Some(op) = self.peek_assign_op() {
                    self.pos += 1;
                    let value = self.parse_expr_bp(2)?;
                    let span = self.arena.exprs[lhs].span.merge(self.prev_span());
                    lhs = self.mk_expr(span, ExprKind::Assign { op, target: lhs, value });
                    continue;
                }
            }

            // Range `a..b` / `a..=b`
            if min_bp <= 22 && (self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq)) {
                let inclusive = self.at(&TokenKind::DotDotEq);
                self.pos += 1;
                let end = if self.can_start_expr() && !self.at(&TokenKind::LBrace) { Some(self.parse_expr_bp(23)?) } else { None };
                let span = self.arena.exprs[lhs].span.merge(self.prev_span());
                lhs = self.mk_expr(span, ExprKind::Range { start: Some(lhs), end, inclusive });
                continue;
            }

            if self.cur().had_newline_before && matches!(self.cur().kind, TokenKind::Minus | TokenKind::Pipe) {
                break;
            }

            let Some((op, l_bp, r_bp)) = self.peek_bin_op() else { break };
            if l_bp < min_bp {
                break;
            }
            self.pos += 1;
            let rhs = self.parse_expr_bp(r_bp)?;
            let span = self.arena.exprs[lhs].span.merge(self.prev_span());
            lhs = self.mk_expr(span, ExprKind::Binary { op, lhs, rhs });
        }

        Ok(lhs)
    }

    fn peek_assign_op(&self) -> Option<AssignOp> {
        Some(match self.cur().kind {
            TokenKind::Eq => AssignOp::Assign,
            TokenKind::PlusEq => AssignOp::AddAssign,
            TokenKind::MinusEq => AssignOp::SubAssign,
            TokenKind::StarEq => AssignOp::MulAssign,
            TokenKind::SlashEq => AssignOp::DivAssign,
            TokenKind::PercentEq => AssignOp::RemAssign,
            TokenKind::PipeEq => AssignOp::BitOrAssign,
            TokenKind::AmpEq => AssignOp::BitAndAssign,
            TokenKind::CaretEq => AssignOp::BitXorAssign,
            TokenKind::ShlEq => AssignOp::ShlAssign,
            TokenKind::ShrEq => AssignOp::ShrAssign,
            _ => return None,
        })
    }

    fn peek_bin_op(&self) -> Option<(BinOp, u8, u8)> {
        Some(match self.cur().kind {
            TokenKind::QuestionQuestion => (BinOp::Coalesce, 8, 7),
            TokenKind::PipePipe => (BinOp::Or, 10, 11),
            TokenKind::AmpAmp => (BinOp::And, 12, 13),
            TokenKind::EqEq => (BinOp::Eq, 16, 17),
            TokenKind::BangEq => (BinOp::Ne, 16, 17),
            TokenKind::Lt => (BinOp::Lt, 20, 21),
            TokenKind::LtEq => (BinOp::Le, 20, 21),
            TokenKind::Gt => (BinOp::Gt, 20, 21),
            TokenKind::GtEq => (BinOp::Ge, 20, 21),
            TokenKind::Pipe => (BinOp::BitOr, 24, 25),
            TokenKind::Caret => (BinOp::BitXor, 26, 27),
            TokenKind::Amp => (BinOp::BitAnd, 28, 29),
            TokenKind::Shl => (BinOp::Shl, 30, 31),
            TokenKind::Shr => (BinOp::Shr, 30, 31),
            TokenKind::Plus => (BinOp::Add, 32, 33),
            TokenKind::Minus => (BinOp::Sub, 32, 33),
            TokenKind::Star => (BinOp::Mul, 34, 35),
            TokenKind::Slash => (BinOp::Div, 34, 35),
            TokenKind::Percent => (BinOp::Rem, 34, 35),
            _ => return None,
        })
    }

    fn parse_prefix_expr(&mut self) -> Result<ExprId, Diagnostic> {
        let start = self.cur().span;

        if self.eat(&TokenKind::Minus) {
            let expr = self.parse_expr_bp(40)?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Unary { op: UnaryOp::Neg, expr }));
        }
        if self.eat(&TokenKind::Bang) {
            let expr = self.parse_expr_bp(40)?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Unary { op: UnaryOp::Not, expr }));
        }
        if self.eat(&TokenKind::Tilde) {
            let expr = self.parse_expr_bp(40)?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Unary { op: UnaryOp::BitNot, expr }));
        }
        if self.eat(&TokenKind::DotDot) || self.eat(&TokenKind::DotDotEq) {
            let inclusive = matches!(self.tokens[self.pos - 1].kind, TokenKind::DotDotEq);
            let end = if self.can_start_expr() && !self.at(&TokenKind::RBracket) { Some(self.parse_expr_bp(23)?) } else { None };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Range { start: None, end, inclusive }));
        }
        if self.eat_kw(Kw::Try) {
            let inner = if self.at(&TokenKind::LBrace) { self.parse_block_expr()? } else { self.parse_expr_bp(6)? };
            if self.eat_kw(Kw::Catch) {
                let arms = self.parse_match_arms()?;
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Catch { expr: inner, arms }));
            }
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::TryExpr(inner)));
        }
        if self.eat_kw(Kw::Fail) {
            let inner = self.parse_expr_bp(4)?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Fail(inner)));
        }
        if self.eat_kw(Kw::Return) {
            let val = if !self.cur().had_newline_before && self.can_start_expr() { Some(self.parse_expr()?) } else { None };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Return(val)));
        }
        if self.eat_kw(Kw::Break) {
            let val = if !self.cur().had_newline_before && self.can_start_expr() { Some(self.parse_expr()?) } else { None };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Break(val)));
        }
        if self.eat_kw(Kw::Continue) {
            let mut args = Vec::new();
            if !self.cur().had_newline_before && self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    args.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
            }
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Continue(args)));
        }

        if self.eat_kw(Kw::If) {
            return self.parse_if_expr(start);
        }
        if self.eat_kw(Kw::Match) {
            let scrutinee = self.parse_no_struct_expr()?;
            let arms = self.parse_match_arms()?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Match { scrutinee, arms }));
        }
        if self.eat_kw(Kw::While) {
            let cond = self.parse_no_struct_expr()?;
            let body = self.parse_block_expr()?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::While { cond, body }));
        }
        if self.eat_kw(Kw::For) {
            let mode = self.parse_pass_mode();
            let var = self.parse_ident_sym()?;
            let var_ty = if self.eat(&TokenKind::Colon) { Some(self.parse_type()?) } else { None };
            self.expect_kw(Kw::In)?;
            let iter = self.parse_no_struct_expr()?;
            let body = self.parse_block_expr()?;
            let else_branch = if self.eat_kw(Kw::Else) { Some(self.parse_block_expr()?) } else { None };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::For { mode, var, var_ty, iter, body, else_branch }));
        }
        if self.eat_kw(Kw::Loop) {
            let mut bindings = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    let name = self.parse_ident_sym()?;
                    let ty = if self.eat(&TokenKind::Colon) { Some(self.parse_type()?) } else { None };
                    self.expect(&TokenKind::Eq)?;
                    bindings.push(LoopBinding { name, ty, init: self.parse_expr()? });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
            }
            let body = self.parse_block_expr()?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Loop { bindings, body }));
        }
        if self.eat_kw(Kw::Provide) {
            self.expect(&TokenKind::LBrace)?;
            let mut bindings = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let first = self.parse_sym_path()?;
                let (service, layer) = if self.eat(&TokenKind::Eq) { (Some(first), self.parse_sym_path()?) } else { (None, first) };
                let args = if self.eat(&TokenKind::LParen) {
                    let a = self.parse_call_args()?;
                    self.expect(&TokenKind::RParen)?;
                    a
                } else {
                    Vec::new()
                };
                bindings.push(ProvideBinding { service, layer, args });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace)?;
            let body = self.parse_block_expr()?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Provide { bindings, body }));
        }

        if self.eat(&TokenKind::PipePipe) {
            let ret_ty = if self.eat(&TokenKind::Arrow) { Some(self.parse_type()?) } else { None };
            let body = if self.at(&TokenKind::LBrace) { self.parse_block_expr()? } else { self.parse_expr()? };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Closure { params: Vec::new(), ret_ty, body }));
        }
        if self.eat(&TokenKind::Pipe) {
            let mut params = Vec::new();
            while !self.at(&TokenKind::Pipe) && !self.at_eof() {
                let mode = self.parse_pass_mode();
                let name = self.parse_ident_sym()?;
                let ty = if self.eat(&TokenKind::Colon) { Some(self.parse_type()?) } else { None };
                params.push(ClosureParam { mode, name, ty });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::Pipe)?;
            let ret_ty = if self.eat(&TokenKind::Arrow) { Some(self.parse_type()?) } else { None };
            let body = if self.at(&TokenKind::LBrace) { self.parse_block_expr()? } else { self.parse_expr()? };
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Closure { params, ret_ty, body }));
        }

        if self.at(&TokenKind::LBrace) {
            return if self.looks_like_brace_closure() { self.parse_brace_closure() } else { self.parse_block_expr() };
        }

        if self.eat(&TokenKind::Dot) {
            let variant = self.parse_ident_sym()?;
            let mut args = Vec::new();
            let mut named = Vec::new();
            if !self.cur().had_newline_before && self.eat(&TokenKind::LParen) {
                args = self.parse_call_args()?;
                self.expect(&TokenKind::RParen)?;
            } else if !self.no_struct_lit && !self.cur().had_newline_before && self.eat(&TokenKind::LBrace) {
                named = self.parse_struct_lit_fields()?.0;
                self.expect(&TokenKind::RBrace)?;
            }
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::LeadingDotVariant { variant, args, named }));
        }

        if self.eat(&TokenKind::LBracket) {
            if self.eat(&TokenKind::RBracket) {
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::ArrayLit(Vec::new())));
            }
            let first = self.parse_expr()?;
            if self.eat_semi() {
                let count = self.parse_expr()?;
                self.expect(&TokenKind::RBracket)?;
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::ArrayRepeat { elem: first, count }));
            }
            let mut elems = vec![first];
            while self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBracket) {
                elems.push(self.parse_expr()?);
            }
            self.expect(&TokenKind::RBracket)?;
            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::ArrayLit(elems)));
        }

        if self.eat(&TokenKind::LParen) {
            if self.eat(&TokenKind::RParen) {
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Unit));
            }
            let prev = self.no_struct_lit;
            self.no_struct_lit = false;
            let first = self.parse_expr();
            self.no_struct_lit = prev;
            let first = first?;
            if self.eat(&TokenKind::Comma) {
                let mut elems = vec![first];
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    elems.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Tuple(elems)));
            }
            self.expect(&TokenKind::RParen)?;
            return Ok(first);
        }

        match self.cur().kind.clone() {
            TokenKind::Kw(Kw::True) => { self.pos += 1; return Ok(self.mk_expr(start, ExprKind::Bool(true))); }
            TokenKind::Kw(Kw::False) => { self.pos += 1; return Ok(self.mk_expr(start, ExprKind::Bool(false))); }
            TokenKind::Int { value, suffix } => {
                self.pos += 1;
                let suffix = suffix.map(|s| self.interner.intern(&s));
                return Ok(self.mk_expr(start, ExprKind::Int { value, suffix }));
            }
            TokenKind::Float { value, suffix } => {
                self.pos += 1;
                let suffix = suffix.map(|s| self.interner.intern(&s));
                return Ok(self.mk_expr(start, ExprKind::Float { value, suffix }));
            }
            TokenKind::Char(c) => { self.pos += 1; return Ok(self.mk_expr(start, ExprKind::Char(c))); }
            TokenKind::ByteStr(bytes) => { self.pos += 1; return Ok(self.mk_expr(start, ExprKind::ByteStr(bytes))); }
            TokenKind::Str(s) => { self.pos += 1; return Ok(self.mk_expr(start, ExprKind::Str(s))); }
            TokenKind::InterpStr(parts) => {
                self.pos += 1;
                let mut segs = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        RawInterpPart::Text(t) => segs.push(StringSegment::Literal(t)),
                        RawInterpPart::ExprSrc { src, .. } => {
                            let sub_toks = lex(self.file, &src)?;
                            let mut sub_parser = Parser::new(self.file, sub_toks, self.arena, self.interner);
                            segs.push(StringSegment::Expr(sub_parser.parse_expr()?));
                        }
                    }
                }
                return Ok(self.mk_expr(start, ExprKind::InterpStr(segs)));
            }
            _ => {}
        }

        if self.is_ident_or_self() {
            let mut segments = vec![self.parse_ident_sym()?];
            let mut type_args = Vec::new();
            loop {
                if self.try_lookahead_type_args() {
                    type_args = self.parse_type_arg_list()?;
                }
                if self.at(&TokenKind::Dot)
                    && self.peek_kind(1).is_some_and(|k| matches!(k, TokenKind::Ident(_) | TokenKind::Kw(_)))
                    && type_args.is_empty()
                {
                    if let Some(TokenKind::Ident(s)) = self.peek_kind(1) {
                        if s.chars().next().is_some_and(|c| c.is_ascii_uppercase()) || matches!(self.peek_kind(2), Some(TokenKind::Dot)) {
                            self.pos += 1;
                            segments.push(self.parse_ident_sym()?);
                            continue;
                        }
                    }
                }
                break;
            }

            let last_is_upper = self.interner.resolve(*segments.last().unwrap()).chars().next().is_some_and(|c| c.is_ascii_uppercase());
            if !self.no_struct_lit && last_is_upper && !self.cur().had_newline_before && self.at(&TokenKind::LBrace) && !self.looks_like_brace_closure() {
                self.expect(&TokenKind::LBrace)?;
                let (fields, spread) = self.parse_struct_lit_fields()?;
                self.expect(&TokenKind::RBrace)?;
                return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::StructLit { path: segments, type_args, fields, spread }));
            }

            return Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::Path { segments, type_args }));
        }

        Err(self.err_here(format!("expected expression, found `{:?}`", self.cur().kind)))
    }

    fn parse_postfix_chain(&mut self, mut expr: ExprId) -> Result<ExprId, Diagnostic> {
        loop {
            if self.eat(&TokenKind::Question) {
                let span = self.arena.exprs[expr].span.merge(self.prev_span());
                expr = self.mk_expr(span, ExprKind::TryPropagate(expr));
                continue;
            }

            if !self.cur().had_newline_before && self.try_lookahead_type_args() {
                let type_args = self.parse_type_arg_list()?;
                if self.eat(&TokenKind::LParen) {
                    let mut args = self.parse_call_args()?;
                    self.expect(&TokenKind::RParen)?;
                    self.try_attach_trailing_closure(&mut args)?;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::Call { callee: expr, type_args, args });
                    continue;
                } else if !self.cur().had_newline_before && self.at(&TokenKind::LBrace) && self.looks_like_brace_closure() {
                    let cl = self.parse_brace_closure()?;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::Call { callee: expr, type_args, args: vec![CallArg { label: None, mode: PassMode::Borrow, expr: cl }] });
                    continue;
                }
            }

            if !self.cur().had_newline_before && self.eat(&TokenKind::LParen) {
                let mut args = self.parse_call_args()?;
                self.expect(&TokenKind::RParen)?;
                self.try_attach_trailing_closure(&mut args)?;
                let span = self.arena.exprs[expr].span.merge(self.prev_span());
                expr = self.mk_expr(span, ExprKind::Call { callee: expr, type_args: Vec::new(), args });
                continue;
            }

            if !self.no_struct_lit && !self.cur().had_newline_before && self.at(&TokenKind::LBrace) && self.looks_like_brace_closure() {
                let cl = self.parse_brace_closure()?;
                let span = self.arena.exprs[expr].span.merge(self.prev_span());
                expr = self.mk_expr(span, ExprKind::Call { callee: expr, type_args: Vec::new(), args: vec![CallArg { label: None, mode: PassMode::Borrow, expr: cl }] });
                continue;
            }

            if !self.cur().had_newline_before && self.eat(&TokenKind::LBracket) {
                if self.eat(&TokenKind::DotDot) {
                    let end = if !self.at(&TokenKind::RBracket) { Some(self.parse_expr()?) } else { None };
                    self.expect(&TokenKind::RBracket)?;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::Slice { base: expr, start: None, end });
                    continue;
                }
                let idx_or_range = self.parse_expr()?;
                self.expect(&TokenKind::RBracket)?;
                let span = self.arena.exprs[expr].span.merge(self.prev_span());
                expr = if let ExprKind::Range { start, end, .. } = self.arena.exprs[idx_or_range].kind {
                    self.mk_expr(span, ExprKind::Slice { base: expr, start, end })
                } else {
                    self.mk_expr(span, ExprKind::Index { base: expr, index: idx_or_range })
                };
                continue;
            }

            if (!self.cur().had_newline_before || !self.looks_like_newline_dot_arm()) && self.eat(&TokenKind::Dot) {
                if let TokenKind::Int { value, .. } = self.cur().kind {
                    self.pos += 1;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::TupleIndex { base: expr, index: value as u32 });
                    continue;
                }
                let method = self.parse_ident_sym()?;
                let type_args = if self.try_lookahead_type_args() { self.parse_type_arg_list()? } else { Vec::new() };
                if !self.cur().had_newline_before && self.eat(&TokenKind::LParen) {
                    let mut args = self.parse_call_args()?;
                    self.expect(&TokenKind::RParen)?;
                    self.try_attach_trailing_closure(&mut args)?;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::MethodCall { receiver: expr, method, type_args, args });
                } else if !self.no_struct_lit && !self.cur().had_newline_before && self.at(&TokenKind::LBrace) && self.looks_like_brace_closure() {
                    let cl = self.parse_brace_closure()?;
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::MethodCall { receiver: expr, method, type_args, args: vec![CallArg { label: None, mode: PassMode::Borrow, expr: cl }] });
                } else {
                    let span = self.arena.exprs[expr].span.merge(self.prev_span());
                    expr = self.mk_expr(span, ExprKind::Field { base: expr, field: method });
                }
                continue;
            }

            break;
        }
        Ok(expr)
    }

    fn try_attach_trailing_closure(&mut self, args: &mut Vec<CallArg>) -> Result<(), Diagnostic> {
        if !self.no_struct_lit && !self.cur().had_newline_before && self.at(&TokenKind::LBrace) {
            let cl = if self.looks_like_brace_closure() {
                self.parse_brace_closure()?
            } else {
                let bstart = self.cur().span;
                let body = self.parse_block_expr()?;
                self.mk_expr(bstart.merge(self.prev_span()), ExprKind::Closure { params: Vec::new(), ret_ty: None, body })
            };
            args.push(CallArg { label: None, mode: PassMode::Borrow, expr: cl });
        }
        Ok(())
    }

    fn parse_if_expr(&mut self, start: Span) -> Result<ExprId, Diagnostic> {
        let cond = self.parse_no_struct_expr()?;
        let then_branch = self.parse_block_expr()?;
        let else_branch = if self.eat_kw(Kw::Else) {
            Some(if self.eat_kw(Kw::If) { self.parse_if_expr(self.prev_span())? } else { self.parse_block_expr()? })
        } else {
            None
        };
        Ok(self.mk_expr(start.merge(self.prev_span()), ExprKind::If { cond, then_branch, else_branch }))
    }

    fn parse_match_arms(&mut self) -> Result<Vec<MatchArm>, Diagnostic> {
        self.expect(&TokenKind::LBrace)?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let astart = self.cur().span;
            let pat = self.parse_pattern()?;
            let guard = if self.eat_kw(Kw::If) { Some(self.parse_expr()?) } else { None };
            self.expect(&TokenKind::FatArrow)?;
            let body = if self.eat(&TokenKind::Question) { self.mk_expr(self.prev_span(), ExprKind::Unit) } else { self.parse_expr()? };
            arms.push(MatchArm { pat, guard, body, span: astart.merge(self.prev_span()) });
            let _ = self.eat(&TokenKind::Comma) || self.eat_semi();
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(arms)
    }

    fn parse_struct_lit_fields(
        &mut self,
    ) -> Result<(Vec<(Sym, Option<ExprId>)>, Option<ExprId>), Diagnostic> {
        let mut fields = Vec::new();
        let mut spread = None;
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::DotDot) {
                spread = Some(self.parse_expr()?);
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            let fname = self.parse_ident_sym()?;
            let fval = if self.eat(&TokenKind::Colon) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            fields.push((fname, fval));
            if !self.eat(&TokenKind::Comma) && !self.cur().had_newline_before {
                break;
            }
        }
        Ok((fields, spread))
    }

    fn looks_like_newline_dot_arm(&self) -> bool {
        if !self.at(&TokenKind::Dot) || !matches!(self.peek_kind(1), Some(TokenKind::Ident(_))) {
            return false;
        }
        let mut idx = self.pos + 2;
        if let Some(open @ (TokenKind::LParen | TokenKind::LBrace)) = self.tokens.get(idx).map(|t| &t.kind) {
            let close = if matches!(open, TokenKind::LParen) { TokenKind::RParen } else { TokenKind::RBrace };
            let mut depth = 1i32;
            idx += 1;
            while idx < self.tokens.len() && depth > 0 {
                if self.tokens[idx].kind == *open {
                    depth += 1;
                } else if self.tokens[idx].kind == close {
                    depth -= 1;
                }
                idx += 1;
            }
        }
        matches!(
            self.tokens.get(idx).map(|t| &t.kind),
            Some(TokenKind::FatArrow | TokenKind::Pipe | TokenKind::Kw(Kw::If))
        )
    }

    fn looks_like_brace_field_pat(&self) -> bool {
        if !self.at(&TokenKind::LBrace) {
            return false;
        }
        match (self.peek_kind(1), self.peek_kind(2)) {
            (Some(TokenKind::RBrace), _) => true,
            (Some(TokenKind::DotDot), Some(TokenKind::RBrace | TokenKind::Comma)) => true,
            (
                Some(TokenKind::Ident(_)),
                Some(TokenKind::Colon | TokenKind::Comma | TokenKind::RBrace),
            ) => true,
            _ => false,
        }
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, Diagnostic> {
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let label = if let (TokenKind::Ident(l), Some(TokenKind::Colon)) =
                (&self.cur().kind, self.peek_kind(1))
            {
                let sym = self.interner.intern(&l.clone());
                self.pos += 2;
                Some(sym)
            } else {
                None
            };
            let mode = self.parse_pass_mode();
            let expr = self.parse_expr()?;
            args.push(CallArg { label, mode, expr });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(args)
    }

    fn looks_like_brace_closure(&self) -> bool {
        if !self.at(&TokenKind::LBrace) {
            return false;
        }
        // Scan at depth 0 inside `{ ... }` before any `;`, `{`, or `}` for `=>`
        let mut idx = self.pos + 1;
        let mut paren_depth = 0i32;
        let mut angle_depth = 0i32;
        while idx < self.tokens.len() {
            match &self.tokens[idx].kind {
                TokenKind::FatArrow if paren_depth == 0 && angle_depth == 0 => return true,
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => {
                    paren_depth -= 1;
                    if paren_depth < 0 {
                        return false;
                    }
                }
                TokenKind::Lt if paren_depth > 0 => angle_depth += 1,
                TokenKind::Gt if paren_depth > 0 && angle_depth > 0 => angle_depth -= 1,
                TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semi
                    if paren_depth == 0 && angle_depth == 0 =>
                {
                    return false;
                }
                TokenKind::Kw(Kw::Match | Kw::Catch | Kw::Let | Kw::If | Kw::While | Kw::For)
                    if paren_depth == 0 =>
                {
                    return false;
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            idx += 1;
        }
        false
    }

    fn parse_brace_closure(&mut self) -> Result<ExprId, Diagnostic> {
        let start = self.cur().span;
        self.expect(&TokenKind::LBrace)?;
        let mut params = Vec::new();
        let mut ret_ty = None;
        if self.eat(&TokenKind::FatArrow) {
            // `{ => body }`
        } else if self.eat(&TokenKind::LParen) {
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                let mode = self.parse_pass_mode();
                let name = self.parse_ident_sym()?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                params.push(ClosureParam { mode, name, ty });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            if self.eat(&TokenKind::Arrow) {
                ret_ty = Some(self.parse_type()?);
            }
            self.expect(&TokenKind::FatArrow)?;
        } else {
            while !self.at(&TokenKind::FatArrow) && !self.at_eof() {
                let mode = self.parse_pass_mode();
                let name = self.parse_ident_sym()?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                params.push(ClosureParam { mode, name, ty });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::FatArrow)?;
        }

        let (stmts, tail) = self.parse_stmts_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        let body_span = start.merge(self.prev_span());
        let body = if stmts.is_empty() {
            tail.unwrap_or_else(|| self.mk_expr(body_span, ExprKind::Unit))
        } else {
            self.mk_expr(body_span, ExprKind::Block { stmts, tail })
        };
        Ok(self.mk_expr(body_span, ExprKind::Closure { params, ret_ty, body }))
    }

    /// Clean bounded lookahead for turbofish-free generic type args `<T, U>` followed by `(`, `{`, `.`, or `;`/delimiter.
    fn try_lookahead_type_args(&self) -> bool {
        if !self.at(&TokenKind::Lt) || self.cur().had_space_before {
            return false;
        }
        let mut idx = self.pos + 1;
        let mut depth = 1i32;
        while idx < self.tokens.len() && depth > 0 {
            match &self.tokens[idx].kind {
                TokenKind::Lt => depth += 1,
                TokenKind::Gt => depth -= 1,
                TokenKind::Shr => {
                    depth -= 2;
                    if depth < 0 {
                        return false;
                    }
                }
                TokenKind::Ident(_)
                | TokenKind::Kw(Kw::View | Kw::Mut | Kw::Fn | Kw::SelfType)
                | TokenKind::Dot
                | TokenKind::Comma
                | TokenKind::LBracket
                | TokenKind::RBracket
                | TokenKind::LParen
                | TokenKind::RParen
                | TokenKind::Arrow => {}
                _ => return false,
            }
            idx += 1;
        }
        if depth != 0 {
            return false;
        }
        matches!(
            self.tokens.get(idx).map(|t| &t.kind),
            Some(TokenKind::LParen | TokenKind::LBrace | TokenKind::Dot)
        )
    }

    fn parse_type_arg_list(&mut self) -> Result<Vec<TypeId>, Diagnostic> {
        self.expect(&TokenKind::Lt)?;
        let mut args = Vec::new();
        while !self.at_gt_like() && !self.at_eof() {
            args.push(self.parse_type()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_gt()?;
        Ok(args)
    }

    fn parse_pass_mode(&mut self) -> PassMode {
        if self.eat_kw(Kw::Mut) {
            PassMode::Mut
        } else if self.eat_kw(Kw::Move) {
            PassMode::Move
        } else if self.eat_kw(Kw::View) {
            PassMode::View
        } else {
            PassMode::Borrow
        }
    }

    fn parse_sym_path(&mut self) -> Result<Vec<Sym>, Diagnostic> {
        let mut segs = vec![self.parse_ident_sym()?];
        while self.eat(&TokenKind::Dot) {
            segs.push(self.parse_ident_sym()?);
        }
        Ok(segs)
    }

    fn is_ident_or_self(&self) -> bool {
        matches!(
            self.cur().kind,
            TokenKind::Ident(_) | TokenKind::Kw(Kw::SelfValue | Kw::SelfType | Kw::Default)
        )
    }

    fn parse_ident_sym(&mut self) -> Result<Sym, Diagnostic> {
        match &self.cur().kind {
            TokenKind::Ident(s) => {
                let sym = self.interner.intern(&s.clone());
                self.pos += 1;
                Ok(sym)
            }
            TokenKind::Kw(kw @ (Kw::SelfValue | Kw::SelfType | Kw::Default | Kw::Test | Kw::From)) => {
                let sym = self.interner.intern(kw.as_str());
                self.pos += 1;
                Ok(sym)
            }
            _ => Err(self.err_here(format!("expected identifier, found `{:?}`", self.cur().kind))),
        }
    }

    fn can_start_expr(&self) -> bool {
        !matches!(
            self.cur().kind,
            TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Comma
                | TokenKind::Semi
                | TokenKind::Eof
                | TokenKind::Kw(Kw::Else | Kw::Catch)
        )
    }

    #[inline]
    fn cur(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    #[inline]
    fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    #[inline]
    fn peek_kind(&self, offset: usize) -> Option<&TokenKind> {
        self.tokens.get(self.pos + offset).map(|t| &t.kind)
    }

    #[inline]
    fn at_eof(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Eof)
    }

    #[inline]
    fn at(&self, kind: &TokenKind) -> bool {
        &self.cur().kind == kind
    }

    #[inline]
    fn at_kw(&self, kw: Kw) -> bool {
        self.cur().kind == TokenKind::Kw(kw)
    }

    #[inline]
    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    fn eat_kw(&mut self, kw: Kw) -> bool {
        if self.at_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    fn eat_semi(&mut self) -> bool {
        self.eat(&TokenKind::Semi)
    }

    fn at_gt_like(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Gt | TokenKind::Shr)
    }

    /// Splits `>>` into two `>` tokens when closing nested generic types like `Map<str, Vec<u64>>`.
    fn expect_gt(&mut self) -> Result<(), Diagnostic> {
        if self.eat(&TokenKind::Gt) {
            Ok(())
        } else if self.cur().kind == TokenKind::Shr {
            let sp = self.cur().span;
            self.tokens[self.pos].kind = TokenKind::Gt;
            self.tokens[self.pos].span = Span::new(sp.file, sp.start + 1, sp.end);
            Ok(())
        } else {
            Err(self.err_here(format!("expected `>`, found `{:?}`", self.cur().kind)))
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<(), Diagnostic> {
        if self.eat(kind) {
            Ok(())
        } else {
            Err(self.err_here(format!("expected `{kind:?}`, found `{:?}`", self.cur().kind)))
        }
    }

    fn expect_kw(&mut self, kw: Kw) -> Result<(), Diagnostic> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(self.err_here(format!(
                "expected keyword `{}`, found `{:?}`",
                kw.as_str(),
                self.cur().kind
            )))
        }
    }

    fn err_here(&self, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::error("syntax_error", msg, self.cur().span)
    }
}

pub fn parse_package_manifest(file: FileId, src: &str) -> Result<PackageManifest, Diagnostic> {
    let mut arena = AstArena::new();
    let mut interner = Interner::new();
    let toks = lex(file, src)?;
    let mut p = Parser::new(file, toks, &mut arena, &mut interner);
    let _ = p.collect_docs();
    let expr = p.parse_expr()?;
    let ExprKind::StructLit { path, fields, .. } = &arena.exprs[expr].kind else {
        return Err(Diagnostic::error(
            "invalid_manifest",
            "expected `Package { ... }` expression",
            arena.exprs[expr].span,
        ));
    };
    if path.len() != 1 || interner.resolve(path[0]) != "Package" {
        return Err(Diagnostic::error(
            "invalid_manifest",
            "expected `Package` root constructor",
            arena.exprs[expr].span,
        ));
    }
    let mut out = PackageManifest::default();
    for &(k, v_opt) in fields {
        let Some(vid) = v_opt else { continue };
        match interner.resolve(k) {
            "name" => {
                if let ExprKind::Str(s) = &arena.exprs[vid].kind {
                    out.name = s.clone();
                }
            }
            "entry" => {
                if let ExprKind::Str(s) = &arena.exprs[vid].kind {
                    out.entry = Some(s.clone());
                }
            }
            "caps" => out.caps = extract_cap_list(&arena, &interner, vid),
            "test_caps" => out.test_caps = extract_cap_list(&arena, &interner, vid),
            "deps" => out.deps = extract_cap_list(&arena, &interner, vid),
            _ => {}
        }
    }
    Ok(out)
}

pub fn parse_workspace_manifest(file: FileId, src: &str) -> Result<WorkspaceManifest, Diagnostic> {
    let mut arena = AstArena::new();
    let mut interner = Interner::new();
    let toks = lex(file, src)?;
    let mut p = Parser::new(file, toks, &mut arena, &mut interner);
    let _ = p.collect_docs();
    let expr = p.parse_expr()?;
    let ExprKind::StructLit { path, fields, .. } = &arena.exprs[expr].kind else {
        return Err(Diagnostic::error(
            "invalid_manifest",
            "expected `Workspace { ... }` expression",
            arena.exprs[expr].span,
        ));
    };
    if path.len() != 1 || interner.resolve(path[0]) != "Workspace" {
        return Err(Diagnostic::error(
            "invalid_manifest",
            "expected `Workspace` root constructor",
            arena.exprs[expr].span,
        ));
    }
    let mut out = WorkspaceManifest::default();
    for &(k, v_opt) in fields {
        if interner.resolve(k) == "members" {
            if let Some(vid) = v_opt {
                out.members = extract_cap_list(&arena, &interner, vid);
            }
        }
    }
    Ok(out)
}

fn extract_cap_list(arena: &AstArena, interner: &Interner, id: ExprId) -> Vec<String> {
    let ExprKind::ArrayLit(items) = &arena.exprs[id].kind else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for &item in items {
        match &arena.exprs[item].kind {
            ExprKind::Str(s) => out.push(s.clone()),
            ExprKind::LeadingDotVariant { variant, .. } => {
                out.push(interner.resolve(*variant).to_owned())
            }
            ExprKind::Path { segments, .. } => {
                let joined: Vec<&str> = segments.iter().map(|&s| interner.resolve(s)).collect();
                out.push(joined.join("."));
            }
            _ => {}
        }
    }
    out
}
