; Ferro Freestanding Zero-Import wasm32-unknown-unknown LLVM IR Runtime (~155 prod LOC).
; Boundary-tag coalescing allocator over @llvm.wasm.memory.grow.i32 + bulk memory + trap.
target datalayout = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20"
target triple = "wasm32-unknown-unknown"

@__heap_base = external global i8
@__fw_bump = private global i32 0, align 4
@__fw_free = private global i32 0, align 4

declare i32 @llvm.wasm.memory.size.i32(i32) nounwind readonly
declare i32 @llvm.wasm.memory.grow.i32(i32, i32) nounwind
declare void @llvm.memcpy.p0.p0.i32(ptr noalias nocapture writeonly, ptr noalias nocapture readonly, i32, i1 immarg)
declare void @llvm.memmove.p0.p0.i32(ptr nocapture writeonly, ptr nocapture readonly, i32, i1 immarg)
declare void @llvm.memset.p0.i32(ptr nocapture writeonly, i8, i32, i1 immarg)
declare void @llvm.trap() cold noreturn nounwind

; Header [blk+0]=sz|flags(1=USED,2=PREV_USED), [+4]=prev, [+8]=next, [+12]=magic(1110589772); footer [blk+sz-4]=sz.
define private void @__fw_unlink(i32 %blk) nounwind {
  %bp = inttoptr i32 %blk to ptr
  %pp = getelementptr inbounds i8, ptr %bp, i32 4
  %np = getelementptr inbounds i8, ptr %bp, i32 8
  %pr = load i32, ptr %pp, align 4
  %nx = load i32, ptr %np, align 4
  %hn = icmp ne i32 %nx, 0
  br i1 %hn, label %fn, label %cp
fn:
  %nxp = inttoptr i32 %nx to ptr
  %nxpp = getelementptr inbounds i8, ptr %nxp, i32 4
  store i32 %pr, ptr %nxpp, align 4
  br label %cp
cp:
  %hp = icmp ne i32 %pr, 0
  br i1 %hp, label %fp, label %fh
fp:
  %prp = inttoptr i32 %pr to ptr
  %prnp = getelementptr inbounds i8, ptr %prp, i32 8
  store i32 %nx, ptr %prnp, align 4
  ret void
fh:
  store i32 %nx, ptr @__fw_free, align 4
  ret void
}

define private void @__fw_insert(i32 %blk, i32 %sz) nounwind {
  %p = inttoptr i32 %blk to ptr
  %tag = or i32 %sz, 2
  store i32 %tag, ptr %p, align 4
  %mp = getelementptr inbounds i8, ptr %p, i32 12
  store i32 0, ptr %mp, align 4
  %old = load i32, ptr @__fw_free, align 4
  %pp = getelementptr inbounds i8, ptr %p, i32 4
  %np = getelementptr inbounds i8, ptr %p, i32 8
  store i32 0, ptr %pp, align 4
  store i32 %old, ptr %np, align 4
  store i32 %blk, ptr @__fw_free, align 4
  %foff = sub i32 %sz, 4
  %fp = getelementptr inbounds i8, ptr %p, i32 %foff
  store i32 %sz, ptr %fp, align 4
  %ho = icmp ne i32 %old, 0
  br i1 %ho, label %lo, label %mn
lo:
  %op = inttoptr i32 %old to ptr
  %opp = getelementptr inbounds i8, ptr %op, i32 4
  store i32 %blk, ptr %opp, align 4
  br label %mn
mn:
  %end = add i32 %blk, %sz
  %top = load i32, ptr @__fw_bump, align 4
  %hnx = icmp ult i32 %end, %top
  br i1 %hnx, label %cl, label %dn
cl:
  %nxp = inttoptr i32 %end to ptr
  %nt = load i32, ptr %nxp, align 4
  %nt2 = and i32 %nt, -3
  store i32 %nt2, ptr %nxp, align 4
  ret void
dn:
  ret void
}

define i32 @blood_alloc(i32 %len, i32 %align) nounwind {
  %rz = icmp eq i32 %len, 0
  %req = select i1 %rz, i32 1, i32 %len
  %rp = add i32 %req, 15
  %pay = and i32 %rp, -16
  %need = add i32 %pay, 16
  %head = load i32, ptr @__fw_free, align 4
  br label %scan
scan:
  %cur = phi i32 [ %head, %0 ], [ %next, %sn ]
  %none = icmp eq i32 %cur, 0
  br i1 %none, label %bump, label %chk
chk:
  %cp = inttoptr i32 %cur to ptr
  %ct = load i32, ptr %cp, align 4
  %csz = and i32 %ct, -16
  %fit = icmp uge i32 %csz, %need
  br i1 %fit, label %take, label %sn
sn:
  %cnp = getelementptr inbounds i8, ptr %cp, i32 8
  %next = load i32, ptr %cnp, align 4
  br label %scan
take:
  call void @__fw_unlink(i32 %cur)
  %rem = sub i32 %csz, %need
  %spl = icmp uge i32 %rem, 32
  %asz = select i1 %spl, i32 %need, i32 %csz
  %at = or i32 %asz, 3
  store i32 %at, ptr %cp, align 4
  %mp = getelementptr inbounds i8, ptr %cp, i32 12
  store i32 1110589772, ptr %mp, align 4
  br i1 %spl, label %ds, label %mu
ds:
  %sblk = add i32 %cur, %need
  call void @__fw_insert(i32 %sblk, i32 %rem)
  br label %rt
mu:
  %aend = add i32 %cur, %asz
  %t0 = load i32, ptr @__fw_bump, align 4
  %hnx = icmp ult i32 %aend, %t0
  br i1 %hnx, label %spu, label %rt
spu:
  %nxp = inttoptr i32 %aend to ptr
  %nt = load i32, ptr %nxp, align 4
  %nt2 = or i32 %nt, 2
  store i32 %nt2, ptr %nxp, align 4
  br label %rt
rt:
  %up = add i32 %cur, 16
  ret i32 %up
bump:
  %t1 = load i32, ptr @__fw_bump, align 4
  %ui = icmp eq i32 %t1, 0
  %hb = ptrtoint ptr @__heap_base to i32
  %hb1 = add i32 %hb, 15
  %hba = and i32 %hb1, -16
  %base = select i1 %ui, i32 %hba, i32 %t1
  %end = add i32 %base, %need
  %pgs = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %have = shl i32 %pgs, 16
  %ok = icmp ule i32 %end, %have
  br i1 %ok, label %cmt, label %grow
grow:
  %df = sub i32 %end, %have
  %ad = add i32 %df, 65535
  %wn = lshr i32 %ad, 16
  %gr = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %wn)
  %gd = icmp ne i32 %gr, -1
  br i1 %gd, label %cmt, label %oom
cmt:
  store i32 %end, ptr @__fw_bump, align 4
  %bp = inttoptr i32 %base to ptr
  %bt = or i32 %need, 3
  store i32 %bt, ptr %bp, align 4
  %bmp = getelementptr inbounds i8, ptr %bp, i32 12
  store i32 1110589772, ptr %bmp, align 4
  %bu = add i32 %base, 16
  ret i32 %bu
oom:
  ret i32 0
}

define void @blood_free(i32 %ptr, i32 %len) nounwind {
  %iz = icmp eq i32 %ptr, 0
  br i1 %iz, label %dn, label %val
val:
  %blk = sub i32 %ptr, 16
  %bp = inttoptr i32 %blk to ptr
  %mp = getelementptr inbounds i8, ptr %bp, i32 12
  %mg = load i32, ptr %mp, align 4
  %ok = icmp eq i32 %mg, 1110589772
  br i1 %ok, label %fok, label %bad
fok:
  store i32 0, ptr %mp, align 4
  %tag = load i32, ptr %bp, align 4
  %sz = and i32 %tag, -16
  %pu = and i32 %tag, 2
  %cp = icmp eq i32 %pu, 0
  br i1 %cp, label %mp0, label %cn
mp0:
  %fa = sub i32 %blk, 4
  %fp = inttoptr i32 %fa to ptr
  %psz = load i32, ptr %fp, align 4
  %pblk = sub i32 %blk, %psz
  call void @__fw_unlink(i32 %pblk)
  %mszp = add i32 %sz, %psz
  br label %cn
cn:
  %mblk = phi i32 [ %pblk, %mp0 ], [ %blk, %fok ]
  %msz = phi i32 [ %mszp, %mp0 ], [ %sz, %fok ]
  %nx = add i32 %mblk, %msz
  %top = load i32, ptr @__fw_bump, align 4
  %hn = icmp ult i32 %nx, %top
  br i1 %hn, label %rn, label %fin
rn:
  %np = inttoptr i32 %nx to ptr
  %nt = load i32, ptr %np, align 4
  %nu = and i32 %nt, 1
  %mn = icmp eq i32 %nu, 0
  br i1 %mn, label %mn0, label %fin
mn0:
  %nsz = and i32 %nt, -16
  call void @__fw_unlink(i32 %nx)
  %fszn = add i32 %msz, %nsz
  br label %fin
fin:
  %fsz = phi i32 [ %fszn, %mn0 ], [ %msz, %cn ], [ %msz, %rn ]
  tail call void @__fw_insert(i32 %mblk, i32 %fsz)
  ret void
bad:
  call void @llvm.trap()
  unreachable
dn:
  ret void
}

define i32 @bench_alloc(i32 %len) nounwind { %p = tail call i32 @blood_alloc(i32 %len, i32 16) ret i32 %p }
define void @bench_free(i32 %ptr, i32 %len) nounwind { tail call void @blood_free(i32 %ptr, i32 %len) ret void }
define void @ferro_trap(i32 %code) cold noreturn nounwind { call void @llvm.trap() unreachable }
define void @ferro_memcpy(ptr %d, ptr %s, i32 %n) nounwind { call void @llvm.memcpy.p0.p0.i32(ptr %d, ptr %s, i32 %n, i1 false) ret void }
define void @ferro_memmove(ptr %d, ptr %s, i32 %n) nounwind { call void @llvm.memmove.p0.p0.i32(ptr %d, ptr %s, i32 %n, i1 false) ret void }
define void @ferro_memset(ptr %d, i8 %v, i32 %n) nounwind { call void @llvm.memset.p0.i32(ptr %d, i8 %v, i32 %n, i1 false) ret void }
