use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum OptLevel {
    O0,
    O1,
    O3,
    Os,
    Oz,
}

impl OptLevel {
    pub fn pass_pipeline(self) -> &'static str {
        match self {
            Self::O0 => "default<O0>",
            Self::O1 => "default<O1>",
            Self::O3 => "default<O3>,function(sroa,instcombine,simplifycfg)",
            // LLVM 23+ retired `default<Os>`/`default<Oz>` in favor of `default<O2>` + `optsize` / `minsize`.
            Self::Os | Self::Oz => "default<O2>",
        }
    }

    pub fn codegen_level(self) -> c_uint {
        match self {
            Self::O0 => 0, // LLVMCodeGenLevelNone
            Self::O1 => 1, // LLVMCodeGenLevelLess
            Self::O3 => 3, // LLVMCodeGenLevelAggressive
            Self::Os | Self::Oz => 2, // LLVMCodeGenLevelDefault
        }
    }
}

#[derive(Copy, Clone)]
enum ParseIrFn {
    /// LLVM 22+: caller disposes `LLVMMemoryBufferRef` after `LLVMParseIRInContext2`.
    CallerFrees(
        unsafe extern "C" fn(
            ctx: *mut c_void,
            membuf: *mut c_void,
            out_mod: *mut *mut c_void,
            out_msg: *mut *mut c_char,
        ) -> c_int,
    ),
    /// LLVM 18–21: `LLVMParseIRInContext` consumes `LLVMMemoryBufferRef` unconditionally.
    Consumes(
        unsafe extern "C" fn(
            ctx: *mut c_void,
            membuf: *mut c_void,
            out_mod: *mut *mut c_void,
            out_msg: *mut *mut c_char,
        ) -> c_int,
    ),
}

/// Thread-safe dynamically-loaded `libLLVM` 18–23+ C-API table.
/// Each compile call creates an isolated `LLVMContextRef` and `LLVMTargetMachineRef`,
/// so parallel `std::thread::scope` workers compile IR shards to `.o` bytes in-process
/// with zero `clang` child processes and zero `.ll` disk files.
pub struct LibLlvm {
    parse_ir: ParseIrFn,
    context_create: unsafe extern "C" fn() -> *mut c_void,
    context_dispose: unsafe extern "C" fn(*mut c_void),
    create_mem_buf:
        unsafe extern "C" fn(*const c_char, usize, *const c_char, c_int) -> *mut c_void,
    dispose_mem_buf: unsafe extern "C" fn(*mut c_void),
    get_buf_start: unsafe extern "C" fn(*mut c_void) -> *const u8,
    get_buf_size: unsafe extern "C" fn(*mut c_void) -> usize,
    dispose_module: unsafe extern "C" fn(*mut c_void),
    link_modules: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    dispose_message: unsafe extern "C" fn(*mut c_char),
    verify_module: unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char) -> c_int,
    set_target: unsafe extern "C" fn(*mut c_void, *const c_char),
    get_target_from_triple:
        unsafe extern "C" fn(*const c_char, *mut *mut c_void, *mut *mut c_char) -> c_int,
    create_tm_opts: unsafe extern "C" fn() -> *mut c_void,
    dispose_tm_opts: unsafe extern "C" fn(*mut c_void),
    tm_opts_set_cpu: unsafe extern "C" fn(*mut c_void, *const c_char),
    tm_opts_set_features: unsafe extern "C" fn(*mut c_void, *const c_char),
    tm_opts_set_opt_level: unsafe extern "C" fn(*mut c_void, c_uint),
    tm_opts_set_reloc_mode: unsafe extern "C" fn(*mut c_void, c_uint),
    create_tm_with_opts:
        unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void,
    dispose_tm: unsafe extern "C" fn(*mut c_void),
    create_pbo: unsafe extern "C" fn() -> *mut c_void,
    dispose_pbo: unsafe extern "C" fn(*mut c_void),
    run_passes: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void,
    get_error_message: unsafe extern "C" fn(*mut c_void) -> *mut c_char,
    dispose_error_message: unsafe extern "C" fn(*mut c_char),
    emit_to_mem_buf: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        c_uint,
        *mut *mut c_char,
        *mut *mut c_void,
    ) -> c_int,
    host_cpu: String,
    host_features: String,
}

unsafe impl Send for LibLlvm {}
unsafe impl Sync for LibLlvm {}

static GLOBAL_LLVM: OnceLock<Result<LibLlvm, String>> = OnceLock::new();

const CANDIDATE_PATHS: &[&str] = &[
    "/opt/homebrew/opt/llvm/lib/libLLVM.dylib",
    "/opt/homebrew/opt/llvm@23/lib/libLLVM.dylib",
    "/usr/local/opt/llvm/lib/libLLVM.dylib",
    "libLLVM.dylib",
    "libLLVM-23.so",
    "libLLVM-22.so",
    "libLLVM-21.so",
    "libLLVM-20.so",
    "libLLVM-19.so",
    "libLLVM-18.so",
    "libLLVM.so",
];

impl LibLlvm {
    pub fn global() -> Result<&'static Self, String> {
        GLOBAL_LLVM.get_or_init(Self::load_once).as_ref().map_err(Clone::clone)
    }

    fn load_once() -> Result<Self, String> {
        let mut candidates = Vec::new();
        if let Ok(env_path) = std::env::var("FERRO_LIBLLVM") {
            if !env_path.is_empty() {
                candidates.push(env_path);
            }
        }
        for &p in CANDIDATE_PATHS {
            candidates.push(p.to_owned());
        }

        let mut handle: *mut c_void = ptr::null_mut();
        for cand in &candidates {
            if cand.starts_with('/') && !Path::new(cand).exists() {
                continue;
            }
            let Ok(cstr) = CString::new(cand.as_str()) else {
                continue;
            };
            let h = unsafe { dlopen(cstr.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            let err = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "no libLLVM candidate found".to_owned()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(format!(
                "failed to dlopen libLLVM (set FERRO_LIBLLVM if installed in a non-standard path): {err}"
            ));
        }

        unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &str) -> Result<T, String> {
            let cstr = CString::new(name).unwrap();
            let raw = unsafe { dlsym(handle, cstr.as_ptr()) };
            if raw.is_null() {
                return Err(format!("missing LLVM-C symbol `{name}` in libLLVM"));
            }
            Ok(unsafe { std::mem::transmute_copy(&raw) })
        }

        unsafe fn try_call_init(handle: *mut c_void, name: &str) {
            let cstr = CString::new(name).unwrap();
            let raw = unsafe { dlsym(handle, cstr.as_ptr()) };
            if !raw.is_null() {
                let f: unsafe extern "C" fn() = unsafe { std::mem::transmute(raw) };
                unsafe { f() };
            }
        }

        // Initialize AArch64, X86, and WebAssembly targets once on main thread
        for arch in ["AArch64", "X86", "WebAssembly"] {
            for suffix in ["TargetInfo", "Target", "TargetMC", "AsmPrinter", "AsmParser"] {
                unsafe { try_call_init(handle, &format!("LLVMInitialize{arch}{suffix}")) };
            }
        }

        let parse_ir = if let Ok(f2) = unsafe { load_sym(handle, "LLVMParseIRInContext2") } {
            ParseIrFn::CallerFrees(f2)
        } else {
            ParseIrFn::Consumes(unsafe { load_sym(handle, "LLVMParseIRInContext") }?)
        };

        let dispose_message: unsafe extern "C" fn(*mut c_char) =
            unsafe { load_sym(handle, "LLVMDisposeMessage") }?;
        let get_host_cpu: unsafe extern "C" fn() -> *mut c_char =
            unsafe { load_sym(handle, "LLVMGetHostCPUName") }?;
        let get_host_feat: unsafe extern "C" fn() -> *mut c_char =
            unsafe { load_sym(handle, "LLVMGetHostCPUFeatures") }?;
        let host_cpu = unsafe { take_llvm_msg(dispose_message, get_host_cpu(), "") };
        let host_features = unsafe { take_llvm_msg(dispose_message, get_host_feat(), "") };

        Ok(Self {
            parse_ir,
            context_create: unsafe { load_sym(handle, "LLVMContextCreate") }?,
            context_dispose: unsafe { load_sym(handle, "LLVMContextDispose") }?,
            create_mem_buf: unsafe {
                load_sym(handle, "LLVMCreateMemoryBufferWithMemoryRange")
            }?,
            dispose_mem_buf: unsafe { load_sym(handle, "LLVMDisposeMemoryBuffer") }?,
            get_buf_start: unsafe { load_sym(handle, "LLVMGetBufferStart") }?,
            get_buf_size: unsafe { load_sym(handle, "LLVMGetBufferSize") }?,
            dispose_module: unsafe { load_sym(handle, "LLVMDisposeModule") }?,
            link_modules: unsafe { load_sym(handle, "LLVMLinkModules2") }?,
            dispose_message,
            verify_module: unsafe { load_sym(handle, "LLVMVerifyModule") }?,
            set_target: unsafe { load_sym(handle, "LLVMSetTarget") }?,
            get_target_from_triple: unsafe { load_sym(handle, "LLVMGetTargetFromTriple") }?,
            create_tm_opts: unsafe { load_sym(handle, "LLVMCreateTargetMachineOptions") }?,
            dispose_tm_opts: unsafe { load_sym(handle, "LLVMDisposeTargetMachineOptions") }?,
            tm_opts_set_cpu: unsafe { load_sym(handle, "LLVMTargetMachineOptionsSetCPU") }?,
            tm_opts_set_features: unsafe {
                load_sym(handle, "LLVMTargetMachineOptionsSetFeatures")
            }?,
            tm_opts_set_opt_level: unsafe {
                load_sym(handle, "LLVMTargetMachineOptionsSetCodeGenOptLevel")
            }?,
            tm_opts_set_reloc_mode: unsafe {
                load_sym(handle, "LLVMTargetMachineOptionsSetRelocMode")
            }?,
            create_tm_with_opts: unsafe {
                load_sym(handle, "LLVMCreateTargetMachineWithOptions")
            }?,
            dispose_tm: unsafe { load_sym(handle, "LLVMDisposeTargetMachine") }?,
            create_pbo: unsafe { load_sym(handle, "LLVMCreatePassBuilderOptions") }?,
            dispose_pbo: unsafe { load_sym(handle, "LLVMDisposePassBuilderOptions") }?,
            run_passes: unsafe { load_sym(handle, "LLVMRunPasses") }?,
            get_error_message: unsafe { load_sym(handle, "LLVMGetErrorMessage") }?,
            dispose_error_message: unsafe { load_sym(handle, "LLVMDisposeErrorMessage") }?,
            emit_to_mem_buf: unsafe {
                load_sym(handle, "LLVMTargetMachineEmitToMemoryBuffer")
            }?,
            host_cpu,
            host_features,
        })
    }

    pub fn host_cpu_name(&self) -> &str {
        &self.host_cpu
    }

    pub fn host_cpu_features(&self) -> &str {
        &self.host_features
    }

    /// Compiles textual LLVM IR directly in-memory to target object bytes (`.o` Mach-O / ELF / WasmObj).
    pub fn compile_ir_to_object(
        &self,
        ir_text: &str,
        triple: &str,
        cpu: &str,
        features: &str,
        opt: OptLevel,
    ) -> Result<Vec<u8>, String> {
        self.compile_ir_with_extras(ir_text, &[], triple, cpu, features, opt)
    }

    pub fn compile_ir_with_extra(
        &self,
        ir_text: &str,
        extra_ir: Option<&str>,
        triple: &str,
        cpu: &str,
        features: &str,
        opt: OptLevel,
    ) -> Result<Vec<u8>, String> {
        match extra_ir {
            Some(ext) => self.compile_ir_with_extras(ir_text, &[ext], triple, cpu, features, opt),
            None => self.compile_ir_with_extras(ir_text, &[], triple, cpu, features, opt),
        }
    }

    /// Compiles primary IR plus zero or more linked companion LLVM IR modules (in-memory LTO via `LLVMLinkModules2`).
    pub fn compile_ir_with_extras(
        &self,
        ir_text: &str,
        extra_irs: &[&str],
        triple: &str,
        cpu: &str,
        features: &str,
        opt: OptLevel,
    ) -> Result<Vec<u8>, String> {
        // `LLVMCreateMemoryBufferWithMemoryRange` requires a trailing NUL byte right after `InputDataLength`.
        let ir_cstr = CString::new(ir_text)
            .map_err(|_| "LLVM IR contained interior NUL byte".to_owned())?;
        let triple_c = CString::new(triple).unwrap();
        let cpu_c = CString::new(cpu).unwrap();
        let feat_c = CString::new(features).unwrap();
        let buf_name = CString::new("ferro_unit.ll").unwrap();
        let passes_c = CString::new(opt.pass_pipeline()).unwrap();

        unsafe {
            let ctx = (self.context_create)();
            if ctx.is_null() {
                return Err("LLVMContextCreate returned null".to_owned());
            }

            let membuf = (self.create_mem_buf)(
                ir_cstr.as_ptr(),
                ir_text.len(),
                buf_name.as_ptr(),
                1, // RequiresNullTerminator = true
            );

            let mut module: *mut c_void = ptr::null_mut();
            let mut msg: *mut c_char = ptr::null_mut();
            let parse_rc = match self.parse_ir {
                ParseIrFn::CallerFrees(f) => {
                    let rc = f(ctx, membuf, &mut module, &mut msg);
                    (self.dispose_mem_buf)(membuf);
                    rc
                }
                ParseIrFn::Consumes(f) => f(ctx, membuf, &mut module, &mut msg),
            };
            if parse_rc != 0 {
                let err = take_llvm_msg(self.dispose_message, msg, "LLVMParseIR failed");
                (self.context_dispose)(ctx);
                return Err(format!("LLVM IR parse error: {err}"));
            }

            for &ext_src in extra_irs {
                let ext_cstr = CString::new(ext_src)
                    .map_err(|_| "extra LLVM IR contained NUL".to_owned())?;
                let ext_name = CString::new("ferro_extra.ll").unwrap();
                let ext_buf = (self.create_mem_buf)(ext_cstr.as_ptr(), ext_src.len(), ext_name.as_ptr(), 1);
                let mut ext_mod: *mut c_void = ptr::null_mut();
                let mut emsg: *mut c_char = ptr::null_mut();
                let erc = match self.parse_ir {
                    ParseIrFn::CallerFrees(f) => {
                        let rc = f(ctx, ext_buf, &mut ext_mod, &mut emsg);
                        (self.dispose_mem_buf)(ext_buf);
                        rc
                    }
                    ParseIrFn::Consumes(f) => f(ctx, ext_buf, &mut ext_mod, &mut emsg),
                };
                if erc != 0 {
                    let err = take_llvm_msg(self.dispose_message, emsg, "LLVMParseIR extra failed");
                    (self.dispose_module)(module);
                    (self.context_dispose)(ctx);
                    return Err(format!("extra IR parse error: {err}"));
                }
                if (self.link_modules)(module, ext_mod) != 0 {
                    (self.dispose_module)(module);
                    (self.context_dispose)(ctx);
                    return Err("LLVMLinkModules2 failed".to_owned());
                }
            }

            (self.set_target)(module, triple_c.as_ptr());

            let mut vmsg: *mut c_char = ptr::null_mut();
            // LLVMReturnStatusAction = 2
            if (self.verify_module)(module, 2, &mut vmsg) != 0 {
                let err = take_llvm_msg(self.dispose_message, vmsg, "LLVMVerifyModule failed");
                (self.dispose_module)(module);
                (self.context_dispose)(ctx);
                return Err(format!("LLVM IR verification failed: {err}"));
            }
            if !vmsg.is_null() {
                (self.dispose_message)(vmsg);
            }

            let mut target: *mut c_void = ptr::null_mut();
            let mut tmsg: *mut c_char = ptr::null_mut();
            if (self.get_target_from_triple)(triple_c.as_ptr(), &mut target, &mut tmsg) != 0 {
                let err = take_llvm_msg(self.dispose_message, tmsg, "unknown target triple");
                (self.dispose_module)(module);
                (self.context_dispose)(ctx);
                return Err(format!("LLVM target lookup failed for `{triple}`: {err}"));
            }

            let tm_opts = (self.create_tm_opts)();
            if !cpu.is_empty() {
                (self.tm_opts_set_cpu)(tm_opts, cpu_c.as_ptr());
            }
            if !features.is_empty() {
                (self.tm_opts_set_features)(tm_opts, feat_c.as_ptr());
            }
            (self.tm_opts_set_opt_level)(tm_opts, opt.codegen_level());
            // LLVMRelocPIC = 2 on native, LLVMRelocDefault = 0 on wasm32
            let reloc = if triple.starts_with("wasm32") { 0 } else { 2 };
            (self.tm_opts_set_reloc_mode)(tm_opts, reloc);

            let tm = (self.create_tm_with_opts)(target, triple_c.as_ptr(), tm_opts);
            (self.dispose_tm_opts)(tm_opts);
            if tm.is_null() {
                (self.dispose_module)(module);
                (self.context_dispose)(ctx);
                return Err("LLVMCreateTargetMachineWithOptions returned null".to_owned());
            }

            let pbo = (self.create_pbo)();
            let err_ref = (self.run_passes)(module, passes_c.as_ptr(), tm, pbo);
            (self.dispose_pbo)(pbo);
            if !err_ref.is_null() {
                let emsg_ptr = (self.get_error_message)(err_ref);
                let err = if emsg_ptr.is_null() {
                    "LLVMRunPasses failed".to_owned()
                } else {
                    let s = CStr::from_ptr(emsg_ptr).to_string_lossy().into_owned();
                    (self.dispose_error_message)(emsg_ptr);
                    s
                };
                (self.dispose_tm)(tm);
                (self.dispose_module)(module);
                (self.context_dispose)(ctx);
                return Err(format!("LLVM pass pipeline failed: {err}"));
            }

            let mut out_buf: *mut c_void = ptr::null_mut();
            let mut emsg: *mut c_char = ptr::null_mut();
            // LLVMObjectFile = 1
            let emit_rc = (self.emit_to_mem_buf)(tm, module, 1, &mut emsg, &mut out_buf);
            if emit_rc != 0 {
                let err = take_llvm_msg(self.dispose_message, emsg, "emit object failed");
                (self.dispose_tm)(tm);
                (self.dispose_module)(module);
                (self.context_dispose)(ctx);
                return Err(format!("LLVM object emission failed: {err}"));
            }

            let ptr_bytes = (self.get_buf_start)(out_buf);
            let len_bytes = (self.get_buf_size)(out_buf);
            let bytes = std::slice::from_raw_parts(ptr_bytes, len_bytes).to_vec();

            (self.dispose_mem_buf)(out_buf);
            (self.dispose_tm)(tm);
            (self.dispose_module)(module);
            (self.context_dispose)(ctx);
            Ok(bytes)
        }
    }

    /// Parallel multi-shard in-process codegen across `std::thread::scope`.
    pub fn compile_shards_parallel(
        &self,
        shards: &[(&str, OptLevel)],
        triple: &str,
        cpu: &str,
        features: &str,
    ) -> Result<Vec<Vec<u8>>, String> {
        if shards.len() <= 1 {
            return shards
                .iter()
                .map(|&(ir, opt)| self.compile_ir_to_object(ir, triple, cpu, features, opt))
                .collect();
        }
        std::thread::scope(|s| {
            let handles: Vec<_> = shards
                .iter()
                .map(|&(ir, opt)| {
                    s.spawn(move || self.compile_ir_to_object(ir, triple, cpu, features, opt))
                })
                .collect();
            let mut outputs = Vec::with_capacity(handles.len());
            for h in handles {
                outputs.push(h.join().map_err(|_| "libLLVM worker panicked".to_owned())??);
            }
            Ok(outputs)
        })
    }
}

unsafe fn take_llvm_msg(
    dispose: unsafe extern "C" fn(*mut c_char),
    msg: *mut c_char,
    fallback: &str,
) -> String {
    if msg.is_null() {
        fallback.to_owned()
    } else {
        let s = unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned();
        unsafe { dispose(msg) };
        s
    }
}
