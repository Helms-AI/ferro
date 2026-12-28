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
            Self::NativeHost => if cfg!(target_arch = "aarch64") { "apple-m1" } else { "x86-64-v3" },
            Self::Wasm32Freestanding => "generic",
        }
    }

    pub fn features(self) -> &'static str {
        match self {
            Self::NativeHost => "",
            Self::Wasm32Freestanding => "+simd128,+bulk-memory,+mutable-globals,+sign-ext,+nontrapping-fptoint",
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
    needs_hash_rt: bool,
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
            needs_hash_rt: false,
        }
    }

    pub fn emit_module(mut self, mir: &MirModule, test_runner_mode: bool) -> String {
        for f in &mir.functions {
            self.fn_map.insert(f.symbol.clone(), f.symbol.clone());
            if let Some((_, short)) = f.symbol.rsplit_once("__") {
                self.fn_map.entry(short.to_owned()).or_insert_with(|| f.symbol.clone());
            }
            for bb in &f.blocks {
                for stmt in &bb.stmts {
                    self.collect_stmt_strings(stmt);
                    if let MirStmt::Call { callee: MirCallee::Intrinsic(n), .. } = stmt {
                        if n == "hash_blake3" || n == "hash_sha256" {
                            self.needs_hash_rt = true;
                        }
                    }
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
                MirRvalue::Use(op) | MirRvalue::Unary { operand: op, .. } | MirRvalue::Cast { operand: op, .. } => self.collect_op_str(op),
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
            if !(self.target == TargetKind::NativeHost && s.is_empty()) && !self.str_pool.contains_key(s) {
                let id = format!("@.str.{}", self.str_pool.len());
                self.str_pool.insert(s.clone(), (id, s.len()));
            }
        }
    }

    fn emit_header_and_runtime(&mut self) {
        let _ = writeln!(self.out, "target triple = \"{}\"", self.target.triple());
        match self.target {
            TargetKind::Wasm32Freestanding => {
                self.out.push_str(
                    r#"target datalayout = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20"

@__heap_base = external global i8
@__ferro_wasm_bump = internal global i32 0, align 4

declare i32 @llvm.wasm.memory.size.i32(i32 immarg) #1
declare i32 @llvm.wasm.memory.grow.i32(i32 immarg, i32) #1
declare void @llvm.trap() #2
declare double @llvm.sqrt.f64(double) #1
declare i64 @llvm.ctpop.i64(i64) #1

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

define internal noalias ptr @__ferro_alloc_bytes(i64 %bytes) #0 {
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
"#,
                );
                if self.needs_hash_rt {
                    self.out.push_str("declare void @ferro_rt_blake3(ptr, i64, ptr)\ndeclare void @ferro_rt_sha256(ptr, i64, ptr)\n");
                }
            }
            TargetKind::NativeHost => {
                let dl = if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
                    "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-n32:64-S128-Fn32"
                } else if cfg!(target_arch = "aarch64") {
                    "e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128"
                } else {
                    "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
                };
                let _ = writeln!(self.out, "target datalayout = \"{dl}\"");
                self.out.push_str(
                    r#"declare ptr @malloc(i64)
declare ptr @calloc(i64, i64)
declare i32 @memcmp(ptr, ptr, i64)
declare void @llvm.memcpy.p0.p0.i64(ptr noalias nocapture writeonly, ptr noalias nocapture readonly, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr nocapture writeonly, i8, i64, i1 immarg)
declare i64 @clock_gettime_nsec_np(i32)
declare void @abort() #2
declare double @llvm.sqrt.f64(double) #1
declare i64 @llvm.ctpop.i64(i64) #1

declare void @ferro_rt_write_stdout(ptr)
declare void @ferro_rt_str_push_str(ptr, ptr)
declare void @ferro_str_push_bytes(ptr, ptr, i64)
declare void @ferro_str_push_u64(ptr, i64)
declare void @ferro_rt_str_reset_empty(ptr)
declare i1 @ferro_str_eq(ptr, ptr)
declare noalias ptr @ferro_rt_vec_alloc_ptr(i64, i64)
declare noalias ptr @ferro_rt_vec_calloc_ptr(i64, i64)
declare noalias ptr @ferro_rt_vec_grow_ptr(ptr, i64, i64, i64)
declare void @ferro_rt_vec_free_ptr(ptr, i64, i64)
declare void @ferro_rt_vec_with_cap(ptr, i64, i64)
declare void @ferro_rt_vec_filled_zero(ptr, i64, i64)
declare void @ferro_rt_vec_grow(ptr, i64)
declare void @ferro_rt_vec_drop(ptr, i64)
declare void @ferro_rt_str_drop(ptr)
declare void @ferro_rt_bytes_from_str(ptr, ptr)
declare void @ferro_rt_push_f64_shortest(ptr, double)
declare i1 @ferro_rt_parse_f64(ptr, ptr)
declare void @ferro_rt_read_file(ptr, ptr)
declare void @ferro_rt_zstd_decompress(ptr, ptr, i64, i64)
declare i64 @ferro_rt_str_hash_fast(ptr)
declare void @ferro_rt_str_join_into(ptr, ptr, i64, ptr)
declare i1 @ferro_rt_parse_u64(ptr, ptr)
declare void @ferro_rt_sort_u64(ptr, i64)
declare i1 @ferro_rt_bytes_eq(ptr, ptr, i64)
declare i64 @ferro_rt_find_byte(ptr, i64, i64, i64, i8)
declare i64 @ferro_rt_bytes_find(ptr, i64, i64, i64, ptr, i64)
declare void @ferro_rt_hex_encode(ptr, ptr, i64)
declare i1 @ferro_rt_hex_decode(ptr, ptr, ptr)
declare void @ferro_rt_pack_varint(ptr, i64)
declare i64 @ferro_rt_unpack_varint(ptr, i64, ptr)
declare void @ferro_rt_bytes_push_slice(ptr, ptr, i64)
declare i1 @ferro_rt_validate_utf8(ptr, i64)
declare void @ferro_rt_blake3(ptr, i64, ptr)
declare void @ferro_rt_sha256(ptr, i64, ptr)
declare void @ferro_rt_init_args(i32, ptr)
declare i64 @ferro_rt_env_argc()
declare void @ferro_rt_env_arg(ptr, i64)
declare void @ferro_rt_env_var(ptr, ptr)
declare void @ferro_rt_env_cwd(ptr)
declare void @ferro_rt_write_stderr(ptr)
declare i1 @ferro_rt_fs_exists(ptr)
declare i1 @ferro_rt_fs_is_dir(ptr)
declare void @ferro_rt_fs_read_str(ptr, ptr)
declare i1 @ferro_rt_fs_write_str(ptr, ptr)
declare i1 @ferro_rt_fs_mkdir_all(ptr)
declare i1 @ferro_rt_fs_remove(ptr)
declare void @ferro_rt_fs_list_dir(ptr, ptr)
declare i32 @ferro_rt_process_exec_sh(ptr)
declare void @ferro_rt_process_capture_sh(ptr, ptr)
declare void @ferro_rt_str_push_byte(ptr, i8)
declare void @ferro_rt_bytes_to_str(ptr, ptr, i64)

@__ferro_arena_buf = internal global ptr null, align 8
@__ferro_arena_off = internal global i64 0, align 8
@__ferro_arena_mark_stack = internal global [64 x i64] zeroinitializer, align 8
@__ferro_arena_depth = internal global i64 0, align 8

define internal noalias ptr @__ferro_alloc_bytes(i64 %bytes) #0 {
entry:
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
  %nb = call ptr @malloc(i64 33554432)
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

define internal noalias ptr @__ferro_arena_alloc(i64 %bytes) #0 {
entry:
  %buf = load ptr, ptr @__ferro_arena_buf, align 8
  %off0 = load i64, ptr @__ferro_arena_off, align 8
  %off_al = add i64 %off0, 7
  %off = and i64 %off_al, -8
  %next = add i64 %off, %bytes
  %over = icmp ugt i64 %next, 33554432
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

define internal i64 @__ferro_now_ns() #0 {
entry:
  call void asm sideeffect "", "~{memory}"()
  %t = call i64 @clock_gettime_nsec_np(i32 8)
  call void asm sideeffect "", "~{memory}"()
  ret i64 %t
}
"#,
                );
            }
        }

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
            let _ = writeln!(self.out, "{id} = private unnamed_addr constant [{} x i8] c\"{escaped}\\00\", align 1", *len + 1);
        }
        self.out.push('\n');
    }

    fn ir(&mut self, args: std::fmt::Arguments<'_>) {
        let _ = self.out.write_fmt(args);
        self.out.push('\n');
    }

    fn failable_abi(&self, ok_ty: TyId, err_ty: TyId) -> (String, String, String) {
        let ok_l = layout_of(self.typed, ok_ty, self.width);
        let ok_inner = if ok_ty == TypeTable::UNIT || ok_l.size == 0 || ok_l.llvm_ty == "void" || ok_l.llvm_ty == "{}" {
            "i8".to_owned()
        } else {
            ok_l.llvm_ty
        };
        let err_l = layout_of(self.typed, err_ty, self.width);
        let err_inner = if err_l.size == 0 || err_l.llvm_ty == "void" || err_l.llvm_ty == "{}" {
            "i8".to_owned()
        } else {
            err_l.llvm_ty
        };
        (format!("{{ i1, {ok_inner}, {err_inner} }}"), ok_inner, err_inner)
    }

    fn emit_function(&mut self, func: &MirFn) {
        self.reg_counter = 0;
        let ret_layout = layout_of(self.typed, func.ret_ty, self.width);
        let ret_llvm = if let Some(err_ty) = func.fail_ty {
            self.failable_abi(func.ret_ty, err_ty).0
        } else if func.ret_ty == TypeTable::UNIT {
            "void".to_owned()
        } else {
            ret_layout.llvm_ty.clone()
        };
        let is_wasm_export = self.target == TargetKind::Wasm32Freestanding && func.is_export;

        let mut param_sig_parts = Vec::new();
        let mut wasm_slice_params: HashMap<u32, (String, String)> = HashMap::new();
        for i in 0..func.param_count {
            let loc = &func.locals[i];
            let is_slice = matches!(self.typed.types.get(self.typed.types.shallow_resolve(loc.ty)), Ty::Slice { .. });
            if is_wasm_export && is_slice {
                let (p_ptr, p_len) = (format!("%arg{i}_ptr"), format!("%arg{i}_len"));
                param_sig_parts.push(format!("ptr {p_ptr}"));
                param_sig_parts.push(format!("i32 {p_len}"));
                wasm_slice_params.insert(loc.id.0, (p_ptr, p_len));
            } else if loc.is_mut_ref && !is_slice {
                param_sig_parts.push(format!("ptr %arg{i}"));
            } else {
                param_sig_parts.push(format!("{} %arg{i}", layout_of(self.typed, loc.ty, self.width).llvm_ty));
            }
        }

        let is_bench_step = func.symbol.ends_with("__run") || func.symbol.contains("__row_");
        let linkage = if func.is_export || func.symbol == "ferro_user_main" || func.is_test { "" } else { "internal fastcc " };
        let fn_attr = if is_bench_step {
            "noinline #0"
        } else if linkage.starts_with("internal") && func.blocks.len() <= 24 {
            "inlinehint #0"
        } else {
            "#0"
        };
        self.ir(format_args!(
            "define {linkage}{ret_llvm} @{}({}) {fn_attr} {{\nentry_alloca:\n  %scratch_s0 = alloca {{ ptr, i64, i64 }}, align 8\n  %scratch_s1 = alloca {{ ptr, i64, i64 }}, align 8\n  %scratch_i64 = alloca i64, align 8\n  %scratch_enum = alloca [128 x i8], align 8",
            func.symbol,
            param_sig_parts.join(", ")
        ));
        if is_bench_step {
            self.ir(format_args!("  call void asm sideeffect \"\", \"\"()"));
        }

        for loc in &func.locals {
            let is_slice = matches!(self.typed.types.get(self.typed.types.shallow_resolve(loc.ty)), Ty::Slice { .. });
            if loc.is_mut_ref && !is_slice {
                self.ir(format_args!("  %loc_{} = alloca ptr, align {}", loc.id.0, self.width.ptr_bytes()));
                continue;
            }
            let ll = layout_of(self.typed, loc.ty, self.width);
            if ll.size > 0 && ll.llvm_ty != "void" && ll.llvm_ty != "{}" {
                self.ir(format_args!("  %loc_{} = alloca {}, align {}", loc.id.0, ll.llvm_ty, ll.align.max(1)));
                if !loc.is_param && self.target == TargetKind::NativeHost && ll.llvm_ty == "{ ptr, i64, i64 }" {
                    self.ir(format_args!("  store {{ ptr, i64, i64 }} zeroinitializer, ptr %loc_{}, align 8", loc.id.0));
                }
            }
        }

        for i in 0..func.param_count {
            let loc = &func.locals[i];
            let is_slice = matches!(self.typed.types.get(self.typed.types.shallow_resolve(loc.ty)), Ty::Slice { .. });
            let ll = layout_of(self.typed, loc.ty, self.width);
            if let Some((p_ptr, p_len)) = wasm_slice_params.get(&loc.id.0) {
                let (s0, s1) = (self.fresh_reg(), self.fresh_reg());
                self.ir(format_args!(
                    "  {s0} = insertvalue {{ ptr, i32 }} poison, ptr {p_ptr}, 0\n  {s1} = insertvalue {{ ptr, i32 }} {s0}, i32 {p_len}, 1\n  store {{ ptr, i32 }} {s1}, ptr %loc_{}, align 4",
                    loc.id.0
                ));
            } else if loc.is_mut_ref && !is_slice {
                self.ir(format_args!("  store ptr %arg{i}, ptr %loc_{}, align {}", loc.id.0, self.width.ptr_bytes()));
            } else if ll.size > 0 && ll.llvm_ty != "void" && ll.llvm_ty != "{}" {
                self.ir(format_args!("  store {} %arg{i}, ptr %loc_{}, align {}", ll.llvm_ty, loc.id.0, ll.align.max(1)));
            }
        }

        if !func.blocks.is_empty() {
            self.ir(format_args!("  br label %bb_0"));
        } else if ret_llvm == "void" {
            self.ir(format_args!("  ret void"));
        }

        for bb in &func.blocks {
            self.ir(format_args!("bb_{}:", bb.id.0));
            for stmt in &bb.stmts {
                self.emit_stmt(func, stmt);
            }
            self.emit_terminator(func, &bb.term, &ret_llvm);
        }
        self.ir(format_args!("}}\n"));
    }

    fn emit_stmt(&mut self, func: &MirFn, stmt: &MirStmt) {
        match stmt {
            MirStmt::Assign { dst, rvalue, .. } => {
                let dst_ty = self.place_ty(func, dst);
                let dl = layout_of(self.typed, dst_ty, self.width);
                if dl.size == 0 || dl.llvm_ty == "void" || dl.llvm_ty == "{}" {
                    return;
                }
                let (val_reg, dst_ptr) = (self.emit_rvalue(func, rvalue, dst_ty), self.emit_place_addr(func, dst));
                self.ir(format_args!("  store {} {val_reg}, ptr {dst_ptr}, align {}", dl.llvm_ty, dl.align.max(1)));
            }
            MirStmt::BoundsCheck { index, len, proven_safe, .. } => {
                if *proven_safe {
                    return;
                }
                let (idx_v, len_v) = (self.emit_operand(func, index, TypeTable::U64), self.emit_operand(func, len, TypeTable::U64));
                let (oob, trap_lbl, ok_lbl) = (self.fresh_reg(), self.fresh_label("oob_trap"), self.fresh_label("oob_ok"));
                self.ir(format_args!(
                    "  {oob} = icmp uge i64 {idx_v}, {len_v}\n  br i1 {oob}, label %{trap_lbl}, label %{ok_lbl}\n{trap_lbl}:\n  call void @__ferro_trap()\n  unreachable\n{ok_lbl}:"
                ));
            }
            MirStmt::ArenaEnter { .. } if self.target == TargetKind::NativeHost => self.ir(format_args!("  call void @__ferro_arena_enter()")),
            MirStmt::ArenaLeave { .. } if self.target == TargetKind::NativeHost => self.ir(format_args!("  call void @__ferro_arena_leave()")),
            MirStmt::Assert { cond, .. } => {
                let c = self.emit_operand(func, cond, TypeTable::BOOL);
                let (fail_lbl, ok_lbl) = (self.fresh_label("assert_fail"), self.fresh_label("assert_ok"));
                self.ir(format_args!("  br i1 {c}, label %{ok_lbl}, label %{fail_lbl}\n{fail_lbl}:\n  call void @__ferro_trap()\n  unreachable\n{ok_lbl}:"));
            }
            MirStmt::Call { dst, failable, callee, args, .. } => {
                self.emit_call_stmt(func, dst.as_ref(), *failable, callee, args);
            }
            _ => {}
        }
    }

    fn operand_as_str_ptr(&mut self, func: &MirFn, op: &Operand, slot_idx: u8) -> String {
        match op {
            Operand::MutAddr(p) | Operand::Copy(p) | Operand::Move(p) => self.emit_place_addr(func, p),
            _ => {
                let sv = self.emit_operand(func, op, TypeTable::STR);
                let slot = if slot_idx == 0 { "%scratch_s0" } else { "%scratch_s1" };
                self.ir(format_args!("  store {{ ptr, i64, i64 }} {sv}, ptr {slot}, align 8"));
                slot.to_owned()
            }
        }
    }

    fn extract_slice_ptr_len64(&mut self, func: &MirFn, op: &Operand) -> (String, String) {
        let sty = self.infer_operand_ty(func, op);
        let sl = layout_of(self.typed, sty, self.width);
        let sv = self.emit_operand(func, op, sty);
        let (p_reg, l_raw) = (self.fresh_reg(), self.fresh_reg());
        self.ir(format_args!("  {p_reg} = extractvalue {} {sv}, 0\n  {l_raw} = extractvalue {} {sv}, 1", sl.llvm_ty, sl.llvm_ty));
        if self.width == PtrWidth::B32 {
            let l64 = self.fresh_reg();
            self.ir(format_args!("  {l64} = zext i32 {l_raw} to i64"));
            (p_reg, l64)
        } else {
            (p_reg, l_raw)
        }
    }

    fn vec_elem_ty(&self, vec_ty: TyId) -> TyId {
        match self.typed.types.get(self.typed.types.shallow_resolve(vec_ty)) {
            Ty::Nominal { name, args, .. } if name == "Vec" && !args.is_empty() => args[0],
            _ => TypeTable::U8,
        }
    }

    fn emit_call_stmt(
        &mut self,
        func: &MirFn,
        dst: Option<&Place>,
        failable: Option<(LocalId, LocalId)>,
        callee: &MirCallee,
        args: &[Operand],
    ) {
        match callee {
            MirCallee::Intrinsic(name) => {
                match name.as_str() {
                    "perf_now_ns" => {
                        if let Some(d) = dst {
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @__ferro_now_ns()\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "stdio_write_out" if !args.is_empty() && self.target == TargetKind::NativeHost => {
                        let sp = self.operand_as_str_ptr(func, &args[0], 0);
                        self.ir(format_args!("  call void @ferro_rt_write_stdout(ptr {sp})"));
                    }
                    "stdio_write_err" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let sp = self.operand_as_str_ptr(func, &args[0], 0);
                        self.ir(format_args!("  call void @ferro_rt_write_stderr(ptr {sp})"));
                    }
                    "env_argc" if args.is_empty() && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @ferro_rt_env_argc()\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "env_arg" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let idx = self.emit_operand(func, &args[0], TypeTable::U64);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_env_arg(ptr {dp}, i64 {idx})"));
                        }
                    }
                    "env_var" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let np = self.operand_as_str_ptr(func, &args[0], 0);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_env_var(ptr {dp}, ptr {np})"));
                        }
                    }
                    "env_cwd" if args.is_empty() && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_env_cwd(ptr {dp})"));
                        }
                    }
                    "fs_exists" | "fs_is_dir" | "fs_mkdir_all" | "fs_remove" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let pp = self.operand_as_str_ptr(func, &args[0], 0);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            let fn_sym = match name.as_str() {
                                "fs_exists" => "@ferro_rt_fs_exists",
                                "fs_is_dir" => "@ferro_rt_fs_is_dir",
                                "fs_mkdir_all" => "@ferro_rt_fs_mkdir_all",
                                _ => "@ferro_rt_fs_remove",
                            };
                            self.ir(format_args!("  {r} = call i1 {fn_sym}(ptr {pp})\n  store i1 {r}, ptr {dp}, align 1"));
                        }
                    }
                    "fs_read_str" | "fs_list_dir" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let pp = self.operand_as_str_ptr(func, &args[0], 0);
                            let dp = self.emit_place_addr(func, d);
                            let fn_sym = if name == "fs_read_str" { "@ferro_rt_fs_read_str" } else { "@ferro_rt_fs_list_dir" };
                            self.ir(format_args!("  call void {fn_sym}(ptr {dp}, ptr {pp})"));
                        }
                    }
                    "fs_write_str" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let pp = self.operand_as_str_ptr(func, &args[0], 0);
                            let cp = self.operand_as_str_ptr(func, &args[1], 1);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i1 @ferro_rt_fs_write_str(ptr {pp}, ptr {cp})\n  store i1 {r}, ptr {dp}, align 1"));
                        }
                    }
                    "process_exec_sh" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let cp = self.operand_as_str_ptr(func, &args[0], 0);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i32 @ferro_rt_process_exec_sh(ptr {cp})\n  store i32 {r}, ptr {dp}, align 4"));
                        }
                    }
                    "process_capture_sh" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let cp = self.operand_as_str_ptr(func, &args[0], 0);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_process_capture_sh(ptr {dp}, ptr {cp})"));
                        }
                    }
                    "str_push_byte" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let dp = self.operand_as_str_ptr(func, &args[0], 0);
                        let bv = self.emit_operand(func, &args[1], TypeTable::U8);
                        self.ir(format_args!("  call void @ferro_rt_str_push_byte(ptr {dp}, i8 {bv})"));
                    }
                    "bytes_to_str" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (bp, bl) = self.extract_slice_ptr_len64(func, &args[0]);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_bytes_to_str(ptr {dp}, ptr {bp}, i64 {bl})"));
                        }
                    }
                    "str_push_str" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let dp = self.operand_as_str_ptr(func, &args[0], 0);
                        if let Operand::ConstStr(s) = &args[1] {
                            let (gid, len) = self.str_pool.get(s).cloned().unwrap_or_else(|| ("@.str.0".to_owned(), 0));
                            let (cp, cv, lp, lv, nl, hp, fit, ok, p, dst_p, fl, sl, dl_lbl) = (
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.fresh_label("sp_fast"), self.fresh_label("sp_slow"), self.fresh_label("sp_done"),
                            );
                            self.ir(format_args!(
                                "  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 2\n  {cv} = load i64, ptr {cp}, align 8\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 1\n  {lv} = load i64, ptr {lp}, align 8\n  {nl} = add i64 {lv}, {len}\n  {hp} = icmp sgt i64 {cv}, 0\n  {fit} = icmp ule i64 {nl}, {cv}\n  {ok} = and i1 {hp}, {fit}\n  br i1 {ok}, label %{fl}, label %{sl}\n{fl}:\n  {p} = load ptr, ptr {dp}, align 8\n  {dst_p} = getelementptr inbounds i8, ptr {p}, i64 {lv}\n  call void @llvm.memcpy.p0.p0.i64(ptr align 1 {dst_p}, ptr align 1 {gid}, i64 {len}, i1 false)\n  store i64 {nl}, ptr {lp}, align 8\n  br label %{dl_lbl}\n{sl}:\n  call void @ferro_str_push_bytes(ptr {dp}, ptr {gid}, i64 {len})\n  br label %{dl_lbl}\n{dl_lbl}:"
                            ));
                        } else {
                            let rp = self.operand_as_str_ptr(func, &args[1], 1);
                            self.ir(format_args!("  call void @ferro_rt_str_push_str(ptr {dp}, ptr {rp})"));
                        }
                    }
                    "str_push_u64" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let dp = self.operand_as_str_ptr(func, &args[0], 0);
                        let num_ty = self.infer_operand_ty(func, &args[1]);
                        let mut nv = self.emit_operand(func, &args[1], num_ty);
                        let nl = layout_of(self.typed, num_ty, self.width);
                        if nl.llvm_ty != "i64" && nl.llvm_ty.starts_with('i') {
                            let ext = self.fresh_reg();
                            self.ir(format_args!("  {ext} = zext {} {nv} to i64", nl.llvm_ty));
                            nv = ext;
                        }
                        self.ir(format_args!("  call void @ferro_str_push_u64(ptr {dp}, i64 {nv})"));
                    }
                    "str_clear" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let dp = self.operand_as_str_ptr(func, &args[0], 0);
                        let (cp, cv, hp, lp, fl, sl, dl_lbl) = (
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            self.fresh_label("sc_fast"), self.fresh_label("sc_slow"), self.fresh_label("sc_done"),
                        );
                        self.ir(format_args!(
                            "  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 2\n  {cv} = load i64, ptr {cp}, align 8\n  {hp} = icmp sgt i64 {cv}, 0\n  br i1 {hp}, label %{fl}, label %{sl}\n{fl}:\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 1\n  store i64 0, ptr {lp}, align 8\n  br label %{dl_lbl}\n{sl}:\n  store {{ ptr, i64, i64 }} {{ ptr null, i64 0, i64 -9223372036854775808 }}, ptr {dp}, align 8\n  br label %{dl_lbl}\n{dl_lbl}:"
                        ));
                    }
                    "str_byte" if args.len() == 2 => {
                        if let Some(d) = dst {
                            let sp = self.operand_as_str_ptr(func, &args[0], 0);
                            let idx = self.emit_operand(func, &args[1], TypeTable::U64);
                            let (wp, w2, tb, isso, hp, bp, ep, ch, dp) = (
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.emit_place_addr(func, d),
                            );
                            self.ir(format_args!(
                                "  {wp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {sp}, i32 0, i32 2\n  {w2} = load i64, ptr {wp}, align 8\n  {tb} = lshr i64 {w2}, 56\n  {isso} = icmp uge i64 {tb}, 128\n  {hp} = load ptr, ptr {sp}, align 8\n  {bp} = select i1 {isso}, ptr {sp}, ptr {hp}\n  {ep} = getelementptr inbounds i8, ptr {bp}, i64 {idx}\n  {ch} = load i8, ptr {ep}, align 1\n  store i8 {ch}, ptr {dp}, align 1"
                            ));
                        }
                    }
                    "vec_new" => {
                        if let Some(d) = dst {
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  store {{ ptr, i64, i64 }} zeroinitializer, ptr {dp}, align 8"));
                        }
                    }
                    "vec_with_cap" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let el = layout_of(self.typed, self.vec_elem_ty(self.place_ty(func, d)), self.width);
                            let cap_v = self.emit_operand(func, &args[0], TypeTable::U64);
                            let dp = self.emit_place_addr(func, d);
                            let (op, lp, cp, old_p, old_c, ok_reuse, can_r, reuse_l, alloc_l, done_l, np) = (
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.fresh_reg(), self.fresh_reg(), self.fresh_label("vwc_reuse"), self.fresh_label("vwc_alloc"), self.fresh_label("vwc_done"), self.fresh_reg(),
                            );
                            let es = el.size.max(1);
                            self.ir(format_args!(
                                "  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 1\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 2\n  {old_p} = load ptr, ptr {dp}, align 8\n  {old_c} = load i64, ptr {cp}, align 8\n  {op} = icmp sgt i64 {old_c}, 0\n  {ok_reuse} = icmp uge i64 {old_c}, {cap_v}\n  {can_r} = and i1 {op}, {ok_reuse}\n  br i1 {can_r}, label %{reuse_l}, label %{alloc_l}\n{reuse_l}:\n  store i64 0, ptr {lp}, align 8\n  br label %{done_l}\n{alloc_l}:\n  call void @ferro_rt_vec_free_ptr(ptr {old_p}, i64 {es}, i64 {old_c})\n  {np} = call noalias ptr @ferro_rt_vec_alloc_ptr(i64 {es}, i64 {cap_v})\n  store ptr {np}, ptr {dp}, align 8\n  store i64 0, ptr {lp}, align 8\n  store i64 {cap_v}, ptr {cp}, align 8\n  br label %{done_l}\n{done_l}:"
                            ));
                        }
                    }
                    "vec_filled" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let elem_ty = self.vec_elem_ty(self.place_ty(func, d));
                            let el = layout_of(self.typed, elem_ty, self.width);
                            let n_v = self.emit_operand(func, &args[0], TypeTable::U64);
                            let dp = self.emit_place_addr(func, d);
                            let es = el.size.max(1);
                            if matches!(args[1], Operand::ConstInt(0, _) | Operand::ConstBool(false)) {
                                let (np, lp, cp) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                                self.ir(format_args!(
                                    "  {np} = call noalias ptr @ferro_rt_vec_calloc_ptr(i64 {es}, i64 {n_v})\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 1\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 2\n  store ptr {np}, ptr {dp}, align 8\n  store i64 {n_v}, ptr {lp}, align 8\n  store i64 {n_v}, ptr {cp}, align 8"
                                ));
                            } else {
                                let fill_v = self.emit_operand(func, &args[1], elem_ty);
                                let (np, lp, cp, hdr, body, exit, ci, cmp, ep, ni) = (
                                    self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                    self.fresh_label("vf_hdr"), self.fresh_label("vf_body"), self.fresh_label("vf_exit"),
                                    self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                );
                                self.ir(format_args!(
                                    "  {np} = call noalias ptr @ferro_rt_vec_alloc_ptr(i64 {es}, i64 {n_v})\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 1\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {dp}, i32 0, i32 2\n  store ptr {np}, ptr {dp}, align 8\n  store i64 {n_v}, ptr {lp}, align 8\n  store i64 {n_v}, ptr {cp}, align 8\n  store i64 0, ptr %scratch_i64, align 8\n  br label %{hdr}\n{hdr}:\n  {ci} = load i64, ptr %scratch_i64, align 8\n  {cmp} = icmp ult i64 {ci}, {n_v}\n  br i1 {cmp}, label %{body}, label %{exit}\n{body}:\n  {ep} = getelementptr inbounds {}, ptr {np}, i64 {ci}\n  store {} {fill_v}, ptr {ep}, align {}\n  {ni} = add i64 {ci}, 1\n  store i64 {ni}, ptr %scratch_i64, align 8\n  br label %{hdr}\n{exit}:",
                                    el.llvm_ty, el.llvm_ty, el.align.max(1)
                                ));
                            }
                        }
                    }
                    "vec_push" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let vty = self.infer_operand_ty(func, &args[0]);
                        let elem_ty = self.vec_elem_ty(vty);
                        let el = layout_of(self.typed, elem_ty, self.width);
                        let ev = self.emit_operand(func, &args[1], elem_ty);
                        if el.llvm_ty == "{ ptr, i64, i64 }" {
                            if let Operand::Move(src_p) | Operand::Copy(src_p) = &args[1] {
                                let sp = self.emit_place_addr(func, src_p);
                                self.ir(format_args!("  store {{ ptr, i64, i64 }} zeroinitializer, ptr {sp}, align 8"));
                            }
                        }
                        let vp = self.emit_operand(func, &args[0], vty);
                        let (lp, cp, old_p, len_v, cap_v, full, grow_l, push_l, q4, x4, x2, nc0, lt64, ncap, new_p, data_p, slot, nlen) = (
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            self.fresh_label("vgrow"), self.fresh_label("vpush"),
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                        );
                        let es = el.size.max(1);
                        self.ir(format_args!(
                            "  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 1\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 2\n  {old_p} = load ptr, ptr {vp}, align 8\n  {len_v} = load i64, ptr {lp}, align 8\n  {cap_v} = load i64, ptr {cp}, align 8\n  {full} = icmp eq i64 {len_v}, {cap_v}\n  br i1 {full}, label %{grow_l}, label %{push_l}\n{grow_l}:\n  {q4} = icmp ult i64 {cap_v}, 2097152\n  {x4} = shl i64 {cap_v}, 2\n  {x2} = shl i64 {cap_v}, 1\n  {nc0} = select i1 {q4}, i64 {x4}, i64 {x2}\n  {lt64} = icmp ult i64 {nc0}, 256\n  {ncap} = select i1 {lt64}, i64 256, i64 {nc0}\n  {new_p} = call noalias ptr @ferro_rt_vec_grow_ptr(ptr {old_p}, i64 {es}, i64 {cap_v}, i64 {ncap})\n  store ptr {new_p}, ptr {vp}, align 8\n  store i64 {ncap}, ptr {cp}, align 8\n  br label %{push_l}\n{push_l}:\n  {data_p} = load ptr, ptr {vp}, align 8\n  {slot} = getelementptr inbounds {}, ptr {data_p}, i64 {len_v}\n  store {} {ev}, ptr {slot}, align {}\n  {nlen} = add i64 {len_v}, 1\n  store i64 {nlen}, ptr {lp}, align 8",
                            el.llvm_ty, el.llvm_ty, el.align.max(1)
                        ));
                    }
                    "vec_pop" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let vty = self.infer_operand_ty(func, &args[0]);
                            let elem_ty = self.vec_elem_ty(vty);
                            let el = layout_of(self.typed, elem_ty, self.width);
                            let ol = layout_of(self.typed, self.place_ty(func, d), self.width);
                            let vp = self.emit_operand(func, &args[0], vty);
                            let dp = self.emit_place_addr(func, d);
                            let (lp, len_v, emp, none_l, some_l, done_l, nlen, data_p, slot, val, s0, s1) = (
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                                self.fresh_label("pnone"), self.fresh_label("psome"), self.fresh_label("pdone"),
                                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            );
                            self.ir(format_args!(
                                "  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 1\n  {len_v} = load i64, ptr {lp}, align 8\n  {emp} = icmp eq i64 {len_v}, 0\n  br i1 {emp}, label %{none_l}, label %{some_l}\n{none_l}:\n  store {} zeroinitializer, ptr {dp}, align {}\n  br label %{done_l}\n{some_l}:\n  {nlen} = sub i64 {len_v}, 1\n  store i64 {nlen}, ptr {lp}, align 8\n  {data_p} = load ptr, ptr {vp}, align 8\n  {slot} = getelementptr inbounds {}, ptr {data_p}, i64 {nlen}\n  {val} = load {}, ptr {slot}, align {}\n  {s0} = insertvalue {} zeroinitializer, i8 1, 0\n  {s1} = insertvalue {} {s0}, {} {val}, 1\n  store {} {s1}, ptr {dp}, align {}\n  br label %{done_l}\n{done_l}:",
                                ol.llvm_ty, ol.align.max(1), el.llvm_ty, el.llvm_ty, el.align.max(1), ol.llvm_ty, ol.llvm_ty, el.llvm_ty, ol.llvm_ty, ol.align.max(1)
                            ));
                        }
                    }
                    "vec_sort_u64" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let vty = self.infer_operand_ty(func, &args[0]);
                        let vp = self.emit_operand(func, &args[0], vty);
                        let (dp_data, lp, len_v) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!(
                            "  {dp_data} = load ptr, ptr {vp}, align 8\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 1\n  {len_v} = load i64, ptr {lp}, align 8\n  call void @ferro_rt_sort_u64(ptr {dp_data}, i64 {len_v})"
                        ));
                    }
                    "slice_sort_u64" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                        self.ir(format_args!("  call void @ferro_rt_sort_u64(ptr {p}, i64 {l})"));
                    }
                    "str_hash_fast" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let sp = self.operand_as_str_ptr(func, &args[0], 0);
                            let (h, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {h} = call i64 @ferro_rt_str_hash_fast(ptr {sp})\n  store i64 {h}, ptr {dp}, align 8"));
                        }
                    }
                    "text_join_into" if args.len() == 3 && self.target == TargetKind::NativeHost => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let (pp, pl) = self.extract_slice_ptr_len64(func, &args[1]);
                        let sp = self.operand_as_str_ptr(func, &args[2], 0);
                        self.ir(format_args!("  call void @ferro_rt_str_join_into(ptr {bp}, ptr {pp}, i64 {pl}, ptr {sp})"));
                    }
                    "vec_view_of" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let vty = self.infer_operand_ty(func, &args[0]);
                            let vp = self.emit_operand(func, &args[0], vty);
                            let dp = self.emit_place_addr(func, d);
                            let (data_p, lp, len_v, s0, s1) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                            self.ir(format_args!(
                                "  {data_p} = load ptr, ptr {vp}, align 8\n  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 1\n  {len_v} = load i64, ptr {lp}, align 8\n  {s0} = insertvalue {{ ptr, i64 }} poison, ptr {data_p}, 0\n  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {len_v}, 1\n  store {{ ptr, i64 }} {s1}, ptr {dp}, align 8"
                            ));
                        }
                    }
                    "bytes_byte" if args.len() == 2 => {
                        if let Some(d) = dst {
                            let bty = self.infer_operand_ty(func, &args[0]);
                            let bp = self.emit_operand(func, &args[0], bty);
                            let idx = self.emit_operand(func, &args[1], TypeTable::U64);
                            let (data_p, ep, ch, dp) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!(
                                "  {data_p} = load ptr, ptr {bp}, align 8\n  {ep} = getelementptr inbounds i8, ptr {data_p}, i64 {idx}\n  {ch} = load i8, ptr {ep}, align 1\n  store i8 {ch}, ptr {dp}, align 1"
                            ));
                        }
                    }
                    "bytes_truncate" if args.len() == 2 => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let nl = self.emit_operand(func, &args[1], TypeTable::U64);
                        let (lp, cur, lt, mn) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!(
                            "  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {bp}, i32 0, i32 1\n  {cur} = load i64, ptr {lp}, align 8\n  {lt} = icmp ult i64 {nl}, {cur}\n  {mn} = select i1 {lt}, i64 {nl}, i64 {cur}\n  store i64 {mn}, ptr {lp}, align 8"
                        ));
                    }
                    "bytes_reserve" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let ext = self.emit_operand(func, &args[1], TypeTable::U64);
                        let (lp, cp, cl, cc, need, gt, gl, dl_l, op, x2, lt2, mx, np) = (
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            self.fresh_label("bres_g"), self.fresh_label("bres_d"),
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                        );
                        self.ir(format_args!(
                            "  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {bp}, i32 0, i32 1\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {bp}, i32 0, i32 2\n  {cl} = load i64, ptr {lp}, align 8\n  {cc} = load i64, ptr {cp}, align 8\n  {need} = add i64 {cl}, {ext}\n  {gt} = icmp ugt i64 {need}, {cc}\n  br i1 {gt}, label %{gl}, label %{dl_l}\n{gl}:\n  {op} = load ptr, ptr {bp}, align 8\n  {x2} = shl i64 {cc}, 1\n  {lt2} = icmp ult i64 {x2}, {need}\n  {mx} = select i1 {lt2}, i64 {need}, i64 {x2}\n  {np} = call noalias ptr @ferro_rt_vec_grow_ptr(ptr {op}, i64 1, i64 {cc}, i64 {mx})\n  store ptr {np}, ptr {bp}, align 8\n  store i64 {mx}, ptr {cp}, align 8\n  br label %{dl_l}\n{dl_l}:"
                        ));
                    }
                    "bytes_push_bytes" if (args.len() == 2 || args.len() == 4) && self.target == TargetKind::NativeHost => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let (sp0, sl0) = self.extract_slice_ptr_len64(func, &args[1]);
                        let (src_p, n_v) = if args.len() == 4 {
                            let off_v = self.emit_operand(func, &args[2], TypeTable::U64);
                            let len_v = self.emit_operand(func, &args[3], TypeTable::U64);
                            let (end_v, oob, trap_l, ok_l, sp_off) = (
                                self.fresh_reg(), self.fresh_reg(), self.fresh_label("bpb_trap"), self.fresh_label("bpb_ok"), self.fresh_reg(),
                            );
                            self.ir(format_args!(
                                "  {end_v} = add i64 {off_v}, {len_v}\n  {oob} = icmp ugt i64 {end_v}, {sl0}\n  br i1 {oob}, label %{trap_l}, label %{ok_l}\n{trap_l}:\n  call void @__ferro_trap()\n  unreachable\n{ok_l}:\n  {sp_off} = getelementptr inbounds i8, ptr {sp0}, i64 {off_v}"
                            ));
                            (sp_off, len_v)
                        } else {
                            (sp0, sl0)
                        };
                        self.ir(format_args!("  call void @ferro_rt_bytes_push_slice(ptr {bp}, ptr {src_p}, i64 {n_v})"));
                    }
                    "vec_clear" if args.len() == 1 => {
                        let vty = self.infer_operand_ty(func, &args[0]);
                        let vp = self.emit_operand(func, &args[0], vty);
                        let lp = self.fresh_reg();
                        self.ir(format_args!("  {lp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {vp}, i32 0, i32 1\n  store i64 0, ptr {lp}, align 8"));
                    }
                    "bytes_eq" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (ap, al) = self.extract_slice_ptr_len64(func, &args[0]);
                            let (bp, bl) = self.extract_slice_ptr_len64(func, &args[1]);
                            let dp = self.emit_place_addr(func, d);
                            let (leq, cmp_l, ne_l, done_l, meq) = (
                                self.fresh_reg(), self.fresh_label("beq_cmp"), self.fresh_label("beq_ne"), self.fresh_label("beq_done"),
                                self.fresh_reg(),
                            );
                            self.ir(format_args!(
                                "  {leq} = icmp eq i64 {al}, {bl}\n  br i1 {leq}, label %{cmp_l}, label %{ne_l}\n{cmp_l}:\n  {meq} = call i1 @ferro_rt_bytes_eq(ptr {ap}, ptr {bp}, i64 {al})\n  store i1 {meq}, ptr {dp}, align 1\n  br label %{done_l}\n{ne_l}:\n  store i1 false, ptr {dp}, align 1\n  br label %{done_l}\n{done_l}:"
                            ));
                        }
                    }
                    "bytes_from_str" | "bytes_read_file" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let sp = self.operand_as_str_ptr(func, &args[0], 0);
                            let dp = self.emit_place_addr(func, d);
                            let fn_sym = if name == "bytes_read_file" { "@ferro_rt_read_file" } else { "@ferro_rt_bytes_from_str" };
                            self.ir(format_args!("  call void {fn_sym}(ptr {dp}, ptr {sp})"));
                        }
                    }
                    "text_push_f64_shortest" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let sp = self.operand_as_str_ptr(func, &args[0], 0);
                        let xv = self.emit_operand(func, &args[1], TypeTable::F64);
                        self.ir(format_args!("  call void @ferro_rt_push_f64_shortest(ptr {sp}, double {xv})"));
                    }
                    "num_parse_f64" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let sp = self.operand_as_str_ptr(func, &args[0], 0);
                        let out_p = match dst {
                            Some(d) => self.emit_place_addr(func, d),
                            None => "%scratch_i64".to_owned(),
                        };
                        let (ok, fl) = (self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!("  {ok} = call i1 @ferro_rt_parse_f64(ptr {sp}, ptr {out_p})\n  {fl} = xor i1 {ok}, true"));
                        if let Some((flag_loc, _)) = failable {
                            self.ir(format_args!("  store i1 {fl}, ptr %loc_{}, align 1", flag_loc.0));
                        }
                    }
                    "compress_zstd_decompress" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (cp, cl) = self.extract_slice_ptr_len64(func, &args[0]);
                            let mx = self.emit_operand(func, &args[1], TypeTable::U64);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_zstd_decompress(ptr {dp}, ptr {cp}, i64 {cl}, i64 {mx})"));
                        }
                    }
                    "bytes_load_u64_le" if args.len() == 2 => {
                        if let Some(d) = dst {
                            let (p, _) = self.extract_slice_ptr_len64(func, &args[0]);
                            let off = self.emit_operand(func, &args[1], TypeTable::U64);
                            let (ep, w, dp) = (self.fresh_reg(), self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!(
                                "  {ep} = getelementptr inbounds i8, ptr {p}, i64 {off}\n  {w} = load i64, ptr {ep}, align 1\n  store i64 {w}, ptr {dp}, align 8"
                            ));
                        }
                    }
                    "bytes_find_byte" if args.len() == 4 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                            let fr = self.emit_operand(func, &args[1], TypeTable::U64);
                            let to = self.emit_operand(func, &args[2], TypeTable::U64);
                            let b = self.emit_operand(func, &args[3], TypeTable::U8);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @ferro_rt_find_byte(ptr {p}, i64 {l}, i64 {fr}, i64 {to}, i8 {b})\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "bytes_find" if args.len() == 4 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (hp, hl) = self.extract_slice_ptr_len64(func, &args[0]);
                            let fr = self.emit_operand(func, &args[1], TypeTable::U64);
                            let to = self.emit_operand(func, &args[2], TypeTable::U64);
                            let (np, nl) = self.extract_slice_ptr_len64(func, &args[3]);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @ferro_rt_bytes_find(ptr {hp}, i64 {hl}, i64 {fr}, i64 {to}, ptr {np}, i64 {nl})\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "enc_hex_str" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                            let dp = self.emit_place_addr(func, d);
                            self.ir(format_args!("  call void @ferro_rt_hex_encode(ptr {dp}, ptr {p}, i64 {l})"));
                        }
                    }
                    "enc_push_hex_decoded" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let sp = self.operand_as_str_ptr(func, &args[1], 0);
                        let out_p = match dst {
                            Some(d) => self.emit_place_addr(func, d),
                            None => "%scratch_i64".to_owned(),
                        };
                        let (ok, fl) = (self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!("  {ok} = call i1 @ferro_rt_hex_decode(ptr {bp}, ptr {sp}, ptr {out_p})\n  {fl} = xor i1 {ok}, true"));
                        if let Some((flag_loc, _)) = failable {
                            self.ir(format_args!("  store i1 {fl}, ptr %loc_{}, align 1", flag_loc.0));
                        }
                    }
                    "enc_pack_varint" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        let bty = self.infer_operand_ty(func, &args[0]);
                        let bp = self.emit_operand(func, &args[0], bty);
                        let xv = self.emit_operand(func, &args[1], TypeTable::U64);
                        self.ir(format_args!("  call void @ferro_rt_pack_varint(ptr {bp}, i64 {xv})"));
                    }
                    "enc_unpack_varint" if args.len() == 2 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                            let at_p = self.emit_operand(func, &args[1], TypeTable::U64);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @ferro_rt_unpack_varint(ptr {p}, i64 {l}, ptr {at_p})\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "bytes_validate_utf8" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                        let (ok, fl) = (self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!("  {ok} = call i1 @ferro_rt_validate_utf8(ptr {p}, i64 {l})\n  {fl} = xor i1 {ok}, true"));
                        if let Some((flag_loc, _)) = failable {
                            self.ir(format_args!("  store i1 {fl}, ptr %loc_{}, align 1", flag_loc.0));
                        }
                    }
                    "bytes_is_utf8" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        if let Some(d) = dst {
                            let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                            let (ok, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {ok} = call i1 @ferro_rt_validate_utf8(ptr {p}, i64 {l})\n  store i1 {ok}, ptr {dp}, align 1"));
                        }
                    }
                    "num_parse_u64" if args.len() == 1 && self.target == TargetKind::NativeHost => {
                        let sp = self.operand_as_str_ptr(func, &args[0], 0);
                        let out_p = match dst {
                            Some(d) => self.emit_place_addr(func, d),
                            None => "%scratch_i64".to_owned(),
                        };
                        let (ok, fl) = (self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!("  {ok} = call i1 @ferro_rt_parse_u64(ptr {sp}, ptr {out_p})\n  {fl} = xor i1 {ok}, true"));
                        if let Some((flag_loc, _)) = failable {
                            self.ir(format_args!("  store i1 {fl}, ptr %loc_{}, align 1", flag_loc.0));
                        }
                    }
                    "u64_popcount" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let xv = self.emit_operand(func, &args[0], TypeTable::U64);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = call i64 @llvm.ctpop.i64(i64 {xv})\n  store i64 {r}, ptr {dp}, align 8"));
                        }
                    }
                    "f64_from_bits" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let xv = self.emit_operand(func, &args[0], TypeTable::U64);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            self.ir(format_args!("  {r} = bitcast i64 {xv} to double\n  store double {r}, ptr {dp}, align 8"));
                        }
                    }
                    "hash_blake3" | "hash_sha256" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let (p, l) = self.extract_slice_ptr_len64(func, &args[0]);
                            let dp = self.emit_place_addr(func, d);
                            let sym = if name == "hash_blake3" { "@ferro_rt_blake3" } else { "@ferro_rt_sha256" };
                            self.ir(format_args!("  call void {sym}(ptr {p}, i64 {l}, ptr {dp})"));
                        }
                    }
                    "method_sqrt" | "method_to_bits" if args.len() == 1 => {
                        if let Some(d) = dst {
                            let x = self.emit_operand(func, &args[0], TypeTable::F64);
                            let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                            if name == "method_sqrt" {
                                self.ir(format_args!("  {r} = call double @llvm.sqrt.f64(double {x})\n  store double {r}, ptr {dp}, align 8"));
                            } else {
                                self.ir(format_args!("  {r} = bitcast double {x} to i64\n  store i64 {r}, ptr {dp}, align 8"));
                            }
                        }
                    }
                    _ => {
                        if let Some(d) = dst {
                            let dl = layout_of(self.typed, self.place_ty(func, d), self.width);
                            if dl.size > 0 && dl.llvm_ty != "void" && dl.llvm_ty != "{}" {
                                let dp = self.emit_place_addr(func, d);
                                self.ir(format_args!("  store {} {}, ptr {dp}, align {}", dl.llvm_ty, zero_value(&dl.llvm_ty), dl.align.max(1)));
                            }
                        }
                    }
                }
            }
            MirCallee::StaticLayerOp { layer, op, .. } => {
                let key = format!("{layer}__{op}");
                let target_sym = self.fn_map.iter().find(|(k, _)| k.ends_with(&key)).map(|(_, v)| v.clone()).unwrap_or(key);
                self.emit_direct_llvm_call(func, dst, failable, &target_sym, args);
            }
            MirCallee::Direct { symbol, .. } => {
                let target_sym = self
                    .fn_map
                    .get(symbol)
                    .cloned()
                    .or_else(|| self.fn_map.iter().find(|(k, _)| k.ends_with(&format!("__{symbol}"))).map(|(_, v)| v.clone()))
                    .unwrap_or_else(|| symbol.clone());
                self.emit_direct_llvm_call(func, dst, failable, &target_sym, args);
            }
        }
    }

    fn emit_direct_llvm_call(
        &mut self,
        func: &MirFn,
        dst: Option<&Place>,
        failable: Option<(LocalId, LocalId)>,
        target_sym: &str,
        args: &[Operand],
    ) {
        let mut rendered_args = Vec::with_capacity(args.len());
        for a in args {
            if let Operand::MutAddr(place) = a {
                rendered_args.push(format!("ptr {}", self.emit_place_addr(func, place)));
            } else {
                let aty = self.infer_operand_ty(func, a);
                rendered_args.push(format!("{} {}", layout_of(self.typed, aty, self.width).llvm_ty, self.emit_operand(func, a, aty)));
            }
        }
        let joined = rendered_args.join(", ");

        if let Some((flag_loc, err_loc)) = failable {
            let ok_ty = dst.map(|d| self.place_ty(func, d)).unwrap_or(TypeTable::UNIT);
            let err_ty = func.locals[err_loc.0 as usize].ty;
            let (pair_ty, ok_inner, err_inner) = self.failable_abi(ok_ty, err_ty);
            let (res, fl) = (self.fresh_reg(), self.fresh_reg());
            self.ir(format_args!(
                "  {res} = call fastcc {pair_ty} @{target_sym}({joined})\n  {fl} = extractvalue {pair_ty} {res}, 0\n  store i1 {fl}, ptr %loc_{}, align 1",
                flag_loc.0
            ));
            if let Some(d) = dst {
                let dl = layout_of(self.typed, ok_ty, self.width);
                if dl.size > 0 && dl.llvm_ty != "void" && dl.llvm_ty != "{}" {
                    let (ov, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                    self.ir(format_args!("  {ov} = extractvalue {pair_ty} {res}, 1\n  store {ok_inner} {ov}, ptr {dp}, align {}", dl.align.max(1)));
                }
            }
            let el = layout_of(self.typed, err_ty, self.width);
            if el.size > 0 && el.llvm_ty != "void" && el.llvm_ty != "{}" {
                let ev = self.fresh_reg();
                self.ir(format_args!("  {ev} = extractvalue {pair_ty} {res}, 2\n  store {err_inner} {ev}, ptr %loc_{}, align {}", err_loc.0, el.align.max(1)));
            }
            return;
        }

        if let Some(d) = dst {
            let dl = layout_of(self.typed, self.place_ty(func, d), self.width);
            if dl.size > 0 && dl.llvm_ty != "void" && dl.llvm_ty != "{}" {
                let (r, dp) = (self.fresh_reg(), self.emit_place_addr(func, d));
                self.ir(format_args!("  {r} = call fastcc {} @{target_sym}({joined})\n  store {} {r}, ptr {dp}, align {}", dl.llvm_ty, dl.llvm_ty, dl.align.max(1)));
                return;
            }
        }
        self.ir(format_args!("  call fastcc void @{target_sym}({joined})"));
    }

    fn emit_rvalue(&mut self, func: &MirFn, rv: &MirRvalue, dst_ty: TyId) -> String {
        let dl = layout_of(self.typed, dst_ty, self.width);
        match rv {
            MirRvalue::Use(op) => self.emit_operand(func, op, dst_ty),
            MirRvalue::Unary { op, operand } => {
                let (v, r) = (self.emit_operand(func, operand, dst_ty), self.fresh_reg());
                match op {
                    UnaryOp::Neg if self.typed.types.get(dst_ty).is_float() => self.ir(format_args!("  {r} = fneg {} {v}", dl.llvm_ty)),
                    UnaryOp::Neg => self.ir(format_args!("  {r} = sub {} 0, {v}", dl.llvm_ty)),
                    UnaryOp::Not => self.ir(format_args!("  {r} = xor i1 {v}, true")),
                    UnaryOp::BitNot => self.ir(format_args!("  {r} = xor {} {v}, -1", dl.llvm_ty)),
                }
                r
            }
            MirRvalue::Binary { op, lhs, rhs, checked, proven_no_overflow } => {
                self.emit_binary(func, *op, lhs, rhs, dst_ty, *checked && !*proven_no_overflow)
            }
            MirRvalue::Len(place) => {
                let pty = self.place_ty(func, place);
                match self.typed.types.get(self.typed.types.shallow_resolve(pty)) {
                    Ty::Array { len, .. } => len.to_string(),
                    Ty::Slice { .. } => {
                        let pl = layout_of(self.typed, pty, self.width);
                        let (p_addr, loaded, len_raw) = (self.emit_place_addr(func, place), self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!("  {loaded} = load {}, ptr {p_addr}, align {}\n  {len_raw} = extractvalue {} {loaded}, 1", pl.llvm_ty, pl.align, pl.llvm_ty));
                        if self.width == PtrWidth::B32 {
                            let ext = self.fresh_reg();
                            self.ir(format_args!("  {ext} = zext i32 {len_raw} to i64"));
                            ext
                        } else {
                            len_raw
                        }
                    }
                    Ty::Str if self.target == TargetKind::NativeHost => {
                        let p_addr = self.emit_place_addr(func, place);
                        let (wp, w2, tb, ts, isso, hlp, hlen, res) = (
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                            self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                        );
                        self.ir(format_args!(
                            "  {wp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {p_addr}, i32 0, i32 2\n  {w2} = load i64, ptr {wp}, align 8\n  {tb} = lshr i64 {w2}, 56\n  {ts} = sub i64 {tb}, 128\n  {isso} = icmp ule i64 {ts}, 23\n  {hlp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {p_addr}, i32 0, i32 1\n  {hlen} = load i64, ptr {hlp}, align 8\n  {res} = select i1 {isso}, i64 {ts}, i64 {hlen}"
                        ));
                        res
                    }
                    _ => {
                        let (p_addr, len_ptr, len_reg) = (self.emit_place_addr(func, place), self.fresh_reg(), self.fresh_reg());
                        self.ir(format_args!(
                            "  {len_ptr} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr {p_addr}, i32 0, i32 1\n  {len_reg} = load i64, ptr {len_ptr}, align 8, !range !{{i64 0, i64 {CAP_LIMIT_64}}}"
                        ));
                        len_reg
                    }
                }
            }
            MirRvalue::AggregateStruct { fields, .. } | MirRvalue::AggregateTuple(fields) => {
                let mut cur = "poison".to_owned();
                for (i, fop) in fields.iter().enumerate() {
                    let fty = self.infer_operand_ty(func, fop);
                    let (fl, fv, next) = (layout_of(self.typed, fty, self.width), self.emit_operand(func, fop, fty), self.fresh_reg());
                    self.ir(format_args!("  {next} = insertvalue {} {cur}, {} {fv}, {i}", dl.llvm_ty, fl.llvm_ty));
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
                        let (ev, next) = (self.emit_operand(func, eop, *elem), self.fresh_reg());
                        self.ir(format_args!("  {next} = insertvalue {} {cur}, {} {ev}, {i}", dl.llvm_ty, el.llvm_ty));
                        cur = next;
                    }
                    return cur;
                }
                let elem_ty = self.vec_elem_ty(r_dst);
                let el = layout_of(self.typed, elem_ty, self.width);
                let n = elems.len();
                let buf = self.fresh_reg();
                self.ir(format_args!("  {buf} = call ptr @__ferro_alloc_bytes(i64 {})", (n.max(1) * el.size.max(1)) as i64));
                for (i, eop) in elems.iter().enumerate() {
                    let (ev, slot) = (self.emit_operand(func, eop, elem_ty), self.fresh_reg());
                    self.ir(format_args!("  {slot} = getelementptr inbounds {}, ptr {buf}, i64 {i}\n  store {} {ev}, ptr {slot}, align {}", el.llvm_ty, el.llvm_ty, el.align.max(1)));
                }
                let (s0, s1, s2) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                self.ir(format_args!(
                    "  {s0} = insertvalue {{ ptr, i64, i64 }} poison, ptr {buf}, 0\n  {s1} = insertvalue {{ ptr, i64, i64 }} {s0}, i64 {n}, 1\n  {s2} = insertvalue {{ ptr, i64, i64 }} {s1}, i64 {}, 2",
                    n.max(1)
                ));
                s2
            }
            MirRvalue::AggregateEnum { discriminant, fields, .. } => {
                if dl.llvm_ty == "i32" {
                    return discriminant.to_string();
                }
                if dl.llvm_ty.starts_with("{ i8, ") {
                    let s0 = self.fresh_reg();
                    self.ir(format_args!("  {s0} = insertvalue {} zeroinitializer, i8 {}, 0", dl.llvm_ty, usize::from(*discriminant != 0)));
                    if let Some(first) = fields.first() {
                        let fty = self.infer_operand_ty(func, first);
                        let (fl, fv, s1) = (layout_of(self.typed, fty, self.width), self.emit_operand(func, first, fty), self.fresh_reg());
                        self.ir(format_args!("  {s1} = insertvalue {} {s0}, {} {fv}, 1", dl.llvm_ty, fl.llvm_ty));
                        return s1;
                    }
                    return s0;
                }
                let al = dl.align.max(8);
                self.ir(format_args!("  store {} zeroinitializer, ptr %scratch_enum, align {al}\n  store i32 {discriminant}, ptr %scratch_enum, align 4", dl.llvm_ty));
                let mut byte_off = 8usize;
                for fop in fields {
                    let fty = self.infer_operand_ty(func, fop);
                    let fl = layout_of(self.typed, fty, self.width);
                    if fl.size > 0 && fl.llvm_ty != "void" && fl.llvm_ty != "{}" {
                        let (fv, fp) = (self.emit_operand(func, fop, fty), self.fresh_reg());
                        self.ir(format_args!("  {fp} = getelementptr inbounds i8, ptr %scratch_enum, i64 {byte_off}\n  store {} {fv}, ptr {fp}, align {}", fl.llvm_ty, fl.align.max(1)));
                    }
                    byte_off += fl.size.div_ceil(8).max(1) * 8;
                }
                let res = self.fresh_reg();
                self.ir(format_args!("  {res} = load {}, ptr %scratch_enum, align {al}", dl.llvm_ty));
                res
            }
            MirRvalue::EnumTag(place) => {
                let pty = self.place_ty(func, place);
                let pl = layout_of(self.typed, pty, self.width);
                if pl.size == 0 || pl.llvm_ty == "void" || pl.llvm_ty == "{}" {
                    return "0".to_owned();
                }
                let p_addr = self.emit_place_addr(func, place);
                if pl.llvm_ty.starts_with("{ i8, ") || pl.llvm_ty == "i8" {
                    let (b, r) = (self.fresh_reg(), self.fresh_reg());
                    self.ir(format_args!("  {b} = load i8, ptr {p_addr}, align 1\n  {r} = zext i8 {b} to i32"));
                    r
                } else {
                    let r = self.fresh_reg();
                    self.ir(format_args!("  {r} = load i32, ptr {p_addr}, align 4"));
                    r
                }
            }
            MirRvalue::EnumPayload { place, field_idx, .. } => {
                let p_addr = self.emit_place_addr(func, place);
                let pl = layout_of(self.typed, self.place_ty(func, place), self.width);
                if pl.llvm_ty.starts_with("{ i8, ") {
                    let (whole, val) = (self.fresh_reg(), self.fresh_reg());
                    self.ir(format_args!("  {whole} = load {}, ptr {p_addr}, align {}\n  {val} = extractvalue {} {whole}, 1", pl.llvm_ty, pl.align, pl.llvm_ty));
                    return val;
                }
                let (fp, val) = (self.fresh_reg(), self.fresh_reg());
                self.ir(format_args!(
                    "  {fp} = getelementptr inbounds i8, ptr {p_addr}, i64 {}\n  {val} = load {}, ptr {fp}, align {}",
                    8 + (*field_idx as usize) * 8, dl.llvm_ty, dl.align.max(1)
                ));
                val
            }
            MirRvalue::ArenaSliceAlloc { elem_ty, len, fill, .. } => {
                let len_v = self.emit_operand(func, len, TypeTable::U64);
                let el = layout_of(self.typed, *elem_ty, self.width);
                let (bytes, ptr_reg) = (self.fresh_reg(), self.fresh_reg());
                let alloc_fn = if self.target == TargetKind::NativeHost { "@__ferro_arena_alloc" } else { "@__ferro_alloc_bytes" };
                self.ir(format_args!("  {bytes} = mul i64 {len_v}, {}\n  {ptr_reg} = call ptr {alloc_fn}(i64 {bytes})", el.size.max(1)));
                if self.target == TargetKind::NativeHost && matches!(fill, Operand::ConstInt(0, _) | Operand::ConstBool(false)) {
                    self.ir(format_args!("  call void @llvm.memset.p0.i64(ptr align 8 {ptr_reg}, i8 0, i64 {bytes}, i1 false)"));
                } else {
                    let fill_v = self.emit_operand(func, fill, *elem_ty);
                    let (hdr, body, exit, cur_i, cmp, ep, ni) = (
                        self.fresh_label("fill_hdr"), self.fresh_label("fill_body"), self.fresh_label("fill_exit"),
                        self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_reg(),
                    );
                    self.ir(format_args!(
                        "  store i64 0, ptr %scratch_i64, align 8\n  br label %{hdr}\n{hdr}:\n  {cur_i} = load i64, ptr %scratch_i64, align 8\n  {cmp} = icmp ult i64 {cur_i}, {len_v}\n  br i1 {cmp}, label %{body}, label %{exit}\n{body}:\n  {ep} = getelementptr inbounds {}, ptr {ptr_reg}, i64 {cur_i}\n  store {} {fill_v}, ptr {ep}, align {}\n  {ni} = add i64 {cur_i}, 1\n  store i64 {ni}, ptr %scratch_i64, align 8\n  br label %{hdr}\n{exit}:",
                        el.llvm_ty, el.llvm_ty, el.align.max(1)
                    ));
                }
                let (s0, s1) = (self.fresh_reg(), self.fresh_reg());
                if self.width == PtrWidth::B32 {
                    let l32 = self.fresh_reg();
                    self.ir(format_args!("  {l32} = trunc i64 {len_v} to i32\n  {s0} = insertvalue {{ ptr, i32 }} poison, ptr {ptr_reg}, 0\n  {s1} = insertvalue {{ ptr, i32 }} {s0}, i32 {l32}, 1"));
                } else {
                    self.ir(format_args!("  {s0} = insertvalue {{ ptr, i64 }} poison, ptr {ptr_reg}, 0\n  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {len_v}, 1"));
                }
                s1
            }
            MirRvalue::Cast { operand, target_ty } => {
                let src_ty = self.infer_operand_ty(func, operand);
                let src_v = self.emit_operand(func, operand, src_ty);
                let (sl, tl) = (layout_of(self.typed, src_ty, self.width), layout_of(self.typed, *target_ty, self.width));
                if sl.llvm_ty == tl.llvm_ty {
                    return src_v;
                }
                let r = self.fresh_reg();
                let s_t = self.typed.types.get(self.typed.types.shallow_resolve(src_ty));
                let d_t = self.typed.types.get(self.typed.types.shallow_resolve(*target_ty));
                if s_t.is_int() && d_t.is_int() {
                    let (sb, db) = (s_t.int_bits().unwrap_or(64), d_t.int_bits().unwrap_or(64));
                    let op = if db < sb { "trunc" } else if s_t.is_signed_int() { "sext" } else { "zext" };
                    self.ir(format_args!("  {r} = {op} {} {src_v} to {}", sl.llvm_ty, tl.llvm_ty));
                } else if s_t.is_int() && d_t.is_float() {
                    let op = if s_t.is_signed_int() { "sitofp" } else { "uitofp" };
                    self.ir(format_args!("  {r} = {op} {} {src_v} to {}", sl.llvm_ty, tl.llvm_ty));
                } else if s_t.is_float() && d_t.is_int() {
                    let op = if d_t.is_signed_int() { "fptosi" } else { "fptoui" };
                    self.ir(format_args!("  {r} = {op} {} {src_v} to {}", sl.llvm_ty, tl.llvm_ty));
                } else {
                    return zero_value(&tl.llvm_ty).to_owned();
                }
                r
            }
            MirRvalue::Borrow { place, .. } => self.emit_place_addr(func, place),
        }
    }

    fn emit_binary(&mut self, func: &MirFn, op: BinOp, lhs: &Operand, rhs: &Operand, dst_ty: TyId, need_overflow_trap: bool) -> String {
        let (l_ty, r_ty) = (self.infer_operand_ty(func, lhs), self.infer_operand_ty(func, rhs));
        let op_ty = if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            let lb = self.typed.types.get(self.typed.types.shallow_resolve(l_ty)).int_bits().unwrap_or(64);
            let rb = self.typed.types.get(self.typed.types.shallow_resolve(r_ty)).int_bits().unwrap_or(64);
            if rb > lb { r_ty } else { l_ty }
        } else {
            dst_ty
        };

        let resolved_op_ty = self.typed.types.get(self.typed.types.shallow_resolve(op_ty)).clone();
        if resolved_op_ty == Ty::Str && matches!(op, BinOp::Eq | BinOp::Ne) && self.target == TargetKind::NativeHost {
            let ap = self.operand_as_str_ptr(func, lhs, 0);
            let bp = self.operand_as_str_ptr(func, rhs, 1);
            let eq = self.fresh_reg();
            self.ir(format_args!("  {eq} = call i1 @ferro_str_eq(ptr {ap}, ptr {bp})"));
            if op == BinOp::Ne {
                let ne = self.fresh_reg();
                self.ir(format_args!("  {ne} = xor i1 {eq}, true"));
                return ne;
            }
            return eq;
        }

        let ol = layout_of(self.typed, op_ty, self.width);
        let (mut lv, mut rv) = (self.emit_operand(func, lhs, l_ty), self.emit_operand(func, rhs, r_ty));
        let (ll, rl) = (layout_of(self.typed, l_ty, self.width), layout_of(self.typed, r_ty, self.width));
        if ll.llvm_ty != ol.llvm_ty && ol.llvm_ty.starts_with('i') && ll.llvm_ty.starts_with('i') {
            let cop = if ll.llvm_ty[1..].parse::<u32>().unwrap_or(64) > ol.llvm_ty[1..].parse::<u32>().unwrap_or(64) { "trunc" } else { "zext" };
            let ext = self.fresh_reg();
            self.ir(format_args!("  {ext} = {cop} {} {lv} to {}", ll.llvm_ty, ol.llvm_ty));
            lv = ext;
        }
        if rl.llvm_ty != ol.llvm_ty && ol.llvm_ty.starts_with('i') && rl.llvm_ty.starts_with('i') {
            let cop = if rl.llvm_ty[1..].parse::<u32>().unwrap_or(64) > ol.llvm_ty[1..].parse::<u32>().unwrap_or(64) { "trunc" } else { "zext" };
            let ext = self.fresh_reg();
            self.ir(format_args!("  {ext} = {cop} {} {rv} to {}", rl.llvm_ty, ol.llvm_ty));
            rv = ext;
        }

        let (is_float, is_signed) = (resolved_op_ty.is_float(), resolved_op_ty.is_signed_int());
        if need_overflow_trap && ol.llvm_ty == "i64" && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
            let intr = match (op, is_signed) {
                (BinOp::Add, false) => "@llvm.uadd.with.overflow.i64",
                (BinOp::Sub, false) => "@llvm.usub.with.overflow.i64",
                (BinOp::Mul, false) => "@llvm.umul.with.overflow.i64",
                (BinOp::Add, true) => "@llvm.sadd.with.overflow.i64",
                (BinOp::Sub, true) => "@llvm.ssub.with.overflow.i64",
                _ => "@llvm.smul.with.overflow.i64",
            };
            let (pair, val, ovf, trap_lbl, ok_lbl) = (
                self.fresh_reg(), self.fresh_reg(), self.fresh_reg(), self.fresh_label("ovf_trap"), self.fresh_label("ovf_ok"),
            );
            self.ir(format_args!(
                "  {pair} = call {{ i64, i1 }} {intr}(i64 {lv}, i64 {rv})\n  {val} = extractvalue {{ i64, i1 }} {pair}, 0\n  {ovf} = extractvalue {{ i64, i1 }} {pair}, 1\n  br i1 {ovf}, label %{trap_lbl}, label %{ok_lbl}\n{trap_lbl}:\n  call void @__ferro_trap()\n  unreachable\n{ok_lbl}:"
            ));
            return val;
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
            (BinOp::BitAnd | BinOp::And, _, _) => "and",
            (BinOp::BitOr | BinOp::Or | BinOp::Coalesce, _, _) => "or",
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
        };
        self.ir(format_args!("  {r} = {instr} {} {lv}, {rv}", ol.llvm_ty));
        r
    }

    fn emit_safe_scalar_return_drops(&mut self, func: &MirFn) {
        if self.target != TargetKind::NativeHost || func.fail_ty.is_some() {
            return;
        }
        let r_ret = self.typed.types.shallow_resolve(func.ret_ty);
        let ret_is_str = matches!(self.typed.types.get(r_ret), Ty::Str);
        if !ret_is_str && !matches!(self.typed.types.get(r_ret), Ty::Unit | Ty::Bool | Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::F64) {
            return;
        }
        for loc in &func.locals {
            if loc.is_param || loc.is_mut_ref {
                continue;
            }
            let r_ty = self.typed.types.shallow_resolve(loc.ty);
            let drop_kind = match self.typed.types.get(r_ty).clone() {
                Ty::Str if !ret_is_str => Some(0usize),
                Ty::Nominal { args, .. } if layout_of(self.typed, loc.ty, self.width).llvm_ty == "{ ptr, i64, i64 }" => {
                    let elem = args.first().copied().unwrap_or(TypeTable::U8);
                    let re = self.typed.types.shallow_resolve(elem);
                    if matches!(self.typed.types.get(re), Ty::Bool | Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::F64) {
                        Some(layout_of(self.typed, elem, self.width).size.max(1))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(esize) = drop_kind else { continue };
            let aliased_or_escaped = func.blocks.iter().any(|bb| {
                bb.stmts.iter().any(|st| match st {
                    MirStmt::Assign { dst, rvalue: MirRvalue::Use(op), .. } if dst.local == loc.id && dst.proj.is_empty() => {
                        matches!(op, Operand::Copy(p) | Operand::Move(p) if !p.proj.is_empty() || func.locals[p.local.0 as usize].is_param)
                    }
                    MirStmt::Assign { rvalue: MirRvalue::Use(op) | MirRvalue::Cast { operand: op, .. }, .. } => {
                        matches!(op, Operand::Copy(p) | Operand::Move(p) if p.local == loc.id && p.proj.is_empty())
                    }
                    MirStmt::Assign { rvalue: MirRvalue::AggregateStruct { fields, .. } | MirRvalue::AggregateEnum { fields, .. } | MirRvalue::AggregateTuple(fields) | MirRvalue::AggregateArray(fields), .. } => {
                        fields.iter().any(|op| matches!(op, Operand::Copy(p) | Operand::Move(p) if p.local == loc.id && p.proj.is_empty()))
                    }
                    MirStmt::Call { callee: MirCallee::Direct { .. }, args, .. } => {
                        args.iter().any(|op| matches!(op, Operand::Copy(p) | Operand::Move(p) if p.local == loc.id))
                    }
                    MirStmt::Call { callee: MirCallee::Intrinsic(iname), args, .. } if iname == "vec_push" && args.len() == 2 => {
                        matches!(&args[1], Operand::Copy(p) | Operand::Move(p) if p.local == loc.id && p.proj.is_empty())
                    }
                    _ => false,
                })
            });
            if !aliased_or_escaped {
                if esize == 0 {
                    self.ir(format_args!("  call void @ferro_rt_str_drop(ptr %loc_{})", loc.id.0));
                } else {
                    let (fp, cp, fc) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                    self.ir(format_args!(
                        "  {fp} = load ptr, ptr %loc_{}, align 8\n  {cp} = getelementptr inbounds {{ ptr, i64, i64 }}, ptr %loc_{}, i32 0, i32 2\n  {fc} = load i64, ptr {cp}, align 8\n  call void @ferro_rt_vec_free_ptr(ptr {fp}, i64 {esize}, i64 {fc})",
                        loc.id.0, loc.id.0
                    ));
                }
            }
        }
    }

    fn emit_terminator(&mut self, func: &MirFn, term: &Terminator, ret_llvm: &str) {
        match term {
            Terminator::Goto(target) => self.ir(format_args!("  br label %bb_{}", target.0)),
            Terminator::Branch { cond, then_bb, else_bb, .. } => {
                let c = self.emit_operand(func, cond, TypeTable::BOOL);
                self.ir(format_args!("  br i1 {c}, label %bb_{}, label %bb_{}", then_bb.0, else_bb.0));
            }
            Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                let dv = self.emit_operand(func, discr, TypeTable::U32);
                self.ir(format_args!("  switch i32 {dv}, label %bb_{} [", otherwise.0));
                for &(val, bb) in targets {
                    self.ir(format_args!("    i32 {val}, label %bb_{}", bb.0));
                }
                self.ir(format_args!("  ]"));
            }
            Terminator::Return { value, .. } => {
                if let Some(err_ty) = func.fail_ty {
                    let (pair_ty, ok_inner, _) = self.failable_abi(func.ret_ty, err_ty);
                    let r0 = self.fresh_reg();
                    self.ir(format_args!("  {r0} = insertvalue {pair_ty} zeroinitializer, i1 false, 0"));
                    let ok_l = layout_of(self.typed, func.ret_ty, self.width);
                    if func.ret_ty != TypeTable::UNIT && ok_l.size > 0 && ok_l.llvm_ty != "void" && ok_l.llvm_ty != "{}" {
                        let (v, r1) = (self.emit_operand(func, value, func.ret_ty), self.fresh_reg());
                        self.emit_safe_scalar_return_drops(func);
                        self.ir(format_args!("  {r1} = insertvalue {pair_ty} {r0}, {ok_inner} {v}, 1\n  ret {pair_ty} {r1}"));
                    } else {
                        self.emit_safe_scalar_return_drops(func);
                        self.ir(format_args!("  ret {pair_ty} {r0}"));
                    }
                } else if ret_llvm == "void" {
                    self.emit_safe_scalar_return_drops(func);
                    self.ir(format_args!("  ret void"));
                } else {
                    let v = self.emit_operand(func, value, func.ret_ty);
                    self.emit_safe_scalar_return_drops(func);
                    self.ir(format_args!("  ret {ret_llvm} {v}"));
                }
            }
            Terminator::Fail { error, .. } => {
                if let Some(err_ty) = func.fail_ty {
                    let (pair_ty, _, err_inner) = self.failable_abi(func.ret_ty, err_ty);
                    let e0 = self.fresh_reg();
                    self.ir(format_args!("  {e0} = insertvalue {pair_ty} zeroinitializer, i1 true, 0"));
                    let el = layout_of(self.typed, err_ty, self.width);
                    if el.size > 0 && el.llvm_ty != "void" && el.llvm_ty != "{}" {
                        let (ev, e1) = (self.emit_operand(func, error, err_ty), self.fresh_reg());
                        self.ir(format_args!("  {e1} = insertvalue {pair_ty} {e0}, {err_inner} {ev}, 2\n  ret {pair_ty} {e1}"));
                    } else {
                        self.ir(format_args!("  ret {pair_ty} {e0}"));
                    }
                } else {
                    self.ir(format_args!("  call void @__ferro_trap()\n  unreachable"));
                }
            }
            Terminator::Unreachable if ret_llvm == "void" => self.ir(format_args!("  ret void")),
            Terminator::Unreachable => self.ir(format_args!("  ret {ret_llvm} {}", zero_value(ret_llvm))),
        }
    }

    fn emit_operand(&mut self, func: &MirFn, op: &Operand, expected_ty: TyId) -> String {
        let exp_l = layout_of(self.typed, expected_ty, self.width);
        match op {
            Operand::Unit => zero_value(&exp_l.llvm_ty).to_owned(),
            Operand::ConstBool(b) => if *b { "true" } else { "false" }.to_owned(),
            Operand::ConstInt(0, _) if exp_l.llvm_ty.starts_with(['{', '[']) => "zeroinitializer".to_owned(),
            Operand::ConstInt(v, _) => v.to_string(),
            Operand::ConstFloat(v, _) => format!("{v:.17e}"),
            Operand::ConstStr(s) => {
                if self.target == TargetKind::NativeHost && s.is_empty() {
                    let s0 = self.fresh_reg();
                    self.ir(format_args!("  {s0} = insertvalue {{ ptr, i64, i64 }} zeroinitializer, i64 -9223372036854775808, 2"));
                    return s0;
                }
                let (gid, len) = self.str_pool.get(s).cloned().unwrap_or_else(|| ("@.str.0".to_owned(), 0));
                let (s0, s1, s2) = (self.fresh_reg(), self.fresh_reg(), self.fresh_reg());
                self.ir(format_args!(
                    "  {s0} = insertvalue {{ ptr, i64, i64 }} poison, ptr {gid}, 0\n  {s1} = insertvalue {{ ptr, i64, i64 }} {s0}, i64 {len}, 1\n  {s2} = insertvalue {{ ptr, i64, i64 }} {s1}, i64 0, 2"
                ));
                s2
            }
            Operand::ConstBytes(bytes) => {
                let mut cur = "poison".to_owned();
                for (i, &b) in bytes.iter().enumerate() {
                    let next = self.fresh_reg();
                    self.ir(format_args!("  {next} = insertvalue {} {cur}, i8 {b}, {i}", exp_l.llvm_ty));
                    cur = next;
                }
                cur
            }
            Operand::MutAddr(place) => self.emit_place_addr(func, place),
            Operand::Copy(place) | Operand::Move(place) => {
                let pl = layout_of(self.typed, self.place_ty(func, place), self.width);
                if pl.size == 0 || pl.llvm_ty == "void" || pl.llvm_ty == "{}" {
                    return "0".to_owned();
                }
                let (addr, r) = (self.emit_place_addr(func, place), self.fresh_reg());
                self.ir(format_args!("  {r} = load {}, ptr {addr}, align {}", pl.llvm_ty, pl.align.max(1)));
                r
            }
        }
    }

    fn emit_place_addr(&mut self, func: &MirFn, place: &Place) -> String {
        let base_loc = &func.locals[place.local.0 as usize];
        let is_indirect_mut = base_loc.is_mut_ref
            && !matches!(self.typed.types.get(self.typed.types.shallow_resolve(base_loc.ty)), Ty::Slice { .. });
        let mut cur_ptr = if is_indirect_mut {
            let p = self.fresh_reg();
            self.ir(format_args!("  {p} = load ptr, ptr %loc_{}, align {}", place.local.0, self.width.ptr_bytes()));
            p
        } else {
            format!("%loc_{}", place.local.0)
        };
        let mut cur_ty = base_loc.ty;

        for proj in &place.proj {
            match proj {
                Projection::Field(fidx, _) => {
                    let (cl, next_ptr) = (layout_of(self.typed, cur_ty, self.width), self.fresh_reg());
                    self.ir(format_args!("  {next_ptr} = getelementptr inbounds {}, ptr {cur_ptr}, i32 0, i32 {fidx}", cl.llvm_ty));
                    cur_ptr = next_ptr;
                    if let Ty::Nominal { def, .. } = self.typed.types.get(self.typed.types.shallow_resolve(cur_ty)) {
                        if let Some(fs) = self.typed.struct_fields.get(def) {
                            if let Some(&(_, fty)) = fs.get(*fidx as usize) {
                                cur_ty = fty;
                            }
                        }
                    }
                }
                Projection::Index(idx_loc) => {
                    let idx_addr = self.emit_place_addr(func, &Place::local(*idx_loc));
                    let idx_v = self.fresh_reg();
                    self.ir(format_args!("  {idx_v} = load i64, ptr {idx_addr}, align 8"));
                    match self.typed.types.get(self.typed.types.shallow_resolve(cur_ty)).clone() {
                        Ty::Array { elem, .. } => {
                            let (cl, ep) = (layout_of(self.typed, cur_ty, self.width), self.fresh_reg());
                            self.ir(format_args!("  {ep} = getelementptr inbounds {}, ptr {cur_ptr}, i64 0, i64 {idx_v}", cl.llvm_ty));
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        Ty::Slice { elem, .. } => {
                            let el = layout_of(self.typed, elem, self.width);
                            let (data_ptr, ep) = (self.fresh_reg(), self.fresh_reg());
                            self.ir(format_args!("  {data_ptr} = load ptr, ptr {cur_ptr}, align {}", self.width.ptr_bytes()));
                            let (idx_ty, idx_used) = if self.width == PtrWidth::B32 {
                                let t32 = self.fresh_reg();
                                self.ir(format_args!("  {t32} = trunc i64 {idx_v} to i32"));
                                ("i32", t32)
                            } else {
                                ("i64", idx_v)
                            };
                            self.ir(format_args!("  {ep} = getelementptr inbounds {}, ptr {data_ptr}, {idx_ty} {idx_used}", el.llvm_ty));
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        Ty::Nominal { args, .. } => {
                            let elem = args.first().copied().unwrap_or(TypeTable::U8);
                            let el = layout_of(self.typed, elem, self.width);
                            let (data_ptr, ep) = (self.fresh_reg(), self.fresh_reg());
                            self.ir(format_args!("  {data_ptr} = load ptr, ptr {cur_ptr}, align 8\n  {ep} = getelementptr inbounds {}, ptr {data_ptr}, i64 {idx_v}", el.llvm_ty));
                            cur_ptr = ep;
                            cur_ty = elem;
                        }
                        _ => {}
                    }
                }
                Projection::Deref => {
                    let p = self.fresh_reg();
                    self.ir(format_args!("  {p} = load ptr, ptr {cur_ptr}, align {}", self.width.ptr_bytes()));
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
                (Projection::Index(_), Ty::Array { elem, .. } | Ty::Slice { elem, .. }) => ty = elem,
                (Projection::Index(_), Ty::Nominal { args, .. }) => ty = args.first().copied().unwrap_or(TypeTable::U8),
                _ => {}
            }
        }
        ty
    }

    fn infer_operand_ty(&self, func: &MirFn, op: &Operand) -> TyId {
        match op {
            Operand::Copy(p) | Operand::Move(p) | Operand::MutAddr(p) => self.place_ty(func, p),
            Operand::ConstInt(_, ty) | Operand::ConstFloat(_, ty) => *ty,
            Operand::ConstBool(_) => TypeTable::BOOL,
            Operand::ConstStr(_) => TypeTable::STR,
            Operand::ConstBytes(_) => TypeTable::U8,
            Operand::Unit => TypeTable::UNIT,
        }
    }

    fn emit_native_entry_main(&mut self, user_main_ret: TyId) {
        let rl = layout_of(self.typed, user_main_ret, self.width);
        self.ir(format_args!("define i32 @main(i32 %argc, ptr %argv) #0 {{\nentry:"));
        self.ir(format_args!("  call void @ferro_rt_init_args(i32 %argc, ptr %argv)"));
        if user_main_ret == TypeTable::UNIT || rl.llvm_ty == "void" {
            self.ir(format_args!("  call void @ferro_user_main()\n  ret i32 0\n}}"));
        } else if rl.llvm_ty == "i32" {
            self.ir(format_args!("  %rc = call i32 @ferro_user_main()\n  ret i32 %rc\n}}"));
        } else if rl.llvm_ty == "i8" || rl.llvm_ty == "i16" {
            self.ir(format_args!("  %rc = call {} @ferro_user_main()\n  %rc32 = zext {} %rc to i32\n  ret i32 %rc32\n}}", rl.llvm_ty, rl.llvm_ty));
        } else {
            self.ir(format_args!("  %rc = call {} @ferro_user_main()\n  %rc32 = trunc {} %rc to i32\n  ret i32 %rc32\n}}", rl.llvm_ty, rl.llvm_ty));
        }
        self.emit_attr_groups();
    }

    fn emit_native_test_main(&mut self, tests: &[String]) {
        self.ir(format_args!("define i32 @main(i32 %argc, ptr %argv) #0 {{\nentry:"));
        self.ir(format_args!("  call void @ferro_rt_init_args(i32 %argc, ptr %argv)"));
        for t in tests {
            self.ir(format_args!("  call void @{t}()"));
        }
        self.ir(format_args!("  ret i32 0\n}}"));
        self.emit_attr_groups();
    }

    fn emit_attr_groups(&mut self) {
        let feat = self.target.features();
        if feat.is_empty() {
            self.ir(format_args!("\nattributes #0 = {{ nounwind }}"));
        } else {
            self.ir(format_args!("\nattributes #0 = {{ nounwind \"target-features\"=\"{feat}\" }}"));
        }
        self.ir(format_args!("attributes #1 = {{ nocallback nofree nosync nounwind speculatable willreturn memory(none) }}"));
        self.ir(format_args!("attributes #2 = {{ cold noreturn nounwind }}"));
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
