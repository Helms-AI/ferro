/// Zero-subprocess in-process freestanding `wasm32-unknown-unknown` `.o -> .wasm` linker.
///
/// Consumes a self-contained WebAssembly relocatable object buffer emitted by `libLLVM`,
/// lays out a 1 MiB `--stack-first` stack (`0..1_048_576`), relocates static `.rodata`/`.data`
/// above `STACK_SIZE`, resolves all `linking` v2 + `reloc.CODE`/`reloc.DATA` entries in-memory,
/// replaces `env.__linear_memory` / `env.__stack_pointer` imports with local definitions,
/// exports `"memory"` plus all public exported functions, and strips every custom section
/// (`imports.length === 0`, `customSections(mod, "name").length === 0`).
pub const WASM_STACK_SIZE: u32 = 1_048_576; // 1 MiB `--stack-first`, matching Blood & Rust wasm benchmarks
const WASM_PAGE_SIZE: u32 = 65_536;

const WASM_SYM_BINDING_LOCAL: u32 = 0x02;
const WASM_SYM_VISIBILITY_HIDDEN: u32 = 0x04;
const WASM_SYM_UNDEFINED: u32 = 0x10;

#[derive(Clone, Debug)]
struct RawSection {
    id: u8,
    custom_name: Option<String>,
    body: Vec<u8>,
}

#[derive(Clone, Debug)]
enum WasmSym {
    Function {
        index: u32,
        name: String,
        flags: u32,
    },
    Data {
        addr: u32,
    },
    Global {
        index: u32,
    },
    Other {
        index: u32,
    },
}

#[derive(Clone, Debug)]
struct DataSeg {
    virtual_addr: u32,
    bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
struct RelocEntry {
    kind: u8,
    offset: usize,
    sym_idx: usize,
    addend: i64,
}

pub fn link_freestanding_wasm_object(
    obj: &[u8],
    explicit_exports: &[&str],
) -> Result<Vec<u8>, String> {
    if obj.len() < 8 || &obj[..8] != b"\0asm\x01\0\0\0" {
        return Err("invalid WebAssembly object header".to_owned());
    }

    let mut pos = 8usize;
    let mut non_custom_sections: Vec<RawSection> = Vec::new();
    let mut custom_sections: Vec<RawSection> = Vec::new();

    while pos < obj.len() {
        let id = obj[pos];
        pos += 1;
        let slen = read_uleb128(obj, &mut pos)? as usize;
        if pos + slen > obj.len() {
            return Err("truncated WebAssembly section".to_owned());
        }
        let body = obj[pos..pos + slen].to_vec();
        pos += slen;
        if id == 0 {
            let mut cpos = 0usize;
            let nlen = read_uleb128(&body, &mut cpos)? as usize;
            let cname = std::str::from_utf8(&body[cpos..cpos + nlen])
                .map_err(|_| "non-UTF8 custom section name")?
                .to_owned();
            custom_sections.push(RawSection {
                id,
                custom_name: Some(cname),
                body: body[cpos + nlen..].to_vec(),
            });
        } else {
            non_custom_sections.push(RawSection {
                id,
                custom_name: None,
                body,
            });
        }
    }

    // 1. Inspect Import section (`id == 2`) for `__stack_pointer` / `__indirect_function_table`
    let mut has_imported_stack_ptr = false;
    let mut imported_table_bytes: Option<Vec<u8>> = None;
    for sec in &non_custom_sections {
        if sec.id == 2 {
            let mut ip = 0usize;
            let count = read_uleb128(&sec.body, &mut ip)?;
            for _ in 0..count {
                let mod_len = read_uleb128(&sec.body, &mut ip)? as usize;
                let _mod_name = &sec.body[ip..ip + mod_len];
                ip += mod_len;
                let field_len = read_uleb128(&sec.body, &mut ip)? as usize;
                let field_name =
                    std::str::from_utf8(&sec.body[ip..ip + field_len]).unwrap_or("");
                ip += field_len;
                let kind = sec.body[ip];
                ip += 1;
                match kind {
                    0 => {
                        // Function import — freestanding modules must have zero host function imports!
                        let _ty_idx = read_uleb128(&sec.body, &mut ip)?;
                        return Err(format!(
                            "freestanding wasm32 module cannot import host function `{field_name}`"
                        ));
                    }
                    1 => {
                        // Table import (`__indirect_function_table`): elemtype + limits
                        let tstart = ip;
                        let _elem_ty = sec.body[ip];
                        ip += 1;
                        let flags = read_uleb128(&sec.body, &mut ip)?;
                        let _init = read_uleb128(&sec.body, &mut ip)?;
                        if flags & 1 != 0 {
                            let _max = read_uleb128(&sec.body, &mut ip)?;
                        }
                        imported_table_bytes = Some(sec.body[tstart..ip].to_vec());
                    }
                    2 => {
                        // Memory import (`__linear_memory`)
                        let flags = read_uleb128(&sec.body, &mut ip)?;
                        let _init = read_uleb128(&sec.body, &mut ip)?;
                        if flags & 1 != 0 {
                            let _max = read_uleb128(&sec.body, &mut ip)?;
                        }
                    }
                    3 => {
                        // Global import (`__stack_pointer`)
                        let _val_ty = sec.body[ip];
                        let _mutability = sec.body[ip + 1];
                        ip += 2;
                        if field_name == "__stack_pointer" {
                            has_imported_stack_ptr = true;
                        }
                    }
                    _ => return Err(format!("unsupported wasm import kind {kind}")),
                }
            }
        }
    }

    // 2. Parse Data section (`id == 11`) segments & assign virtual addresses starting at `WASM_STACK_SIZE`
    let mut data_sec_idx: Option<usize> = None;
    let mut raw_data_payload_ranges: Vec<(usize, usize)> = Vec::new();
    let mut seg_bases: Vec<u32> = Vec::new();
    let mut cur_addr = WASM_STACK_SIZE;

    for (idx, sec) in non_custom_sections.iter().enumerate() {
        if sec.id == 11 {
            data_sec_idx = Some(idx);
            let mut dp = 0usize;
            let seg_count = read_uleb128(&sec.body, &mut dp)?;
            for _ in 0..seg_count {
                let mode = read_uleb128(&sec.body, &mut dp)?;
                if mode == 2 {
                    let _mem_idx = read_uleb128(&sec.body, &mut dp)?;
                }
                if mode == 0 || mode == 2 {
                    // Constant offset init expr ending with `0x0b`
                    while dp < sec.body.len() && sec.body[dp] != 0x0b {
                        if sec.body[dp] == 0x41 {
                            dp += 1;
                            let _ = read_sleb128(&sec.body, &mut dp)?;
                        } else {
                            dp += 1;
                        }
                    }
                    dp += 1; // skip 0x0b
                }
                let blen = read_uleb128(&sec.body, &mut dp)? as usize;
                cur_addr = (cur_addr + 15) & !15;
                seg_bases.push(cur_addr);
                raw_data_payload_ranges.push((dp, dp + blen));
                cur_addr += blen as u32;
                dp += blen;
            }
        }
    }
    let data_end = cur_addr;
    let heap_base = (data_end + 15) & !15;

    // 3. Parse `linking` custom section symbol table (`WASM_SYMBOL_TABLE == 8`)
    let mut symbols: Vec<WasmSym> = Vec::new();
    for csec in &custom_sections {
        if csec.custom_name.as_deref() == Some("linking") {
            let mut lp = 0usize;
            let _version = read_uleb128(&csec.body, &mut lp)?;
            while lp < csec.body.len() {
                let sub_type = csec.body[lp];
                lp += 1;
                let sub_len = read_uleb128(&csec.body, &mut lp)? as usize;
                let sub_end = lp + sub_len;
                if sub_type == 8 {
                    let sym_count = read_uleb128(&csec.body, &mut lp)?;
                    for _ in 0..sym_count {
                        let kind = csec.body[lp];
                        lp += 1;
                        let flags = read_uleb128(&csec.body, &mut lp)? as u32;
                        let is_undef = (flags & WASM_SYM_UNDEFINED) != 0;
                        match kind {
                            0 => {
                                // SYMTAB_FUNCTION
                                let index = read_uleb128(&csec.body, &mut lp)? as u32;
                                let name = if !is_undef || (flags & 0x40) != 0 {
                                    read_wasm_str(&csec.body, &mut lp)?
                                } else {
                                    String::new()
                                };
                                symbols.push(WasmSym::Function { index, name, flags });
                            }
                            1 => {
                                // SYMTAB_DATA
                                let name = read_wasm_str(&csec.body, &mut lp)?;
                                let addr = if !is_undef {
                                    let seg = read_uleb128(&csec.body, &mut lp)? as usize;
                                    let off = read_uleb128(&csec.body, &mut lp)? as u32;
                                    let _sz = read_uleb128(&csec.body, &mut lp)?;
                                    seg_bases.get(seg).copied().unwrap_or(WASM_STACK_SIZE) + off
                                } else if name == "__heap_base" {
                                    heap_base
                                } else if name == "__data_end" {
                                    data_end
                                } else {
                                    0
                                };
                                symbols.push(WasmSym::Data { addr });
                            }
                            2 => {
                                // SYMTAB_GLOBAL
                                let index = read_uleb128(&csec.body, &mut lp)? as u32;
                                if !is_undef || (flags & 0x40) != 0 {
                                    let _ = read_wasm_str(&csec.body, &mut lp)?;
                                }
                                symbols.push(WasmSym::Global { index });
                            }
                            3 => {
                                // SYMTAB_SECTION
                                let sec_idx = read_uleb128(&csec.body, &mut lp)? as u32;
                                symbols.push(WasmSym::Other { index: sec_idx });
                            }
                            4 | 5 => {
                                // EVENT / TABLE
                                let index = read_uleb128(&csec.body, &mut lp)? as u32;
                                if !is_undef || (flags & 0x40) != 0 {
                                    let _ = read_wasm_str(&csec.body, &mut lp)?;
                                }
                                symbols.push(WasmSym::Other { index });
                            }
                            _ => return Err(format!("unknown wasm linking symbol kind {kind}")),
                        }
                    }
                }
                lp = sub_end;
            }
        }
    }

    // 4. Apply `reloc.*` custom sections directly onto `non_custom_sections[target_sec].body`
    for csec in &custom_sections {
        if csec
            .custom_name
            .as_deref()
            .is_some_and(|n| n.starts_with("reloc."))
        {
            let mut rp = 0usize;
            let target_sec = read_uleb128(&csec.body, &mut rp)? as usize;
            let reloc_count = read_uleb128(&csec.body, &mut rp)?;
            let mut entries = Vec::with_capacity(reloc_count as usize);
            for _ in 0..reloc_count {
                let kind = csec.body[rp];
                rp += 1;
                let offset = read_uleb128(&csec.body, &mut rp)? as usize;
                let sym_idx = read_uleb128(&csec.body, &mut rp)? as usize;
                // Addend present on MEMORY_ADDR_* (3, 4, 5, 9, 14, 15, 16) and FUNCTION_OFFSET_I32 / SECTION_OFFSET_I32
                let addend = if matches!(kind, 3 | 4 | 5 | 9 | 11 | 12 | 14 | 15 | 16) {
                    read_sleb128(&csec.body, &mut rp)?
                } else {
                    0
                };
                entries.push(RelocEntry {
                    kind,
                    offset,
                    sym_idx,
                    addend,
                });
            }

            if let Some(sec) = non_custom_sections.get_mut(target_sec) {
                for rel in entries {
                    apply_reloc(&mut sec.body, &rel, &symbols)?;
                }
            }
        }
    }

    // 5. Extract relocated Data segments
    let mut final_data_segs: Vec<DataSeg> = Vec::new();
    if let Some(d_idx) = data_sec_idx {
        let dbody = &non_custom_sections[d_idx].body;
        for (k, &(start, end)) in raw_data_payload_ranges.iter().enumerate() {
            final_data_segs.push(DataSeg {
                virtual_addr: seg_bases[k],
                bytes: dbody[start..end].to_vec(),
            });
        }
    }

    // 6. Emit stripped standalone `.wasm` module in canonical section order (`1..=12`, zero Section 0 or Section 2!)
    let mut out = Vec::with_capacity(obj.len());
    out.extend_from_slice(b"\0asm\x01\0\0\0");

    // Section 1: Type
    if let Some(sec) = non_custom_sections.iter().find(|s| s.id == 1) {
        emit_section(&mut out, 1, &sec.body);
    }
    // Section 3: Function
    if let Some(sec) = non_custom_sections.iter().find(|s| s.id == 3) {
        emit_section(&mut out, 3, &sec.body);
    }
    // Section 4: Table
    if let Some(sec) = non_custom_sections.iter().find(|s| s.id == 4) {
        emit_section(&mut out, 4, &sec.body);
    } else if let Some(tbl) = &imported_table_bytes {
        let mut tbody = Vec::with_capacity(1 + tbl.len());
        write_uleb128(&mut tbody, 1);
        tbody.extend_from_slice(tbl);
        emit_section(&mut out, 4, &tbody);
    }
    // Section 5: Memory (1 linear memory, initial pages covering 1 MiB stack + static data + initial heap)
    {
        let initial_pages = heap_base.div_ceil(WASM_PAGE_SIZE).max(18);
        let mut mbody = Vec::new();
        write_uleb128(&mut mbody, 1);
        mbody.push(0x00); // limits: no maximum
        write_uleb128(&mut mbody, u64::from(initial_pages));
        emit_section(&mut out, 5, &mbody);
    }
    // Section 6: Global (`__stack_pointer = WASM_STACK_SIZE` if imported, plus any defined globals)
    {
        let existing_global = non_custom_sections.iter().find(|s| s.id == 6);
        let mut g_entries: Vec<Vec<u8>> = Vec::new();
        if has_imported_stack_ptr {
            let mut sp = vec![0x7f, 0x01, 0x41]; // i32, mutable, i32.const
            write_sleb128(&mut sp, i64::from(WASM_STACK_SIZE));
            sp.push(0x0b); // end
            g_entries.push(sp);
        }
        if let Some(gsec) = existing_global {
            let mut gp = 0usize;
            let cnt = read_uleb128(&gsec.body, &mut gp)?;
            if cnt > 0 {
                // Append raw tail entries directly
                let raw_tail = &gsec.body[gp..];
                let mut gbody = Vec::new();
                write_uleb128(&mut gbody, cnt + g_entries.len() as u64);
                for e in &g_entries {
                    gbody.extend_from_slice(e);
                }
                gbody.extend_from_slice(raw_tail);
                emit_section(&mut out, 6, &gbody);
            }
        } else if !g_entries.is_empty() {
            let mut gbody = Vec::new();
            write_uleb128(&mut gbody, g_entries.len() as u64);
            for e in &g_entries {
                gbody.extend_from_slice(e);
            }
            emit_section(&mut out, 6, &gbody);
        }
    }
    // Section 7: Export (`memory` + all public/explicit exported functions)
    {
        let mut exports: Vec<(String, u8, u32)> = vec![("memory".to_owned(), 2, 0)];
        for sym in &symbols {
            if let WasmSym::Function { index, name, flags } = sym {
                if name.is_empty() || (flags & WASM_SYM_UNDEFINED) != 0 {
                    continue;
                }
                let explicitly_wanted = explicit_exports.contains(&name.as_str());
                let is_public = (flags & WASM_SYM_BINDING_LOCAL) == 0
                    && (flags & WASM_SYM_VISIBILITY_HIDDEN) == 0
                    && !name.starts_with("__");
                if explicitly_wanted || (explicit_exports.is_empty() && is_public) {
                    if !exports.iter().any(|(n, _, _)| n == name) {
                        exports.push((name.clone(), 0, *index));
                    }
                }
            }
        }
        let mut ebody = Vec::new();
        write_uleb128(&mut ebody, exports.len() as u64);
        for (name, kind, idx) in exports {
            write_uleb128(&mut ebody, name.len() as u64);
            ebody.extend_from_slice(name.as_bytes());
            ebody.push(kind);
            write_uleb128(&mut ebody, u64::from(idx));
        }
        emit_section(&mut out, 7, &ebody);
    }
    // Section 9: Elem
    if let Some(sec) = non_custom_sections.iter().find(|s| s.id == 9) {
        emit_section(&mut out, 9, &sec.body);
    }
    // Section 12: DataCount
    if !final_data_segs.is_empty() {
        let mut dc = Vec::new();
        write_uleb128(&mut dc, final_data_segs.len() as u64);
        emit_section(&mut out, 12, &dc);
    }
    // Section 10: Code (with relocations patched!)
    if let Some(sec) = non_custom_sections.iter().find(|s| s.id == 10) {
        emit_section(&mut out, 10, &sec.body);
    }
    // Section 11: Data (with segment base addresses relocated above `WASM_STACK_SIZE`!)
    if !final_data_segs.is_empty() {
        let mut dbody = Vec::new();
        write_uleb128(&mut dbody, final_data_segs.len() as u64);
        for seg in &final_data_segs {
            dbody.push(0x00); // active segment, memory 0
            dbody.push(0x41); // i32.const
            write_sleb128(&mut dbody, i64::from(seg.virtual_addr));
            dbody.push(0x0b); // end
            write_uleb128(&mut dbody, seg.bytes.len() as u64);
            dbody.extend_from_slice(&seg.bytes);
        }
        emit_section(&mut out, 11, &dbody);
    }

    Ok(out)
}

fn apply_reloc(buf: &mut [u8], rel: &RelocEntry, symbols: &[WasmSym]) -> Result<(), String> {
    let sym = symbols
        .get(rel.sym_idx)
        .ok_or_else(|| format!("relocation references out-of-bounds symbol {}", rel.sym_idx))?;

    match rel.kind {
        // R_WASM_FUNCTION_INDEX_LEB (0), R_WASM_TYPE_INDEX_LEB (6), R_WASM_GLOBAL_INDEX_LEB (7), R_WASM_TABLE_NUMBER_LEB (20)
        0 | 6 | 7 | 20 => {
            let idx = match sym {
                WasmSym::Function { index, .. }
                | WasmSym::Global { index }
                | WasmSym::Other { index } => *index,
                _ => 0,
            };
            write_padded_uleb128_5(&mut buf[rel.offset..rel.offset + 5], u64::from(idx));
        }
        // R_WASM_TABLE_INDEX_SLEB (1)
        1 => {
            let idx = match sym {
                WasmSym::Function { index, .. } | WasmSym::Other { index } => i64::from(*index),
                _ => 0,
            };
            write_padded_sleb128_5(&mut buf[rel.offset..rel.offset + 5], idx);
        }
        // R_WASM_TABLE_INDEX_I32 (2), R_WASM_GLOBAL_INDEX_I32 (13)
        2 | 13 => {
            let idx = match sym {
                WasmSym::Function { index, .. }
                | WasmSym::Global { index }
                | WasmSym::Other { index } => *index,
                _ => 0,
            };
            buf[rel.offset..rel.offset + 4].copy_from_slice(&idx.to_le_bytes());
        }
        // R_WASM_MEMORY_ADDR_LEB (3), R_WASM_MEMORY_ADDR_LOCREL_LEB (9)
        3 | 9 => {
            let base = match sym {
                WasmSym::Data { addr, .. } => i64::from(*addr),
                _ => 0,
            };
            let val = (base + rel.addend) as u64;
            write_padded_uleb128_5(&mut buf[rel.offset..rel.offset + 5], val);
        }
        // R_WASM_MEMORY_ADDR_SLEB (4)
        4 => {
            let base = match sym {
                WasmSym::Data { addr, .. } => i64::from(*addr),
                _ => 0,
            };
            write_padded_sleb128_5(&mut buf[rel.offset..rel.offset + 5], base + rel.addend);
        }
        // R_WASM_MEMORY_ADDR_I32 (5)
        5 => {
            let base = match sym {
                WasmSym::Data { addr, .. } => i64::from(*addr),
                _ => 0,
            };
            let val = (base + rel.addend) as u32;
            buf[rel.offset..rel.offset + 4].copy_from_slice(&val.to_le_bytes());
        }
        other => return Err(format!("unsupported WebAssembly relocation kind {other}")),
    }
    Ok(())
}

fn emit_section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    write_uleb128(out, body.len() as u64);
    out.extend_from_slice(body);
}

fn read_wasm_str(buf: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = read_uleb128(buf, pos)? as usize;
    if *pos + len > buf.len() {
        return Err("truncated wasm string".to_owned());
    }
    let s = std::str::from_utf8(&buf[*pos..*pos + len])
        .map_err(|_| "invalid UTF-8 in wasm symbol")?
        .to_owned();
    *pos += len;
    Ok(s)
}

fn read_uleb128(buf: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= buf.len() {
            return Err("unexpected EOF reading ULEB128".to_owned());
        }
        let byte = buf[*pos];
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn read_sleb128(buf: &[u8], pos: &mut usize) -> Result<i64, String> {
    let mut result = 0i64;
    let mut shift = 0u32;
    let mut byte;
    loop {
        if *pos >= buf.len() {
            return Err("unexpected EOF reading SLEB128".to_owned());
        }
        byte = buf[*pos];
        *pos += 1;
        result |= i64::from(byte & 0x7f) << shift;
        shift += 7;
        if (byte & 0x80) == 0 {
            break;
        }
    }
    if shift < 64 && (byte & 0x40) != 0 {
        result |= !0i64 << shift;
    }
    Ok(result)
}

fn write_uleb128(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut byte = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn write_sleb128(out: &mut Vec<u8>, mut val: i64) {
    loop {
        let byte = (val as u8) & 0x7f;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

fn write_padded_uleb128_5(dst: &mut [u8], mut val: u64) {
    for i in 0..5 {
        let mut byte = (val & 0x7f) as u8;
        val >>= 7;
        if i < 4 {
            byte |= 0x80;
        }
        dst[i] = byte;
    }
}

fn write_padded_sleb128_5(dst: &mut [u8], mut val: i64) {
    for i in 0..5 {
        let mut byte = (val as u8) & 0x7f;
        val >>= 7;
        if i < 4 {
            byte |= 0x80;
        }
        dst[i] = byte;
    }
}
