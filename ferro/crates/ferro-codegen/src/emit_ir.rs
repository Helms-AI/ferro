use std::collections::HashMap;
use std::fmt::Write as _;

use crate::layout::{layout_of, PtrWidth, CAP_LIMIT_64};
use ferro_check::types::{Ty, TyId, TypeTable};
use ferro_check::TypedProgram;
use ferro_mir::ir::*;
use ferro_syntax::ast::{BinOp, UnaryOp};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum TargetKind {
    NativeHost,
    Wasm32Freestanding,
}

impl TargetKind {
    pub fn triple(self) -> &'static str {
        match self {
            Self::NativeHost => {
                if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                    "arm64-apple-macosx15.0.0"
                } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                    "x86_64-unknown-linux-gnu"
                } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
                    "aarch64-unknown-linux-gnu"
                } else {
                    "x86_64-apple-macosx15.0.0"
                }
            }
            Self::Wasm32Freestanding => "wasm32-unknown-unknown",
        }
    }

    pub fn cpu(self) -> &'static str {
        if std::env::var("FERRO_CPU").ok().as_deref() == Some("generic") {
            return "generic";
        }
        match self {
            Self::NativeHost => {
                if cfg!(target_arch = "aarch64") {
                    "apple-m1"
                } else {
                    "x86-64-v3"
                }
            }
            Self::Wasm32Freestanding => "generic",
        }
    }

    pub fn features(self) -> &'static str {
        match self {
            Self::NativeHost => "",
            Self::Wasm32Freestanding => {
                "+simd128,+bulk-memory,+mutable-globals,+sign-ext,+nontrapping-fptoint"
            }
        }
    }

    pub fn ptr_width(self) -> PtrWidth {
        match self {
            Self::NativeHost => PtrWidth::B64,
            Self::Wasm32Freestanding => PtrWidth::B32,
        }
    }
}

pub struct IrEmitter<'a> {
    typed: &'a TypedProgram,
    target: TargetKind,
    width: PtrWidth,
    str_pool: HashMap<String, (String, usize)>,
    out: String,
    fn_map: HashMap<String, String>,
    reg_counter: u32,
}

impl<'a> IrEmitter<'a> {
    pub fn new(typed: &'a TypedProgram, target: TargetKind) -> Self {
        Self {
            typed,
            target,
            width: target.ptr_width(),
            str_pool: HashMap::new(),
            out: String::with_capacity(16_384),
            fn_map: HashMap::new(),
            reg_counter: 0,
        }
    }

    pub fn emit_module(mut self, mir: &MirModule, test_runner_mode: bool) -> String {
        for f in &mir.functions {
            self.fn_map.insert(f.symbol.clone(), f.symbol.clone());
            // Also index short method/layer lookup suffix
            if let Some((_, short)) = f.symbol.rsplit_once("__") {
                self.fn_map
                    .entry(short.to_owned())
                    .or_insert_with(|| f.symbol.clone());
            }
        }

        // Pre-intern string literals across all functions
        for f in &mir.functions {
            for bb in &f.blocks {
                for stmt in &bb.stmts {
                    self.collect_stmt_strings(stmt);
                }
                self.collect_term_strings(&bb.term);
            }
        }

        self.emit_header_and_runtime();
        self.emit_string_constants();

        let mut test_symbols = Vec::new();
        let mut has_user_main = false;
        let mut user_main_ret = TypeTable::UNIT;

        for f in &mir.functions {
            if f.is_test {
                test_symbols.push(f.symbol.clone());
            }
            if f.symbol == "ferro_user_main" {
                has_user_main = true;
                user_main_ret = f.ret_ty;
            }
            self.emit_function(f);
        }

        if self.target == TargetKind::NativeHost {
            if test_runner_mode {
                self.emit_native_test_main(&test_symbols);
            } else if has_user_main {
                self.emit_native_entry_main(user_main_ret);
            }
        }

        self.out
    }

    fn collect_stmt_strings(&mut self, stmt: &MirStmt) {
        match stmt {
            MirStmt::Assign { rvalue, .. } => match rvalue {
                MirRvalue::Use(op)
                | MirRvalue::Unary { operand: op, .. }
                | MirRvalue::Cast { operand: op, .. } => self.collect_op_str(op),
                MirRvalue::Binary { lhs, rhs, .. } => {
                    self.collect_op_str(lhs);
                    self.collect_op_str(rhs);
                }
                MirRvalue::AggregateStruct { fields, .. }
                | MirRvalue::AggregateEnum { fields, .. }
                | MirRvalue::AggregateTuple(fields)
                | MirRvalue::AggregateArray(fields) => {
                    for f in fields {
                        self.collect_op_str(f);
                    }
                }
                _ => {}
            },
            MirStmt::Call { args, .. } => {
                for a in args {
                    self.collect_op_str(a);
                }
            }
            _ => {}
        }
    }

    fn collect_term_strings(&mut self, term: &Terminator) {
        if let Terminator::Return { value, .. } | Terminator::Fail { error: value, .. } = term {
            self.collect_op_str(value);
        }
    }

    fn collect_op_str(&mut self, op: &Operand) {
        if let Operand::ConstStr(s) = op {
            if !self.str_pool.contains_key(s) {
                let id = format!("@.str.{}", self.str_pool.len());
                self.str_pool.insert(s.clone(), (id, s.len()));
            }
        }
    }

    fn emit_header_and_runtime(&mut self) {
        let triple = self.target.triple();
        let _ = writeln!(self.out, "target triple = \"{triple}\"");
        match self.target {
            TargetKind::Wasm32Freestanding => {
                let _ = writeln!(
                    self.out,
                    "target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20\"\n"
                );
                // Zero-import freestanding WASM32 allocator (`blood_alloc` / `blood_free`) over `memory.grow`!
                self.out.push_str(
                    r#"@__heap_base = external global i8
@__ferro_wasm_bump = internal global i32 0, align 4

declare i32 @llvm.wasm.memory.size.i32(i32 immarg) #1
declare i32 @llvm.wasm.memory.grow.i32(i32 immarg, i32) #1
declare void @llvm.trap() #2
declare double @llvm.sqrt.f64(double) #1

define i32 @blood_alloc(i32 %len, i32 %align) #0 {
entry:
  %cur0 = load i32, ptr @__ferro_wasm_bump, align 4
  %is_zero = icmp eq i32 %cur0, 0
  %hb = ptrtoint ptr @__heap_base to i32
  %base = select i1 %is_zero, i32 %hb, i32 %cur0
  %al_ok = icmp sgt i32 %align, 8
  %al = select i1 %al_ok, i32 %align, i32 8
  %mask = sub i32 %al, 1
  %add_al = add i32 %base, %mask
  %not_mask = xor i32 %mask, -1
  %aligned = and i32 %add_al, %not_mask
  ; +8 zeroed trailing guard bytes per Blood buf<T> invariant
  %padded = add i32 %len, 8
  %next = add i32 %aligned, %padded
  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %cap_bytes = shl i32 %pages, 16
  %need_grow = icmp ugt i32 %next, %cap_bytes
  br i1 %need_grow, label %grow, label %done

grow:
  %deficit = sub i32 %next, %cap_bytes
  %def_round = add i32 %deficit, 65535
  %add_pages = lshr i32 %def_round, 16
  %grow_rc = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %add_pages)
  %failed = icmp eq i32 %grow_rc, -1
  br i1 %failed, label %oom, label %done

oom:
  call void @llvm.trap()
  unreachable

done:
  store i32 %next, ptr @__ferro_wasm_bump, align 4
  ret i32 %aligned
}

define void @blood_free(i32 %ptr, i32 %len) #0 {
entry:
  ret void
}

define internal ptr @__ferro_alloc_bytes(i64 %bytes) #0 {
entry:
  %n32 = trunc i64 %bytes to i32
  %addr = call i32 @blood_alloc(i32 %n32, i32 8)
  %p = inttoptr i32 %addr to ptr
  ret ptr %p
}

define internal void @__ferro_trap() #2 {
entry:
  call void @llvm.trap()
  unreachable
}

define internal void @__ferro_stdio_write_out(ptr %p, i64 %len) #0 {
entry:
  ret void
}
"#,
                );
            }
            TargetKind::NativeHost => {
                self.out.push_str(
                    r#"declare ptr @calloc(i64, i64)
declare ptr @realloc(ptr, i64)
declare void @free(ptr)
declare void @llvm.memcpy.p0.p0.i64(ptr noalias nocapture writeonly, ptr noalias nocapture readonly, i64, i1 immarg)
declare i64 @write(i32, ptr, i64)
declare void @abort() #2
declare double @llvm.sqrt.f64(double) #1

; Stack-scoped bump Arena TLS slab (16 MiB reusable zero-heap-charge region)
@__ferro_arena_buf = internal global ptr null, align 8
@__ferro_arena_off = internal global i64 0, align 8
@__ferro_arena_mark_stack = internal global [64 x i64] zeroinitializer, align 8
@__ferro_arena_depth = internal global i64 0, align 8

define internal ptr @__ferro_alloc_bytes(i64 %bytes) #0 {
entry:
  ; +8 zeroed trailing guard bytes per Blood buf<T>/str layout specification
  %total = add i64 %bytes, 8
  %p = call ptr @calloc(i64 1, i64 %total)
  %null = icmp eq ptr %p, null
  br i1 %null, label %oom, label %ok
oom:
  call void @abort()
  unreachable
ok:
  ret ptr %p
}

define internal void @__ferro_arena_enter() #0 {
entry:
  %buf0 = load ptr, ptr @__ferro_arena_buf, align 8
  %is_null = icmp eq ptr %buf0, null
  br i1 %is_null, label %init, label %push
init:
  %nb = call ptr @calloc(i64 1, i64 67108864)
  store ptr %nb, ptr @__ferro_arena_buf, align 8
  br label %push
push:
  %d = load i64, ptr @__ferro_arena_depth, align 8
  %off = load i64, ptr @__ferro_arena_off, align 8
  %slot = getelementptr inbounds [64 x i64], ptr @__ferro_arena_mark_stack, i64 0, i64 %d
  store i64 %off, ptr %slot, align 8
  %d1 = add i64 %d, 1
  store i64 %d1, ptr @__ferro_arena_depth, align 8
  ret void
}

define internal void @__ferro_arena_leave() #0 {
entry:
  %d = load i64, ptr @__ferro_arena_depth, align 8
  %d1 = sub i64 %d, 1
  store i64 %d1, ptr @__ferro_arena_depth, align 8
  %slot = getelementptr inbounds [64 x i64], ptr @__ferro_arena_mark_stack, i64 0, i64 %d1
  %mark = load i64, ptr %slot, align 8
  store i64 %mark, ptr @__ferro_arena_off, align 8
  ret void
}

define internal ptr @__ferro_arena_alloc(i64 %bytes) #0 {
entry:
  %buf = load ptr, ptr @__ferro_arena_buf, align 8
  %off0 = load i64, ptr @__ferro_arena_off, align 8
  %off_al = add i64 %off0, 7
  %off = and i64 %off_al, -8
  %next = add i64 %off, %bytes
  %over = icmp ugt i64 %next, 67108864
  br i1 %over, label %fallback, label %bump
bump:
  store i64 %next, ptr @__ferro_arena_off, align 8
  %p = getelementptr inbounds i8, ptr %buf, i64 %off
  ret ptr %p
fallback:
  %hp = call ptr @__ferro_alloc_bytes(i64 %bytes)
  ret ptr %hp
}

define internal void @__ferro_trap() #2 {
entry:
  call void @abort()
  unreachable
}

define internal void @__ferro_stdio_write_out(ptr %p, i64 %len) #0 {
entry:
  %unused = call i64 @write(i32 1, ptr %p, i64 %len)
  ret void
}
"#,
                );
            }
        }

        // Common overflow intrinsics & 24B `{ ptr, i64, i64 }` string runtime helpers
        self.out.push_str(
            r#"
declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64) #1
declare { i64, i1 } @llvm.usub.with.overflow.i64(i64, i64) #1
declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64) #1
declare { i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64) #1
declare { i64, i1 } @llvm.ssub.with.overflow.i64(i64, i64) #1
declare { i64, i1 } @llvm.smul.with.overflow.i64(i64, i64) #1
"#,
        );
    }

    fn emit_string_constants(&mut self) {
        let mut entries: Vec<_> = self.str_pool.iter().collect();
        entries.sort_by_key(|(_, (id, _))| id.clone());
        for (text, (id, len)) in entries {
            let escaped = escape_llvm_bytes(text.as_bytes());
            let total = *len + 1;
            let _ = writeln!(
                self.out,
                "{id} = private unnamed_addr constant [{total} x i8] c\"{escaped}\\00\", align 1"
            );
        }
        self.out.push('\n');
    }

    fn emit_function(&mut self, func: &MirFn) {
        self.reg_counter = 0;
        let ret_layout = layout_of(self.typed, func.ret_ty, self.width);
        let ret_llvm = if func.ret_ty == TypeTable::UNIT {
            "void".to_owned()
        } else {
            ret_layout.llvm_ty.clone()
        };

        let is_wasm_export = self.target == TargetKind::Wasm32Freestanding && func.is_export;

        // Build parameter signature (flattening `[T]`/`[u8]` slices to `(ptr, i32)` on WASM `@export`!)
        let mut param_sig_parts = Vec::new();
        let mut wasm_slice_params: HashMap<u32, (String, String)> = HashMap::new();
        for i in 0..func.param_count {
            let loc = &func.locals[i];
            let rty = self.typed.types.shallow_resolve(loc.ty);
            if is_wasm_export && matches!(self.typed.types.get(rty), Ty::Slice { .. }) {
                let p_ptr = format!("%arg{i}_ptr");
                let p_len = format!("%arg{i}_len");
                param_sig_parts.push(format!("ptr {p_ptr}"));
                param_sig_parts.push(format!("i32 {p_len}"));
                wasm_slice_params.insert(loc.id.0, (p_ptr, p_len));
            } else {
                let pl = layout_of(self.typed, loc.ty, self.width);
                param_sig_parts.push(format!("{} %arg{i}", pl.llvm_ty));
            }
        }

        let linkage = if func.is_export
            || func.symbol == "ferro_user_main"
            || func.is_test
        {
            ""
        } else {
            "internal fastcc "
        };

        let _ = writeln!(
            self.out,
            "define {linkage}{ret_llvm} @{}({}) #0 {{",
            func.symbol,
            param_sig_parts.join(", ")
        );
        let _ = writeln!(self.out, "entry_alloca:");

        // Allocate stack slots for all locals so SSA `sroa`/`mem2reg` promotes cleanly inside `libLLVM`!
        for loc in &func.locals {
            let ll = layout_of(self.typed, loc.ty, self.width);
            if ll.size > 0 && ll.llvm_ty != "void" {
                let _ = writeln!(
                    self.out,
                    "  %loc_{} = alloca {}, align {}",
                    loc.id.0,
                    ll.llvm_ty,
                    ll.align.max(1)
                );
            }
        }

        // Store incoming parameters into their stack slots
        for i in 0..func.param_count {
            let loc = &func.locals[i];
            let ll = layout_of(self.typed, loc.ty, self.width);
            if let Some((p_ptr, p_len)) = wasm_slice_params.get(&loc.id.0) {
                let s0 = self.fresh_reg();
                let s1 = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {s0} = insertvalue {{ ptr, i32 }} poison, ptr {p_ptr}, 0"
                );
                let _ = writeln!(
                    self.out,
                    "  {s1} = insertvalue {{ ptr, i32 }} {s0}, i32 {p_len}, 1"
                );
                let _ = writeln!(
                    self.out,
                    "  store {{ ptr, i32 }} {s1}, ptr %loc_{}, align 4",
                    loc.id.0
                );
            } else if ll.size > 0 && ll.llvm_ty != "void" {
                let _ = writeln!(
                    self.out,
                    "  store {} %arg{i}, ptr %loc_{}, align {}",
                    ll.llvm_ty,
                    loc.id.0,
                    ll.align.max(1)
                );
            }
        }

        if !func.blocks.is_empty() {
            let _ = writeln!(self.out, "  br label %bb_0");
        } else if ret_llvm == "void" {
            let _ = writeln!(self.out, "  ret void");
        }

        for bb in &func.blocks {
            let _ = writeln!(self.out, "bb_{}:", bb.id.0);
            for stmt in &bb.stmts {
                self.emit_stmt(func, stmt);
            }
            self.emit_terminator(func, &bb.term, &ret_llvm);
        }

        let _ = writeln!(self.out, "}}\n");
    }

    fn emit_stmt(&mut self, func: &MirFn, stmt: &MirStmt) {
        match stmt {
            MirStmt::Assign { dst, rvalue, .. } => {
                let dst_ty = self.place_ty(func, dst);
                let dst_layout = layout_of(self.typed, dst_ty, self.width);
                if dst_layout.size == 0 || dst_layout.llvm_ty == "void" {
                    return;
                }
                let val_reg = self.emit_rvalue(func, rvalue, dst_ty);
                let dst_ptr = self.emit_place_addr(func, dst);
                let _ = writeln!(
                    self.out,
                    "  store {} {val_reg}, ptr {dst_ptr}, align {}",
                    dst_layout.llvm_ty,
                    dst_layout.align.max(1)
                );
            }
            MirStmt::BoundsCheck {
                index,
                len,
                proven_safe,
                ..
            } => {
                // Deterministic Prover elision: zero runtime instructions when `proven_safe`!
                if *proven_safe {
                    return;
                }
                let idx_v = self.emit_operand(func, index, TypeTable::U64);
                let len_v = self.emit_operand(func, len, TypeTable::U64);
                let oob = self.fresh_reg();
                let trap_lbl = self.fresh_label("oob_trap");
                let ok_lbl = self.fresh_label("oob_ok");
                let _ = writeln!(self.out, "  {oob} = icmp uge i64 {idx_v}, {len_v}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {oob}, label %{trap_lbl}, label %{ok_lbl}"
                );
                let _ = writeln!(self.out, "{trap_lbl}:");
                let _ = writeln!(self.out, "  call void @__ferro_trap()");
                let _ = writeln!(self.out, "  unreachable");
                let _ = writeln!(self.out, "{ok_lbl}:");
            }
            MirStmt::ArenaEnter { .. } => {
                if self.target == TargetKind::NativeHost {
                    let _ = writeln!(self.out, "  call void @__ferro_arena_enter()");
                }
            }
            MirStmt::ArenaLeave { .. } => {
                if self.target == TargetKind::NativeHost {
                    let _ = writeln!(self.out, "  call void @__ferro_arena_leave()");
                }
            }
            MirStmt::Assert { cond, .. } => {
                let c = self.emit_operand(func, cond, TypeTable::BOOL);
                let fail_lbl = self.fresh_label("assert_fail");
                let ok_lbl = self.fresh_label("assert_ok");
                let _ = writeln!(self.out, "  br i1 {c}, label %{ok_lbl}, label %{fail_lbl}");
                let _ = writeln!(self.out, "{fail_lbl}:");
                let _ = writeln!(self.out, "  call void @__ferro_trap()");
                let _ = writeln!(self.out, "  unreachable");
                let _ = writeln!(self.out, "{ok_lbl}:");
            }
            MirStmt::Call {
                dst, callee, args, ..
            } => {
                self.emit_call_stmt(func, dst.as_ref(), callee, args);
            }
            MirStmt::ForkCellAlloc { .. } | MirStmt::ForkCellJoinDrop { .. } | MirStmt::Drop { .. } => {}
        }
    }

    fn emit_call_stmt(
        &mut self,
        func: &MirFn,
        dst: Option<&Place>,
        callee: &MirCallee,
        args: &[Operand],
    ) {
        match callee {
            MirCallee::Intrinsic(name) => {
                if name == "stdio_write_out" && !args.is_empty() {
                    let s_val = self.emit_operand(func, &args[0], TypeTable::STR);
                    let p_reg = self.fresh_reg();
                    let l_reg = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {p_reg} = extractvalue {{ ptr, i64, i64 }} {s_val}, 0"
                    );
                    let _ = writeln!(
                        self.out,
                        "  {l_reg} = extractvalue {{ ptr, i64, i64 }} {s_val}, 1"
                    );
                    let _ = writeln!(
                        self.out,
                        "  call void @__ferro_stdio_write_out(ptr {p_reg}, i64 {l_reg})"
                    );
                    return;
                }
                if name == "str_push_str" && args.len() == 2 {
                    if let Operand::Copy(dst_place) = &args[0] {
                        let cur = self.emit_operand(func, &args[0], TypeTable::STR);
                        let rhs = self.emit_operand(func, &args[1], TypeTable::STR);
                        let joined = self.emit_str_concat_ir(&cur, &rhs);
                        let dst_ptr = self.emit_place_addr(func, dst_place);
                        let _ = writeln!(
                            self.out,
                            "  store {{ ptr, i64, i64 }} {joined}, ptr {dst_ptr}, align 8"
                        );
                    }
                    return;
                }
                if name == "method_sqrt" && args.len() == 1 {
                    if let Some(d) = dst {
                        let x = self.emit_operand(func, &args[0], TypeTable::F64);
                        let r = self.fresh_reg();
                        let _ = writeln!(self.out, "  {r} = call double @llvm.sqrt.f64(double {x})");
                        let dp = self.emit_place_addr(func, d);
                        let _ = writeln!(self.out, "  store double {r}, ptr {dp}, align 8");
                    }
                    return;
                }
                if name == "method_to_bits" && args.len() == 1 {
                    if let Some(d) = dst {
                        let x = self.emit_operand(func, &args[0], TypeTable::F64);
                        let r = self.fresh_reg();
                        let _ = writeln!(self.out, "  {r} = bitcast double {x} to i64");
                        let dp = self.emit_place_addr(func, d);
                        let _ = writeln!(self.out, "  store i64 {r}, ptr {dp}, align 8");
                    }
                    return;
                }
                if let Some(d) = dst {
                    let dty = self.place_ty(func, d);
                    let dl = layout_of(self.typed, dty, self.width);
                    let dp = self.emit_place_addr(func, d);
                    let z = zero_value(&dl.llvm_ty);
                    let _ = writeln!(
                        self.out,
                        "  store {} {z}, ptr {dp}, align {}",
                        dl.llvm_ty,
                        dl.align.max(1)
                    );
                }
            }
            MirCallee::StaticLayerOp { layer, op, .. } => {
                // Zero-vtable direct fastcc call to monomorphized layer operation!
                let key = format!("{layer}__{op}");
                let target_sym = self
                    .fn_map
                    .iter()
                    .find(|(k, _)| k.ends_with(&key))
                    .map(|(_, v)| v.clone())
                    .unwrap_or(key);
                self.emit_direct_llvm_call(func, dst, &target_sym, args);
            }
            MirCallee::Direct { symbol, .. } => {
                let target_sym = self
                    .fn_map
                    .get(symbol)
                    .cloned()
                    .or_else(|| {
                        self.fn_map
                            .iter()
                            .find(|(k, _)| k.ends_with(&format!("__{symbol}")))
                            .map(|(_, v)| v.clone())
                    })
                    .unwrap_or_else(|| symbol.clone());
                self.emit_direct_llvm_call(func, dst, &target_sym, args);
            }
        }
    }

    fn emit_direct_llvm_call(
        &mut self,
        func: &MirFn,
        dst: Option<&Place>,
        target_sym: &str,
        args: &[Operand],
    ) {
        let mut rendered_args = Vec::with_capacity(args.len());
        for a in args {
            let aty = self.infer_operand_ty(func, a);
            let al = layout_of(self.typed, aty, self.width);
            let av = self.emit_operand(func, a, aty);
            rendered_args.push(format!("{} {av}", al.llvm_ty));
        }

        if let Some(d) = dst {
            let dty = self.place_ty(func, d);
            let dl = layout_of(self.typed, dty, self.width);
            if dl.size > 0 && dl.llvm_ty != "void" {
                let r = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {r} = call fastcc {} @{target_sym}({})",
                    dl.llvm_ty,
                    rendered_args.join(", ")
                );
                let dp = self.emit_place_addr(func, d);
                let _ = writeln!(
                    self.out,
                    "  store {} {r}, ptr {dp}, align {}",
                    dl.llvm_ty,
                    dl.align.max(1)
                );
                return;
            }
        }
        let _ = writeln!(
            self.out,
            "  call fastcc void @{target_sym}({})",
            rendered_args.join(", ")
        );
    }

    fn emit_str_concat_ir(&mut self, a: &str, b: &str) -> String {
        let ap = self.fresh_reg();
        let al = self.fresh_reg();
        let bp = self.fresh_reg();
        let bl = self.fresh_reg();
        let tot = self.fresh_reg();
        let buf = self.fresh_reg();
        let dst2 = self.fresh_reg();
        let s0 = self.fresh_reg();
        let s1 = self.fresh_reg();
        let s2 = self.fresh_reg();
        let _ = writeln!(self.out, "  {ap} = extractvalue {{ ptr, i64, i64 }} {a}, 0");
        let _ = writeln!(self.out, "  {al} = extractvalue {{ ptr, i64, i64 }} {a}, 1");
        let _ = writeln!(self.out, "  {bp} = extractvalue {{ ptr, i64, i64 }} {b}, 0");
        let _ = writeln!(self.out, "  {bl} = extractvalue {{ ptr, i64, i64 }} {b}, 1");
        let _ = writeln!(self.out, "  {tot} = add i64 {al}, {bl}");
        let _ = writeln!(self.out, "  {buf} = call ptr @__ferro_alloc_bytes(i64 {tot})");
        if self.target == TargetKind::NativeHost {
            let _ = writeln!(
                self.out,
                "  call void @llvm.memcpy.p0.p0.i64(ptr {buf}, ptr {ap}, i64 {al}, i1 false)"
            );
            let _ = writeln!(
                self.out,
                "  {dst2} = getelementptr inbounds i8, ptr {buf}, i64 {al}"
            );
            let _ = writeln!(
                self.out,
                "  call void @llvm.memcpy.p0.p0.i64(ptr {dst2}, ptr {bp}, i64 {bl}, i1 false)"
            );
        }
        let _ = writeln!(
            self.out,
            "  {s0} = insertvalue {{ ptr, i64, i64 }} poison, ptr {buf}, 0"
        );
        let _ = writeln!(
            self.out,
            "  {s1} = insertvalue {{ ptr, i64, i64 }} {s0}, i64 {tot}, 1"
        );
        let _ = writeln!(
            self.out,
            "  {s2} = insertvalue {{ ptr, i64, i64 }} {s1}, i64 {tot}, 2"
        );
        s2
    }

    fn emit_rvalue(&mut self, func: &MirFn, rv: &MirRvalue, dst_ty: TyId) -> String {
        let dl = layout_of(self.typed, dst_ty, self.width);
        match rv {
            MirRvalue::Use(op) => self.emit_operand(func, op, dst_ty),
            MirRvalue::Unary { op, operand } => {
                let v = self.emit_operand(func, operand, dst_ty);
                let r = self.fresh_reg();
                match op {
                    UnaryOp::Neg => {
                        if self.typed.types.get(dst_ty).is_float() {
                            let _ = writeln!(self.out, "  {r} = fneg {} {v}", dl.llvm_ty);
                        } else {
                            let _ = writeln!(self.out, "  {r} = sub {} 0, {v}", dl.llvm_ty);
                        }
                    }
                    UnaryOp::Not => {
                        let _ = writeln!(self.out, "  {r} = xor i1 {v}, true");
                    }
                    UnaryOp::BitNot => {
                        let _ = writeln!(self.out, "  {r} = xor {} {v}, -1", dl.llvm_ty);
                    }
                }
                r
            }
            MirRvalue::Binary {
                op,
                lhs,
                rhs,
                checked,
                proven_no_overflow,
            } => self.emit_binary(
                func,
                *op,
                lhs,
                rhs,
                dst_ty,
                *checked && !*proven_no_overflow,
            ),
            MirRvalue::Len(place) => {
                let pty = self.place_ty(func, place);
                let r_pty = self.typed.types.shallow_resolve(pty);
                match self.typed.types.get(r_pty) {
                    Ty::Array { len, .. } => len.to_string(),
                    Ty::Slice { .. } => {
                        let pl = layout_of(self.typed, pty, self.width);
                        let p_addr = self.emit_place_addr(func, place);
                        let loaded = self.fresh_reg();
                        let len_raw = self.fresh_reg();
                        let _ = writeln!(
                            self.out,
                            "  {loaded} = load {}, ptr {p_addr}, align {}",
                            pl.llvm_ty,
                            pl.align
                        );
                        let _ = writeln!(
                            self.out,
                            "  {len_raw} = extractvalue {} {loaded}, 1",
                            pl.llvm_ty
                        );
                        if self.width == PtrWidth::B32 {
                            let ext = self.fresh_reg();
                            let _ = writeln!(self.out, "  {ext} = zext i32 {len_raw} to i64");
                            ext
                        } else {
                            len_raw
                        }
                    }
                    _ => {
                        // 24B `str` / `Vec<T>` / `Bytes` (`{ ptr, i64 len, i64 cap }`) with `CAP_LIMIT` `!range`!
                        let p_addr = self.emit_place_addr(func, place);
                        let len_ptr = self.fresh_reg();
                        let len_reg = self.fresh_reg();
                        let _ = writeln!(
                            self.out,
                            "  {len_ptr} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {p_addr}, i32 0, i32 1"
                        );
                        let _ = writeln!(
                            self.out,
                            "  {len_reg} = load i64, ptr {len_ptr}, align 8, !range !{{i64 0, i64 {CAP_LIMIT_64}}}"
                        );
                        len_reg
                    }
                }
            }
            MirRvalue::AggregateStruct { fields, .. } | MirRvalue::AggregateTuple(fields) => {
                let mut cur = "poison".to_owned();
                for (i, fop) in fields.iter().enumerate() {
                    let fty = self.infer_operand_ty(func, fop);
                    let fl = layout_of(self.typed, fty, self.width);
                    let fv = self.emit_operand(func, fop, fty);
                    let next = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {next} = insertvalue {} {cur}, {} {fv}, {i}",
                        dl.llvm_ty, fl.llvm_ty
                    );
                    cur = next;
                }
                cur
            }
            MirRvalue::AggregateArray(elems) => {
                let r_dst = self.typed.types.shallow_resolve(dst_ty);
                if let Ty::Array { elem, .. } = self.typed.types.get(r_dst) {
                    let el = layout_of(self.typed, *elem, self.width);
                    let mut cur = "poison".to_owned();
                    for (i, eop) in elems.iter().enumerate() {
                        let ev = self.emit_operand(func, eop, *elem);
                        let next = self.fresh_reg();
                        let _ = writeln!(
                            self.out,
                            "  {next} = insertvalue {} {cur}, {} {ev}, {i}",
                            dl.llvm_ty, el.llvm_ty
                        );
                        cur = next;
                    }
                    return cur;
                }
                // `Vec<T>` literal `[a, b, c]`: allocate 24B `{ ptr, len, cap }` buffer!
                let elem_ty = match self.typed.types.get(r_dst) {
                    Ty::Nominal { args, .. } if !args.is_empty() => args[0],
                    _ => TypeTable::U64,
                };
                let el = layout_of(self.typed, elem_ty, self.width);
                let n = elems.len();
                let bytes = (n.max(1) * el.size.max(1)) as i64;
                let buf = self.fresh_reg();
                let _ = writeln!(self.out, "  {buf} = call ptr @__ferro_alloc_bytes(i64 {bytes})");
                for (i, eop) in elems.iter().enumerate() {
                    let ev = self.emit_operand(func, eop, elem_ty);
                    let slot = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {slot} = getelementptr inbounds {}, ptr {buf}, i64 {i}",
                        el.llvm_ty
                    );
                    let _ = writeln!(
                        self.out,
                        "  store {} {ev}, ptr {slot}, align {}",
                        el.llvm_ty,
                        el.align.max(1)
                    );
                }
                let s0 = self.fresh_reg();
                let s1 = self.fresh_reg();
                let s2 = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {s0} = insertvalue {{ ptr, i64, i64 }} poison, ptr {buf}, 0"
                );
                let _ = writeln!(
                    self.out,
                    "  {s1} = insertvalue {{ ptr, i64, i64 }} {s0}, i64 {n}, 1"
                );
                let _ = writeln!(
                    self.out,
                    "  {s2} = insertvalue {{ ptr, i64, i64 }} {s1}, i64 {}, 2",
                    n.max(1)
                );
                s2
            }
            MirRvalue::AggregateEnum {
                discriminant,
                fields,
                ..
            } => {
                if dl.llvm_ty == "i32" {
                    return discriminant.to_string();
                }
                if dl.llvm_ty.starts_with("{ i8, ") {
                    let tag = if *discriminant == 0 { 0 } else { 1 };
                    let s0 = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {s0} = insertvalue {} zeroinitializer, i8 {tag}, 0",
                        dl.llvm_ty
                    );
                    if let Some(first) = fields.first() {
                        let fty = self.infer_operand_ty(func, first);
                        let fl = layout_of(self.typed, fty, self.width);
                        let fv = self.emit_operand(func, first, fty);
                        let s1 = self.fresh_reg();
                        let _ = writeln!(
                            self.out,
                            "  {s1} = insertvalue {} {s0}, {} {fv}, 1",
                            dl.llvm_ty, fl.llvm_ty
                        );
                        return s1;
                    }
                    return s0;
                }
                let tmp = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {tmp} = alloca {}, align {}",
                    dl.llvm_ty,
                    dl.align.max(8)
                );
                let _ = writeln!(
                    self.out,
                    "  store {} zeroinitializer, ptr {tmp}, align {}",
                    dl.llvm_ty,
                    dl.align.max(8)
                );
                let _ = writeln!(self.out, "  store i32 {discriminant}, ptr {tmp}, align 4");
                let mut byte_off = 8usize;
                for fop in fields {
                    let fty = self.infer_operand_ty(func, fop);
                    let fl = layout_of(self.typed, fty, self.width);
                    let fv = self.emit_operand(func, fop, fty);
                    let fp = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {fp} = getelementptr inbounds i8, ptr {tmp}, i64 {byte_off}"
                    );
                    let _ = writeln!(
                        self.out,
                        "  store {} {fv}, ptr {fp}, align {}",
                        fl.llvm_ty,
                        fl.align.max(1)
                    );
                    byte_off += fl.size.max(8);
                }
                let res = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {res} = load {}, ptr {tmp}, align {}",
                    dl.llvm_ty,
                    dl.align.max(8)
                );
                res
            }
            MirRvalue::EnumTag(place) => {
                let p_addr = self.emit_place_addr(func, place);
                let pty = self.place_ty(func, place);
                let pl = layout_of(self.typed, pty, self.width);
                if pl.llvm_ty.starts_with("{ i8, ") || pl.llvm_ty == "i8" {
                    let b = self.fresh_reg();
                    let r = self.fresh_reg();
                    let _ = writeln!(self.out, "  {b} = load i8, ptr {p_addr}, align 1");
                    let _ = writeln!(self.out, "  {r} = zext i8 {b} to i32");
                    r
                } else {
                    let r = self.fresh_reg();
                    let _ = writeln!(self.out, "  {r} = load i32, ptr {p_addr}, align 4");
                    r
                }
            }
            MirRvalue::EnumPayload {
                place, field_idx, ..
            } => {
                let p_addr = self.emit_place_addr(func, place);
                let pty = self.place_ty(func, place);
                let pl = layout_of(self.typed, pty, self.width);
                if pl.llvm_ty.starts_with("{ i8, ") {
                    let whole = self.fresh_reg();
                    let val = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {whole} = load {}, ptr {p_addr}, align {}",
                        pl.llvm_ty, pl.align
                    );
                    let _ = writeln!(
                        self.out,
                        "  {val} = extractvalue {} {whole}, 1",
                        pl.llvm_ty
                    );
                    return val;
                }
                let off = 8 + (*field_idx as usize) * 8;
                let fp = self.fresh_reg();
                let val = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {fp} = getelementptr inbounds i8, ptr {p_addr}, i64 {off}"
                );
                let _ = writeln!(
                    self.out,
                    "  {val} = load {}, ptr {fp}, align {}",
                    dl.llvm_ty,
                    dl.align.max(1)
                );
                val
            }
            MirRvalue::ArenaSliceAlloc {
                elem_ty, len, fill, ..
            } => {
                let len_v = self.emit_operand(func, len, TypeTable::U64);
                let el = layout_of(self.typed, *elem_ty, self.width);
                let bytes = self.fresh_reg();
                let _ = writeln!(self.out, "  {bytes} = mul i64 {len_v}, {}", el.size.max(1));
                let ptr_reg = self.fresh_reg();
                if self.target == TargetKind::NativeHost {
                    let _ = writeln!(
                        self.out,
                        "  {ptr_reg} = call ptr @__ferro_arena_alloc(i64 {bytes})"
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "  {ptr_reg} = call ptr @__ferro_alloc_bytes(i64 {bytes})"
                    );
                }
                // Fill loop
                let fill_v = self.emit_operand(func, fill, *elem_ty);
                let idx_slot = self.fresh_reg();
                let hdr = self.fresh_label("fill_hdr");
                let body = self.fresh_label("fill_body");
                let exit = self.fresh_label("fill_exit");
                let _ = writeln!(self.out, "  {idx_slot} = alloca i64, align 8");
                let _ = writeln!(self.out, "  store i64 0, ptr {idx_slot}, align 8");
                let _ = writeln!(self.out, "  br label %{hdr}");
                let _ = writeln!(self.out, "{hdr}:");
                let cur_i = self.fresh_reg();
                let cmp = self.fresh_reg();
                let _ = writeln!(self.out, "  {cur_i} = load i64, ptr {idx_slot}, align 8");
                let _ = writeln!(self.out, "  {cmp} = icmp ult i64 {cur_i}, {len_v}");
                let _ = writeln!(self.out, "  br i1 {cmp}, label %{body}, label %{exit}");
                let _ = writeln!(self.out, "{body}:");
                let ep = self.fresh_reg();
                let ni = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {ep} = getelementptr inbounds {}, ptr {ptr_reg}, i64 {cur_i}",
                    el.llvm_ty
                );
                let _ = writeln!(
                    self.out,
                    "  store {} {fill_v}, ptr {ep}, align {}",
                    el.llvm_ty,
                    el.align.max(1)
                );
                let _ = writeln!(self.out, "  {ni} = add i64 {cur_i}, 1");
                let _ = writeln!(self.out, "  store i64 {ni}, ptr {idx_slot}, align 8");
                let _ = writeln!(self.out, "  br label %{hdr}");
                let _ = writeln!(self.out, "{exit}:");

                let s0 = self.fresh_reg();
                let s1 = self.fresh_reg();
                if self.width == PtrWidth::B32 {
                    let l32 = self.fresh_reg();
                    let _ = writeln!(self.out, "  {l32} = trunc i64 {len_v} to i32");
                    let _ = writeln!(
                        self.out,
                        "  {s0} = insertvalue {{ ptr, i32 }} poison, ptr {ptr_reg}, 0"
                    );
                    let _ = writeln!(
                        self.out,
                        "  {s1} = insertvalue {{ ptr, i32 }} {s0}, i32 {l32}, 1"
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "  {s0} = insertvalue {{ ptr, i64 }} poison, ptr {ptr_reg}, 0"
                    );
                    let _ = writeln!(
                        self.out,
                        "  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {len_v}, 1"
                    );
                }
                s1
            }
            MirRvalue::Cast { operand, target_ty } => {
                let src_ty = self.infer_operand_ty(func, operand);
                let src_v = self.emit_operand(func, operand, src_ty);
                let sl = layout_of(self.typed, src_ty, self.width);
                let tl = layout_of(self.typed, *target_ty, self.width);
                if sl.llvm_ty == tl.llvm_ty {
                    return src_v;
                }
                let r = self.fresh_reg();
                let s_t = self.typed.types.get(self.typed.types.shallow_resolve(src_ty));
                let d_t = self
                    .typed
                    .types
                    .get(self.typed.types.shallow_resolve(*target_ty));
                if s_t.is_int() && d_t.is_int() {
                    let sb = s_t.int_bits().unwrap_or(64);
                    let db = d_t.int_bits().unwrap_or(64);
                    if db < sb {
                        let _ = writeln!(
                            self.out,
                            "  {r} = trunc {} {src_v} to {}",
                            sl.llvm_ty, tl.llvm_ty
                        );
                    } else if s_t.is_signed_int() {
                        let _ = writeln!(
                            self.out,
                            "  {r} = sext {} {src_v} to {}",
                            sl.llvm_ty, tl.llvm_ty
                        );
                    } else {
                        let _ = writeln!(
                            self.out,
                            "  {r} = zext {} {src_v} to {}",
                            sl.llvm_ty, tl.llvm_ty
                        );
                    }
                } else if s_t.is_int() && d_t.is_float() {
                    let op = if s_t.is_signed_int() {
                        "sitofp"
                    } else {
                        "uitofp"
                    };
                    let _ = writeln!(
                        self.out,
                        "  {r} = {op} {} {src_v} to {}",
                        sl.llvm_ty, tl.llvm_ty
                    );
                } else if s_t.is_float() && d_t.is_int() {
                    let op = if d_t.is_signed_int() {
                        "fptosi"
                    } else {
                        "fptoui"
                    };
                    let _ = writeln!(
                        self.out,
                        "  {r} = {op} {} {src_v} to {}",
                        sl.llvm_ty, tl.llvm_ty
                    );
                } else {
                    return zero_value(&tl.llvm_ty).to_owned();
                }
                r
            }
            MirRvalue::Borrow { place, .. } => self.emit_place_addr(func, place),
        }
    }

    fn emit_binary(
        &mut self,
        func: &MirFn,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        dst_ty: TyId,
        need_overflow_trap: bool,
    ) -> String {
        let l_ty = self.infer_operand_ty(func, lhs);
        let r_ty = self.infer_operand_ty(func, rhs);
        let op_ty = if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            let lb = self
                .typed
                .types
                .get(self.typed.types.shallow_resolve(l_ty))
                .int_bits()
                .unwrap_or(64);
            let rb = self
                .typed
                .types
                .get(self.typed.types.shallow_resolve(r_ty))
                .int_bits()
                .unwrap_or(64);
            if rb > lb {
                r_ty
            } else {
                l_ty
            }
        } else {
            dst_ty
        };

        let ol = layout_of(self.typed, op_ty, self.width);
        let mut lv = self.emit_operand(func, lhs, l_ty);
        let mut rv = self.emit_operand(func, rhs, r_ty);

        let ll = layout_of(self.typed, l_ty, self.width);
        let rl = layout_of(self.typed, r_ty, self.width);
        if ll.llvm_ty != ol.llvm_ty && ol.llvm_ty.starts_with('i') && ll.llvm_ty.starts_with('i') {
            let ext = self.fresh_reg();
            let _ = writeln!(
                self.out,
                "  {ext} = zext {} {lv} to {}",
                ll.llvm_ty, ol.llvm_ty
            );
            lv = ext;
        }
        if rl.llvm_ty != ol.llvm_ty && ol.llvm_ty.starts_with('i') && rl.llvm_ty.starts_with('i') {
            let ext = self.fresh_reg();
            let _ = writeln!(
                self.out,
                "  {ext} = zext {} {rv} to {}",
                rl.llvm_ty, ol.llvm_ty
            );
            rv = ext;
        }

        let resolved_op_ty = self.typed.types.get(self.typed.types.shallow_resolve(op_ty));
        let is_float = resolved_op_ty.is_float();
        let is_signed = resolved_op_ty.is_signed_int();

        // Checked 64-bit integer arithmetic when prover did not prove overflow impossible!
        if need_overflow_trap
            && ol.llvm_ty == "i64"
            && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul)
        {
            let intr = match (op, is_signed) {
                (BinOp::Add, false) => "@llvm.uadd.with.overflow.i64",
                (BinOp::Sub, false) => "@llvm.usub.with.overflow.i64",
                (BinOp::Mul, false) => "@llvm.umul.with.overflow.i64",
                (BinOp::Add, true) => "@llvm.sadd.with.overflow.i64",
                (BinOp::Sub, true) => "@llvm.ssub.with.overflow.i64",
                (BinOp::Mul, true) => "@llvm.smul.with.overflow.i64",
                _ => unreachable!(),
            };
            let pair = self.fresh_reg();
            let val = self.fresh_reg();
            let ovf = self.fresh_reg();
            let trap_lbl = self.fresh_label("ovf_trap");
            let ok_lbl = self.fresh_label("ovf_ok");
            let _ = writeln!(self.out, "  {pair} = call {{ i64, i1 }} {intr}(i64 {lv}, i64 {rv})");
            let _ = writeln!(self.out, "  {val} = extractvalue {{ i64, i1 }} {pair}, 0");
            let _ = writeln!(self.out, "  {ovf} = extractvalue {{ i64, i1 }} {pair}, 1");
            let _ = writeln!(
                self.out,
                "  br i1 {ovf}, label %{trap_lbl}, label %{ok_lbl}"
            );
            let _ = writeln!(self.out, "{trap_lbl}:");
            let _ = writeln!(self.out, "  call void @__ferro_trap()");
            let _ = writeln!(self.out, "  unreachable");
            let _ = writeln!(self.out, "{ok_lbl}:");
            return val;
        }

        // Structural equality on 24B `str` `{ ptr, i64, i64 }`
        if *resolved_op_ty == Ty::Str && matches!(op, BinOp::Eq | BinOp::Ne) {
            let al = self.fresh_reg();
            let bl = self.fresh_reg();
            let lcmp = self.fresh_reg();
            let _ = writeln!(
                self.out,
                "  {al} = extractvalue {{ ptr, i64, i64 }} {lv}, 1"
            );
            let _ = writeln!(
                self.out,
                "  {bl} = extractvalue {{ ptr, i64, i64 }} {rv}, 1"
            );
            let pred = if op == BinOp::Eq { "eq" } else { "ne" };
            let _ = writeln!(self.out, "  {lcmp} = icmp {pred} i64 {al}, {bl}");
            return lcmp;
        }

        let r = self.fresh_reg();
        let instr = match (op, is_float, is_signed) {
            (BinOp::Add, true, _) => "fadd",
            (BinOp::Sub, true, _) => "fsub",
            (BinOp::Mul, true, _) => "fmul",
            (BinOp::Div, true, _) => "fdiv",
            (BinOp::Rem, true, _) => "frem",
            (BinOp::Add, false, _) => "add",
            (BinOp::Sub, false, _) => "sub",
            (BinOp::Mul, false, _) => "mul",
            (BinOp::Div, false, true) => "sdiv",
            (BinOp::Div, false, false) => "udiv",
            (BinOp::Rem, false, true) => "srem",
            (BinOp::Rem, false, false) => "urem",
            (BinOp::BitAnd, _, _) | (BinOp::And, _, _) => "and",
            (BinOp::BitOr, _, _) | (BinOp::Or, _, _) => "or",
            (BinOp::BitXor, _, _) => "xor",
            (BinOp::Shl, _, _) => "shl",
            (BinOp::Shr, _, true) => "ashr",
            (BinOp::Shr, _, false) => "lshr",
            (BinOp::Eq, true, _) => "fcmp oeq",
            (BinOp::Ne, true, _) => "fcmp one",
            (BinOp::Lt, true, _) => "fcmp olt",
            (BinOp::Le, true, _) => "fcmp ole",
            (BinOp::Gt, true, _) => "fcmp ogt",
            (BinOp::Ge, true, _) => "fcmp oge",
            (BinOp::Eq, false, _) => "icmp eq",
            (BinOp::Ne, false, _) => "icmp ne",
            (BinOp::Lt, false, true) => "icmp slt",
            (BinOp::Lt, false, false) => "icmp ult",
            (BinOp::Le, false, true) => "icmp sle",
            (BinOp::Le, false, false) => "icmp ule",
            (BinOp::Gt, false, true) => "icmp sgt",
            (BinOp::Gt, false, false) => "icmp ugt",
            (BinOp::Ge, false, true) => "icmp sge",
            (BinOp::Ge, false, false) => "icmp uge",
            (BinOp::Coalesce, _, _) => "or",
        };
        let _ = writeln!(self.out, "  {r} = {instr} {} {lv}, {rv}", ol.llvm_ty);
        r
    }

    fn emit_terminator(&mut self, func: &MirFn, term: &Terminator, ret_llvm: &str) {
        match term {
            Terminator::Goto(target) => {
                let _ = writeln!(self.out, "  br label %bb_{}", target.0);
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
                ..
            } => {
                let c = self.emit_operand(func, cond, TypeTable::BOOL);
                let _ = writeln!(
                    self.out,
                    "  br i1 {c}, label %bb_{}, label %bb_{}",
                    then_bb.0, else_bb.0
                );
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                ..
            } => {
                let dv = self.emit_operand(func, discr, TypeTable::U32);
                let _ = writeln!(
                    self.out,
                    "  switch i32 {dv}, label %bb_{} [",
                    otherwise.0
                );
                for &(val, bb) in targets {
                    let _ = writeln!(self.out, "    i32 {val}, label %bb_{}", bb.0);
                }
                let _ = writeln!(self.out, "  ]");
            }
            Terminator::Return { value, .. } => {
                if ret_llvm == "void" {
                    let _ = writeln!(self.out, "  ret void");
                } else {
                    let v = self.emit_operand(func, value, func.ret_ty);
                    let _ = writeln!(self.out, "  ret {ret_llvm} {v}");
                }
            }
            Terminator::Fail { .. } => {
                let _ = writeln!(self.out, "  call void @__ferro_trap()");
                let _ = writeln!(self.out, "  unreachable");
            }
            Terminator::Unreachable => {
                if ret_llvm == "void" {
                    let _ = writeln!(self.out, "  ret void");
                } else {
                    let _ = writeln!(self.out, "  ret {ret_llvm} {}", zero_value(ret_llvm));
                }
            }
        }
    }

    fn emit_operand(&mut self, func: &MirFn, op: &Operand, expected_ty: TyId) -> String {
        match op {
            Operand::Unit => "0".to_owned(),
            Operand::ConstBool(b) => if *b { "true" } else { "false" }.to_owned(),
            Operand::ConstInt(v, _) => v.to_string(),
            Operand::ConstFloat(v, _) => format!("{v:.17e}"),
            Operand::ConstStr(s) => {
                let (gid, len) = self.str_pool.get(s).cloned().unwrap_or_else(|| {
                    ("@.str.0".to_owned(), 0)
                });
                // Immortal `.rodata` 24B `str`: `{ ptr: @.str.N, len: len, cap: 0 }`!
                let s0 = self.fresh_reg();
                let s1 = self.fresh_reg();
                let s2 = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {s0} = insertvalue {{ ptr, i64, i64 }} poison, ptr {gid}, 0"
                );
                let _ = writeln!(
                    self.out,
                    "  {s1} = insertvalue {{ ptr, i64, i64 }} {s0}, i64 {len}, 1"
                );
                let _ = writeln!(
                    self.out,
                    "  {s2} = insertvalue {{ ptr, i64, i64 }} {s1}, i64 0, 2"
                );
                s2
            }
            Operand::ConstBytes(bytes) => {
                let el = layout_of(self.typed, expected_ty, self.width);
                let mut cur = "poison".to_owned();
                for (i, &b) in bytes.iter().enumerate() {
                    let next = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {next} = insertvalue {} {cur}, i8 {b}, {i}",
                        el.llvm_ty
                    );
                    cur = next;
                }
                cur
            }
            Operand::Copy(place) | Operand::Move(place) => {
                let pty = self.place_ty(func, place);
                let pl = layout_of(self.typed, pty, self.width);
                let addr = self.emit_place_addr(func, place);
                let r = self.fresh_reg();
                let _ = writeln!(
                    self.out,
                    "  {r} = load {}, ptr {addr}, align {}",
                    pl.llvm_ty,
                    pl.align.max(1)
                );
                r
            }
        }
    }

    fn emit_place_addr(&mut self, func: &MirFn, place: &Place) -> String {
        let mut cur_ptr = format!("%loc_{}", place.local.0);
        let mut cur_ty = func.locals[place.local.0 as usize].ty;

        for proj in &place.proj {
            match proj {
                Projection::Field(fidx, _) => {
                    let cl = layout_of(self.typed, cur_ty, self.width);
                    let next_ptr = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {next_ptr} = getelementptr inbounds {}, ptr {cur_ptr}, i32 0, i32 {fidx}",
                        cl.llvm_ty
                    );
                    cur_ptr = next_ptr;
                    let r = self.typed.types.shallow_resolve(cur_ty);
                    if let Ty::Nominal { def, .. } = self.typed.types.get(r) {
                        if let Some(fs) = self.typed.struct_fields.get(def) {
                            if let Some(&(_, fty)) = fs.get(*fidx as usize) {
                                cur_ty = fty;
                            }
                        }
                    }
                }
                Projection::Index(idx_loc) => {
                    let idx_v = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {idx_v} = load i64, ptr %loc_{}, align 8",
                        idx_loc.0
                    );
                    let r = self.typed.types.shallow_resolve(cur_ty);
                    match self.typed.types.get(r).clone() {
                        Ty::Array { elem, .. } => {
                            let cl = layout_of(self.typed, cur_ty, self.width);
                            let ep = self.fresh_reg();
                            let _ = writeln!(
                                self.out,
                                "  {ep} = getelementptr inbounds {}, ptr {cur_ptr}, i64 0, i64 {idx_v}",
                                cl.llvm_ty
                            );
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        Ty::Slice { elem, .. } => {
                            let el = layout_of(self.typed, elem, self.width);
                            let data_ptr = self.fresh_reg();
                            let ep = self.fresh_reg();
                            let _ = writeln!(
                                self.out,
                                "  {data_ptr} = load ptr, ptr {cur_ptr}, align {}",
                                self.width.ptr_bytes()
                            );
                            let idx_used = if self.width == PtrWidth::B32 {
                                let t32 = self.fresh_reg();
                                let _ = writeln!(self.out, "  {t32} = trunc i64 {idx_v} to i32");
                                t32
                            } else {
                                idx_v
                            };
                            let idx_ty = if self.width == PtrWidth::B32 {
                                "i32"
                            } else {
                                "i64"
                            };
                            let _ = writeln!(
                                self.out,
                                "  {ep} = getelementptr inbounds {}, ptr {data_ptr}, {idx_ty} {idx_used}",
                                el.llvm_ty
                            );
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        Ty::Nominal { args, .. } => {
                            let elem = args.first().copied().unwrap_or(TypeTable::U8);
                            let el = layout_of(self.typed, elem, self.width);
                            let data_ptr = self.fresh_reg();
                            let ep = self.fresh_reg();
                            let _ = writeln!(
                                self.out,
                                "  {data_ptr} = load ptr, ptr {cur_ptr}, align 8"
                            );
                            let _ = writeln!(
                                self.out,
                                "  {ep} = getelementptr inbounds {}, ptr {data_ptr}, i64 {idx_v}",
                                el.llvm_ty
                            );
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        _ => {}
                    }
                }
                Projection::Deref => {
                    let p = self.fresh_reg();
                    let _ = writeln!(
                        self.out,
                        "  {p} = load ptr, ptr {cur_ptr}, align {}",
                        self.width.ptr_bytes()
                    );
                    cur_ptr = p;
                }
            }
        }
        cur_ptr
    }

    fn place_ty(&self, func: &MirFn, place: &Place) -> TyId {
        let mut ty = func.locals[place.local.0 as usize].ty;
        for proj in &place.proj {
            let r = self.typed.types.shallow_resolve(ty);
            match (proj, self.typed.types.get(r).clone()) {
                (Projection::Field(idx, _), Ty::Nominal { def, .. }) => {
                    if let Some(fs) = self.typed.struct_fields.get(&def) {
                        if let Some(&(_, fty)) = fs.get(*idx as usize) {
                            ty = fty;
                        }
                    }
                }
                (Projection::Index(_), Ty::Array { elem, .. } | Ty::Slice { elem, .. }) => {
                    ty = elem;
                }
                (Projection::Index(_), Ty::Nominal { args, .. }) => {
                    ty = args.first().copied().unwrap_or(TypeTable::U8);
                }
                _ => {}
            }
        }
        ty
    }

    fn infer_operand_ty(&self, func: &MirFn, op: &Operand) -> TyId {
        match op {
            Operand::Copy(p) | Operand::Move(p) => self.place_ty(func, p),
            Operand::ConstInt(_, ty) | Operand::ConstFloat(_, ty) => *ty,
            Operand::ConstBool(_) => TypeTable::BOOL,
            Operand::ConstStr(_) => TypeTable::STR,
            Operand::ConstBytes(_) => TypeTable::U8,
            Operand::Unit => TypeTable::UNIT,
        }
    }

    fn emit_native_entry_main(&mut self, user_main_ret: TyId) {
        let rl = layout_of(self.typed, user_main_ret, self.width);
        let _ = writeln!(self.out, "define i32 @main(i32 %argc, ptr %argv) #0 {{");
        let _ = writeln!(self.out, "entry:");
        if user_main_ret == TypeTable::UNIT || rl.llvm_ty == "void" {
            let _ = writeln!(self.out, "  call void @ferro_user_main()");
            let _ = writeln!(self.out, "  ret i32 0");
        } else if rl.llvm_ty == "i8" {
            let _ = writeln!(self.out, "  %rc8 = call i8 @ferro_user_main()");
            let _ = writeln!(self.out, "  %rc32 = zext i8 %rc8 to i32");
            let _ = writeln!(self.out, "  ret i32 %rc32");
        } else {
            let _ = writeln!(
                self.out,
                "  %rc = call {} @ferro_user_main()",
                rl.llvm_ty
            );
            let _ = writeln!(self.out, "  %rc32 = trunc {} %rc to i32", rl.llvm_ty);
            let _ = writeln!(self.out, "  ret i32 %rc32");
        }
        let _ = writeln!(self.out, "}}");
        self.emit_attr_groups();
    }

    fn emit_native_test_main(&mut self, tests: &[String]) {
        let _ = writeln!(self.out, "define i32 @main(i32 %argc, ptr %argv) #0 {{");
        let _ = writeln!(self.out, "entry:");
        for t in tests {
            let _ = writeln!(self.out, "  call void @{t}()");
        }
        let _ = writeln!(self.out, "  ret i32 0");
        let _ = writeln!(self.out, "}}");
        self.emit_attr_groups();
    }

    fn emit_attr_groups(&mut self) {
        let feat = self.target.features();
        if feat.is_empty() {
            let _ = writeln!(self.out, "\nattributes #0 = {{ nounwind }}");
        } else {
            let _ = writeln!(
                self.out,
                "\nattributes #0 = {{ nounwind \"target-features\"=\"{feat}\" }}"
            );
        }
        let _ = writeln!(self.out, "attributes #1 = {{ nocallback nofree nosync nounwind speculatable willreturn memory(none) }}");
        let _ = writeln!(self.out, "attributes #2 = {{ cold noreturn nounwind }}");
    }

    fn fresh_reg(&mut self) -> String {
        let id = self.reg_counter;
        self.reg_counter += 1;
        format!("%r{id}")
    }

    fn fresh_label(&mut self, prefix: &str) -> String {
        let id = self.reg_counter;
        self.reg_counter += 1;
        format!("{prefix}_{id}")
    }
}

fn zero_value(llvm_ty: &str) -> &'static str {
    match llvm_ty {
        "i1" => "false",
        "i8" | "i16" | "i32" | "i64" => "0",
        "float" | "double" => "0.0",
        "ptr" => "null",
        _ => "zeroinitializer",
    }
}

fn escape_llvm_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out
}
