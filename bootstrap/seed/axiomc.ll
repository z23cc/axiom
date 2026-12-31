; Emitted by Axiom Self-Hosting Compiler (axiomc_self.ax)
declare i64 @axiom_str_len(ptr)
declare i64 @axiom_str_byte_at(ptr, i64)
declare i8 @axiom_str_eq_slice(ptr, i64, i64, ptr)
declare i8 @axiom_str_slice_eq(ptr, i64, i64, i64, i64)
declare i64 @axiom_io_argc()
declare ptr @axiom_io_arg(i64)
declare ptr @axiom_io_read_file(ptr)
declare ptr @axiom_io_read_sibling(ptr, ptr, i64, i64)
declare i64 @axiom_io_check_z3_buf()
declare void @axiom_io_exit(i64)
declare void @axiom_out_reset()
declare i64 @axiom_out_len()
declare ptr @axiom_out_snapshot()
declare void @axiom_out_str(ptr)
declare void @axiom_out_u64(i64)
declare void @axiom_out_byte(i64)
declare void @axiom_out_slice(ptr, i64, i64)
declare void @axiom_out_sign_macho(i64)
declare void @axiom_out_append_cert(ptr, i64)
declare i8 @axiom_out_write_file(ptr)
declare i8 @axiom_out_write_exec_file(ptr)
declare ptr @axiom_vec_new()
declare void @axiom_vec_push(ptr, i64)
declare i64 @axiom_vec_get(ptr, i64)
declare void @axiom_vec_set(ptr, i64, i64)
declare i64 @axiom_vec_len(ptr)
declare i64 @axiom_vec_pop(ptr)
declare i64 @axiom_vec_sum(ptr)
declare ptr @axiom_map_new()
declare void @axiom_map_set(ptr, i64, i64)
declare i64 @axiom_map_get(ptr, i64)
declare i8 @axiom_map_has(ptr, i64)
declare i64 @axiom_map_len(ptr)
declare void @axiom_map_remove(ptr, i64)
declare i32 @printf(ptr, ...)
declare ptr @axiom_realloc_aligned(ptr, i64, i64)
declare void @axiom_io_set_args(i32, ptr)
declare void @axiom_arena_enter()
declare void @axiom_arena_exit()
declare void @axiom_fault(i32) noreturn
@.s1_fmt = private unnamed_addr constant [29 x i8] c"[Axiom Stage-1 Native] %llu\0A\00"
@.s1_u64 = private unnamed_addr constant [5 x i8] c"%llu\00"
@.s1_str = private unnamed_addr constant [3 x i8] c"%s\00"
@.s1_true = private unnamed_addr constant [5 x i8] c"true\00"
@.s1_false = private unnamed_addr constant [6 x i8] c"false\00"
@.s1_sp = private unnamed_addr constant [2 x i8] c" \00"
@.s1_nl = private unnamed_addr constant [2 x i8] c"\0A\00"

declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)
define internal i64 @ax.add(i64 %a, i64 %b) alwaysinline {
  %p = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %a, i64 %b)
  %v = extractvalue { i64, i1 } %p, 0
  %o = extractvalue { i64, i1 } %p, 1
  br i1 %o, label %bad, label %ok
bad:
  call void @axiom_fault(i32 1)
  unreachable
ok:
  ret i64 %v
}
declare { i64, i1 } @llvm.usub.with.overflow.i64(i64, i64)
define internal i64 @ax.sub(i64 %a, i64 %b) alwaysinline {
  %p = call { i64, i1 } @llvm.usub.with.overflow.i64(i64 %a, i64 %b)
  %v = extractvalue { i64, i1 } %p, 0
  %o = extractvalue { i64, i1 } %p, 1
  br i1 %o, label %bad, label %ok
bad:
  call void @axiom_fault(i32 2)
  unreachable
ok:
  ret i64 %v
}
declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)
define internal i64 @ax.mul(i64 %a, i64 %b) alwaysinline {
  %p = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %a, i64 %b)
  %v = extractvalue { i64, i1 } %p, 0
  %o = extractvalue { i64, i1 } %p, 1
  br i1 %o, label %bad, label %ok
bad:
  call void @axiom_fault(i32 1)
  unreachable
ok:
  ret i64 %v
}
define internal i64 @ax.div(i64 %a, i64 %b) alwaysinline {
  %z = icmp eq i64 %b, 0
  br i1 %z, label %bad, label %ok
bad:
  call void @axiom_fault(i32 3)
  unreachable
ok:
  %v = udiv i64 %a, %b
  ret i64 %v
}
define internal i64 @ax.rem(i64 %a, i64 %b) alwaysinline {
  %z = icmp eq i64 %b, 0
  br i1 %z, label %bad, label %ok
bad:
  call void @axiom_fault(i32 3)
  unreachable
ok:
  %v = urem i64 %a, %b
  ret i64 %v
}
define internal ptr @ax.cell(ptr %col, ptr %len, i64 %i) alwaysinline {
  %n = load i64, ptr %len
  %in = icmp ult i64 %i, %n
  br i1 %in, label %ok, label %bad
bad:
  call void @axiom_fault(i32 4)
  unreachable
ok:
  %b = load ptr, ptr %col
  %g = getelementptr inbounds i64, ptr %b, i64 %i
  ret ptr %g
}

@tbl.State.len = internal global i64 0
@tbl.State.cap = internal global i64 0
@tbl.State.col0 = internal global ptr null
@tbl.State.col1 = internal global ptr null
@tbl.State.col2 = internal global ptr null
@tbl.State.col3 = internal global ptr null
@tbl.State.col4 = internal global ptr null
@tbl.State.col5 = internal global ptr null
@tbl.State.col6 = internal global ptr null
@tbl.State.col7 = internal global ptr null
@tbl.State.col8 = internal global ptr null
@tbl.State.col9 = internal global ptr null
@tbl.State.col10 = internal global ptr null
@tbl.State.col11 = internal global ptr null
@tbl.State.col12 = internal global ptr null
define internal i64 @tbl.State.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5, i64 %c6, i64 %c7, i64 %c8, i64 %c9, i64 %c10, i64 %c11, i64 %c12) {
entry:
  %len = load i64, ptr @tbl.State.len
  %cap = load i64, ptr @tbl.State.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.State.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.State.col0
  %o1 = load ptr, ptr @tbl.State.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.State.col1
  %o2 = load ptr, ptr @tbl.State.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.State.col2
  %o3 = load ptr, ptr @tbl.State.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.State.col3
  %o4 = load ptr, ptr @tbl.State.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.State.col4
  %o5 = load ptr, ptr @tbl.State.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.State.col5
  %o6 = load ptr, ptr @tbl.State.col6
  %n6 = call ptr @axiom_realloc_aligned(ptr %o6, i64 %ob, i64 %nb)
  store ptr %n6, ptr @tbl.State.col6
  %o7 = load ptr, ptr @tbl.State.col7
  %n7 = call ptr @axiom_realloc_aligned(ptr %o7, i64 %ob, i64 %nb)
  store ptr %n7, ptr @tbl.State.col7
  %o8 = load ptr, ptr @tbl.State.col8
  %n8 = call ptr @axiom_realloc_aligned(ptr %o8, i64 %ob, i64 %nb)
  store ptr %n8, ptr @tbl.State.col8
  %o9 = load ptr, ptr @tbl.State.col9
  %n9 = call ptr @axiom_realloc_aligned(ptr %o9, i64 %ob, i64 %nb)
  store ptr %n9, ptr @tbl.State.col9
  %o10 = load ptr, ptr @tbl.State.col10
  %n10 = call ptr @axiom_realloc_aligned(ptr %o10, i64 %ob, i64 %nb)
  store ptr %n10, ptr @tbl.State.col10
  %o11 = load ptr, ptr @tbl.State.col11
  %n11 = call ptr @axiom_realloc_aligned(ptr %o11, i64 %ob, i64 %nb)
  store ptr %n11, ptr @tbl.State.col11
  %o12 = load ptr, ptr @tbl.State.col12
  %n12 = call ptr @axiom_realloc_aligned(ptr %o12, i64 %ob, i64 %nb)
  store ptr %n12, ptr @tbl.State.col12
  store i64 %new, ptr @tbl.State.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.State.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.State.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.State.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.State.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.State.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.State.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %p6 = load ptr, ptr @tbl.State.col6
  %g6 = getelementptr inbounds i64, ptr %p6, i64 %len
  store i64 %c6, ptr %g6
  %p7 = load ptr, ptr @tbl.State.col7
  %g7 = getelementptr inbounds i64, ptr %p7, i64 %len
  store i64 %c7, ptr %g7
  %p8 = load ptr, ptr @tbl.State.col8
  %g8 = getelementptr inbounds i64, ptr %p8, i64 %len
  store i64 %c8, ptr %g8
  %p9 = load ptr, ptr @tbl.State.col9
  %g9 = getelementptr inbounds i64, ptr %p9, i64 %len
  store i64 %c9, ptr %g9
  %p10 = load ptr, ptr @tbl.State.col10
  %g10 = getelementptr inbounds i64, ptr %p10, i64 %len
  store i64 %c10, ptr %g10
  %p11 = load ptr, ptr @tbl.State.col11
  %g11 = getelementptr inbounds i64, ptr %p11, i64 %len
  store i64 %c11, ptr %g11
  %p12 = load ptr, ptr @tbl.State.col12
  %g12 = getelementptr inbounds i64, ptr %p12, i64 %len
  store i64 %c12, ptr %g12
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.State.len
  ret i64 %len
}

@tbl.Words.len = internal global i64 0
@tbl.Words.cap = internal global i64 0
@tbl.Words.col0 = internal global ptr null
@tbl.Words.col1 = internal global ptr null
define internal i64 @tbl.Words.insert(i64 %c0, i64 %c1) {
entry:
  %len = load i64, ptr @tbl.Words.len
  %cap = load i64, ptr @tbl.Words.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Words.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Words.col0
  %o1 = load ptr, ptr @tbl.Words.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Words.col1
  store i64 %new, ptr @tbl.Words.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Words.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Words.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Words.len
  ret i64 %len
}

@tbl.Symbols.len = internal global i64 0
@tbl.Symbols.cap = internal global i64 0
@tbl.Symbols.col0 = internal global ptr null
@tbl.Symbols.col1 = internal global ptr null
@tbl.Symbols.col2 = internal global ptr null
define internal i64 @tbl.Symbols.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Symbols.len
  %cap = load i64, ptr @tbl.Symbols.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Symbols.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Symbols.col0
  %o1 = load ptr, ptr @tbl.Symbols.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Symbols.col1
  %o2 = load ptr, ptr @tbl.Symbols.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Symbols.col2
  store i64 %new, ptr @tbl.Symbols.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Symbols.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Symbols.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Symbols.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Symbols.len
  ret i64 %len
}

@tbl.Types.len = internal global i64 0
@tbl.Types.cap = internal global i64 0
@tbl.Types.col0 = internal global ptr null
@tbl.Types.col1 = internal global ptr null
@tbl.Types.col2 = internal global ptr null
define internal i64 @tbl.Types.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Types.len
  %cap = load i64, ptr @tbl.Types.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Types.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Types.col0
  %o1 = load ptr, ptr @tbl.Types.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Types.col1
  %o2 = load ptr, ptr @tbl.Types.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Types.col2
  store i64 %new, ptr @tbl.Types.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Types.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Types.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Types.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Types.len
  ret i64 %len
}

@tbl.Methods.len = internal global i64 0
@tbl.Methods.cap = internal global i64 0
@tbl.Methods.col0 = internal global ptr null
@tbl.Methods.col1 = internal global ptr null
@tbl.Methods.col2 = internal global ptr null
@tbl.Methods.col3 = internal global ptr null
@tbl.Methods.col4 = internal global ptr null
@tbl.Methods.col5 = internal global ptr null
@tbl.Methods.col6 = internal global ptr null
define internal i64 @tbl.Methods.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5, i64 %c6) {
entry:
  %len = load i64, ptr @tbl.Methods.len
  %cap = load i64, ptr @tbl.Methods.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Methods.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Methods.col0
  %o1 = load ptr, ptr @tbl.Methods.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Methods.col1
  %o2 = load ptr, ptr @tbl.Methods.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Methods.col2
  %o3 = load ptr, ptr @tbl.Methods.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.Methods.col3
  %o4 = load ptr, ptr @tbl.Methods.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.Methods.col4
  %o5 = load ptr, ptr @tbl.Methods.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.Methods.col5
  %o6 = load ptr, ptr @tbl.Methods.col6
  %n6 = call ptr @axiom_realloc_aligned(ptr %o6, i64 %ob, i64 %nb)
  store ptr %n6, ptr @tbl.Methods.col6
  store i64 %new, ptr @tbl.Methods.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Methods.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Methods.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Methods.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.Methods.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.Methods.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.Methods.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %p6 = load ptr, ptr @tbl.Methods.col6
  %g6 = getelementptr inbounds i64, ptr %p6, i64 %len
  store i64 %c6, ptr %g6
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Methods.len
  ret i64 %len
}

@tbl.Constructs.len = internal global i64 0
@tbl.Constructs.cap = internal global i64 0
@tbl.Constructs.col0 = internal global ptr null
@tbl.Constructs.col1 = internal global ptr null
@tbl.Constructs.col2 = internal global ptr null
@tbl.Constructs.col3 = internal global ptr null
@tbl.Constructs.col4 = internal global ptr null
@tbl.Constructs.col5 = internal global ptr null
@tbl.Constructs.col6 = internal global ptr null
define internal i64 @tbl.Constructs.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5, i64 %c6) {
entry:
  %len = load i64, ptr @tbl.Constructs.len
  %cap = load i64, ptr @tbl.Constructs.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Constructs.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Constructs.col0
  %o1 = load ptr, ptr @tbl.Constructs.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Constructs.col1
  %o2 = load ptr, ptr @tbl.Constructs.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Constructs.col2
  %o3 = load ptr, ptr @tbl.Constructs.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.Constructs.col3
  %o4 = load ptr, ptr @tbl.Constructs.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.Constructs.col4
  %o5 = load ptr, ptr @tbl.Constructs.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.Constructs.col5
  %o6 = load ptr, ptr @tbl.Constructs.col6
  %n6 = call ptr @axiom_realloc_aligned(ptr %o6, i64 %ob, i64 %nb)
  store ptr %n6, ptr @tbl.Constructs.col6
  store i64 %new, ptr @tbl.Constructs.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Constructs.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Constructs.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Constructs.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.Constructs.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.Constructs.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.Constructs.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %p6 = load ptr, ptr @tbl.Constructs.col6
  %g6 = getelementptr inbounds i64, ptr %p6, i64 %len
  store i64 %c6, ptr %g6
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Constructs.len
  ret i64 %len
}

@tbl.LoadedMods.len = internal global i64 0
@tbl.LoadedMods.cap = internal global i64 0
@tbl.LoadedMods.col0 = internal global ptr null
@tbl.LoadedMods.col1 = internal global ptr null
@tbl.LoadedMods.col2 = internal global ptr null
@tbl.LoadedMods.col3 = internal global ptr null
define internal i64 @tbl.LoadedMods.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3) {
entry:
  %len = load i64, ptr @tbl.LoadedMods.len
  %cap = load i64, ptr @tbl.LoadedMods.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.LoadedMods.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.LoadedMods.col0
  %o1 = load ptr, ptr @tbl.LoadedMods.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.LoadedMods.col1
  %o2 = load ptr, ptr @tbl.LoadedMods.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.LoadedMods.col2
  %o3 = load ptr, ptr @tbl.LoadedMods.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.LoadedMods.col3
  store i64 %new, ptr @tbl.LoadedMods.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.LoadedMods.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.LoadedMods.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.LoadedMods.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.LoadedMods.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.LoadedMods.len
  ret i64 %len
}

@tbl.Tokens.len = internal global i64 0
@tbl.Tokens.cap = internal global i64 0
@tbl.Tokens.col0 = internal global ptr null
@tbl.Tokens.col1 = internal global ptr null
@tbl.Tokens.col2 = internal global ptr null
@tbl.Tokens.col3 = internal global ptr null
define internal i64 @tbl.Tokens.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3) {
entry:
  %len = load i64, ptr @tbl.Tokens.len
  %cap = load i64, ptr @tbl.Tokens.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Tokens.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Tokens.col0
  %o1 = load ptr, ptr @tbl.Tokens.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Tokens.col1
  %o2 = load ptr, ptr @tbl.Tokens.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Tokens.col2
  %o3 = load ptr, ptr @tbl.Tokens.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.Tokens.col3
  store i64 %new, ptr @tbl.Tokens.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Tokens.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Tokens.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Tokens.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.Tokens.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Tokens.len
  ret i64 %len
}

@tbl.AstNodes.len = internal global i64 0
@tbl.AstNodes.cap = internal global i64 0
@tbl.AstNodes.col0 = internal global ptr null
@tbl.AstNodes.col1 = internal global ptr null
@tbl.AstNodes.col2 = internal global ptr null
@tbl.AstNodes.col3 = internal global ptr null
@tbl.AstNodes.col4 = internal global ptr null
@tbl.AstNodes.col5 = internal global ptr null
@tbl.AstNodes.col6 = internal global ptr null
@tbl.AstNodes.col7 = internal global ptr null
@tbl.AstNodes.col8 = internal global ptr null
define internal i64 @tbl.AstNodes.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5, i64 %c6, i64 %c7, i64 %c8) {
entry:
  %len = load i64, ptr @tbl.AstNodes.len
  %cap = load i64, ptr @tbl.AstNodes.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.AstNodes.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.AstNodes.col0
  %o1 = load ptr, ptr @tbl.AstNodes.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.AstNodes.col1
  %o2 = load ptr, ptr @tbl.AstNodes.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.AstNodes.col2
  %o3 = load ptr, ptr @tbl.AstNodes.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.AstNodes.col3
  %o4 = load ptr, ptr @tbl.AstNodes.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.AstNodes.col4
  %o5 = load ptr, ptr @tbl.AstNodes.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.AstNodes.col5
  %o6 = load ptr, ptr @tbl.AstNodes.col6
  %n6 = call ptr @axiom_realloc_aligned(ptr %o6, i64 %ob, i64 %nb)
  store ptr %n6, ptr @tbl.AstNodes.col6
  %o7 = load ptr, ptr @tbl.AstNodes.col7
  %n7 = call ptr @axiom_realloc_aligned(ptr %o7, i64 %ob, i64 %nb)
  store ptr %n7, ptr @tbl.AstNodes.col7
  %o8 = load ptr, ptr @tbl.AstNodes.col8
  %n8 = call ptr @axiom_realloc_aligned(ptr %o8, i64 %ob, i64 %nb)
  store ptr %n8, ptr @tbl.AstNodes.col8
  store i64 %new, ptr @tbl.AstNodes.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.AstNodes.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.AstNodes.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.AstNodes.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.AstNodes.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.AstNodes.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.AstNodes.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %p6 = load ptr, ptr @tbl.AstNodes.col6
  %g6 = getelementptr inbounds i64, ptr %p6, i64 %len
  store i64 %c6, ptr %g6
  %p7 = load ptr, ptr @tbl.AstNodes.col7
  %g7 = getelementptr inbounds i64, ptr %p7, i64 %len
  store i64 %c7, ptr %g7
  %p8 = load ptr, ptr @tbl.AstNodes.col8
  %g8 = getelementptr inbounds i64, ptr %p8, i64 %len
  store i64 %c8, ptr %g8
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.AstNodes.len
  ret i64 %len
}

@tbl.ListItems.len = internal global i64 0
@tbl.ListItems.cap = internal global i64 0
@tbl.ListItems.col0 = internal global ptr null
@tbl.ListItems.col1 = internal global ptr null
define internal i64 @tbl.ListItems.insert(i64 %c0, i64 %c1) {
entry:
  %len = load i64, ptr @tbl.ListItems.len
  %cap = load i64, ptr @tbl.ListItems.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.ListItems.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.ListItems.col0
  %o1 = load ptr, ptr @tbl.ListItems.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.ListItems.col1
  store i64 %new, ptr @tbl.ListItems.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.ListItems.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.ListItems.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.ListItems.len
  ret i64 %len
}

@tbl.Params.len = internal global i64 0
@tbl.Params.cap = internal global i64 0
@tbl.Params.col0 = internal global ptr null
@tbl.Params.col1 = internal global ptr null
@tbl.Params.col2 = internal global ptr null
define internal i64 @tbl.Params.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Params.len
  %cap = load i64, ptr @tbl.Params.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Params.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Params.col0
  %o1 = load ptr, ptr @tbl.Params.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Params.col1
  %o2 = load ptr, ptr @tbl.Params.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Params.col2
  store i64 %new, ptr @tbl.Params.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Params.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Params.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Params.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Params.len
  ret i64 %len
}

@tbl.Fns.len = internal global i64 0
@tbl.Fns.cap = internal global i64 0
@tbl.Fns.col0 = internal global ptr null
@tbl.Fns.col1 = internal global ptr null
@tbl.Fns.col2 = internal global ptr null
@tbl.Fns.col3 = internal global ptr null
@tbl.Fns.col4 = internal global ptr null
@tbl.Fns.col5 = internal global ptr null
@tbl.Fns.col6 = internal global ptr null
@tbl.Fns.col7 = internal global ptr null
@tbl.Fns.col8 = internal global ptr null
@tbl.Fns.col9 = internal global ptr null
@tbl.Fns.col10 = internal global ptr null
@tbl.Fns.col11 = internal global ptr null
@tbl.Fns.col12 = internal global ptr null
@tbl.Fns.col13 = internal global ptr null
@tbl.Fns.col14 = internal global ptr null
define internal i64 @tbl.Fns.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5, i64 %c6, i64 %c7, i64 %c8, i64 %c9, i64 %c10, i64 %c11, i64 %c12, i64 %c13, i64 %c14) {
entry:
  %len = load i64, ptr @tbl.Fns.len
  %cap = load i64, ptr @tbl.Fns.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Fns.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Fns.col0
  %o1 = load ptr, ptr @tbl.Fns.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Fns.col1
  %o2 = load ptr, ptr @tbl.Fns.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Fns.col2
  %o3 = load ptr, ptr @tbl.Fns.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.Fns.col3
  %o4 = load ptr, ptr @tbl.Fns.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.Fns.col4
  %o5 = load ptr, ptr @tbl.Fns.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.Fns.col5
  %o6 = load ptr, ptr @tbl.Fns.col6
  %n6 = call ptr @axiom_realloc_aligned(ptr %o6, i64 %ob, i64 %nb)
  store ptr %n6, ptr @tbl.Fns.col6
  %o7 = load ptr, ptr @tbl.Fns.col7
  %n7 = call ptr @axiom_realloc_aligned(ptr %o7, i64 %ob, i64 %nb)
  store ptr %n7, ptr @tbl.Fns.col7
  %o8 = load ptr, ptr @tbl.Fns.col8
  %n8 = call ptr @axiom_realloc_aligned(ptr %o8, i64 %ob, i64 %nb)
  store ptr %n8, ptr @tbl.Fns.col8
  %o9 = load ptr, ptr @tbl.Fns.col9
  %n9 = call ptr @axiom_realloc_aligned(ptr %o9, i64 %ob, i64 %nb)
  store ptr %n9, ptr @tbl.Fns.col9
  %o10 = load ptr, ptr @tbl.Fns.col10
  %n10 = call ptr @axiom_realloc_aligned(ptr %o10, i64 %ob, i64 %nb)
  store ptr %n10, ptr @tbl.Fns.col10
  %o11 = load ptr, ptr @tbl.Fns.col11
  %n11 = call ptr @axiom_realloc_aligned(ptr %o11, i64 %ob, i64 %nb)
  store ptr %n11, ptr @tbl.Fns.col11
  %o12 = load ptr, ptr @tbl.Fns.col12
  %n12 = call ptr @axiom_realloc_aligned(ptr %o12, i64 %ob, i64 %nb)
  store ptr %n12, ptr @tbl.Fns.col12
  %o13 = load ptr, ptr @tbl.Fns.col13
  %n13 = call ptr @axiom_realloc_aligned(ptr %o13, i64 %ob, i64 %nb)
  store ptr %n13, ptr @tbl.Fns.col13
  %o14 = load ptr, ptr @tbl.Fns.col14
  %n14 = call ptr @axiom_realloc_aligned(ptr %o14, i64 %ob, i64 %nb)
  store ptr %n14, ptr @tbl.Fns.col14
  store i64 %new, ptr @tbl.Fns.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Fns.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Fns.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Fns.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.Fns.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.Fns.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.Fns.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %p6 = load ptr, ptr @tbl.Fns.col6
  %g6 = getelementptr inbounds i64, ptr %p6, i64 %len
  store i64 %c6, ptr %g6
  %p7 = load ptr, ptr @tbl.Fns.col7
  %g7 = getelementptr inbounds i64, ptr %p7, i64 %len
  store i64 %c7, ptr %g7
  %p8 = load ptr, ptr @tbl.Fns.col8
  %g8 = getelementptr inbounds i64, ptr %p8, i64 %len
  store i64 %c8, ptr %g8
  %p9 = load ptr, ptr @tbl.Fns.col9
  %g9 = getelementptr inbounds i64, ptr %p9, i64 %len
  store i64 %c9, ptr %g9
  %p10 = load ptr, ptr @tbl.Fns.col10
  %g10 = getelementptr inbounds i64, ptr %p10, i64 %len
  store i64 %c10, ptr %g10
  %p11 = load ptr, ptr @tbl.Fns.col11
  %g11 = getelementptr inbounds i64, ptr %p11, i64 %len
  store i64 %c11, ptr %g11
  %p12 = load ptr, ptr @tbl.Fns.col12
  %g12 = getelementptr inbounds i64, ptr %p12, i64 %len
  store i64 %c12, ptr %g12
  %p13 = load ptr, ptr @tbl.Fns.col13
  %g13 = getelementptr inbounds i64, ptr %p13, i64 %len
  store i64 %c13, ptr %g13
  %p14 = load ptr, ptr @tbl.Fns.col14
  %g14 = getelementptr inbounds i64, ptr %p14, i64 %len
  store i64 %c14, ptr %g14
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Fns.len
  ret i64 %len
}

@tbl.Tables.len = internal global i64 0
@tbl.Tables.cap = internal global i64 0
@tbl.Tables.col0 = internal global ptr null
@tbl.Tables.col1 = internal global ptr null
@tbl.Tables.col2 = internal global ptr null
define internal i64 @tbl.Tables.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Tables.len
  %cap = load i64, ptr @tbl.Tables.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Tables.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Tables.col0
  %o1 = load ptr, ptr @tbl.Tables.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Tables.col1
  %o2 = load ptr, ptr @tbl.Tables.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Tables.col2
  store i64 %new, ptr @tbl.Tables.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Tables.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Tables.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Tables.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Tables.len
  ret i64 %len
}

@tbl.Traits.len = internal global i64 0
@tbl.Traits.cap = internal global i64 0
@tbl.Traits.col0 = internal global ptr null
define internal i64 @tbl.Traits.insert(i64 %c0) {
entry:
  %len = load i64, ptr @tbl.Traits.len
  %cap = load i64, ptr @tbl.Traits.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Traits.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Traits.col0
  store i64 %new, ptr @tbl.Traits.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Traits.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Traits.len
  ret i64 %len
}

@tbl.TraitFns.len = internal global i64 0
@tbl.TraitFns.cap = internal global i64 0
@tbl.TraitFns.col0 = internal global ptr null
@tbl.TraitFns.col1 = internal global ptr null
@tbl.TraitFns.col2 = internal global ptr null
@tbl.TraitFns.col3 = internal global ptr null
@tbl.TraitFns.col4 = internal global ptr null
define internal i64 @tbl.TraitFns.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4) {
entry:
  %len = load i64, ptr @tbl.TraitFns.len
  %cap = load i64, ptr @tbl.TraitFns.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.TraitFns.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.TraitFns.col0
  %o1 = load ptr, ptr @tbl.TraitFns.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.TraitFns.col1
  %o2 = load ptr, ptr @tbl.TraitFns.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.TraitFns.col2
  %o3 = load ptr, ptr @tbl.TraitFns.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.TraitFns.col3
  %o4 = load ptr, ptr @tbl.TraitFns.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.TraitFns.col4
  store i64 %new, ptr @tbl.TraitFns.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.TraitFns.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.TraitFns.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.TraitFns.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.TraitFns.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.TraitFns.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.TraitFns.len
  ret i64 %len
}

@tbl.Impls.len = internal global i64 0
@tbl.Impls.cap = internal global i64 0
@tbl.Impls.col0 = internal global ptr null
@tbl.Impls.col1 = internal global ptr null
define internal i64 @tbl.Impls.insert(i64 %c0, i64 %c1) {
entry:
  %len = load i64, ptr @tbl.Impls.len
  %cap = load i64, ptr @tbl.Impls.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Impls.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Impls.col0
  %o1 = load ptr, ptr @tbl.Impls.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Impls.col1
  store i64 %new, ptr @tbl.Impls.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Impls.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Impls.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Impls.len
  ret i64 %len
}

@tbl.SymTab.len = internal global i64 0
@tbl.SymTab.cap = internal global i64 0
@tbl.SymTab.col0 = internal global ptr null
@tbl.SymTab.col1 = internal global ptr null
@tbl.SymTab.col2 = internal global ptr null
@tbl.SymTab.col3 = internal global ptr null
@tbl.SymTab.col4 = internal global ptr null
@tbl.SymTab.col5 = internal global ptr null
define internal i64 @tbl.SymTab.insert(i64 %c0, i64 %c1, i64 %c2, i64 %c3, i64 %c4, i64 %c5) {
entry:
  %len = load i64, ptr @tbl.SymTab.len
  %cap = load i64, ptr @tbl.SymTab.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.SymTab.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.SymTab.col0
  %o1 = load ptr, ptr @tbl.SymTab.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.SymTab.col1
  %o2 = load ptr, ptr @tbl.SymTab.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.SymTab.col2
  %o3 = load ptr, ptr @tbl.SymTab.col3
  %n3 = call ptr @axiom_realloc_aligned(ptr %o3, i64 %ob, i64 %nb)
  store ptr %n3, ptr @tbl.SymTab.col3
  %o4 = load ptr, ptr @tbl.SymTab.col4
  %n4 = call ptr @axiom_realloc_aligned(ptr %o4, i64 %ob, i64 %nb)
  store ptr %n4, ptr @tbl.SymTab.col4
  %o5 = load ptr, ptr @tbl.SymTab.col5
  %n5 = call ptr @axiom_realloc_aligned(ptr %o5, i64 %ob, i64 %nb)
  store ptr %n5, ptr @tbl.SymTab.col5
  store i64 %new, ptr @tbl.SymTab.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.SymTab.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.SymTab.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.SymTab.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %p3 = load ptr, ptr @tbl.SymTab.col3
  %g3 = getelementptr inbounds i64, ptr %p3, i64 %len
  store i64 %c3, ptr %g3
  %p4 = load ptr, ptr @tbl.SymTab.col4
  %g4 = getelementptr inbounds i64, ptr %p4, i64 %len
  store i64 %c4, ptr %g4
  %p5 = load ptr, ptr @tbl.SymTab.col5
  %g5 = getelementptr inbounds i64, ptr %p5, i64 %len
  store i64 %c5, ptr %g5
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.SymTab.len
  ret i64 %len
}

@tbl.Guards.len = internal global i64 0
@tbl.Guards.cap = internal global i64 0
@tbl.Guards.col0 = internal global ptr null
@tbl.Guards.col1 = internal global ptr null
@tbl.Guards.col2 = internal global ptr null
define internal i64 @tbl.Guards.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Guards.len
  %cap = load i64, ptr @tbl.Guards.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Guards.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Guards.col0
  %o1 = load ptr, ptr @tbl.Guards.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Guards.col1
  %o2 = load ptr, ptr @tbl.Guards.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Guards.col2
  store i64 %new, ptr @tbl.Guards.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Guards.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Guards.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Guards.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Guards.len
  ret i64 %len
}

@tbl.Conts.len = internal global i64 0
@tbl.Conts.cap = internal global i64 0
@tbl.Conts.col0 = internal global ptr null
@tbl.Conts.col1 = internal global ptr null
@tbl.Conts.col2 = internal global ptr null
define internal i64 @tbl.Conts.insert(i64 %c0, i64 %c1, i64 %c2) {
entry:
  %len = load i64, ptr @tbl.Conts.len
  %cap = load i64, ptr @tbl.Conts.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.Conts.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.Conts.col0
  %o1 = load ptr, ptr @tbl.Conts.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.Conts.col1
  %o2 = load ptr, ptr @tbl.Conts.col2
  %n2 = call ptr @axiom_realloc_aligned(ptr %o2, i64 %ob, i64 %nb)
  store ptr %n2, ptr @tbl.Conts.col2
  store i64 %new, ptr @tbl.Conts.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.Conts.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.Conts.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %p2 = load ptr, ptr @tbl.Conts.col2
  %g2 = getelementptr inbounds i64, ptr %p2, i64 %len
  store i64 %c2, ptr %g2
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.Conts.len
  ret i64 %len
}

@tbl.CallTmps.len = internal global i64 0
@tbl.CallTmps.cap = internal global i64 0
@tbl.CallTmps.col0 = internal global ptr null
@tbl.CallTmps.col1 = internal global ptr null
define internal i64 @tbl.CallTmps.insert(i64 %c0, i64 %c1) {
entry:
  %len = load i64, ptr @tbl.CallTmps.len
  %cap = load i64, ptr @tbl.CallTmps.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.CallTmps.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.CallTmps.col0
  %o1 = load ptr, ptr @tbl.CallTmps.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.CallTmps.col1
  store i64 %new, ptr @tbl.CallTmps.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.CallTmps.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.CallTmps.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.CallTmps.len
  ret i64 %len
}

@tbl.StrPool.len = internal global i64 0
@tbl.StrPool.cap = internal global i64 0
@tbl.StrPool.col0 = internal global ptr null
define internal i64 @tbl.StrPool.insert(i64 %c0) {
entry:
  %len = load i64, ptr @tbl.StrPool.len
  %cap = load i64, ptr @tbl.StrPool.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.StrPool.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.StrPool.col0
  store i64 %new, ptr @tbl.StrPool.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.StrPool.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.StrPool.len
  ret i64 %len
}

@tbl.CodeBytes.len = internal global i64 0
@tbl.CodeBytes.cap = internal global i64 0
@tbl.CodeBytes.col0 = internal global ptr null
define internal i64 @tbl.CodeBytes.insert(i64 %c0) {
entry:
  %len = load i64, ptr @tbl.CodeBytes.len
  %cap = load i64, ptr @tbl.CodeBytes.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.CodeBytes.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.CodeBytes.col0
  store i64 %new, ptr @tbl.CodeBytes.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.CodeBytes.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.CodeBytes.len
  ret i64 %len
}

@tbl.A64Words.len = internal global i64 0
@tbl.A64Words.cap = internal global i64 0
@tbl.A64Words.col0 = internal global ptr null
define internal i64 @tbl.A64Words.insert(i64 %c0) {
entry:
  %len = load i64, ptr @tbl.A64Words.len
  %cap = load i64, ptr @tbl.A64Words.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.A64Words.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.A64Words.col0
  store i64 %new, ptr @tbl.A64Words.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.A64Words.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.A64Words.len
  ret i64 %len
}

@tbl.FnOffsets.len = internal global i64 0
@tbl.FnOffsets.cap = internal global i64 0
@tbl.FnOffsets.col0 = internal global ptr null
define internal i64 @tbl.FnOffsets.insert(i64 %c0) {
entry:
  %len = load i64, ptr @tbl.FnOffsets.len
  %cap = load i64, ptr @tbl.FnOffsets.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.FnOffsets.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.FnOffsets.col0
  store i64 %new, ptr @tbl.FnOffsets.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.FnOffsets.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.FnOffsets.len
  ret i64 %len
}

@tbl.CallSites.len = internal global i64 0
@tbl.CallSites.cap = internal global i64 0
@tbl.CallSites.col0 = internal global ptr null
@tbl.CallSites.col1 = internal global ptr null
define internal i64 @tbl.CallSites.insert(i64 %c0, i64 %c1) {
entry:
  %len = load i64, ptr @tbl.CallSites.len
  %cap = load i64, ptr @tbl.CallSites.cap
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %write
grow:
  %none = icmp eq i64 %cap, 0
  %twice = mul i64 %cap, 2
  %new = select i1 %none, i64 1024, i64 %twice
  %ob = mul i64 %cap, 8
  %nb = mul i64 %new, 8
  %o0 = load ptr, ptr @tbl.CallSites.col0
  %n0 = call ptr @axiom_realloc_aligned(ptr %o0, i64 %ob, i64 %nb)
  store ptr %n0, ptr @tbl.CallSites.col0
  %o1 = load ptr, ptr @tbl.CallSites.col1
  %n1 = call ptr @axiom_realloc_aligned(ptr %o1, i64 %ob, i64 %nb)
  store ptr %n1, ptr @tbl.CallSites.col1
  store i64 %new, ptr @tbl.CallSites.cap
  br label %write
write:
  %p0 = load ptr, ptr @tbl.CallSites.col0
  %g0 = getelementptr inbounds i64, ptr %p0, i64 %len
  store i64 %c0, ptr %g0
  %p1 = load ptr, ptr @tbl.CallSites.col1
  %g1 = getelementptr inbounds i64, ptr %p1, i64 %len
  store i64 %c1, ptr %g1
  %next = add i64 %len, 1
  store i64 %next, ptr @tbl.CallSites.len
  ret i64 %len
}

define i64 @s1_fn_build_words() {
L1:
  %t1 = ptrtoint ptr @.str.0 to i64
  %t2 = add i64 0, 1
  %t3 = call i64 @s1_fn_word(i64 %t1, i64 %t2)
  %t4 = ptrtoint ptr @.str.1 to i64
  %t5 = add i64 0, 2
  %t6 = call i64 @s1_fn_word(i64 %t4, i64 %t5)
  %t7 = ptrtoint ptr @.str.2 to i64
  %t8 = add i64 0, 3
  %t9 = call i64 @s1_fn_word(i64 %t7, i64 %t8)
  %t10 = ptrtoint ptr @.str.3 to i64
  %t11 = add i64 0, 4
  %t12 = call i64 @s1_fn_word(i64 %t10, i64 %t11)
  %t13 = ptrtoint ptr @.str.4 to i64
  %t14 = add i64 0, 5
  %t15 = call i64 @s1_fn_word(i64 %t13, i64 %t14)
  %t16 = ptrtoint ptr @.str.5 to i64
  %t17 = add i64 0, 6
  %t18 = call i64 @s1_fn_word(i64 %t16, i64 %t17)
  %t19 = ptrtoint ptr @.str.6 to i64
  %t20 = add i64 0, 7
  %t21 = call i64 @s1_fn_word(i64 %t19, i64 %t20)
  %t22 = ptrtoint ptr @.str.7 to i64
  %t23 = add i64 0, 8
  %t24 = call i64 @s1_fn_word(i64 %t22, i64 %t23)
  %t25 = ptrtoint ptr @.str.8 to i64
  %t26 = add i64 0, 9
  %t27 = call i64 @s1_fn_word(i64 %t25, i64 %t26)
  %t28 = ptrtoint ptr @.str.9 to i64
  %t29 = add i64 0, 10
  %t30 = call i64 @s1_fn_word(i64 %t28, i64 %t29)
  %t31 = ptrtoint ptr @.str.10 to i64
  %t32 = add i64 0, 11
  %t33 = call i64 @s1_fn_word(i64 %t31, i64 %t32)
  %t34 = ptrtoint ptr @.str.11 to i64
  %t35 = add i64 0, 12
  %t36 = call i64 @s1_fn_word(i64 %t34, i64 %t35)
  %t37 = ptrtoint ptr @.str.12 to i64
  %t38 = add i64 0, 13
  %t39 = call i64 @s1_fn_word(i64 %t37, i64 %t38)
  %t40 = ptrtoint ptr @.str.13 to i64
  %t41 = add i64 0, 14
  %t42 = call i64 @s1_fn_word(i64 %t40, i64 %t41)
  %t43 = ptrtoint ptr @.str.14 to i64
  %t44 = add i64 0, 15
  %t45 = call i64 @s1_fn_word(i64 %t43, i64 %t44)
  %t46 = ptrtoint ptr @.str.15 to i64
  %t47 = add i64 0, 16
  %t48 = call i64 @s1_fn_word(i64 %t46, i64 %t47)
  %t49 = ptrtoint ptr @.str.16 to i64
  %t50 = add i64 0, 17
  %t51 = call i64 @s1_fn_word(i64 %t49, i64 %t50)
  %t52 = ptrtoint ptr @.str.17 to i64
  %t53 = add i64 0, 18
  %t54 = call i64 @s1_fn_word(i64 %t52, i64 %t53)
  %t55 = ptrtoint ptr @.str.18 to i64
  %t56 = add i64 0, 19
  %t57 = call i64 @s1_fn_word(i64 %t55, i64 %t56)
  %t58 = ptrtoint ptr @.str.19 to i64
  %t59 = add i64 0, 25
  %t60 = call i64 @s1_fn_word(i64 %t58, i64 %t59)
  %t61 = ptrtoint ptr @.str.20 to i64
  %t62 = add i64 0, 98
  %t63 = call i64 @s1_fn_word(i64 %t61, i64 %t62)
  %t64 = ptrtoint ptr @.str.21 to i64
  %t65 = add i64 0, 98
  %t66 = call i64 @s1_fn_word(i64 %t64, i64 %t65)
  %t67 = ptrtoint ptr @.str.22 to i64
  %t68 = add i64 0, 98
  %t69 = call i64 @s1_fn_word(i64 %t67, i64 %t68)
  %t70 = ptrtoint ptr @.str.23 to i64
  %t71 = add i64 0, 98
  %t72 = call i64 @s1_fn_word(i64 %t70, i64 %t71)
  %t73 = ptrtoint ptr @.str.24 to i64
  %t74 = add i64 0, 98
  %t75 = call i64 @s1_fn_word(i64 %t73, i64 %t74)
  %t76 = ptrtoint ptr @.str.25 to i64
  %t77 = add i64 0, 98
  %t78 = call i64 @s1_fn_word(i64 %t76, i64 %t77)
  %t79 = ptrtoint ptr @.str.26 to i64
  %t80 = add i64 0, 98
  %t81 = call i64 @s1_fn_word(i64 %t79, i64 %t80)
  %t82 = ptrtoint ptr @.str.27 to i64
  %t83 = add i64 0, 98
  %t84 = call i64 @s1_fn_word(i64 %t82, i64 %t83)
  %t85 = ptrtoint ptr @.str.28 to i64
  %t86 = add i64 0, 98
  %t87 = call i64 @s1_fn_word(i64 %t85, i64 %t86)
  %t88 = ptrtoint ptr @.str.29 to i64
  %t89 = add i64 0, 98
  %t90 = call i64 @s1_fn_word(i64 %t88, i64 %t89)
  %t91 = ptrtoint ptr @.str.30 to i64
  %t92 = add i64 0, 98
  %t93 = call i64 @s1_fn_word(i64 %t91, i64 %t92)
  %t94 = ptrtoint ptr @.str.31 to i64
  %t95 = add i64 0, 98
  %t96 = call i64 @s1_fn_word(i64 %t94, i64 %t95)
  %t97 = ptrtoint ptr @.str.32 to i64
  %t98 = add i64 0, 98
  %t99 = call i64 @s1_fn_word(i64 %t97, i64 %t98)
  %t100 = ptrtoint ptr @.str.33 to i64
  %t101 = add i64 0, 98
  %t102 = call i64 @s1_fn_word(i64 %t100, i64 %t101)
  %t103 = ptrtoint ptr @.str.34 to i64
  %t104 = add i64 0, 98
  %t105 = call i64 @s1_fn_word(i64 %t103, i64 %t104)
  %t106 = ptrtoint ptr @.str.35 to i64
  %t107 = add i64 0, 98
  %t108 = call i64 @s1_fn_word(i64 %t106, i64 %t107)
  %t109 = ptrtoint ptr @.str.36 to i64
  %t110 = add i64 0, 98
  %t111 = call i64 @s1_fn_word(i64 %t109, i64 %t110)
  %t112 = ptrtoint ptr @.str.37 to i64
  %t113 = add i64 0, 98
  %t114 = call i64 @s1_fn_word(i64 %t112, i64 %t113)
  %t115 = ptrtoint ptr @.str.38 to i64
  %t116 = add i64 0, 98
  %t117 = call i64 @s1_fn_word(i64 %t115, i64 %t116)
  %t118 = ptrtoint ptr @.str.39 to i64
  %t119 = add i64 0, 98
  %t120 = call i64 @s1_fn_word(i64 %t118, i64 %t119)
  %t121 = ptrtoint ptr @.str.40 to i64
  %t122 = add i64 0, 98
  %t123 = call i64 @s1_fn_word(i64 %t121, i64 %t122)
  %t124 = ptrtoint ptr @.str.41 to i64
  %t125 = add i64 0, 98
  %t126 = call i64 @s1_fn_word(i64 %t124, i64 %t125)
  %t127 = ptrtoint ptr @.str.42 to i64
  %t128 = add i64 0, 98
  %t129 = call i64 @s1_fn_word(i64 %t127, i64 %t128)
  %t130 = ptrtoint ptr @.str.43 to i64
  %t131 = add i64 0, 98
  %t132 = call i64 @s1_fn_word(i64 %t130, i64 %t131)
  ret i64 0
}

define i64 @s1_fn_build_symbols() {
L2:
  %t133 = ptrtoint ptr @.str.44 to i64
  %t134 = add i64 0, 98
  %t135 = call i64 @s1_fn_symbol(i64 %t133, i64 %t134)
  %t136 = ptrtoint ptr @.str.45 to i64
  %t137 = add i64 0, 98
  %t138 = call i64 @s1_fn_symbol(i64 %t136, i64 %t137)
  %t139 = ptrtoint ptr @.str.46 to i64
  %t140 = add i64 0, 37
  %t141 = call i64 @s1_fn_symbol(i64 %t139, i64 %t140)
  %t142 = ptrtoint ptr @.str.47 to i64
  %t143 = add i64 0, 60
  %t144 = call i64 @s1_fn_symbol(i64 %t142, i64 %t143)
  %t145 = ptrtoint ptr @.str.48 to i64
  %t146 = add i64 0, 61
  %t147 = call i64 @s1_fn_symbol(i64 %t145, i64 %t146)
  %t148 = ptrtoint ptr @.str.49 to i64
  %t149 = add i64 0, 63
  %t150 = call i64 @s1_fn_symbol(i64 %t148, i64 %t149)
  %t151 = ptrtoint ptr @.str.50 to i64
  %t152 = add i64 0, 65
  %t153 = call i64 @s1_fn_symbol(i64 %t151, i64 %t152)
  %t154 = ptrtoint ptr @.str.51 to i64
  %t155 = add i64 0, 51
  %t156 = call i64 @s1_fn_symbol(i64 %t154, i64 %t155)
  %t157 = ptrtoint ptr @.str.52 to i64
  %t158 = add i64 0, 52
  %t159 = call i64 @s1_fn_symbol(i64 %t157, i64 %t158)
  %t160 = ptrtoint ptr @.str.53 to i64
  %t161 = add i64 0, 70
  %t162 = call i64 @s1_fn_symbol(i64 %t160, i64 %t161)
  %t163 = ptrtoint ptr @.str.54 to i64
  %t164 = add i64 0, 71
  %t165 = call i64 @s1_fn_symbol(i64 %t163, i64 %t164)
  %t166 = ptrtoint ptr @.str.55 to i64
  %t167 = add i64 0, 98
  %t168 = call i64 @s1_fn_symbol(i64 %t166, i64 %t167)
  %t169 = ptrtoint ptr @.str.56 to i64
  %t170 = add i64 0, 98
  %t171 = call i64 @s1_fn_symbol(i64 %t169, i64 %t170)
  %t172 = ptrtoint ptr @.str.57 to i64
  %t173 = add i64 0, 98
  %t174 = call i64 @s1_fn_symbol(i64 %t172, i64 %t173)
  %t175 = ptrtoint ptr @.str.58 to i64
  %t176 = add i64 0, 98
  %t177 = call i64 @s1_fn_symbol(i64 %t175, i64 %t176)
  %t178 = ptrtoint ptr @.str.59 to i64
  %t179 = add i64 0, 98
  %t180 = call i64 @s1_fn_symbol(i64 %t178, i64 %t179)
  %t181 = ptrtoint ptr @.str.60 to i64
  %t182 = add i64 0, 98
  %t183 = call i64 @s1_fn_symbol(i64 %t181, i64 %t182)
  %t184 = ptrtoint ptr @.str.61 to i64
  %t185 = add i64 0, 98
  %t186 = call i64 @s1_fn_symbol(i64 %t184, i64 %t185)
  %t187 = ptrtoint ptr @.str.62 to i64
  %t188 = add i64 0, 98
  %t189 = call i64 @s1_fn_symbol(i64 %t187, i64 %t188)
  %t190 = ptrtoint ptr @.str.63 to i64
  %t191 = add i64 0, 98
  %t192 = call i64 @s1_fn_symbol(i64 %t190, i64 %t191)
  %t193 = ptrtoint ptr @.str.64 to i64
  %t194 = add i64 0, 98
  %t195 = call i64 @s1_fn_symbol(i64 %t193, i64 %t194)
  %t196 = ptrtoint ptr @.str.65 to i64
  %t197 = add i64 0, 98
  %t198 = call i64 @s1_fn_symbol(i64 %t196, i64 %t197)
  %t199 = ptrtoint ptr @.str.66 to i64
  %t200 = add i64 0, 30
  %t201 = call i64 @s1_fn_symbol(i64 %t199, i64 %t200)
  %t202 = ptrtoint ptr @.str.67 to i64
  %t203 = add i64 0, 31
  %t204 = call i64 @s1_fn_symbol(i64 %t202, i64 %t203)
  %t205 = ptrtoint ptr @.str.68 to i64
  %t206 = add i64 0, 32
  %t207 = call i64 @s1_fn_symbol(i64 %t205, i64 %t206)
  %t208 = ptrtoint ptr @.str.69 to i64
  %t209 = add i64 0, 33
  %t210 = call i64 @s1_fn_symbol(i64 %t208, i64 %t209)
  %t211 = ptrtoint ptr @.str.70 to i64
  %t212 = add i64 0, 34
  %t213 = call i64 @s1_fn_symbol(i64 %t211, i64 %t212)
  %t214 = ptrtoint ptr @.str.71 to i64
  %t215 = add i64 0, 35
  %t216 = call i64 @s1_fn_symbol(i64 %t214, i64 %t215)
  %t217 = ptrtoint ptr @.str.72 to i64
  %t218 = add i64 0, 36
  %t219 = call i64 @s1_fn_symbol(i64 %t217, i64 %t218)
  %t220 = ptrtoint ptr @.str.73 to i64
  %t221 = add i64 0, 38
  %t222 = call i64 @s1_fn_symbol(i64 %t220, i64 %t221)
  %t223 = ptrtoint ptr @.str.74 to i64
  %t224 = add i64 0, 39
  %t225 = call i64 @s1_fn_symbol(i64 %t223, i64 %t224)
  %t226 = ptrtoint ptr @.str.75 to i64
  %t227 = add i64 0, 45
  %t228 = call i64 @s1_fn_symbol(i64 %t226, i64 %t227)
  %t229 = ptrtoint ptr @.str.76 to i64
  %t230 = add i64 0, 40
  %t231 = call i64 @s1_fn_symbol(i64 %t229, i64 %t230)
  %t232 = ptrtoint ptr @.str.77 to i64
  %t233 = add i64 0, 41
  %t234 = call i64 @s1_fn_symbol(i64 %t232, i64 %t233)
  %t235 = ptrtoint ptr @.str.78 to i64
  %t236 = add i64 0, 42
  %t237 = call i64 @s1_fn_symbol(i64 %t235, i64 %t236)
  %t238 = ptrtoint ptr @.str.79 to i64
  %t239 = add i64 0, 43
  %t240 = call i64 @s1_fn_symbol(i64 %t238, i64 %t239)
  %t241 = ptrtoint ptr @.str.80 to i64
  %t242 = add i64 0, 44
  %t243 = call i64 @s1_fn_symbol(i64 %t241, i64 %t242)
  %t244 = ptrtoint ptr @.str.81 to i64
  %t245 = add i64 0, 46
  %t246 = call i64 @s1_fn_symbol(i64 %t244, i64 %t245)
  %t247 = ptrtoint ptr @.str.82 to i64
  %t248 = add i64 0, 47
  %t249 = call i64 @s1_fn_symbol(i64 %t247, i64 %t248)
  %t250 = ptrtoint ptr @.str.83 to i64
  %t251 = add i64 0, 50
  %t252 = call i64 @s1_fn_symbol(i64 %t250, i64 %t251)
  %t253 = ptrtoint ptr @.str.84 to i64
  %t254 = add i64 0, 62
  %t255 = call i64 @s1_fn_symbol(i64 %t253, i64 %t254)
  %t256 = ptrtoint ptr @.str.85 to i64
  %t257 = add i64 0, 64
  %t258 = call i64 @s1_fn_symbol(i64 %t256, i64 %t257)
  %t259 = ptrtoint ptr @.str.86 to i64
  %t260 = add i64 0, 98
  %t261 = call i64 @s1_fn_symbol(i64 %t259, i64 %t260)
  %t262 = ptrtoint ptr @.str.87 to i64
  %t263 = add i64 0, 98
  %t264 = call i64 @s1_fn_symbol(i64 %t262, i64 %t263)
  %t265 = ptrtoint ptr @.str.88 to i64
  %t266 = add i64 0, 98
  %t267 = call i64 @s1_fn_symbol(i64 %t265, i64 %t266)
  %t268 = ptrtoint ptr @.str.89 to i64
  %t269 = add i64 0, 98
  %t270 = call i64 @s1_fn_symbol(i64 %t268, i64 %t269)
  ret i64 0
}

define i64 @s1_fn_build_types() {
L3:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %t271 = ptrtoint ptr @.str.90 to i64
  %t272 = add i64 0, 2
  %t273 = add i64 0, 1
  %t274 = call i64 @tbl.Types.insert(i64 %t271, i64 %t272, i64 %t273)
  store i64 %t274, ptr %slot_0
  %t275 = ptrtoint ptr @.str.91 to i64
  %t276 = add i64 0, 3
  %t277 = add i64 0, 1
  %t278 = call i64 @tbl.Types.insert(i64 %t275, i64 %t276, i64 %t277)
  store i64 %t278, ptr %slot_1
  %t279 = ptrtoint ptr @.str.92 to i64
  %t280 = add i64 0, 4
  %t281 = add i64 0, 1
  %t282 = call i64 @tbl.Types.insert(i64 %t279, i64 %t280, i64 %t281)
  store i64 %t282, ptr %slot_2
  %t283 = ptrtoint ptr @.str.93 to i64
  %t284 = add i64 0, 5
  %t285 = add i64 0, 0
  %t286 = call i64 @tbl.Types.insert(i64 %t283, i64 %t284, i64 %t285)
  store i64 %t286, ptr %slot_3
  %t287 = ptrtoint ptr @.str.94 to i64
  %t288 = add i64 0, 6
  %t289 = add i64 0, 0
  %t290 = call i64 @tbl.Types.insert(i64 %t287, i64 %t288, i64 %t289)
  store i64 %t290, ptr %slot_4
  ret i64 0
}

define i64 @s1_fn_build_methods() {
L4:
  %t291 = ptrtoint ptr @.str.95 to i64
  %t292 = ptrtoint ptr @.str.96 to i64
  %t293 = ptrtoint ptr @.str.97 to i64
  %t294 = add i64 0, 2
  %t295 = ptrtoint ptr @.str.98 to i64
  %t296 = add i64 0, 0
  %t297 = ptrtoint ptr @.str.99 to i64
  %t298 = call i64 @s1_fn_method(i64 %t291, i64 %t292, i64 %t293, i64 %t294, i64 %t295, i64 %t296, i64 %t297)
  %t299 = ptrtoint ptr @.str.100 to i64
  %t300 = ptrtoint ptr @.str.101 to i64
  %t301 = ptrtoint ptr @.str.102 to i64
  %t302 = add i64 0, 2
  %t303 = ptrtoint ptr @.str.103 to i64
  %t304 = add i64 0, 0
  %t305 = ptrtoint ptr @.str.104 to i64
  %t306 = call i64 @s1_fn_method(i64 %t299, i64 %t300, i64 %t301, i64 %t302, i64 %t303, i64 %t304, i64 %t305)
  %t307 = ptrtoint ptr @.str.105 to i64
  %t308 = ptrtoint ptr @.str.106 to i64
  %t309 = ptrtoint ptr @.str.107 to i64
  %t310 = add i64 0, 3
  %t311 = ptrtoint ptr @.str.108 to i64
  %t312 = add i64 0, 0
  %t313 = ptrtoint ptr @.str.109 to i64
  %t314 = call i64 @s1_fn_method(i64 %t307, i64 %t308, i64 %t309, i64 %t310, i64 %t311, i64 %t312, i64 %t313)
  %t315 = ptrtoint ptr @.str.110 to i64
  %t316 = ptrtoint ptr @.str.111 to i64
  %t317 = ptrtoint ptr @.str.112 to i64
  %t318 = add i64 0, 3
  %t319 = ptrtoint ptr @.str.113 to i64
  %t320 = add i64 0, 0
  %t321 = ptrtoint ptr @.str.114 to i64
  %t322 = call i64 @s1_fn_method(i64 %t315, i64 %t316, i64 %t317, i64 %t318, i64 %t319, i64 %t320, i64 %t321)
  %t323 = ptrtoint ptr @.str.115 to i64
  %t324 = ptrtoint ptr @.str.116 to i64
  %t325 = ptrtoint ptr @.str.117 to i64
  %t326 = add i64 0, 2
  %t327 = ptrtoint ptr @.str.118 to i64
  %t328 = add i64 0, 0
  %t329 = ptrtoint ptr @.str.119 to i64
  %t330 = call i64 @s1_fn_method(i64 %t323, i64 %t324, i64 %t325, i64 %t326, i64 %t327, i64 %t328, i64 %t329)
  %t331 = ptrtoint ptr @.str.120 to i64
  %t332 = ptrtoint ptr @.str.121 to i64
  %t333 = ptrtoint ptr @.str.122 to i64
  %t334 = add i64 0, 4
  %t335 = ptrtoint ptr @.str.123 to i64
  %t336 = add i64 0, 0
  %t337 = ptrtoint ptr @.str.124 to i64
  %t338 = call i64 @s1_fn_method(i64 %t331, i64 %t332, i64 %t333, i64 %t334, i64 %t335, i64 %t336, i64 %t337)
  %t339 = ptrtoint ptr @.str.125 to i64
  %t340 = ptrtoint ptr @.str.126 to i64
  %t341 = ptrtoint ptr @.str.127 to i64
  %t342 = add i64 0, 4
  %t343 = ptrtoint ptr @.str.128 to i64
  %t344 = add i64 0, 0
  %t345 = ptrtoint ptr @.str.129 to i64
  %t346 = call i64 @s1_fn_method(i64 %t339, i64 %t340, i64 %t341, i64 %t342, i64 %t343, i64 %t344, i64 %t345)
  %t347 = ptrtoint ptr @.str.130 to i64
  %t348 = ptrtoint ptr @.str.131 to i64
  %t349 = ptrtoint ptr @.str.132 to i64
  %t350 = add i64 0, 4
  %t351 = ptrtoint ptr @.str.133 to i64
  %t352 = add i64 0, 0
  %t353 = ptrtoint ptr @.str.134 to i64
  %t354 = call i64 @s1_fn_method(i64 %t347, i64 %t348, i64 %t349, i64 %t350, i64 %t351, i64 %t352, i64 %t353)
  %t355 = ptrtoint ptr @.str.135 to i64
  %t356 = ptrtoint ptr @.str.136 to i64
  %t357 = ptrtoint ptr @.str.137 to i64
  %t358 = add i64 0, 2
  %t359 = ptrtoint ptr @.str.138 to i64
  %t360 = add i64 0, 0
  %t361 = ptrtoint ptr @.str.139 to i64
  %t362 = call i64 @s1_fn_method(i64 %t355, i64 %t356, i64 %t357, i64 %t358, i64 %t359, i64 %t360, i64 %t361)
  %t363 = ptrtoint ptr @.str.140 to i64
  %t364 = ptrtoint ptr @.str.141 to i64
  %t365 = ptrtoint ptr @.str.142 to i64
  %t366 = add i64 0, 1
  %t367 = ptrtoint ptr @.str.143 to i64
  %t368 = add i64 0, 0
  %t369 = ptrtoint ptr @.str.144 to i64
  %t370 = call i64 @s1_fn_method(i64 %t363, i64 %t364, i64 %t365, i64 %t366, i64 %t367, i64 %t368, i64 %t369)
  %t371 = ptrtoint ptr @.str.145 to i64
  %t372 = ptrtoint ptr @.str.146 to i64
  %t373 = ptrtoint ptr @.str.147 to i64
  %t374 = add i64 0, 1
  %t375 = ptrtoint ptr @.str.148 to i64
  %t376 = add i64 0, 0
  %t377 = ptrtoint ptr @.str.149 to i64
  %t378 = call i64 @s1_fn_method(i64 %t371, i64 %t372, i64 %t373, i64 %t374, i64 %t375, i64 %t376, i64 %t377)
  %t379 = ptrtoint ptr @.str.150 to i64
  %t380 = ptrtoint ptr @.str.151 to i64
  %t381 = ptrtoint ptr @.str.152 to i64
  %t382 = add i64 0, 2
  %t383 = ptrtoint ptr @.str.153 to i64
  %t384 = add i64 0, 0
  %t385 = ptrtoint ptr @.str.154 to i64
  %t386 = call i64 @s1_fn_method(i64 %t379, i64 %t380, i64 %t381, i64 %t382, i64 %t383, i64 %t384, i64 %t385)
  %t387 = ptrtoint ptr @.str.155 to i64
  %t388 = ptrtoint ptr @.str.156 to i64
  %t389 = ptrtoint ptr @.str.157 to i64
  %t390 = add i64 0, 4
  %t391 = ptrtoint ptr @.str.158 to i64
  %t392 = add i64 0, 0
  %t393 = ptrtoint ptr @.str.159 to i64
  %t394 = call i64 @s1_fn_method(i64 %t387, i64 %t388, i64 %t389, i64 %t390, i64 %t391, i64 %t392, i64 %t393)
  %t395 = ptrtoint ptr @.str.160 to i64
  %t396 = ptrtoint ptr @.str.161 to i64
  %t397 = ptrtoint ptr @.str.162 to i64
  %t398 = add i64 0, 1
  %t399 = ptrtoint ptr @.str.163 to i64
  %t400 = add i64 0, 0
  %t401 = ptrtoint ptr @.str.164 to i64
  %t402 = call i64 @s1_fn_method(i64 %t395, i64 %t396, i64 %t397, i64 %t398, i64 %t399, i64 %t400, i64 %t401)
  %t403 = ptrtoint ptr @.str.165 to i64
  %t404 = ptrtoint ptr @.str.166 to i64
  %t405 = ptrtoint ptr @.str.167 to i64
  %t406 = add i64 0, 1
  %t407 = ptrtoint ptr @.str.168 to i64
  %t408 = add i64 0, 0
  %t409 = ptrtoint ptr @.str.169 to i64
  %t410 = call i64 @s1_fn_method(i64 %t403, i64 %t404, i64 %t405, i64 %t406, i64 %t407, i64 %t408, i64 %t409)
  %t411 = ptrtoint ptr @.str.170 to i64
  %t412 = ptrtoint ptr @.str.171 to i64
  %t413 = ptrtoint ptr @.str.172 to i64
  %t414 = add i64 0, 1
  %t415 = ptrtoint ptr @.str.173 to i64
  %t416 = add i64 0, 0
  %t417 = ptrtoint ptr @.str.174 to i64
  %t418 = call i64 @s1_fn_method(i64 %t411, i64 %t412, i64 %t413, i64 %t414, i64 %t415, i64 %t416, i64 %t417)
  %t419 = ptrtoint ptr @.str.175 to i64
  %t420 = ptrtoint ptr @.str.176 to i64
  %t421 = ptrtoint ptr @.str.177 to i64
  %t422 = add i64 0, 1
  %t423 = ptrtoint ptr @.str.178 to i64
  %t424 = add i64 0, 0
  %t425 = ptrtoint ptr @.str.179 to i64
  %t426 = call i64 @s1_fn_method(i64 %t419, i64 %t420, i64 %t421, i64 %t422, i64 %t423, i64 %t424, i64 %t425)
  %t427 = ptrtoint ptr @.str.180 to i64
  %t428 = ptrtoint ptr @.str.181 to i64
  %t429 = ptrtoint ptr @.str.182 to i64
  %t430 = add i64 0, 1
  %t431 = ptrtoint ptr @.str.183 to i64
  %t432 = add i64 0, 0
  %t433 = ptrtoint ptr @.str.184 to i64
  %t434 = call i64 @s1_fn_method(i64 %t427, i64 %t428, i64 %t429, i64 %t430, i64 %t431, i64 %t432, i64 %t433)
  %t435 = ptrtoint ptr @.str.185 to i64
  %t436 = ptrtoint ptr @.str.186 to i64
  %t437 = ptrtoint ptr @.str.187 to i64
  %t438 = add i64 0, 1
  %t439 = ptrtoint ptr @.str.188 to i64
  %t440 = add i64 0, 0
  %t441 = ptrtoint ptr @.str.189 to i64
  %t442 = call i64 @s1_fn_method(i64 %t435, i64 %t436, i64 %t437, i64 %t438, i64 %t439, i64 %t440, i64 %t441)
  %t443 = ptrtoint ptr @.str.190 to i64
  %t444 = ptrtoint ptr @.str.191 to i64
  %t445 = ptrtoint ptr @.str.192 to i64
  %t446 = add i64 0, 3
  %t447 = ptrtoint ptr @.str.193 to i64
  %t448 = add i64 0, 0
  %t449 = ptrtoint ptr @.str.194 to i64
  %t450 = call i64 @s1_fn_method(i64 %t443, i64 %t444, i64 %t445, i64 %t446, i64 %t447, i64 %t448, i64 %t449)
  %t451 = ptrtoint ptr @.str.195 to i64
  %t452 = ptrtoint ptr @.str.196 to i64
  %t453 = ptrtoint ptr @.str.197 to i64
  %t454 = add i64 0, 3
  %t455 = ptrtoint ptr @.str.198 to i64
  %t456 = add i64 0, 0
  %t457 = ptrtoint ptr @.str.199 to i64
  %t458 = call i64 @s1_fn_method(i64 %t451, i64 %t452, i64 %t453, i64 %t454, i64 %t455, i64 %t456, i64 %t457)
  %t459 = ptrtoint ptr @.str.200 to i64
  %t460 = ptrtoint ptr @.str.201 to i64
  %t461 = ptrtoint ptr @.str.202 to i64
  %t462 = add i64 0, 5
  %t463 = ptrtoint ptr @.str.203 to i64
  %t464 = add i64 0, 0
  %t465 = ptrtoint ptr @.str.204 to i64
  %t466 = call i64 @s1_fn_method(i64 %t459, i64 %t460, i64 %t461, i64 %t462, i64 %t463, i64 %t464, i64 %t465)
  %t467 = ptrtoint ptr @.str.205 to i64
  %t468 = ptrtoint ptr @.str.206 to i64
  %t469 = ptrtoint ptr @.str.207 to i64
  %t470 = add i64 0, 1
  %t471 = ptrtoint ptr @.str.208 to i64
  %t472 = add i64 0, 2
  %t473 = ptrtoint ptr @.str.209 to i64
  %t474 = call i64 @s1_fn_method(i64 %t467, i64 %t468, i64 %t469, i64 %t470, i64 %t471, i64 %t472, i64 %t473)
  %t475 = ptrtoint ptr @.str.210 to i64
  %t476 = ptrtoint ptr @.str.211 to i64
  %t477 = ptrtoint ptr @.str.212 to i64
  %t478 = add i64 0, 2
  %t479 = ptrtoint ptr @.str.213 to i64
  %t480 = add i64 0, 1
  %t481 = ptrtoint ptr @.str.214 to i64
  %t482 = call i64 @s1_fn_method(i64 %t475, i64 %t476, i64 %t477, i64 %t478, i64 %t479, i64 %t480, i64 %t481)
  %t483 = ptrtoint ptr @.str.215 to i64
  %t484 = ptrtoint ptr @.str.216 to i64
  %t485 = ptrtoint ptr @.str.217 to i64
  %t486 = add i64 0, 1
  %t487 = ptrtoint ptr @.str.218 to i64
  %t488 = add i64 0, 2
  %t489 = ptrtoint ptr @.str.219 to i64
  %t490 = call i64 @s1_fn_method(i64 %t483, i64 %t484, i64 %t485, i64 %t486, i64 %t487, i64 %t488, i64 %t489)
  %t491 = ptrtoint ptr @.str.220 to i64
  %t492 = ptrtoint ptr @.str.221 to i64
  %t493 = ptrtoint ptr @.str.222 to i64
  %t494 = add i64 0, 2
  %t495 = ptrtoint ptr @.str.223 to i64
  %t496 = add i64 0, 1
  %t497 = ptrtoint ptr @.str.224 to i64
  %t498 = call i64 @s1_fn_method(i64 %t491, i64 %t492, i64 %t493, i64 %t494, i64 %t495, i64 %t496, i64 %t497)
  %t499 = ptrtoint ptr @.str.225 to i64
  %t500 = ptrtoint ptr @.str.226 to i64
  %t501 = ptrtoint ptr @.str.227 to i64
  %t502 = add i64 0, 2
  %t503 = ptrtoint ptr @.str.228 to i64
  %t504 = add i64 0, 2
  %t505 = ptrtoint ptr @.str.229 to i64
  %t506 = call i64 @s1_fn_method(i64 %t499, i64 %t500, i64 %t501, i64 %t502, i64 %t503, i64 %t504, i64 %t505)
  %t507 = ptrtoint ptr @.str.230 to i64
  %t508 = ptrtoint ptr @.str.231 to i64
  %t509 = ptrtoint ptr @.str.232 to i64
  %t510 = add i64 0, 2
  %t511 = ptrtoint ptr @.str.233 to i64
  %t512 = add i64 0, 1
  %t513 = ptrtoint ptr @.str.234 to i64
  %t514 = call i64 @s1_fn_method(i64 %t507, i64 %t508, i64 %t509, i64 %t510, i64 %t511, i64 %t512, i64 %t513)
  %t515 = ptrtoint ptr @.str.235 to i64
  %t516 = ptrtoint ptr @.str.236 to i64
  %t517 = ptrtoint ptr @.str.237 to i64
  %t518 = add i64 0, 6
  %t519 = ptrtoint ptr @.str.238 to i64
  %t520 = add i64 0, 0
  %t521 = ptrtoint ptr @.str.239 to i64
  %t522 = call i64 @s1_fn_method(i64 %t515, i64 %t516, i64 %t517, i64 %t518, i64 %t519, i64 %t520, i64 %t521)
  %t523 = ptrtoint ptr @.str.240 to i64
  %t524 = ptrtoint ptr @.str.241 to i64
  %t525 = ptrtoint ptr @.str.242 to i64
  %t526 = add i64 0, 1
  %t527 = ptrtoint ptr @.str.243 to i64
  %t528 = add i64 0, 2
  %t529 = ptrtoint ptr @.str.244 to i64
  %t530 = call i64 @s1_fn_method(i64 %t523, i64 %t524, i64 %t525, i64 %t526, i64 %t527, i64 %t528, i64 %t529)
  %t531 = ptrtoint ptr @.str.245 to i64
  %t532 = ptrtoint ptr @.str.246 to i64
  %t533 = ptrtoint ptr @.str.247 to i64
  %t534 = add i64 0, 2
  %t535 = ptrtoint ptr @.str.248 to i64
  %t536 = add i64 0, 1
  %t537 = ptrtoint ptr @.str.249 to i64
  %t538 = call i64 @s1_fn_method(i64 %t531, i64 %t532, i64 %t533, i64 %t534, i64 %t535, i64 %t536, i64 %t537)
  %t539 = ptrtoint ptr @.str.250 to i64
  %t540 = ptrtoint ptr @.str.251 to i64
  %t541 = ptrtoint ptr @.str.252 to i64
  %t542 = add i64 0, 3
  %t543 = ptrtoint ptr @.str.253 to i64
  %t544 = add i64 0, 1
  %t545 = ptrtoint ptr @.str.254 to i64
  %t546 = call i64 @s1_fn_method(i64 %t539, i64 %t540, i64 %t541, i64 %t542, i64 %t543, i64 %t544, i64 %t545)
  %t547 = ptrtoint ptr @.str.255 to i64
  %t548 = ptrtoint ptr @.str.256 to i64
  %t549 = ptrtoint ptr @.str.257 to i64
  %t550 = add i64 0, 2
  %t551 = ptrtoint ptr @.str.258 to i64
  %t552 = add i64 0, 1
  %t553 = ptrtoint ptr @.str.259 to i64
  %t554 = call i64 @s1_fn_method(i64 %t547, i64 %t548, i64 %t549, i64 %t550, i64 %t551, i64 %t552, i64 %t553)
  %t555 = ptrtoint ptr @.str.260 to i64
  %t556 = ptrtoint ptr @.str.261 to i64
  %t557 = ptrtoint ptr @.str.262 to i64
  %t558 = add i64 0, 1
  %t559 = ptrtoint ptr @.str.263 to i64
  %t560 = add i64 0, 2
  %t561 = ptrtoint ptr @.str.264 to i64
  %t562 = call i64 @s1_fn_method(i64 %t555, i64 %t556, i64 %t557, i64 %t558, i64 %t559, i64 %t560, i64 %t561)
  ret i64 0
}

define i64 @s1_fn_build_constructs() {
L5:
  %t563 = add i64 0, 1
  %t564 = ptrtoint ptr @.str.265 to i64
  %t565 = add i64 0, 1
  %t566 = add i64 0, 1
  %t567 = add i64 0, 1
  %t568 = add i64 0, 1
  %t569 = add i64 0, 1
  %t570 = call i64 @s1_fn_construct(i64 %t563, i64 %t564, i64 %t565, i64 %t566, i64 %t567, i64 %t568, i64 %t569)
  %t571 = add i64 0, 9
  %t572 = ptrtoint ptr @.str.266 to i64
  %t573 = add i64 0, 1
  %t574 = add i64 0, 1
  %t575 = add i64 0, 1
  %t576 = add i64 0, 1
  %t577 = add i64 0, 1
  %t578 = call i64 @s1_fn_construct(i64 %t571, i64 %t572, i64 %t573, i64 %t574, i64 %t575, i64 %t576, i64 %t577)
  %t579 = add i64 0, 2
  %t580 = ptrtoint ptr @.str.267 to i64
  %t581 = add i64 0, 1
  %t582 = add i64 0, 1
  %t583 = add i64 0, 1
  %t584 = add i64 0, 1
  %t585 = add i64 0, 1
  %t586 = call i64 @s1_fn_construct(i64 %t579, i64 %t580, i64 %t581, i64 %t582, i64 %t583, i64 %t584, i64 %t585)
  %t587 = add i64 0, 3
  %t588 = ptrtoint ptr @.str.268 to i64
  %t589 = add i64 0, 1
  %t590 = add i64 0, 1
  %t591 = add i64 0, 1
  %t592 = add i64 0, 1
  %t593 = add i64 0, 1
  %t594 = call i64 @s1_fn_construct(i64 %t587, i64 %t588, i64 %t589, i64 %t590, i64 %t591, i64 %t592, i64 %t593)
  %t595 = add i64 0, 4
  %t596 = ptrtoint ptr @.str.269 to i64
  %t597 = add i64 0, 1
  %t598 = add i64 0, 1
  %t599 = add i64 0, 1
  %t600 = add i64 0, 1
  %t601 = add i64 0, 1
  %t602 = call i64 @s1_fn_construct(i64 %t595, i64 %t596, i64 %t597, i64 %t598, i64 %t599, i64 %t600, i64 %t601)
  %t603 = add i64 0, 5
  %t604 = ptrtoint ptr @.str.270 to i64
  %t605 = add i64 0, 1
  %t606 = add i64 0, 0
  %t607 = add i64 0, 0
  %t608 = add i64 0, 0
  %t609 = add i64 0, 0
  %t610 = call i64 @s1_fn_construct(i64 %t603, i64 %t604, i64 %t605, i64 %t606, i64 %t607, i64 %t608, i64 %t609)
  %t611 = add i64 0, 6
  %t612 = ptrtoint ptr @.str.271 to i64
  %t613 = add i64 0, 1
  %t614 = add i64 0, 1
  %t615 = add i64 0, 1
  %t616 = add i64 0, 1
  %t617 = add i64 0, 1
  %t618 = call i64 @s1_fn_construct(i64 %t611, i64 %t612, i64 %t613, i64 %t614, i64 %t615, i64 %t616, i64 %t617)
  %t619 = add i64 0, 24
  %t620 = ptrtoint ptr @.str.272 to i64
  %t621 = add i64 0, 1
  %t622 = add i64 0, 1
  %t623 = add i64 0, 1
  %t624 = add i64 0, 1
  %t625 = add i64 0, 1
  %t626 = call i64 @s1_fn_construct(i64 %t619, i64 %t620, i64 %t621, i64 %t622, i64 %t623, i64 %t624, i64 %t625)
  %t627 = add i64 0, 7
  %t628 = ptrtoint ptr @.str.273 to i64
  %t629 = add i64 0, 1
  %t630 = add i64 0, 0
  %t631 = add i64 0, 0
  %t632 = add i64 0, 0
  %t633 = add i64 0, 0
  %t634 = call i64 @s1_fn_construct(i64 %t627, i64 %t628, i64 %t629, i64 %t630, i64 %t631, i64 %t632, i64 %t633)
  %t635 = add i64 0, 8
  %t636 = ptrtoint ptr @.str.274 to i64
  %t637 = add i64 0, 1
  %t638 = add i64 0, 0
  %t639 = add i64 0, 0
  %t640 = add i64 0, 0
  %t641 = add i64 0, 0
  %t642 = call i64 @s1_fn_construct(i64 %t635, i64 %t636, i64 %t637, i64 %t638, i64 %t639, i64 %t640, i64 %t641)
  %t643 = add i64 0, 21
  %t644 = ptrtoint ptr @.str.275 to i64
  %t645 = add i64 0, 1
  %t646 = add i64 0, 0
  %t647 = add i64 0, 0
  %t648 = add i64 0, 0
  %t649 = add i64 0, 0
  %t650 = call i64 @s1_fn_construct(i64 %t643, i64 %t644, i64 %t645, i64 %t646, i64 %t647, i64 %t648, i64 %t649)
  %t651 = add i64 0, 22
  %t652 = ptrtoint ptr @.str.276 to i64
  %t653 = add i64 0, 1
  %t654 = add i64 0, 0
  %t655 = add i64 0, 0
  %t656 = add i64 0, 0
  %t657 = add i64 0, 0
  %t658 = call i64 @s1_fn_construct(i64 %t651, i64 %t652, i64 %t653, i64 %t654, i64 %t655, i64 %t656, i64 %t657)
  %t659 = add i64 0, 10
  %t660 = ptrtoint ptr @.str.277 to i64
  %t661 = add i64 0, 1
  %t662 = add i64 0, 1
  %t663 = add i64 0, 1
  %t664 = add i64 0, 1
  %t665 = add i64 0, 1
  %t666 = call i64 @s1_fn_construct(i64 %t659, i64 %t660, i64 %t661, i64 %t662, i64 %t663, i64 %t664, i64 %t665)
  %t667 = add i64 0, 11
  %t668 = ptrtoint ptr @.str.278 to i64
  %t669 = add i64 0, 1
  %t670 = add i64 0, 1
  %t671 = add i64 0, 1
  %t672 = add i64 0, 1
  %t673 = add i64 0, 1
  %t674 = call i64 @s1_fn_construct(i64 %t667, i64 %t668, i64 %t669, i64 %t670, i64 %t671, i64 %t672, i64 %t673)
  %t675 = add i64 0, 12
  %t676 = ptrtoint ptr @.str.279 to i64
  %t677 = add i64 0, 1
  %t678 = add i64 0, 1
  %t679 = add i64 0, 1
  %t680 = add i64 0, 1
  %t681 = add i64 0, 1
  %t682 = call i64 @s1_fn_construct(i64 %t675, i64 %t676, i64 %t677, i64 %t678, i64 %t679, i64 %t680, i64 %t681)
  %t683 = add i64 0, 13
  %t684 = ptrtoint ptr @.str.280 to i64
  %t685 = add i64 0, 1
  %t686 = add i64 0, 1
  %t687 = add i64 0, 1
  %t688 = add i64 0, 1
  %t689 = add i64 0, 1
  %t690 = call i64 @s1_fn_construct(i64 %t683, i64 %t684, i64 %t685, i64 %t686, i64 %t687, i64 %t688, i64 %t689)
  %t691 = add i64 0, 14
  %t692 = ptrtoint ptr @.str.281 to i64
  %t693 = add i64 0, 1
  %t694 = add i64 0, 1
  %t695 = add i64 0, 1
  %t696 = add i64 0, 1
  %t697 = add i64 0, 0
  %t698 = call i64 @s1_fn_construct(i64 %t691, i64 %t692, i64 %t693, i64 %t694, i64 %t695, i64 %t696, i64 %t697)
  %t699 = add i64 0, 15
  %t700 = ptrtoint ptr @.str.282 to i64
  %t701 = add i64 0, 1
  %t702 = add i64 0, 1
  %t703 = add i64 0, 1
  %t704 = add i64 0, 1
  %t705 = add i64 0, 1
  %t706 = call i64 @s1_fn_construct(i64 %t699, i64 %t700, i64 %t701, i64 %t702, i64 %t703, i64 %t704, i64 %t705)
  %t707 = add i64 0, 16
  %t708 = ptrtoint ptr @.str.283 to i64
  %t709 = add i64 0, 1
  %t710 = add i64 0, 0
  %t711 = add i64 0, 0
  %t712 = add i64 0, 0
  %t713 = add i64 0, 0
  %t714 = call i64 @s1_fn_construct(i64 %t707, i64 %t708, i64 %t709, i64 %t710, i64 %t711, i64 %t712, i64 %t713)
  %t715 = add i64 0, 17
  %t716 = ptrtoint ptr @.str.284 to i64
  %t717 = add i64 0, 1
  %t718 = add i64 0, 0
  %t719 = add i64 0, 0
  %t720 = add i64 0, 0
  %t721 = add i64 0, 0
  %t722 = call i64 @s1_fn_construct(i64 %t715, i64 %t716, i64 %t717, i64 %t718, i64 %t719, i64 %t720, i64 %t721)
  %t723 = add i64 0, 20
  %t724 = ptrtoint ptr @.str.285 to i64
  %t725 = add i64 0, 1
  %t726 = add i64 0, 1
  %t727 = add i64 0, 1
  %t728 = add i64 0, 1
  %t729 = add i64 0, 1
  %t730 = call i64 @s1_fn_construct(i64 %t723, i64 %t724, i64 %t725, i64 %t726, i64 %t727, i64 %t728, i64 %t729)
  %t731 = add i64 0, 30
  %t732 = ptrtoint ptr @.str.286 to i64
  %t733 = add i64 0, 1
  %t734 = add i64 0, 0
  %t735 = add i64 0, 0
  %t736 = add i64 0, 0
  %t737 = add i64 0, 0
  %t738 = call i64 @s1_fn_construct(i64 %t731, i64 %t732, i64 %t733, i64 %t734, i64 %t735, i64 %t736, i64 %t737)
  %t739 = add i64 0, 31
  %t740 = ptrtoint ptr @.str.287 to i64
  %t741 = add i64 0, 1
  %t742 = add i64 0, 0
  %t743 = add i64 0, 0
  %t744 = add i64 0, 0
  %t745 = add i64 0, 0
  %t746 = call i64 @s1_fn_construct(i64 %t739, i64 %t740, i64 %t741, i64 %t742, i64 %t743, i64 %t744, i64 %t745)
  ret i64 0
}

define i64 @s1_fn_word(i64 %arg_0, i64 %arg_1) {
L6:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t747 = load i64, ptr %slot_0
  %t748 = load i64, ptr %slot_1
  %t749 = call i64 @tbl.Words.insert(i64 %t747, i64 %t748)
  store i64 %t749, ptr %slot_2
  ret i64 0
}

define i64 @s1_fn_symbol(i64 %arg_0, i64 %arg_1) {
L7:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t750 = load i64, ptr %slot_0
  %t751 = load i64, ptr %slot_0
  %t752 = inttoptr i64 %t751 to ptr
  %t753 = call i64 @axiom_str_len(ptr %t752)
  %t754 = load i64, ptr %slot_1
  %t755 = call i64 @tbl.Symbols.insert(i64 %t750, i64 %t753, i64 %t754)
  store i64 %t755, ptr %slot_2
  ret i64 0
}

define i64 @s1_fn_method(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3, i64 %arg_4, i64 %arg_5, i64 %arg_6) {
L8:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  store i64 %arg_4, ptr %slot_4
  store i64 %arg_5, ptr %slot_5
  store i64 %arg_6, ptr %slot_6
  %t756 = load i64, ptr %slot_0
  %t757 = load i64, ptr %slot_1
  %t758 = load i64, ptr %slot_2
  %t759 = load i64, ptr %slot_3
  %t760 = load i64, ptr %slot_4
  %t761 = load i64, ptr %slot_5
  %t762 = load i64, ptr %slot_6
  %t763 = call i64 @tbl.Methods.insert(i64 %t756, i64 %t757, i64 %t758, i64 %t759, i64 %t760, i64 %t761, i64 %t762)
  store i64 %t763, ptr %slot_7
  ret i64 0
}

define i64 @s1_fn_construct(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3, i64 %arg_4, i64 %arg_5, i64 %arg_6) {
L9:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  store i64 %arg_4, ptr %slot_4
  store i64 %arg_5, ptr %slot_5
  store i64 %arg_6, ptr %slot_6
  %t764 = load i64, ptr %slot_0
  %t765 = load i64, ptr %slot_1
  %t766 = load i64, ptr %slot_2
  %t767 = load i64, ptr %slot_3
  %t768 = load i64, ptr %slot_4
  %t769 = load i64, ptr %slot_5
  %t770 = load i64, ptr %slot_6
  %t771 = call i64 @tbl.Constructs.insert(i64 %t764, i64 %t765, i64 %t766, i64 %t767, i64 %t768, i64 %t769, i64 %t770)
  store i64 %t771, ptr %slot_7
  ret i64 0
}

define i64 @s1_fn_construct_of(i64 %arg_0) {
L10:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t772 = add i64 0, 0
  store i64 %t772, ptr %slot_1
  br label %L11
L11:
  %t773 = load i64, ptr %slot_1
  %t774 = load i64, ptr @tbl.Constructs.len
  %t775 = icmp ult i64 %t773, %t774
  %t776 = zext i1 %t775 to i64
  %t777 = icmp ne i64 %t776, 0
  br i1 %t777, label %L12, label %L13
L12:
  %t778 = load i64, ptr %slot_1
  %t779 = call ptr @ax.cell(ptr @tbl.Constructs.col0, ptr @tbl.Constructs.len, i64 %t778)
  %t780 = load i64, ptr %t779
  %t781 = load i64, ptr %slot_0
  %t782 = icmp eq i64 %t780, %t781
  %t783 = zext i1 %t782 to i64
  %t784 = icmp ne i64 %t783, 0
  br i1 %t784, label %L14, label %L15
L14:
  %t785 = load i64, ptr %slot_1
  ret i64 %t785
L15:
  br label %L16
L16:
  %t786 = load i64, ptr %slot_1
  %t787 = add i64 0, 1
  %t788 = call i64 @ax.add(i64 %t786, i64 %t787)
  store i64 %t788, ptr %slot_1
  br label %L11
L13:
  %t789 = load i64, ptr %slot_1
  ret i64 %t789
}

define i64 @s1_fn_refuse_at(i64 %arg_0, i64 %arg_1) {
L17:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t790 = add i64 0, 0
  %t791 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t790)
  %t792 = load i64, ptr %t791
  store i64 %t792, ptr %slot_2
  %t793 = add i64 0, 0
  store i64 %t793, ptr %slot_3
  %t794 = add i64 0, 0
  store i64 %t794, ptr %slot_4
  br label %L18
L18:
  %t795 = load i64, ptr %slot_4
  %t796 = load i64, ptr @tbl.LoadedMods.len
  %t797 = icmp ult i64 %t795, %t796
  %t798 = zext i1 %t797 to i64
  %t799 = icmp ne i64 %t798, 0
  br i1 %t799, label %L19, label %L20
L19:
  %t800 = load i64, ptr %slot_4
  %t801 = call ptr @ax.cell(ptr @tbl.LoadedMods.col2, ptr @tbl.LoadedMods.len, i64 %t800)
  %t802 = load i64, ptr %t801
  %t803 = load i64, ptr %slot_0
  %t804 = icmp ule i64 %t802, %t803
  %t805 = zext i1 %t804 to i64
  %t806 = icmp ne i64 %t805, 0
  br i1 %t806, label %L21, label %L22
L21:
  %t807 = load i64, ptr %slot_4
  store i64 %t807, ptr %slot_3
  br label %L23
L22:
  br label %L23
L23:
  %t808 = load i64, ptr %slot_4
  %t809 = add i64 0, 1
  %t810 = call i64 @ax.add(i64 %t808, i64 %t809)
  store i64 %t810, ptr %slot_4
  br label %L18
L20:
  %t811 = add i64 0, 1
  store i64 %t811, ptr %slot_5
  %t812 = add i64 0, 1
  store i64 %t812, ptr %slot_6
  %t813 = load i64, ptr %slot_3
  %t814 = call ptr @ax.cell(ptr @tbl.LoadedMods.col2, ptr @tbl.LoadedMods.len, i64 %t813)
  %t815 = load i64, ptr %t814
  store i64 %t815, ptr %slot_7
  br label %L24
L24:
  %t816 = load i64, ptr %slot_7
  %t817 = load i64, ptr %slot_0
  %t818 = icmp ult i64 %t816, %t817
  %t819 = zext i1 %t818 to i64
  %t820 = icmp ne i64 %t819, 0
  br i1 %t820, label %L25, label %L26
L25:
  %t821 = load i64, ptr %slot_2
  %t822 = load i64, ptr %slot_7
  %t823 = inttoptr i64 %t821 to ptr
  %t824 = call i64 @axiom_str_byte_at(ptr %t823, i64 %t822)
  %t825 = add i64 0, 10
  %t826 = icmp eq i64 %t824, %t825
  %t827 = zext i1 %t826 to i64
  %t828 = icmp ne i64 %t827, 0
  br i1 %t828, label %L27, label %L28
L27:
  %t829 = load i64, ptr %slot_5
  %t830 = add i64 0, 1
  %t831 = call i64 @ax.add(i64 %t829, i64 %t830)
  store i64 %t831, ptr %slot_5
  %t832 = add i64 0, 1
  store i64 %t832, ptr %slot_6
  br label %L29
L28:
  %t833 = load i64, ptr %slot_6
  %t834 = add i64 0, 1
  %t835 = call i64 @ax.add(i64 %t833, i64 %t834)
  store i64 %t835, ptr %slot_6
  br label %L29
L29:
  %t836 = load i64, ptr %slot_7
  %t837 = add i64 0, 1
  %t838 = call i64 @ax.add(i64 %t836, i64 %t837)
  store i64 %t838, ptr %slot_7
  br label %L24
L26:
  call void @axiom_out_reset()
  %t839 = load i64, ptr %slot_2
  %t840 = load i64, ptr %slot_3
  %t841 = call ptr @ax.cell(ptr @tbl.LoadedMods.col0, ptr @tbl.LoadedMods.len, i64 %t840)
  %t842 = load i64, ptr %t841
  %t843 = load i64, ptr %slot_3
  %t844 = call ptr @ax.cell(ptr @tbl.LoadedMods.col1, ptr @tbl.LoadedMods.len, i64 %t843)
  %t845 = load i64, ptr %t844
  %t846 = inttoptr i64 %t839 to ptr
  call void @axiom_out_slice(ptr %t846, i64 %t842, i64 %t845)
  %t847 = ptrtoint ptr @.str.288 to i64
  %t848 = inttoptr i64 %t847 to ptr
  call void @axiom_out_str(ptr %t848)
  %t849 = load i64, ptr %slot_5
  call void @axiom_out_u64(i64 %t849)
  %t850 = ptrtoint ptr @.str.289 to i64
  %t851 = inttoptr i64 %t850 to ptr
  call void @axiom_out_str(ptr %t851)
  %t852 = load i64, ptr %slot_6
  call void @axiom_out_u64(i64 %t852)
  %t853 = ptrtoint ptr @.str.290 to i64
  %t854 = inttoptr i64 %t853 to ptr
  call void @axiom_out_str(ptr %t854)
  %t855 = load i64, ptr %slot_1
  %t856 = inttoptr i64 %t855 to ptr
  call void @axiom_out_str(ptr %t856)
  %t857 = ptrtoint ptr @.str.291 to i64
  %t858 = call ptr @axiom_out_snapshot()
  %t859 = ptrtoint ptr %t858 to i64
  %t860 = inttoptr i64 %t857 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t860)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t861 = inttoptr i64 %t859 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t861)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  %t862 = add i64 0, 0
  %t863 = call ptr @ax.cell(ptr @tbl.State.col1, ptr @tbl.State.len, i64 %t862)
  %t864 = load i64, ptr %t863
  call void @axiom_io_exit(i64 %t864)
  ret i64 0
}

define i64 @s1_fn_refuse(i64 %arg_0, i64 %arg_1) {
L30:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t865 = load i64, ptr %slot_0
  %t866 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t865)
  %t867 = load i64, ptr %t866
  %t868 = load i64, ptr %slot_1
  %t869 = call i64 @s1_fn_refuse_at(i64 %t867, i64 %t868)
  ret i64 0
}

define i64 @s1_fn_refuse_name(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L31:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  call void @axiom_out_reset()
  %t870 = load i64, ptr %slot_1
  %t871 = inttoptr i64 %t870 to ptr
  call void @axiom_out_str(ptr %t871)
  %t872 = ptrtoint ptr @.str.292 to i64
  %t873 = inttoptr i64 %t872 to ptr
  call void @axiom_out_str(ptr %t873)
  %t874 = add i64 0, 0
  %t875 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t874)
  %t876 = load i64, ptr %t875
  %t877 = load i64, ptr %slot_0
  %t878 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t877)
  %t879 = load i64, ptr %t878
  %t880 = load i64, ptr %slot_0
  %t881 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t880)
  %t882 = load i64, ptr %t881
  %t883 = inttoptr i64 %t876 to ptr
  call void @axiom_out_slice(ptr %t883, i64 %t879, i64 %t882)
  %t884 = ptrtoint ptr @.str.293 to i64
  %t885 = inttoptr i64 %t884 to ptr
  call void @axiom_out_str(ptr %t885)
  %t886 = load i64, ptr %slot_2
  %t887 = inttoptr i64 %t886 to ptr
  call void @axiom_out_str(ptr %t887)
  %t888 = load i64, ptr %slot_0
  %t889 = call ptr @axiom_out_snapshot()
  %t890 = ptrtoint ptr %t889 to i64
  %t891 = call i64 @s1_fn_refuse(i64 %t888, i64 %t890)
  ret i64 0
}

define i64 @s1_fn_refuse_kind(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L32:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t892 = load i64, ptr %slot_1
  %t893 = call i64 @s1_fn_construct_of(i64 %t892)
  store i64 %t893, ptr %slot_3
  call void @axiom_out_reset()
  %t894 = load i64, ptr %slot_3
  %t895 = load i64, ptr @tbl.Constructs.len
  %t896 = icmp ult i64 %t894, %t895
  %t897 = zext i1 %t896 to i64
  %t898 = icmp ne i64 %t897, 0
  br i1 %t898, label %L33, label %L34
L33:
  %t899 = load i64, ptr %slot_3
  %t900 = call ptr @ax.cell(ptr @tbl.Constructs.col1, ptr @tbl.Constructs.len, i64 %t899)
  %t901 = load i64, ptr %t900
  %t902 = inttoptr i64 %t901 to ptr
  call void @axiom_out_str(ptr %t902)
  br label %L35
L34:
  %t903 = ptrtoint ptr @.str.294 to i64
  %t904 = inttoptr i64 %t903 to ptr
  call void @axiom_out_str(ptr %t904)
  %t905 = load i64, ptr %slot_1
  call void @axiom_out_u64(i64 %t905)
  br label %L35
L35:
  %t906 = load i64, ptr %slot_2
  %t907 = inttoptr i64 %t906 to ptr
  call void @axiom_out_str(ptr %t907)
  %t908 = load i64, ptr %slot_0
  %t909 = call ptr @axiom_out_snapshot()
  %t910 = ptrtoint ptr %t909 to i64
  %t911 = call i64 @s1_fn_refuse(i64 %t908, i64 %t910)
  ret i64 0
}

define i64 @s1_fn_output_failed(i64 %arg_0) {
L36:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t912 = ptrtoint ptr @.str.295 to i64
  %t913 = load i64, ptr %slot_0
  %t914 = inttoptr i64 %t912 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t914)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t915 = inttoptr i64 %t913 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t915)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  %t916 = add i64 0, 4
  call void @axiom_io_exit(i64 %t916)
  ret i64 0
}

define i64 @s1_fn_is_digit(i64 %arg_0) {
L37:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t917 = load i64, ptr %slot_0
  %t918 = add i64 0, 255
  %t919 = icmp ule i64 %t917, %t918
  %t920 = zext i1 %t919 to i64
  %t921 = icmp ne i64 %t920, 0
  br i1 %t921, label %L38, label %L39
L39:
  call void @axiom_fault(i32 6)
  unreachable
L38:
  %t922 = load i64, ptr %slot_0
  %t923 = add i64 0, 48
  %t924 = icmp uge i64 %t922, %t923
  %t925 = zext i1 %t924 to i64
  %t926 = icmp ne i64 %t925, 0
  br i1 %t926, label %L40, label %L41
L40:
  %t927 = load i64, ptr %slot_0
  %t928 = add i64 0, 57
  %t929 = icmp ule i64 %t927, %t928
  %t930 = zext i1 %t929 to i64
  br label %L41
L41:
  %t931 = phi i64 [ %t925, %L38 ], [ %t930, %L40 ]
  ret i64 %t931
}

define i64 @s1_fn_is_ident_start(i64 %arg_0) {
L42:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t932 = load i64, ptr %slot_0
  %t933 = add i64 0, 255
  %t934 = icmp ule i64 %t932, %t933
  %t935 = zext i1 %t934 to i64
  %t936 = icmp ne i64 %t935, 0
  br i1 %t936, label %L43, label %L44
L44:
  call void @axiom_fault(i32 6)
  unreachable
L43:
  %t937 = load i64, ptr %slot_0
  %t938 = add i64 0, 65
  %t939 = icmp uge i64 %t937, %t938
  %t940 = zext i1 %t939 to i64
  %t941 = icmp ne i64 %t940, 0
  br i1 %t941, label %L45, label %L46
L45:
  %t942 = load i64, ptr %slot_0
  %t943 = add i64 0, 90
  %t944 = icmp ule i64 %t942, %t943
  %t945 = zext i1 %t944 to i64
  br label %L46
L46:
  %t946 = phi i64 [ %t940, %L43 ], [ %t945, %L45 ]
  %t947 = icmp ne i64 %t946, 0
  br i1 %t947, label %L48, label %L47
L47:
  %t948 = load i64, ptr %slot_0
  %t949 = add i64 0, 97
  %t950 = icmp uge i64 %t948, %t949
  %t951 = zext i1 %t950 to i64
  %t952 = icmp ne i64 %t951, 0
  br i1 %t952, label %L49, label %L50
L49:
  %t953 = load i64, ptr %slot_0
  %t954 = add i64 0, 122
  %t955 = icmp ule i64 %t953, %t954
  %t956 = zext i1 %t955 to i64
  br label %L50
L50:
  %t957 = phi i64 [ %t951, %L47 ], [ %t956, %L49 ]
  br label %L48
L48:
  %t958 = phi i64 [ %t946, %L46 ], [ %t957, %L50 ]
  %t959 = icmp ne i64 %t958, 0
  br i1 %t959, label %L52, label %L51
L51:
  %t960 = load i64, ptr %slot_0
  %t961 = add i64 0, 95
  %t962 = icmp eq i64 %t960, %t961
  %t963 = zext i1 %t962 to i64
  br label %L52
L52:
  %t964 = phi i64 [ %t958, %L48 ], [ %t963, %L51 ]
  ret i64 %t964
}

define i64 @s1_fn_is_ident_cont(i64 %arg_0) {
L53:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t965 = load i64, ptr %slot_0
  %t966 = add i64 0, 255
  %t967 = icmp ule i64 %t965, %t966
  %t968 = zext i1 %t967 to i64
  %t969 = icmp ne i64 %t968, 0
  br i1 %t969, label %L54, label %L55
L55:
  call void @axiom_fault(i32 6)
  unreachable
L54:
  %t970 = load i64, ptr %slot_0
  %t971 = call i64 @s1_fn_is_ident_start(i64 %t970)
  %t972 = icmp ne i64 %t971, 0
  br i1 %t972, label %L57, label %L56
L56:
  %t973 = load i64, ptr %slot_0
  %t974 = call i64 @s1_fn_is_digit(i64 %t973)
  br label %L57
L57:
  %t975 = phi i64 [ %t971, %L54 ], [ %t974, %L56 ]
  ret i64 %t975
}

define i64 @s1_fn_is_space(i64 %arg_0) {
L58:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t976 = load i64, ptr %slot_0
  %t977 = add i64 0, 255
  %t978 = icmp ule i64 %t976, %t977
  %t979 = zext i1 %t978 to i64
  %t980 = icmp ne i64 %t979, 0
  br i1 %t980, label %L59, label %L60
L60:
  call void @axiom_fault(i32 6)
  unreachable
L59:
  %t981 = load i64, ptr %slot_0
  %t982 = add i64 0, 32
  %t983 = icmp eq i64 %t981, %t982
  %t984 = zext i1 %t983 to i64
  %t985 = icmp ne i64 %t984, 0
  br i1 %t985, label %L62, label %L61
L61:
  %t986 = load i64, ptr %slot_0
  %t987 = add i64 0, 9
  %t988 = icmp eq i64 %t986, %t987
  %t989 = zext i1 %t988 to i64
  br label %L62
L62:
  %t990 = phi i64 [ %t984, %L59 ], [ %t989, %L61 ]
  %t991 = icmp ne i64 %t990, 0
  br i1 %t991, label %L64, label %L63
L63:
  %t992 = load i64, ptr %slot_0
  %t993 = add i64 0, 10
  %t994 = icmp eq i64 %t992, %t993
  %t995 = zext i1 %t994 to i64
  br label %L64
L64:
  %t996 = phi i64 [ %t990, %L62 ], [ %t995, %L63 ]
  %t997 = icmp ne i64 %t996, 0
  br i1 %t997, label %L66, label %L65
L65:
  %t998 = load i64, ptr %slot_0
  %t999 = add i64 0, 13
  %t1000 = icmp eq i64 %t998, %t999
  %t1001 = zext i1 %t1000 to i64
  br label %L66
L66:
  %t1002 = phi i64 [ %t996, %L64 ], [ %t1001, %L65 ]
  ret i64 %t1002
}

define i64 @s1_fn_is_comment(i64 %arg_0, i64 %arg_1) {
L67:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1003 = load i64, ptr %slot_0
  %t1004 = load i64, ptr %slot_1
  %t1005 = inttoptr i64 %t1003 to ptr
  %t1006 = call i64 @axiom_str_byte_at(ptr %t1005, i64 %t1004)
  %t1007 = add i64 0, 47
  %t1008 = icmp eq i64 %t1006, %t1007
  %t1009 = zext i1 %t1008 to i64
  %t1010 = icmp ne i64 %t1009, 0
  br i1 %t1010, label %L68, label %L69
L68:
  %t1011 = load i64, ptr %slot_0
  %t1012 = load i64, ptr %slot_1
  %t1013 = add i64 0, 1
  %t1014 = call i64 @ax.add(i64 %t1012, i64 %t1013)
  %t1015 = inttoptr i64 %t1011 to ptr
  %t1016 = call i64 @axiom_str_byte_at(ptr %t1015, i64 %t1014)
  %t1017 = add i64 0, 47
  %t1018 = icmp eq i64 %t1016, %t1017
  %t1019 = zext i1 %t1018 to i64
  br label %L69
L69:
  %t1020 = phi i64 [ %t1009, %L67 ], [ %t1019, %L68 ]
  ret i64 %t1020
}

define i64 @s1_fn_skip_line(i64 %arg_0, i64 %arg_1) {
L70:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1021 = load i64, ptr %slot_1
  store i64 %t1021, ptr %slot_2
  br label %L71
L71:
  %t1022 = load i64, ptr %slot_2
  %t1023 = load i64, ptr %slot_0
  %t1024 = inttoptr i64 %t1023 to ptr
  %t1025 = call i64 @axiom_str_len(ptr %t1024)
  %t1026 = icmp ult i64 %t1022, %t1025
  %t1027 = zext i1 %t1026 to i64
  %t1028 = icmp ne i64 %t1027, 0
  br i1 %t1028, label %L74, label %L75
L74:
  %t1029 = load i64, ptr %slot_0
  %t1030 = load i64, ptr %slot_2
  %t1031 = inttoptr i64 %t1029 to ptr
  %t1032 = call i64 @axiom_str_byte_at(ptr %t1031, i64 %t1030)
  %t1033 = add i64 0, 10
  %t1034 = icmp ne i64 %t1032, %t1033
  %t1035 = zext i1 %t1034 to i64
  br label %L75
L75:
  %t1036 = phi i64 [ %t1027, %L71 ], [ %t1035, %L74 ]
  %t1037 = icmp ne i64 %t1036, 0
  br i1 %t1037, label %L72, label %L73
L72:
  %t1038 = load i64, ptr %slot_2
  %t1039 = add i64 0, 1
  %t1040 = call i64 @ax.add(i64 %t1038, i64 %t1039)
  store i64 %t1040, ptr %slot_2
  br label %L71
L73:
  %t1041 = load i64, ptr %slot_2
  ret i64 %t1041
}

define i64 @s1_fn_skip_space(i64 %arg_0, i64 %arg_1) {
L76:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1042 = load i64, ptr %slot_1
  store i64 %t1042, ptr %slot_2
  %t1043 = add i64 0, 1
  store i64 %t1043, ptr %slot_3
  br label %L77
L77:
  %t1044 = load i64, ptr %slot_3
  %t1045 = icmp ne i64 %t1044, 0
  br i1 %t1045, label %L78, label %L79
L78:
  %t1046 = load i64, ptr %slot_0
  %t1047 = load i64, ptr %slot_2
  %t1048 = call i64 @s1_fn_is_comment(i64 %t1046, i64 %t1047)
  %t1049 = icmp ne i64 %t1048, 0
  br i1 %t1049, label %L80, label %L81
L80:
  %t1050 = load i64, ptr %slot_0
  %t1051 = load i64, ptr %slot_2
  %t1052 = call i64 @s1_fn_skip_line(i64 %t1050, i64 %t1051)
  store i64 %t1052, ptr %slot_2
  br label %L82
L81:
  %t1053 = load i64, ptr %slot_2
  %t1054 = load i64, ptr %slot_0
  %t1055 = inttoptr i64 %t1054 to ptr
  %t1056 = call i64 @axiom_str_len(ptr %t1055)
  %t1057 = icmp ult i64 %t1053, %t1056
  %t1058 = zext i1 %t1057 to i64
  %t1059 = icmp ne i64 %t1058, 0
  br i1 %t1059, label %L83, label %L84
L83:
  %t1060 = load i64, ptr %slot_0
  %t1061 = load i64, ptr %slot_2
  %t1062 = inttoptr i64 %t1060 to ptr
  %t1063 = call i64 @axiom_str_byte_at(ptr %t1062, i64 %t1061)
  %t1064 = call i64 @s1_fn_is_space(i64 %t1063)
  br label %L84
L84:
  %t1065 = phi i64 [ %t1058, %L81 ], [ %t1064, %L83 ]
  %t1066 = icmp ne i64 %t1065, 0
  br i1 %t1066, label %L85, label %L86
L85:
  %t1067 = load i64, ptr %slot_2
  %t1068 = add i64 0, 1
  %t1069 = call i64 @ax.add(i64 %t1067, i64 %t1068)
  store i64 %t1069, ptr %slot_2
  br label %L87
L86:
  %t1070 = add i64 0, 0
  store i64 %t1070, ptr %slot_3
  br label %L87
L87:
  br label %L82
L82:
  br label %L77
L79:
  %t1071 = load i64, ptr %slot_2
  ret i64 %t1071
}

define i64 @s1_fn_skip_name(i64 %arg_0, i64 %arg_1) {
L88:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1072 = load i64, ptr %slot_1
  store i64 %t1072, ptr %slot_2
  %t1073 = load i64, ptr %slot_0
  %t1074 = load i64, ptr %slot_2
  %t1075 = inttoptr i64 %t1073 to ptr
  %t1076 = call i64 @axiom_str_byte_at(ptr %t1075, i64 %t1074)
  %t1077 = call i64 @s1_fn_is_ident_start(i64 %t1076)
  %t1078 = icmp ne i64 %t1077, 0
  br i1 %t1078, label %L89, label %L90
L89:
  br label %L92
L92:
  %t1079 = load i64, ptr %slot_0
  %t1080 = load i64, ptr %slot_2
  %t1081 = inttoptr i64 %t1079 to ptr
  %t1082 = call i64 @axiom_str_byte_at(ptr %t1081, i64 %t1080)
  %t1083 = call i64 @s1_fn_is_ident_cont(i64 %t1082)
  %t1084 = icmp ne i64 %t1083, 0
  br i1 %t1084, label %L93, label %L94
L93:
  %t1085 = load i64, ptr %slot_2
  %t1086 = add i64 0, 1
  %t1087 = call i64 @ax.add(i64 %t1085, i64 %t1086)
  store i64 %t1087, ptr %slot_2
  br label %L92
L94:
  br label %L91
L90:
  br label %L91
L91:
  %t1088 = load i64, ptr %slot_2
  ret i64 %t1088
}

define i64 @s1_fn_skip_semicolon(i64 %arg_0, i64 %arg_1) {
L95:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1089 = load i64, ptr %slot_0
  %t1090 = load i64, ptr %slot_1
  %t1091 = call i64 @s1_fn_skip_space(i64 %t1089, i64 %t1090)
  store i64 %t1091, ptr %slot_2
  %t1092 = load i64, ptr %slot_0
  %t1093 = load i64, ptr %slot_2
  %t1094 = inttoptr i64 %t1092 to ptr
  %t1095 = call i64 @axiom_str_byte_at(ptr %t1094, i64 %t1093)
  %t1096 = add i64 0, 59
  %t1097 = icmp eq i64 %t1095, %t1096
  %t1098 = zext i1 %t1097 to i64
  %t1099 = icmp ne i64 %t1098, 0
  br i1 %t1099, label %L96, label %L97
L96:
  %t1100 = load i64, ptr %slot_2
  %t1101 = add i64 0, 1
  %t1102 = call i64 @ax.add(i64 %t1100, i64 %t1101)
  ret i64 %t1102
L97:
  br label %L98
L98:
  %t1103 = load i64, ptr %slot_2
  ret i64 %t1103
}

define i64 @s1_fn_is_loaded(i64 %arg_0, i64 %arg_1) {
L99:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1104 = add i64 0, 0
  store i64 %t1104, ptr %slot_2
  br label %L100
L100:
  %t1105 = load i64, ptr %slot_2
  %t1106 = load i64, ptr @tbl.LoadedMods.len
  %t1107 = icmp ult i64 %t1105, %t1106
  %t1108 = zext i1 %t1107 to i64
  %t1109 = icmp ne i64 %t1108, 0
  br i1 %t1109, label %L101, label %L102
L101:
  %t1110 = add i64 0, 0
  %t1111 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1110)
  %t1112 = load i64, ptr %t1111
  %t1113 = load i64, ptr %slot_0
  %t1114 = load i64, ptr %slot_1
  %t1115 = load i64, ptr %slot_2
  %t1116 = call ptr @ax.cell(ptr @tbl.LoadedMods.col0, ptr @tbl.LoadedMods.len, i64 %t1115)
  %t1117 = load i64, ptr %t1116
  %t1118 = load i64, ptr %slot_2
  %t1119 = call ptr @ax.cell(ptr @tbl.LoadedMods.col1, ptr @tbl.LoadedMods.len, i64 %t1118)
  %t1120 = load i64, ptr %t1119
  %t1121 = inttoptr i64 %t1112 to ptr
  %t1122 = call i8 @axiom_str_slice_eq(ptr %t1121, i64 %t1113, i64 %t1114, i64 %t1117, i64 %t1120)
  %t1123 = zext i8 %t1122 to i64
  %t1124 = icmp ne i64 %t1123, 0
  br i1 %t1124, label %L103, label %L104
L103:
  %t1125 = add i64 0, 1
  ret i64 %t1125
L104:
  br label %L105
L105:
  %t1126 = load i64, ptr %slot_2
  %t1127 = add i64 0, 1
  %t1128 = call i64 @ax.add(i64 %t1126, i64 %t1127)
  store i64 %t1128, ptr %slot_2
  br label %L100
L102:
  %t1129 = add i64 0, 0
  ret i64 %t1129
}

define i64 @s1_fn_check_file(i64 %arg_0, i64 %arg_1) {
L106:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1130 = load i64, ptr %slot_0
  %t1131 = inttoptr i64 %t1130 to ptr
  %t1132 = call i64 @axiom_str_len(ptr %t1131)
  store i64 %t1132, ptr %slot_2
  %t1133 = load i64, ptr %slot_2
  %t1134 = add i64 0, 0
  %t1135 = icmp eq i64 %t1133, %t1134
  %t1136 = zext i1 %t1135 to i64
  %t1137 = icmp ne i64 %t1136, 0
  br i1 %t1137, label %L107, label %L108
L107:
  %t1138 = load i64, ptr %slot_1
  %t1139 = ptrtoint ptr @.str.296 to i64
  %t1140 = call i64 @s1_fn_refuse_at(i64 %t1138, i64 %t1139)
  br label %L109
L108:
  br label %L109
L109:
  %t1141 = add i64 0, 0
  store i64 %t1141, ptr %slot_3
  br label %L110
L110:
  %t1142 = load i64, ptr %slot_3
  %t1143 = load i64, ptr %slot_2
  %t1144 = icmp ult i64 %t1142, %t1143
  %t1145 = zext i1 %t1144 to i64
  %t1146 = icmp ne i64 %t1145, 0
  br i1 %t1146, label %L111, label %L112
L111:
  %t1147 = load i64, ptr %slot_0
  %t1148 = load i64, ptr %slot_3
  %t1149 = inttoptr i64 %t1147 to ptr
  %t1150 = call i64 @axiom_str_byte_at(ptr %t1149, i64 %t1148)
  %t1151 = add i64 0, 0
  %t1152 = icmp eq i64 %t1150, %t1151
  %t1153 = zext i1 %t1152 to i64
  %t1154 = icmp ne i64 %t1153, 0
  br i1 %t1154, label %L113, label %L114
L113:
  %t1155 = load i64, ptr %slot_1
  %t1156 = ptrtoint ptr @.str.297 to i64
  %t1157 = call i64 @s1_fn_refuse_at(i64 %t1155, i64 %t1156)
  br label %L115
L114:
  br label %L115
L115:
  %t1158 = load i64, ptr %slot_3
  %t1159 = add i64 0, 1
  %t1160 = call i64 @ax.add(i64 %t1158, i64 %t1159)
  store i64 %t1160, ptr %slot_3
  br label %L110
L112:
  ret i64 0
}

define i64 @s1_fn_load_imports(i64 %arg_0, i64 %arg_1) {
L116:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1161 = add i64 0, 0
  %t1162 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1161)
  %t1163 = load i64, ptr %t1162
  %t1164 = load i64, ptr %slot_1
  %t1165 = call ptr @ax.cell(ptr @tbl.LoadedMods.col2, ptr @tbl.LoadedMods.len, i64 %t1164)
  %t1166 = load i64, ptr %t1165
  %t1167 = call i64 @s1_fn_skip_space(i64 %t1163, i64 %t1166)
  store i64 %t1167, ptr %slot_2
  %t1168 = add i64 0, 0
  %t1169 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1168)
  %t1170 = load i64, ptr %t1169
  %t1171 = load i64, ptr %slot_2
  %t1172 = call i64 @s1_fn_skip_name(i64 %t1170, i64 %t1171)
  store i64 %t1172, ptr %slot_3
  %t1173 = add i64 0, 0
  %t1174 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1173)
  %t1175 = load i64, ptr %t1174
  %t1176 = load i64, ptr %slot_2
  %t1177 = load i64, ptr %slot_3
  %t1178 = load i64, ptr %slot_2
  %t1179 = call i64 @ax.sub(i64 %t1177, i64 %t1178)
  %t1180 = ptrtoint ptr @.str.298 to i64
  %t1181 = inttoptr i64 %t1175 to ptr
  %t1182 = inttoptr i64 %t1180 to ptr
  %t1183 = call i8 @axiom_str_eq_slice(ptr %t1181, i64 %t1176, i64 %t1179, ptr %t1182)
  %t1184 = zext i8 %t1183 to i64
  %t1185 = xor i64 %t1184, 1
  %t1186 = icmp ne i64 %t1185, 0
  br i1 %t1186, label %L117, label %L118
L117:
  %t1187 = load i64, ptr %slot_2
  %t1188 = ptrtoint ptr @.str.299 to i64
  %t1189 = call i64 @s1_fn_refuse_at(i64 %t1187, i64 %t1188)
  br label %L119
L118:
  br label %L119
L119:
  %t1190 = add i64 0, 0
  %t1191 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1190)
  %t1192 = load i64, ptr %t1191
  %t1193 = load i64, ptr %slot_3
  %t1194 = call i64 @s1_fn_skip_space(i64 %t1192, i64 %t1193)
  store i64 %t1194, ptr %slot_4
  %t1195 = add i64 0, 0
  %t1196 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1195)
  %t1197 = load i64, ptr %t1196
  %t1198 = load i64, ptr %slot_4
  %t1199 = call i64 @s1_fn_skip_name(i64 %t1197, i64 %t1198)
  store i64 %t1199, ptr %slot_3
  %t1200 = load i64, ptr %slot_1
  %t1201 = add i64 0, 0
  %t1202 = icmp eq i64 %t1200, %t1201
  %t1203 = zext i1 %t1202 to i64
  %t1204 = icmp ne i64 %t1203, 0
  br i1 %t1204, label %L120, label %L121
L120:
  %t1205 = add i64 0, 0
  %t1206 = load i64, ptr %slot_4
  %t1207 = call ptr @ax.cell(ptr @tbl.LoadedMods.col0, ptr @tbl.LoadedMods.len, i64 %t1205)
  store i64 %t1206, ptr %t1207
  %t1208 = add i64 0, 0
  %t1209 = load i64, ptr %slot_3
  %t1210 = load i64, ptr %slot_4
  %t1211 = call i64 @ax.sub(i64 %t1209, i64 %t1210)
  %t1212 = call ptr @ax.cell(ptr @tbl.LoadedMods.col1, ptr @tbl.LoadedMods.len, i64 %t1208)
  store i64 %t1211, ptr %t1212
  br label %L122
L121:
  %t1213 = add i64 0, 0
  %t1214 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1213)
  %t1215 = load i64, ptr %t1214
  %t1216 = load i64, ptr %slot_4
  %t1217 = load i64, ptr %slot_3
  %t1218 = load i64, ptr %slot_4
  %t1219 = call i64 @ax.sub(i64 %t1217, i64 %t1218)
  %t1220 = load i64, ptr %slot_1
  %t1221 = call ptr @ax.cell(ptr @tbl.LoadedMods.col0, ptr @tbl.LoadedMods.len, i64 %t1220)
  %t1222 = load i64, ptr %t1221
  %t1223 = load i64, ptr %slot_1
  %t1224 = call ptr @ax.cell(ptr @tbl.LoadedMods.col1, ptr @tbl.LoadedMods.len, i64 %t1223)
  %t1225 = load i64, ptr %t1224
  %t1226 = inttoptr i64 %t1215 to ptr
  %t1227 = call i8 @axiom_str_slice_eq(ptr %t1226, i64 %t1216, i64 %t1219, i64 %t1222, i64 %t1225)
  %t1228 = zext i8 %t1227 to i64
  %t1229 = xor i64 %t1228, 1
  %t1230 = icmp ne i64 %t1229, 0
  br i1 %t1230, label %L123, label %L124
L123:
  %t1231 = load i64, ptr %slot_4
  %t1232 = ptrtoint ptr @.str.300 to i64
  %t1233 = call i64 @s1_fn_refuse_at(i64 %t1231, i64 %t1232)
  br label %L125
L124:
  br label %L125
L125:
  br label %L122
L122:
  %t1234 = load i64, ptr %slot_1
  %t1235 = load i64, ptr %slot_2
  %t1236 = call ptr @ax.cell(ptr @tbl.LoadedMods.col3, ptr @tbl.LoadedMods.len, i64 %t1234)
  store i64 %t1235, ptr %t1236
  %t1237 = add i64 0, 0
  %t1238 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1237)
  %t1239 = load i64, ptr %t1238
  %t1240 = add i64 0, 0
  %t1241 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1240)
  %t1242 = load i64, ptr %t1241
  %t1243 = load i64, ptr %slot_3
  %t1244 = call i64 @s1_fn_skip_semicolon(i64 %t1242, i64 %t1243)
  %t1245 = call i64 @s1_fn_skip_space(i64 %t1239, i64 %t1244)
  store i64 %t1245, ptr %slot_5
  %t1246 = add i64 0, 0
  %t1247 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1246)
  %t1248 = load i64, ptr %t1247
  %t1249 = load i64, ptr %slot_5
  %t1250 = call i64 @s1_fn_skip_name(i64 %t1248, i64 %t1249)
  store i64 %t1250, ptr %slot_3
  br label %L126
L126:
  %t1251 = add i64 0, 0
  %t1252 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1251)
  %t1253 = load i64, ptr %t1252
  %t1254 = load i64, ptr %slot_5
  %t1255 = load i64, ptr %slot_3
  %t1256 = load i64, ptr %slot_5
  %t1257 = call i64 @ax.sub(i64 %t1255, i64 %t1256)
  %t1258 = ptrtoint ptr @.str.301 to i64
  %t1259 = inttoptr i64 %t1253 to ptr
  %t1260 = inttoptr i64 %t1258 to ptr
  %t1261 = call i8 @axiom_str_eq_slice(ptr %t1259, i64 %t1254, i64 %t1257, ptr %t1260)
  %t1262 = zext i8 %t1261 to i64
  %t1263 = icmp ne i64 %t1262, 0
  br i1 %t1263, label %L127, label %L128
L127:
  %t1264 = add i64 0, 0
  %t1265 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1264)
  %t1266 = load i64, ptr %t1265
  %t1267 = load i64, ptr %slot_3
  %t1268 = call i64 @s1_fn_skip_space(i64 %t1266, i64 %t1267)
  store i64 %t1268, ptr %slot_6
  %t1269 = add i64 0, 0
  %t1270 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1269)
  %t1271 = load i64, ptr %t1270
  %t1272 = load i64, ptr %slot_6
  %t1273 = call i64 @s1_fn_skip_name(i64 %t1271, i64 %t1272)
  store i64 %t1273, ptr %slot_3
  %t1274 = load i64, ptr %slot_6
  %t1275 = load i64, ptr %slot_3
  %t1276 = load i64, ptr %slot_6
  %t1277 = call i64 @ax.sub(i64 %t1275, i64 %t1276)
  %t1278 = call i64 @s1_fn_is_loaded(i64 %t1274, i64 %t1277)
  %t1279 = xor i64 %t1278, 1
  %t1280 = icmp ne i64 %t1279, 0
  br i1 %t1280, label %L129, label %L130
L129:
  %t1281 = load i64, ptr %slot_0
  %t1282 = add i64 0, 0
  %t1283 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1282)
  %t1284 = load i64, ptr %t1283
  %t1285 = load i64, ptr %slot_6
  %t1286 = load i64, ptr %slot_3
  %t1287 = load i64, ptr %slot_6
  %t1288 = call i64 @ax.sub(i64 %t1286, i64 %t1287)
  %t1289 = inttoptr i64 %t1281 to ptr
  %t1290 = inttoptr i64 %t1284 to ptr
  %t1291 = call ptr @axiom_io_read_sibling(ptr %t1289, ptr %t1290, i64 %t1285, i64 %t1288)
  %t1292 = ptrtoint ptr %t1291 to i64
  store i64 %t1292, ptr %slot_7
  %t1293 = load i64, ptr %slot_7
  %t1294 = load i64, ptr %slot_6
  %t1295 = call i64 @s1_fn_check_file(i64 %t1293, i64 %t1294)
  call void @axiom_out_reset()
  %t1296 = add i64 0, 0
  %t1297 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1296)
  %t1298 = load i64, ptr %t1297
  %t1299 = inttoptr i64 %t1298 to ptr
  call void @axiom_out_str(ptr %t1299)
  %t1300 = ptrtoint ptr @.str.302 to i64
  %t1301 = inttoptr i64 %t1300 to ptr
  call void @axiom_out_str(ptr %t1301)
  %t1302 = call i64 @axiom_out_len()
  store i64 %t1302, ptr %slot_8
  %t1303 = load i64, ptr %slot_7
  %t1304 = inttoptr i64 %t1303 to ptr
  call void @axiom_out_str(ptr %t1304)
  %t1305 = add i64 0, 0
  %t1306 = call ptr @axiom_out_snapshot()
  %t1307 = ptrtoint ptr %t1306 to i64
  %t1308 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1305)
  store i64 %t1307, ptr %t1308
  %t1309 = load i64, ptr %slot_6
  %t1310 = load i64, ptr %slot_3
  %t1311 = load i64, ptr %slot_6
  %t1312 = call i64 @ax.sub(i64 %t1310, i64 %t1311)
  %t1313 = load i64, ptr %slot_8
  %t1314 = add i64 0, 0
  %t1315 = call i64 @tbl.LoadedMods.insert(i64 %t1309, i64 %t1312, i64 %t1313, i64 %t1314)
  store i64 %t1315, ptr %slot_9
  br label %L131
L130:
  br label %L131
L131:
  %t1316 = add i64 0, 0
  %t1317 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1316)
  %t1318 = load i64, ptr %t1317
  %t1319 = add i64 0, 0
  %t1320 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1319)
  %t1321 = load i64, ptr %t1320
  %t1322 = load i64, ptr %slot_3
  %t1323 = call i64 @s1_fn_skip_semicolon(i64 %t1321, i64 %t1322)
  %t1324 = call i64 @s1_fn_skip_space(i64 %t1318, i64 %t1323)
  store i64 %t1324, ptr %slot_5
  %t1325 = add i64 0, 0
  %t1326 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1325)
  %t1327 = load i64, ptr %t1326
  %t1328 = load i64, ptr %slot_5
  %t1329 = call i64 @s1_fn_skip_name(i64 %t1327, i64 %t1328)
  store i64 %t1329, ptr %slot_3
  br label %L126
L128:
  ret i64 0
}

define i64 @s1_fn_load_workspace(i64 %arg_0) {
L132:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 0, ptr @tbl.LoadedMods.len
  %t1330 = add i64 0, 0
  %t1331 = add i64 0, 0
  %t1332 = add i64 0, 0
  %t1333 = add i64 0, 0
  %t1334 = call i64 @tbl.LoadedMods.insert(i64 %t1330, i64 %t1331, i64 %t1332, i64 %t1333)
  store i64 %t1334, ptr %slot_1
  %t1335 = load i64, ptr %slot_0
  %t1336 = inttoptr i64 %t1335 to ptr
  %t1337 = call ptr @axiom_io_read_file(ptr %t1336)
  %t1338 = ptrtoint ptr %t1337 to i64
  store i64 %t1338, ptr %slot_2
  %t1339 = load i64, ptr %slot_2
  %t1340 = inttoptr i64 %t1339 to ptr
  %t1341 = call i64 @axiom_str_len(ptr %t1340)
  %t1342 = add i64 0, 0
  %t1343 = icmp eq i64 %t1341, %t1342
  %t1344 = zext i1 %t1343 to i64
  %t1345 = icmp ne i64 %t1344, 0
  br i1 %t1345, label %L133, label %L134
L133:
  %t1346 = ptrtoint ptr @.str.303 to i64
  %t1347 = load i64, ptr %slot_0
  %t1348 = inttoptr i64 %t1346 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t1348)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t1349 = inttoptr i64 %t1347 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t1349)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  %t1350 = add i64 0, 1
  call void @axiom_io_exit(i64 %t1350)
  br label %L135
L134:
  br label %L135
L135:
  %t1351 = load i64, ptr %slot_2
  %t1352 = add i64 0, 0
  %t1353 = call i64 @s1_fn_check_file(i64 %t1351, i64 %t1352)
  %t1354 = add i64 0, 0
  %t1355 = load i64, ptr %slot_2
  %t1356 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1354)
  store i64 %t1355, ptr %t1356
  %t1357 = add i64 0, 0
  store i64 %t1357, ptr %slot_3
  br label %L136
L136:
  %t1358 = load i64, ptr %slot_3
  %t1359 = load i64, ptr @tbl.LoadedMods.len
  %t1360 = icmp ult i64 %t1358, %t1359
  %t1361 = zext i1 %t1360 to i64
  %t1362 = icmp ne i64 %t1361, 0
  br i1 %t1362, label %L137, label %L138
L137:
  %t1363 = load i64, ptr %slot_0
  %t1364 = load i64, ptr %slot_3
  %t1365 = call i64 @s1_fn_load_imports(i64 %t1363, i64 %t1364)
  %t1366 = load i64, ptr %slot_3
  %t1367 = add i64 0, 1
  %t1368 = call i64 @ax.add(i64 %t1366, i64 %t1367)
  store i64 %t1368, ptr %slot_3
  br label %L136
L138:
  ret i64 0
}

define i64 @s1_fn_classify_word(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L139:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t1369 = add i64 0, 0
  store i64 %t1369, ptr %slot_3
  br label %L140
L140:
  %t1370 = load i64, ptr %slot_3
  %t1371 = load i64, ptr @tbl.Words.len
  %t1372 = icmp ult i64 %t1370, %t1371
  %t1373 = zext i1 %t1372 to i64
  %t1374 = icmp ne i64 %t1373, 0
  br i1 %t1374, label %L141, label %L142
L141:
  %t1375 = load i64, ptr %slot_0
  %t1376 = load i64, ptr %slot_1
  %t1377 = load i64, ptr %slot_2
  %t1378 = load i64, ptr %slot_3
  %t1379 = call ptr @ax.cell(ptr @tbl.Words.col0, ptr @tbl.Words.len, i64 %t1378)
  %t1380 = load i64, ptr %t1379
  %t1381 = inttoptr i64 %t1375 to ptr
  %t1382 = inttoptr i64 %t1380 to ptr
  %t1383 = call i8 @axiom_str_eq_slice(ptr %t1381, i64 %t1376, i64 %t1377, ptr %t1382)
  %t1384 = zext i8 %t1383 to i64
  %t1385 = icmp ne i64 %t1384, 0
  br i1 %t1385, label %L143, label %L144
L143:
  %t1386 = load i64, ptr %slot_3
  %t1387 = call ptr @ax.cell(ptr @tbl.Words.col1, ptr @tbl.Words.len, i64 %t1386)
  %t1388 = load i64, ptr %t1387
  ret i64 %t1388
L144:
  br label %L145
L145:
  %t1389 = load i64, ptr %slot_3
  %t1390 = add i64 0, 1
  %t1391 = call i64 @ax.add(i64 %t1389, i64 %t1390)
  store i64 %t1391, ptr %slot_3
  br label %L140
L142:
  %t1392 = add i64 0, 20
  ret i64 %t1392
}

define i64 @s1_fn_find_symbol(i64 %arg_0, i64 %arg_1) {
L146:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1393 = add i64 0, 0
  store i64 %t1393, ptr %slot_2
  br label %L147
L147:
  %t1394 = load i64, ptr %slot_2
  %t1395 = load i64, ptr @tbl.Symbols.len
  %t1396 = icmp ult i64 %t1394, %t1395
  %t1397 = zext i1 %t1396 to i64
  %t1398 = icmp ne i64 %t1397, 0
  br i1 %t1398, label %L148, label %L149
L148:
  %t1399 = load i64, ptr %slot_0
  %t1400 = load i64, ptr %slot_1
  %t1401 = load i64, ptr %slot_2
  %t1402 = call ptr @ax.cell(ptr @tbl.Symbols.col1, ptr @tbl.Symbols.len, i64 %t1401)
  %t1403 = load i64, ptr %t1402
  %t1404 = load i64, ptr %slot_2
  %t1405 = call ptr @ax.cell(ptr @tbl.Symbols.col0, ptr @tbl.Symbols.len, i64 %t1404)
  %t1406 = load i64, ptr %t1405
  %t1407 = inttoptr i64 %t1399 to ptr
  %t1408 = inttoptr i64 %t1406 to ptr
  %t1409 = call i8 @axiom_str_eq_slice(ptr %t1407, i64 %t1400, i64 %t1403, ptr %t1408)
  %t1410 = zext i8 %t1409 to i64
  %t1411 = icmp ne i64 %t1410, 0
  br i1 %t1411, label %L150, label %L151
L150:
  %t1412 = load i64, ptr %slot_2
  ret i64 %t1412
L151:
  br label %L152
L152:
  %t1413 = load i64, ptr %slot_2
  %t1414 = add i64 0, 1
  %t1415 = call i64 @ax.add(i64 %t1413, i64 %t1414)
  store i64 %t1415, ptr %slot_2
  br label %L147
L149:
  %t1416 = load i64, ptr %slot_2
  ret i64 %t1416
}

define i64 @s1_fn_add_token(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3) {
L153:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  %t1417 = load i64, ptr @tbl.Tokens.len
  store i64 %t1417, ptr %slot_4
  %t1418 = load i64, ptr %slot_0
  %t1419 = load i64, ptr %slot_1
  %t1420 = load i64, ptr %slot_2
  %t1421 = load i64, ptr %slot_1
  %t1422 = call i64 @ax.sub(i64 %t1420, i64 %t1421)
  %t1423 = load i64, ptr %slot_3
  %t1424 = call i64 @tbl.Tokens.insert(i64 %t1418, i64 %t1419, i64 %t1422, i64 %t1423)
  store i64 %t1424, ptr %slot_5
  %t1425 = load i64, ptr %slot_0
  %t1426 = add i64 0, 98
  %t1427 = icmp eq i64 %t1425, %t1426
  %t1428 = zext i1 %t1427 to i64
  %t1429 = icmp ne i64 %t1428, 0
  br i1 %t1429, label %L154, label %L155
L154:
  %t1430 = load i64, ptr %slot_4
  %t1431 = ptrtoint ptr @.str.304 to i64
  %t1432 = ptrtoint ptr @.str.305 to i64
  %t1433 = call i64 @s1_fn_refuse_name(i64 %t1430, i64 %t1431, i64 %t1432)
  br label %L156
L155:
  br label %L156
L156:
  ret i64 0
}

define i64 @s1_fn_lex_string(i64 %arg_0, i64 %arg_1) {
L157:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1434 = load i64, ptr %slot_1
  %t1435 = add i64 0, 1
  %t1436 = call i64 @ax.add(i64 %t1434, i64 %t1435)
  store i64 %t1436, ptr %slot_2
  %t1437 = load i64, ptr %slot_0
  %t1438 = load i64, ptr %slot_2
  %t1439 = inttoptr i64 %t1437 to ptr
  %t1440 = call i64 @axiom_str_byte_at(ptr %t1439, i64 %t1438)
  store i64 %t1440, ptr %slot_3
  br label %L158
L158:
  %t1441 = load i64, ptr %slot_3
  %t1442 = add i64 0, 34
  %t1443 = icmp ne i64 %t1441, %t1442
  %t1444 = zext i1 %t1443 to i64
  %t1445 = icmp ne i64 %t1444, 0
  br i1 %t1445, label %L159, label %L160
L159:
  %t1446 = load i64, ptr %slot_2
  %t1447 = load i64, ptr %slot_0
  %t1448 = inttoptr i64 %t1447 to ptr
  %t1449 = call i64 @axiom_str_len(ptr %t1448)
  %t1450 = icmp uge i64 %t1446, %t1449
  %t1451 = zext i1 %t1450 to i64
  %t1452 = icmp ne i64 %t1451, 0
  br i1 %t1452, label %L162, label %L161
L161:
  %t1453 = load i64, ptr %slot_3
  %t1454 = add i64 0, 10
  %t1455 = icmp eq i64 %t1453, %t1454
  %t1456 = zext i1 %t1455 to i64
  br label %L162
L162:
  %t1457 = phi i64 [ %t1451, %L159 ], [ %t1456, %L161 ]
  %t1458 = icmp ne i64 %t1457, 0
  br i1 %t1458, label %L163, label %L164
L163:
  %t1459 = load i64, ptr %slot_1
  %t1460 = ptrtoint ptr @.str.306 to i64
  %t1461 = call i64 @s1_fn_refuse_at(i64 %t1459, i64 %t1460)
  br label %L165
L164:
  br label %L165
L165:
  %t1462 = load i64, ptr %slot_3
  %t1463 = add i64 0, 92
  %t1464 = icmp eq i64 %t1462, %t1463
  %t1465 = zext i1 %t1464 to i64
  %t1466 = icmp ne i64 %t1465, 0
  br i1 %t1466, label %L166, label %L167
L166:
  %t1467 = load i64, ptr %slot_2
  %t1468 = add i64 0, 1
  %t1469 = call i64 @ax.add(i64 %t1467, i64 %t1468)
  store i64 %t1469, ptr %slot_2
  %t1470 = load i64, ptr %slot_0
  %t1471 = load i64, ptr %slot_2
  %t1472 = inttoptr i64 %t1470 to ptr
  %t1473 = call i64 @axiom_str_byte_at(ptr %t1472, i64 %t1471)
  store i64 %t1473, ptr %slot_3
  %t1474 = load i64, ptr %slot_3
  %t1475 = add i64 0, 110
  %t1476 = icmp ne i64 %t1474, %t1475
  %t1477 = zext i1 %t1476 to i64
  %t1478 = icmp ne i64 %t1477, 0
  br i1 %t1478, label %L169, label %L170
L169:
  %t1479 = load i64, ptr %slot_3
  %t1480 = add i64 0, 116
  %t1481 = icmp ne i64 %t1479, %t1480
  %t1482 = zext i1 %t1481 to i64
  br label %L170
L170:
  %t1483 = phi i64 [ %t1477, %L166 ], [ %t1482, %L169 ]
  %t1484 = icmp ne i64 %t1483, 0
  br i1 %t1484, label %L171, label %L172
L171:
  %t1485 = load i64, ptr %slot_3
  %t1486 = add i64 0, 114
  %t1487 = icmp ne i64 %t1485, %t1486
  %t1488 = zext i1 %t1487 to i64
  br label %L172
L172:
  %t1489 = phi i64 [ %t1483, %L170 ], [ %t1488, %L171 ]
  %t1490 = icmp ne i64 %t1489, 0
  br i1 %t1490, label %L173, label %L174
L173:
  %t1491 = load i64, ptr %slot_3
  %t1492 = add i64 0, 34
  %t1493 = icmp ne i64 %t1491, %t1492
  %t1494 = zext i1 %t1493 to i64
  br label %L174
L174:
  %t1495 = phi i64 [ %t1489, %L172 ], [ %t1494, %L173 ]
  %t1496 = icmp ne i64 %t1495, 0
  br i1 %t1496, label %L175, label %L176
L175:
  %t1497 = load i64, ptr %slot_3
  %t1498 = add i64 0, 92
  %t1499 = icmp ne i64 %t1497, %t1498
  %t1500 = zext i1 %t1499 to i64
  br label %L176
L176:
  %t1501 = phi i64 [ %t1495, %L174 ], [ %t1500, %L175 ]
  %t1502 = icmp ne i64 %t1501, 0
  br i1 %t1502, label %L177, label %L178
L177:
  %t1503 = load i64, ptr %slot_2
  %t1504 = ptrtoint ptr @.str.307 to i64
  %t1505 = call i64 @s1_fn_refuse_at(i64 %t1503, i64 %t1504)
  br label %L179
L178:
  br label %L179
L179:
  br label %L168
L167:
  br label %L168
L168:
  %t1506 = load i64, ptr %slot_2
  %t1507 = add i64 0, 1
  %t1508 = call i64 @ax.add(i64 %t1506, i64 %t1507)
  store i64 %t1508, ptr %slot_2
  %t1509 = load i64, ptr %slot_0
  %t1510 = load i64, ptr %slot_2
  %t1511 = inttoptr i64 %t1509 to ptr
  %t1512 = call i64 @axiom_str_byte_at(ptr %t1511, i64 %t1510)
  store i64 %t1512, ptr %slot_3
  br label %L158
L160:
  %t1513 = add i64 0, 22
  %t1514 = load i64, ptr %slot_1
  %t1515 = add i64 0, 1
  %t1516 = call i64 @ax.add(i64 %t1514, i64 %t1515)
  %t1517 = load i64, ptr %slot_2
  %t1518 = add i64 0, 0
  %t1519 = call i64 @s1_fn_add_token(i64 %t1513, i64 %t1516, i64 %t1517, i64 %t1518)
  %t1520 = load i64, ptr %slot_2
  %t1521 = add i64 0, 1
  %t1522 = call i64 @ax.add(i64 %t1520, i64 %t1521)
  ret i64 %t1522
}

define i64 @s1_fn_lex_number(i64 %arg_0, i64 %arg_1) {
L180:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1523 = load i64, ptr %slot_1
  store i64 %t1523, ptr %slot_2
  %t1524 = add i64 0, 0
  store i64 %t1524, ptr %slot_3
  %t1525 = load i64, ptr %slot_0
  %t1526 = load i64, ptr %slot_2
  %t1527 = inttoptr i64 %t1525 to ptr
  %t1528 = call i64 @axiom_str_byte_at(ptr %t1527, i64 %t1526)
  store i64 %t1528, ptr %slot_4
  br label %L181
L181:
  %t1529 = load i64, ptr %slot_4
  %t1530 = call i64 @s1_fn_is_digit(i64 %t1529)
  %t1531 = icmp ne i64 %t1530, 0
  br i1 %t1531, label %L185, label %L184
L184:
  %t1532 = load i64, ptr %slot_4
  %t1533 = add i64 0, 95
  %t1534 = icmp eq i64 %t1532, %t1533
  %t1535 = zext i1 %t1534 to i64
  br label %L185
L185:
  %t1536 = phi i64 [ %t1530, %L181 ], [ %t1535, %L184 ]
  %t1537 = icmp ne i64 %t1536, 0
  br i1 %t1537, label %L182, label %L183
L182:
  %t1538 = load i64, ptr %slot_4
  %t1539 = add i64 0, 95
  %t1540 = icmp ne i64 %t1538, %t1539
  %t1541 = zext i1 %t1540 to i64
  %t1542 = icmp ne i64 %t1541, 0
  br i1 %t1542, label %L186, label %L187
L186:
  %t1543 = load i64, ptr %slot_4
  %t1544 = add i64 0, 48
  %t1545 = call i64 @ax.sub(i64 %t1543, i64 %t1544)
  store i64 %t1545, ptr %slot_5
  %t1546 = load i64, ptr %slot_3
  %t1547 = add i64 0, 18446744073709551615
  %t1548 = load i64, ptr %slot_5
  %t1549 = call i64 @ax.sub(i64 %t1547, i64 %t1548)
  %t1550 = add i64 0, 10
  %t1551 = call i64 @ax.div(i64 %t1549, i64 %t1550)
  %t1552 = icmp ugt i64 %t1546, %t1551
  %t1553 = zext i1 %t1552 to i64
  %t1554 = icmp ne i64 %t1553, 0
  br i1 %t1554, label %L189, label %L190
L189:
  %t1555 = load i64, ptr %slot_1
  %t1556 = ptrtoint ptr @.str.308 to i64
  %t1557 = call i64 @s1_fn_refuse_at(i64 %t1555, i64 %t1556)
  br label %L191
L190:
  br label %L191
L191:
  %t1558 = load i64, ptr %slot_3
  %t1559 = add i64 0, 10
  %t1560 = call i64 @ax.mul(i64 %t1558, i64 %t1559)
  %t1561 = load i64, ptr %slot_5
  %t1562 = call i64 @ax.add(i64 %t1560, i64 %t1561)
  store i64 %t1562, ptr %slot_3
  br label %L188
L187:
  br label %L188
L188:
  %t1563 = load i64, ptr %slot_2
  %t1564 = add i64 0, 1
  %t1565 = call i64 @ax.add(i64 %t1563, i64 %t1564)
  store i64 %t1565, ptr %slot_2
  %t1566 = load i64, ptr %slot_0
  %t1567 = load i64, ptr %slot_2
  %t1568 = inttoptr i64 %t1566 to ptr
  %t1569 = call i64 @axiom_str_byte_at(ptr %t1568, i64 %t1567)
  store i64 %t1569, ptr %slot_4
  br label %L181
L183:
  %t1570 = load i64, ptr %slot_4
  %t1571 = call i64 @s1_fn_is_ident_start(i64 %t1570)
  %t1572 = icmp ne i64 %t1571, 0
  br i1 %t1572, label %L193, label %L192
L192:
  %t1573 = load i64, ptr %slot_4
  %t1574 = add i64 0, 46
  %t1575 = icmp eq i64 %t1573, %t1574
  %t1576 = zext i1 %t1575 to i64
  %t1577 = icmp ne i64 %t1576, 0
  br i1 %t1577, label %L194, label %L195
L194:
  %t1578 = load i64, ptr %slot_0
  %t1579 = load i64, ptr %slot_2
  %t1580 = add i64 0, 1
  %t1581 = call i64 @ax.add(i64 %t1579, i64 %t1580)
  %t1582 = inttoptr i64 %t1578 to ptr
  %t1583 = call i64 @axiom_str_byte_at(ptr %t1582, i64 %t1581)
  %t1584 = call i64 @s1_fn_is_digit(i64 %t1583)
  br label %L195
L195:
  %t1585 = phi i64 [ %t1576, %L192 ], [ %t1584, %L194 ]
  br label %L193
L193:
  %t1586 = phi i64 [ %t1571, %L183 ], [ %t1585, %L195 ]
  %t1587 = icmp ne i64 %t1586, 0
  br i1 %t1587, label %L196, label %L197
L196:
  %t1588 = load i64, ptr %slot_1
  %t1589 = ptrtoint ptr @.str.309 to i64
  %t1590 = call i64 @s1_fn_refuse_at(i64 %t1588, i64 %t1589)
  br label %L198
L197:
  br label %L198
L198:
  %t1591 = add i64 0, 21
  %t1592 = load i64, ptr %slot_1
  %t1593 = load i64, ptr %slot_2
  %t1594 = load i64, ptr %slot_3
  %t1595 = call i64 @s1_fn_add_token(i64 %t1591, i64 %t1592, i64 %t1593, i64 %t1594)
  %t1596 = load i64, ptr %slot_2
  ret i64 %t1596
}

define i64 @s1_fn_lex_source() {
L199:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 0, ptr @tbl.Tokens.len
  %t1597 = add i64 0, 0
  %t1598 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1597)
  %t1599 = load i64, ptr %t1598
  store i64 %t1599, ptr %slot_0
  %t1600 = load i64, ptr %slot_0
  %t1601 = inttoptr i64 %t1600 to ptr
  %t1602 = call i64 @axiom_str_len(ptr %t1601)
  store i64 %t1602, ptr %slot_1
  %t1603 = load i64, ptr %slot_0
  %t1604 = add i64 0, 0
  %t1605 = call i64 @s1_fn_skip_space(i64 %t1603, i64 %t1604)
  store i64 %t1605, ptr %slot_2
  br label %L200
L200:
  %t1606 = load i64, ptr %slot_2
  %t1607 = load i64, ptr %slot_1
  %t1608 = icmp ult i64 %t1606, %t1607
  %t1609 = zext i1 %t1608 to i64
  %t1610 = icmp ne i64 %t1609, 0
  br i1 %t1610, label %L201, label %L202
L201:
  %t1611 = load i64, ptr %slot_0
  %t1612 = load i64, ptr %slot_2
  %t1613 = inttoptr i64 %t1611 to ptr
  %t1614 = call i64 @axiom_str_byte_at(ptr %t1613, i64 %t1612)
  store i64 %t1614, ptr %slot_3
  %t1615 = load i64, ptr %slot_3
  %t1616 = add i64 0, 34
  %t1617 = icmp eq i64 %t1615, %t1616
  %t1618 = zext i1 %t1617 to i64
  %t1619 = icmp ne i64 %t1618, 0
  br i1 %t1619, label %L203, label %L204
L203:
  %t1620 = load i64, ptr %slot_0
  %t1621 = load i64, ptr %slot_2
  %t1622 = call i64 @s1_fn_lex_string(i64 %t1620, i64 %t1621)
  store i64 %t1622, ptr %slot_2
  br label %L205
L204:
  %t1623 = load i64, ptr %slot_3
  %t1624 = call i64 @s1_fn_is_digit(i64 %t1623)
  %t1625 = icmp ne i64 %t1624, 0
  br i1 %t1625, label %L206, label %L207
L206:
  %t1626 = load i64, ptr %slot_0
  %t1627 = load i64, ptr %slot_2
  %t1628 = call i64 @s1_fn_lex_number(i64 %t1626, i64 %t1627)
  store i64 %t1628, ptr %slot_2
  br label %L208
L207:
  %t1629 = load i64, ptr %slot_3
  %t1630 = call i64 @s1_fn_is_ident_start(i64 %t1629)
  %t1631 = icmp ne i64 %t1630, 0
  br i1 %t1631, label %L209, label %L210
L209:
  %t1632 = load i64, ptr %slot_2
  store i64 %t1632, ptr %slot_4
  %t1633 = load i64, ptr %slot_0
  %t1634 = load i64, ptr %slot_2
  %t1635 = call i64 @s1_fn_skip_name(i64 %t1633, i64 %t1634)
  store i64 %t1635, ptr %slot_2
  %t1636 = load i64, ptr %slot_0
  %t1637 = load i64, ptr %slot_4
  %t1638 = load i64, ptr %slot_2
  %t1639 = load i64, ptr %slot_4
  %t1640 = call i64 @ax.sub(i64 %t1638, i64 %t1639)
  %t1641 = call i64 @s1_fn_classify_word(i64 %t1636, i64 %t1637, i64 %t1640)
  %t1642 = load i64, ptr %slot_4
  %t1643 = load i64, ptr %slot_2
  %t1644 = add i64 0, 0
  %t1645 = call i64 @s1_fn_add_token(i64 %t1641, i64 %t1642, i64 %t1643, i64 %t1644)
  br label %L211
L210:
  %t1646 = load i64, ptr %slot_0
  %t1647 = load i64, ptr %slot_2
  %t1648 = call i64 @s1_fn_find_symbol(i64 %t1646, i64 %t1647)
  store i64 %t1648, ptr %slot_5
  %t1649 = load i64, ptr %slot_5
  %t1650 = load i64, ptr @tbl.Symbols.len
  %t1651 = icmp eq i64 %t1649, %t1650
  %t1652 = zext i1 %t1651 to i64
  %t1653 = icmp ne i64 %t1652, 0
  br i1 %t1653, label %L212, label %L213
L212:
  %t1654 = load i64, ptr %slot_2
  %t1655 = ptrtoint ptr @.str.310 to i64
  %t1656 = call i64 @s1_fn_refuse_at(i64 %t1654, i64 %t1655)
  br label %L214
L213:
  br label %L214
L214:
  %t1657 = load i64, ptr %slot_2
  %t1658 = load i64, ptr %slot_5
  %t1659 = call ptr @ax.cell(ptr @tbl.Symbols.col1, ptr @tbl.Symbols.len, i64 %t1658)
  %t1660 = load i64, ptr %t1659
  %t1661 = call i64 @ax.add(i64 %t1657, i64 %t1660)
  store i64 %t1661, ptr %slot_6
  %t1662 = load i64, ptr %slot_5
  %t1663 = call ptr @ax.cell(ptr @tbl.Symbols.col2, ptr @tbl.Symbols.len, i64 %t1662)
  %t1664 = load i64, ptr %t1663
  %t1665 = load i64, ptr %slot_2
  %t1666 = load i64, ptr %slot_6
  %t1667 = add i64 0, 0
  %t1668 = call i64 @s1_fn_add_token(i64 %t1664, i64 %t1665, i64 %t1666, i64 %t1667)
  %t1669 = load i64, ptr %slot_6
  store i64 %t1669, ptr %slot_2
  br label %L211
L211:
  br label %L208
L208:
  br label %L205
L205:
  %t1670 = load i64, ptr %slot_0
  %t1671 = load i64, ptr %slot_2
  %t1672 = call i64 @s1_fn_skip_space(i64 %t1670, i64 %t1671)
  store i64 %t1672, ptr %slot_2
  br label %L200
L202:
  %t1673 = add i64 0, 99
  %t1674 = load i64, ptr %slot_1
  %t1675 = load i64, ptr %slot_1
  %t1676 = add i64 0, 0
  %t1677 = call i64 @s1_fn_add_token(i64 %t1673, i64 %t1674, i64 %t1675, i64 %t1676)
  %t1678 = load i64, ptr @tbl.Tokens.len
  ret i64 %t1678
}

define i64 @s1_fn_tok_is(i64 %arg_0, i64 %arg_1) {
L215:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1679 = add i64 0, 0
  %t1680 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1679)
  %t1681 = load i64, ptr %t1680
  %t1682 = load i64, ptr %slot_0
  %t1683 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t1682)
  %t1684 = load i64, ptr %t1683
  %t1685 = load i64, ptr %slot_0
  %t1686 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t1685)
  %t1687 = load i64, ptr %t1686
  %t1688 = load i64, ptr %slot_1
  %t1689 = inttoptr i64 %t1681 to ptr
  %t1690 = inttoptr i64 %t1688 to ptr
  %t1691 = call i8 @axiom_str_eq_slice(ptr %t1689, i64 %t1684, i64 %t1687, ptr %t1690)
  %t1692 = zext i8 %t1691 to i64
  ret i64 %t1692
}

define i64 @s1_fn_same_tok(i64 %arg_0, i64 %arg_1) {
L216:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1693 = add i64 0, 0
  %t1694 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t1693)
  %t1695 = load i64, ptr %t1694
  %t1696 = load i64, ptr %slot_0
  %t1697 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t1696)
  %t1698 = load i64, ptr %t1697
  %t1699 = load i64, ptr %slot_0
  %t1700 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t1699)
  %t1701 = load i64, ptr %t1700
  %t1702 = load i64, ptr %slot_1
  %t1703 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t1702)
  %t1704 = load i64, ptr %t1703
  %t1705 = load i64, ptr %slot_1
  %t1706 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t1705)
  %t1707 = load i64, ptr %t1706
  %t1708 = inttoptr i64 %t1695 to ptr
  %t1709 = call i8 @axiom_str_slice_eq(ptr %t1708, i64 %t1698, i64 %t1701, i64 %t1704, i64 %t1707)
  %t1710 = zext i8 %t1709 to i64
  ret i64 %t1710
}

define i64 @s1_fn_peek_k() {
L217:
  %t1711 = add i64 0, 0
  %t1712 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t1711)
  %t1713 = load i64, ptr %t1712
  %t1714 = call ptr @ax.cell(ptr @tbl.Tokens.col0, ptr @tbl.Tokens.len, i64 %t1713)
  %t1715 = load i64, ptr %t1714
  ret i64 %t1715
}

define i64 @s1_fn_bump() {
L218:
  %slot_0 = alloca i64
  %t1716 = add i64 0, 0
  %t1717 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t1716)
  %t1718 = load i64, ptr %t1717
  store i64 %t1718, ptr %slot_0
  %t1719 = load i64, ptr %slot_0
  %t1720 = add i64 0, 1
  %t1721 = call i64 @ax.add(i64 %t1719, i64 %t1720)
  %t1722 = load i64, ptr @tbl.Tokens.len
  %t1723 = icmp ult i64 %t1721, %t1722
  %t1724 = zext i1 %t1723 to i64
  %t1725 = icmp ne i64 %t1724, 0
  br i1 %t1725, label %L219, label %L220
L219:
  %t1726 = add i64 0, 0
  %t1727 = load i64, ptr %slot_0
  %t1728 = add i64 0, 1
  %t1729 = call i64 @ax.add(i64 %t1727, i64 %t1728)
  %t1730 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t1726)
  store i64 %t1729, ptr %t1730
  br label %L221
L220:
  br label %L221
L221:
  %t1731 = load i64, ptr %slot_0
  ret i64 %t1731
}

define i64 @s1_fn_eat(i64 %arg_0) {
L222:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t1732 = call i64 @s1_fn_peek_k()
  %t1733 = load i64, ptr %slot_0
  %t1734 = icmp eq i64 %t1732, %t1733
  %t1735 = zext i1 %t1734 to i64
  %t1736 = icmp ne i64 %t1735, 0
  br i1 %t1736, label %L223, label %L224
L223:
  %t1737 = call i64 @s1_fn_bump()
  store i64 %t1737, ptr %slot_1
  %t1738 = add i64 0, 1
  ret i64 %t1738
L224:
  br label %L225
L225:
  %t1739 = add i64 0, 0
  ret i64 %t1739
}

define i64 @s1_fn_refuse_expected(i64 %arg_0) {
L226:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t1740 = add i64 0, 0
  %t1741 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t1740)
  %t1742 = load i64, ptr %t1741
  store i64 %t1742, ptr %slot_1
  call void @axiom_out_reset()
  %t1743 = ptrtoint ptr @.str.311 to i64
  %t1744 = inttoptr i64 %t1743 to ptr
  call void @axiom_out_str(ptr %t1744)
  %t1745 = load i64, ptr %slot_0
  %t1746 = inttoptr i64 %t1745 to ptr
  call void @axiom_out_str(ptr %t1746)
  %t1747 = load i64, ptr %slot_1
  %t1748 = call ptr @ax.cell(ptr @tbl.Tokens.col0, ptr @tbl.Tokens.len, i64 %t1747)
  %t1749 = load i64, ptr %t1748
  %t1750 = add i64 0, 99
  %t1751 = icmp eq i64 %t1749, %t1750
  %t1752 = zext i1 %t1751 to i64
  %t1753 = icmp ne i64 %t1752, 0
  br i1 %t1753, label %L227, label %L228
L227:
  %t1754 = ptrtoint ptr @.str.312 to i64
  %t1755 = inttoptr i64 %t1754 to ptr
  call void @axiom_out_str(ptr %t1755)
  %t1756 = load i64, ptr %slot_1
  %t1757 = call ptr @axiom_out_snapshot()
  %t1758 = ptrtoint ptr %t1757 to i64
  %t1759 = call i64 @s1_fn_refuse(i64 %t1756, i64 %t1758)
  br label %L229
L228:
  br label %L229
L229:
  %t1760 = ptrtoint ptr @.str.313 to i64
  %t1761 = inttoptr i64 %t1760 to ptr
  call void @axiom_out_str(ptr %t1761)
  %t1762 = load i64, ptr %slot_1
  %t1763 = call ptr @axiom_out_snapshot()
  %t1764 = ptrtoint ptr %t1763 to i64
  %t1765 = ptrtoint ptr @.str.314 to i64
  %t1766 = call i64 @s1_fn_refuse_name(i64 %t1762, i64 %t1764, i64 %t1765)
  ret i64 0
}

define i64 @s1_fn_expect(i64 %arg_0, i64 %arg_1) {
L230:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1767 = call i64 @s1_fn_peek_k()
  %t1768 = load i64, ptr %slot_0
  %t1769 = icmp ne i64 %t1767, %t1768
  %t1770 = zext i1 %t1769 to i64
  %t1771 = icmp ne i64 %t1770, 0
  br i1 %t1771, label %L231, label %L232
L231:
  %t1772 = load i64, ptr %slot_1
  %t1773 = call i64 @s1_fn_refuse_expected(i64 %t1772)
  br label %L233
L232:
  br label %L233
L233:
  %t1774 = call i64 @s1_fn_bump()
  ret i64 %t1774
}

define i64 @s1_fn_enter(i64 %arg_0) {
L234:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t1775 = add i64 0, 0
  %t1776 = add i64 0, 1
  %t1777 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t1775)
  %t1778 = load i64, ptr %t1777
  %t1779 = call i64 @ax.add(i64 %t1778, i64 %t1776)
  store i64 %t1779, ptr %t1777
  %t1780 = add i64 0, 0
  %t1781 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t1780)
  %t1782 = load i64, ptr %t1781
  %t1783 = add i64 0, 1000
  %t1784 = icmp ugt i64 %t1782, %t1783
  %t1785 = zext i1 %t1784 to i64
  %t1786 = icmp ne i64 %t1785, 0
  br i1 %t1786, label %L235, label %L236
L235:
  %t1787 = load i64, ptr %slot_0
  %t1788 = ptrtoint ptr @.str.315 to i64
  %t1789 = call i64 @s1_fn_refuse(i64 %t1787, i64 %t1788)
  br label %L237
L236:
  br label %L237
L237:
  ret i64 0
}

define i64 @s1_fn_leave() {
L238:
  %t1790 = add i64 0, 0
  %t1791 = add i64 0, 1
  %t1792 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t1790)
  %t1793 = load i64, ptr %t1792
  %t1794 = call i64 @ax.sub(i64 %t1793, i64 %t1791)
  store i64 %t1794, ptr %t1792
  ret i64 0
}

define i64 @s1_fn_new_node(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3, i64 %arg_4) {
L239:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  store i64 %arg_4, ptr %slot_4
  %t1795 = load i64, ptr @tbl.AstNodes.len
  store i64 %t1795, ptr %slot_5
  %t1796 = load i64, ptr %slot_0
  %t1797 = load i64, ptr %slot_1
  %t1798 = load i64, ptr %slot_2
  %t1799 = load i64, ptr %slot_3
  %t1800 = load i64, ptr %slot_4
  %t1801 = add i64 0, 0
  %t1802 = add i64 0, 0
  %t1803 = add i64 0, 0
  %t1804 = add i64 0, 0
  %t1805 = call i64 @tbl.AstNodes.insert(i64 %t1796, i64 %t1797, i64 %t1798, i64 %t1799, i64 %t1800, i64 %t1801, i64 %t1802, i64 %t1803, i64 %t1804)
  store i64 %t1805, ptr %slot_6
  %t1806 = load i64, ptr %slot_5
  ret i64 %t1806
}

define i64 @s1_fn_append_item(i64 %arg_0, i64 %arg_1) {
L240:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1807 = load i64, ptr @tbl.ListItems.len
  store i64 %t1807, ptr %slot_2
  %t1808 = load i64, ptr %slot_1
  %t1809 = add i64 0, 0
  %t1810 = call i64 @tbl.ListItems.insert(i64 %t1808, i64 %t1809)
  store i64 %t1810, ptr %slot_3
  %t1811 = load i64, ptr %slot_0
  %t1812 = add i64 0, 0
  %t1813 = icmp ne i64 %t1811, %t1812
  %t1814 = zext i1 %t1813 to i64
  %t1815 = icmp ne i64 %t1814, 0
  br i1 %t1815, label %L241, label %L242
L241:
  %t1816 = load i64, ptr %slot_0
  %t1817 = load i64, ptr %slot_2
  %t1818 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t1816)
  store i64 %t1817, ptr %t1818
  br label %L243
L242:
  br label %L243
L243:
  %t1819 = load i64, ptr %slot_2
  ret i64 %t1819
}

define i64 @s1_fn_list_len(i64 %arg_0) {
L244:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t1820 = add i64 0, 0
  store i64 %t1820, ptr %slot_1
  %t1821 = load i64, ptr %slot_0
  store i64 %t1821, ptr %slot_2
  br label %L245
L245:
  %t1822 = load i64, ptr %slot_2
  %t1823 = add i64 0, 0
  %t1824 = icmp ne i64 %t1822, %t1823
  %t1825 = zext i1 %t1824 to i64
  %t1826 = icmp ne i64 %t1825, 0
  br i1 %t1826, label %L246, label %L247
L246:
  %t1827 = load i64, ptr %slot_1
  %t1828 = add i64 0, 1
  %t1829 = call i64 @ax.add(i64 %t1827, i64 %t1828)
  store i64 %t1829, ptr %slot_1
  %t1830 = load i64, ptr %slot_2
  %t1831 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t1830)
  %t1832 = load i64, ptr %t1831
  store i64 %t1832, ptr %slot_2
  br label %L245
L247:
  %t1833 = load i64, ptr %slot_1
  ret i64 %t1833
}

define i64 @s1_fn_parse_list(i64 %arg_0, i64 %arg_1) {
L248:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t1834 = add i64 0, 0
  store i64 %t1834, ptr %slot_2
  %t1835 = add i64 0, 0
  store i64 %t1835, ptr %slot_3
  br label %L249
L249:
  %t1836 = call i64 @s1_fn_peek_k()
  %t1837 = load i64, ptr %slot_0
  %t1838 = icmp ne i64 %t1836, %t1837
  %t1839 = zext i1 %t1838 to i64
  %t1840 = icmp ne i64 %t1839, 0
  br i1 %t1840, label %L250, label %L251
L250:
  %t1841 = load i64, ptr %slot_3
  %t1842 = call i64 @s1_fn_parse_expr()
  %t1843 = call i64 @s1_fn_append_item(i64 %t1841, i64 %t1842)
  store i64 %t1843, ptr %slot_3
  %t1844 = load i64, ptr %slot_2
  %t1845 = add i64 0, 0
  %t1846 = icmp eq i64 %t1844, %t1845
  %t1847 = zext i1 %t1846 to i64
  %t1848 = icmp ne i64 %t1847, 0
  br i1 %t1848, label %L252, label %L253
L252:
  %t1849 = load i64, ptr %slot_3
  store i64 %t1849, ptr %slot_2
  br label %L254
L253:
  br label %L254
L254:
  %t1850 = call i64 @s1_fn_peek_k()
  %t1851 = load i64, ptr %slot_0
  %t1852 = icmp ne i64 %t1850, %t1851
  %t1853 = zext i1 %t1852 to i64
  %t1854 = icmp ne i64 %t1853, 0
  br i1 %t1854, label %L255, label %L256
L255:
  %t1855 = add i64 0, 34
  %t1856 = load i64, ptr %slot_1
  %t1857 = call i64 @s1_fn_expect(i64 %t1855, i64 %t1856)
  store i64 %t1857, ptr %slot_4
  br label %L257
L256:
  br label %L257
L257:
  br label %L249
L251:
  %t1858 = call i64 @s1_fn_bump()
  store i64 %t1858, ptr %slot_5
  %t1859 = load i64, ptr %slot_2
  ret i64 %t1859
}

define i64 @s1_fn_parse_name_expr() {
L258:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %t1860 = call i64 @s1_fn_bump()
  store i64 %t1860, ptr %slot_0
  %t1861 = add i64 0, 38
  %t1862 = call i64 @s1_fn_eat(i64 %t1861)
  %t1863 = icmp ne i64 %t1862, 0
  br i1 %t1863, label %L259, label %L260
L259:
  %t1864 = add i64 0, 20
  %t1865 = ptrtoint ptr @.str.316 to i64
  %t1866 = call i64 @s1_fn_expect(i64 %t1864, i64 %t1865)
  store i64 %t1866, ptr %slot_1
  %t1867 = add i64 0, 30
  %t1868 = ptrtoint ptr @.str.317 to i64
  %t1869 = call i64 @s1_fn_expect(i64 %t1867, i64 %t1868)
  store i64 %t1869, ptr %slot_2
  %t1870 = add i64 0, 31
  %t1871 = ptrtoint ptr @.str.318 to i64
  %t1872 = call i64 @s1_fn_parse_list(i64 %t1870, i64 %t1871)
  store i64 %t1872, ptr %slot_3
  %t1873 = add i64 0, 7
  %t1874 = load i64, ptr %slot_0
  %t1875 = load i64, ptr %slot_1
  %t1876 = load i64, ptr %slot_3
  %t1877 = load i64, ptr %slot_3
  %t1878 = call i64 @s1_fn_list_len(i64 %t1877)
  %t1879 = call i64 @s1_fn_new_node(i64 %t1873, i64 %t1874, i64 %t1875, i64 %t1876, i64 %t1878)
  ret i64 %t1879
L260:
  br label %L261
L261:
  %t1880 = add i64 0, 39
  %t1881 = call i64 @s1_fn_eat(i64 %t1880)
  %t1882 = icmp ne i64 %t1881, 0
  br i1 %t1882, label %L262, label %L263
L262:
  %t1883 = call i64 @s1_fn_parse_expr()
  store i64 %t1883, ptr %slot_4
  %t1884 = add i64 0, 45
  %t1885 = ptrtoint ptr @.str.319 to i64
  %t1886 = call i64 @s1_fn_expect(i64 %t1884, i64 %t1885)
  store i64 %t1886, ptr %slot_5
  %t1887 = add i64 0, 38
  %t1888 = call i64 @s1_fn_eat(i64 %t1887)
  %t1889 = icmp ne i64 %t1888, 0
  br i1 %t1889, label %L265, label %L266
L265:
  %t1890 = add i64 0, 20
  %t1891 = ptrtoint ptr @.str.320 to i64
  %t1892 = call i64 @s1_fn_expect(i64 %t1890, i64 %t1891)
  store i64 %t1892, ptr %slot_6
  %t1893 = add i64 0, 8
  %t1894 = load i64, ptr %slot_0
  %t1895 = load i64, ptr %slot_6
  %t1896 = load i64, ptr %slot_4
  %t1897 = add i64 0, 0
  %t1898 = call i64 @s1_fn_new_node(i64 %t1893, i64 %t1894, i64 %t1895, i64 %t1896, i64 %t1897)
  ret i64 %t1898
L266:
  br label %L267
L267:
  %t1899 = add i64 0, 22
  %t1900 = load i64, ptr %slot_0
  %t1901 = add i64 0, 0
  %t1902 = load i64, ptr %slot_4
  %t1903 = add i64 0, 0
  %t1904 = call i64 @s1_fn_new_node(i64 %t1899, i64 %t1900, i64 %t1901, i64 %t1902, i64 %t1903)
  ret i64 %t1904
L263:
  br label %L264
L264:
  %t1905 = add i64 0, 30
  %t1906 = call i64 @s1_fn_eat(i64 %t1905)
  %t1907 = icmp ne i64 %t1906, 0
  br i1 %t1907, label %L268, label %L269
L268:
  %t1908 = add i64 0, 31
  %t1909 = ptrtoint ptr @.str.321 to i64
  %t1910 = call i64 @s1_fn_parse_list(i64 %t1908, i64 %t1909)
  store i64 %t1910, ptr %slot_7
  %t1911 = add i64 0, 4
  %t1912 = load i64, ptr %slot_0
  %t1913 = add i64 0, 0
  %t1914 = load i64, ptr %slot_7
  %t1915 = load i64, ptr %slot_7
  %t1916 = call i64 @s1_fn_list_len(i64 %t1915)
  %t1917 = call i64 @s1_fn_new_node(i64 %t1911, i64 %t1912, i64 %t1913, i64 %t1914, i64 %t1916)
  ret i64 %t1917
L269:
  br label %L270
L270:
  %t1918 = add i64 0, 2
  %t1919 = load i64, ptr %slot_0
  %t1920 = add i64 0, 0
  %t1921 = add i64 0, 0
  %t1922 = add i64 0, 0
  %t1923 = call i64 @s1_fn_new_node(i64 %t1918, i64 %t1919, i64 %t1920, i64 %t1921, i64 %t1922)
  ret i64 %t1923
}

define i64 @s1_fn_parse_primary() {
L271:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %t1924 = call i64 @s1_fn_peek_k()
  store i64 %t1924, ptr %slot_0
  %t1925 = load i64, ptr %slot_0
  %t1926 = add i64 0, 20
  %t1927 = icmp eq i64 %t1925, %t1926
  %t1928 = zext i1 %t1927 to i64
  %t1929 = icmp ne i64 %t1928, 0
  br i1 %t1929, label %L272, label %L273
L272:
  %t1930 = call i64 @s1_fn_parse_name_expr()
  ret i64 %t1930
L273:
  br label %L274
L274:
  %t1931 = load i64, ptr %slot_0
  %t1932 = add i64 0, 9
  %t1933 = icmp ne i64 %t1931, %t1932
  %t1934 = zext i1 %t1933 to i64
  %t1935 = icmp ne i64 %t1934, 0
  br i1 %t1935, label %L275, label %L276
L275:
  %t1936 = load i64, ptr %slot_0
  %t1937 = add i64 0, 10
  %t1938 = icmp ne i64 %t1936, %t1937
  %t1939 = zext i1 %t1938 to i64
  br label %L276
L276:
  %t1940 = phi i64 [ %t1934, %L274 ], [ %t1939, %L275 ]
  %t1941 = icmp ne i64 %t1940, 0
  br i1 %t1941, label %L277, label %L278
L277:
  %t1942 = load i64, ptr %slot_0
  %t1943 = add i64 0, 19
  %t1944 = icmp ne i64 %t1942, %t1943
  %t1945 = zext i1 %t1944 to i64
  br label %L278
L278:
  %t1946 = phi i64 [ %t1940, %L276 ], [ %t1945, %L277 ]
  %t1947 = icmp ne i64 %t1946, 0
  br i1 %t1947, label %L279, label %L280
L279:
  %t1948 = load i64, ptr %slot_0
  %t1949 = add i64 0, 21
  %t1950 = icmp ne i64 %t1948, %t1949
  %t1951 = zext i1 %t1950 to i64
  br label %L280
L280:
  %t1952 = phi i64 [ %t1946, %L278 ], [ %t1951, %L279 ]
  %t1953 = icmp ne i64 %t1952, 0
  br i1 %t1953, label %L281, label %L282
L281:
  %t1954 = load i64, ptr %slot_0
  %t1955 = add i64 0, 22
  %t1956 = icmp ne i64 %t1954, %t1955
  %t1957 = zext i1 %t1956 to i64
  br label %L282
L282:
  %t1958 = phi i64 [ %t1952, %L280 ], [ %t1957, %L281 ]
  %t1959 = icmp ne i64 %t1958, 0
  br i1 %t1959, label %L283, label %L284
L283:
  %t1960 = load i64, ptr %slot_0
  %t1961 = add i64 0, 30
  %t1962 = icmp ne i64 %t1960, %t1961
  %t1963 = zext i1 %t1962 to i64
  br label %L284
L284:
  %t1964 = phi i64 [ %t1958, %L282 ], [ %t1963, %L283 ]
  %t1965 = icmp ne i64 %t1964, 0
  br i1 %t1965, label %L285, label %L286
L285:
  %t1966 = load i64, ptr %slot_0
  %t1967 = add i64 0, 39
  %t1968 = icmp ne i64 %t1966, %t1967
  %t1969 = zext i1 %t1968 to i64
  br label %L286
L286:
  %t1970 = phi i64 [ %t1964, %L284 ], [ %t1969, %L285 ]
  %t1971 = icmp ne i64 %t1970, 0
  br i1 %t1971, label %L287, label %L288
L287:
  %t1972 = ptrtoint ptr @.str.322 to i64
  %t1973 = call i64 @s1_fn_refuse_expected(i64 %t1972)
  br label %L289
L288:
  br label %L289
L289:
  %t1974 = call i64 @s1_fn_bump()
  store i64 %t1974, ptr %slot_1
  %t1975 = load i64, ptr %slot_0
  %t1976 = add i64 0, 19
  %t1977 = icmp eq i64 %t1975, %t1976
  %t1978 = zext i1 %t1977 to i64
  %t1979 = icmp ne i64 %t1978, 0
  br i1 %t1979, label %L290, label %L291
L290:
  %t1980 = add i64 0, 30
  %t1981 = ptrtoint ptr @.str.323 to i64
  %t1982 = call i64 @s1_fn_expect(i64 %t1980, i64 %t1981)
  store i64 %t1982, ptr %slot_2
  %t1983 = call i64 @s1_fn_parse_expr()
  store i64 %t1983, ptr %slot_3
  %t1984 = add i64 0, 31
  %t1985 = ptrtoint ptr @.str.324 to i64
  %t1986 = call i64 @s1_fn_expect(i64 %t1984, i64 %t1985)
  store i64 %t1986, ptr %slot_4
  %t1987 = add i64 0, 24
  %t1988 = load i64, ptr %slot_1
  %t1989 = load i64, ptr %slot_3
  %t1990 = add i64 0, 0
  %t1991 = add i64 0, 0
  %t1992 = call i64 @s1_fn_new_node(i64 %t1987, i64 %t1988, i64 %t1989, i64 %t1990, i64 %t1991)
  ret i64 %t1992
L291:
  br label %L292
L292:
  %t1993 = load i64, ptr %slot_0
  %t1994 = add i64 0, 21
  %t1995 = icmp eq i64 %t1993, %t1994
  %t1996 = zext i1 %t1995 to i64
  %t1997 = icmp ne i64 %t1996, 0
  br i1 %t1997, label %L293, label %L294
L293:
  %t1998 = add i64 0, 1
  %t1999 = load i64, ptr %slot_1
  %t2000 = load i64, ptr %slot_1
  %t2001 = call ptr @ax.cell(ptr @tbl.Tokens.col3, ptr @tbl.Tokens.len, i64 %t2000)
  %t2002 = load i64, ptr %t2001
  %t2003 = add i64 0, 0
  %t2004 = add i64 0, 0
  %t2005 = call i64 @s1_fn_new_node(i64 %t1998, i64 %t1999, i64 %t2002, i64 %t2003, i64 %t2004)
  ret i64 %t2005
L294:
  br label %L295
L295:
  %t2006 = load i64, ptr %slot_0
  %t2007 = add i64 0, 22
  %t2008 = icmp eq i64 %t2006, %t2007
  %t2009 = zext i1 %t2008 to i64
  %t2010 = icmp ne i64 %t2009, 0
  br i1 %t2010, label %L296, label %L297
L296:
  %t2011 = add i64 0, 5
  %t2012 = load i64, ptr %slot_1
  %t2013 = add i64 0, 0
  %t2014 = add i64 0, 0
  %t2015 = add i64 0, 0
  %t2016 = call i64 @s1_fn_new_node(i64 %t2011, i64 %t2012, i64 %t2013, i64 %t2014, i64 %t2015)
  ret i64 %t2016
L297:
  br label %L298
L298:
  %t2017 = load i64, ptr %slot_0
  %t2018 = add i64 0, 9
  %t2019 = icmp eq i64 %t2017, %t2018
  %t2020 = zext i1 %t2019 to i64
  %t2021 = icmp ne i64 %t2020, 0
  br i1 %t2021, label %L299, label %L300
L299:
  %t2022 = add i64 0, 9
  %t2023 = load i64, ptr %slot_1
  %t2024 = add i64 0, 1
  %t2025 = add i64 0, 0
  %t2026 = add i64 0, 0
  %t2027 = call i64 @s1_fn_new_node(i64 %t2022, i64 %t2023, i64 %t2024, i64 %t2025, i64 %t2026)
  ret i64 %t2027
L300:
  br label %L301
L301:
  %t2028 = load i64, ptr %slot_0
  %t2029 = add i64 0, 10
  %t2030 = icmp eq i64 %t2028, %t2029
  %t2031 = zext i1 %t2030 to i64
  %t2032 = icmp ne i64 %t2031, 0
  br i1 %t2032, label %L302, label %L303
L302:
  %t2033 = add i64 0, 9
  %t2034 = load i64, ptr %slot_1
  %t2035 = add i64 0, 0
  %t2036 = add i64 0, 0
  %t2037 = add i64 0, 0
  %t2038 = call i64 @s1_fn_new_node(i64 %t2033, i64 %t2034, i64 %t2035, i64 %t2036, i64 %t2037)
  ret i64 %t2038
L303:
  br label %L304
L304:
  %t2039 = load i64, ptr %slot_0
  %t2040 = add i64 0, 39
  %t2041 = icmp eq i64 %t2039, %t2040
  %t2042 = zext i1 %t2041 to i64
  %t2043 = icmp ne i64 %t2042, 0
  br i1 %t2043, label %L305, label %L306
L305:
  %t2044 = add i64 0, 45
  %t2045 = ptrtoint ptr @.str.325 to i64
  %t2046 = call i64 @s1_fn_parse_list(i64 %t2044, i64 %t2045)
  store i64 %t2046, ptr %slot_5
  %t2047 = add i64 0, 21
  %t2048 = load i64, ptr %slot_1
  %t2049 = add i64 0, 0
  %t2050 = load i64, ptr %slot_5
  %t2051 = load i64, ptr %slot_5
  %t2052 = call i64 @s1_fn_list_len(i64 %t2051)
  %t2053 = call i64 @s1_fn_new_node(i64 %t2047, i64 %t2048, i64 %t2049, i64 %t2050, i64 %t2052)
  ret i64 %t2053
L306:
  br label %L307
L307:
  %t2054 = call i64 @s1_fn_parse_expr()
  store i64 %t2054, ptr %slot_6
  %t2055 = add i64 0, 31
  %t2056 = ptrtoint ptr @.str.326 to i64
  %t2057 = call i64 @s1_fn_expect(i64 %t2055, i64 %t2056)
  store i64 %t2057, ptr %slot_7
  %t2058 = load i64, ptr %slot_6
  ret i64 %t2058
}

define i64 @s1_fn_parse_unary() {
L308:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %t2059 = add i64 0, 0
  %t2060 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2059)
  %t2061 = load i64, ptr %t2060
  %t2062 = call i64 @s1_fn_enter(i64 %t2061)
  %t2063 = add i64 0, 0
  %t2064 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2063)
  %t2065 = load i64, ptr %t2064
  store i64 %t2065, ptr %slot_0
  %t2066 = add i64 0, 0
  store i64 %t2066, ptr %slot_1
  %t2067 = add i64 0, 46
  %t2068 = call i64 @s1_fn_eat(i64 %t2067)
  %t2069 = icmp ne i64 %t2068, 0
  br i1 %t2069, label %L309, label %L310
L309:
  %t2070 = add i64 0, 6
  %t2071 = load i64, ptr %slot_0
  %t2072 = call i64 @s1_fn_parse_unary()
  %t2073 = add i64 0, 0
  %t2074 = add i64 0, 0
  %t2075 = call i64 @s1_fn_new_node(i64 %t2070, i64 %t2071, i64 %t2072, i64 %t2073, i64 %t2074)
  store i64 %t2075, ptr %slot_1
  br label %L311
L310:
  %t2076 = call i64 @s1_fn_parse_primary()
  store i64 %t2076, ptr %slot_1
  br label %L311
L311:
  %t2077 = call i64 @s1_fn_leave()
  %t2078 = load i64, ptr %slot_1
  ret i64 %t2078
}

define i64 @s1_fn_precedence(i64 %arg_0) {
L312:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2079 = load i64, ptr %slot_0
  %t2080 = add i64 0, 71
  %t2081 = icmp eq i64 %t2079, %t2080
  %t2082 = zext i1 %t2081 to i64
  %t2083 = icmp ne i64 %t2082, 0
  br i1 %t2083, label %L313, label %L314
L313:
  %t2084 = add i64 0, 1
  ret i64 %t2084
L314:
  br label %L315
L315:
  %t2085 = load i64, ptr %slot_0
  %t2086 = add i64 0, 70
  %t2087 = icmp eq i64 %t2085, %t2086
  %t2088 = zext i1 %t2087 to i64
  %t2089 = icmp ne i64 %t2088, 0
  br i1 %t2089, label %L316, label %L317
L316:
  %t2090 = add i64 0, 2
  ret i64 %t2090
L317:
  br label %L318
L318:
  %t2091 = load i64, ptr %slot_0
  %t2092 = add i64 0, 60
  %t2093 = icmp uge i64 %t2091, %t2092
  %t2094 = zext i1 %t2093 to i64
  %t2095 = icmp ne i64 %t2094, 0
  br i1 %t2095, label %L319, label %L320
L319:
  %t2096 = load i64, ptr %slot_0
  %t2097 = add i64 0, 65
  %t2098 = icmp ule i64 %t2096, %t2097
  %t2099 = zext i1 %t2098 to i64
  br label %L320
L320:
  %t2100 = phi i64 [ %t2094, %L318 ], [ %t2099, %L319 ]
  %t2101 = icmp ne i64 %t2100, 0
  br i1 %t2101, label %L321, label %L322
L321:
  %t2102 = add i64 0, 3
  ret i64 %t2102
L322:
  br label %L323
L323:
  %t2103 = load i64, ptr %slot_0
  %t2104 = add i64 0, 40
  %t2105 = icmp eq i64 %t2103, %t2104
  %t2106 = zext i1 %t2105 to i64
  %t2107 = icmp ne i64 %t2106, 0
  br i1 %t2107, label %L325, label %L324
L324:
  %t2108 = load i64, ptr %slot_0
  %t2109 = add i64 0, 41
  %t2110 = icmp eq i64 %t2108, %t2109
  %t2111 = zext i1 %t2110 to i64
  br label %L325
L325:
  %t2112 = phi i64 [ %t2106, %L323 ], [ %t2111, %L324 ]
  %t2113 = icmp ne i64 %t2112, 0
  br i1 %t2113, label %L326, label %L327
L326:
  %t2114 = add i64 0, 4
  ret i64 %t2114
L327:
  br label %L328
L328:
  %t2115 = load i64, ptr %slot_0
  %t2116 = add i64 0, 42
  %t2117 = icmp uge i64 %t2115, %t2116
  %t2118 = zext i1 %t2117 to i64
  %t2119 = icmp ne i64 %t2118, 0
  br i1 %t2119, label %L329, label %L330
L329:
  %t2120 = load i64, ptr %slot_0
  %t2121 = add i64 0, 44
  %t2122 = icmp ule i64 %t2120, %t2121
  %t2123 = zext i1 %t2122 to i64
  br label %L330
L330:
  %t2124 = phi i64 [ %t2118, %L328 ], [ %t2123, %L329 ]
  %t2125 = icmp ne i64 %t2124, 0
  br i1 %t2125, label %L331, label %L332
L331:
  %t2126 = add i64 0, 5
  ret i64 %t2126
L332:
  br label %L333
L333:
  %t2127 = add i64 0, 0
  ret i64 %t2127
}

define i64 @s1_fn_parse_binary(i64 %arg_0) {
L334:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2128 = load i64, ptr %slot_0
  %t2129 = add i64 0, 6
  %t2130 = icmp eq i64 %t2128, %t2129
  %t2131 = zext i1 %t2130 to i64
  %t2132 = icmp ne i64 %t2131, 0
  br i1 %t2132, label %L335, label %L336
L335:
  %t2133 = call i64 @s1_fn_parse_unary()
  ret i64 %t2133
L336:
  br label %L337
L337:
  %t2134 = load i64, ptr %slot_0
  %t2135 = add i64 0, 1
  %t2136 = call i64 @ax.add(i64 %t2134, i64 %t2135)
  %t2137 = call i64 @s1_fn_parse_binary(i64 %t2136)
  store i64 %t2137, ptr %slot_1
  br label %L338
L338:
  %t2138 = call i64 @s1_fn_peek_k()
  %t2139 = call i64 @s1_fn_precedence(i64 %t2138)
  %t2140 = load i64, ptr %slot_0
  %t2141 = icmp eq i64 %t2139, %t2140
  %t2142 = zext i1 %t2141 to i64
  %t2143 = icmp ne i64 %t2142, 0
  br i1 %t2143, label %L339, label %L340
L339:
  %t2144 = call i64 @s1_fn_bump()
  store i64 %t2144, ptr %slot_2
  %t2145 = load i64, ptr %slot_0
  %t2146 = add i64 0, 1
  %t2147 = call i64 @ax.add(i64 %t2145, i64 %t2146)
  %t2148 = call i64 @s1_fn_parse_binary(i64 %t2147)
  store i64 %t2148, ptr %slot_3
  %t2149 = add i64 0, 3
  %t2150 = load i64, ptr %slot_2
  %t2151 = load i64, ptr %slot_2
  %t2152 = call ptr @ax.cell(ptr @tbl.Tokens.col0, ptr @tbl.Tokens.len, i64 %t2151)
  %t2153 = load i64, ptr %t2152
  %t2154 = load i64, ptr %slot_1
  %t2155 = load i64, ptr %slot_3
  %t2156 = call i64 @s1_fn_new_node(i64 %t2149, i64 %t2150, i64 %t2153, i64 %t2154, i64 %t2155)
  store i64 %t2156, ptr %slot_1
  br label %L338
L340:
  %t2157 = load i64, ptr %slot_1
  ret i64 %t2157
}

define i64 @s1_fn_parse_expr() {
L341:
  %t2158 = add i64 0, 1
  %t2159 = call i64 @s1_fn_parse_binary(i64 %t2158)
  ret i64 %t2159
}

define i64 @s1_fn_type_code(i64 %arg_0) {
L342:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2160 = add i64 0, 0
  store i64 %t2160, ptr %slot_1
  br label %L343
L343:
  %t2161 = load i64, ptr %slot_1
  %t2162 = load i64, ptr @tbl.Types.len
  %t2163 = icmp ult i64 %t2161, %t2162
  %t2164 = zext i1 %t2163 to i64
  %t2165 = icmp ne i64 %t2164, 0
  br i1 %t2165, label %L344, label %L345
L344:
  %t2166 = load i64, ptr %slot_0
  %t2167 = load i64, ptr %slot_1
  %t2168 = call ptr @ax.cell(ptr @tbl.Types.col0, ptr @tbl.Types.len, i64 %t2167)
  %t2169 = load i64, ptr %t2168
  %t2170 = call i64 @s1_fn_tok_is(i64 %t2166, i64 %t2169)
  %t2171 = icmp ne i64 %t2170, 0
  br i1 %t2171, label %L346, label %L347
L346:
  %t2172 = load i64, ptr %slot_1
  %t2173 = call ptr @ax.cell(ptr @tbl.Types.col1, ptr @tbl.Types.len, i64 %t2172)
  %t2174 = load i64, ptr %t2173
  ret i64 %t2174
L347:
  br label %L348
L348:
  %t2175 = load i64, ptr %slot_1
  %t2176 = add i64 0, 1
  %t2177 = call i64 @ax.add(i64 %t2175, i64 %t2176)
  store i64 %t2177, ptr %slot_1
  br label %L343
L345:
  %t2178 = add i64 0, 0
  ret i64 %t2178
}

define i64 @s1_fn_type_name(i64 %arg_0) {
L349:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2179 = add i64 0, 0
  store i64 %t2179, ptr %slot_1
  br label %L350
L350:
  %t2180 = load i64, ptr %slot_1
  %t2181 = load i64, ptr @tbl.Types.len
  %t2182 = icmp ult i64 %t2180, %t2181
  %t2183 = zext i1 %t2182 to i64
  %t2184 = icmp ne i64 %t2183, 0
  br i1 %t2184, label %L351, label %L352
L351:
  %t2185 = load i64, ptr %slot_1
  %t2186 = call ptr @ax.cell(ptr @tbl.Types.col1, ptr @tbl.Types.len, i64 %t2185)
  %t2187 = load i64, ptr %t2186
  %t2188 = load i64, ptr %slot_0
  %t2189 = icmp eq i64 %t2187, %t2188
  %t2190 = zext i1 %t2189 to i64
  %t2191 = icmp ne i64 %t2190, 0
  br i1 %t2191, label %L353, label %L354
L353:
  %t2192 = load i64, ptr %slot_1
  %t2193 = call ptr @ax.cell(ptr @tbl.Types.col0, ptr @tbl.Types.len, i64 %t2192)
  %t2194 = load i64, ptr %t2193
  ret i64 %t2194
L354:
  br label %L355
L355:
  %t2195 = load i64, ptr %slot_1
  %t2196 = add i64 0, 1
  %t2197 = call i64 @ax.add(i64 %t2195, i64 %t2196)
  store i64 %t2197, ptr %slot_1
  br label %L350
L352:
  %t2198 = load i64, ptr %slot_0
  %t2199 = add i64 0, 100
  %t2200 = icmp uge i64 %t2198, %t2199
  %t2201 = zext i1 %t2200 to i64
  %t2202 = icmp ne i64 %t2201, 0
  br i1 %t2202, label %L356, label %L357
L356:
  %t2203 = ptrtoint ptr @.str.327 to i64
  ret i64 %t2203
L357:
  br label %L358
L358:
  %t2204 = ptrtoint ptr @.str.328 to i64
  ret i64 %t2204
}

define i64 @s1_fn_parse_type(i64 %arg_0) {
L359:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2205 = add i64 0, 20
  %t2206 = ptrtoint ptr @.str.329 to i64
  %t2207 = call i64 @s1_fn_expect(i64 %t2205, i64 %t2206)
  store i64 %t2207, ptr %slot_1
  %t2208 = add i64 0, 0
  store i64 %t2208, ptr %slot_2
  br label %L360
L360:
  %t2209 = load i64, ptr %slot_2
  %t2210 = load i64, ptr @tbl.Types.len
  %t2211 = icmp ult i64 %t2209, %t2210
  %t2212 = zext i1 %t2211 to i64
  %t2213 = icmp ne i64 %t2212, 0
  br i1 %t2213, label %L361, label %L362
L361:
  %t2214 = load i64, ptr %slot_1
  %t2215 = load i64, ptr %slot_2
  %t2216 = call ptr @ax.cell(ptr @tbl.Types.col0, ptr @tbl.Types.len, i64 %t2215)
  %t2217 = load i64, ptr %t2216
  %t2218 = call i64 @s1_fn_tok_is(i64 %t2214, i64 %t2217)
  %t2219 = icmp ne i64 %t2218, 0
  br i1 %t2219, label %L363, label %L364
L363:
  %t2220 = load i64, ptr %slot_0
  %t2221 = icmp ne i64 %t2220, 0
  br i1 %t2221, label %L366, label %L367
L366:
  %t2222 = load i64, ptr %slot_2
  %t2223 = call ptr @ax.cell(ptr @tbl.Types.col2, ptr @tbl.Types.len, i64 %t2222)
  %t2224 = load i64, ptr %t2223
  %t2225 = xor i64 %t2224, 1
  br label %L367
L367:
  %t2226 = phi i64 [ %t2220, %L363 ], [ %t2225, %L366 ]
  %t2227 = icmp ne i64 %t2226, 0
  br i1 %t2227, label %L368, label %L369
L368:
  %t2228 = load i64, ptr %slot_1
  %t2229 = ptrtoint ptr @.str.330 to i64
  %t2230 = ptrtoint ptr @.str.331 to i64
  %t2231 = call i64 @s1_fn_refuse_name(i64 %t2228, i64 %t2229, i64 %t2230)
  br label %L370
L369:
  br label %L370
L370:
  %t2232 = load i64, ptr %slot_2
  %t2233 = call ptr @ax.cell(ptr @tbl.Types.col1, ptr @tbl.Types.len, i64 %t2232)
  %t2234 = load i64, ptr %t2233
  ret i64 %t2234
L364:
  br label %L365
L365:
  %t2235 = load i64, ptr %slot_2
  %t2236 = add i64 0, 1
  %t2237 = call i64 @ax.add(i64 %t2235, i64 %t2236)
  store i64 %t2237, ptr %slot_2
  br label %L360
L362:
  %t2238 = load i64, ptr %slot_1
  %t2239 = ptrtoint ptr @.str.332 to i64
  %t2240 = ptrtoint ptr @.str.333 to i64
  %t2241 = call i64 @s1_fn_refuse_name(i64 %t2238, i64 %t2239, i64 %t2240)
  %t2242 = add i64 0, 0
  ret i64 %t2242
}

define i64 @s1_fn_parse_if() {
L371:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %t2243 = add i64 0, 0
  %t2244 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2243)
  %t2245 = load i64, ptr %t2244
  %t2246 = call i64 @s1_fn_enter(i64 %t2245)
  %t2247 = add i64 0, 5
  %t2248 = ptrtoint ptr @.str.334 to i64
  %t2249 = call i64 @s1_fn_expect(i64 %t2247, i64 %t2248)
  store i64 %t2249, ptr %slot_0
  %t2250 = call i64 @s1_fn_parse_expr()
  store i64 %t2250, ptr %slot_1
  %t2251 = call i64 @s1_fn_parse_block()
  store i64 %t2251, ptr %slot_2
  %t2252 = add i64 0, 0
  store i64 %t2252, ptr %slot_3
  %t2253 = add i64 0, 6
  %t2254 = call i64 @s1_fn_eat(i64 %t2253)
  %t2255 = icmp ne i64 %t2254, 0
  br i1 %t2255, label %L372, label %L373
L372:
  %t2256 = call i64 @s1_fn_peek_k()
  %t2257 = add i64 0, 5
  %t2258 = icmp eq i64 %t2256, %t2257
  %t2259 = zext i1 %t2258 to i64
  %t2260 = icmp ne i64 %t2259, 0
  br i1 %t2260, label %L375, label %L376
L375:
  %t2261 = add i64 0, 0
  %t2262 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2261)
  %t2263 = load i64, ptr %t2262
  store i64 %t2263, ptr %slot_4
  %t2264 = add i64 0, 20
  %t2265 = load i64, ptr %slot_4
  %t2266 = add i64 0, 0
  %t2267 = call i64 @s1_fn_parse_if()
  %t2268 = call i64 @s1_fn_append_item(i64 %t2266, i64 %t2267)
  %t2269 = add i64 0, 0
  %t2270 = add i64 0, 0
  %t2271 = call i64 @s1_fn_new_node(i64 %t2264, i64 %t2265, i64 %t2268, i64 %t2269, i64 %t2270)
  store i64 %t2271, ptr %slot_3
  br label %L377
L376:
  %t2272 = call i64 @s1_fn_parse_block()
  store i64 %t2272, ptr %slot_3
  br label %L377
L377:
  br label %L374
L373:
  br label %L374
L374:
  %t2273 = call i64 @s1_fn_leave()
  %t2274 = add i64 0, 13
  %t2275 = load i64, ptr %slot_0
  %t2276 = load i64, ptr %slot_1
  %t2277 = load i64, ptr %slot_2
  %t2278 = load i64, ptr %slot_3
  %t2279 = call i64 @s1_fn_new_node(i64 %t2274, i64 %t2275, i64 %t2276, i64 %t2277, i64 %t2278)
  ret i64 %t2279
}

define i64 @s1_fn_parse_let() {
L378:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %t2280 = call i64 @s1_fn_bump()
  store i64 %t2280, ptr %slot_0
  %t2281 = add i64 0, 0
  store i64 %t2281, ptr %slot_1
  %t2282 = add i64 0, 4
  %t2283 = call i64 @s1_fn_eat(i64 %t2282)
  %t2284 = icmp ne i64 %t2283, 0
  br i1 %t2284, label %L379, label %L380
L379:
  %t2285 = add i64 0, 1
  store i64 %t2285, ptr %slot_1
  br label %L381
L380:
  br label %L381
L381:
  %t2286 = add i64 0, 20
  %t2287 = ptrtoint ptr @.str.335 to i64
  %t2288 = call i64 @s1_fn_expect(i64 %t2286, i64 %t2287)
  store i64 %t2288, ptr %slot_2
  %t2289 = add i64 0, 0
  store i64 %t2289, ptr %slot_3
  %t2290 = add i64 0, 35
  %t2291 = call i64 @s1_fn_eat(i64 %t2290)
  %t2292 = icmp ne i64 %t2291, 0
  br i1 %t2292, label %L382, label %L383
L382:
  %t2293 = add i64 0, 0
  %t2294 = call i64 @s1_fn_parse_type(i64 %t2293)
  store i64 %t2294, ptr %slot_3
  br label %L384
L383:
  br label %L384
L384:
  %t2295 = add i64 0, 50
  %t2296 = ptrtoint ptr @.str.336 to i64
  %t2297 = call i64 @s1_fn_expect(i64 %t2295, i64 %t2296)
  store i64 %t2297, ptr %slot_4
  %t2298 = call i64 @s1_fn_parse_expr()
  store i64 %t2298, ptr %slot_5
  %t2299 = add i64 0, 36
  %t2300 = ptrtoint ptr @.str.337 to i64
  %t2301 = call i64 @s1_fn_expect(i64 %t2299, i64 %t2300)
  store i64 %t2301, ptr %slot_6
  %t2302 = add i64 0, 10
  %t2303 = load i64, ptr %slot_2
  %t2304 = load i64, ptr %slot_1
  %t2305 = load i64, ptr %slot_3
  %t2306 = load i64, ptr %slot_5
  %t2307 = call i64 @s1_fn_new_node(i64 %t2302, i64 %t2303, i64 %t2304, i64 %t2305, i64 %t2306)
  ret i64 %t2307
}

define i64 @s1_fn_parse_assignment(i64 %arg_0) {
L385:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2308 = call i64 @s1_fn_bump()
  store i64 %t2308, ptr %slot_1
  %t2309 = load i64, ptr %slot_1
  %t2310 = call ptr @ax.cell(ptr @tbl.Tokens.col0, ptr @tbl.Tokens.len, i64 %t2309)
  %t2311 = load i64, ptr %t2310
  store i64 %t2311, ptr %slot_2
  %t2312 = load i64, ptr %slot_0
  %t2313 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t2312)
  %t2314 = load i64, ptr %t2313
  store i64 %t2314, ptr %slot_3
  %t2315 = load i64, ptr %slot_0
  %t2316 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t2315)
  %t2317 = load i64, ptr %t2316
  store i64 %t2317, ptr %slot_4
  %t2318 = load i64, ptr %slot_3
  %t2319 = add i64 0, 2
  %t2320 = icmp ne i64 %t2318, %t2319
  %t2321 = zext i1 %t2320 to i64
  %t2322 = icmp ne i64 %t2321, 0
  br i1 %t2322, label %L386, label %L387
L386:
  %t2323 = load i64, ptr %slot_3
  %t2324 = add i64 0, 8
  %t2325 = icmp ne i64 %t2323, %t2324
  %t2326 = zext i1 %t2325 to i64
  br label %L387
L387:
  %t2327 = phi i64 [ %t2321, %L385 ], [ %t2326, %L386 ]
  %t2328 = icmp ne i64 %t2327, 0
  br i1 %t2328, label %L388, label %L389
L388:
  %t2329 = load i64, ptr %slot_1
  %t2330 = ptrtoint ptr @.str.338 to i64
  %t2331 = call i64 @s1_fn_refuse(i64 %t2329, i64 %t2330)
  br label %L390
L389:
  br label %L390
L390:
  %t2332 = call i64 @s1_fn_parse_expr()
  store i64 %t2332, ptr %slot_5
  %t2333 = add i64 0, 36
  %t2334 = ptrtoint ptr @.str.339 to i64
  %t2335 = call i64 @s1_fn_expect(i64 %t2333, i64 %t2334)
  store i64 %t2335, ptr %slot_6
  %t2336 = load i64, ptr %slot_3
  %t2337 = add i64 0, 8
  %t2338 = icmp eq i64 %t2336, %t2337
  %t2339 = zext i1 %t2338 to i64
  %t2340 = icmp ne i64 %t2339, 0
  br i1 %t2340, label %L391, label %L392
L391:
  %t2341 = add i64 0, 16
  %t2342 = load i64, ptr %slot_4
  %t2343 = load i64, ptr %slot_2
  %t2344 = load i64, ptr %slot_0
  %t2345 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t2344)
  %t2346 = load i64, ptr %t2345
  %t2347 = load i64, ptr %slot_5
  %t2348 = call i64 @s1_fn_new_node(i64 %t2341, i64 %t2342, i64 %t2343, i64 %t2346, i64 %t2347)
  store i64 %t2348, ptr %slot_7
  %t2349 = load i64, ptr %slot_7
  %t2350 = load i64, ptr %slot_0
  %t2351 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t2350)
  %t2352 = load i64, ptr %t2351
  %t2353 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t2349)
  store i64 %t2352, ptr %t2353
  %t2354 = load i64, ptr %slot_7
  ret i64 %t2354
L392:
  br label %L393
L393:
  %t2355 = load i64, ptr %slot_2
  %t2356 = add i64 0, 51
  %t2357 = icmp eq i64 %t2355, %t2356
  %t2358 = zext i1 %t2357 to i64
  %t2359 = icmp ne i64 %t2358, 0
  br i1 %t2359, label %L394, label %L395
L394:
  %t2360 = add i64 0, 3
  %t2361 = load i64, ptr %slot_1
  %t2362 = add i64 0, 40
  %t2363 = load i64, ptr %slot_0
  %t2364 = load i64, ptr %slot_5
  %t2365 = call i64 @s1_fn_new_node(i64 %t2360, i64 %t2361, i64 %t2362, i64 %t2363, i64 %t2364)
  store i64 %t2365, ptr %slot_5
  br label %L396
L395:
  %t2366 = load i64, ptr %slot_2
  %t2367 = add i64 0, 52
  %t2368 = icmp eq i64 %t2366, %t2367
  %t2369 = zext i1 %t2368 to i64
  %t2370 = icmp ne i64 %t2369, 0
  br i1 %t2370, label %L397, label %L398
L397:
  %t2371 = add i64 0, 3
  %t2372 = load i64, ptr %slot_1
  %t2373 = add i64 0, 41
  %t2374 = load i64, ptr %slot_0
  %t2375 = load i64, ptr %slot_5
  %t2376 = call i64 @s1_fn_new_node(i64 %t2371, i64 %t2372, i64 %t2373, i64 %t2374, i64 %t2375)
  store i64 %t2376, ptr %slot_5
  br label %L399
L398:
  br label %L399
L399:
  br label %L396
L396:
  %t2377 = add i64 0, 11
  %t2378 = load i64, ptr %slot_4
  %t2379 = load i64, ptr %slot_0
  %t2380 = add i64 0, 0
  %t2381 = load i64, ptr %slot_5
  %t2382 = call i64 @s1_fn_new_node(i64 %t2377, i64 %t2378, i64 %t2379, i64 %t2380, i64 %t2381)
  ret i64 %t2382
}

define i64 @s1_fn_parse_block() {
L400:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  %slot_14 = alloca i64
  %slot_15 = alloca i64
  %slot_16 = alloca i64
  %t2383 = add i64 0, 0
  %t2384 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2383)
  %t2385 = load i64, ptr %t2384
  %t2386 = call i64 @s1_fn_enter(i64 %t2385)
  %t2387 = add i64 0, 32
  %t2388 = ptrtoint ptr @.str.340 to i64
  %t2389 = call i64 @s1_fn_expect(i64 %t2387, i64 %t2388)
  store i64 %t2389, ptr %slot_0
  %t2390 = add i64 0, 0
  store i64 %t2390, ptr %slot_1
  %t2391 = add i64 0, 0
  store i64 %t2391, ptr %slot_2
  %t2392 = add i64 0, 0
  store i64 %t2392, ptr %slot_3
  br label %L401
L401:
  %t2393 = call i64 @s1_fn_peek_k()
  %t2394 = add i64 0, 33
  %t2395 = icmp ne i64 %t2393, %t2394
  %t2396 = zext i1 %t2395 to i64
  %t2397 = icmp ne i64 %t2396, 0
  br i1 %t2397, label %L402, label %L403
L402:
  %t2398 = call i64 @s1_fn_peek_k()
  store i64 %t2398, ptr %slot_4
  %t2399 = add i64 0, 0
  %t2400 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t2399)
  %t2401 = load i64, ptr %t2400
  store i64 %t2401, ptr %slot_5
  %t2402 = add i64 0, 0
  store i64 %t2402, ptr %slot_6
  %t2403 = load i64, ptr %slot_4
  %t2404 = add i64 0, 3
  %t2405 = icmp eq i64 %t2403, %t2404
  %t2406 = zext i1 %t2405 to i64
  %t2407 = icmp ne i64 %t2406, 0
  br i1 %t2407, label %L404, label %L405
L404:
  %t2408 = call i64 @s1_fn_parse_let()
  store i64 %t2408, ptr %slot_6
  br label %L406
L405:
  %t2409 = load i64, ptr %slot_4
  %t2410 = add i64 0, 8
  %t2411 = icmp eq i64 %t2409, %t2410
  %t2412 = zext i1 %t2411 to i64
  %t2413 = icmp ne i64 %t2412, 0
  br i1 %t2413, label %L407, label %L408
L407:
  %t2414 = call i64 @s1_fn_bump()
  store i64 %t2414, ptr %slot_7
  %t2415 = add i64 0, 0
  store i64 %t2415, ptr %slot_8
  %t2416 = call i64 @s1_fn_peek_k()
  %t2417 = add i64 0, 36
  %t2418 = icmp ne i64 %t2416, %t2417
  %t2419 = zext i1 %t2418 to i64
  %t2420 = icmp ne i64 %t2419, 0
  br i1 %t2420, label %L410, label %L411
L410:
  %t2421 = call i64 @s1_fn_parse_expr()
  store i64 %t2421, ptr %slot_8
  br label %L412
L411:
  br label %L412
L412:
  %t2422 = add i64 0, 36
  %t2423 = ptrtoint ptr @.str.341 to i64
  %t2424 = call i64 @s1_fn_expect(i64 %t2422, i64 %t2423)
  store i64 %t2424, ptr %slot_9
  %t2425 = add i64 0, 12
  %t2426 = load i64, ptr %slot_5
  %t2427 = load i64, ptr %slot_8
  %t2428 = add i64 0, 0
  %t2429 = add i64 0, 0
  %t2430 = call i64 @s1_fn_new_node(i64 %t2425, i64 %t2426, i64 %t2427, i64 %t2428, i64 %t2429)
  store i64 %t2430, ptr %slot_6
  br label %L409
L408:
  %t2431 = load i64, ptr %slot_4
  %t2432 = add i64 0, 5
  %t2433 = icmp eq i64 %t2431, %t2432
  %t2434 = zext i1 %t2433 to i64
  %t2435 = icmp ne i64 %t2434, 0
  br i1 %t2435, label %L413, label %L414
L413:
  %t2436 = call i64 @s1_fn_parse_if()
  store i64 %t2436, ptr %slot_6
  br label %L415
L414:
  %t2437 = load i64, ptr %slot_4
  %t2438 = add i64 0, 7
  %t2439 = icmp eq i64 %t2437, %t2438
  %t2440 = zext i1 %t2439 to i64
  %t2441 = icmp ne i64 %t2440, 0
  br i1 %t2441, label %L416, label %L417
L416:
  %t2442 = call i64 @s1_fn_bump()
  store i64 %t2442, ptr %slot_10
  %t2443 = call i64 @s1_fn_parse_expr()
  store i64 %t2443, ptr %slot_11
  %t2444 = add i64 0, 14
  %t2445 = load i64, ptr %slot_5
  %t2446 = load i64, ptr %slot_11
  %t2447 = call i64 @s1_fn_parse_block()
  %t2448 = add i64 0, 0
  %t2449 = call i64 @s1_fn_new_node(i64 %t2444, i64 %t2445, i64 %t2446, i64 %t2447, i64 %t2448)
  store i64 %t2449, ptr %slot_6
  br label %L418
L417:
  %t2450 = load i64, ptr %slot_4
  %t2451 = add i64 0, 25
  %t2452 = icmp eq i64 %t2450, %t2451
  %t2453 = zext i1 %t2452 to i64
  %t2454 = icmp ne i64 %t2453, 0
  br i1 %t2454, label %L419, label %L420
L419:
  %t2455 = call i64 @s1_fn_bump()
  store i64 %t2455, ptr %slot_12
  %t2456 = add i64 0, 17
  %t2457 = load i64, ptr %slot_5
  %t2458 = call i64 @s1_fn_parse_block()
  %t2459 = add i64 0, 0
  %t2460 = add i64 0, 0
  %t2461 = call i64 @s1_fn_new_node(i64 %t2456, i64 %t2457, i64 %t2458, i64 %t2459, i64 %t2460)
  store i64 %t2461, ptr %slot_6
  br label %L421
L420:
  %t2462 = call i64 @s1_fn_parse_expr()
  store i64 %t2462, ptr %slot_13
  %t2463 = call i64 @s1_fn_peek_k()
  store i64 %t2463, ptr %slot_14
  %t2464 = load i64, ptr %slot_14
  %t2465 = add i64 0, 50
  %t2466 = icmp uge i64 %t2464, %t2465
  %t2467 = zext i1 %t2466 to i64
  %t2468 = icmp ne i64 %t2467, 0
  br i1 %t2468, label %L422, label %L423
L422:
  %t2469 = load i64, ptr %slot_14
  %t2470 = add i64 0, 52
  %t2471 = icmp ule i64 %t2469, %t2470
  %t2472 = zext i1 %t2471 to i64
  br label %L423
L423:
  %t2473 = phi i64 [ %t2467, %L420 ], [ %t2472, %L422 ]
  %t2474 = icmp ne i64 %t2473, 0
  br i1 %t2474, label %L424, label %L425
L424:
  %t2475 = load i64, ptr %slot_13
  %t2476 = call i64 @s1_fn_parse_assignment(i64 %t2475)
  store i64 %t2476, ptr %slot_6
  br label %L426
L425:
  %t2477 = load i64, ptr %slot_14
  %t2478 = add i64 0, 33
  %t2479 = icmp eq i64 %t2477, %t2478
  %t2480 = zext i1 %t2479 to i64
  %t2481 = icmp ne i64 %t2480, 0
  br i1 %t2481, label %L427, label %L428
L427:
  %t2482 = load i64, ptr %slot_13
  store i64 %t2482, ptr %slot_3
  br label %L429
L428:
  %t2483 = add i64 0, 36
  %t2484 = ptrtoint ptr @.str.342 to i64
  %t2485 = call i64 @s1_fn_expect(i64 %t2483, i64 %t2484)
  store i64 %t2485, ptr %slot_15
  %t2486 = add i64 0, 15
  %t2487 = load i64, ptr %slot_5
  %t2488 = load i64, ptr %slot_13
  %t2489 = add i64 0, 0
  %t2490 = add i64 0, 0
  %t2491 = call i64 @s1_fn_new_node(i64 %t2486, i64 %t2487, i64 %t2488, i64 %t2489, i64 %t2490)
  store i64 %t2491, ptr %slot_6
  br label %L429
L429:
  br label %L426
L426:
  br label %L421
L421:
  br label %L418
L418:
  br label %L415
L415:
  br label %L409
L409:
  br label %L406
L406:
  %t2492 = load i64, ptr %slot_6
  %t2493 = add i64 0, 0
  %t2494 = icmp ne i64 %t2492, %t2493
  %t2495 = zext i1 %t2494 to i64
  %t2496 = icmp ne i64 %t2495, 0
  br i1 %t2496, label %L430, label %L431
L430:
  %t2497 = load i64, ptr %slot_2
  %t2498 = load i64, ptr %slot_6
  %t2499 = call i64 @s1_fn_append_item(i64 %t2497, i64 %t2498)
  store i64 %t2499, ptr %slot_2
  %t2500 = load i64, ptr %slot_1
  %t2501 = add i64 0, 0
  %t2502 = icmp eq i64 %t2500, %t2501
  %t2503 = zext i1 %t2502 to i64
  %t2504 = icmp ne i64 %t2503, 0
  br i1 %t2504, label %L433, label %L434
L433:
  %t2505 = load i64, ptr %slot_2
  store i64 %t2505, ptr %slot_1
  br label %L435
L434:
  br label %L435
L435:
  br label %L432
L431:
  br label %L432
L432:
  br label %L401
L403:
  %t2506 = call i64 @s1_fn_bump()
  store i64 %t2506, ptr %slot_16
  %t2507 = call i64 @s1_fn_leave()
  %t2508 = add i64 0, 20
  %t2509 = load i64, ptr %slot_0
  %t2510 = load i64, ptr %slot_1
  %t2511 = load i64, ptr %slot_3
  %t2512 = add i64 0, 0
  %t2513 = call i64 @s1_fn_new_node(i64 %t2508, i64 %t2509, i64 %t2510, i64 %t2511, i64 %t2512)
  ret i64 %t2513
}

define i64 @s1_fn_parse_table() {
L436:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %t2514 = call i64 @s1_fn_bump()
  store i64 %t2514, ptr %slot_0
  %t2515 = add i64 0, 20
  %t2516 = ptrtoint ptr @.str.343 to i64
  %t2517 = call i64 @s1_fn_expect(i64 %t2515, i64 %t2516)
  store i64 %t2517, ptr %slot_1
  %t2518 = add i64 0, 32
  %t2519 = ptrtoint ptr @.str.344 to i64
  %t2520 = call i64 @s1_fn_expect(i64 %t2518, i64 %t2519)
  store i64 %t2520, ptr %slot_2
  %t2521 = load i64, ptr @tbl.Params.len
  store i64 %t2521, ptr %slot_3
  %t2522 = add i64 0, 0
  store i64 %t2522, ptr %slot_4
  br label %L437
L437:
  %t2523 = call i64 @s1_fn_peek_k()
  %t2524 = add i64 0, 33
  %t2525 = icmp ne i64 %t2523, %t2524
  %t2526 = zext i1 %t2525 to i64
  %t2527 = icmp ne i64 %t2526, 0
  br i1 %t2527, label %L438, label %L439
L438:
  %t2528 = add i64 0, 20
  %t2529 = ptrtoint ptr @.str.345 to i64
  %t2530 = call i64 @s1_fn_expect(i64 %t2528, i64 %t2529)
  store i64 %t2530, ptr %slot_5
  %t2531 = add i64 0, 35
  %t2532 = ptrtoint ptr @.str.346 to i64
  %t2533 = call i64 @s1_fn_expect(i64 %t2531, i64 %t2532)
  store i64 %t2533, ptr %slot_6
  %t2534 = load i64, ptr %slot_5
  %t2535 = add i64 0, 1
  %t2536 = call i64 @s1_fn_parse_type(i64 %t2535)
  %t2537 = load i64, ptr %slot_4
  %t2538 = call i64 @s1_fn_add_param(i64 %t2534, i64 %t2536, i64 %t2537)
  %t2539 = load i64, ptr %slot_4
  %t2540 = add i64 0, 1
  %t2541 = call i64 @ax.add(i64 %t2539, i64 %t2540)
  store i64 %t2541, ptr %slot_4
  %t2542 = call i64 @s1_fn_peek_k()
  %t2543 = add i64 0, 33
  %t2544 = icmp ne i64 %t2542, %t2543
  %t2545 = zext i1 %t2544 to i64
  %t2546 = icmp ne i64 %t2545, 0
  br i1 %t2546, label %L440, label %L441
L440:
  %t2547 = add i64 0, 34
  %t2548 = ptrtoint ptr @.str.347 to i64
  %t2549 = call i64 @s1_fn_expect(i64 %t2547, i64 %t2548)
  store i64 %t2549, ptr %slot_7
  br label %L442
L441:
  br label %L442
L442:
  br label %L437
L439:
  %t2550 = call i64 @s1_fn_bump()
  store i64 %t2550, ptr %slot_8
  %t2551 = load i64, ptr %slot_4
  %t2552 = add i64 0, 0
  %t2553 = icmp eq i64 %t2551, %t2552
  %t2554 = zext i1 %t2553 to i64
  %t2555 = icmp ne i64 %t2554, 0
  br i1 %t2555, label %L443, label %L444
L443:
  %t2556 = load i64, ptr %slot_1
  %t2557 = ptrtoint ptr @.str.348 to i64
  %t2558 = call i64 @s1_fn_refuse(i64 %t2556, i64 %t2557)
  br label %L445
L444:
  br label %L445
L445:
  %t2559 = load i64, ptr %slot_1
  %t2560 = load i64, ptr %slot_3
  %t2561 = load i64, ptr %slot_4
  %t2562 = call i64 @tbl.Tables.insert(i64 %t2559, i64 %t2560, i64 %t2561)
  store i64 %t2562, ptr %slot_9
  %t2563 = add i64 0, 30
  %t2564 = load i64, ptr %slot_1
  %t2565 = add i64 0, 0
  %t2566 = add i64 0, 0
  %t2567 = add i64 0, 0
  %t2568 = call i64 @s1_fn_new_node(i64 %t2563, i64 %t2564, i64 %t2565, i64 %t2566, i64 %t2567)
  store i64 %t2568, ptr %slot_10
  ret i64 0
}

define i64 @s1_fn_add_param(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L446:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t2569 = load i64, ptr @tbl.Params.len
  store i64 %t2569, ptr %slot_3
  %t2570 = load i64, ptr %slot_0
  %t2571 = load i64, ptr %slot_1
  %t2572 = add i64 0, 0
  %t2573 = call i64 @tbl.Params.insert(i64 %t2570, i64 %t2571, i64 %t2572)
  store i64 %t2573, ptr %slot_4
  %t2574 = load i64, ptr %slot_2
  %t2575 = add i64 0, 0
  %t2576 = icmp ugt i64 %t2574, %t2575
  %t2577 = zext i1 %t2576 to i64
  %t2578 = icmp ne i64 %t2577, 0
  br i1 %t2578, label %L447, label %L448
L447:
  %t2579 = load i64, ptr %slot_3
  %t2580 = add i64 0, 1
  %t2581 = call i64 @ax.sub(i64 %t2579, i64 %t2580)
  %t2582 = load i64, ptr %slot_3
  %t2583 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t2581)
  store i64 %t2582, ptr %t2583
  br label %L449
L448:
  br label %L449
L449:
  %t2584 = load i64, ptr %slot_3
  %t2585 = load i64, ptr %slot_2
  %t2586 = call i64 @ax.sub(i64 %t2584, i64 %t2585)
  store i64 %t2586, ptr %slot_5
  br label %L450
L450:
  %t2587 = load i64, ptr %slot_5
  %t2588 = load i64, ptr %slot_3
  %t2589 = icmp ult i64 %t2587, %t2588
  %t2590 = zext i1 %t2589 to i64
  %t2591 = icmp ne i64 %t2590, 0
  br i1 %t2591, label %L451, label %L452
L451:
  %t2592 = load i64, ptr %slot_5
  %t2593 = call ptr @ax.cell(ptr @tbl.Params.col0, ptr @tbl.Params.len, i64 %t2592)
  %t2594 = load i64, ptr %t2593
  %t2595 = load i64, ptr %slot_0
  %t2596 = call i64 @s1_fn_same_tok(i64 %t2594, i64 %t2595)
  %t2597 = icmp ne i64 %t2596, 0
  br i1 %t2597, label %L453, label %L454
L453:
  %t2598 = load i64, ptr %slot_0
  %t2599 = ptrtoint ptr @.str.349 to i64
  %t2600 = ptrtoint ptr @.str.350 to i64
  %t2601 = call i64 @s1_fn_refuse_name(i64 %t2598, i64 %t2599, i64 %t2600)
  br label %L455
L454:
  br label %L455
L455:
  %t2602 = load i64, ptr %slot_5
  %t2603 = add i64 0, 1
  %t2604 = call i64 @ax.add(i64 %t2602, i64 %t2603)
  store i64 %t2604, ptr %slot_5
  br label %L450
L452:
  ret i64 0
}

define i64 @s1_fn_parse_params(i64 %arg_0) {
L456:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2605 = add i64 0, 30
  %t2606 = ptrtoint ptr @.str.351 to i64
  %t2607 = call i64 @s1_fn_expect(i64 %t2605, i64 %t2606)
  store i64 %t2607, ptr %slot_1
  %t2608 = add i64 0, 0
  store i64 %t2608, ptr %slot_2
  br label %L457
L457:
  %t2609 = call i64 @s1_fn_peek_k()
  %t2610 = add i64 0, 31
  %t2611 = icmp ne i64 %t2609, %t2610
  %t2612 = zext i1 %t2611 to i64
  %t2613 = icmp ne i64 %t2612, 0
  br i1 %t2613, label %L458, label %L459
L458:
  %t2614 = add i64 0, 20
  %t2615 = ptrtoint ptr @.str.352 to i64
  %t2616 = call i64 @s1_fn_expect(i64 %t2614, i64 %t2615)
  store i64 %t2616, ptr %slot_3
  %t2617 = load i64, ptr %slot_0
  %t2618 = add i64 0, 0
  %t2619 = icmp ne i64 %t2617, %t2618
  %t2620 = zext i1 %t2619 to i64
  %t2621 = icmp ne i64 %t2620, 0
  br i1 %t2621, label %L460, label %L461
L460:
  %t2622 = load i64, ptr %slot_2
  %t2623 = add i64 0, 0
  %t2624 = icmp eq i64 %t2622, %t2623
  %t2625 = zext i1 %t2624 to i64
  br label %L461
L461:
  %t2626 = phi i64 [ %t2620, %L458 ], [ %t2625, %L460 ]
  %t2627 = icmp ne i64 %t2626, 0
  br i1 %t2627, label %L462, label %L463
L462:
  %t2628 = load i64, ptr %slot_3
  %t2629 = ptrtoint ptr @.str.353 to i64
  %t2630 = call i64 @s1_fn_tok_is(i64 %t2628, i64 %t2629)
  %t2631 = xor i64 %t2630, 1
  %t2632 = icmp ne i64 %t2631, 0
  br i1 %t2632, label %L466, label %L465
L465:
  %t2633 = call i64 @s1_fn_peek_k()
  %t2634 = add i64 0, 35
  %t2635 = icmp eq i64 %t2633, %t2634
  %t2636 = zext i1 %t2635 to i64
  br label %L466
L466:
  %t2637 = phi i64 [ %t2631, %L462 ], [ %t2636, %L465 ]
  %t2638 = icmp ne i64 %t2637, 0
  br i1 %t2638, label %L467, label %L468
L467:
  %t2639 = load i64, ptr %slot_3
  %t2640 = ptrtoint ptr @.str.354 to i64
  %t2641 = call i64 @s1_fn_refuse(i64 %t2639, i64 %t2640)
  br label %L469
L468:
  br label %L469
L469:
  %t2642 = load i64, ptr %slot_3
  %t2643 = load i64, ptr %slot_0
  %t2644 = add i64 0, 0
  %t2645 = call i64 @s1_fn_add_param(i64 %t2642, i64 %t2643, i64 %t2644)
  br label %L464
L463:
  %t2646 = add i64 0, 35
  %t2647 = ptrtoint ptr @.str.355 to i64
  %t2648 = call i64 @s1_fn_expect(i64 %t2646, i64 %t2647)
  store i64 %t2648, ptr %slot_4
  %t2649 = load i64, ptr %slot_3
  %t2650 = add i64 0, 1
  %t2651 = call i64 @s1_fn_parse_type(i64 %t2650)
  %t2652 = load i64, ptr %slot_2
  %t2653 = call i64 @s1_fn_add_param(i64 %t2649, i64 %t2651, i64 %t2652)
  br label %L464
L464:
  %t2654 = load i64, ptr %slot_2
  %t2655 = add i64 0, 1
  %t2656 = call i64 @ax.add(i64 %t2654, i64 %t2655)
  store i64 %t2656, ptr %slot_2
  %t2657 = call i64 @s1_fn_peek_k()
  %t2658 = add i64 0, 31
  %t2659 = icmp ne i64 %t2657, %t2658
  %t2660 = zext i1 %t2659 to i64
  %t2661 = icmp ne i64 %t2660, 0
  br i1 %t2661, label %L470, label %L471
L470:
  %t2662 = add i64 0, 34
  %t2663 = ptrtoint ptr @.str.356 to i64
  %t2664 = call i64 @s1_fn_expect(i64 %t2662, i64 %t2663)
  store i64 %t2664, ptr %slot_5
  br label %L472
L471:
  br label %L472
L472:
  br label %L457
L459:
  %t2665 = call i64 @s1_fn_bump()
  store i64 %t2665, ptr %slot_6
  %t2666 = load i64, ptr %slot_0
  %t2667 = add i64 0, 0
  %t2668 = icmp ne i64 %t2666, %t2667
  %t2669 = zext i1 %t2668 to i64
  %t2670 = icmp ne i64 %t2669, 0
  br i1 %t2670, label %L473, label %L474
L473:
  %t2671 = load i64, ptr %slot_2
  %t2672 = add i64 0, 0
  %t2673 = icmp eq i64 %t2671, %t2672
  %t2674 = zext i1 %t2673 to i64
  br label %L474
L474:
  %t2675 = phi i64 [ %t2669, %L459 ], [ %t2674, %L473 ]
  %t2676 = icmp ne i64 %t2675, 0
  br i1 %t2676, label %L475, label %L476
L475:
  %t2677 = ptrtoint ptr @.str.357 to i64
  %t2678 = call i64 @s1_fn_refuse_expected(i64 %t2677)
  br label %L477
L476:
  br label %L477
L477:
  %t2679 = load i64, ptr %slot_2
  ret i64 %t2679
}

define i64 @s1_fn_parse_result() {
L478:
  %t2680 = add i64 0, 37
  %t2681 = call i64 @s1_fn_eat(i64 %t2680)
  %t2682 = icmp ne i64 %t2681, 0
  br i1 %t2682, label %L479, label %L480
L479:
  %t2683 = add i64 0, 1
  %t2684 = call i64 @s1_fn_parse_type(i64 %t2683)
  ret i64 %t2684
L480:
  br label %L481
L481:
  %t2685 = add i64 0, 1
  ret i64 %t2685
}

define i64 @s1_fn_first_param(i64 %arg_0) {
L482:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t2686 = load i64, ptr %slot_0
  %t2687 = add i64 0, 0
  %t2688 = icmp eq i64 %t2686, %t2687
  %t2689 = zext i1 %t2688 to i64
  %t2690 = icmp ne i64 %t2689, 0
  br i1 %t2690, label %L483, label %L484
L483:
  %t2691 = add i64 0, 0
  ret i64 %t2691
L484:
  br label %L485
L485:
  %t2692 = load i64, ptr @tbl.Params.len
  %t2693 = load i64, ptr %slot_0
  %t2694 = call i64 @ax.sub(i64 %t2692, i64 %t2693)
  ret i64 %t2694
}

define i64 @s1_fn_parse_uses() {
L486:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %t2695 = add i64 0, 32
  %t2696 = ptrtoint ptr @.str.358 to i64
  %t2697 = call i64 @s1_fn_expect(i64 %t2695, i64 %t2696)
  store i64 %t2697, ptr %slot_0
  %t2698 = add i64 0, 0
  store i64 %t2698, ptr %slot_1
  %t2699 = add i64 0, 0
  store i64 %t2699, ptr %slot_2
  br label %L487
L487:
  %t2700 = call i64 @s1_fn_peek_k()
  %t2701 = add i64 0, 33
  %t2702 = icmp ne i64 %t2700, %t2701
  %t2703 = zext i1 %t2702 to i64
  %t2704 = icmp ne i64 %t2703, 0
  br i1 %t2704, label %L488, label %L489
L488:
  %t2705 = load i64, ptr %slot_2
  %t2706 = add i64 0, 20
  %t2707 = ptrtoint ptr @.str.359 to i64
  %t2708 = call i64 @s1_fn_expect(i64 %t2706, i64 %t2707)
  %t2709 = call i64 @s1_fn_append_item(i64 %t2705, i64 %t2708)
  store i64 %t2709, ptr %slot_2
  %t2710 = load i64, ptr %slot_1
  %t2711 = add i64 0, 0
  %t2712 = icmp eq i64 %t2710, %t2711
  %t2713 = zext i1 %t2712 to i64
  %t2714 = icmp ne i64 %t2713, 0
  br i1 %t2714, label %L490, label %L491
L490:
  %t2715 = load i64, ptr %slot_2
  store i64 %t2715, ptr %slot_1
  br label %L492
L491:
  br label %L492
L492:
  %t2716 = call i64 @s1_fn_peek_k()
  %t2717 = add i64 0, 33
  %t2718 = icmp ne i64 %t2716, %t2717
  %t2719 = zext i1 %t2718 to i64
  %t2720 = icmp ne i64 %t2719, 0
  br i1 %t2720, label %L493, label %L494
L493:
  %t2721 = add i64 0, 34
  %t2722 = ptrtoint ptr @.str.360 to i64
  %t2723 = call i64 @s1_fn_expect(i64 %t2721, i64 %t2722)
  store i64 %t2723, ptr %slot_3
  br label %L495
L494:
  br label %L495
L495:
  br label %L487
L489:
  %t2724 = call i64 @s1_fn_bump()
  store i64 %t2724, ptr %slot_4
  %t2725 = load i64, ptr %slot_1
  ret i64 %t2725
}

define i64 @s1_fn_parse_fn(i64 %arg_0, i64 %arg_1) {
L496:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  %slot_14 = alloca i64
  %slot_15 = alloca i64
  %slot_16 = alloca i64
  %slot_17 = alloca i64
  %slot_18 = alloca i64
  %slot_19 = alloca i64
  %slot_20 = alloca i64
  %slot_21 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t2726 = load i64, ptr @tbl.AstNodes.len
  store i64 %t2726, ptr %slot_2
  %t2727 = add i64 0, 2
  %t2728 = ptrtoint ptr @.str.361 to i64
  %t2729 = call i64 @s1_fn_expect(i64 %t2727, i64 %t2728)
  store i64 %t2729, ptr %slot_3
  %t2730 = add i64 0, 20
  %t2731 = ptrtoint ptr @.str.362 to i64
  %t2732 = call i64 @s1_fn_expect(i64 %t2730, i64 %t2731)
  store i64 %t2732, ptr %slot_4
  %t2733 = load i64, ptr %slot_0
  %t2734 = call i64 @s1_fn_parse_params(i64 %t2733)
  store i64 %t2734, ptr %slot_5
  %t2735 = load i64, ptr %slot_5
  %t2736 = call i64 @s1_fn_first_param(i64 %t2735)
  store i64 %t2736, ptr %slot_6
  %t2737 = call i64 @s1_fn_parse_result()
  store i64 %t2737, ptr %slot_7
  %t2738 = add i64 0, 0
  store i64 %t2738, ptr %slot_8
  %t2739 = add i64 0, 0
  store i64 %t2739, ptr %slot_9
  %t2740 = add i64 0, 0
  store i64 %t2740, ptr %slot_10
  %t2741 = add i64 0, 0
  store i64 %t2741, ptr %slot_11
  %t2742 = add i64 0, 0
  store i64 %t2742, ptr %slot_12
  %t2743 = add i64 0, 0
  store i64 %t2743, ptr %slot_13
  %t2744 = add i64 0, 0
  store i64 %t2744, ptr %slot_14
  br label %L497
L497:
  %t2745 = call i64 @s1_fn_peek_k()
  %t2746 = add i64 0, 13
  %t2747 = icmp uge i64 %t2745, %t2746
  %t2748 = zext i1 %t2747 to i64
  %t2749 = icmp ne i64 %t2748, 0
  br i1 %t2749, label %L500, label %L501
L500:
  %t2750 = call i64 @s1_fn_peek_k()
  %t2751 = add i64 0, 15
  %t2752 = icmp ule i64 %t2750, %t2751
  %t2753 = zext i1 %t2752 to i64
  br label %L501
L501:
  %t2754 = phi i64 [ %t2748, %L497 ], [ %t2753, %L500 ]
  %t2755 = icmp ne i64 %t2754, 0
  br i1 %t2755, label %L498, label %L499
L498:
  %t2756 = call i64 @s1_fn_bump()
  store i64 %t2756, ptr %slot_15
  %t2757 = load i64, ptr %slot_15
  %t2758 = call ptr @ax.cell(ptr @tbl.Tokens.col0, ptr @tbl.Tokens.len, i64 %t2757)
  %t2759 = load i64, ptr %t2758
  store i64 %t2759, ptr %slot_16
  %t2760 = load i64, ptr %slot_16
  %t2761 = add i64 0, 13
  %t2762 = icmp eq i64 %t2760, %t2761
  %t2763 = zext i1 %t2762 to i64
  %t2764 = icmp ne i64 %t2763, 0
  br i1 %t2764, label %L502, label %L503
L502:
  %t2765 = load i64, ptr %slot_12
  br label %L503
L503:
  %t2766 = phi i64 [ %t2763, %L498 ], [ %t2765, %L502 ]
  %t2767 = icmp ne i64 %t2766, 0
  br i1 %t2767, label %L505, label %L504
L504:
  %t2768 = load i64, ptr %slot_16
  %t2769 = add i64 0, 14
  %t2770 = icmp eq i64 %t2768, %t2769
  %t2771 = zext i1 %t2770 to i64
  %t2772 = icmp ne i64 %t2771, 0
  br i1 %t2772, label %L506, label %L507
L506:
  %t2773 = load i64, ptr %slot_13
  br label %L507
L507:
  %t2774 = phi i64 [ %t2771, %L504 ], [ %t2773, %L506 ]
  br label %L505
L505:
  %t2775 = phi i64 [ %t2766, %L503 ], [ %t2774, %L507 ]
  %t2776 = icmp ne i64 %t2775, 0
  br i1 %t2776, label %L509, label %L508
L508:
  %t2777 = load i64, ptr %slot_16
  %t2778 = add i64 0, 15
  %t2779 = icmp eq i64 %t2777, %t2778
  %t2780 = zext i1 %t2779 to i64
  %t2781 = icmp ne i64 %t2780, 0
  br i1 %t2781, label %L510, label %L511
L510:
  %t2782 = load i64, ptr %slot_14
  br label %L511
L511:
  %t2783 = phi i64 [ %t2780, %L508 ], [ %t2782, %L510 ]
  br label %L509
L509:
  %t2784 = phi i64 [ %t2775, %L505 ], [ %t2783, %L511 ]
  %t2785 = icmp ne i64 %t2784, 0
  br i1 %t2785, label %L512, label %L513
L512:
  %t2786 = load i64, ptr %slot_15
  %t2787 = ptrtoint ptr @.str.363 to i64
  %t2788 = ptrtoint ptr @.str.364 to i64
  %t2789 = call i64 @s1_fn_refuse_name(i64 %t2786, i64 %t2787, i64 %t2788)
  br label %L514
L513:
  br label %L514
L514:
  %t2790 = load i64, ptr %slot_16
  %t2791 = add i64 0, 13
  %t2792 = icmp eq i64 %t2790, %t2791
  %t2793 = zext i1 %t2792 to i64
  %t2794 = icmp ne i64 %t2793, 0
  br i1 %t2794, label %L515, label %L516
L515:
  %t2795 = add i64 0, 1
  store i64 %t2795, ptr %slot_12
  %t2796 = call i64 @s1_fn_parse_uses()
  store i64 %t2796, ptr %slot_8
  br label %L517
L516:
  %t2797 = load i64, ptr %slot_16
  %t2798 = add i64 0, 15
  %t2799 = icmp eq i64 %t2797, %t2798
  %t2800 = zext i1 %t2799 to i64
  %t2801 = icmp ne i64 %t2800, 0
  br i1 %t2801, label %L518, label %L519
L518:
  %t2802 = add i64 0, 47
  %t2803 = call i64 @s1_fn_eat(i64 %t2802)
  br label %L519
L519:
  %t2804 = phi i64 [ %t2800, %L516 ], [ %t2803, %L518 ]
  %t2805 = icmp ne i64 %t2804, 0
  br i1 %t2805, label %L520, label %L521
L520:
  %t2806 = add i64 0, 20
  %t2807 = ptrtoint ptr @.str.365 to i64
  %t2808 = call i64 @s1_fn_expect(i64 %t2806, i64 %t2807)
  store i64 %t2808, ptr %slot_11
  %t2809 = add i64 0, 47
  %t2810 = ptrtoint ptr @.str.366 to i64
  %t2811 = call i64 @s1_fn_expect(i64 %t2809, i64 %t2810)
  store i64 %t2811, ptr %slot_17
  br label %L522
L521:
  br label %L522
L522:
  %t2812 = add i64 0, 32
  %t2813 = ptrtoint ptr @.str.367 to i64
  %t2814 = call i64 @s1_fn_expect(i64 %t2812, i64 %t2813)
  store i64 %t2814, ptr %slot_18
  %t2815 = add i64 0, 33
  %t2816 = ptrtoint ptr @.str.368 to i64
  %t2817 = call i64 @s1_fn_parse_list(i64 %t2815, i64 %t2816)
  store i64 %t2817, ptr %slot_19
  %t2818 = load i64, ptr %slot_16
  %t2819 = add i64 0, 14
  %t2820 = icmp eq i64 %t2818, %t2819
  %t2821 = zext i1 %t2820 to i64
  %t2822 = icmp ne i64 %t2821, 0
  br i1 %t2822, label %L523, label %L524
L523:
  %t2823 = add i64 0, 1
  store i64 %t2823, ptr %slot_13
  %t2824 = load i64, ptr %slot_19
  store i64 %t2824, ptr %slot_9
  br label %L525
L524:
  %t2825 = add i64 0, 1
  store i64 %t2825, ptr %slot_14
  %t2826 = load i64, ptr %slot_19
  store i64 %t2826, ptr %slot_10
  br label %L525
L525:
  br label %L517
L517:
  br label %L497
L499:
  %t2827 = call i64 @s1_fn_parse_block()
  store i64 %t2827, ptr %slot_20
  %t2828 = load i64, ptr %slot_4
  %t2829 = load i64, ptr %slot_6
  %t2830 = load i64, ptr %slot_5
  %t2831 = load i64, ptr %slot_20
  %t2832 = load i64, ptr %slot_7
  %t2833 = load i64, ptr %slot_9
  %t2834 = load i64, ptr %slot_10
  %t2835 = load i64, ptr %slot_11
  %t2836 = load i64, ptr %slot_8
  %t2837 = load i64, ptr %slot_0
  %t2838 = load i64, ptr %slot_1
  %t2839 = add i64 0, 0
  %t2840 = load i64, ptr %slot_2
  %t2841 = load i64, ptr @tbl.AstNodes.len
  %t2842 = add i64 0, 0
  %t2843 = call i64 @tbl.Fns.insert(i64 %t2828, i64 %t2829, i64 %t2830, i64 %t2831, i64 %t2832, i64 %t2833, i64 %t2834, i64 %t2835, i64 %t2836, i64 %t2837, i64 %t2838, i64 %t2839, i64 %t2840, i64 %t2841, i64 %t2842)
  store i64 %t2843, ptr %slot_21
  ret i64 0
}

define i64 @s1_fn_parse_trait() {
L526:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %t2844 = call i64 @s1_fn_bump()
  store i64 %t2844, ptr %slot_0
  %t2845 = load i64, ptr @tbl.Traits.len
  store i64 %t2845, ptr %slot_1
  %t2846 = add i64 0, 20
  %t2847 = ptrtoint ptr @.str.369 to i64
  %t2848 = call i64 @s1_fn_expect(i64 %t2846, i64 %t2847)
  %t2849 = call i64 @tbl.Traits.insert(i64 %t2848)
  store i64 %t2849, ptr %slot_2
  %t2850 = add i64 0, 32
  %t2851 = ptrtoint ptr @.str.370 to i64
  %t2852 = call i64 @s1_fn_expect(i64 %t2850, i64 %t2851)
  store i64 %t2852, ptr %slot_3
  br label %L527
L527:
  %t2853 = call i64 @s1_fn_peek_k()
  %t2854 = add i64 0, 33
  %t2855 = icmp ne i64 %t2853, %t2854
  %t2856 = zext i1 %t2855 to i64
  %t2857 = icmp ne i64 %t2856, 0
  br i1 %t2857, label %L528, label %L529
L528:
  %t2858 = add i64 0, 2
  %t2859 = ptrtoint ptr @.str.371 to i64
  %t2860 = call i64 @s1_fn_expect(i64 %t2858, i64 %t2859)
  store i64 %t2860, ptr %slot_4
  %t2861 = add i64 0, 20
  %t2862 = ptrtoint ptr @.str.372 to i64
  %t2863 = call i64 @s1_fn_expect(i64 %t2861, i64 %t2862)
  store i64 %t2863, ptr %slot_5
  %t2864 = add i64 0, 0
  store i64 %t2864, ptr %slot_6
  br label %L530
L530:
  %t2865 = load i64, ptr %slot_6
  %t2866 = load i64, ptr @tbl.TraitFns.len
  %t2867 = icmp ult i64 %t2865, %t2866
  %t2868 = zext i1 %t2867 to i64
  %t2869 = icmp ne i64 %t2868, 0
  br i1 %t2869, label %L531, label %L532
L531:
  %t2870 = load i64, ptr %slot_6
  %t2871 = call ptr @ax.cell(ptr @tbl.TraitFns.col0, ptr @tbl.TraitFns.len, i64 %t2870)
  %t2872 = load i64, ptr %t2871
  %t2873 = load i64, ptr %slot_1
  %t2874 = icmp eq i64 %t2872, %t2873
  %t2875 = zext i1 %t2874 to i64
  %t2876 = icmp ne i64 %t2875, 0
  br i1 %t2876, label %L533, label %L534
L533:
  %t2877 = load i64, ptr %slot_6
  %t2878 = call ptr @ax.cell(ptr @tbl.TraitFns.col1, ptr @tbl.TraitFns.len, i64 %t2877)
  %t2879 = load i64, ptr %t2878
  %t2880 = load i64, ptr %slot_5
  %t2881 = call i64 @s1_fn_same_tok(i64 %t2879, i64 %t2880)
  br label %L534
L534:
  %t2882 = phi i64 [ %t2875, %L531 ], [ %t2881, %L533 ]
  %t2883 = icmp ne i64 %t2882, 0
  br i1 %t2883, label %L535, label %L536
L535:
  %t2884 = load i64, ptr %slot_5
  %t2885 = ptrtoint ptr @.str.373 to i64
  %t2886 = ptrtoint ptr @.str.374 to i64
  %t2887 = call i64 @s1_fn_refuse_name(i64 %t2884, i64 %t2885, i64 %t2886)
  br label %L537
L536:
  br label %L537
L537:
  %t2888 = load i64, ptr %slot_6
  %t2889 = add i64 0, 1
  %t2890 = call i64 @ax.add(i64 %t2888, i64 %t2889)
  store i64 %t2890, ptr %slot_6
  br label %L530
L532:
  %t2891 = add i64 0, 1
  %t2892 = call i64 @s1_fn_parse_params(i64 %t2891)
  store i64 %t2892, ptr %slot_7
  %t2893 = load i64, ptr %slot_7
  %t2894 = call i64 @s1_fn_first_param(i64 %t2893)
  store i64 %t2894, ptr %slot_8
  %t2895 = call i64 @s1_fn_parse_result()
  store i64 %t2895, ptr %slot_9
  %t2896 = add i64 0, 36
  %t2897 = ptrtoint ptr @.str.375 to i64
  %t2898 = call i64 @s1_fn_expect(i64 %t2896, i64 %t2897)
  store i64 %t2898, ptr %slot_10
  %t2899 = load i64, ptr %slot_1
  %t2900 = load i64, ptr %slot_5
  %t2901 = load i64, ptr %slot_8
  %t2902 = load i64, ptr %slot_7
  %t2903 = load i64, ptr %slot_9
  %t2904 = call i64 @tbl.TraitFns.insert(i64 %t2899, i64 %t2900, i64 %t2901, i64 %t2902, i64 %t2903)
  store i64 %t2904, ptr %slot_11
  br label %L527
L529:
  %t2905 = call i64 @s1_fn_bump()
  store i64 %t2905, ptr %slot_12
  ret i64 0
}

define i64 @s1_fn_parse_impl() {
L538:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %t2906 = call i64 @s1_fn_bump()
  store i64 %t2906, ptr %slot_0
  %t2907 = add i64 0, 20
  %t2908 = ptrtoint ptr @.str.376 to i64
  %t2909 = call i64 @s1_fn_expect(i64 %t2907, i64 %t2908)
  store i64 %t2909, ptr %slot_1
  %t2910 = add i64 0, 18
  %t2911 = ptrtoint ptr @.str.377 to i64
  %t2912 = call i64 @s1_fn_expect(i64 %t2910, i64 %t2911)
  store i64 %t2912, ptr %slot_2
  %t2913 = add i64 0, 1
  %t2914 = call i64 @s1_fn_parse_type(i64 %t2913)
  store i64 %t2914, ptr %slot_3
  %t2915 = load i64, ptr %slot_1
  %t2916 = load i64, ptr %slot_3
  %t2917 = call i64 @tbl.Impls.insert(i64 %t2915, i64 %t2916)
  store i64 %t2917, ptr %slot_4
  %t2918 = add i64 0, 31
  %t2919 = load i64, ptr %slot_1
  %t2920 = add i64 0, 0
  %t2921 = add i64 0, 0
  %t2922 = add i64 0, 0
  %t2923 = call i64 @s1_fn_new_node(i64 %t2918, i64 %t2919, i64 %t2920, i64 %t2921, i64 %t2922)
  store i64 %t2923, ptr %slot_5
  %t2924 = add i64 0, 32
  %t2925 = ptrtoint ptr @.str.378 to i64
  %t2926 = call i64 @s1_fn_expect(i64 %t2924, i64 %t2925)
  store i64 %t2926, ptr %slot_6
  br label %L539
L539:
  %t2927 = call i64 @s1_fn_peek_k()
  %t2928 = add i64 0, 33
  %t2929 = icmp ne i64 %t2927, %t2928
  %t2930 = zext i1 %t2929 to i64
  %t2931 = icmp ne i64 %t2930, 0
  br i1 %t2931, label %L540, label %L541
L540:
  %t2932 = load i64, ptr %slot_3
  %t2933 = load i64, ptr @tbl.Impls.len
  %t2934 = call i64 @s1_fn_parse_fn(i64 %t2932, i64 %t2933)
  br label %L539
L541:
  %t2935 = call i64 @s1_fn_bump()
  store i64 %t2935, ptr %slot_7
  ret i64 0
}

define i64 @s1_fn_parse_module_head() {
L542:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %t2936 = call i64 @s1_fn_bump()
  store i64 %t2936, ptr %slot_0
  %t2937 = add i64 0, 0
  store i64 %t2937, ptr %slot_1
  br label %L543
L543:
  %t2938 = load i64, ptr %slot_1
  %t2939 = load i64, ptr @tbl.LoadedMods.len
  %t2940 = icmp ult i64 %t2938, %t2939
  %t2941 = zext i1 %t2940 to i64
  %t2942 = icmp ne i64 %t2941, 0
  br i1 %t2942, label %L546, label %L547
L546:
  %t2943 = load i64, ptr %slot_1
  %t2944 = call ptr @ax.cell(ptr @tbl.LoadedMods.col3, ptr @tbl.LoadedMods.len, i64 %t2943)
  %t2945 = load i64, ptr %t2944
  %t2946 = load i64, ptr %slot_0
  %t2947 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t2946)
  %t2948 = load i64, ptr %t2947
  %t2949 = icmp ne i64 %t2945, %t2948
  %t2950 = zext i1 %t2949 to i64
  br label %L547
L547:
  %t2951 = phi i64 [ %t2941, %L543 ], [ %t2950, %L546 ]
  %t2952 = icmp ne i64 %t2951, 0
  br i1 %t2952, label %L544, label %L545
L544:
  %t2953 = load i64, ptr %slot_1
  %t2954 = add i64 0, 1
  %t2955 = call i64 @ax.add(i64 %t2953, i64 %t2954)
  store i64 %t2955, ptr %slot_1
  br label %L543
L545:
  %t2956 = load i64, ptr %slot_1
  %t2957 = load i64, ptr @tbl.LoadedMods.len
  %t2958 = icmp eq i64 %t2956, %t2957
  %t2959 = zext i1 %t2958 to i64
  %t2960 = icmp ne i64 %t2959, 0
  br i1 %t2960, label %L548, label %L549
L548:
  %t2961 = load i64, ptr %slot_0
  %t2962 = ptrtoint ptr @.str.379 to i64
  %t2963 = call i64 @s1_fn_refuse(i64 %t2961, i64 %t2962)
  br label %L550
L549:
  br label %L550
L550:
  %t2964 = add i64 0, 20
  %t2965 = ptrtoint ptr @.str.380 to i64
  %t2966 = call i64 @s1_fn_expect(i64 %t2964, i64 %t2965)
  store i64 %t2966, ptr %slot_2
  %t2967 = add i64 0, 36
  %t2968 = call i64 @s1_fn_eat(i64 %t2967)
  store i64 %t2968, ptr %slot_3
  br label %L551
L551:
  %t2969 = add i64 0, 11
  %t2970 = call i64 @s1_fn_eat(i64 %t2969)
  %t2971 = icmp ne i64 %t2970, 0
  br i1 %t2971, label %L552, label %L553
L552:
  %t2972 = add i64 0, 20
  %t2973 = ptrtoint ptr @.str.381 to i64
  %t2974 = call i64 @s1_fn_expect(i64 %t2972, i64 %t2973)
  store i64 %t2974, ptr %slot_4
  %t2975 = add i64 0, 36
  %t2976 = call i64 @s1_fn_eat(i64 %t2975)
  store i64 %t2976, ptr %slot_5
  br label %L551
L553:
  ret i64 0
}

define i64 @s1_fn_parse_all() {
L554:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 0, ptr @tbl.AstNodes.len
  store i64 0, ptr @tbl.ListItems.len
  store i64 0, ptr @tbl.Params.len
  store i64 0, ptr @tbl.Fns.len
  store i64 0, ptr @tbl.Tables.len
  store i64 0, ptr @tbl.Traits.len
  store i64 0, ptr @tbl.TraitFns.len
  store i64 0, ptr @tbl.Impls.len
  %t2977 = add i64 0, 0
  %t2978 = add i64 0, 0
  %t2979 = add i64 0, 0
  %t2980 = add i64 0, 0
  %t2981 = add i64 0, 0
  %t2982 = call i64 @s1_fn_new_node(i64 %t2977, i64 %t2978, i64 %t2979, i64 %t2980, i64 %t2981)
  store i64 %t2982, ptr %slot_0
  %t2983 = add i64 0, 0
  %t2984 = add i64 0, 0
  %t2985 = call i64 @tbl.ListItems.insert(i64 %t2983, i64 %t2984)
  store i64 %t2985, ptr %slot_1
  %t2986 = add i64 0, 0
  %t2987 = add i64 0, 0
  %t2988 = add i64 0, 0
  %t2989 = call i64 @tbl.Params.insert(i64 %t2986, i64 %t2987, i64 %t2988)
  store i64 %t2989, ptr %slot_2
  br label %L555
L555:
  %t2990 = call i64 @s1_fn_peek_k()
  %t2991 = add i64 0, 99
  %t2992 = icmp ne i64 %t2990, %t2991
  %t2993 = zext i1 %t2992 to i64
  %t2994 = icmp ne i64 %t2993, 0
  br i1 %t2994, label %L556, label %L557
L556:
  %t2995 = call i64 @s1_fn_peek_k()
  store i64 %t2995, ptr %slot_3
  %t2996 = load i64, ptr %slot_3
  %t2997 = add i64 0, 1
  %t2998 = icmp eq i64 %t2996, %t2997
  %t2999 = zext i1 %t2998 to i64
  %t3000 = icmp ne i64 %t2999, 0
  br i1 %t3000, label %L558, label %L559
L558:
  %t3001 = call i64 @s1_fn_parse_module_head()
  br label %L560
L559:
  %t3002 = load i64, ptr %slot_3
  %t3003 = add i64 0, 2
  %t3004 = icmp eq i64 %t3002, %t3003
  %t3005 = zext i1 %t3004 to i64
  %t3006 = icmp ne i64 %t3005, 0
  br i1 %t3006, label %L561, label %L562
L561:
  %t3007 = add i64 0, 0
  %t3008 = add i64 0, 0
  %t3009 = call i64 @s1_fn_parse_fn(i64 %t3007, i64 %t3008)
  br label %L563
L562:
  %t3010 = load i64, ptr %slot_3
  %t3011 = add i64 0, 12
  %t3012 = icmp eq i64 %t3010, %t3011
  %t3013 = zext i1 %t3012 to i64
  %t3014 = icmp ne i64 %t3013, 0
  br i1 %t3014, label %L564, label %L565
L564:
  %t3015 = call i64 @s1_fn_parse_table()
  br label %L566
L565:
  %t3016 = load i64, ptr %slot_3
  %t3017 = add i64 0, 16
  %t3018 = icmp eq i64 %t3016, %t3017
  %t3019 = zext i1 %t3018 to i64
  %t3020 = icmp ne i64 %t3019, 0
  br i1 %t3020, label %L567, label %L568
L567:
  %t3021 = call i64 @s1_fn_parse_trait()
  br label %L569
L568:
  %t3022 = load i64, ptr %slot_3
  %t3023 = add i64 0, 17
  %t3024 = icmp eq i64 %t3022, %t3023
  %t3025 = zext i1 %t3024 to i64
  %t3026 = icmp ne i64 %t3025, 0
  br i1 %t3026, label %L570, label %L571
L570:
  %t3027 = call i64 @s1_fn_parse_impl()
  br label %L572
L571:
  %t3028 = load i64, ptr %slot_3
  %t3029 = add i64 0, 11
  %t3030 = icmp eq i64 %t3028, %t3029
  %t3031 = zext i1 %t3030 to i64
  %t3032 = icmp ne i64 %t3031, 0
  br i1 %t3032, label %L573, label %L574
L573:
  %t3033 = add i64 0, 0
  %t3034 = call ptr @ax.cell(ptr @tbl.State.col2, ptr @tbl.State.len, i64 %t3033)
  %t3035 = load i64, ptr %t3034
  %t3036 = ptrtoint ptr @.str.382 to i64
  %t3037 = call i64 @s1_fn_refuse(i64 %t3035, i64 %t3036)
  br label %L575
L574:
  %t3038 = ptrtoint ptr @.str.383 to i64
  %t3039 = call i64 @s1_fn_refuse_expected(i64 %t3038)
  br label %L575
L575:
  br label %L572
L572:
  br label %L569
L569:
  br label %L566
L566:
  br label %L563
L563:
  br label %L560
L560:
  br label %L555
L557:
  ret i64 0
}

define i64 @s1_fn_sym_lookup(i64 %arg_0) {
L576:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3040 = load i64, ptr @tbl.SymTab.len
  store i64 %t3040, ptr %slot_1
  br label %L577
L577:
  %t3041 = load i64, ptr %slot_1
  %t3042 = add i64 0, 0
  %t3043 = call ptr @ax.cell(ptr @tbl.State.col6, ptr @tbl.State.len, i64 %t3042)
  %t3044 = load i64, ptr %t3043
  %t3045 = icmp ugt i64 %t3041, %t3044
  %t3046 = zext i1 %t3045 to i64
  %t3047 = icmp ne i64 %t3046, 0
  br i1 %t3047, label %L578, label %L579
L578:
  %t3048 = load i64, ptr %slot_1
  %t3049 = add i64 0, 1
  %t3050 = call i64 @ax.sub(i64 %t3048, i64 %t3049)
  store i64 %t3050, ptr %slot_1
  %t3051 = load i64, ptr %slot_1
  %t3052 = call ptr @ax.cell(ptr @tbl.SymTab.col3, ptr @tbl.SymTab.len, i64 %t3051)
  %t3053 = load i64, ptr %t3052
  %t3054 = add i64 0, 1
  %t3055 = icmp eq i64 %t3053, %t3054
  %t3056 = zext i1 %t3055 to i64
  %t3057 = icmp ne i64 %t3056, 0
  br i1 %t3057, label %L580, label %L581
L580:
  %t3058 = load i64, ptr %slot_0
  %t3059 = load i64, ptr %slot_1
  %t3060 = call ptr @ax.cell(ptr @tbl.SymTab.col0, ptr @tbl.SymTab.len, i64 %t3059)
  %t3061 = load i64, ptr %t3060
  %t3062 = call i64 @s1_fn_same_tok(i64 %t3058, i64 %t3061)
  br label %L581
L581:
  %t3063 = phi i64 [ %t3056, %L578 ], [ %t3062, %L580 ]
  %t3064 = icmp ne i64 %t3063, 0
  br i1 %t3064, label %L582, label %L583
L582:
  %t3065 = load i64, ptr %slot_1
  %t3066 = add i64 0, 1
  %t3067 = call i64 @ax.add(i64 %t3065, i64 %t3066)
  ret i64 %t3067
L583:
  br label %L584
L584:
  br label %L577
L579:
  %t3068 = add i64 0, 0
  ret i64 %t3068
}

define i64 @s1_fn_fn_lookup(i64 %arg_0) {
L585:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3069 = add i64 0, 0
  store i64 %t3069, ptr %slot_1
  br label %L586
L586:
  %t3070 = load i64, ptr %slot_1
  %t3071 = load i64, ptr @tbl.Fns.len
  %t3072 = icmp ult i64 %t3070, %t3071
  %t3073 = zext i1 %t3072 to i64
  %t3074 = icmp ne i64 %t3073, 0
  br i1 %t3074, label %L587, label %L588
L587:
  %t3075 = load i64, ptr %slot_1
  %t3076 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t3075)
  %t3077 = load i64, ptr %t3076
  %t3078 = add i64 0, 0
  %t3079 = icmp eq i64 %t3077, %t3078
  %t3080 = zext i1 %t3079 to i64
  %t3081 = icmp ne i64 %t3080, 0
  br i1 %t3081, label %L589, label %L590
L589:
  %t3082 = load i64, ptr %slot_0
  %t3083 = load i64, ptr %slot_1
  %t3084 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t3083)
  %t3085 = load i64, ptr %t3084
  %t3086 = call i64 @s1_fn_same_tok(i64 %t3082, i64 %t3085)
  br label %L590
L590:
  %t3087 = phi i64 [ %t3080, %L587 ], [ %t3086, %L589 ]
  %t3088 = icmp ne i64 %t3087, 0
  br i1 %t3088, label %L591, label %L592
L591:
  %t3089 = load i64, ptr %slot_1
  %t3090 = add i64 0, 1
  %t3091 = call i64 @ax.add(i64 %t3089, i64 %t3090)
  ret i64 %t3091
L592:
  br label %L593
L593:
  %t3092 = load i64, ptr %slot_1
  %t3093 = add i64 0, 1
  %t3094 = call i64 @ax.add(i64 %t3092, i64 %t3093)
  store i64 %t3094, ptr %slot_1
  br label %L586
L588:
  %t3095 = add i64 0, 0
  ret i64 %t3095
}

define i64 @s1_fn_method_lookup(i64 %arg_0, i64 %arg_1) {
L594:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3096 = add i64 0, 0
  store i64 %t3096, ptr %slot_2
  br label %L595
L595:
  %t3097 = load i64, ptr %slot_2
  %t3098 = load i64, ptr @tbl.Fns.len
  %t3099 = icmp ult i64 %t3097, %t3098
  %t3100 = zext i1 %t3099 to i64
  %t3101 = icmp ne i64 %t3100, 0
  br i1 %t3101, label %L596, label %L597
L596:
  %t3102 = load i64, ptr %slot_2
  %t3103 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t3102)
  %t3104 = load i64, ptr %t3103
  %t3105 = load i64, ptr %slot_0
  %t3106 = icmp eq i64 %t3104, %t3105
  %t3107 = zext i1 %t3106 to i64
  %t3108 = icmp ne i64 %t3107, 0
  br i1 %t3108, label %L598, label %L599
L598:
  %t3109 = load i64, ptr %slot_1
  %t3110 = load i64, ptr %slot_2
  %t3111 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t3110)
  %t3112 = load i64, ptr %t3111
  %t3113 = call i64 @s1_fn_same_tok(i64 %t3109, i64 %t3112)
  br label %L599
L599:
  %t3114 = phi i64 [ %t3107, %L596 ], [ %t3113, %L598 ]
  %t3115 = icmp ne i64 %t3114, 0
  br i1 %t3115, label %L600, label %L601
L600:
  %t3116 = load i64, ptr %slot_2
  %t3117 = add i64 0, 1
  %t3118 = call i64 @ax.add(i64 %t3116, i64 %t3117)
  ret i64 %t3118
L601:
  br label %L602
L602:
  %t3119 = load i64, ptr %slot_2
  %t3120 = add i64 0, 1
  %t3121 = call i64 @ax.add(i64 %t3119, i64 %t3120)
  store i64 %t3121, ptr %slot_2
  br label %L595
L597:
  %t3122 = add i64 0, 0
  ret i64 %t3122
}

define i64 @s1_fn_table_lookup(i64 %arg_0) {
L603:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3123 = add i64 0, 0
  store i64 %t3123, ptr %slot_1
  br label %L604
L604:
  %t3124 = load i64, ptr %slot_1
  %t3125 = load i64, ptr @tbl.Tables.len
  %t3126 = icmp ult i64 %t3124, %t3125
  %t3127 = zext i1 %t3126 to i64
  %t3128 = icmp ne i64 %t3127, 0
  br i1 %t3128, label %L605, label %L606
L605:
  %t3129 = load i64, ptr %slot_0
  %t3130 = load i64, ptr %slot_1
  %t3131 = call ptr @ax.cell(ptr @tbl.Tables.col0, ptr @tbl.Tables.len, i64 %t3130)
  %t3132 = load i64, ptr %t3131
  %t3133 = call i64 @s1_fn_same_tok(i64 %t3129, i64 %t3132)
  %t3134 = icmp ne i64 %t3133, 0
  br i1 %t3134, label %L607, label %L608
L607:
  %t3135 = load i64, ptr %slot_1
  %t3136 = add i64 0, 1
  %t3137 = call i64 @ax.add(i64 %t3135, i64 %t3136)
  ret i64 %t3137
L608:
  br label %L609
L609:
  %t3138 = load i64, ptr %slot_1
  %t3139 = add i64 0, 1
  %t3140 = call i64 @ax.add(i64 %t3138, i64 %t3139)
  store i64 %t3140, ptr %slot_1
  br label %L604
L606:
  %t3141 = add i64 0, 0
  ret i64 %t3141
}

define i64 @s1_fn_trait_lookup(i64 %arg_0) {
L610:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3142 = add i64 0, 0
  store i64 %t3142, ptr %slot_1
  br label %L611
L611:
  %t3143 = load i64, ptr %slot_1
  %t3144 = load i64, ptr @tbl.Traits.len
  %t3145 = icmp ult i64 %t3143, %t3144
  %t3146 = zext i1 %t3145 to i64
  %t3147 = icmp ne i64 %t3146, 0
  br i1 %t3147, label %L612, label %L613
L612:
  %t3148 = load i64, ptr %slot_0
  %t3149 = load i64, ptr %slot_1
  %t3150 = call ptr @ax.cell(ptr @tbl.Traits.col0, ptr @tbl.Traits.len, i64 %t3149)
  %t3151 = load i64, ptr %t3150
  %t3152 = call i64 @s1_fn_same_tok(i64 %t3148, i64 %t3151)
  %t3153 = icmp ne i64 %t3152, 0
  br i1 %t3153, label %L614, label %L615
L614:
  %t3154 = load i64, ptr %slot_1
  %t3155 = add i64 0, 1
  %t3156 = call i64 @ax.add(i64 %t3154, i64 %t3155)
  ret i64 %t3156
L615:
  br label %L616
L616:
  %t3157 = load i64, ptr %slot_1
  %t3158 = add i64 0, 1
  %t3159 = call i64 @ax.add(i64 %t3157, i64 %t3158)
  store i64 %t3159, ptr %slot_1
  br label %L611
L613:
  %t3160 = add i64 0, 0
  ret i64 %t3160
}

define i64 @s1_fn_is_builtin_name(i64 %arg_0) {
L617:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3161 = add i64 0, 0
  store i64 %t3161, ptr %slot_1
  br label %L618
L618:
  %t3162 = load i64, ptr %slot_1
  %t3163 = load i64, ptr @tbl.Methods.len
  %t3164 = icmp ult i64 %t3162, %t3163
  %t3165 = zext i1 %t3164 to i64
  %t3166 = icmp ne i64 %t3165, 0
  br i1 %t3166, label %L619, label %L620
L619:
  %t3167 = load i64, ptr %slot_0
  %t3168 = load i64, ptr %slot_1
  %t3169 = call ptr @ax.cell(ptr @tbl.Methods.col0, ptr @tbl.Methods.len, i64 %t3168)
  %t3170 = load i64, ptr %t3169
  %t3171 = call i64 @s1_fn_tok_is(i64 %t3167, i64 %t3170)
  %t3172 = icmp ne i64 %t3171, 0
  br i1 %t3172, label %L621, label %L622
L621:
  %t3173 = add i64 0, 1
  ret i64 %t3173
L622:
  br label %L623
L623:
  %t3174 = load i64, ptr %slot_1
  %t3175 = add i64 0, 1
  %t3176 = call i64 @ax.add(i64 %t3174, i64 %t3175)
  store i64 %t3176, ptr %slot_1
  br label %L618
L620:
  %t3177 = load i64, ptr %slot_0
  %t3178 = ptrtoint ptr @.str.384 to i64
  %t3179 = call i64 @s1_fn_tok_is(i64 %t3177, i64 %t3178)
  %t3180 = icmp ne i64 %t3179, 0
  br i1 %t3180, label %L625, label %L624
L624:
  %t3181 = load i64, ptr %slot_0
  %t3182 = call i64 @s1_fn_type_code(i64 %t3181)
  %t3183 = add i64 0, 0
  %t3184 = icmp ne i64 %t3182, %t3183
  %t3185 = zext i1 %t3184 to i64
  br label %L625
L625:
  %t3186 = phi i64 [ %t3179, %L620 ], [ %t3185, %L624 ]
  ret i64 %t3186
}

define i64 @s1_fn_check_new_name(i64 %arg_0) {
L626:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3187 = load i64, ptr %slot_0
  %t3188 = call i64 @s1_fn_is_builtin_name(i64 %t3187)
  %t3189 = icmp ne i64 %t3188, 0
  br i1 %t3189, label %L627, label %L628
L627:
  %t3190 = load i64, ptr %slot_0
  %t3191 = ptrtoint ptr @.str.385 to i64
  %t3192 = ptrtoint ptr @.str.386 to i64
  %t3193 = call i64 @s1_fn_refuse_name(i64 %t3190, i64 %t3191, i64 %t3192)
  br label %L629
L628:
  br label %L629
L629:
  %t3194 = load i64, ptr %slot_0
  %t3195 = call i64 @s1_fn_table_lookup(i64 %t3194)
  store i64 %t3195, ptr %slot_1
  %t3196 = load i64, ptr %slot_1
  %t3197 = add i64 0, 0
  %t3198 = icmp ne i64 %t3196, %t3197
  %t3199 = zext i1 %t3198 to i64
  %t3200 = icmp ne i64 %t3199, 0
  br i1 %t3200, label %L630, label %L631
L630:
  %t3201 = load i64, ptr %slot_1
  %t3202 = add i64 0, 1
  %t3203 = call i64 @ax.sub(i64 %t3201, i64 %t3202)
  %t3204 = call ptr @ax.cell(ptr @tbl.Tables.col0, ptr @tbl.Tables.len, i64 %t3203)
  %t3205 = load i64, ptr %t3204
  %t3206 = load i64, ptr %slot_0
  %t3207 = icmp ne i64 %t3205, %t3206
  %t3208 = zext i1 %t3207 to i64
  br label %L631
L631:
  %t3209 = phi i64 [ %t3199, %L629 ], [ %t3208, %L630 ]
  %t3210 = icmp ne i64 %t3209, 0
  br i1 %t3210, label %L632, label %L633
L632:
  %t3211 = load i64, ptr %slot_0
  %t3212 = ptrtoint ptr @.str.387 to i64
  %t3213 = ptrtoint ptr @.str.388 to i64
  %t3214 = call i64 @s1_fn_refuse_name(i64 %t3211, i64 %t3212, i64 %t3213)
  br label %L634
L633:
  br label %L634
L634:
  ret i64 0
}

define i64 @s1_fn_check_type(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L635:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t3215 = load i64, ptr %slot_1
  %t3216 = load i64, ptr %slot_2
  %t3217 = icmp ne i64 %t3215, %t3216
  %t3218 = zext i1 %t3217 to i64
  %t3219 = icmp ne i64 %t3218, 0
  br i1 %t3219, label %L636, label %L637
L636:
  call void @axiom_out_reset()
  %t3220 = ptrtoint ptr @.str.389 to i64
  %t3221 = inttoptr i64 %t3220 to ptr
  call void @axiom_out_str(ptr %t3221)
  %t3222 = load i64, ptr %slot_2
  %t3223 = call i64 @s1_fn_type_name(i64 %t3222)
  %t3224 = inttoptr i64 %t3223 to ptr
  call void @axiom_out_str(ptr %t3224)
  %t3225 = ptrtoint ptr @.str.390 to i64
  %t3226 = inttoptr i64 %t3225 to ptr
  call void @axiom_out_str(ptr %t3226)
  %t3227 = load i64, ptr %slot_1
  %t3228 = call i64 @s1_fn_type_name(i64 %t3227)
  %t3229 = inttoptr i64 %t3228 to ptr
  call void @axiom_out_str(ptr %t3229)
  %t3230 = load i64, ptr %slot_0
  %t3231 = call ptr @axiom_out_snapshot()
  %t3232 = ptrtoint ptr %t3231 to i64
  %t3233 = call i64 @s1_fn_refuse(i64 %t3230, i64 %t3232)
  br label %L638
L637:
  br label %L638
L638:
  ret i64 0
}

define i64 @s1_fn_check_expr_type(i64 %arg_0, i64 %arg_1) {
L639:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3234 = load i64, ptr %slot_0
  %t3235 = call i64 @s1_fn_check_expr(i64 %t3234)
  store i64 %t3235, ptr %slot_2
  %t3236 = load i64, ptr %slot_0
  %t3237 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3236)
  %t3238 = load i64, ptr %t3237
  %t3239 = load i64, ptr %slot_2
  %t3240 = load i64, ptr %slot_1
  %t3241 = call i64 @s1_fn_check_type(i64 %t3238, i64 %t3239, i64 %t3240)
  ret i64 0
}

define i64 @s1_fn_check_effect(i64 %arg_0, i64 %arg_1) {
L640:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3242 = add i64 0, 0
  %t3243 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t3242)
  %t3244 = load i64, ptr %t3243
  %t3245 = call ptr @ax.cell(ptr @tbl.Fns.col8, ptr @tbl.Fns.len, i64 %t3244)
  %t3246 = load i64, ptr %t3245
  store i64 %t3246, ptr %slot_2
  br label %L641
L641:
  %t3247 = load i64, ptr %slot_2
  %t3248 = add i64 0, 0
  %t3249 = icmp ne i64 %t3247, %t3248
  %t3250 = zext i1 %t3249 to i64
  %t3251 = icmp ne i64 %t3250, 0
  br i1 %t3251, label %L642, label %L643
L642:
  %t3252 = load i64, ptr %slot_2
  %t3253 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3252)
  %t3254 = load i64, ptr %t3253
  %t3255 = load i64, ptr %slot_1
  %t3256 = call i64 @s1_fn_tok_is(i64 %t3254, i64 %t3255)
  %t3257 = icmp ne i64 %t3256, 0
  br i1 %t3257, label %L644, label %L645
L644:
  ret i64 0
L645:
  br label %L646
L646:
  %t3258 = load i64, ptr %slot_2
  %t3259 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3258)
  %t3260 = load i64, ptr %t3259
  store i64 %t3260, ptr %slot_2
  br label %L641
L643:
  %t3261 = load i64, ptr %slot_0
  %t3262 = ptrtoint ptr @.str.391 to i64
  %t3263 = ptrtoint ptr @.str.392 to i64
  %t3264 = call i64 @s1_fn_refuse_name(i64 %t3261, i64 %t3262, i64 %t3263)
  ret i64 0
}

define i64 @s1_fn_check_effect_name(i64 %arg_0, i64 %arg_1) {
L647:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3265 = add i64 0, 0
  %t3266 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t3265)
  %t3267 = load i64, ptr %t3266
  %t3268 = add i64 0, 0
  %t3269 = icmp ugt i64 %t3267, %t3268
  %t3270 = zext i1 %t3269 to i64
  %t3271 = icmp ne i64 %t3270, 0
  br i1 %t3271, label %L648, label %L649
L648:
  %t3272 = load i64, ptr %slot_1
  %t3273 = call i64 @s1_fn_table_lookup(i64 %t3272)
  %t3274 = add i64 0, 0
  %t3275 = icmp ne i64 %t3273, %t3274
  %t3276 = zext i1 %t3275 to i64
  br label %L649
L649:
  %t3277 = phi i64 [ %t3270, %L647 ], [ %t3276, %L648 ]
  %t3278 = icmp ne i64 %t3277, 0
  br i1 %t3278, label %L650, label %L651
L650:
  %t3279 = load i64, ptr %slot_0
  %t3280 = ptrtoint ptr @.str.393 to i64
  %t3281 = ptrtoint ptr @.str.394 to i64
  %t3282 = call i64 @s1_fn_refuse_name(i64 %t3279, i64 %t3280, i64 %t3281)
  br label %L652
L651:
  br label %L652
L652:
  %t3283 = add i64 0, 0
  %t3284 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t3283)
  %t3285 = load i64, ptr %t3284
  %t3286 = call ptr @ax.cell(ptr @tbl.Fns.col8, ptr @tbl.Fns.len, i64 %t3285)
  %t3287 = load i64, ptr %t3286
  store i64 %t3287, ptr %slot_2
  br label %L653
L653:
  %t3288 = load i64, ptr %slot_2
  %t3289 = add i64 0, 0
  %t3290 = icmp ne i64 %t3288, %t3289
  %t3291 = zext i1 %t3290 to i64
  %t3292 = icmp ne i64 %t3291, 0
  br i1 %t3292, label %L654, label %L655
L654:
  %t3293 = load i64, ptr %slot_2
  %t3294 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3293)
  %t3295 = load i64, ptr %t3294
  %t3296 = load i64, ptr %slot_1
  %t3297 = call i64 @s1_fn_same_tok(i64 %t3295, i64 %t3296)
  %t3298 = icmp ne i64 %t3297, 0
  br i1 %t3298, label %L656, label %L657
L656:
  ret i64 0
L657:
  br label %L658
L658:
  %t3299 = load i64, ptr %slot_2
  %t3300 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3299)
  %t3301 = load i64, ptr %t3300
  store i64 %t3301, ptr %slot_2
  br label %L653
L655:
  %t3302 = load i64, ptr %slot_0
  %t3303 = ptrtoint ptr @.str.395 to i64
  %t3304 = ptrtoint ptr @.str.396 to i64
  %t3305 = call i64 @s1_fn_refuse_name(i64 %t3302, i64 %t3303, i64 %t3304)
  ret i64 0
}

define i64 @s1_fn_check_args(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3, i64 %arg_4) {
L659:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  store i64 %arg_4, ptr %slot_4
  %t3306 = load i64, ptr %slot_2
  %t3307 = load i64, ptr %slot_4
  %t3308 = icmp ne i64 %t3306, %t3307
  %t3309 = zext i1 %t3308 to i64
  %t3310 = icmp ne i64 %t3309, 0
  br i1 %t3310, label %L660, label %L661
L660:
  %t3311 = load i64, ptr %slot_0
  %t3312 = ptrtoint ptr @.str.397 to i64
  %t3313 = ptrtoint ptr @.str.398 to i64
  %t3314 = call i64 @s1_fn_refuse_name(i64 %t3311, i64 %t3312, i64 %t3313)
  br label %L662
L661:
  br label %L662
L662:
  %t3315 = load i64, ptr %slot_1
  store i64 %t3315, ptr %slot_5
  %t3316 = load i64, ptr %slot_3
  store i64 %t3316, ptr %slot_6
  br label %L663
L663:
  %t3317 = load i64, ptr %slot_5
  %t3318 = add i64 0, 0
  %t3319 = icmp ne i64 %t3317, %t3318
  %t3320 = zext i1 %t3319 to i64
  %t3321 = icmp ne i64 %t3320, 0
  br i1 %t3321, label %L664, label %L665
L664:
  %t3322 = load i64, ptr %slot_5
  %t3323 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3322)
  %t3324 = load i64, ptr %t3323
  %t3325 = load i64, ptr %slot_6
  %t3326 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t3325)
  %t3327 = load i64, ptr %t3326
  %t3328 = call i64 @s1_fn_check_expr_type(i64 %t3324, i64 %t3327)
  %t3329 = load i64, ptr %slot_5
  %t3330 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3329)
  %t3331 = load i64, ptr %t3330
  store i64 %t3331, ptr %slot_5
  %t3332 = load i64, ptr %slot_6
  %t3333 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t3332)
  %t3334 = load i64, ptr %t3333
  store i64 %t3334, ptr %slot_6
  br label %L663
L665:
  ret i64 0
}

define i64 @s1_fn_check_call(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3, i64 %arg_4, i64 %arg_5, i64 %arg_6) {
L666:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  store i64 %arg_4, ptr %slot_4
  store i64 %arg_5, ptr %slot_5
  store i64 %arg_6, ptr %slot_6
  %t3335 = load i64, ptr %slot_1
  %t3336 = load i64, ptr %slot_3
  %t3337 = load i64, ptr %slot_4
  %t3338 = load i64, ptr %slot_5
  %t3339 = load i64, ptr %slot_6
  %t3340 = call i64 @s1_fn_check_args(i64 %t3335, i64 %t3336, i64 %t3337, i64 %t3338, i64 %t3339)
  %t3341 = load i64, ptr %slot_2
  %t3342 = call ptr @ax.cell(ptr @tbl.Fns.col8, ptr @tbl.Fns.len, i64 %t3341)
  %t3343 = load i64, ptr %t3342
  store i64 %t3343, ptr %slot_7
  br label %L667
L667:
  %t3344 = load i64, ptr %slot_7
  %t3345 = add i64 0, 0
  %t3346 = icmp ne i64 %t3344, %t3345
  %t3347 = zext i1 %t3346 to i64
  %t3348 = icmp ne i64 %t3347, 0
  br i1 %t3348, label %L668, label %L669
L668:
  %t3349 = load i64, ptr %slot_1
  %t3350 = load i64, ptr %slot_7
  %t3351 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3350)
  %t3352 = load i64, ptr %t3351
  %t3353 = call i64 @s1_fn_check_effect_name(i64 %t3349, i64 %t3352)
  %t3354 = load i64, ptr %slot_7
  %t3355 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3354)
  %t3356 = load i64, ptr %t3355
  store i64 %t3356, ptr %slot_7
  br label %L667
L669:
  %t3357 = load i64, ptr %slot_0
  %t3358 = load i64, ptr %slot_2
  %t3359 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t3357)
  store i64 %t3358, ptr %t3359
  %t3360 = load i64, ptr %slot_2
  %t3361 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t3360)
  %t3362 = load i64, ptr %t3361
  ret i64 %t3362
}

define i64 @s1_fn_check_builtin(i64 %arg_0, i64 %arg_1) {
L670:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3363 = load i64, ptr %slot_0
  %t3364 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3363)
  %t3365 = load i64, ptr %t3364
  store i64 %t3365, ptr %slot_2
  %t3366 = load i64, ptr %slot_1
  %t3367 = call ptr @ax.cell(ptr @tbl.Methods.col2, ptr @tbl.Methods.len, i64 %t3366)
  %t3368 = load i64, ptr %t3367
  store i64 %t3368, ptr %slot_3
  %t3369 = load i64, ptr %slot_0
  %t3370 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t3369)
  %t3371 = load i64, ptr %t3370
  %t3372 = load i64, ptr %slot_3
  %t3373 = inttoptr i64 %t3372 to ptr
  %t3374 = call i64 @axiom_str_len(ptr %t3373)
  %t3375 = icmp ne i64 %t3371, %t3374
  %t3376 = zext i1 %t3375 to i64
  %t3377 = icmp ne i64 %t3376, 0
  br i1 %t3377, label %L671, label %L672
L671:
  %t3378 = load i64, ptr %slot_2
  %t3379 = ptrtoint ptr @.str.399 to i64
  %t3380 = ptrtoint ptr @.str.400 to i64
  %t3381 = call i64 @s1_fn_refuse_name(i64 %t3378, i64 %t3379, i64 %t3380)
  br label %L673
L672:
  br label %L673
L673:
  %t3382 = load i64, ptr %slot_0
  %t3383 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3382)
  %t3384 = load i64, ptr %t3383
  store i64 %t3384, ptr %slot_4
  %t3385 = add i64 0, 0
  store i64 %t3385, ptr %slot_5
  br label %L674
L674:
  %t3386 = load i64, ptr %slot_4
  %t3387 = add i64 0, 0
  %t3388 = icmp ne i64 %t3386, %t3387
  %t3389 = zext i1 %t3388 to i64
  %t3390 = icmp ne i64 %t3389, 0
  br i1 %t3390, label %L675, label %L676
L675:
  %t3391 = load i64, ptr %slot_3
  %t3392 = load i64, ptr %slot_5
  %t3393 = inttoptr i64 %t3391 to ptr
  %t3394 = call i64 @axiom_str_byte_at(ptr %t3393, i64 %t3392)
  %t3395 = add i64 0, 115
  %t3396 = icmp eq i64 %t3394, %t3395
  %t3397 = zext i1 %t3396 to i64
  %t3398 = icmp ne i64 %t3397, 0
  br i1 %t3398, label %L677, label %L678
L677:
  %t3399 = load i64, ptr %slot_4
  %t3400 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3399)
  %t3401 = load i64, ptr %t3400
  %t3402 = add i64 0, 4
  %t3403 = call i64 @s1_fn_check_expr_type(i64 %t3401, i64 %t3402)
  br label %L679
L678:
  %t3404 = load i64, ptr %slot_4
  %t3405 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3404)
  %t3406 = load i64, ptr %t3405
  %t3407 = add i64 0, 2
  %t3408 = call i64 @s1_fn_check_expr_type(i64 %t3406, i64 %t3407)
  br label %L679
L679:
  %t3409 = load i64, ptr %slot_4
  %t3410 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3409)
  %t3411 = load i64, ptr %t3410
  store i64 %t3411, ptr %slot_4
  %t3412 = load i64, ptr %slot_5
  %t3413 = add i64 0, 1
  %t3414 = call i64 @ax.add(i64 %t3412, i64 %t3413)
  store i64 %t3414, ptr %slot_5
  br label %L674
L676:
  %t3415 = load i64, ptr %slot_1
  %t3416 = call ptr @ax.cell(ptr @tbl.Methods.col4, ptr @tbl.Methods.len, i64 %t3415)
  %t3417 = load i64, ptr %t3416
  %t3418 = inttoptr i64 %t3417 to ptr
  %t3419 = call i64 @axiom_str_len(ptr %t3418)
  %t3420 = add i64 0, 0
  %t3421 = icmp ugt i64 %t3419, %t3420
  %t3422 = zext i1 %t3421 to i64
  %t3423 = icmp ne i64 %t3422, 0
  br i1 %t3423, label %L680, label %L681
L680:
  %t3424 = load i64, ptr %slot_0
  %t3425 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3424)
  %t3426 = load i64, ptr %t3425
  %t3427 = load i64, ptr %slot_1
  %t3428 = call ptr @ax.cell(ptr @tbl.Methods.col4, ptr @tbl.Methods.len, i64 %t3427)
  %t3429 = load i64, ptr %t3428
  %t3430 = call i64 @s1_fn_check_effect(i64 %t3426, i64 %t3429)
  br label %L682
L681:
  br label %L682
L682:
  %t3431 = load i64, ptr %slot_0
  %t3432 = load i64, ptr %slot_1
  %t3433 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t3431)
  store i64 %t3432, ptr %t3433
  %t3434 = load i64, ptr %slot_1
  %t3435 = call ptr @ax.cell(ptr @tbl.Methods.col3, ptr @tbl.Methods.len, i64 %t3434)
  %t3436 = load i64, ptr %t3435
  ret i64 %t3436
}

define i64 @s1_fn_find_method(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L683:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t3437 = add i64 0, 0
  store i64 %t3437, ptr %slot_3
  br label %L684
L684:
  %t3438 = load i64, ptr %slot_3
  %t3439 = load i64, ptr @tbl.Methods.len
  %t3440 = icmp ult i64 %t3438, %t3439
  %t3441 = zext i1 %t3440 to i64
  %t3442 = icmp ne i64 %t3441, 0
  br i1 %t3442, label %L685, label %L686
L685:
  %t3443 = load i64, ptr %slot_0
  %t3444 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3443)
  %t3445 = load i64, ptr %t3444
  %t3446 = load i64, ptr %slot_3
  %t3447 = call ptr @ax.cell(ptr @tbl.Methods.col1, ptr @tbl.Methods.len, i64 %t3446)
  %t3448 = load i64, ptr %t3447
  %t3449 = call i64 @s1_fn_tok_is(i64 %t3445, i64 %t3448)
  %t3450 = icmp ne i64 %t3449, 0
  br i1 %t3450, label %L687, label %L688
L687:
  %t3451 = load i64, ptr %slot_1
  %t3452 = inttoptr i64 %t3451 to ptr
  %t3453 = call i64 @axiom_str_len(ptr %t3452)
  %t3454 = load i64, ptr %slot_3
  %t3455 = call ptr @ax.cell(ptr @tbl.Methods.col0, ptr @tbl.Methods.len, i64 %t3454)
  %t3456 = load i64, ptr %t3455
  %t3457 = inttoptr i64 %t3456 to ptr
  %t3458 = call i64 @axiom_str_len(ptr %t3457)
  %t3459 = icmp eq i64 %t3453, %t3458
  %t3460 = zext i1 %t3459 to i64
  br label %L688
L688:
  %t3461 = phi i64 [ %t3449, %L685 ], [ %t3460, %L687 ]
  %t3462 = icmp ne i64 %t3461, 0
  br i1 %t3462, label %L689, label %L690
L689:
  %t3463 = load i64, ptr %slot_1
  %t3464 = add i64 0, 0
  %t3465 = load i64, ptr %slot_1
  %t3466 = inttoptr i64 %t3465 to ptr
  %t3467 = call i64 @axiom_str_len(ptr %t3466)
  %t3468 = load i64, ptr %slot_3
  %t3469 = call ptr @ax.cell(ptr @tbl.Methods.col0, ptr @tbl.Methods.len, i64 %t3468)
  %t3470 = load i64, ptr %t3469
  %t3471 = inttoptr i64 %t3463 to ptr
  %t3472 = inttoptr i64 %t3470 to ptr
  %t3473 = call i8 @axiom_str_eq_slice(ptr %t3471, i64 %t3464, i64 %t3467, ptr %t3472)
  %t3474 = zext i8 %t3473 to i64
  br label %L690
L690:
  %t3475 = phi i64 [ %t3461, %L688 ], [ %t3474, %L689 ]
  %t3476 = icmp ne i64 %t3475, 0
  br i1 %t3476, label %L691, label %L692
L691:
  %t3477 = load i64, ptr %slot_3
  %t3478 = call ptr @ax.cell(ptr @tbl.Methods.col5, ptr @tbl.Methods.len, i64 %t3477)
  %t3479 = load i64, ptr %t3478
  %t3480 = add i64 0, 0
  %t3481 = icmp ugt i64 %t3479, %t3480
  %t3482 = zext i1 %t3481 to i64
  %t3483 = load i64, ptr %slot_2
  %t3484 = icmp eq i64 %t3482, %t3483
  %t3485 = zext i1 %t3484 to i64
  br label %L692
L692:
  %t3486 = phi i64 [ %t3475, %L690 ], [ %t3485, %L691 ]
  %t3487 = icmp ne i64 %t3486, 0
  br i1 %t3487, label %L693, label %L694
L693:
  %t3488 = load i64, ptr %slot_3
  ret i64 %t3488
L694:
  br label %L695
L695:
  %t3489 = load i64, ptr %slot_3
  %t3490 = add i64 0, 1
  %t3491 = call i64 @ax.add(i64 %t3489, i64 %t3490)
  store i64 %t3491, ptr %slot_3
  br label %L684
L686:
  %t3492 = load i64, ptr %slot_0
  %t3493 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3492)
  %t3494 = load i64, ptr %t3493
  %t3495 = ptrtoint ptr @.str.401 to i64
  %t3496 = ptrtoint ptr @.str.402 to i64
  %t3497 = call i64 @s1_fn_refuse_name(i64 %t3494, i64 %t3495, i64 %t3496)
  %t3498 = add i64 0, 0
  ret i64 %t3498
}

define i64 @s1_fn_check_variable_method(i64 %arg_0, i64 %arg_1) {
L696:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3499 = load i64, ptr %slot_0
  %t3500 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3499)
  %t3501 = load i64, ptr %t3500
  store i64 %t3501, ptr %slot_2
  %t3502 = load i64, ptr %slot_1
  %t3503 = call ptr @ax.cell(ptr @tbl.SymTab.col4, ptr @tbl.SymTab.len, i64 %t3502)
  %t3504 = load i64, ptr %t3503
  store i64 %t3504, ptr %slot_3
  %t3505 = load i64, ptr %slot_0
  %t3506 = load i64, ptr %slot_1
  %t3507 = call ptr @ax.cell(ptr @tbl.SymTab.col2, ptr @tbl.SymTab.len, i64 %t3506)
  %t3508 = load i64, ptr %t3507
  %t3509 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t3505)
  store i64 %t3508, ptr %t3509
  %t3510 = load i64, ptr %slot_3
  %t3511 = add i64 0, 5
  %t3512 = icmp eq i64 %t3510, %t3511
  %t3513 = zext i1 %t3512 to i64
  %t3514 = icmp ne i64 %t3513, 0
  br i1 %t3514, label %L698, label %L697
L697:
  %t3515 = load i64, ptr %slot_3
  %t3516 = add i64 0, 6
  %t3517 = icmp eq i64 %t3515, %t3516
  %t3518 = zext i1 %t3517 to i64
  br label %L698
L698:
  %t3519 = phi i64 [ %t3513, %L696 ], [ %t3518, %L697 ]
  %t3520 = icmp ne i64 %t3519, 0
  br i1 %t3520, label %L699, label %L700
L699:
  %t3521 = load i64, ptr %slot_0
  %t3522 = load i64, ptr %slot_3
  %t3523 = call i64 @s1_fn_type_name(i64 %t3522)
  %t3524 = add i64 0, 1
  %t3525 = call i64 @s1_fn_find_method(i64 %t3521, i64 %t3523, i64 %t3524)
  store i64 %t3525, ptr %slot_4
  %t3526 = load i64, ptr %slot_4
  %t3527 = call ptr @ax.cell(ptr @tbl.Methods.col5, ptr @tbl.Methods.len, i64 %t3526)
  %t3528 = load i64, ptr %t3527
  %t3529 = add i64 0, 2
  %t3530 = icmp eq i64 %t3528, %t3529
  %t3531 = zext i1 %t3530 to i64
  %t3532 = icmp ne i64 %t3531, 0
  br i1 %t3532, label %L702, label %L703
L702:
  %t3533 = load i64, ptr %slot_1
  %t3534 = call ptr @ax.cell(ptr @tbl.SymTab.col1, ptr @tbl.SymTab.len, i64 %t3533)
  %t3535 = load i64, ptr %t3534
  %t3536 = add i64 0, 0
  %t3537 = icmp eq i64 %t3535, %t3536
  %t3538 = zext i1 %t3537 to i64
  %t3539 = icmp ne i64 %t3538, 0
  br i1 %t3539, label %L705, label %L706
L705:
  %t3540 = load i64, ptr %slot_2
  %t3541 = ptrtoint ptr @.str.403 to i64
  %t3542 = ptrtoint ptr @.str.404 to i64
  %t3543 = call i64 @s1_fn_refuse_name(i64 %t3540, i64 %t3541, i64 %t3542)
  br label %L707
L706:
  br label %L707
L707:
  %t3544 = load i64, ptr %slot_1
  %t3545 = call ptr @ax.cell(ptr @tbl.SymTab.col5, ptr @tbl.SymTab.len, i64 %t3544)
  %t3546 = load i64, ptr %t3545
  %t3547 = add i64 0, 0
  %t3548 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t3547)
  %t3549 = load i64, ptr %t3548
  %t3550 = icmp ult i64 %t3546, %t3549
  %t3551 = zext i1 %t3550 to i64
  %t3552 = icmp ne i64 %t3551, 0
  br i1 %t3552, label %L708, label %L709
L708:
  %t3553 = load i64, ptr %slot_2
  %t3554 = ptrtoint ptr @.str.405 to i64
  %t3555 = ptrtoint ptr @.str.406 to i64
  %t3556 = call i64 @s1_fn_refuse_name(i64 %t3553, i64 %t3554, i64 %t3555)
  br label %L710
L709:
  br label %L710
L710:
  br label %L704
L703:
  br label %L704
L704:
  %t3557 = load i64, ptr %slot_0
  %t3558 = add i64 0, 2
  %t3559 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t3557)
  store i64 %t3558, ptr %t3559
  %t3560 = load i64, ptr %slot_0
  %t3561 = load i64, ptr %slot_4
  %t3562 = call i64 @s1_fn_check_builtin(i64 %t3560, i64 %t3561)
  ret i64 %t3562
L700:
  br label %L701
L701:
  %t3563 = load i64, ptr %slot_3
  %t3564 = load i64, ptr %slot_0
  %t3565 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3564)
  %t3566 = load i64, ptr %t3565
  %t3567 = call i64 @s1_fn_method_lookup(i64 %t3563, i64 %t3566)
  store i64 %t3567, ptr %slot_5
  %t3568 = load i64, ptr %slot_5
  %t3569 = add i64 0, 0
  %t3570 = icmp eq i64 %t3568, %t3569
  %t3571 = zext i1 %t3570 to i64
  %t3572 = icmp ne i64 %t3571, 0
  br i1 %t3572, label %L711, label %L712
L711:
  %t3573 = load i64, ptr %slot_0
  %t3574 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3573)
  %t3575 = load i64, ptr %t3574
  %t3576 = ptrtoint ptr @.str.407 to i64
  %t3577 = ptrtoint ptr @.str.408 to i64
  %t3578 = call i64 @s1_fn_refuse_name(i64 %t3575, i64 %t3576, i64 %t3577)
  br label %L713
L712:
  br label %L713
L713:
  %t3579 = load i64, ptr %slot_5
  %t3580 = add i64 0, 1
  %t3581 = call i64 @ax.sub(i64 %t3579, i64 %t3580)
  store i64 %t3581, ptr %slot_6
  %t3582 = load i64, ptr %slot_0
  %t3583 = add i64 0, 4
  %t3584 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t3582)
  store i64 %t3583, ptr %t3584
  %t3585 = load i64, ptr %slot_0
  %t3586 = load i64, ptr %slot_0
  %t3587 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3586)
  %t3588 = load i64, ptr %t3587
  %t3589 = load i64, ptr %slot_6
  %t3590 = load i64, ptr %slot_0
  %t3591 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3590)
  %t3592 = load i64, ptr %t3591
  %t3593 = load i64, ptr %slot_0
  %t3594 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t3593)
  %t3595 = load i64, ptr %t3594
  %t3596 = load i64, ptr %slot_6
  %t3597 = call ptr @ax.cell(ptr @tbl.Fns.col1, ptr @tbl.Fns.len, i64 %t3596)
  %t3598 = load i64, ptr %t3597
  %t3599 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t3598)
  %t3600 = load i64, ptr %t3599
  %t3601 = load i64, ptr %slot_6
  %t3602 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t3601)
  %t3603 = load i64, ptr %t3602
  %t3604 = add i64 0, 1
  %t3605 = call i64 @ax.sub(i64 %t3603, i64 %t3604)
  %t3606 = call i64 @s1_fn_check_call(i64 %t3585, i64 %t3588, i64 %t3589, i64 %t3592, i64 %t3595, i64 %t3600, i64 %t3605)
  ret i64 %t3606
}

define i64 @s1_fn_check_table_method(i64 %arg_0, i64 %arg_1) {
L714:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3607 = load i64, ptr %slot_0
  %t3608 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3607)
  %t3609 = load i64, ptr %t3608
  store i64 %t3609, ptr %slot_2
  %t3610 = load i64, ptr %slot_0
  %t3611 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3610)
  %t3612 = load i64, ptr %t3611
  store i64 %t3612, ptr %slot_3
  %t3613 = load i64, ptr %slot_0
  %t3614 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t3613)
  %t3615 = load i64, ptr %t3614
  store i64 %t3615, ptr %slot_4
  %t3616 = load i64, ptr %slot_0
  %t3617 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3616)
  %t3618 = load i64, ptr %t3617
  %t3619 = load i64, ptr %slot_0
  %t3620 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3619)
  %t3621 = load i64, ptr %t3620
  %t3622 = call i64 @s1_fn_check_effect_name(i64 %t3618, i64 %t3621)
  %t3623 = load i64, ptr %slot_0
  %t3624 = add i64 0, 3
  %t3625 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t3623)
  store i64 %t3624, ptr %t3625
  %t3626 = load i64, ptr %slot_0
  %t3627 = load i64, ptr %slot_1
  %t3628 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t3626)
  store i64 %t3627, ptr %t3628
  %t3629 = load i64, ptr %slot_2
  %t3630 = ptrtoint ptr @.str.409 to i64
  %t3631 = call i64 @s1_fn_tok_is(i64 %t3629, i64 %t3630)
  %t3632 = icmp ne i64 %t3631, 0
  br i1 %t3632, label %L715, label %L716
L715:
  %t3633 = load i64, ptr %slot_2
  %t3634 = load i64, ptr %slot_3
  %t3635 = load i64, ptr %slot_4
  %t3636 = load i64, ptr %slot_1
  %t3637 = call ptr @ax.cell(ptr @tbl.Tables.col1, ptr @tbl.Tables.len, i64 %t3636)
  %t3638 = load i64, ptr %t3637
  %t3639 = load i64, ptr %slot_1
  %t3640 = call ptr @ax.cell(ptr @tbl.Tables.col2, ptr @tbl.Tables.len, i64 %t3639)
  %t3641 = load i64, ptr %t3640
  %t3642 = call i64 @s1_fn_check_args(i64 %t3633, i64 %t3634, i64 %t3635, i64 %t3638, i64 %t3641)
  %t3643 = load i64, ptr %slot_0
  %t3644 = add i64 0, 2
  %t3645 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t3643)
  store i64 %t3644, ptr %t3645
  %t3646 = add i64 0, 100
  %t3647 = load i64, ptr %slot_1
  %t3648 = call i64 @ax.add(i64 %t3646, i64 %t3647)
  ret i64 %t3648
L716:
  br label %L717
L717:
  %t3649 = load i64, ptr %slot_2
  %t3650 = load i64, ptr %slot_3
  %t3651 = load i64, ptr %slot_4
  %t3652 = add i64 0, 0
  %t3653 = add i64 0, 0
  %t3654 = call i64 @s1_fn_check_args(i64 %t3649, i64 %t3650, i64 %t3651, i64 %t3652, i64 %t3653)
  %t3655 = load i64, ptr %slot_2
  %t3656 = ptrtoint ptr @.str.410 to i64
  %t3657 = call i64 @s1_fn_tok_is(i64 %t3655, i64 %t3656)
  %t3658 = icmp ne i64 %t3657, 0
  br i1 %t3658, label %L718, label %L719
L718:
  %t3659 = load i64, ptr %slot_0
  %t3660 = add i64 0, 1
  %t3661 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t3659)
  store i64 %t3660, ptr %t3661
  %t3662 = add i64 0, 2
  ret i64 %t3662
L719:
  br label %L720
L720:
  %t3663 = load i64, ptr %slot_2
  %t3664 = ptrtoint ptr @.str.411 to i64
  %t3665 = call i64 @s1_fn_tok_is(i64 %t3663, i64 %t3664)
  %t3666 = xor i64 %t3665, 1
  %t3667 = icmp ne i64 %t3666, 0
  br i1 %t3667, label %L721, label %L722
L721:
  %t3668 = load i64, ptr %slot_2
  %t3669 = ptrtoint ptr @.str.412 to i64
  %t3670 = ptrtoint ptr @.str.413 to i64
  %t3671 = call i64 @s1_fn_refuse_name(i64 %t3668, i64 %t3669, i64 %t3670)
  br label %L723
L722:
  br label %L723
L723:
  %t3672 = add i64 0, 1
  ret i64 %t3672
}

define i64 @s1_fn_check_print(i64 %arg_0) {
L724:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3673 = load i64, ptr %slot_0
  %t3674 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3673)
  %t3675 = load i64, ptr %t3674
  %t3676 = ptrtoint ptr @.str.414 to i64
  %t3677 = call i64 @s1_fn_tok_is(i64 %t3675, i64 %t3676)
  %t3678 = xor i64 %t3677, 1
  %t3679 = icmp ne i64 %t3678, 0
  br i1 %t3679, label %L725, label %L726
L725:
  %t3680 = load i64, ptr %slot_0
  %t3681 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3680)
  %t3682 = load i64, ptr %t3681
  %t3683 = ptrtoint ptr @.str.415 to i64
  %t3684 = ptrtoint ptr @.str.416 to i64
  %t3685 = call i64 @s1_fn_refuse_name(i64 %t3682, i64 %t3683, i64 %t3684)
  br label %L727
L726:
  br label %L727
L727:
  %t3686 = load i64, ptr %slot_0
  %t3687 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3686)
  %t3688 = load i64, ptr %t3687
  %t3689 = ptrtoint ptr @.str.417 to i64
  %t3690 = call i64 @s1_fn_check_effect(i64 %t3688, i64 %t3689)
  %t3691 = load i64, ptr %slot_0
  %t3692 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3691)
  %t3693 = load i64, ptr %t3692
  store i64 %t3693, ptr %slot_1
  %t3694 = load i64, ptr %slot_1
  %t3695 = add i64 0, 0
  %t3696 = icmp eq i64 %t3694, %t3695
  %t3697 = zext i1 %t3696 to i64
  %t3698 = icmp ne i64 %t3697, 0
  br i1 %t3698, label %L728, label %L729
L728:
  %t3699 = load i64, ptr %slot_0
  %t3700 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3699)
  %t3701 = load i64, ptr %t3700
  %t3702 = ptrtoint ptr @.str.418 to i64
  %t3703 = call i64 @s1_fn_refuse(i64 %t3701, i64 %t3702)
  br label %L730
L729:
  br label %L730
L730:
  br label %L731
L731:
  %t3704 = load i64, ptr %slot_1
  %t3705 = add i64 0, 0
  %t3706 = icmp ne i64 %t3704, %t3705
  %t3707 = zext i1 %t3706 to i64
  %t3708 = icmp ne i64 %t3707, 0
  br i1 %t3708, label %L732, label %L733
L732:
  %t3709 = load i64, ptr %slot_1
  %t3710 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t3709)
  %t3711 = load i64, ptr %t3710
  store i64 %t3711, ptr %slot_2
  %t3712 = load i64, ptr %slot_2
  %t3713 = call i64 @s1_fn_check_expr(i64 %t3712)
  store i64 %t3713, ptr %slot_3
  %t3714 = load i64, ptr %slot_3
  %t3715 = add i64 0, 2
  %t3716 = icmp ult i64 %t3714, %t3715
  %t3717 = zext i1 %t3716 to i64
  %t3718 = icmp ne i64 %t3717, 0
  br i1 %t3718, label %L735, label %L734
L734:
  %t3719 = load i64, ptr %slot_3
  %t3720 = add i64 0, 4
  %t3721 = icmp ugt i64 %t3719, %t3720
  %t3722 = zext i1 %t3721 to i64
  br label %L735
L735:
  %t3723 = phi i64 [ %t3717, %L732 ], [ %t3722, %L734 ]
  %t3724 = icmp ne i64 %t3723, 0
  br i1 %t3724, label %L736, label %L737
L736:
  %t3725 = load i64, ptr %slot_2
  %t3726 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3725)
  %t3727 = load i64, ptr %t3726
  %t3728 = ptrtoint ptr @.str.419 to i64
  %t3729 = call i64 @s1_fn_refuse(i64 %t3727, i64 %t3728)
  br label %L738
L737:
  br label %L738
L738:
  %t3730 = load i64, ptr %slot_1
  %t3731 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t3730)
  %t3732 = load i64, ptr %t3731
  store i64 %t3732, ptr %slot_1
  br label %L731
L733:
  %t3733 = load i64, ptr %slot_0
  %t3734 = add i64 0, 5
  %t3735 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t3733)
  store i64 %t3734, ptr %t3735
  %t3736 = add i64 0, 1
  ret i64 %t3736
}

define i64 @s1_fn_check_method(i64 %arg_0) {
L739:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3737 = load i64, ptr %slot_0
  %t3738 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3737)
  %t3739 = load i64, ptr %t3738
  store i64 %t3739, ptr %slot_1
  %t3740 = load i64, ptr %slot_1
  %t3741 = call i64 @s1_fn_sym_lookup(i64 %t3740)
  store i64 %t3741, ptr %slot_2
  %t3742 = load i64, ptr %slot_2
  %t3743 = add i64 0, 0
  %t3744 = icmp ne i64 %t3742, %t3743
  %t3745 = zext i1 %t3744 to i64
  %t3746 = icmp ne i64 %t3745, 0
  br i1 %t3746, label %L740, label %L741
L740:
  %t3747 = load i64, ptr %slot_0
  %t3748 = load i64, ptr %slot_2
  %t3749 = add i64 0, 1
  %t3750 = call i64 @ax.sub(i64 %t3748, i64 %t3749)
  %t3751 = call i64 @s1_fn_check_variable_method(i64 %t3747, i64 %t3750)
  ret i64 %t3751
L741:
  br label %L742
L742:
  %t3752 = load i64, ptr %slot_1
  %t3753 = call i64 @s1_fn_table_lookup(i64 %t3752)
  store i64 %t3753, ptr %slot_3
  %t3754 = load i64, ptr %slot_3
  %t3755 = add i64 0, 0
  %t3756 = icmp ne i64 %t3754, %t3755
  %t3757 = zext i1 %t3756 to i64
  %t3758 = icmp ne i64 %t3757, 0
  br i1 %t3758, label %L743, label %L744
L743:
  %t3759 = load i64, ptr %slot_0
  %t3760 = load i64, ptr %slot_3
  %t3761 = add i64 0, 1
  %t3762 = call i64 @ax.sub(i64 %t3760, i64 %t3761)
  %t3763 = call i64 @s1_fn_check_table_method(i64 %t3759, i64 %t3762)
  ret i64 %t3763
L744:
  br label %L745
L745:
  %t3764 = load i64, ptr %slot_1
  %t3765 = ptrtoint ptr @.str.420 to i64
  %t3766 = call i64 @s1_fn_tok_is(i64 %t3764, i64 %t3765)
  %t3767 = icmp ne i64 %t3766, 0
  br i1 %t3767, label %L746, label %L747
L746:
  %t3768 = load i64, ptr %slot_0
  %t3769 = call i64 @s1_fn_check_print(i64 %t3768)
  ret i64 %t3769
L747:
  br label %L748
L748:
  %t3770 = add i64 0, 0
  store i64 %t3770, ptr %slot_4
  br label %L749
L749:
  %t3771 = load i64, ptr %slot_4
  %t3772 = load i64, ptr @tbl.Methods.len
  %t3773 = icmp ult i64 %t3771, %t3772
  %t3774 = zext i1 %t3773 to i64
  %t3775 = icmp ne i64 %t3774, 0
  br i1 %t3775, label %L750, label %L751
L750:
  %t3776 = load i64, ptr %slot_1
  %t3777 = load i64, ptr %slot_4
  %t3778 = call ptr @ax.cell(ptr @tbl.Methods.col0, ptr @tbl.Methods.len, i64 %t3777)
  %t3779 = load i64, ptr %t3778
  %t3780 = call i64 @s1_fn_tok_is(i64 %t3776, i64 %t3779)
  %t3781 = icmp ne i64 %t3780, 0
  br i1 %t3781, label %L752, label %L753
L752:
  %t3782 = load i64, ptr %slot_0
  %t3783 = add i64 0, 1
  %t3784 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t3782)
  store i64 %t3783, ptr %t3784
  %t3785 = load i64, ptr %slot_0
  %t3786 = load i64, ptr %slot_0
  %t3787 = load i64, ptr %slot_4
  %t3788 = call ptr @ax.cell(ptr @tbl.Methods.col0, ptr @tbl.Methods.len, i64 %t3787)
  %t3789 = load i64, ptr %t3788
  %t3790 = add i64 0, 0
  %t3791 = call i64 @s1_fn_find_method(i64 %t3786, i64 %t3789, i64 %t3790)
  %t3792 = call i64 @s1_fn_check_builtin(i64 %t3785, i64 %t3791)
  ret i64 %t3792
L753:
  br label %L754
L754:
  %t3793 = load i64, ptr %slot_4
  %t3794 = add i64 0, 1
  %t3795 = call i64 @ax.add(i64 %t3793, i64 %t3794)
  store i64 %t3795, ptr %slot_4
  br label %L749
L751:
  %t3796 = load i64, ptr %slot_1
  %t3797 = ptrtoint ptr @.str.421 to i64
  %t3798 = ptrtoint ptr @.str.422 to i64
  %t3799 = call i64 @s1_fn_refuse_name(i64 %t3796, i64 %t3797, i64 %t3798)
  %t3800 = add i64 0, 0
  ret i64 %t3800
}

define i64 @s1_fn_check_column(i64 %arg_0, i64 %arg_1) {
L755:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t3801 = load i64, ptr %slot_0
  %t3802 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3801)
  %t3803 = load i64, ptr %t3802
  store i64 %t3803, ptr %slot_2
  %t3804 = load i64, ptr %slot_2
  %t3805 = call i64 @s1_fn_table_lookup(i64 %t3804)
  store i64 %t3805, ptr %slot_3
  %t3806 = load i64, ptr %slot_3
  %t3807 = add i64 0, 0
  %t3808 = icmp eq i64 %t3806, %t3807
  %t3809 = zext i1 %t3808 to i64
  %t3810 = icmp ne i64 %t3809, 0
  br i1 %t3810, label %L757, label %L756
L756:
  %t3811 = load i64, ptr %slot_2
  %t3812 = call i64 @s1_fn_sym_lookup(i64 %t3811)
  %t3813 = add i64 0, 0
  %t3814 = icmp ne i64 %t3812, %t3813
  %t3815 = zext i1 %t3814 to i64
  br label %L757
L757:
  %t3816 = phi i64 [ %t3809, %L755 ], [ %t3815, %L756 ]
  %t3817 = icmp ne i64 %t3816, 0
  br i1 %t3817, label %L758, label %L759
L758:
  %t3818 = load i64, ptr %slot_2
  %t3819 = ptrtoint ptr @.str.423 to i64
  %t3820 = ptrtoint ptr @.str.424 to i64
  %t3821 = call i64 @s1_fn_refuse_name(i64 %t3818, i64 %t3819, i64 %t3820)
  br label %L760
L759:
  br label %L760
L760:
  %t3822 = load i64, ptr %slot_3
  %t3823 = add i64 0, 1
  %t3824 = call i64 @ax.sub(i64 %t3822, i64 %t3823)
  store i64 %t3824, ptr %slot_4
  %t3825 = load i64, ptr %slot_2
  %t3826 = load i64, ptr %slot_2
  %t3827 = call i64 @s1_fn_check_effect_name(i64 %t3825, i64 %t3826)
  %t3828 = load i64, ptr %slot_0
  %t3829 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3828)
  %t3830 = load i64, ptr %t3829
  %t3831 = call i64 @s1_fn_check_expr(i64 %t3830)
  store i64 %t3831, ptr %slot_5
  %t3832 = load i64, ptr %slot_5
  %t3833 = add i64 0, 100
  %t3834 = load i64, ptr %slot_4
  %t3835 = call i64 @ax.add(i64 %t3833, i64 %t3834)
  %t3836 = icmp ne i64 %t3832, %t3835
  %t3837 = zext i1 %t3836 to i64
  %t3838 = icmp ne i64 %t3837, 0
  br i1 %t3838, label %L761, label %L762
L761:
  %t3839 = load i64, ptr %slot_0
  %t3840 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3839)
  %t3841 = load i64, ptr %t3840
  %t3842 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3841)
  %t3843 = load i64, ptr %t3842
  %t3844 = load i64, ptr %slot_5
  %t3845 = add i64 0, 2
  %t3846 = call i64 @s1_fn_check_type(i64 %t3843, i64 %t3844, i64 %t3845)
  br label %L763
L762:
  br label %L763
L763:
  %t3847 = load i64, ptr %slot_4
  %t3848 = call ptr @ax.cell(ptr @tbl.Tables.col1, ptr @tbl.Tables.len, i64 %t3847)
  %t3849 = load i64, ptr %t3848
  store i64 %t3849, ptr %slot_6
  %t3850 = add i64 0, 0
  store i64 %t3850, ptr %slot_7
  br label %L764
L764:
  %t3851 = load i64, ptr %slot_6
  %t3852 = add i64 0, 0
  %t3853 = icmp ne i64 %t3851, %t3852
  %t3854 = zext i1 %t3853 to i64
  %t3855 = icmp ne i64 %t3854, 0
  br i1 %t3855, label %L765, label %L766
L765:
  %t3856 = load i64, ptr %slot_1
  %t3857 = load i64, ptr %slot_6
  %t3858 = call ptr @ax.cell(ptr @tbl.Params.col0, ptr @tbl.Params.len, i64 %t3857)
  %t3859 = load i64, ptr %t3858
  %t3860 = call i64 @s1_fn_same_tok(i64 %t3856, i64 %t3859)
  %t3861 = icmp ne i64 %t3860, 0
  br i1 %t3861, label %L767, label %L768
L767:
  %t3862 = load i64, ptr %slot_0
  %t3863 = load i64, ptr %slot_4
  %t3864 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t3862)
  store i64 %t3863, ptr %t3864
  %t3865 = load i64, ptr %slot_0
  %t3866 = load i64, ptr %slot_7
  %t3867 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t3865)
  store i64 %t3866, ptr %t3867
  %t3868 = load i64, ptr %slot_6
  %t3869 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t3868)
  %t3870 = load i64, ptr %t3869
  ret i64 %t3870
L768:
  br label %L769
L769:
  %t3871 = load i64, ptr %slot_6
  %t3872 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t3871)
  %t3873 = load i64, ptr %t3872
  store i64 %t3873, ptr %slot_6
  %t3874 = load i64, ptr %slot_7
  %t3875 = add i64 0, 1
  %t3876 = call i64 @ax.add(i64 %t3874, i64 %t3875)
  store i64 %t3876, ptr %slot_7
  br label %L764
L766:
  %t3877 = load i64, ptr %slot_1
  %t3878 = ptrtoint ptr @.str.425 to i64
  %t3879 = ptrtoint ptr @.str.426 to i64
  %t3880 = call i64 @s1_fn_refuse_name(i64 %t3877, i64 %t3878, i64 %t3879)
  %t3881 = add i64 0, 0
  ret i64 %t3881
}

define i64 @s1_fn_check_operator(i64 %arg_0) {
L770:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3882 = load i64, ptr %slot_0
  %t3883 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t3882)
  %t3884 = load i64, ptr %t3883
  store i64 %t3884, ptr %slot_1
  %t3885 = load i64, ptr %slot_0
  %t3886 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t3885)
  %t3887 = load i64, ptr %t3886
  store i64 %t3887, ptr %slot_2
  %t3888 = load i64, ptr %slot_0
  %t3889 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t3888)
  %t3890 = load i64, ptr %t3889
  store i64 %t3890, ptr %slot_3
  %t3891 = load i64, ptr %slot_1
  %t3892 = add i64 0, 60
  %t3893 = icmp eq i64 %t3891, %t3892
  %t3894 = zext i1 %t3893 to i64
  %t3895 = icmp ne i64 %t3894, 0
  br i1 %t3895, label %L772, label %L771
L771:
  %t3896 = load i64, ptr %slot_1
  %t3897 = add i64 0, 61
  %t3898 = icmp eq i64 %t3896, %t3897
  %t3899 = zext i1 %t3898 to i64
  br label %L772
L772:
  %t3900 = phi i64 [ %t3894, %L770 ], [ %t3899, %L771 ]
  %t3901 = icmp ne i64 %t3900, 0
  br i1 %t3901, label %L773, label %L774
L773:
  %t3902 = load i64, ptr %slot_2
  %t3903 = call i64 @s1_fn_check_expr(i64 %t3902)
  store i64 %t3903, ptr %slot_4
  %t3904 = load i64, ptr %slot_4
  %t3905 = add i64 0, 2
  %t3906 = icmp ne i64 %t3904, %t3905
  %t3907 = zext i1 %t3906 to i64
  %t3908 = icmp ne i64 %t3907, 0
  br i1 %t3908, label %L776, label %L777
L776:
  %t3909 = load i64, ptr %slot_4
  %t3910 = add i64 0, 3
  %t3911 = icmp ne i64 %t3909, %t3910
  %t3912 = zext i1 %t3911 to i64
  br label %L777
L777:
  %t3913 = phi i64 [ %t3907, %L773 ], [ %t3912, %L776 ]
  %t3914 = icmp ne i64 %t3913, 0
  br i1 %t3914, label %L778, label %L779
L778:
  %t3915 = load i64, ptr %slot_0
  %t3916 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t3915)
  %t3917 = load i64, ptr %t3916
  %t3918 = ptrtoint ptr @.str.427 to i64
  %t3919 = call i64 @s1_fn_refuse(i64 %t3917, i64 %t3918)
  br label %L780
L779:
  br label %L780
L780:
  %t3920 = load i64, ptr %slot_3
  %t3921 = load i64, ptr %slot_4
  %t3922 = call i64 @s1_fn_check_expr_type(i64 %t3920, i64 %t3921)
  %t3923 = add i64 0, 3
  ret i64 %t3923
L774:
  br label %L775
L775:
  %t3924 = add i64 0, 2
  store i64 %t3924, ptr %slot_5
  %t3925 = load i64, ptr %slot_1
  %t3926 = add i64 0, 70
  %t3927 = icmp eq i64 %t3925, %t3926
  %t3928 = zext i1 %t3927 to i64
  %t3929 = icmp ne i64 %t3928, 0
  br i1 %t3929, label %L782, label %L781
L781:
  %t3930 = load i64, ptr %slot_1
  %t3931 = add i64 0, 71
  %t3932 = icmp eq i64 %t3930, %t3931
  %t3933 = zext i1 %t3932 to i64
  br label %L782
L782:
  %t3934 = phi i64 [ %t3928, %L775 ], [ %t3933, %L781 ]
  %t3935 = icmp ne i64 %t3934, 0
  br i1 %t3935, label %L783, label %L784
L783:
  %t3936 = add i64 0, 3
  store i64 %t3936, ptr %slot_5
  br label %L785
L784:
  br label %L785
L785:
  %t3937 = load i64, ptr %slot_2
  %t3938 = load i64, ptr %slot_5
  %t3939 = call i64 @s1_fn_check_expr_type(i64 %t3937, i64 %t3938)
  %t3940 = load i64, ptr %slot_3
  %t3941 = load i64, ptr %slot_5
  %t3942 = call i64 @s1_fn_check_expr_type(i64 %t3940, i64 %t3941)
  %t3943 = load i64, ptr %slot_1
  %t3944 = add i64 0, 40
  %t3945 = icmp uge i64 %t3943, %t3944
  %t3946 = zext i1 %t3945 to i64
  %t3947 = icmp ne i64 %t3946, 0
  br i1 %t3947, label %L786, label %L787
L786:
  %t3948 = load i64, ptr %slot_1
  %t3949 = add i64 0, 44
  %t3950 = icmp ule i64 %t3948, %t3949
  %t3951 = zext i1 %t3950 to i64
  br label %L787
L787:
  %t3952 = phi i64 [ %t3946, %L785 ], [ %t3951, %L786 ]
  %t3953 = icmp ne i64 %t3952, 0
  br i1 %t3953, label %L788, label %L789
L788:
  %t3954 = add i64 0, 2
  ret i64 %t3954
L789:
  br label %L790
L790:
  %t3955 = add i64 0, 3
  ret i64 %t3955
}

define i64 @s1_fn_check_pure(i64 %arg_0) {
L791:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t3956 = load i64, ptr %slot_0
  %t3957 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t3956)
  %t3958 = load i64, ptr %t3957
  store i64 %t3958, ptr %slot_1
  %t3959 = add i64 0, 0
  %t3960 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t3959)
  %t3961 = load i64, ptr %t3960
  store i64 %t3961, ptr %slot_2
  %t3962 = load i64, ptr %slot_2
  %t3963 = add i64 0, 1
  %t3964 = icmp eq i64 %t3962, %t3963
  %t3965 = zext i1 %t3964 to i64
  %t3966 = icmp ne i64 %t3965, 0
  br i1 %t3966, label %L792, label %L793
L792:
  %t3967 = load i64, ptr %slot_1
  %t3968 = add i64 0, 1
  %t3969 = icmp eq i64 %t3967, %t3968
  %t3970 = zext i1 %t3969 to i64
  %t3971 = icmp ne i64 %t3970, 0
  br i1 %t3971, label %L795, label %L794
L794:
  %t3972 = load i64, ptr %slot_1
  %t3973 = add i64 0, 2
  %t3974 = icmp eq i64 %t3972, %t3973
  %t3975 = zext i1 %t3974 to i64
  br label %L795
L795:
  %t3976 = phi i64 [ %t3970, %L792 ], [ %t3975, %L794 ]
  %t3977 = icmp ne i64 %t3976, 0
  br i1 %t3977, label %L797, label %L796
L796:
  %t3978 = load i64, ptr %slot_1
  %t3979 = add i64 0, 3
  %t3980 = icmp eq i64 %t3978, %t3979
  %t3981 = zext i1 %t3980 to i64
  br label %L797
L797:
  %t3982 = phi i64 [ %t3976, %L795 ], [ %t3981, %L796 ]
  %t3983 = icmp ne i64 %t3982, 0
  br i1 %t3983, label %L799, label %L798
L798:
  %t3984 = load i64, ptr %slot_1
  %t3985 = add i64 0, 6
  %t3986 = icmp eq i64 %t3984, %t3985
  %t3987 = zext i1 %t3986 to i64
  br label %L799
L799:
  %t3988 = phi i64 [ %t3982, %L797 ], [ %t3987, %L798 ]
  %t3989 = icmp ne i64 %t3988, 0
  br i1 %t3989, label %L801, label %L800
L800:
  %t3990 = load i64, ptr %slot_1
  %t3991 = add i64 0, 9
  %t3992 = icmp eq i64 %t3990, %t3991
  %t3993 = zext i1 %t3992 to i64
  br label %L801
L801:
  %t3994 = phi i64 [ %t3988, %L799 ], [ %t3993, %L800 ]
  %t3995 = icmp ne i64 %t3994, 0
  br i1 %t3995, label %L803, label %L802
L802:
  %t3996 = load i64, ptr %slot_1
  %t3997 = add i64 0, 24
  %t3998 = icmp eq i64 %t3996, %t3997
  %t3999 = zext i1 %t3998 to i64
  br label %L803
L803:
  %t4000 = phi i64 [ %t3994, %L801 ], [ %t3999, %L802 ]
  %t4001 = xor i64 %t4000, 1
  br label %L793
L793:
  %t4002 = phi i64 [ %t3965, %L791 ], [ %t4001, %L803 ]
  %t4003 = icmp ne i64 %t4002, 0
  br i1 %t4003, label %L804, label %L805
L804:
  %t4004 = load i64, ptr %slot_0
  %t4005 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4004)
  %t4006 = load i64, ptr %t4005
  %t4007 = load i64, ptr %slot_1
  %t4008 = ptrtoint ptr @.str.428 to i64
  %t4009 = call i64 @s1_fn_refuse_kind(i64 %t4006, i64 %t4007, i64 %t4008)
  br label %L806
L805:
  br label %L806
L806:
  %t4010 = load i64, ptr %slot_2
  %t4011 = add i64 0, 2
  %t4012 = icmp eq i64 %t4010, %t4011
  %t4013 = zext i1 %t4012 to i64
  %t4014 = icmp ne i64 %t4013, 0
  br i1 %t4014, label %L807, label %L808
L807:
  %t4015 = load i64, ptr %slot_1
  %t4016 = add i64 0, 1
  %t4017 = icmp eq i64 %t4015, %t4016
  %t4018 = zext i1 %t4017 to i64
  %t4019 = icmp ne i64 %t4018, 0
  br i1 %t4019, label %L810, label %L809
L809:
  %t4020 = load i64, ptr %slot_1
  %t4021 = add i64 0, 3
  %t4022 = icmp eq i64 %t4020, %t4021
  %t4023 = zext i1 %t4022 to i64
  br label %L810
L810:
  %t4024 = phi i64 [ %t4018, %L807 ], [ %t4023, %L809 ]
  %t4025 = icmp ne i64 %t4024, 0
  br i1 %t4025, label %L812, label %L811
L811:
  %t4026 = load i64, ptr %slot_1
  %t4027 = add i64 0, 6
  %t4028 = icmp eq i64 %t4026, %t4027
  %t4029 = zext i1 %t4028 to i64
  br label %L812
L812:
  %t4030 = phi i64 [ %t4024, %L810 ], [ %t4029, %L811 ]
  %t4031 = icmp ne i64 %t4030, 0
  br i1 %t4031, label %L814, label %L813
L813:
  %t4032 = load i64, ptr %slot_1
  %t4033 = add i64 0, 9
  %t4034 = icmp eq i64 %t4032, %t4033
  %t4035 = zext i1 %t4034 to i64
  br label %L814
L814:
  %t4036 = phi i64 [ %t4030, %L812 ], [ %t4035, %L813 ]
  %t4037 = icmp ne i64 %t4036, 0
  br i1 %t4037, label %L816, label %L815
L815:
  %t4038 = load i64, ptr %slot_1
  %t4039 = add i64 0, 24
  %t4040 = icmp eq i64 %t4038, %t4039
  %t4041 = zext i1 %t4040 to i64
  br label %L816
L816:
  %t4042 = phi i64 [ %t4036, %L814 ], [ %t4041, %L815 ]
  %t4043 = xor i64 %t4042, 1
  br label %L808
L808:
  %t4044 = phi i64 [ %t4013, %L806 ], [ %t4043, %L816 ]
  %t4045 = icmp ne i64 %t4044, 0
  br i1 %t4045, label %L817, label %L818
L817:
  %t4046 = load i64, ptr %slot_0
  %t4047 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4046)
  %t4048 = load i64, ptr %t4047
  %t4049 = load i64, ptr %slot_1
  %t4050 = ptrtoint ptr @.str.429 to i64
  %t4051 = call i64 @s1_fn_refuse_kind(i64 %t4048, i64 %t4049, i64 %t4050)
  br label %L819
L818:
  br label %L819
L819:
  ret i64 0
}

define i64 @s1_fn_check_expr(i64 %arg_0) {
L820:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4052 = load i64, ptr %slot_0
  %t4053 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4052)
  %t4054 = load i64, ptr %t4053
  %t4055 = call i64 @s1_fn_enter(i64 %t4054)
  %t4056 = load i64, ptr %slot_0
  %t4057 = call i64 @s1_fn_check_pure(i64 %t4056)
  %t4058 = load i64, ptr %slot_0
  %t4059 = call i64 @s1_fn_expr_type(i64 %t4058)
  store i64 %t4059, ptr %slot_1
  %t4060 = load i64, ptr %slot_0
  %t4061 = load i64, ptr %slot_1
  %t4062 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t4060)
  store i64 %t4061, ptr %t4062
  %t4063 = call i64 @s1_fn_leave()
  %t4064 = load i64, ptr %slot_1
  ret i64 %t4064
}

define i64 @s1_fn_expr_type(i64 %arg_0) {
L821:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4065 = load i64, ptr %slot_0
  %t4066 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4065)
  %t4067 = load i64, ptr %t4066
  store i64 %t4067, ptr %slot_1
  %t4068 = load i64, ptr %slot_0
  %t4069 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4068)
  %t4070 = load i64, ptr %t4069
  store i64 %t4070, ptr %slot_2
  %t4071 = load i64, ptr %slot_1
  %t4072 = add i64 0, 1
  %t4073 = icmp eq i64 %t4071, %t4072
  %t4074 = zext i1 %t4073 to i64
  %t4075 = icmp ne i64 %t4074, 0
  br i1 %t4075, label %L822, label %L823
L822:
  %t4076 = add i64 0, 2
  ret i64 %t4076
L823:
  br label %L824
L824:
  %t4077 = load i64, ptr %slot_1
  %t4078 = add i64 0, 9
  %t4079 = icmp eq i64 %t4077, %t4078
  %t4080 = zext i1 %t4079 to i64
  %t4081 = icmp ne i64 %t4080, 0
  br i1 %t4081, label %L825, label %L826
L825:
  %t4082 = add i64 0, 3
  ret i64 %t4082
L826:
  br label %L827
L827:
  %t4083 = load i64, ptr %slot_1
  %t4084 = add i64 0, 5
  %t4085 = icmp eq i64 %t4083, %t4084
  %t4086 = zext i1 %t4085 to i64
  %t4087 = icmp ne i64 %t4086, 0
  br i1 %t4087, label %L828, label %L829
L828:
  %t4088 = add i64 0, 4
  ret i64 %t4088
L829:
  br label %L830
L830:
  %t4089 = load i64, ptr %slot_1
  %t4090 = add i64 0, 3
  %t4091 = icmp eq i64 %t4089, %t4090
  %t4092 = zext i1 %t4091 to i64
  %t4093 = icmp ne i64 %t4092, 0
  br i1 %t4093, label %L831, label %L832
L831:
  %t4094 = load i64, ptr %slot_0
  %t4095 = call i64 @s1_fn_check_operator(i64 %t4094)
  ret i64 %t4095
L832:
  br label %L833
L833:
  %t4096 = load i64, ptr %slot_1
  %t4097 = add i64 0, 6
  %t4098 = icmp eq i64 %t4096, %t4097
  %t4099 = zext i1 %t4098 to i64
  %t4100 = icmp ne i64 %t4099, 0
  br i1 %t4100, label %L834, label %L835
L834:
  %t4101 = load i64, ptr %slot_0
  %t4102 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4101)
  %t4103 = load i64, ptr %t4102
  %t4104 = add i64 0, 3
  %t4105 = call i64 @s1_fn_check_expr_type(i64 %t4103, i64 %t4104)
  %t4106 = add i64 0, 3
  ret i64 %t4106
L835:
  br label %L836
L836:
  %t4107 = load i64, ptr %slot_1
  %t4108 = add i64 0, 7
  %t4109 = icmp eq i64 %t4107, %t4108
  %t4110 = zext i1 %t4109 to i64
  %t4111 = icmp ne i64 %t4110, 0
  br i1 %t4111, label %L837, label %L838
L837:
  %t4112 = load i64, ptr %slot_0
  %t4113 = call i64 @s1_fn_check_method(i64 %t4112)
  ret i64 %t4113
L838:
  br label %L839
L839:
  %t4114 = load i64, ptr %slot_1
  %t4115 = add i64 0, 8
  %t4116 = icmp eq i64 %t4114, %t4115
  %t4117 = zext i1 %t4116 to i64
  %t4118 = icmp ne i64 %t4117, 0
  br i1 %t4118, label %L840, label %L841
L840:
  %t4119 = load i64, ptr %slot_0
  %t4120 = load i64, ptr %slot_0
  %t4121 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4120)
  %t4122 = load i64, ptr %t4121
  %t4123 = call i64 @s1_fn_check_column(i64 %t4119, i64 %t4122)
  ret i64 %t4123
L841:
  br label %L842
L842:
  %t4124 = load i64, ptr %slot_1
  %t4125 = add i64 0, 4
  %t4126 = icmp eq i64 %t4124, %t4125
  %t4127 = zext i1 %t4126 to i64
  %t4128 = icmp ne i64 %t4127, 0
  br i1 %t4128, label %L843, label %L844
L843:
  %t4129 = load i64, ptr %slot_2
  %t4130 = call i64 @s1_fn_fn_lookup(i64 %t4129)
  store i64 %t4130, ptr %slot_3
  %t4131 = load i64, ptr %slot_3
  %t4132 = add i64 0, 0
  %t4133 = icmp eq i64 %t4131, %t4132
  %t4134 = zext i1 %t4133 to i64
  %t4135 = icmp ne i64 %t4134, 0
  br i1 %t4135, label %L846, label %L847
L846:
  %t4136 = load i64, ptr %slot_2
  %t4137 = ptrtoint ptr @.str.430 to i64
  %t4138 = ptrtoint ptr @.str.431 to i64
  %t4139 = call i64 @s1_fn_refuse_name(i64 %t4136, i64 %t4137, i64 %t4138)
  br label %L848
L847:
  br label %L848
L848:
  %t4140 = load i64, ptr %slot_3
  %t4141 = add i64 0, 1
  %t4142 = call i64 @ax.sub(i64 %t4140, i64 %t4141)
  store i64 %t4142, ptr %slot_4
  %t4143 = load i64, ptr %slot_0
  %t4144 = load i64, ptr %slot_2
  %t4145 = load i64, ptr %slot_4
  %t4146 = load i64, ptr %slot_0
  %t4147 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4146)
  %t4148 = load i64, ptr %t4147
  %t4149 = load i64, ptr %slot_0
  %t4150 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4149)
  %t4151 = load i64, ptr %t4150
  %t4152 = load i64, ptr %slot_4
  %t4153 = call ptr @ax.cell(ptr @tbl.Fns.col1, ptr @tbl.Fns.len, i64 %t4152)
  %t4154 = load i64, ptr %t4153
  %t4155 = load i64, ptr %slot_4
  %t4156 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t4155)
  %t4157 = load i64, ptr %t4156
  %t4158 = call i64 @s1_fn_check_call(i64 %t4143, i64 %t4144, i64 %t4145, i64 %t4148, i64 %t4151, i64 %t4154, i64 %t4157)
  ret i64 %t4158
L844:
  br label %L845
L845:
  %t4159 = load i64, ptr %slot_1
  %t4160 = add i64 0, 21
  %t4161 = icmp eq i64 %t4159, %t4160
  %t4162 = zext i1 %t4161 to i64
  %t4163 = icmp ne i64 %t4162, 0
  br i1 %t4163, label %L849, label %L850
L849:
  %t4164 = load i64, ptr %slot_0
  %t4165 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4164)
  %t4166 = load i64, ptr %t4165
  store i64 %t4166, ptr %slot_5
  br label %L852
L852:
  %t4167 = load i64, ptr %slot_5
  %t4168 = add i64 0, 0
  %t4169 = icmp ne i64 %t4167, %t4168
  %t4170 = zext i1 %t4169 to i64
  %t4171 = icmp ne i64 %t4170, 0
  br i1 %t4171, label %L853, label %L854
L853:
  %t4172 = load i64, ptr %slot_5
  %t4173 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t4172)
  %t4174 = load i64, ptr %t4173
  %t4175 = add i64 0, 2
  %t4176 = call i64 @s1_fn_check_expr_type(i64 %t4174, i64 %t4175)
  %t4177 = load i64, ptr %slot_5
  %t4178 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t4177)
  %t4179 = load i64, ptr %t4178
  store i64 %t4179, ptr %slot_5
  br label %L852
L854:
  %t4180 = add i64 0, 5
  ret i64 %t4180
L850:
  br label %L851
L851:
  %t4181 = load i64, ptr %slot_1
  %t4182 = add i64 0, 24
  %t4183 = icmp eq i64 %t4181, %t4182
  %t4184 = zext i1 %t4183 to i64
  %t4185 = icmp ne i64 %t4184, 0
  br i1 %t4185, label %L855, label %L856
L855:
  %t4186 = add i64 0, 0
  %t4187 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t4186)
  %t4188 = load i64, ptr %t4187
  store i64 %t4188, ptr %slot_6
  %t4189 = add i64 0, 0
  %t4190 = add i64 0, 2
  %t4191 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t4189)
  store i64 %t4190, ptr %t4191
  %t4192 = load i64, ptr %slot_0
  %t4193 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4192)
  %t4194 = load i64, ptr %t4193
  store i64 %t4194, ptr %slot_7
  %t4195 = load i64, ptr %slot_7
  %t4196 = call i64 @s1_fn_check_expr(i64 %t4195)
  store i64 %t4196, ptr %slot_8
  %t4197 = add i64 0, 0
  %t4198 = load i64, ptr %slot_6
  %t4199 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t4197)
  store i64 %t4198, ptr %t4199
  %t4200 = load i64, ptr %slot_0
  %t4201 = load i64, ptr %slot_7
  %t4202 = call i64 @s1_fn_fold(i64 %t4201)
  %t4203 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4200)
  store i64 %t4202, ptr %t4203
  %t4204 = load i64, ptr %slot_8
  %t4205 = add i64 0, 2
  %t4206 = icmp eq i64 %t4204, %t4205
  %t4207 = zext i1 %t4206 to i64
  %t4208 = icmp ne i64 %t4207, 0
  br i1 %t4208, label %L858, label %L859
L858:
  %t4209 = load i64, ptr %slot_0
  %t4210 = add i64 0, 1
  %t4211 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4209)
  store i64 %t4210, ptr %t4211
  br label %L860
L859:
  %t4212 = load i64, ptr %slot_0
  %t4213 = add i64 0, 9
  %t4214 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4212)
  store i64 %t4213, ptr %t4214
  br label %L860
L860:
  %t4215 = load i64, ptr %slot_8
  ret i64 %t4215
L856:
  br label %L857
L857:
  %t4216 = load i64, ptr %slot_1
  %t4217 = add i64 0, 2
  %t4218 = icmp ne i64 %t4216, %t4217
  %t4219 = zext i1 %t4218 to i64
  %t4220 = icmp ne i64 %t4219, 0
  br i1 %t4220, label %L861, label %L862
L861:
  %t4221 = load i64, ptr %slot_1
  %t4222 = add i64 0, 22
  %t4223 = icmp ne i64 %t4221, %t4222
  %t4224 = zext i1 %t4223 to i64
  br label %L862
L862:
  %t4225 = phi i64 [ %t4219, %L857 ], [ %t4224, %L861 ]
  %t4226 = icmp ne i64 %t4225, 0
  br i1 %t4226, label %L863, label %L864
L863:
  %t4227 = load i64, ptr %slot_2
  %t4228 = load i64, ptr %slot_1
  %t4229 = ptrtoint ptr @.str.432 to i64
  %t4230 = call i64 @s1_fn_refuse_kind(i64 %t4227, i64 %t4228, i64 %t4229)
  br label %L865
L864:
  br label %L865
L865:
  %t4231 = load i64, ptr %slot_2
  %t4232 = call i64 @s1_fn_sym_lookup(i64 %t4231)
  store i64 %t4232, ptr %slot_9
  %t4233 = load i64, ptr %slot_9
  %t4234 = add i64 0, 0
  %t4235 = icmp eq i64 %t4233, %t4234
  %t4236 = zext i1 %t4235 to i64
  %t4237 = icmp ne i64 %t4236, 0
  br i1 %t4237, label %L866, label %L867
L866:
  %t4238 = load i64, ptr %slot_2
  %t4239 = ptrtoint ptr @.str.433 to i64
  %t4240 = ptrtoint ptr @.str.434 to i64
  %t4241 = call i64 @s1_fn_refuse_name(i64 %t4238, i64 %t4239, i64 %t4240)
  br label %L868
L867:
  br label %L868
L868:
  %t4242 = load i64, ptr %slot_9
  %t4243 = add i64 0, 1
  %t4244 = call i64 @ax.sub(i64 %t4242, i64 %t4243)
  store i64 %t4244, ptr %slot_10
  %t4245 = load i64, ptr %slot_0
  %t4246 = load i64, ptr %slot_10
  %t4247 = call ptr @ax.cell(ptr @tbl.SymTab.col2, ptr @tbl.SymTab.len, i64 %t4246)
  %t4248 = load i64, ptr %t4247
  %t4249 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t4245)
  store i64 %t4248, ptr %t4249
  %t4250 = load i64, ptr %slot_1
  %t4251 = add i64 0, 22
  %t4252 = icmp eq i64 %t4250, %t4251
  %t4253 = zext i1 %t4252 to i64
  %t4254 = icmp ne i64 %t4253, 0
  br i1 %t4254, label %L869, label %L870
L869:
  %t4255 = load i64, ptr %slot_2
  %t4256 = load i64, ptr %slot_10
  %t4257 = call ptr @ax.cell(ptr @tbl.SymTab.col4, ptr @tbl.SymTab.len, i64 %t4256)
  %t4258 = load i64, ptr %t4257
  %t4259 = add i64 0, 5
  %t4260 = call i64 @s1_fn_check_type(i64 %t4255, i64 %t4258, i64 %t4259)
  %t4261 = load i64, ptr %slot_0
  %t4262 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4261)
  %t4263 = load i64, ptr %t4262
  %t4264 = add i64 0, 2
  %t4265 = call i64 @s1_fn_check_expr_type(i64 %t4263, i64 %t4264)
  %t4266 = add i64 0, 2
  ret i64 %t4266
L870:
  br label %L871
L871:
  %t4267 = load i64, ptr %slot_10
  %t4268 = call ptr @ax.cell(ptr @tbl.SymTab.col4, ptr @tbl.SymTab.len, i64 %t4267)
  %t4269 = load i64, ptr %t4268
  ret i64 %t4269
}

define i64 @s1_fn_fold(i64 %arg_0) {
L872:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4270 = load i64, ptr %slot_0
  %t4271 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4270)
  %t4272 = load i64, ptr %t4271
  store i64 %t4272, ptr %slot_1
  %t4273 = load i64, ptr %slot_1
  %t4274 = add i64 0, 1
  %t4275 = icmp eq i64 %t4273, %t4274
  %t4276 = zext i1 %t4275 to i64
  %t4277 = icmp ne i64 %t4276, 0
  br i1 %t4277, label %L874, label %L873
L873:
  %t4278 = load i64, ptr %slot_1
  %t4279 = add i64 0, 9
  %t4280 = icmp eq i64 %t4278, %t4279
  %t4281 = zext i1 %t4280 to i64
  br label %L874
L874:
  %t4282 = phi i64 [ %t4276, %L872 ], [ %t4281, %L873 ]
  %t4283 = icmp ne i64 %t4282, 0
  br i1 %t4283, label %L875, label %L876
L875:
  %t4284 = load i64, ptr %slot_0
  %t4285 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4284)
  %t4286 = load i64, ptr %t4285
  ret i64 %t4286
L876:
  br label %L877
L877:
  %t4287 = load i64, ptr %slot_1
  %t4288 = add i64 0, 6
  %t4289 = icmp eq i64 %t4287, %t4288
  %t4290 = zext i1 %t4289 to i64
  %t4291 = icmp ne i64 %t4290, 0
  br i1 %t4291, label %L878, label %L879
L878:
  %t4292 = add i64 0, 1
  %t4293 = load i64, ptr %slot_0
  %t4294 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4293)
  %t4295 = load i64, ptr %t4294
  %t4296 = call i64 @s1_fn_fold(i64 %t4295)
  %t4297 = call i64 @ax.sub(i64 %t4292, i64 %t4296)
  ret i64 %t4297
L879:
  br label %L880
L880:
  %t4298 = load i64, ptr %slot_0
  %t4299 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4298)
  %t4300 = load i64, ptr %t4299
  store i64 %t4300, ptr %slot_2
  %t4301 = load i64, ptr %slot_0
  %t4302 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4301)
  %t4303 = load i64, ptr %t4302
  store i64 %t4303, ptr %slot_3
  %t4304 = load i64, ptr %slot_0
  %t4305 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4304)
  %t4306 = load i64, ptr %t4305
  %t4307 = call i64 @s1_fn_fold(i64 %t4306)
  store i64 %t4307, ptr %slot_4
  %t4308 = load i64, ptr %slot_2
  %t4309 = add i64 0, 70
  %t4310 = icmp eq i64 %t4308, %t4309
  %t4311 = zext i1 %t4310 to i64
  %t4312 = icmp ne i64 %t4311, 0
  br i1 %t4312, label %L881, label %L882
L881:
  %t4313 = load i64, ptr %slot_4
  %t4314 = add i64 0, 0
  %t4315 = icmp eq i64 %t4313, %t4314
  %t4316 = zext i1 %t4315 to i64
  br label %L882
L882:
  %t4317 = phi i64 [ %t4311, %L880 ], [ %t4316, %L881 ]
  %t4318 = icmp ne i64 %t4317, 0
  br i1 %t4318, label %L884, label %L883
L883:
  %t4319 = load i64, ptr %slot_2
  %t4320 = add i64 0, 71
  %t4321 = icmp eq i64 %t4319, %t4320
  %t4322 = zext i1 %t4321 to i64
  %t4323 = icmp ne i64 %t4322, 0
  br i1 %t4323, label %L885, label %L886
L885:
  %t4324 = load i64, ptr %slot_4
  %t4325 = add i64 0, 1
  %t4326 = icmp eq i64 %t4324, %t4325
  %t4327 = zext i1 %t4326 to i64
  br label %L886
L886:
  %t4328 = phi i64 [ %t4322, %L883 ], [ %t4327, %L885 ]
  br label %L884
L884:
  %t4329 = phi i64 [ %t4317, %L882 ], [ %t4328, %L886 ]
  %t4330 = icmp ne i64 %t4329, 0
  br i1 %t4330, label %L887, label %L888
L887:
  %t4331 = load i64, ptr %slot_4
  ret i64 %t4331
L888:
  br label %L889
L889:
  %t4332 = load i64, ptr %slot_0
  %t4333 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4332)
  %t4334 = load i64, ptr %t4333
  %t4335 = call i64 @s1_fn_fold(i64 %t4334)
  store i64 %t4335, ptr %slot_5
  %t4336 = load i64, ptr %slot_2
  %t4337 = add i64 0, 70
  %t4338 = icmp eq i64 %t4336, %t4337
  %t4339 = zext i1 %t4338 to i64
  %t4340 = icmp ne i64 %t4339, 0
  br i1 %t4340, label %L891, label %L890
L890:
  %t4341 = load i64, ptr %slot_2
  %t4342 = add i64 0, 71
  %t4343 = icmp eq i64 %t4341, %t4342
  %t4344 = zext i1 %t4343 to i64
  br label %L891
L891:
  %t4345 = phi i64 [ %t4339, %L889 ], [ %t4344, %L890 ]
  %t4346 = icmp ne i64 %t4345, 0
  br i1 %t4346, label %L892, label %L893
L892:
  %t4347 = load i64, ptr %slot_5
  ret i64 %t4347
L893:
  br label %L894
L894:
  %t4348 = load i64, ptr %slot_2
  %t4349 = add i64 0, 40
  %t4350 = icmp eq i64 %t4348, %t4349
  %t4351 = zext i1 %t4350 to i64
  %t4352 = icmp ne i64 %t4351, 0
  br i1 %t4352, label %L895, label %L896
L895:
  %t4353 = load i64, ptr %slot_4
  %t4354 = add i64 0, 18446744073709551615
  %t4355 = load i64, ptr %slot_5
  %t4356 = call i64 @ax.sub(i64 %t4354, i64 %t4355)
  %t4357 = icmp ugt i64 %t4353, %t4356
  %t4358 = zext i1 %t4357 to i64
  br label %L896
L896:
  %t4359 = phi i64 [ %t4351, %L894 ], [ %t4358, %L895 ]
  %t4360 = icmp ne i64 %t4359, 0
  br i1 %t4360, label %L898, label %L897
L897:
  %t4361 = load i64, ptr %slot_2
  %t4362 = add i64 0, 41
  %t4363 = icmp eq i64 %t4361, %t4362
  %t4364 = zext i1 %t4363 to i64
  %t4365 = icmp ne i64 %t4364, 0
  br i1 %t4365, label %L899, label %L900
L899:
  %t4366 = load i64, ptr %slot_4
  %t4367 = load i64, ptr %slot_5
  %t4368 = icmp ult i64 %t4366, %t4367
  %t4369 = zext i1 %t4368 to i64
  br label %L900
L900:
  %t4370 = phi i64 [ %t4364, %L897 ], [ %t4369, %L899 ]
  br label %L898
L898:
  %t4371 = phi i64 [ %t4359, %L896 ], [ %t4370, %L900 ]
  %t4372 = icmp ne i64 %t4371, 0
  br i1 %t4372, label %L902, label %L901
L901:
  %t4373 = load i64, ptr %slot_2
  %t4374 = add i64 0, 42
  %t4375 = icmp eq i64 %t4373, %t4374
  %t4376 = zext i1 %t4375 to i64
  %t4377 = icmp ne i64 %t4376, 0
  br i1 %t4377, label %L903, label %L904
L903:
  %t4378 = load i64, ptr %slot_5
  %t4379 = add i64 0, 0
  %t4380 = icmp ne i64 %t4378, %t4379
  %t4381 = zext i1 %t4380 to i64
  br label %L904
L904:
  %t4382 = phi i64 [ %t4376, %L901 ], [ %t4381, %L903 ]
  %t4383 = icmp ne i64 %t4382, 0
  br i1 %t4383, label %L905, label %L906
L905:
  %t4384 = load i64, ptr %slot_4
  %t4385 = add i64 0, 18446744073709551615
  %t4386 = load i64, ptr %slot_5
  %t4387 = call i64 @ax.div(i64 %t4385, i64 %t4386)
  %t4388 = icmp ugt i64 %t4384, %t4387
  %t4389 = zext i1 %t4388 to i64
  br label %L906
L906:
  %t4390 = phi i64 [ %t4382, %L904 ], [ %t4389, %L905 ]
  br label %L902
L902:
  %t4391 = phi i64 [ %t4371, %L898 ], [ %t4390, %L906 ]
  %t4392 = icmp ne i64 %t4391, 0
  br i1 %t4392, label %L907, label %L908
L907:
  %t4393 = load i64, ptr %slot_3
  %t4394 = ptrtoint ptr @.str.435 to i64
  %t4395 = call i64 @s1_fn_refuse(i64 %t4393, i64 %t4394)
  br label %L909
L908:
  br label %L909
L909:
  %t4396 = load i64, ptr %slot_2
  %t4397 = add i64 0, 43
  %t4398 = icmp eq i64 %t4396, %t4397
  %t4399 = zext i1 %t4398 to i64
  %t4400 = icmp ne i64 %t4399, 0
  br i1 %t4400, label %L911, label %L910
L910:
  %t4401 = load i64, ptr %slot_2
  %t4402 = add i64 0, 44
  %t4403 = icmp eq i64 %t4401, %t4402
  %t4404 = zext i1 %t4403 to i64
  br label %L911
L911:
  %t4405 = phi i64 [ %t4399, %L909 ], [ %t4404, %L910 ]
  %t4406 = icmp ne i64 %t4405, 0
  br i1 %t4406, label %L912, label %L913
L912:
  %t4407 = load i64, ptr %slot_5
  %t4408 = add i64 0, 0
  %t4409 = icmp eq i64 %t4407, %t4408
  %t4410 = zext i1 %t4409 to i64
  br label %L913
L913:
  %t4411 = phi i64 [ %t4405, %L911 ], [ %t4410, %L912 ]
  %t4412 = icmp ne i64 %t4411, 0
  br i1 %t4412, label %L914, label %L915
L914:
  %t4413 = load i64, ptr %slot_3
  %t4414 = ptrtoint ptr @.str.436 to i64
  %t4415 = call i64 @s1_fn_refuse(i64 %t4413, i64 %t4414)
  br label %L916
L915:
  br label %L916
L916:
  %t4416 = load i64, ptr %slot_2
  %t4417 = add i64 0, 40
  %t4418 = icmp eq i64 %t4416, %t4417
  %t4419 = zext i1 %t4418 to i64
  %t4420 = icmp ne i64 %t4419, 0
  br i1 %t4420, label %L917, label %L918
L917:
  %t4421 = load i64, ptr %slot_4
  %t4422 = load i64, ptr %slot_5
  %t4423 = call i64 @ax.add(i64 %t4421, i64 %t4422)
  ret i64 %t4423
L918:
  br label %L919
L919:
  %t4424 = load i64, ptr %slot_2
  %t4425 = add i64 0, 41
  %t4426 = icmp eq i64 %t4424, %t4425
  %t4427 = zext i1 %t4426 to i64
  %t4428 = icmp ne i64 %t4427, 0
  br i1 %t4428, label %L920, label %L921
L920:
  %t4429 = load i64, ptr %slot_4
  %t4430 = load i64, ptr %slot_5
  %t4431 = call i64 @ax.sub(i64 %t4429, i64 %t4430)
  ret i64 %t4431
L921:
  br label %L922
L922:
  %t4432 = load i64, ptr %slot_2
  %t4433 = add i64 0, 42
  %t4434 = icmp eq i64 %t4432, %t4433
  %t4435 = zext i1 %t4434 to i64
  %t4436 = icmp ne i64 %t4435, 0
  br i1 %t4436, label %L923, label %L924
L923:
  %t4437 = load i64, ptr %slot_4
  %t4438 = load i64, ptr %slot_5
  %t4439 = call i64 @ax.mul(i64 %t4437, i64 %t4438)
  ret i64 %t4439
L924:
  br label %L925
L925:
  %t4440 = load i64, ptr %slot_2
  %t4441 = add i64 0, 43
  %t4442 = icmp eq i64 %t4440, %t4441
  %t4443 = zext i1 %t4442 to i64
  %t4444 = icmp ne i64 %t4443, 0
  br i1 %t4444, label %L926, label %L927
L926:
  %t4445 = load i64, ptr %slot_4
  %t4446 = load i64, ptr %slot_5
  %t4447 = call i64 @ax.div(i64 %t4445, i64 %t4446)
  ret i64 %t4447
L927:
  br label %L928
L928:
  %t4448 = load i64, ptr %slot_2
  %t4449 = add i64 0, 44
  %t4450 = icmp eq i64 %t4448, %t4449
  %t4451 = zext i1 %t4450 to i64
  %t4452 = icmp ne i64 %t4451, 0
  br i1 %t4452, label %L929, label %L930
L929:
  %t4453 = load i64, ptr %slot_4
  %t4454 = load i64, ptr %slot_5
  %t4455 = call i64 @ax.rem(i64 %t4453, i64 %t4454)
  ret i64 %t4455
L930:
  br label %L931
L931:
  %t4456 = load i64, ptr %slot_2
  %t4457 = add i64 0, 60
  %t4458 = icmp eq i64 %t4456, %t4457
  %t4459 = zext i1 %t4458 to i64
  %t4460 = icmp ne i64 %t4459, 0
  br i1 %t4460, label %L932, label %L933
L932:
  %t4461 = load i64, ptr %slot_4
  %t4462 = load i64, ptr %slot_5
  %t4463 = icmp eq i64 %t4461, %t4462
  %t4464 = zext i1 %t4463 to i64
  br label %L933
L933:
  %t4465 = phi i64 [ %t4459, %L931 ], [ %t4464, %L932 ]
  %t4466 = icmp ne i64 %t4465, 0
  br i1 %t4466, label %L935, label %L934
L934:
  %t4467 = load i64, ptr %slot_2
  %t4468 = add i64 0, 61
  %t4469 = icmp eq i64 %t4467, %t4468
  %t4470 = zext i1 %t4469 to i64
  %t4471 = icmp ne i64 %t4470, 0
  br i1 %t4471, label %L936, label %L937
L936:
  %t4472 = load i64, ptr %slot_4
  %t4473 = load i64, ptr %slot_5
  %t4474 = icmp ne i64 %t4472, %t4473
  %t4475 = zext i1 %t4474 to i64
  br label %L937
L937:
  %t4476 = phi i64 [ %t4470, %L934 ], [ %t4475, %L936 ]
  br label %L935
L935:
  %t4477 = phi i64 [ %t4465, %L933 ], [ %t4476, %L937 ]
  %t4478 = icmp ne i64 %t4477, 0
  br i1 %t4478, label %L939, label %L938
L938:
  %t4479 = load i64, ptr %slot_2
  %t4480 = add i64 0, 62
  %t4481 = icmp eq i64 %t4479, %t4480
  %t4482 = zext i1 %t4481 to i64
  %t4483 = icmp ne i64 %t4482, 0
  br i1 %t4483, label %L940, label %L941
L940:
  %t4484 = load i64, ptr %slot_4
  %t4485 = load i64, ptr %slot_5
  %t4486 = icmp ult i64 %t4484, %t4485
  %t4487 = zext i1 %t4486 to i64
  br label %L941
L941:
  %t4488 = phi i64 [ %t4482, %L938 ], [ %t4487, %L940 ]
  br label %L939
L939:
  %t4489 = phi i64 [ %t4477, %L935 ], [ %t4488, %L941 ]
  %t4490 = icmp ne i64 %t4489, 0
  br i1 %t4490, label %L943, label %L942
L942:
  %t4491 = load i64, ptr %slot_2
  %t4492 = add i64 0, 63
  %t4493 = icmp eq i64 %t4491, %t4492
  %t4494 = zext i1 %t4493 to i64
  %t4495 = icmp ne i64 %t4494, 0
  br i1 %t4495, label %L944, label %L945
L944:
  %t4496 = load i64, ptr %slot_4
  %t4497 = load i64, ptr %slot_5
  %t4498 = icmp ule i64 %t4496, %t4497
  %t4499 = zext i1 %t4498 to i64
  br label %L945
L945:
  %t4500 = phi i64 [ %t4494, %L942 ], [ %t4499, %L944 ]
  br label %L943
L943:
  %t4501 = phi i64 [ %t4489, %L939 ], [ %t4500, %L945 ]
  %t4502 = icmp ne i64 %t4501, 0
  br i1 %t4502, label %L947, label %L946
L946:
  %t4503 = load i64, ptr %slot_2
  %t4504 = add i64 0, 64
  %t4505 = icmp eq i64 %t4503, %t4504
  %t4506 = zext i1 %t4505 to i64
  %t4507 = icmp ne i64 %t4506, 0
  br i1 %t4507, label %L948, label %L949
L948:
  %t4508 = load i64, ptr %slot_4
  %t4509 = load i64, ptr %slot_5
  %t4510 = icmp ugt i64 %t4508, %t4509
  %t4511 = zext i1 %t4510 to i64
  br label %L949
L949:
  %t4512 = phi i64 [ %t4506, %L946 ], [ %t4511, %L948 ]
  br label %L947
L947:
  %t4513 = phi i64 [ %t4501, %L943 ], [ %t4512, %L949 ]
  %t4514 = icmp ne i64 %t4513, 0
  br i1 %t4514, label %L951, label %L950
L950:
  %t4515 = load i64, ptr %slot_2
  %t4516 = add i64 0, 65
  %t4517 = icmp eq i64 %t4515, %t4516
  %t4518 = zext i1 %t4517 to i64
  %t4519 = icmp ne i64 %t4518, 0
  br i1 %t4519, label %L952, label %L953
L952:
  %t4520 = load i64, ptr %slot_4
  %t4521 = load i64, ptr %slot_5
  %t4522 = icmp uge i64 %t4520, %t4521
  %t4523 = zext i1 %t4522 to i64
  br label %L953
L953:
  %t4524 = phi i64 [ %t4518, %L950 ], [ %t4523, %L952 ]
  br label %L951
L951:
  %t4525 = phi i64 [ %t4513, %L947 ], [ %t4524, %L953 ]
  %t4526 = icmp ne i64 %t4525, 0
  br i1 %t4526, label %L954, label %L955
L954:
  %t4527 = add i64 0, 1
  ret i64 %t4527
L955:
  br label %L956
L956:
  %t4528 = add i64 0, 0
  ret i64 %t4528
}

define i64 @s1_fn_declare(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L957:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t4529 = load i64, ptr %slot_0
  %t4530 = call i64 @s1_fn_check_new_name(i64 %t4529)
  %t4531 = add i64 0, 0
  %t4532 = call ptr @ax.cell(ptr @tbl.State.col5, ptr @tbl.State.len, i64 %t4531)
  %t4533 = load i64, ptr %t4532
  store i64 %t4533, ptr %slot_3
  %t4534 = add i64 0, 0
  %t4535 = load i64, ptr %slot_3
  %t4536 = add i64 0, 1
  %t4537 = call i64 @ax.add(i64 %t4535, i64 %t4536)
  %t4538 = call ptr @ax.cell(ptr @tbl.State.col5, ptr @tbl.State.len, i64 %t4534)
  store i64 %t4537, ptr %t4538
  %t4539 = load i64, ptr %slot_0
  %t4540 = load i64, ptr %slot_1
  %t4541 = load i64, ptr %slot_3
  %t4542 = add i64 0, 1
  %t4543 = load i64, ptr %slot_2
  %t4544 = add i64 0, 0
  %t4545 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t4544)
  %t4546 = load i64, ptr %t4545
  %t4547 = call i64 @tbl.SymTab.insert(i64 %t4539, i64 %t4540, i64 %t4541, i64 %t4542, i64 %t4543, i64 %t4546)
  store i64 %t4547, ptr %slot_4
  %t4548 = load i64, ptr %slot_3
  ret i64 %t4548
}

define i64 @s1_fn_close_scope(i64 %arg_0) {
L958:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4549 = load i64, ptr %slot_0
  store i64 %t4549, ptr %slot_1
  br label %L959
L959:
  %t4550 = load i64, ptr %slot_1
  %t4551 = load i64, ptr @tbl.SymTab.len
  %t4552 = icmp ult i64 %t4550, %t4551
  %t4553 = zext i1 %t4552 to i64
  %t4554 = icmp ne i64 %t4553, 0
  br i1 %t4554, label %L960, label %L961
L960:
  %t4555 = load i64, ptr %slot_1
  %t4556 = add i64 0, 0
  %t4557 = call ptr @ax.cell(ptr @tbl.SymTab.col3, ptr @tbl.SymTab.len, i64 %t4555)
  store i64 %t4556, ptr %t4557
  %t4558 = load i64, ptr %slot_1
  %t4559 = add i64 0, 1
  %t4560 = call i64 @ax.add(i64 %t4558, i64 %t4559)
  store i64 %t4560, ptr %slot_1
  br label %L959
L961:
  ret i64 0
}

define i64 @s1_fn_check_let(i64 %arg_0) {
L962:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4561 = load i64, ptr %slot_0
  %t4562 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4561)
  %t4563 = load i64, ptr %t4562
  store i64 %t4563, ptr %slot_1
  %t4564 = load i64, ptr %slot_1
  %t4565 = call i64 @s1_fn_check_expr(i64 %t4564)
  store i64 %t4565, ptr %slot_2
  %t4566 = load i64, ptr %slot_0
  %t4567 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4566)
  %t4568 = load i64, ptr %t4567
  store i64 %t4568, ptr %slot_3
  %t4569 = load i64, ptr %slot_2
  %t4570 = add i64 0, 1
  %t4571 = icmp eq i64 %t4569, %t4570
  %t4572 = zext i1 %t4571 to i64
  %t4573 = icmp ne i64 %t4572, 0
  br i1 %t4573, label %L963, label %L964
L963:
  %t4574 = load i64, ptr %slot_3
  %t4575 = ptrtoint ptr @.str.437 to i64
  %t4576 = ptrtoint ptr @.str.438 to i64
  %t4577 = call i64 @s1_fn_refuse_name(i64 %t4574, i64 %t4575, i64 %t4576)
  br label %L965
L964:
  br label %L965
L965:
  %t4578 = load i64, ptr %slot_0
  %t4579 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4578)
  %t4580 = load i64, ptr %t4579
  %t4581 = add i64 0, 0
  %t4582 = icmp ne i64 %t4580, %t4581
  %t4583 = zext i1 %t4582 to i64
  %t4584 = icmp ne i64 %t4583, 0
  br i1 %t4584, label %L966, label %L967
L966:
  %t4585 = load i64, ptr %slot_1
  %t4586 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4585)
  %t4587 = load i64, ptr %t4586
  %t4588 = load i64, ptr %slot_2
  %t4589 = load i64, ptr %slot_0
  %t4590 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4589)
  %t4591 = load i64, ptr %t4590
  %t4592 = call i64 @s1_fn_check_type(i64 %t4587, i64 %t4588, i64 %t4591)
  br label %L968
L967:
  br label %L968
L968:
  %t4593 = load i64, ptr %slot_2
  %t4594 = add i64 0, 5
  %t4595 = icmp eq i64 %t4593, %t4594
  %t4596 = zext i1 %t4595 to i64
  %t4597 = icmp ne i64 %t4596, 0
  br i1 %t4597, label %L970, label %L969
L969:
  %t4598 = load i64, ptr %slot_2
  %t4599 = add i64 0, 6
  %t4600 = icmp eq i64 %t4598, %t4599
  %t4601 = zext i1 %t4600 to i64
  br label %L970
L970:
  %t4602 = phi i64 [ %t4596, %L968 ], [ %t4601, %L969 ]
  %t4603 = icmp ne i64 %t4602, 0
  br i1 %t4603, label %L971, label %L972
L971:
  %t4604 = load i64, ptr %slot_1
  %t4605 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4604)
  %t4606 = load i64, ptr %t4605
  %t4607 = add i64 0, 2
  %t4608 = icmp eq i64 %t4606, %t4607
  %t4609 = zext i1 %t4608 to i64
  br label %L972
L972:
  %t4610 = phi i64 [ %t4602, %L970 ], [ %t4609, %L971 ]
  %t4611 = icmp ne i64 %t4610, 0
  br i1 %t4611, label %L973, label %L974
L973:
  %t4612 = load i64, ptr %slot_3
  %t4613 = ptrtoint ptr @.str.439 to i64
  %t4614 = ptrtoint ptr @.str.440 to i64
  %t4615 = call i64 @s1_fn_refuse_name(i64 %t4612, i64 %t4613, i64 %t4614)
  br label %L975
L974:
  br label %L975
L975:
  %t4616 = load i64, ptr %slot_0
  %t4617 = load i64, ptr %slot_3
  %t4618 = load i64, ptr %slot_0
  %t4619 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4618)
  %t4620 = load i64, ptr %t4619
  %t4621 = load i64, ptr %slot_2
  %t4622 = call i64 @s1_fn_declare(i64 %t4617, i64 %t4620, i64 %t4621)
  %t4623 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t4616)
  store i64 %t4622, ptr %t4623
  ret i64 0
}

define i64 @s1_fn_check_assignment(i64 %arg_0) {
L976:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4624 = load i64, ptr %slot_0
  %t4625 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4624)
  %t4626 = load i64, ptr %t4625
  store i64 %t4626, ptr %slot_1
  %t4627 = load i64, ptr %slot_1
  %t4628 = call i64 @s1_fn_sym_lookup(i64 %t4627)
  store i64 %t4628, ptr %slot_2
  %t4629 = load i64, ptr %slot_2
  %t4630 = add i64 0, 0
  %t4631 = icmp eq i64 %t4629, %t4630
  %t4632 = zext i1 %t4631 to i64
  %t4633 = icmp ne i64 %t4632, 0
  br i1 %t4633, label %L977, label %L978
L977:
  %t4634 = load i64, ptr %slot_1
  %t4635 = ptrtoint ptr @.str.441 to i64
  %t4636 = ptrtoint ptr @.str.442 to i64
  %t4637 = call i64 @s1_fn_refuse_name(i64 %t4634, i64 %t4635, i64 %t4636)
  br label %L979
L978:
  br label %L979
L979:
  %t4638 = load i64, ptr %slot_2
  %t4639 = add i64 0, 1
  %t4640 = call i64 @ax.sub(i64 %t4638, i64 %t4639)
  store i64 %t4640, ptr %slot_3
  %t4641 = load i64, ptr %slot_3
  %t4642 = call ptr @ax.cell(ptr @tbl.SymTab.col1, ptr @tbl.SymTab.len, i64 %t4641)
  %t4643 = load i64, ptr %t4642
  %t4644 = add i64 0, 0
  %t4645 = icmp eq i64 %t4643, %t4644
  %t4646 = zext i1 %t4645 to i64
  %t4647 = icmp ne i64 %t4646, 0
  br i1 %t4647, label %L980, label %L981
L980:
  %t4648 = load i64, ptr %slot_1
  %t4649 = ptrtoint ptr @.str.443 to i64
  %t4650 = ptrtoint ptr @.str.444 to i64
  %t4651 = call i64 @s1_fn_refuse_name(i64 %t4648, i64 %t4649, i64 %t4650)
  br label %L982
L981:
  br label %L982
L982:
  %t4652 = load i64, ptr %slot_3
  %t4653 = call ptr @ax.cell(ptr @tbl.SymTab.col4, ptr @tbl.SymTab.len, i64 %t4652)
  %t4654 = load i64, ptr %t4653
  store i64 %t4654, ptr %slot_4
  %t4655 = load i64, ptr %slot_4
  %t4656 = add i64 0, 5
  %t4657 = icmp eq i64 %t4655, %t4656
  %t4658 = zext i1 %t4657 to i64
  %t4659 = icmp ne i64 %t4658, 0
  br i1 %t4659, label %L984, label %L983
L983:
  %t4660 = load i64, ptr %slot_4
  %t4661 = add i64 0, 6
  %t4662 = icmp eq i64 %t4660, %t4661
  %t4663 = zext i1 %t4662 to i64
  br label %L984
L984:
  %t4664 = phi i64 [ %t4658, %L982 ], [ %t4663, %L983 ]
  %t4665 = icmp ne i64 %t4664, 0
  br i1 %t4665, label %L985, label %L986
L985:
  %t4666 = load i64, ptr %slot_1
  %t4667 = ptrtoint ptr @.str.445 to i64
  %t4668 = ptrtoint ptr @.str.446 to i64
  %t4669 = call i64 @s1_fn_refuse_name(i64 %t4666, i64 %t4667, i64 %t4668)
  br label %L987
L986:
  br label %L987
L987:
  %t4670 = load i64, ptr %slot_4
  %t4671 = add i64 0, 4
  %t4672 = icmp eq i64 %t4670, %t4671
  %t4673 = zext i1 %t4672 to i64
  %t4674 = icmp ne i64 %t4673, 0
  br i1 %t4674, label %L988, label %L989
L988:
  %t4675 = load i64, ptr %slot_3
  %t4676 = call ptr @ax.cell(ptr @tbl.SymTab.col5, ptr @tbl.SymTab.len, i64 %t4675)
  %t4677 = load i64, ptr %t4676
  %t4678 = add i64 0, 0
  %t4679 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t4678)
  %t4680 = load i64, ptr %t4679
  %t4681 = icmp ult i64 %t4677, %t4680
  %t4682 = zext i1 %t4681 to i64
  br label %L989
L989:
  %t4683 = phi i64 [ %t4673, %L987 ], [ %t4682, %L988 ]
  %t4684 = icmp ne i64 %t4683, 0
  br i1 %t4684, label %L990, label %L991
L990:
  %t4685 = load i64, ptr %slot_1
  %t4686 = ptrtoint ptr @.str.447 to i64
  %t4687 = ptrtoint ptr @.str.448 to i64
  %t4688 = call i64 @s1_fn_refuse_name(i64 %t4685, i64 %t4686, i64 %t4687)
  br label %L992
L991:
  br label %L992
L992:
  %t4689 = load i64, ptr %slot_0
  %t4690 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4689)
  %t4691 = load i64, ptr %t4690
  %t4692 = load i64, ptr %slot_4
  %t4693 = call i64 @s1_fn_check_expr_type(i64 %t4691, i64 %t4692)
  %t4694 = load i64, ptr %slot_0
  %t4695 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4694)
  %t4696 = load i64, ptr %t4695
  %t4697 = load i64, ptr %slot_4
  %t4698 = call i64 @s1_fn_check_expr_type(i64 %t4696, i64 %t4697)
  %t4699 = load i64, ptr %slot_0
  %t4700 = load i64, ptr %slot_3
  %t4701 = call ptr @ax.cell(ptr @tbl.SymTab.col2, ptr @tbl.SymTab.len, i64 %t4700)
  %t4702 = load i64, ptr %t4701
  %t4703 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t4699)
  store i64 %t4702, ptr %t4703
  ret i64 0
}

define i64 @s1_fn_check_stmt(i64 %arg_0) {
L993:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4704 = load i64, ptr %slot_0
  %t4705 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t4704)
  %t4706 = load i64, ptr %t4705
  store i64 %t4706, ptr %slot_1
  %t4707 = load i64, ptr %slot_0
  %t4708 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4707)
  %t4709 = load i64, ptr %t4708
  store i64 %t4709, ptr %slot_2
  %t4710 = load i64, ptr %slot_1
  %t4711 = add i64 0, 10
  %t4712 = icmp eq i64 %t4710, %t4711
  %t4713 = zext i1 %t4712 to i64
  %t4714 = icmp ne i64 %t4713, 0
  br i1 %t4714, label %L994, label %L995
L994:
  %t4715 = load i64, ptr %slot_0
  %t4716 = call i64 @s1_fn_check_let(i64 %t4715)
  %t4717 = add i64 0, 0
  ret i64 %t4717
L995:
  br label %L996
L996:
  %t4718 = load i64, ptr %slot_1
  %t4719 = add i64 0, 11
  %t4720 = icmp eq i64 %t4718, %t4719
  %t4721 = zext i1 %t4720 to i64
  %t4722 = icmp ne i64 %t4721, 0
  br i1 %t4722, label %L997, label %L998
L997:
  %t4723 = load i64, ptr %slot_0
  %t4724 = call i64 @s1_fn_check_assignment(i64 %t4723)
  %t4725 = add i64 0, 0
  ret i64 %t4725
L998:
  br label %L999
L999:
  %t4726 = load i64, ptr %slot_1
  %t4727 = add i64 0, 12
  %t4728 = icmp eq i64 %t4726, %t4727
  %t4729 = zext i1 %t4728 to i64
  %t4730 = icmp ne i64 %t4729, 0
  br i1 %t4730, label %L1000, label %L1001
L1000:
  %t4731 = add i64 0, 0
  %t4732 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t4731)
  %t4733 = load i64, ptr %t4732
  %t4734 = add i64 0, 0
  %t4735 = icmp ugt i64 %t4733, %t4734
  %t4736 = zext i1 %t4735 to i64
  %t4737 = icmp ne i64 %t4736, 0
  br i1 %t4737, label %L1003, label %L1004
L1003:
  %t4738 = load i64, ptr %slot_2
  %t4739 = ptrtoint ptr @.str.449 to i64
  %t4740 = call i64 @s1_fn_refuse(i64 %t4738, i64 %t4739)
  br label %L1005
L1004:
  br label %L1005
L1005:
  %t4741 = add i64 0, 0
  %t4742 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t4741)
  %t4743 = load i64, ptr %t4742
  %t4744 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t4743)
  %t4745 = load i64, ptr %t4744
  store i64 %t4745, ptr %slot_3
  %t4746 = load i64, ptr %slot_0
  %t4747 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4746)
  %t4748 = load i64, ptr %t4747
  %t4749 = add i64 0, 0
  %t4750 = icmp ne i64 %t4748, %t4749
  %t4751 = zext i1 %t4750 to i64
  %t4752 = icmp ne i64 %t4751, 0
  br i1 %t4752, label %L1006, label %L1007
L1006:
  %t4753 = load i64, ptr %slot_3
  %t4754 = add i64 0, 1
  %t4755 = icmp eq i64 %t4753, %t4754
  %t4756 = zext i1 %t4755 to i64
  %t4757 = icmp ne i64 %t4756, 0
  br i1 %t4757, label %L1009, label %L1010
L1009:
  %t4758 = load i64, ptr %slot_2
  %t4759 = ptrtoint ptr @.str.450 to i64
  %t4760 = call i64 @s1_fn_refuse(i64 %t4758, i64 %t4759)
  br label %L1011
L1010:
  br label %L1011
L1011:
  %t4761 = load i64, ptr %slot_0
  %t4762 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4761)
  %t4763 = load i64, ptr %t4762
  %t4764 = load i64, ptr %slot_3
  %t4765 = call i64 @s1_fn_check_expr_type(i64 %t4763, i64 %t4764)
  br label %L1008
L1007:
  %t4766 = load i64, ptr %slot_2
  %t4767 = add i64 0, 1
  %t4768 = load i64, ptr %slot_3
  %t4769 = call i64 @s1_fn_check_type(i64 %t4766, i64 %t4767, i64 %t4768)
  br label %L1008
L1008:
  %t4770 = add i64 0, 1
  ret i64 %t4770
L1001:
  br label %L1002
L1002:
  %t4771 = load i64, ptr %slot_1
  %t4772 = add i64 0, 13
  %t4773 = icmp eq i64 %t4771, %t4772
  %t4774 = zext i1 %t4773 to i64
  %t4775 = icmp ne i64 %t4774, 0
  br i1 %t4775, label %L1012, label %L1013
L1012:
  %t4776 = load i64, ptr %slot_0
  %t4777 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4776)
  %t4778 = load i64, ptr %t4777
  %t4779 = add i64 0, 3
  %t4780 = call i64 @s1_fn_check_expr_type(i64 %t4778, i64 %t4779)
  %t4781 = load i64, ptr %slot_0
  %t4782 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4781)
  %t4783 = load i64, ptr %t4782
  %t4784 = call i64 @s1_fn_check_block(i64 %t4783)
  store i64 %t4784, ptr %slot_4
  %t4785 = load i64, ptr %slot_0
  %t4786 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4785)
  %t4787 = load i64, ptr %t4786
  %t4788 = add i64 0, 0
  %t4789 = icmp eq i64 %t4787, %t4788
  %t4790 = zext i1 %t4789 to i64
  %t4791 = icmp ne i64 %t4790, 0
  br i1 %t4791, label %L1015, label %L1016
L1015:
  %t4792 = add i64 0, 0
  ret i64 %t4792
L1016:
  br label %L1017
L1017:
  %t4793 = load i64, ptr %slot_0
  %t4794 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4793)
  %t4795 = load i64, ptr %t4794
  %t4796 = call i64 @s1_fn_check_block(i64 %t4795)
  store i64 %t4796, ptr %slot_5
  %t4797 = load i64, ptr %slot_4
  %t4798 = icmp ne i64 %t4797, 0
  br i1 %t4798, label %L1018, label %L1019
L1018:
  %t4799 = load i64, ptr %slot_5
  br label %L1019
L1019:
  %t4800 = phi i64 [ %t4797, %L1017 ], [ %t4799, %L1018 ]
  ret i64 %t4800
L1013:
  br label %L1014
L1014:
  %t4801 = load i64, ptr %slot_1
  %t4802 = add i64 0, 14
  %t4803 = icmp eq i64 %t4801, %t4802
  %t4804 = zext i1 %t4803 to i64
  %t4805 = icmp ne i64 %t4804, 0
  br i1 %t4805, label %L1020, label %L1021
L1020:
  %t4806 = load i64, ptr %slot_0
  %t4807 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4806)
  %t4808 = load i64, ptr %t4807
  %t4809 = add i64 0, 3
  %t4810 = call i64 @s1_fn_check_expr_type(i64 %t4808, i64 %t4809)
  %t4811 = load i64, ptr %slot_0
  %t4812 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4811)
  %t4813 = load i64, ptr %t4812
  %t4814 = call i64 @s1_fn_check_block(i64 %t4813)
  store i64 %t4814, ptr %slot_6
  %t4815 = add i64 0, 0
  ret i64 %t4815
L1021:
  br label %L1022
L1022:
  %t4816 = load i64, ptr %slot_1
  %t4817 = add i64 0, 15
  %t4818 = icmp eq i64 %t4816, %t4817
  %t4819 = zext i1 %t4818 to i64
  %t4820 = icmp ne i64 %t4819, 0
  br i1 %t4820, label %L1023, label %L1024
L1023:
  %t4821 = load i64, ptr %slot_0
  %t4822 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4821)
  %t4823 = load i64, ptr %t4822
  %t4824 = call i64 @s1_fn_check_expr(i64 %t4823)
  store i64 %t4824, ptr %slot_7
  %t4825 = add i64 0, 0
  ret i64 %t4825
L1024:
  br label %L1025
L1025:
  %t4826 = load i64, ptr %slot_1
  %t4827 = add i64 0, 16
  %t4828 = icmp eq i64 %t4826, %t4827
  %t4829 = zext i1 %t4828 to i64
  %t4830 = icmp ne i64 %t4829, 0
  br i1 %t4830, label %L1026, label %L1027
L1026:
  %t4831 = load i64, ptr %slot_0
  %t4832 = load i64, ptr %slot_0
  %t4833 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t4832)
  %t4834 = load i64, ptr %t4833
  %t4835 = call i64 @s1_fn_check_column(i64 %t4831, i64 %t4834)
  store i64 %t4835, ptr %slot_8
  %t4836 = load i64, ptr %slot_0
  %t4837 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4836)
  %t4838 = load i64, ptr %t4837
  %t4839 = add i64 0, 50
  %t4840 = icmp ne i64 %t4838, %t4839
  %t4841 = zext i1 %t4840 to i64
  %t4842 = icmp ne i64 %t4841, 0
  br i1 %t4842, label %L1029, label %L1030
L1029:
  %t4843 = load i64, ptr %slot_2
  %t4844 = load i64, ptr %slot_8
  %t4845 = add i64 0, 2
  %t4846 = call i64 @s1_fn_check_type(i64 %t4843, i64 %t4844, i64 %t4845)
  br label %L1031
L1030:
  br label %L1031
L1031:
  %t4847 = load i64, ptr %slot_0
  %t4848 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t4847)
  %t4849 = load i64, ptr %t4848
  %t4850 = load i64, ptr %slot_8
  %t4851 = call i64 @s1_fn_check_expr_type(i64 %t4849, i64 %t4850)
  %t4852 = add i64 0, 0
  ret i64 %t4852
L1027:
  br label %L1028
L1028:
  %t4853 = load i64, ptr %slot_1
  %t4854 = add i64 0, 17
  %t4855 = icmp ne i64 %t4853, %t4854
  %t4856 = zext i1 %t4855 to i64
  %t4857 = icmp ne i64 %t4856, 0
  br i1 %t4857, label %L1032, label %L1033
L1032:
  %t4858 = load i64, ptr %slot_2
  %t4859 = load i64, ptr %slot_1
  %t4860 = ptrtoint ptr @.str.451 to i64
  %t4861 = call i64 @s1_fn_refuse_kind(i64 %t4858, i64 %t4859, i64 %t4860)
  br label %L1034
L1033:
  br label %L1034
L1034:
  %t4862 = add i64 0, 0
  %t4863 = add i64 0, 1
  %t4864 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t4862)
  %t4865 = load i64, ptr %t4864
  %t4866 = call i64 @ax.add(i64 %t4865, i64 %t4863)
  store i64 %t4866, ptr %t4864
  %t4867 = load i64, ptr %slot_0
  %t4868 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4867)
  %t4869 = load i64, ptr %t4868
  %t4870 = call i64 @s1_fn_check_block(i64 %t4869)
  store i64 %t4870, ptr %slot_9
  %t4871 = add i64 0, 0
  %t4872 = add i64 0, 1
  %t4873 = call ptr @ax.cell(ptr @tbl.State.col7, ptr @tbl.State.len, i64 %t4871)
  %t4874 = load i64, ptr %t4873
  %t4875 = call i64 @ax.sub(i64 %t4874, i64 %t4872)
  store i64 %t4875, ptr %t4873
  %t4876 = add i64 0, 0
  ret i64 %t4876
}

define i64 @s1_fn_check_stmts(i64 %arg_0) {
L1035:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4877 = add i64 0, 0
  store i64 %t4877, ptr %slot_1
  %t4878 = load i64, ptr %slot_0
  %t4879 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t4878)
  %t4880 = load i64, ptr %t4879
  store i64 %t4880, ptr %slot_2
  br label %L1036
L1036:
  %t4881 = load i64, ptr %slot_2
  %t4882 = add i64 0, 0
  %t4883 = icmp ne i64 %t4881, %t4882
  %t4884 = zext i1 %t4883 to i64
  %t4885 = icmp ne i64 %t4884, 0
  br i1 %t4885, label %L1037, label %L1038
L1037:
  %t4886 = load i64, ptr %slot_2
  %t4887 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t4886)
  %t4888 = load i64, ptr %t4887
  store i64 %t4888, ptr %slot_3
  %t4889 = load i64, ptr %slot_1
  %t4890 = icmp ne i64 %t4889, 0
  br i1 %t4890, label %L1039, label %L1040
L1039:
  %t4891 = load i64, ptr %slot_3
  %t4892 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4891)
  %t4893 = load i64, ptr %t4892
  %t4894 = ptrtoint ptr @.str.452 to i64
  %t4895 = call i64 @s1_fn_refuse(i64 %t4893, i64 %t4894)
  br label %L1041
L1040:
  br label %L1041
L1041:
  %t4896 = load i64, ptr %slot_3
  %t4897 = call i64 @s1_fn_check_stmt(i64 %t4896)
  store i64 %t4897, ptr %slot_1
  %t4898 = load i64, ptr %slot_2
  %t4899 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t4898)
  %t4900 = load i64, ptr %t4899
  store i64 %t4900, ptr %slot_2
  br label %L1036
L1038:
  %t4901 = load i64, ptr %slot_1
  %t4902 = icmp ne i64 %t4901, 0
  br i1 %t4902, label %L1042, label %L1043
L1042:
  %t4903 = load i64, ptr %slot_0
  %t4904 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4903)
  %t4905 = load i64, ptr %t4904
  %t4906 = add i64 0, 0
  %t4907 = icmp ne i64 %t4905, %t4906
  %t4908 = zext i1 %t4907 to i64
  br label %L1043
L1043:
  %t4909 = phi i64 [ %t4901, %L1038 ], [ %t4908, %L1042 ]
  %t4910 = icmp ne i64 %t4909, 0
  br i1 %t4910, label %L1044, label %L1045
L1044:
  %t4911 = load i64, ptr %slot_0
  %t4912 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4911)
  %t4913 = load i64, ptr %t4912
  %t4914 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4913)
  %t4915 = load i64, ptr %t4914
  %t4916 = ptrtoint ptr @.str.453 to i64
  %t4917 = call i64 @s1_fn_refuse(i64 %t4915, i64 %t4916)
  br label %L1046
L1045:
  br label %L1046
L1046:
  %t4918 = load i64, ptr %slot_1
  ret i64 %t4918
}

define i64 @s1_fn_check_block(i64 %arg_0) {
L1047:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4919 = load i64, ptr @tbl.SymTab.len
  store i64 %t4919, ptr %slot_1
  %t4920 = load i64, ptr %slot_0
  %t4921 = call i64 @s1_fn_check_stmts(i64 %t4920)
  store i64 %t4921, ptr %slot_2
  %t4922 = load i64, ptr %slot_0
  %t4923 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4922)
  %t4924 = load i64, ptr %t4923
  store i64 %t4924, ptr %slot_3
  %t4925 = load i64, ptr %slot_3
  %t4926 = add i64 0, 0
  %t4927 = icmp ne i64 %t4925, %t4926
  %t4928 = zext i1 %t4927 to i64
  %t4929 = icmp ne i64 %t4928, 0
  br i1 %t4929, label %L1048, label %L1049
L1048:
  %t4930 = load i64, ptr %slot_3
  %t4931 = call i64 @s1_fn_check_expr(i64 %t4930)
  %t4932 = add i64 0, 1
  %t4933 = icmp ne i64 %t4931, %t4932
  %t4934 = zext i1 %t4933 to i64
  br label %L1049
L1049:
  %t4935 = phi i64 [ %t4928, %L1047 ], [ %t4934, %L1048 ]
  %t4936 = icmp ne i64 %t4935, 0
  br i1 %t4936, label %L1050, label %L1051
L1050:
  %t4937 = load i64, ptr %slot_3
  %t4938 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t4937)
  %t4939 = load i64, ptr %t4938
  %t4940 = ptrtoint ptr @.str.454 to i64
  %t4941 = call i64 @s1_fn_refuse(i64 %t4939, i64 %t4940)
  br label %L1052
L1051:
  br label %L1052
L1052:
  %t4942 = load i64, ptr %slot_1
  %t4943 = call i64 @s1_fn_close_scope(i64 %t4942)
  %t4944 = load i64, ptr %slot_2
  ret i64 %t4944
}

define i64 @s1_fn_check_body(i64 %arg_0) {
L1053:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4945 = load i64, ptr %slot_0
  %t4946 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t4945)
  %t4947 = load i64, ptr %t4946
  store i64 %t4947, ptr %slot_1
  %t4948 = load i64, ptr %slot_1
  %t4949 = call i64 @s1_fn_check_stmts(i64 %t4948)
  store i64 %t4949, ptr %slot_2
  %t4950 = load i64, ptr %slot_1
  %t4951 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4950)
  %t4952 = load i64, ptr %t4951
  %t4953 = add i64 0, 0
  %t4954 = icmp ne i64 %t4952, %t4953
  %t4955 = zext i1 %t4954 to i64
  %t4956 = icmp ne i64 %t4955, 0
  br i1 %t4956, label %L1054, label %L1055
L1054:
  %t4957 = load i64, ptr %slot_1
  %t4958 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t4957)
  %t4959 = load i64, ptr %t4958
  %t4960 = load i64, ptr %slot_0
  %t4961 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t4960)
  %t4962 = load i64, ptr %t4961
  %t4963 = call i64 @s1_fn_check_expr_type(i64 %t4959, i64 %t4962)
  br label %L1056
L1055:
  %t4964 = load i64, ptr %slot_2
  %t4965 = xor i64 %t4964, 1
  %t4966 = icmp ne i64 %t4965, 0
  br i1 %t4966, label %L1057, label %L1058
L1057:
  %t4967 = load i64, ptr %slot_0
  %t4968 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t4967)
  %t4969 = load i64, ptr %t4968
  %t4970 = add i64 0, 1
  %t4971 = icmp ne i64 %t4969, %t4970
  %t4972 = zext i1 %t4971 to i64
  br label %L1058
L1058:
  %t4973 = phi i64 [ %t4965, %L1055 ], [ %t4972, %L1057 ]
  %t4974 = icmp ne i64 %t4973, 0
  br i1 %t4974, label %L1059, label %L1060
L1059:
  %t4975 = load i64, ptr %slot_0
  %t4976 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t4975)
  %t4977 = load i64, ptr %t4976
  %t4978 = ptrtoint ptr @.str.455 to i64
  %t4979 = ptrtoint ptr @.str.456 to i64
  %t4980 = call i64 @s1_fn_refuse_name(i64 %t4977, i64 %t4978, i64 %t4979)
  br label %L1061
L1060:
  br label %L1061
L1061:
  br label %L1056
L1056:
  ret i64 0
}

define i64 @s1_fn_check_conditions(i64 %arg_0) {
L1062:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4981 = load i64, ptr %slot_0
  store i64 %t4981, ptr %slot_1
  br label %L1063
L1063:
  %t4982 = load i64, ptr %slot_1
  %t4983 = add i64 0, 0
  %t4984 = icmp ne i64 %t4982, %t4983
  %t4985 = zext i1 %t4984 to i64
  %t4986 = icmp ne i64 %t4985, 0
  br i1 %t4986, label %L1064, label %L1065
L1064:
  %t4987 = load i64, ptr %slot_1
  %t4988 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t4987)
  %t4989 = load i64, ptr %t4988
  %t4990 = add i64 0, 3
  %t4991 = call i64 @s1_fn_check_expr_type(i64 %t4989, i64 %t4990)
  %t4992 = load i64, ptr %slot_1
  %t4993 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t4992)
  %t4994 = load i64, ptr %t4993
  store i64 %t4994, ptr %slot_1
  br label %L1063
L1065:
  ret i64 0
}

define i64 @s1_fn_check_fn(i64 %arg_0) {
L1066:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t4995 = load i64, ptr %slot_0
  %t4996 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t4995)
  %t4997 = load i64, ptr %t4996
  store i64 %t4997, ptr %slot_1
  %t4998 = add i64 0, 0
  %t4999 = load i64, ptr %slot_0
  %t5000 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t4998)
  store i64 %t4999, ptr %t5000
  %t5001 = add i64 0, 0
  %t5002 = add i64 0, 0
  %t5003 = call ptr @ax.cell(ptr @tbl.State.col5, ptr @tbl.State.len, i64 %t5001)
  store i64 %t5002, ptr %t5003
  %t5004 = add i64 0, 0
  %t5005 = load i64, ptr @tbl.SymTab.len
  %t5006 = call ptr @ax.cell(ptr @tbl.State.col6, ptr @tbl.State.len, i64 %t5004)
  store i64 %t5005, ptr %t5006
  %t5007 = load i64, ptr %slot_1
  %t5008 = call i64 @s1_fn_check_new_name(i64 %t5007)
  %t5009 = load i64, ptr %slot_0
  %t5010 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t5009)
  %t5011 = load i64, ptr %t5010
  %t5012 = load i64, ptr %slot_1
  %t5013 = call i64 @s1_fn_method_lookup(i64 %t5011, i64 %t5012)
  store i64 %t5013, ptr %slot_2
  %t5014 = load i64, ptr %slot_2
  %t5015 = load i64, ptr %slot_0
  %t5016 = add i64 0, 1
  %t5017 = call i64 @ax.add(i64 %t5015, i64 %t5016)
  %t5018 = icmp ne i64 %t5014, %t5017
  %t5019 = zext i1 %t5018 to i64
  %t5020 = icmp ne i64 %t5019, 0
  br i1 %t5020, label %L1067, label %L1068
L1067:
  %t5021 = load i64, ptr %slot_1
  %t5022 = ptrtoint ptr @.str.457 to i64
  %t5023 = ptrtoint ptr @.str.458 to i64
  %t5024 = call i64 @s1_fn_refuse_name(i64 %t5021, i64 %t5022, i64 %t5023)
  br label %L1069
L1068:
  br label %L1069
L1069:
  %t5025 = load i64, ptr %slot_0
  %t5026 = call ptr @ax.cell(ptr @tbl.Fns.col8, ptr @tbl.Fns.len, i64 %t5025)
  %t5027 = load i64, ptr %t5026
  store i64 %t5027, ptr %slot_3
  br label %L1070
L1070:
  %t5028 = load i64, ptr %slot_3
  %t5029 = add i64 0, 0
  %t5030 = icmp ne i64 %t5028, %t5029
  %t5031 = zext i1 %t5030 to i64
  %t5032 = icmp ne i64 %t5031, 0
  br i1 %t5032, label %L1071, label %L1072
L1071:
  %t5033 = load i64, ptr %slot_3
  %t5034 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t5033)
  %t5035 = load i64, ptr %t5034
  store i64 %t5035, ptr %slot_4
  %t5036 = load i64, ptr %slot_4
  %t5037 = call i64 @s1_fn_table_lookup(i64 %t5036)
  %t5038 = add i64 0, 0
  %t5039 = icmp eq i64 %t5037, %t5038
  %t5040 = zext i1 %t5039 to i64
  %t5041 = icmp ne i64 %t5040, 0
  br i1 %t5041, label %L1073, label %L1074
L1073:
  %t5042 = load i64, ptr %slot_4
  %t5043 = ptrtoint ptr @.str.459 to i64
  %t5044 = call i64 @s1_fn_tok_is(i64 %t5042, i64 %t5043)
  %t5045 = xor i64 %t5044, 1
  br label %L1074
L1074:
  %t5046 = phi i64 [ %t5040, %L1071 ], [ %t5045, %L1073 ]
  %t5047 = icmp ne i64 %t5046, 0
  br i1 %t5047, label %L1075, label %L1076
L1075:
  %t5048 = load i64, ptr %slot_4
  %t5049 = ptrtoint ptr @.str.460 to i64
  %t5050 = call i64 @s1_fn_tok_is(i64 %t5048, i64 %t5049)
  %t5051 = xor i64 %t5050, 1
  br label %L1076
L1076:
  %t5052 = phi i64 [ %t5046, %L1074 ], [ %t5051, %L1075 ]
  %t5053 = icmp ne i64 %t5052, 0
  br i1 %t5053, label %L1077, label %L1078
L1077:
  %t5054 = load i64, ptr %slot_4
  %t5055 = ptrtoint ptr @.str.461 to i64
  %t5056 = call i64 @s1_fn_tok_is(i64 %t5054, i64 %t5055)
  %t5057 = xor i64 %t5056, 1
  br label %L1078
L1078:
  %t5058 = phi i64 [ %t5052, %L1076 ], [ %t5057, %L1077 ]
  %t5059 = icmp ne i64 %t5058, 0
  br i1 %t5059, label %L1079, label %L1080
L1079:
  %t5060 = load i64, ptr %slot_4
  %t5061 = ptrtoint ptr @.str.462 to i64
  %t5062 = ptrtoint ptr @.str.463 to i64
  %t5063 = call i64 @s1_fn_refuse_name(i64 %t5060, i64 %t5061, i64 %t5062)
  br label %L1081
L1080:
  br label %L1081
L1081:
  %t5064 = load i64, ptr %slot_3
  %t5065 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t5064)
  %t5066 = load i64, ptr %t5065
  store i64 %t5066, ptr %slot_3
  br label %L1070
L1072:
  %t5067 = load i64, ptr %slot_0
  %t5068 = call ptr @ax.cell(ptr @tbl.Fns.col1, ptr @tbl.Fns.len, i64 %t5067)
  %t5069 = load i64, ptr %t5068
  store i64 %t5069, ptr %slot_5
  br label %L1082
L1082:
  %t5070 = load i64, ptr %slot_5
  %t5071 = add i64 0, 0
  %t5072 = icmp ne i64 %t5070, %t5071
  %t5073 = zext i1 %t5072 to i64
  %t5074 = icmp ne i64 %t5073, 0
  br i1 %t5074, label %L1083, label %L1084
L1083:
  %t5075 = load i64, ptr %slot_5
  %t5076 = call ptr @ax.cell(ptr @tbl.Params.col0, ptr @tbl.Params.len, i64 %t5075)
  %t5077 = load i64, ptr %t5076
  %t5078 = add i64 0, 0
  %t5079 = load i64, ptr %slot_5
  %t5080 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t5079)
  %t5081 = load i64, ptr %t5080
  %t5082 = call i64 @s1_fn_declare(i64 %t5077, i64 %t5078, i64 %t5081)
  store i64 %t5082, ptr %slot_6
  %t5083 = load i64, ptr %slot_5
  %t5084 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t5083)
  %t5085 = load i64, ptr %t5084
  store i64 %t5085, ptr %slot_5
  br label %L1082
L1084:
  %t5086 = add i64 0, 0
  %t5087 = add i64 0, 1
  %t5088 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t5086)
  store i64 %t5087, ptr %t5088
  %t5089 = load i64, ptr %slot_0
  %t5090 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t5089)
  %t5091 = load i64, ptr %t5090
  %t5092 = call i64 @s1_fn_check_conditions(i64 %t5091)
  %t5093 = load i64, ptr %slot_0
  %t5094 = call ptr @ax.cell(ptr @tbl.Fns.col7, ptr @tbl.Fns.len, i64 %t5093)
  %t5095 = load i64, ptr %t5094
  store i64 %t5095, ptr %slot_7
  %t5096 = load i64, ptr @tbl.SymTab.len
  store i64 %t5096, ptr %slot_8
  %t5097 = load i64, ptr %slot_7
  %t5098 = add i64 0, 0
  %t5099 = icmp ne i64 %t5097, %t5098
  %t5100 = zext i1 %t5099 to i64
  %t5101 = icmp ne i64 %t5100, 0
  br i1 %t5101, label %L1085, label %L1086
L1085:
  %t5102 = load i64, ptr %slot_0
  %t5103 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5102)
  %t5104 = load i64, ptr %t5103
  %t5105 = add i64 0, 1
  %t5106 = icmp eq i64 %t5104, %t5105
  %t5107 = zext i1 %t5106 to i64
  %t5108 = icmp ne i64 %t5107, 0
  br i1 %t5108, label %L1088, label %L1089
L1088:
  %t5109 = load i64, ptr %slot_7
  %t5110 = ptrtoint ptr @.str.464 to i64
  %t5111 = call i64 @s1_fn_refuse(i64 %t5109, i64 %t5110)
  br label %L1090
L1089:
  br label %L1090
L1090:
  %t5112 = load i64, ptr %slot_7
  %t5113 = call i64 @s1_fn_sym_lookup(i64 %t5112)
  %t5114 = add i64 0, 0
  %t5115 = icmp ne i64 %t5113, %t5114
  %t5116 = zext i1 %t5115 to i64
  %t5117 = icmp ne i64 %t5116, 0
  br i1 %t5117, label %L1091, label %L1092
L1091:
  %t5118 = load i64, ptr %slot_7
  %t5119 = ptrtoint ptr @.str.465 to i64
  %t5120 = ptrtoint ptr @.str.466 to i64
  %t5121 = call i64 @s1_fn_refuse_name(i64 %t5118, i64 %t5119, i64 %t5120)
  br label %L1093
L1092:
  br label %L1093
L1093:
  %t5122 = load i64, ptr %slot_7
  %t5123 = add i64 0, 0
  %t5124 = load i64, ptr %slot_0
  %t5125 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5124)
  %t5126 = load i64, ptr %t5125
  %t5127 = call i64 @s1_fn_declare(i64 %t5122, i64 %t5123, i64 %t5126)
  store i64 %t5127, ptr %slot_9
  br label %L1087
L1086:
  br label %L1087
L1087:
  %t5128 = load i64, ptr %slot_0
  %t5129 = call ptr @ax.cell(ptr @tbl.Fns.col6, ptr @tbl.Fns.len, i64 %t5128)
  %t5130 = load i64, ptr %t5129
  %t5131 = call i64 @s1_fn_check_conditions(i64 %t5130)
  %t5132 = load i64, ptr %slot_8
  %t5133 = call i64 @s1_fn_close_scope(i64 %t5132)
  %t5134 = add i64 0, 0
  %t5135 = add i64 0, 0
  %t5136 = call ptr @ax.cell(ptr @tbl.State.col8, ptr @tbl.State.len, i64 %t5134)
  store i64 %t5135, ptr %t5136
  %t5137 = load i64, ptr %slot_0
  %t5138 = call i64 @s1_fn_check_body(i64 %t5137)
  %t5139 = add i64 0, 0
  %t5140 = call ptr @ax.cell(ptr @tbl.State.col6, ptr @tbl.State.len, i64 %t5139)
  %t5141 = load i64, ptr %t5140
  %t5142 = call i64 @s1_fn_close_scope(i64 %t5141)
  %t5143 = load i64, ptr %slot_0
  %t5144 = add i64 0, 0
  %t5145 = call ptr @ax.cell(ptr @tbl.State.col5, ptr @tbl.State.len, i64 %t5144)
  %t5146 = load i64, ptr %t5145
  %t5147 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t5143)
  store i64 %t5146, ptr %t5147
  ret i64 0
}

define i64 @s1_fn_result_slot(i64 %arg_0) {
L1094:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5148 = load i64, ptr %slot_0
  %t5149 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t5148)
  %t5150 = load i64, ptr %t5149
  ret i64 %t5150
}

define i64 @s1_fn_check_impl(i64 %arg_0) {
L1095:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5151 = load i64, ptr %slot_0
  %t5152 = call ptr @ax.cell(ptr @tbl.Impls.col0, ptr @tbl.Impls.len, i64 %t5151)
  %t5153 = load i64, ptr %t5152
  store i64 %t5153, ptr %slot_1
  %t5154 = load i64, ptr %slot_1
  %t5155 = call i64 @s1_fn_trait_lookup(i64 %t5154)
  store i64 %t5155, ptr %slot_2
  %t5156 = load i64, ptr %slot_2
  %t5157 = add i64 0, 0
  %t5158 = icmp eq i64 %t5156, %t5157
  %t5159 = zext i1 %t5158 to i64
  %t5160 = icmp ne i64 %t5159, 0
  br i1 %t5160, label %L1096, label %L1097
L1096:
  %t5161 = load i64, ptr %slot_1
  %t5162 = ptrtoint ptr @.str.467 to i64
  %t5163 = ptrtoint ptr @.str.468 to i64
  %t5164 = call i64 @s1_fn_refuse_name(i64 %t5161, i64 %t5162, i64 %t5163)
  br label %L1098
L1097:
  br label %L1098
L1098:
  %t5165 = add i64 0, 0
  store i64 %t5165, ptr %slot_3
  %t5166 = add i64 0, 0
  store i64 %t5166, ptr %slot_4
  br label %L1099
L1099:
  %t5167 = load i64, ptr %slot_4
  %t5168 = load i64, ptr @tbl.TraitFns.len
  %t5169 = icmp ult i64 %t5167, %t5168
  %t5170 = zext i1 %t5169 to i64
  %t5171 = icmp ne i64 %t5170, 0
  br i1 %t5171, label %L1100, label %L1101
L1100:
  %t5172 = load i64, ptr %slot_4
  %t5173 = call ptr @ax.cell(ptr @tbl.TraitFns.col0, ptr @tbl.TraitFns.len, i64 %t5172)
  %t5174 = load i64, ptr %t5173
  %t5175 = load i64, ptr %slot_2
  %t5176 = add i64 0, 1
  %t5177 = call i64 @ax.sub(i64 %t5175, i64 %t5176)
  %t5178 = icmp eq i64 %t5174, %t5177
  %t5179 = zext i1 %t5178 to i64
  %t5180 = icmp ne i64 %t5179, 0
  br i1 %t5180, label %L1102, label %L1103
L1102:
  %t5181 = load i64, ptr %slot_3
  %t5182 = add i64 0, 1
  %t5183 = call i64 @ax.add(i64 %t5181, i64 %t5182)
  store i64 %t5183, ptr %slot_3
  %t5184 = load i64, ptr %slot_4
  %t5185 = call ptr @ax.cell(ptr @tbl.TraitFns.col1, ptr @tbl.TraitFns.len, i64 %t5184)
  %t5186 = load i64, ptr %t5185
  store i64 %t5186, ptr %slot_5
  %t5187 = load i64, ptr %slot_0
  %t5188 = call ptr @ax.cell(ptr @tbl.Impls.col1, ptr @tbl.Impls.len, i64 %t5187)
  %t5189 = load i64, ptr %t5188
  %t5190 = load i64, ptr %slot_5
  %t5191 = call i64 @s1_fn_method_lookup(i64 %t5189, i64 %t5190)
  store i64 %t5191, ptr %slot_6
  %t5192 = load i64, ptr %slot_6
  %t5193 = add i64 0, 0
  %t5194 = icmp eq i64 %t5192, %t5193
  %t5195 = zext i1 %t5194 to i64
  %t5196 = icmp ne i64 %t5195, 0
  br i1 %t5196, label %L1106, label %L1105
L1105:
  %t5197 = load i64, ptr %slot_6
  %t5198 = add i64 0, 1
  %t5199 = call i64 @ax.sub(i64 %t5197, i64 %t5198)
  %t5200 = call ptr @ax.cell(ptr @tbl.Fns.col10, ptr @tbl.Fns.len, i64 %t5199)
  %t5201 = load i64, ptr %t5200
  %t5202 = load i64, ptr %slot_0
  %t5203 = add i64 0, 1
  %t5204 = call i64 @ax.add(i64 %t5202, i64 %t5203)
  %t5205 = icmp ne i64 %t5201, %t5204
  %t5206 = zext i1 %t5205 to i64
  br label %L1106
L1106:
  %t5207 = phi i64 [ %t5195, %L1102 ], [ %t5206, %L1105 ]
  %t5208 = icmp ne i64 %t5207, 0
  br i1 %t5208, label %L1107, label %L1108
L1107:
  %t5209 = load i64, ptr %slot_1
  %t5210 = ptrtoint ptr @.str.469 to i64
  %t5211 = ptrtoint ptr @.str.470 to i64
  %t5212 = call i64 @s1_fn_refuse_name(i64 %t5209, i64 %t5210, i64 %t5211)
  br label %L1109
L1108:
  br label %L1109
L1109:
  %t5213 = load i64, ptr %slot_6
  %t5214 = add i64 0, 1
  %t5215 = call i64 @ax.sub(i64 %t5213, i64 %t5214)
  store i64 %t5215, ptr %slot_7
  %t5216 = load i64, ptr %slot_7
  %t5217 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5216)
  %t5218 = load i64, ptr %t5217
  %t5219 = load i64, ptr %slot_4
  %t5220 = call ptr @ax.cell(ptr @tbl.TraitFns.col4, ptr @tbl.TraitFns.len, i64 %t5219)
  %t5221 = load i64, ptr %t5220
  %t5222 = icmp eq i64 %t5218, %t5221
  %t5223 = zext i1 %t5222 to i64
  %t5224 = icmp ne i64 %t5223, 0
  br i1 %t5224, label %L1110, label %L1111
L1110:
  %t5225 = load i64, ptr %slot_7
  %t5226 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t5225)
  %t5227 = load i64, ptr %t5226
  %t5228 = load i64, ptr %slot_4
  %t5229 = call ptr @ax.cell(ptr @tbl.TraitFns.col3, ptr @tbl.TraitFns.len, i64 %t5228)
  %t5230 = load i64, ptr %t5229
  %t5231 = icmp eq i64 %t5227, %t5230
  %t5232 = zext i1 %t5231 to i64
  br label %L1111
L1111:
  %t5233 = phi i64 [ %t5223, %L1109 ], [ %t5232, %L1110 ]
  store i64 %t5233, ptr %slot_8
  %t5234 = load i64, ptr %slot_7
  %t5235 = call ptr @ax.cell(ptr @tbl.Fns.col1, ptr @tbl.Fns.len, i64 %t5234)
  %t5236 = load i64, ptr %t5235
  %t5237 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t5236)
  %t5238 = load i64, ptr %t5237
  store i64 %t5238, ptr %slot_9
  %t5239 = load i64, ptr %slot_4
  %t5240 = call ptr @ax.cell(ptr @tbl.TraitFns.col2, ptr @tbl.TraitFns.len, i64 %t5239)
  %t5241 = load i64, ptr %t5240
  %t5242 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t5241)
  %t5243 = load i64, ptr %t5242
  store i64 %t5243, ptr %slot_10
  br label %L1112
L1112:
  %t5244 = load i64, ptr %slot_8
  %t5245 = icmp ne i64 %t5244, 0
  br i1 %t5245, label %L1115, label %L1116
L1115:
  %t5246 = load i64, ptr %slot_9
  %t5247 = add i64 0, 0
  %t5248 = icmp ne i64 %t5246, %t5247
  %t5249 = zext i1 %t5248 to i64
  br label %L1116
L1116:
  %t5250 = phi i64 [ %t5244, %L1112 ], [ %t5249, %L1115 ]
  %t5251 = icmp ne i64 %t5250, 0
  br i1 %t5251, label %L1113, label %L1114
L1113:
  %t5252 = load i64, ptr %slot_9
  %t5253 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t5252)
  %t5254 = load i64, ptr %t5253
  %t5255 = load i64, ptr %slot_10
  %t5256 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t5255)
  %t5257 = load i64, ptr %t5256
  %t5258 = icmp eq i64 %t5254, %t5257
  %t5259 = zext i1 %t5258 to i64
  store i64 %t5259, ptr %slot_8
  %t5260 = load i64, ptr %slot_9
  %t5261 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t5260)
  %t5262 = load i64, ptr %t5261
  store i64 %t5262, ptr %slot_9
  %t5263 = load i64, ptr %slot_10
  %t5264 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t5263)
  %t5265 = load i64, ptr %t5264
  store i64 %t5265, ptr %slot_10
  br label %L1112
L1114:
  %t5266 = load i64, ptr %slot_8
  %t5267 = xor i64 %t5266, 1
  %t5268 = icmp ne i64 %t5267, 0
  br i1 %t5268, label %L1117, label %L1118
L1117:
  %t5269 = load i64, ptr %slot_7
  %t5270 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t5269)
  %t5271 = load i64, ptr %t5270
  %t5272 = ptrtoint ptr @.str.471 to i64
  %t5273 = ptrtoint ptr @.str.472 to i64
  %t5274 = call i64 @s1_fn_refuse_name(i64 %t5271, i64 %t5272, i64 %t5273)
  br label %L1119
L1118:
  br label %L1119
L1119:
  br label %L1104
L1103:
  br label %L1104
L1104:
  %t5275 = load i64, ptr %slot_4
  %t5276 = add i64 0, 1
  %t5277 = call i64 @ax.add(i64 %t5275, i64 %t5276)
  store i64 %t5277, ptr %slot_4
  br label %L1099
L1101:
  %t5278 = add i64 0, 0
  store i64 %t5278, ptr %slot_11
  %t5279 = add i64 0, 0
  store i64 %t5279, ptr %slot_4
  br label %L1120
L1120:
  %t5280 = load i64, ptr %slot_4
  %t5281 = load i64, ptr @tbl.Fns.len
  %t5282 = icmp ult i64 %t5280, %t5281
  %t5283 = zext i1 %t5282 to i64
  %t5284 = icmp ne i64 %t5283, 0
  br i1 %t5284, label %L1121, label %L1122
L1121:
  %t5285 = load i64, ptr %slot_4
  %t5286 = call ptr @ax.cell(ptr @tbl.Fns.col10, ptr @tbl.Fns.len, i64 %t5285)
  %t5287 = load i64, ptr %t5286
  %t5288 = load i64, ptr %slot_0
  %t5289 = add i64 0, 1
  %t5290 = call i64 @ax.add(i64 %t5288, i64 %t5289)
  %t5291 = icmp eq i64 %t5287, %t5290
  %t5292 = zext i1 %t5291 to i64
  %t5293 = icmp ne i64 %t5292, 0
  br i1 %t5293, label %L1123, label %L1124
L1123:
  %t5294 = load i64, ptr %slot_11
  %t5295 = add i64 0, 1
  %t5296 = call i64 @ax.add(i64 %t5294, i64 %t5295)
  store i64 %t5296, ptr %slot_11
  br label %L1125
L1124:
  br label %L1125
L1125:
  %t5297 = load i64, ptr %slot_4
  %t5298 = add i64 0, 1
  %t5299 = call i64 @ax.add(i64 %t5297, i64 %t5298)
  store i64 %t5299, ptr %slot_4
  br label %L1120
L1122:
  %t5300 = load i64, ptr %slot_11
  %t5301 = load i64, ptr %slot_3
  %t5302 = icmp ne i64 %t5300, %t5301
  %t5303 = zext i1 %t5302 to i64
  %t5304 = icmp ne i64 %t5303, 0
  br i1 %t5304, label %L1126, label %L1127
L1126:
  %t5305 = load i64, ptr %slot_1
  %t5306 = ptrtoint ptr @.str.473 to i64
  %t5307 = ptrtoint ptr @.str.474 to i64
  %t5308 = call i64 @s1_fn_refuse_name(i64 %t5305, i64 %t5306, i64 %t5307)
  br label %L1128
L1127:
  br label %L1128
L1128:
  ret i64 0
}

define i64 @s1_fn_check_all() {
L1129:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 0, ptr @tbl.SymTab.len
  %t5309 = add i64 0, 0
  store i64 %t5309, ptr %slot_0
  br label %L1130
L1130:
  %t5310 = load i64, ptr %slot_0
  %t5311 = load i64, ptr @tbl.Tables.len
  %t5312 = icmp ult i64 %t5310, %t5311
  %t5313 = zext i1 %t5312 to i64
  %t5314 = icmp ne i64 %t5313, 0
  br i1 %t5314, label %L1131, label %L1132
L1131:
  %t5315 = load i64, ptr %slot_0
  %t5316 = call ptr @ax.cell(ptr @tbl.Tables.col0, ptr @tbl.Tables.len, i64 %t5315)
  %t5317 = load i64, ptr %t5316
  store i64 %t5317, ptr %slot_1
  %t5318 = load i64, ptr %slot_1
  %t5319 = call i64 @s1_fn_check_new_name(i64 %t5318)
  %t5320 = load i64, ptr %slot_0
  %t5321 = add i64 0, 1
  %t5322 = call i64 @ax.add(i64 %t5320, i64 %t5321)
  store i64 %t5322, ptr %slot_0
  br label %L1130
L1132:
  %t5323 = add i64 0, 0
  store i64 %t5323, ptr %slot_0
  br label %L1133
L1133:
  %t5324 = load i64, ptr %slot_0
  %t5325 = load i64, ptr @tbl.Traits.len
  %t5326 = icmp ult i64 %t5324, %t5325
  %t5327 = zext i1 %t5326 to i64
  %t5328 = icmp ne i64 %t5327, 0
  br i1 %t5328, label %L1134, label %L1135
L1134:
  %t5329 = load i64, ptr %slot_0
  %t5330 = call ptr @ax.cell(ptr @tbl.Traits.col0, ptr @tbl.Traits.len, i64 %t5329)
  %t5331 = load i64, ptr %t5330
  %t5332 = call i64 @s1_fn_trait_lookup(i64 %t5331)
  %t5333 = load i64, ptr %slot_0
  %t5334 = add i64 0, 1
  %t5335 = call i64 @ax.add(i64 %t5333, i64 %t5334)
  %t5336 = icmp ne i64 %t5332, %t5335
  %t5337 = zext i1 %t5336 to i64
  %t5338 = icmp ne i64 %t5337, 0
  br i1 %t5338, label %L1136, label %L1137
L1136:
  %t5339 = load i64, ptr %slot_0
  %t5340 = call ptr @ax.cell(ptr @tbl.Traits.col0, ptr @tbl.Traits.len, i64 %t5339)
  %t5341 = load i64, ptr %t5340
  %t5342 = ptrtoint ptr @.str.475 to i64
  %t5343 = ptrtoint ptr @.str.476 to i64
  %t5344 = call i64 @s1_fn_refuse_name(i64 %t5341, i64 %t5342, i64 %t5343)
  br label %L1138
L1137:
  br label %L1138
L1138:
  %t5345 = load i64, ptr %slot_0
  %t5346 = add i64 0, 1
  %t5347 = call i64 @ax.add(i64 %t5345, i64 %t5346)
  store i64 %t5347, ptr %slot_0
  br label %L1133
L1135:
  %t5348 = add i64 0, 0
  store i64 %t5348, ptr %slot_0
  br label %L1139
L1139:
  %t5349 = load i64, ptr %slot_0
  %t5350 = load i64, ptr @tbl.Impls.len
  %t5351 = icmp ult i64 %t5349, %t5350
  %t5352 = zext i1 %t5351 to i64
  %t5353 = icmp ne i64 %t5352, 0
  br i1 %t5353, label %L1140, label %L1141
L1140:
  %t5354 = load i64, ptr %slot_0
  %t5355 = call i64 @s1_fn_check_impl(i64 %t5354)
  %t5356 = load i64, ptr %slot_0
  %t5357 = add i64 0, 1
  %t5358 = call i64 @ax.add(i64 %t5356, i64 %t5357)
  store i64 %t5358, ptr %slot_0
  br label %L1139
L1141:
  %t5359 = add i64 0, 0
  store i64 %t5359, ptr %slot_0
  br label %L1142
L1142:
  %t5360 = load i64, ptr %slot_0
  %t5361 = load i64, ptr @tbl.Fns.len
  %t5362 = icmp ult i64 %t5360, %t5361
  %t5363 = zext i1 %t5362 to i64
  %t5364 = icmp ne i64 %t5363, 0
  br i1 %t5364, label %L1143, label %L1144
L1143:
  %t5365 = load i64, ptr %slot_0
  %t5366 = call i64 @s1_fn_check_fn(i64 %t5365)
  %t5367 = load i64, ptr %slot_0
  %t5368 = add i64 0, 1
  %t5369 = call i64 @ax.add(i64 %t5367, i64 %t5368)
  store i64 %t5369, ptr %slot_0
  br label %L1142
L1144:
  ret i64 0
}

define i64 @s1_fn_find_main() {
L1145:
  %slot_0 = alloca i64
  %t5370 = add i64 0, 0
  store i64 %t5370, ptr %slot_0
  br label %L1146
L1146:
  %t5371 = load i64, ptr %slot_0
  %t5372 = load i64, ptr @tbl.Fns.len
  %t5373 = icmp ult i64 %t5371, %t5372
  %t5374 = zext i1 %t5373 to i64
  %t5375 = icmp ne i64 %t5374, 0
  br i1 %t5375, label %L1147, label %L1148
L1147:
  %t5376 = load i64, ptr %slot_0
  %t5377 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t5376)
  %t5378 = load i64, ptr %t5377
  %t5379 = add i64 0, 0
  %t5380 = icmp eq i64 %t5378, %t5379
  %t5381 = zext i1 %t5380 to i64
  %t5382 = icmp ne i64 %t5381, 0
  br i1 %t5382, label %L1149, label %L1150
L1149:
  %t5383 = load i64, ptr %slot_0
  %t5384 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t5383)
  %t5385 = load i64, ptr %t5384
  %t5386 = ptrtoint ptr @.str.477 to i64
  %t5387 = call i64 @s1_fn_tok_is(i64 %t5385, i64 %t5386)
  br label %L1150
L1150:
  %t5388 = phi i64 [ %t5381, %L1147 ], [ %t5387, %L1149 ]
  %t5389 = icmp ne i64 %t5388, 0
  br i1 %t5389, label %L1151, label %L1152
L1151:
  %t5390 = load i64, ptr %slot_0
  %t5391 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t5390)
  %t5392 = load i64, ptr %t5391
  %t5393 = add i64 0, 0
  %t5394 = icmp ne i64 %t5392, %t5393
  %t5395 = zext i1 %t5394 to i64
  %t5396 = icmp ne i64 %t5395, 0
  br i1 %t5396, label %L1155, label %L1154
L1154:
  %t5397 = load i64, ptr %slot_0
  %t5398 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5397)
  %t5399 = load i64, ptr %t5398
  %t5400 = add i64 0, 2
  %t5401 = icmp ne i64 %t5399, %t5400
  %t5402 = zext i1 %t5401 to i64
  br label %L1155
L1155:
  %t5403 = phi i64 [ %t5395, %L1151 ], [ %t5402, %L1154 ]
  %t5404 = icmp ne i64 %t5403, 0
  br i1 %t5404, label %L1156, label %L1157
L1156:
  %t5405 = load i64, ptr %slot_0
  %t5406 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t5405)
  %t5407 = load i64, ptr %t5406
  %t5408 = ptrtoint ptr @.str.478 to i64
  %t5409 = call i64 @s1_fn_refuse(i64 %t5407, i64 %t5408)
  br label %L1158
L1157:
  br label %L1158
L1158:
  %t5410 = load i64, ptr %slot_0
  ret i64 %t5410
L1152:
  br label %L1153
L1153:
  %t5411 = load i64, ptr %slot_0
  %t5412 = add i64 0, 1
  %t5413 = call i64 @ax.add(i64 %t5411, i64 %t5412)
  store i64 %t5413, ptr %slot_0
  br label %L1146
L1148:
  %t5414 = add i64 0, 0
  %t5415 = ptrtoint ptr @.str.479 to i64
  %t5416 = call i64 @s1_fn_refuse_at(i64 %t5414, i64 %t5415)
  %t5417 = add i64 0, 0
  ret i64 %t5417
}

define i64 @s1_fn_check_backend(i64 %arg_0) {
L1159:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5418 = add i64 0, 0
  %t5419 = add i64 0, 6
  %t5420 = call ptr @ax.cell(ptr @tbl.State.col1, ptr @tbl.State.len, i64 %t5418)
  store i64 %t5419, ptr %t5420
  %t5421 = call i64 @s1_fn_find_main()
  store i64 %t5421, ptr %slot_1
  %t5422 = add i64 0, 1
  store i64 %t5422, ptr %slot_2
  br label %L1160
L1160:
  %t5423 = load i64, ptr %slot_2
  %t5424 = load i64, ptr @tbl.AstNodes.len
  %t5425 = icmp ult i64 %t5423, %t5424
  %t5426 = zext i1 %t5425 to i64
  %t5427 = icmp ne i64 %t5426, 0
  br i1 %t5427, label %L1161, label %L1162
L1161:
  %t5428 = load i64, ptr %slot_2
  %t5429 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t5428)
  %t5430 = load i64, ptr %t5429
  store i64 %t5430, ptr %slot_3
  %t5431 = load i64, ptr %slot_3
  %t5432 = call i64 @s1_fn_construct_of(i64 %t5431)
  store i64 %t5432, ptr %slot_4
  %t5433 = add i64 0, 0
  store i64 %t5433, ptr %slot_5
  %t5434 = load i64, ptr %slot_4
  %t5435 = load i64, ptr @tbl.Constructs.len
  %t5436 = icmp ult i64 %t5434, %t5435
  %t5437 = zext i1 %t5436 to i64
  %t5438 = icmp ne i64 %t5437, 0
  br i1 %t5438, label %L1163, label %L1164
L1163:
  %t5439 = load i64, ptr %slot_0
  %t5440 = add i64 0, 0
  %t5441 = icmp eq i64 %t5439, %t5440
  %t5442 = zext i1 %t5441 to i64
  %t5443 = icmp ne i64 %t5442, 0
  br i1 %t5443, label %L1166, label %L1167
L1166:
  %t5444 = load i64, ptr %slot_4
  %t5445 = call ptr @ax.cell(ptr @tbl.Constructs.col2, ptr @tbl.Constructs.len, i64 %t5444)
  %t5446 = load i64, ptr %t5445
  br label %L1167
L1167:
  %t5447 = phi i64 [ %t5442, %L1163 ], [ %t5446, %L1166 ]
  %t5448 = icmp ne i64 %t5447, 0
  br i1 %t5448, label %L1169, label %L1168
L1168:
  %t5449 = load i64, ptr %slot_0
  %t5450 = add i64 0, 1
  %t5451 = icmp eq i64 %t5449, %t5450
  %t5452 = zext i1 %t5451 to i64
  %t5453 = icmp ne i64 %t5452, 0
  br i1 %t5453, label %L1170, label %L1171
L1170:
  %t5454 = load i64, ptr %slot_4
  %t5455 = call ptr @ax.cell(ptr @tbl.Constructs.col3, ptr @tbl.Constructs.len, i64 %t5454)
  %t5456 = load i64, ptr %t5455
  br label %L1171
L1171:
  %t5457 = phi i64 [ %t5452, %L1168 ], [ %t5456, %L1170 ]
  br label %L1169
L1169:
  %t5458 = phi i64 [ %t5447, %L1167 ], [ %t5457, %L1171 ]
  %t5459 = icmp ne i64 %t5458, 0
  br i1 %t5459, label %L1173, label %L1172
L1172:
  %t5460 = load i64, ptr %slot_0
  %t5461 = add i64 0, 2
  %t5462 = icmp eq i64 %t5460, %t5461
  %t5463 = zext i1 %t5462 to i64
  %t5464 = icmp ne i64 %t5463, 0
  br i1 %t5464, label %L1174, label %L1175
L1174:
  %t5465 = load i64, ptr %slot_4
  %t5466 = call ptr @ax.cell(ptr @tbl.Constructs.col4, ptr @tbl.Constructs.len, i64 %t5465)
  %t5467 = load i64, ptr %t5466
  br label %L1175
L1175:
  %t5468 = phi i64 [ %t5463, %L1172 ], [ %t5467, %L1174 ]
  br label %L1173
L1173:
  %t5469 = phi i64 [ %t5458, %L1169 ], [ %t5468, %L1175 ]
  %t5470 = icmp ne i64 %t5469, 0
  br i1 %t5470, label %L1177, label %L1176
L1176:
  %t5471 = load i64, ptr %slot_0
  %t5472 = add i64 0, 3
  %t5473 = icmp eq i64 %t5471, %t5472
  %t5474 = zext i1 %t5473 to i64
  %t5475 = icmp ne i64 %t5474, 0
  br i1 %t5475, label %L1178, label %L1179
L1178:
  %t5476 = load i64, ptr %slot_4
  %t5477 = call ptr @ax.cell(ptr @tbl.Constructs.col5, ptr @tbl.Constructs.len, i64 %t5476)
  %t5478 = load i64, ptr %t5477
  br label %L1179
L1179:
  %t5479 = phi i64 [ %t5474, %L1176 ], [ %t5478, %L1178 ]
  br label %L1177
L1177:
  %t5480 = phi i64 [ %t5469, %L1173 ], [ %t5479, %L1179 ]
  store i64 %t5480, ptr %slot_5
  br label %L1165
L1164:
  br label %L1165
L1165:
  %t5481 = load i64, ptr %slot_5
  %t5482 = xor i64 %t5481, 1
  %t5483 = icmp ne i64 %t5482, 0
  br i1 %t5483, label %L1180, label %L1181
L1180:
  %t5484 = load i64, ptr %slot_2
  %t5485 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t5484)
  %t5486 = load i64, ptr %t5485
  %t5487 = load i64, ptr %slot_3
  %t5488 = ptrtoint ptr @.str.480 to i64
  %t5489 = call i64 @s1_fn_refuse_kind(i64 %t5486, i64 %t5487, i64 %t5488)
  br label %L1182
L1181:
  br label %L1182
L1182:
  %t5490 = load i64, ptr %slot_2
  %t5491 = add i64 0, 1
  %t5492 = call i64 @ax.add(i64 %t5490, i64 %t5491)
  store i64 %t5492, ptr %slot_2
  br label %L1160
L1162:
  %t5493 = add i64 0, 0
  store i64 %t5493, ptr %slot_6
  br label %L1183
L1183:
  %t5494 = load i64, ptr %slot_6
  %t5495 = load i64, ptr @tbl.Fns.len
  %t5496 = icmp ult i64 %t5494, %t5495
  %t5497 = zext i1 %t5496 to i64
  %t5498 = icmp ne i64 %t5497, 0
  br i1 %t5498, label %L1184, label %L1185
L1184:
  %t5499 = load i64, ptr %slot_0
  %t5500 = add i64 0, 2
  %t5501 = icmp eq i64 %t5499, %t5500
  %t5502 = zext i1 %t5501 to i64
  %t5503 = icmp ne i64 %t5502, 0
  br i1 %t5503, label %L1186, label %L1187
L1186:
  %t5504 = load i64, ptr %slot_6
  %t5505 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t5504)
  %t5506 = load i64, ptr %t5505
  %t5507 = add i64 0, 8
  %t5508 = icmp ugt i64 %t5506, %t5507
  %t5509 = zext i1 %t5508 to i64
  br label %L1187
L1187:
  %t5510 = phi i64 [ %t5502, %L1184 ], [ %t5509, %L1186 ]
  %t5511 = icmp ne i64 %t5510, 0
  br i1 %t5511, label %L1189, label %L1188
L1188:
  %t5512 = load i64, ptr %slot_0
  %t5513 = add i64 0, 3
  %t5514 = icmp eq i64 %t5512, %t5513
  %t5515 = zext i1 %t5514 to i64
  %t5516 = icmp ne i64 %t5515, 0
  br i1 %t5516, label %L1190, label %L1191
L1190:
  %t5517 = load i64, ptr %slot_6
  %t5518 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t5517)
  %t5519 = load i64, ptr %t5518
  %t5520 = add i64 0, 6
  %t5521 = icmp ugt i64 %t5519, %t5520
  %t5522 = zext i1 %t5521 to i64
  br label %L1191
L1191:
  %t5523 = phi i64 [ %t5515, %L1188 ], [ %t5522, %L1190 ]
  br label %L1189
L1189:
  %t5524 = phi i64 [ %t5510, %L1187 ], [ %t5523, %L1191 ]
  %t5525 = icmp ne i64 %t5524, 0
  br i1 %t5525, label %L1192, label %L1193
L1192:
  %t5526 = load i64, ptr %slot_6
  %t5527 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t5526)
  %t5528 = load i64, ptr %t5527
  %t5529 = ptrtoint ptr @.str.481 to i64
  %t5530 = ptrtoint ptr @.str.482 to i64
  %t5531 = call i64 @s1_fn_refuse_name(i64 %t5528, i64 %t5529, i64 %t5530)
  br label %L1194
L1193:
  br label %L1194
L1194:
  %t5532 = load i64, ptr %slot_6
  %t5533 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t5532)
  %t5534 = load i64, ptr %t5533
  %t5535 = add i64 0, 500
  %t5536 = icmp ugt i64 %t5534, %t5535
  %t5537 = zext i1 %t5536 to i64
  %t5538 = icmp ne i64 %t5537, 0
  br i1 %t5538, label %L1195, label %L1196
L1195:
  %t5539 = load i64, ptr %slot_6
  %t5540 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t5539)
  %t5541 = load i64, ptr %t5540
  %t5542 = ptrtoint ptr @.str.483 to i64
  %t5543 = ptrtoint ptr @.str.484 to i64
  %t5544 = call i64 @s1_fn_refuse_name(i64 %t5541, i64 %t5542, i64 %t5543)
  br label %L1197
L1196:
  br label %L1197
L1197:
  %t5545 = load i64, ptr %slot_6
  %t5546 = add i64 0, 1
  %t5547 = call i64 @ax.add(i64 %t5545, i64 %t5546)
  store i64 %t5547, ptr %slot_6
  br label %L1183
L1185:
  ret i64 0
}

define i64 @s1_fn_refuse_node(i64 %arg_0) {
L1198:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5548 = load i64, ptr %slot_0
  %t5549 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t5548)
  %t5550 = load i64, ptr %t5549
  %t5551 = load i64, ptr %slot_0
  %t5552 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t5551)
  %t5553 = load i64, ptr %t5552
  %t5554 = ptrtoint ptr @.str.485 to i64
  %t5555 = call i64 @s1_fn_refuse_kind(i64 %t5550, i64 %t5553, i64 %t5554)
  ret i64 0
}

define i64 @s1_fn_smt_operator(i64 %arg_0) {
L1199:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5556 = load i64, ptr %slot_0
  %t5557 = add i64 0, 40
  %t5558 = icmp eq i64 %t5556, %t5557
  %t5559 = zext i1 %t5558 to i64
  %t5560 = icmp ne i64 %t5559, 0
  br i1 %t5560, label %L1200, label %L1201
L1200:
  %t5561 = ptrtoint ptr @.str.486 to i64
  ret i64 %t5561
L1201:
  br label %L1202
L1202:
  %t5562 = load i64, ptr %slot_0
  %t5563 = add i64 0, 41
  %t5564 = icmp eq i64 %t5562, %t5563
  %t5565 = zext i1 %t5564 to i64
  %t5566 = icmp ne i64 %t5565, 0
  br i1 %t5566, label %L1203, label %L1204
L1203:
  %t5567 = ptrtoint ptr @.str.487 to i64
  ret i64 %t5567
L1204:
  br label %L1205
L1205:
  %t5568 = load i64, ptr %slot_0
  %t5569 = add i64 0, 42
  %t5570 = icmp eq i64 %t5568, %t5569
  %t5571 = zext i1 %t5570 to i64
  %t5572 = icmp ne i64 %t5571, 0
  br i1 %t5572, label %L1206, label %L1207
L1206:
  %t5573 = ptrtoint ptr @.str.488 to i64
  ret i64 %t5573
L1207:
  br label %L1208
L1208:
  %t5574 = load i64, ptr %slot_0
  %t5575 = add i64 0, 43
  %t5576 = icmp eq i64 %t5574, %t5575
  %t5577 = zext i1 %t5576 to i64
  %t5578 = icmp ne i64 %t5577, 0
  br i1 %t5578, label %L1209, label %L1210
L1209:
  %t5579 = ptrtoint ptr @.str.489 to i64
  ret i64 %t5579
L1210:
  br label %L1211
L1211:
  %t5580 = load i64, ptr %slot_0
  %t5581 = add i64 0, 44
  %t5582 = icmp eq i64 %t5580, %t5581
  %t5583 = zext i1 %t5582 to i64
  %t5584 = icmp ne i64 %t5583, 0
  br i1 %t5584, label %L1212, label %L1213
L1212:
  %t5585 = ptrtoint ptr @.str.490 to i64
  ret i64 %t5585
L1213:
  br label %L1214
L1214:
  %t5586 = load i64, ptr %slot_0
  %t5587 = add i64 0, 60
  %t5588 = icmp eq i64 %t5586, %t5587
  %t5589 = zext i1 %t5588 to i64
  %t5590 = icmp ne i64 %t5589, 0
  br i1 %t5590, label %L1215, label %L1216
L1215:
  %t5591 = ptrtoint ptr @.str.491 to i64
  ret i64 %t5591
L1216:
  br label %L1217
L1217:
  %t5592 = load i64, ptr %slot_0
  %t5593 = add i64 0, 61
  %t5594 = icmp eq i64 %t5592, %t5593
  %t5595 = zext i1 %t5594 to i64
  %t5596 = icmp ne i64 %t5595, 0
  br i1 %t5596, label %L1218, label %L1219
L1218:
  %t5597 = ptrtoint ptr @.str.492 to i64
  ret i64 %t5597
L1219:
  br label %L1220
L1220:
  %t5598 = load i64, ptr %slot_0
  %t5599 = add i64 0, 62
  %t5600 = icmp eq i64 %t5598, %t5599
  %t5601 = zext i1 %t5600 to i64
  %t5602 = icmp ne i64 %t5601, 0
  br i1 %t5602, label %L1221, label %L1222
L1221:
  %t5603 = ptrtoint ptr @.str.493 to i64
  ret i64 %t5603
L1222:
  br label %L1223
L1223:
  %t5604 = load i64, ptr %slot_0
  %t5605 = add i64 0, 63
  %t5606 = icmp eq i64 %t5604, %t5605
  %t5607 = zext i1 %t5606 to i64
  %t5608 = icmp ne i64 %t5607, 0
  br i1 %t5608, label %L1224, label %L1225
L1224:
  %t5609 = ptrtoint ptr @.str.494 to i64
  ret i64 %t5609
L1225:
  br label %L1226
L1226:
  %t5610 = load i64, ptr %slot_0
  %t5611 = add i64 0, 64
  %t5612 = icmp eq i64 %t5610, %t5611
  %t5613 = zext i1 %t5612 to i64
  %t5614 = icmp ne i64 %t5613, 0
  br i1 %t5614, label %L1227, label %L1228
L1227:
  %t5615 = ptrtoint ptr @.str.495 to i64
  ret i64 %t5615
L1228:
  br label %L1229
L1229:
  %t5616 = load i64, ptr %slot_0
  %t5617 = add i64 0, 65
  %t5618 = icmp eq i64 %t5616, %t5617
  %t5619 = zext i1 %t5618 to i64
  %t5620 = icmp ne i64 %t5619, 0
  br i1 %t5620, label %L1230, label %L1231
L1230:
  %t5621 = ptrtoint ptr @.str.496 to i64
  ret i64 %t5621
L1231:
  br label %L1232
L1232:
  %t5622 = load i64, ptr %slot_0
  %t5623 = add i64 0, 70
  %t5624 = icmp eq i64 %t5622, %t5623
  %t5625 = zext i1 %t5624 to i64
  %t5626 = icmp ne i64 %t5625, 0
  br i1 %t5626, label %L1233, label %L1234
L1233:
  %t5627 = ptrtoint ptr @.str.497 to i64
  ret i64 %t5627
L1234:
  br label %L1235
L1235:
  %t5628 = ptrtoint ptr @.str.498 to i64
  ret i64 %t5628
}

define i64 @s1_fn_smt_term(i64 %arg_0) {
L1236:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5629 = load i64, ptr %slot_0
  %t5630 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t5629)
  %t5631 = load i64, ptr %t5630
  store i64 %t5631, ptr %slot_1
  %t5632 = load i64, ptr %slot_1
  %t5633 = add i64 0, 1
  %t5634 = icmp eq i64 %t5632, %t5633
  %t5635 = zext i1 %t5634 to i64
  %t5636 = icmp ne i64 %t5635, 0
  br i1 %t5636, label %L1237, label %L1238
L1237:
  %t5637 = load i64, ptr %slot_0
  %t5638 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5637)
  %t5639 = load i64, ptr %t5638
  call void @axiom_out_u64(i64 %t5639)
  br label %L1239
L1238:
  %t5640 = load i64, ptr %slot_1
  %t5641 = add i64 0, 9
  %t5642 = icmp eq i64 %t5640, %t5641
  %t5643 = zext i1 %t5642 to i64
  %t5644 = icmp ne i64 %t5643, 0
  br i1 %t5644, label %L1240, label %L1241
L1240:
  %t5645 = load i64, ptr %slot_0
  %t5646 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5645)
  %t5647 = load i64, ptr %t5646
  %t5648 = add i64 0, 1
  %t5649 = icmp eq i64 %t5647, %t5648
  %t5650 = zext i1 %t5649 to i64
  %t5651 = icmp ne i64 %t5650, 0
  br i1 %t5651, label %L1243, label %L1244
L1243:
  %t5652 = ptrtoint ptr @.str.499 to i64
  %t5653 = inttoptr i64 %t5652 to ptr
  call void @axiom_out_str(ptr %t5653)
  br label %L1245
L1244:
  %t5654 = ptrtoint ptr @.str.500 to i64
  %t5655 = inttoptr i64 %t5654 to ptr
  call void @axiom_out_str(ptr %t5655)
  br label %L1245
L1245:
  br label %L1242
L1241:
  %t5656 = load i64, ptr %slot_1
  %t5657 = add i64 0, 2
  %t5658 = icmp eq i64 %t5656, %t5657
  %t5659 = zext i1 %t5658 to i64
  %t5660 = icmp ne i64 %t5659, 0
  br i1 %t5660, label %L1246, label %L1247
L1246:
  %t5661 = ptrtoint ptr @.str.501 to i64
  %t5662 = inttoptr i64 %t5661 to ptr
  call void @axiom_out_str(ptr %t5662)
  %t5663 = load i64, ptr %slot_0
  %t5664 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t5663)
  %t5665 = load i64, ptr %t5664
  call void @axiom_out_u64(i64 %t5665)
  br label %L1248
L1247:
  %t5666 = load i64, ptr %slot_1
  %t5667 = add i64 0, 4
  %t5668 = icmp eq i64 %t5666, %t5667
  %t5669 = zext i1 %t5668 to i64
  %t5670 = icmp ne i64 %t5669, 0
  br i1 %t5670, label %L1249, label %L1250
L1249:
  %t5671 = ptrtoint ptr @.str.502 to i64
  %t5672 = inttoptr i64 %t5671 to ptr
  call void @axiom_out_str(ptr %t5672)
  %t5673 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t5673)
  br label %L1251
L1250:
  %t5674 = load i64, ptr %slot_1
  %t5675 = add i64 0, 6
  %t5676 = icmp eq i64 %t5674, %t5675
  %t5677 = zext i1 %t5676 to i64
  %t5678 = icmp ne i64 %t5677, 0
  br i1 %t5678, label %L1252, label %L1253
L1252:
  %t5679 = ptrtoint ptr @.str.503 to i64
  %t5680 = inttoptr i64 %t5679 to ptr
  call void @axiom_out_str(ptr %t5680)
  %t5681 = load i64, ptr %slot_0
  %t5682 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5681)
  %t5683 = load i64, ptr %t5682
  %t5684 = call i64 @s1_fn_smt_term(i64 %t5683)
  %t5685 = ptrtoint ptr @.str.504 to i64
  %t5686 = inttoptr i64 %t5685 to ptr
  call void @axiom_out_str(ptr %t5686)
  br label %L1254
L1253:
  %t5687 = load i64, ptr %slot_1
  %t5688 = add i64 0, 3
  %t5689 = icmp eq i64 %t5687, %t5688
  %t5690 = zext i1 %t5689 to i64
  %t5691 = icmp ne i64 %t5690, 0
  br i1 %t5691, label %L1255, label %L1256
L1255:
  %t5692 = load i64, ptr %slot_0
  %t5693 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5692)
  %t5694 = load i64, ptr %t5693
  %t5695 = call i64 @s1_fn_smt_operator(i64 %t5694)
  %t5696 = inttoptr i64 %t5695 to ptr
  call void @axiom_out_str(ptr %t5696)
  %t5697 = load i64, ptr %slot_0
  %t5698 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t5697)
  %t5699 = load i64, ptr %t5698
  %t5700 = call i64 @s1_fn_smt_term(i64 %t5699)
  %t5701 = ptrtoint ptr @.str.505 to i64
  %t5702 = inttoptr i64 %t5701 to ptr
  call void @axiom_out_str(ptr %t5702)
  %t5703 = load i64, ptr %slot_0
  %t5704 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t5703)
  %t5705 = load i64, ptr %t5704
  %t5706 = call i64 @s1_fn_smt_term(i64 %t5705)
  %t5707 = ptrtoint ptr @.str.506 to i64
  %t5708 = inttoptr i64 %t5707 to ptr
  call void @axiom_out_str(ptr %t5708)
  br label %L1257
L1256:
  %t5709 = load i64, ptr %slot_0
  %t5710 = call i64 @s1_fn_refuse_node(i64 %t5709)
  br label %L1257
L1257:
  br label %L1254
L1254:
  br label %L1251
L1251:
  br label %L1248
L1248:
  br label %L1242
L1242:
  br label %L1239
L1239:
  ret i64 0
}

define i64 @s1_fn_smt_guard(i64 %arg_0) {
L1258:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5711 = ptrtoint ptr @.str.507 to i64
  %t5712 = inttoptr i64 %t5711 to ptr
  call void @axiom_out_str(ptr %t5712)
  %t5713 = load i64, ptr %slot_0
  store i64 %t5713, ptr %slot_1
  br label %L1259
L1259:
  %t5714 = load i64, ptr %slot_1
  %t5715 = add i64 0, 0
  %t5716 = icmp ne i64 %t5714, %t5715
  %t5717 = zext i1 %t5716 to i64
  %t5718 = icmp ne i64 %t5717, 0
  br i1 %t5718, label %L1260, label %L1261
L1260:
  %t5719 = load i64, ptr %slot_1
  %t5720 = call ptr @ax.cell(ptr @tbl.Guards.col1, ptr @tbl.Guards.len, i64 %t5719)
  %t5721 = load i64, ptr %t5720
  %t5722 = icmp ne i64 %t5721, 0
  br i1 %t5722, label %L1262, label %L1263
L1262:
  %t5723 = ptrtoint ptr @.str.508 to i64
  %t5724 = inttoptr i64 %t5723 to ptr
  call void @axiom_out_str(ptr %t5724)
  %t5725 = load i64, ptr %slot_1
  %t5726 = call ptr @ax.cell(ptr @tbl.Guards.col0, ptr @tbl.Guards.len, i64 %t5725)
  %t5727 = load i64, ptr %t5726
  %t5728 = call i64 @s1_fn_smt_term(i64 %t5727)
  br label %L1264
L1263:
  %t5729 = ptrtoint ptr @.str.509 to i64
  %t5730 = inttoptr i64 %t5729 to ptr
  call void @axiom_out_str(ptr %t5730)
  %t5731 = load i64, ptr %slot_1
  %t5732 = call ptr @ax.cell(ptr @tbl.Guards.col0, ptr @tbl.Guards.len, i64 %t5731)
  %t5733 = load i64, ptr %t5732
  %t5734 = call i64 @s1_fn_smt_term(i64 %t5733)
  %t5735 = ptrtoint ptr @.str.510 to i64
  %t5736 = inttoptr i64 %t5735 to ptr
  call void @axiom_out_str(ptr %t5736)
  br label %L1264
L1264:
  %t5737 = load i64, ptr %slot_1
  %t5738 = call ptr @ax.cell(ptr @tbl.Guards.col2, ptr @tbl.Guards.len, i64 %t5737)
  %t5739 = load i64, ptr %t5738
  store i64 %t5739, ptr %slot_1
  br label %L1259
L1261:
  %t5740 = ptrtoint ptr @.str.511 to i64
  %t5741 = inttoptr i64 %t5740 to ptr
  call void @axiom_out_str(ptr %t5741)
  ret i64 0
}

define i64 @s1_fn_smt_contract(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1265:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t5742 = load i64, ptr %slot_0
  %t5743 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t5742)
  %t5744 = load i64, ptr %t5743
  store i64 %t5744, ptr %slot_3
  %t5745 = load i64, ptr %slot_1
  %t5746 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5745)
  %t5747 = load i64, ptr %t5746
  %t5748 = add i64 0, 2
  %t5749 = icmp eq i64 %t5747, %t5748
  %t5750 = zext i1 %t5749 to i64
  %t5751 = icmp ne i64 %t5750, 0
  br i1 %t5751, label %L1267, label %L1266
L1266:
  %t5752 = load i64, ptr %slot_1
  %t5753 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t5752)
  %t5754 = load i64, ptr %t5753
  %t5755 = add i64 0, 3
  %t5756 = icmp eq i64 %t5754, %t5755
  %t5757 = zext i1 %t5756 to i64
  br label %L1267
L1267:
  %t5758 = phi i64 [ %t5750, %L1265 ], [ %t5757, %L1266 ]
  store i64 %t5758, ptr %slot_4
  %t5759 = load i64, ptr %slot_3
  %t5760 = add i64 0, 0
  %t5761 = icmp ne i64 %t5759, %t5760
  %t5762 = zext i1 %t5761 to i64
  %t5763 = icmp ne i64 %t5762, 0
  br i1 %t5763, label %L1269, label %L1268
L1268:
  %t5764 = load i64, ptr %slot_4
  br label %L1269
L1269:
  %t5765 = phi i64 [ %t5762, %L1267 ], [ %t5764, %L1268 ]
  %t5766 = icmp ne i64 %t5765, 0
  br i1 %t5766, label %L1270, label %L1271
L1270:
  %t5767 = ptrtoint ptr @.str.512 to i64
  %t5768 = inttoptr i64 %t5767 to ptr
  call void @axiom_out_str(ptr %t5768)
  %t5769 = add i64 0, 0
  store i64 %t5769, ptr %slot_5
  br label %L1273
L1273:
  %t5770 = load i64, ptr %slot_3
  %t5771 = add i64 0, 0
  %t5772 = icmp ne i64 %t5770, %t5771
  %t5773 = zext i1 %t5772 to i64
  %t5774 = icmp ne i64 %t5773, 0
  br i1 %t5774, label %L1274, label %L1275
L1274:
  %t5775 = ptrtoint ptr @.str.513 to i64
  %t5776 = inttoptr i64 %t5775 to ptr
  call void @axiom_out_str(ptr %t5776)
  %t5777 = load i64, ptr %slot_5
  call void @axiom_out_u64(i64 %t5777)
  %t5778 = ptrtoint ptr @.str.514 to i64
  %t5779 = inttoptr i64 %t5778 to ptr
  call void @axiom_out_str(ptr %t5779)
  %t5780 = load i64, ptr %slot_3
  %t5781 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t5780)
  %t5782 = load i64, ptr %t5781
  %t5783 = call i64 @s1_fn_smt_term(i64 %t5782)
  %t5784 = ptrtoint ptr @.str.515 to i64
  %t5785 = inttoptr i64 %t5784 to ptr
  call void @axiom_out_str(ptr %t5785)
  %t5786 = load i64, ptr %slot_5
  %t5787 = add i64 0, 1
  %t5788 = call i64 @ax.add(i64 %t5786, i64 %t5787)
  store i64 %t5788, ptr %slot_5
  %t5789 = load i64, ptr %slot_3
  %t5790 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t5789)
  %t5791 = load i64, ptr %t5790
  store i64 %t5791, ptr %slot_3
  br label %L1273
L1275:
  %t5792 = load i64, ptr %slot_4
  %t5793 = icmp ne i64 %t5792, 0
  br i1 %t5793, label %L1276, label %L1277
L1276:
  %t5794 = ptrtoint ptr @.str.516 to i64
  %t5795 = inttoptr i64 %t5794 to ptr
  call void @axiom_out_str(ptr %t5795)
  %t5796 = load i64, ptr %slot_1
  %t5797 = call i64 @s1_fn_result_slot(i64 %t5796)
  call void @axiom_out_u64(i64 %t5797)
  %t5798 = ptrtoint ptr @.str.517 to i64
  %t5799 = inttoptr i64 %t5798 to ptr
  call void @axiom_out_str(ptr %t5799)
  %t5800 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t5800)
  %t5801 = ptrtoint ptr @.str.518 to i64
  %t5802 = inttoptr i64 %t5801 to ptr
  call void @axiom_out_str(ptr %t5802)
  br label %L1278
L1277:
  br label %L1278
L1278:
  %t5803 = ptrtoint ptr @.str.519 to i64
  %t5804 = inttoptr i64 %t5803 to ptr
  call void @axiom_out_str(ptr %t5804)
  br label %L1272
L1271:
  br label %L1272
L1272:
  %t5805 = load i64, ptr %slot_2
  %t5806 = call i64 @s1_fn_smt_conditions(i64 %t5805)
  %t5807 = load i64, ptr %slot_0
  %t5808 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t5807)
  %t5809 = load i64, ptr %t5808
  %t5810 = add i64 0, 0
  %t5811 = icmp ne i64 %t5809, %t5810
  %t5812 = zext i1 %t5811 to i64
  %t5813 = icmp ne i64 %t5812, 0
  br i1 %t5813, label %L1280, label %L1279
L1279:
  %t5814 = load i64, ptr %slot_4
  br label %L1280
L1280:
  %t5815 = phi i64 [ %t5812, %L1272 ], [ %t5814, %L1279 ]
  %t5816 = icmp ne i64 %t5815, 0
  br i1 %t5816, label %L1281, label %L1282
L1281:
  %t5817 = ptrtoint ptr @.str.520 to i64
  %t5818 = inttoptr i64 %t5817 to ptr
  call void @axiom_out_str(ptr %t5818)
  br label %L1283
L1282:
  br label %L1283
L1283:
  ret i64 0
}

define i64 @s1_fn_smt_conditions(i64 %arg_0) {
L1284:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t5819 = add i64 0, 0
  store i64 %t5819, ptr %slot_1
  %t5820 = load i64, ptr %slot_0
  store i64 %t5820, ptr %slot_2
  br label %L1285
L1285:
  %t5821 = load i64, ptr %slot_2
  %t5822 = add i64 0, 0
  %t5823 = icmp ne i64 %t5821, %t5822
  %t5824 = zext i1 %t5823 to i64
  %t5825 = icmp ne i64 %t5824, 0
  br i1 %t5825, label %L1286, label %L1287
L1286:
  %t5826 = load i64, ptr %slot_1
  %t5827 = load i64, ptr %slot_2
  %t5828 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t5827)
  %t5829 = load i64, ptr %t5828
  %t5830 = add i64 0, 0
  %t5831 = call i64 @s1_fn_vc_open(i64 %t5829, i64 %t5830)
  %t5832 = add i64 0, 1
  %t5833 = call i64 @ax.add(i64 %t5831, i64 %t5832)
  %t5834 = call i64 @ax.add(i64 %t5826, i64 %t5833)
  store i64 %t5834, ptr %slot_1
  %t5835 = ptrtoint ptr @.str.521 to i64
  %t5836 = inttoptr i64 %t5835 to ptr
  call void @axiom_out_str(ptr %t5836)
  %t5837 = load i64, ptr %slot_2
  %t5838 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t5837)
  %t5839 = load i64, ptr %t5838
  %t5840 = call i64 @s1_fn_smt_term(i64 %t5839)
  %t5841 = ptrtoint ptr @.str.522 to i64
  %t5842 = inttoptr i64 %t5841 to ptr
  call void @axiom_out_str(ptr %t5842)
  %t5843 = load i64, ptr %slot_2
  %t5844 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t5843)
  %t5845 = load i64, ptr %t5844
  store i64 %t5845, ptr %slot_2
  br label %L1285
L1287:
  %t5846 = ptrtoint ptr @.str.523 to i64
  %t5847 = inttoptr i64 %t5846 to ptr
  call void @axiom_out_str(ptr %t5847)
  %t5848 = load i64, ptr %slot_1
  %t5849 = call i64 @s1_fn_close_parens(i64 %t5848)
  ret i64 0
}

define i64 @s1_fn_vc_open(i64 %arg_0, i64 %arg_1) {
L1288:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t5850 = load i64, ptr %slot_0
  %t5851 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t5850)
  %t5852 = load i64, ptr %t5851
  store i64 %t5852, ptr %slot_2
  %t5853 = load i64, ptr %slot_2
  %t5854 = add i64 0, 6
  %t5855 = icmp eq i64 %t5853, %t5854
  %t5856 = zext i1 %t5855 to i64
  %t5857 = icmp ne i64 %t5856, 0
  br i1 %t5857, label %L1289, label %L1290
L1289:
  %t5858 = load i64, ptr %slot_0
  %t5859 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5858)
  %t5860 = load i64, ptr %t5859
  %t5861 = load i64, ptr %slot_1
  %t5862 = call i64 @s1_fn_vc_open(i64 %t5860, i64 %t5861)
  ret i64 %t5862
L1290:
  br label %L1291
L1291:
  %t5863 = load i64, ptr %slot_2
  %t5864 = add i64 0, 3
  %t5865 = icmp eq i64 %t5863, %t5864
  %t5866 = zext i1 %t5865 to i64
  %t5867 = icmp ne i64 %t5866, 0
  br i1 %t5867, label %L1292, label %L1293
L1292:
  %t5868 = load i64, ptr %slot_0
  %t5869 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t5868)
  %t5870 = load i64, ptr %t5869
  store i64 %t5870, ptr %slot_3
  %t5871 = load i64, ptr %slot_0
  %t5872 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t5871)
  %t5873 = load i64, ptr %t5872
  store i64 %t5873, ptr %slot_4
  %t5874 = load i64, ptr %slot_0
  %t5875 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t5874)
  %t5876 = load i64, ptr %t5875
  store i64 %t5876, ptr %slot_5
  %t5877 = load i64, ptr %slot_4
  %t5878 = load i64, ptr %slot_1
  %t5879 = call i64 @s1_fn_vc_open(i64 %t5877, i64 %t5878)
  store i64 %t5879, ptr %slot_6
  %t5880 = load i64, ptr %slot_3
  %t5881 = add i64 0, 70
  %t5882 = icmp eq i64 %t5880, %t5881
  %t5883 = zext i1 %t5882 to i64
  %t5884 = icmp ne i64 %t5883, 0
  br i1 %t5884, label %L1296, label %L1295
L1295:
  %t5885 = load i64, ptr %slot_3
  %t5886 = add i64 0, 71
  %t5887 = icmp eq i64 %t5885, %t5886
  %t5888 = zext i1 %t5887 to i64
  br label %L1296
L1296:
  %t5889 = phi i64 [ %t5883, %L1292 ], [ %t5888, %L1295 ]
  %t5890 = icmp ne i64 %t5889, 0
  br i1 %t5890, label %L1297, label %L1298
L1297:
  %t5891 = load i64, ptr @tbl.Guards.len
  store i64 %t5891, ptr %slot_7
  %t5892 = load i64, ptr %slot_4
  %t5893 = load i64, ptr %slot_3
  %t5894 = add i64 0, 70
  %t5895 = icmp eq i64 %t5893, %t5894
  %t5896 = zext i1 %t5895 to i64
  %t5897 = load i64, ptr %slot_1
  %t5898 = call i64 @tbl.Guards.insert(i64 %t5892, i64 %t5896, i64 %t5897)
  store i64 %t5898, ptr %slot_8
  %t5899 = load i64, ptr %slot_6
  %t5900 = load i64, ptr %slot_5
  %t5901 = load i64, ptr %slot_7
  %t5902 = call i64 @s1_fn_vc_open(i64 %t5900, i64 %t5901)
  %t5903 = call i64 @ax.add(i64 %t5899, i64 %t5902)
  ret i64 %t5903
L1298:
  br label %L1299
L1299:
  %t5904 = load i64, ptr %slot_6
  %t5905 = load i64, ptr %slot_5
  %t5906 = load i64, ptr %slot_1
  %t5907 = call i64 @s1_fn_vc_open(i64 %t5905, i64 %t5906)
  %t5908 = call i64 @ax.add(i64 %t5904, i64 %t5907)
  store i64 %t5908, ptr %slot_6
  %t5909 = load i64, ptr %slot_3
  %t5910 = add i64 0, 44
  %t5911 = icmp ugt i64 %t5909, %t5910
  %t5912 = zext i1 %t5911 to i64
  %t5913 = icmp ne i64 %t5912, 0
  br i1 %t5913, label %L1300, label %L1301
L1300:
  %t5914 = load i64, ptr %slot_6
  ret i64 %t5914
L1301:
  br label %L1302
L1302:
  %t5915 = ptrtoint ptr @.str.524 to i64
  %t5916 = inttoptr i64 %t5915 to ptr
  call void @axiom_out_str(ptr %t5916)
  %t5917 = load i64, ptr %slot_1
  %t5918 = call i64 @s1_fn_smt_guard(i64 %t5917)
  %t5919 = load i64, ptr %slot_3
  %t5920 = add i64 0, 40
  %t5921 = icmp eq i64 %t5919, %t5920
  %t5922 = zext i1 %t5921 to i64
  %t5923 = icmp ne i64 %t5922, 0
  br i1 %t5923, label %L1304, label %L1303
L1303:
  %t5924 = load i64, ptr %slot_3
  %t5925 = add i64 0, 42
  %t5926 = icmp eq i64 %t5924, %t5925
  %t5927 = zext i1 %t5926 to i64
  br label %L1304
L1304:
  %t5928 = phi i64 [ %t5922, %L1302 ], [ %t5927, %L1303 ]
  %t5929 = icmp ne i64 %t5928, 0
  br i1 %t5929, label %L1305, label %L1306
L1305:
  %t5930 = ptrtoint ptr @.str.525 to i64
  %t5931 = inttoptr i64 %t5930 to ptr
  call void @axiom_out_str(ptr %t5931)
  %t5932 = load i64, ptr %slot_0
  %t5933 = call i64 @s1_fn_smt_term(i64 %t5932)
  %t5934 = ptrtoint ptr @.str.526 to i64
  %t5935 = inttoptr i64 %t5934 to ptr
  call void @axiom_out_str(ptr %t5935)
  br label %L1307
L1306:
  %t5936 = load i64, ptr %slot_3
  %t5937 = add i64 0, 41
  %t5938 = icmp eq i64 %t5936, %t5937
  %t5939 = zext i1 %t5938 to i64
  %t5940 = icmp ne i64 %t5939, 0
  br i1 %t5940, label %L1308, label %L1309
L1308:
  %t5941 = ptrtoint ptr @.str.527 to i64
  %t5942 = inttoptr i64 %t5941 to ptr
  call void @axiom_out_str(ptr %t5942)
  %t5943 = load i64, ptr %slot_0
  %t5944 = call i64 @s1_fn_smt_term(i64 %t5943)
  %t5945 = ptrtoint ptr @.str.528 to i64
  %t5946 = inttoptr i64 %t5945 to ptr
  call void @axiom_out_str(ptr %t5946)
  br label %L1310
L1309:
  %t5947 = ptrtoint ptr @.str.529 to i64
  %t5948 = inttoptr i64 %t5947 to ptr
  call void @axiom_out_str(ptr %t5948)
  %t5949 = load i64, ptr %slot_5
  %t5950 = call i64 @s1_fn_smt_term(i64 %t5949)
  %t5951 = ptrtoint ptr @.str.530 to i64
  %t5952 = inttoptr i64 %t5951 to ptr
  call void @axiom_out_str(ptr %t5952)
  br label %L1310
L1310:
  br label %L1307
L1307:
  %t5953 = ptrtoint ptr @.str.531 to i64
  %t5954 = inttoptr i64 %t5953 to ptr
  call void @axiom_out_str(ptr %t5954)
  %t5955 = load i64, ptr %slot_6
  %t5956 = add i64 0, 1
  %t5957 = call i64 @ax.add(i64 %t5955, i64 %t5956)
  ret i64 %t5957
L1293:
  br label %L1294
L1294:
  %t5958 = load i64, ptr %slot_2
  %t5959 = add i64 0, 4
  %t5960 = icmp ne i64 %t5958, %t5959
  %t5961 = zext i1 %t5960 to i64
  %t5962 = icmp ne i64 %t5961, 0
  br i1 %t5962, label %L1311, label %L1312
L1311:
  %t5963 = add i64 0, 0
  ret i64 %t5963
L1312:
  br label %L1313
L1313:
  %t5964 = add i64 0, 0
  store i64 %t5964, ptr %slot_9
  %t5965 = load i64, ptr %slot_0
  %t5966 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t5965)
  %t5967 = load i64, ptr %t5966
  store i64 %t5967, ptr %slot_10
  br label %L1314
L1314:
  %t5968 = load i64, ptr %slot_10
  %t5969 = add i64 0, 0
  %t5970 = icmp ne i64 %t5968, %t5969
  %t5971 = zext i1 %t5970 to i64
  %t5972 = icmp ne i64 %t5971, 0
  br i1 %t5972, label %L1315, label %L1316
L1315:
  %t5973 = load i64, ptr %slot_9
  %t5974 = load i64, ptr %slot_10
  %t5975 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t5974)
  %t5976 = load i64, ptr %t5975
  %t5977 = load i64, ptr %slot_1
  %t5978 = call i64 @s1_fn_vc_open(i64 %t5976, i64 %t5977)
  %t5979 = call i64 @ax.add(i64 %t5973, i64 %t5978)
  store i64 %t5979, ptr %slot_9
  %t5980 = load i64, ptr %slot_10
  %t5981 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t5980)
  %t5982 = load i64, ptr %t5981
  store i64 %t5982, ptr %slot_10
  br label %L1314
L1316:
  %t5983 = load i64, ptr %slot_0
  %t5984 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t5983)
  %t5985 = load i64, ptr %t5984
  store i64 %t5985, ptr %slot_11
  %t5986 = ptrtoint ptr @.str.532 to i64
  %t5987 = inttoptr i64 %t5986 to ptr
  call void @axiom_out_str(ptr %t5987)
  %t5988 = load i64, ptr %slot_1
  %t5989 = call i64 @s1_fn_smt_guard(i64 %t5988)
  %t5990 = load i64, ptr %slot_0
  %t5991 = load i64, ptr %slot_11
  %t5992 = load i64, ptr %slot_11
  %t5993 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t5992)
  %t5994 = load i64, ptr %t5993
  %t5995 = call i64 @s1_fn_smt_contract(i64 %t5990, i64 %t5991, i64 %t5994)
  %t5996 = ptrtoint ptr @.str.533 to i64
  %t5997 = inttoptr i64 %t5996 to ptr
  call void @axiom_out_str(ptr %t5997)
  %t5998 = load i64, ptr %slot_1
  %t5999 = call i64 @s1_fn_smt_guard(i64 %t5998)
  %t6000 = load i64, ptr %slot_0
  %t6001 = load i64, ptr %slot_11
  %t6002 = load i64, ptr %slot_11
  %t6003 = call ptr @ax.cell(ptr @tbl.Fns.col6, ptr @tbl.Fns.len, i64 %t6002)
  %t6004 = load i64, ptr %t6003
  %t6005 = call i64 @s1_fn_smt_contract(i64 %t6000, i64 %t6001, i64 %t6004)
  %t6006 = ptrtoint ptr @.str.534 to i64
  %t6007 = inttoptr i64 %t6006 to ptr
  call void @axiom_out_str(ptr %t6007)
  %t6008 = load i64, ptr %slot_9
  %t6009 = add i64 0, 2
  %t6010 = call i64 @ax.add(i64 %t6008, i64 %t6009)
  ret i64 %t6010
}

define i64 @s1_fn_close_parens(i64 %arg_0) {
L1317:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6011 = add i64 0, 0
  store i64 %t6011, ptr %slot_1
  br label %L1318
L1318:
  %t6012 = load i64, ptr %slot_1
  %t6013 = load i64, ptr %slot_0
  %t6014 = icmp ult i64 %t6012, %t6013
  %t6015 = zext i1 %t6014 to i64
  %t6016 = icmp ne i64 %t6015, 0
  br i1 %t6016, label %L1319, label %L1320
L1319:
  %t6017 = ptrtoint ptr @.str.535 to i64
  %t6018 = inttoptr i64 %t6017 to ptr
  call void @axiom_out_str(ptr %t6018)
  %t6019 = load i64, ptr %slot_1
  %t6020 = add i64 0, 1
  %t6021 = call i64 @ax.add(i64 %t6019, i64 %t6020)
  store i64 %t6021, ptr %slot_1
  br label %L1318
L1320:
  ret i64 0
}

define i64 @s1_fn_vc_result(i64 %arg_0, i64 %arg_1) {
L1321:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t6022 = load i64, ptr %slot_1
  %t6023 = add i64 0, 0
  %t6024 = icmp eq i64 %t6022, %t6023
  %t6025 = zext i1 %t6024 to i64
  %t6026 = icmp ne i64 %t6025, 0
  br i1 %t6026, label %L1322, label %L1323
L1322:
  %t6027 = load i64, ptr %slot_0
  %t6028 = call ptr @ax.cell(ptr @tbl.Fns.col6, ptr @tbl.Fns.len, i64 %t6027)
  %t6029 = load i64, ptr %t6028
  %t6030 = call i64 @s1_fn_smt_conditions(i64 %t6029)
  ret i64 0
L1323:
  br label %L1324
L1324:
  %t6031 = load i64, ptr %slot_1
  %t6032 = add i64 0, 0
  %t6033 = call i64 @s1_fn_vc_open(i64 %t6031, i64 %t6032)
  store i64 %t6033, ptr %slot_2
  %t6034 = load i64, ptr %slot_1
  %t6035 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6034)
  %t6036 = load i64, ptr %t6035
  %t6037 = add i64 0, 1
  %t6038 = icmp ne i64 %t6036, %t6037
  %t6039 = zext i1 %t6038 to i64
  %t6040 = icmp ne i64 %t6039, 0
  br i1 %t6040, label %L1325, label %L1326
L1325:
  %t6041 = ptrtoint ptr @.str.536 to i64
  %t6042 = inttoptr i64 %t6041 to ptr
  call void @axiom_out_str(ptr %t6042)
  %t6043 = load i64, ptr %slot_0
  %t6044 = call i64 @s1_fn_result_slot(i64 %t6043)
  call void @axiom_out_u64(i64 %t6044)
  %t6045 = ptrtoint ptr @.str.537 to i64
  %t6046 = inttoptr i64 %t6045 to ptr
  call void @axiom_out_str(ptr %t6046)
  %t6047 = load i64, ptr %slot_1
  %t6048 = call i64 @s1_fn_smt_term(i64 %t6047)
  %t6049 = ptrtoint ptr @.str.538 to i64
  %t6050 = inttoptr i64 %t6049 to ptr
  call void @axiom_out_str(ptr %t6050)
  %t6051 = load i64, ptr %slot_2
  %t6052 = add i64 0, 1
  %t6053 = call i64 @ax.add(i64 %t6051, i64 %t6052)
  store i64 %t6053, ptr %slot_2
  br label %L1327
L1326:
  br label %L1327
L1327:
  %t6054 = load i64, ptr %slot_0
  %t6055 = call ptr @ax.cell(ptr @tbl.Fns.col6, ptr @tbl.Fns.len, i64 %t6054)
  %t6056 = load i64, ptr %t6055
  %t6057 = call i64 @s1_fn_smt_conditions(i64 %t6056)
  %t6058 = load i64, ptr %slot_2
  %t6059 = call i64 @s1_fn_close_parens(i64 %t6058)
  ret i64 0
}

define i64 @s1_fn_vc_stmts(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3) {
L1328:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  %t6060 = add i64 0, 0
  %t6061 = add i64 0, 1
  %t6062 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t6060)
  %t6063 = load i64, ptr %t6062
  %t6064 = call i64 @ax.add(i64 %t6063, i64 %t6061)
  store i64 %t6064, ptr %t6062
  %t6065 = add i64 0, 0
  %t6066 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t6065)
  %t6067 = load i64, ptr %t6066
  %t6068 = add i64 0, 1000
  %t6069 = icmp ugt i64 %t6067, %t6068
  %t6070 = zext i1 %t6069 to i64
  %t6071 = icmp ne i64 %t6070, 0
  br i1 %t6071, label %L1330, label %L1329
L1329:
  %t6072 = call i64 @axiom_out_len()
  %t6073 = add i64 0, 4000000
  %t6074 = icmp ugt i64 %t6072, %t6073
  %t6075 = zext i1 %t6074 to i64
  br label %L1330
L1330:
  %t6076 = phi i64 [ %t6070, %L1328 ], [ %t6075, %L1329 ]
  %t6077 = icmp ne i64 %t6076, 0
  br i1 %t6077, label %L1331, label %L1332
L1331:
  %t6078 = load i64, ptr %slot_0
  %t6079 = ptrtoint ptr @.str.539 to i64
  %t6080 = call i64 @s1_fn_unproven(i64 %t6078, i64 %t6079)
  br label %L1333
L1332:
  br label %L1333
L1333:
  %t6081 = load i64, ptr %slot_0
  %t6082 = load i64, ptr %slot_1
  %t6083 = load i64, ptr %slot_2
  %t6084 = load i64, ptr %slot_3
  %t6085 = call i64 @s1_fn_vc_next(i64 %t6081, i64 %t6082, i64 %t6083, i64 %t6084)
  %t6086 = add i64 0, 0
  %t6087 = add i64 0, 1
  %t6088 = call ptr @ax.cell(ptr @tbl.State.col3, ptr @tbl.State.len, i64 %t6086)
  %t6089 = load i64, ptr %t6088
  %t6090 = call i64 @ax.sub(i64 %t6089, i64 %t6087)
  store i64 %t6090, ptr %t6088
  ret i64 0
}

define i64 @s1_fn_vc_next(i64 %arg_0, i64 %arg_1, i64 %arg_2, i64 %arg_3) {
L1334:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  %slot_14 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 %arg_3, ptr %slot_3
  %t6091 = load i64, ptr %slot_1
  %t6092 = add i64 0, 0
  %t6093 = icmp eq i64 %t6091, %t6092
  %t6094 = zext i1 %t6093 to i64
  %t6095 = icmp ne i64 %t6094, 0
  br i1 %t6095, label %L1335, label %L1336
L1335:
  %t6096 = load i64, ptr %slot_3
  %t6097 = add i64 0, 0
  %t6098 = icmp eq i64 %t6096, %t6097
  %t6099 = zext i1 %t6098 to i64
  %t6100 = icmp ne i64 %t6099, 0
  br i1 %t6100, label %L1338, label %L1339
L1338:
  %t6101 = load i64, ptr %slot_0
  %t6102 = load i64, ptr %slot_2
  %t6103 = call i64 @s1_fn_vc_result(i64 %t6101, i64 %t6102)
  ret i64 0
L1339:
  br label %L1340
L1340:
  %t6104 = add i64 0, 0
  store i64 %t6104, ptr %slot_4
  %t6105 = load i64, ptr %slot_2
  %t6106 = add i64 0, 0
  %t6107 = icmp ne i64 %t6105, %t6106
  %t6108 = zext i1 %t6107 to i64
  %t6109 = icmp ne i64 %t6108, 0
  br i1 %t6109, label %L1341, label %L1342
L1341:
  %t6110 = load i64, ptr %slot_2
  %t6111 = add i64 0, 0
  %t6112 = call i64 @s1_fn_vc_open(i64 %t6110, i64 %t6111)
  store i64 %t6112, ptr %slot_4
  br label %L1343
L1342:
  br label %L1343
L1343:
  %t6113 = load i64, ptr %slot_0
  %t6114 = load i64, ptr %slot_3
  %t6115 = call ptr @ax.cell(ptr @tbl.Conts.col0, ptr @tbl.Conts.len, i64 %t6114)
  %t6116 = load i64, ptr %t6115
  %t6117 = load i64, ptr %slot_3
  %t6118 = call ptr @ax.cell(ptr @tbl.Conts.col1, ptr @tbl.Conts.len, i64 %t6117)
  %t6119 = load i64, ptr %t6118
  %t6120 = load i64, ptr %slot_3
  %t6121 = call ptr @ax.cell(ptr @tbl.Conts.col2, ptr @tbl.Conts.len, i64 %t6120)
  %t6122 = load i64, ptr %t6121
  %t6123 = call i64 @s1_fn_vc_stmts(i64 %t6113, i64 %t6116, i64 %t6119, i64 %t6122)
  %t6124 = load i64, ptr %slot_4
  %t6125 = call i64 @s1_fn_close_parens(i64 %t6124)
  ret i64 0
L1336:
  br label %L1337
L1337:
  %t6126 = load i64, ptr %slot_1
  %t6127 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t6126)
  %t6128 = load i64, ptr %t6127
  store i64 %t6128, ptr %slot_5
  %t6129 = load i64, ptr %slot_1
  %t6130 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t6129)
  %t6131 = load i64, ptr %t6130
  store i64 %t6131, ptr %slot_6
  %t6132 = load i64, ptr %slot_5
  %t6133 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6132)
  %t6134 = load i64, ptr %t6133
  store i64 %t6134, ptr %slot_7
  %t6135 = load i64, ptr %slot_7
  %t6136 = add i64 0, 12
  %t6137 = icmp eq i64 %t6135, %t6136
  %t6138 = zext i1 %t6137 to i64
  %t6139 = icmp ne i64 %t6138, 0
  br i1 %t6139, label %L1344, label %L1345
L1344:
  %t6140 = load i64, ptr %slot_0
  %t6141 = load i64, ptr %slot_5
  %t6142 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6141)
  %t6143 = load i64, ptr %t6142
  %t6144 = call i64 @s1_fn_vc_result(i64 %t6140, i64 %t6143)
  br label %L1346
L1345:
  %t6145 = load i64, ptr %slot_7
  %t6146 = add i64 0, 10
  %t6147 = icmp eq i64 %t6145, %t6146
  %t6148 = zext i1 %t6147 to i64
  %t6149 = icmp ne i64 %t6148, 0
  br i1 %t6149, label %L1348, label %L1347
L1347:
  %t6150 = load i64, ptr %slot_7
  %t6151 = add i64 0, 11
  %t6152 = icmp eq i64 %t6150, %t6151
  %t6153 = zext i1 %t6152 to i64
  br label %L1348
L1348:
  %t6154 = phi i64 [ %t6148, %L1345 ], [ %t6153, %L1347 ]
  %t6155 = icmp ne i64 %t6154, 0
  br i1 %t6155, label %L1349, label %L1350
L1349:
  %t6156 = load i64, ptr %slot_5
  %t6157 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t6156)
  %t6158 = load i64, ptr %t6157
  store i64 %t6158, ptr %slot_8
  %t6159 = load i64, ptr %slot_8
  %t6160 = add i64 0, 0
  %t6161 = call i64 @s1_fn_vc_open(i64 %t6159, i64 %t6160)
  store i64 %t6161, ptr %slot_9
  %t6162 = ptrtoint ptr @.str.540 to i64
  %t6163 = inttoptr i64 %t6162 to ptr
  call void @axiom_out_str(ptr %t6163)
  %t6164 = load i64, ptr %slot_5
  %t6165 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t6164)
  %t6166 = load i64, ptr %t6165
  call void @axiom_out_u64(i64 %t6166)
  %t6167 = ptrtoint ptr @.str.541 to i64
  %t6168 = inttoptr i64 %t6167 to ptr
  call void @axiom_out_str(ptr %t6168)
  %t6169 = load i64, ptr %slot_8
  %t6170 = call i64 @s1_fn_smt_term(i64 %t6169)
  %t6171 = ptrtoint ptr @.str.542 to i64
  %t6172 = inttoptr i64 %t6171 to ptr
  call void @axiom_out_str(ptr %t6172)
  %t6173 = load i64, ptr %slot_0
  %t6174 = load i64, ptr %slot_6
  %t6175 = load i64, ptr %slot_2
  %t6176 = load i64, ptr %slot_3
  %t6177 = call i64 @s1_fn_vc_stmts(i64 %t6173, i64 %t6174, i64 %t6175, i64 %t6176)
  %t6178 = load i64, ptr %slot_9
  %t6179 = add i64 0, 1
  %t6180 = call i64 @ax.add(i64 %t6178, i64 %t6179)
  %t6181 = call i64 @s1_fn_close_parens(i64 %t6180)
  br label %L1351
L1350:
  %t6182 = load i64, ptr %slot_7
  %t6183 = add i64 0, 15
  %t6184 = icmp eq i64 %t6182, %t6183
  %t6185 = zext i1 %t6184 to i64
  %t6186 = icmp ne i64 %t6185, 0
  br i1 %t6186, label %L1352, label %L1353
L1352:
  %t6187 = load i64, ptr %slot_5
  %t6188 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6187)
  %t6189 = load i64, ptr %t6188
  %t6190 = add i64 0, 0
  %t6191 = call i64 @s1_fn_vc_open(i64 %t6189, i64 %t6190)
  store i64 %t6191, ptr %slot_10
  %t6192 = load i64, ptr %slot_0
  %t6193 = load i64, ptr %slot_6
  %t6194 = load i64, ptr %slot_2
  %t6195 = load i64, ptr %slot_3
  %t6196 = call i64 @s1_fn_vc_stmts(i64 %t6192, i64 %t6193, i64 %t6194, i64 %t6195)
  %t6197 = load i64, ptr %slot_10
  %t6198 = call i64 @s1_fn_close_parens(i64 %t6197)
  br label %L1354
L1353:
  %t6199 = load i64, ptr %slot_7
  %t6200 = add i64 0, 13
  %t6201 = icmp eq i64 %t6199, %t6200
  %t6202 = zext i1 %t6201 to i64
  %t6203 = icmp ne i64 %t6202, 0
  br i1 %t6203, label %L1355, label %L1356
L1355:
  %t6204 = load i64, ptr %slot_5
  %t6205 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6204)
  %t6206 = load i64, ptr %t6205
  store i64 %t6206, ptr %slot_11
  %t6207 = load i64, ptr %slot_11
  %t6208 = add i64 0, 0
  %t6209 = call i64 @s1_fn_vc_open(i64 %t6207, i64 %t6208)
  store i64 %t6209, ptr %slot_12
  %t6210 = ptrtoint ptr @.str.543 to i64
  %t6211 = inttoptr i64 %t6210 to ptr
  call void @axiom_out_str(ptr %t6211)
  %t6212 = load i64, ptr %slot_11
  %t6213 = call i64 @s1_fn_smt_term(i64 %t6212)
  %t6214 = ptrtoint ptr @.str.544 to i64
  %t6215 = inttoptr i64 %t6214 to ptr
  call void @axiom_out_str(ptr %t6215)
  %t6216 = load i64, ptr @tbl.Conts.len
  store i64 %t6216, ptr %slot_13
  %t6217 = load i64, ptr %slot_6
  %t6218 = load i64, ptr %slot_2
  %t6219 = load i64, ptr %slot_3
  %t6220 = call i64 @tbl.Conts.insert(i64 %t6217, i64 %t6218, i64 %t6219)
  store i64 %t6220, ptr %slot_14
  %t6221 = load i64, ptr %slot_0
  %t6222 = load i64, ptr %slot_5
  %t6223 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6222)
  %t6224 = load i64, ptr %t6223
  %t6225 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6224)
  %t6226 = load i64, ptr %t6225
  %t6227 = load i64, ptr %slot_5
  %t6228 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6227)
  %t6229 = load i64, ptr %t6228
  %t6230 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6229)
  %t6231 = load i64, ptr %t6230
  %t6232 = load i64, ptr %slot_13
  %t6233 = call i64 @s1_fn_vc_stmts(i64 %t6221, i64 %t6226, i64 %t6231, i64 %t6232)
  %t6234 = ptrtoint ptr @.str.545 to i64
  %t6235 = inttoptr i64 %t6234 to ptr
  call void @axiom_out_str(ptr %t6235)
  %t6236 = load i64, ptr %slot_5
  %t6237 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t6236)
  %t6238 = load i64, ptr %t6237
  %t6239 = add i64 0, 0
  %t6240 = icmp ne i64 %t6238, %t6239
  %t6241 = zext i1 %t6240 to i64
  %t6242 = icmp ne i64 %t6241, 0
  br i1 %t6242, label %L1358, label %L1359
L1358:
  %t6243 = load i64, ptr %slot_0
  %t6244 = load i64, ptr %slot_5
  %t6245 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t6244)
  %t6246 = load i64, ptr %t6245
  %t6247 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6246)
  %t6248 = load i64, ptr %t6247
  %t6249 = load i64, ptr %slot_5
  %t6250 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t6249)
  %t6251 = load i64, ptr %t6250
  %t6252 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6251)
  %t6253 = load i64, ptr %t6252
  %t6254 = load i64, ptr %slot_13
  %t6255 = call i64 @s1_fn_vc_stmts(i64 %t6243, i64 %t6248, i64 %t6253, i64 %t6254)
  br label %L1360
L1359:
  %t6256 = load i64, ptr %slot_0
  %t6257 = load i64, ptr %slot_6
  %t6258 = load i64, ptr %slot_2
  %t6259 = load i64, ptr %slot_3
  %t6260 = call i64 @s1_fn_vc_stmts(i64 %t6256, i64 %t6257, i64 %t6258, i64 %t6259)
  br label %L1360
L1360:
  %t6261 = load i64, ptr %slot_12
  %t6262 = add i64 0, 1
  %t6263 = call i64 @ax.add(i64 %t6261, i64 %t6262)
  %t6264 = call i64 @s1_fn_close_parens(i64 %t6263)
  br label %L1357
L1356:
  %t6265 = load i64, ptr %slot_5
  %t6266 = call i64 @s1_fn_refuse_node(i64 %t6265)
  br label %L1357
L1357:
  br label %L1354
L1354:
  br label %L1351
L1351:
  br label %L1346
L1346:
  ret i64 0
}

define i64 @s1_fn_unproven(i64 %arg_0, i64 %arg_1) {
L1361:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t6267 = load i64, ptr %slot_0
  %t6268 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t6267)
  %t6269 = load i64, ptr %t6268
  %t6270 = ptrtoint ptr @.str.546 to i64
  %t6271 = load i64, ptr %slot_1
  %t6272 = call i64 @s1_fn_refuse_name(i64 %t6269, i64 %t6270, i64 %t6271)
  ret i64 0
}

define i64 @s1_fn_declare_const(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1362:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t6273 = ptrtoint ptr @.str.547 to i64
  %t6274 = inttoptr i64 %t6273 to ptr
  call void @axiom_out_str(ptr %t6274)
  %t6275 = load i64, ptr %slot_0
  %t6276 = inttoptr i64 %t6275 to ptr
  call void @axiom_out_str(ptr %t6276)
  %t6277 = load i64, ptr %slot_1
  call void @axiom_out_u64(i64 %t6277)
  %t6278 = load i64, ptr %slot_2
  %t6279 = add i64 0, 3
  %t6280 = icmp eq i64 %t6278, %t6279
  %t6281 = zext i1 %t6280 to i64
  %t6282 = icmp ne i64 %t6281, 0
  br i1 %t6282, label %L1363, label %L1364
L1363:
  %t6283 = ptrtoint ptr @.str.548 to i64
  %t6284 = inttoptr i64 %t6283 to ptr
  call void @axiom_out_str(ptr %t6284)
  ret i64 0
L1364:
  br label %L1365
L1365:
  %t6285 = ptrtoint ptr @.str.549 to i64
  %t6286 = inttoptr i64 %t6285 to ptr
  call void @axiom_out_str(ptr %t6286)
  %t6287 = load i64, ptr %slot_0
  %t6288 = inttoptr i64 %t6287 to ptr
  call void @axiom_out_str(ptr %t6288)
  %t6289 = load i64, ptr %slot_1
  call void @axiom_out_u64(i64 %t6289)
  %t6290 = ptrtoint ptr @.str.550 to i64
  %t6291 = inttoptr i64 %t6290 to ptr
  call void @axiom_out_str(ptr %t6291)
  ret i64 0
}

define i64 @s1_fn_check_provable(i64 %arg_0) {
L1366:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6292 = add i64 0, 0
  store i64 %t6292, ptr %slot_1
  %t6293 = load i64, ptr %slot_0
  %t6294 = call ptr @ax.cell(ptr @tbl.Fns.col12, ptr @tbl.Fns.len, i64 %t6293)
  %t6295 = load i64, ptr %t6294
  store i64 %t6295, ptr %slot_2
  br label %L1367
L1367:
  %t6296 = load i64, ptr %slot_2
  %t6297 = load i64, ptr %slot_0
  %t6298 = call ptr @ax.cell(ptr @tbl.Fns.col13, ptr @tbl.Fns.len, i64 %t6297)
  %t6299 = load i64, ptr %t6298
  %t6300 = icmp ult i64 %t6296, %t6299
  %t6301 = zext i1 %t6300 to i64
  %t6302 = icmp ne i64 %t6301, 0
  br i1 %t6302, label %L1368, label %L1369
L1368:
  %t6303 = load i64, ptr %slot_2
  %t6304 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6303)
  %t6305 = load i64, ptr %t6304
  store i64 %t6305, ptr %slot_3
  %t6306 = load i64, ptr %slot_3
  %t6307 = call i64 @s1_fn_construct_of(i64 %t6306)
  store i64 %t6307, ptr %slot_4
  %t6308 = load i64, ptr %slot_4
  %t6309 = load i64, ptr @tbl.Constructs.len
  %t6310 = icmp eq i64 %t6308, %t6309
  %t6311 = zext i1 %t6310 to i64
  %t6312 = icmp ne i64 %t6311, 0
  br i1 %t6312, label %L1371, label %L1370
L1370:
  %t6313 = load i64, ptr %slot_4
  %t6314 = call ptr @ax.cell(ptr @tbl.Constructs.col6, ptr @tbl.Constructs.len, i64 %t6313)
  %t6315 = load i64, ptr %t6314
  %t6316 = xor i64 %t6315, 1
  br label %L1371
L1371:
  %t6317 = phi i64 [ %t6311, %L1368 ], [ %t6316, %L1370 ]
  %t6318 = icmp ne i64 %t6317, 0
  br i1 %t6318, label %L1372, label %L1373
L1372:
  call void @axiom_out_reset()
  %t6319 = ptrtoint ptr @.str.551 to i64
  %t6320 = inttoptr i64 %t6319 to ptr
  call void @axiom_out_str(ptr %t6320)
  %t6321 = load i64, ptr %slot_4
  %t6322 = call ptr @ax.cell(ptr @tbl.Constructs.col1, ptr @tbl.Constructs.len, i64 %t6321)
  %t6323 = load i64, ptr %t6322
  %t6324 = inttoptr i64 %t6323 to ptr
  call void @axiom_out_str(ptr %t6324)
  %t6325 = load i64, ptr %slot_0
  %t6326 = call ptr @axiom_out_snapshot()
  %t6327 = ptrtoint ptr %t6326 to i64
  %t6328 = call i64 @s1_fn_unproven(i64 %t6325, i64 %t6327)
  br label %L1374
L1373:
  br label %L1374
L1374:
  %t6329 = load i64, ptr %slot_3
  %t6330 = add i64 0, 2
  %t6331 = icmp eq i64 %t6329, %t6330
  %t6332 = zext i1 %t6331 to i64
  %t6333 = icmp ne i64 %t6332, 0
  br i1 %t6333, label %L1375, label %L1376
L1375:
  %t6334 = load i64, ptr %slot_2
  %t6335 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6334)
  %t6336 = load i64, ptr %t6335
  %t6337 = add i64 0, 2
  %t6338 = icmp ne i64 %t6336, %t6337
  %t6339 = zext i1 %t6338 to i64
  br label %L1376
L1376:
  %t6340 = phi i64 [ %t6332, %L1374 ], [ %t6339, %L1375 ]
  %t6341 = icmp ne i64 %t6340, 0
  br i1 %t6341, label %L1377, label %L1378
L1377:
  %t6342 = load i64, ptr %slot_2
  %t6343 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6342)
  %t6344 = load i64, ptr %t6343
  %t6345 = add i64 0, 3
  %t6346 = icmp ne i64 %t6344, %t6345
  %t6347 = zext i1 %t6346 to i64
  br label %L1378
L1378:
  %t6348 = phi i64 [ %t6340, %L1376 ], [ %t6347, %L1377 ]
  %t6349 = icmp ne i64 %t6348, 0
  br i1 %t6349, label %L1379, label %L1380
L1379:
  %t6350 = load i64, ptr %slot_0
  %t6351 = ptrtoint ptr @.str.552 to i64
  %t6352 = call i64 @s1_fn_unproven(i64 %t6350, i64 %t6351)
  br label %L1381
L1380:
  br label %L1381
L1381:
  %t6353 = load i64, ptr %slot_3
  %t6354 = add i64 0, 4
  %t6355 = icmp eq i64 %t6353, %t6354
  %t6356 = zext i1 %t6355 to i64
  %t6357 = icmp ne i64 %t6356, 0
  br i1 %t6357, label %L1382, label %L1383
L1382:
  %t6358 = add i64 0, 1
  store i64 %t6358, ptr %slot_1
  %t6359 = load i64, ptr %slot_2
  %t6360 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t6359)
  %t6361 = load i64, ptr %t6360
  store i64 %t6361, ptr %slot_5
  %t6362 = load i64, ptr %slot_5
  %t6363 = call ptr @ax.cell(ptr @tbl.Fns.col8, ptr @tbl.Fns.len, i64 %t6362)
  %t6364 = load i64, ptr %t6363
  %t6365 = add i64 0, 0
  %t6366 = icmp ne i64 %t6364, %t6365
  %t6367 = zext i1 %t6366 to i64
  %t6368 = icmp ne i64 %t6367, 0
  br i1 %t6368, label %L1386, label %L1385
L1385:
  %t6369 = load i64, ptr %slot_5
  %t6370 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t6369)
  %t6371 = load i64, ptr %t6370
  %t6372 = add i64 0, 4
  %t6373 = icmp eq i64 %t6371, %t6372
  %t6374 = zext i1 %t6373 to i64
  br label %L1386
L1386:
  %t6375 = phi i64 [ %t6367, %L1382 ], [ %t6374, %L1385 ]
  %t6376 = icmp ne i64 %t6375, 0
  br i1 %t6376, label %L1387, label %L1388
L1387:
  %t6377 = load i64, ptr %slot_0
  %t6378 = ptrtoint ptr @.str.553 to i64
  %t6379 = call i64 @s1_fn_unproven(i64 %t6377, i64 %t6378)
  br label %L1389
L1388:
  br label %L1389
L1389:
  %t6380 = load i64, ptr %slot_5
  %t6381 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6380)
  %t6382 = load i64, ptr %t6381
  %t6383 = add i64 0, 0
  %t6384 = icmp eq i64 %t6382, %t6383
  %t6385 = zext i1 %t6384 to i64
  %t6386 = icmp ne i64 %t6385, 0
  br i1 %t6386, label %L1390, label %L1391
L1390:
  %t6387 = load i64, ptr %slot_5
  %t6388 = add i64 0, 1
  %t6389 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6387)
  store i64 %t6388, ptr %t6389
  br label %L1392
L1391:
  br label %L1392
L1392:
  br label %L1384
L1383:
  br label %L1384
L1384:
  %t6390 = load i64, ptr %slot_2
  %t6391 = add i64 0, 1
  %t6392 = call i64 @ax.add(i64 %t6390, i64 %t6391)
  store i64 %t6392, ptr %slot_2
  br label %L1367
L1369:
  %t6393 = load i64, ptr %slot_1
  ret i64 %t6393
}

define i64 @s1_fn_smt_header(i64 %arg_0) {
L1393:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 0, ptr @tbl.Guards.len
  %t6394 = add i64 0, 0
  %t6395 = add i64 0, 1
  %t6396 = add i64 0, 0
  %t6397 = call i64 @tbl.Guards.insert(i64 %t6394, i64 %t6395, i64 %t6396)
  store i64 %t6397, ptr %slot_1
  call void @axiom_out_reset()
  %t6398 = ptrtoint ptr @.str.554 to i64
  %t6399 = inttoptr i64 %t6398 to ptr
  call void @axiom_out_str(ptr %t6399)
  %t6400 = load i64, ptr %slot_0
  %t6401 = call ptr @ax.cell(ptr @tbl.Fns.col1, ptr @tbl.Fns.len, i64 %t6400)
  %t6402 = load i64, ptr %t6401
  store i64 %t6402, ptr %slot_2
  %t6403 = add i64 0, 0
  store i64 %t6403, ptr %slot_3
  br label %L1394
L1394:
  %t6404 = load i64, ptr %slot_2
  %t6405 = add i64 0, 0
  %t6406 = icmp ne i64 %t6404, %t6405
  %t6407 = zext i1 %t6406 to i64
  %t6408 = icmp ne i64 %t6407, 0
  br i1 %t6408, label %L1395, label %L1396
L1395:
  %t6409 = load i64, ptr %slot_2
  %t6410 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t6409)
  %t6411 = load i64, ptr %t6410
  %t6412 = add i64 0, 4
  %t6413 = icmp ne i64 %t6411, %t6412
  %t6414 = zext i1 %t6413 to i64
  %t6415 = icmp ne i64 %t6414, 0
  br i1 %t6415, label %L1397, label %L1398
L1397:
  %t6416 = ptrtoint ptr @.str.555 to i64
  %t6417 = load i64, ptr %slot_3
  %t6418 = load i64, ptr %slot_2
  %t6419 = call ptr @ax.cell(ptr @tbl.Params.col1, ptr @tbl.Params.len, i64 %t6418)
  %t6420 = load i64, ptr %t6419
  %t6421 = call i64 @s1_fn_declare_const(i64 %t6416, i64 %t6417, i64 %t6420)
  br label %L1399
L1398:
  br label %L1399
L1399:
  %t6422 = load i64, ptr %slot_3
  %t6423 = add i64 0, 1
  %t6424 = call i64 @ax.add(i64 %t6422, i64 %t6423)
  store i64 %t6424, ptr %slot_3
  %t6425 = load i64, ptr %slot_2
  %t6426 = call ptr @ax.cell(ptr @tbl.Params.col2, ptr @tbl.Params.len, i64 %t6425)
  %t6427 = load i64, ptr %t6426
  store i64 %t6427, ptr %slot_2
  br label %L1394
L1396:
  %t6428 = load i64, ptr %slot_0
  %t6429 = call ptr @ax.cell(ptr @tbl.Fns.col12, ptr @tbl.Fns.len, i64 %t6428)
  %t6430 = load i64, ptr %t6429
  store i64 %t6430, ptr %slot_4
  br label %L1400
L1400:
  %t6431 = load i64, ptr %slot_4
  %t6432 = load i64, ptr %slot_0
  %t6433 = call ptr @ax.cell(ptr @tbl.Fns.col13, ptr @tbl.Fns.len, i64 %t6432)
  %t6434 = load i64, ptr %t6433
  %t6435 = icmp ult i64 %t6431, %t6434
  %t6436 = zext i1 %t6435 to i64
  %t6437 = icmp ne i64 %t6436, 0
  br i1 %t6437, label %L1401, label %L1402
L1401:
  %t6438 = load i64, ptr %slot_4
  %t6439 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6438)
  %t6440 = load i64, ptr %t6439
  %t6441 = add i64 0, 4
  %t6442 = icmp eq i64 %t6440, %t6441
  %t6443 = zext i1 %t6442 to i64
  %t6444 = icmp ne i64 %t6443, 0
  br i1 %t6444, label %L1403, label %L1404
L1403:
  %t6445 = load i64, ptr %slot_4
  %t6446 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6445)
  %t6447 = load i64, ptr %t6446
  %t6448 = add i64 0, 1
  %t6449 = icmp ne i64 %t6447, %t6448
  %t6450 = zext i1 %t6449 to i64
  br label %L1404
L1404:
  %t6451 = phi i64 [ %t6443, %L1401 ], [ %t6450, %L1403 ]
  %t6452 = icmp ne i64 %t6451, 0
  br i1 %t6452, label %L1405, label %L1406
L1405:
  %t6453 = ptrtoint ptr @.str.556 to i64
  %t6454 = load i64, ptr %slot_4
  %t6455 = load i64, ptr %slot_4
  %t6456 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6455)
  %t6457 = load i64, ptr %t6456
  %t6458 = call i64 @s1_fn_declare_const(i64 %t6453, i64 %t6454, i64 %t6457)
  br label %L1407
L1406:
  br label %L1407
L1407:
  %t6459 = load i64, ptr %slot_4
  %t6460 = add i64 0, 1
  %t6461 = call i64 @ax.add(i64 %t6459, i64 %t6460)
  store i64 %t6461, ptr %slot_4
  br label %L1400
L1402:
  %t6462 = ptrtoint ptr @.str.557 to i64
  %t6463 = inttoptr i64 %t6462 to ptr
  call void @axiom_out_str(ptr %t6463)
  %t6464 = load i64, ptr %slot_0
  %t6465 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t6464)
  %t6466 = load i64, ptr %t6465
  %t6467 = call i64 @s1_fn_smt_conditions(i64 %t6466)
  %t6468 = ptrtoint ptr @.str.558 to i64
  %t6469 = inttoptr i64 %t6468 to ptr
  call void @axiom_out_str(ptr %t6469)
  ret i64 0
}

define i64 @s1_fn_has_input(i64 %arg_0) {
L1408:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6470 = load i64, ptr %slot_0
  %t6471 = call i64 @s1_fn_smt_header(i64 %t6470)
  %t6472 = ptrtoint ptr @.str.559 to i64
  %t6473 = inttoptr i64 %t6472 to ptr
  call void @axiom_out_str(ptr %t6473)
  %t6474 = call i64 @axiom_io_check_z3_buf()
  store i64 %t6474, ptr %slot_1
  %t6475 = load i64, ptr %slot_1
  %t6476 = add i64 0, 0
  %t6477 = icmp eq i64 %t6475, %t6476
  %t6478 = zext i1 %t6477 to i64
  %t6479 = icmp ne i64 %t6478, 0
  br i1 %t6479, label %L1409, label %L1410
L1409:
  %t6480 = load i64, ptr %slot_0
  %t6481 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t6480)
  %t6482 = load i64, ptr %t6481
  %t6483 = ptrtoint ptr @.str.560 to i64
  %t6484 = ptrtoint ptr @.str.561 to i64
  %t6485 = call i64 @s1_fn_refuse_name(i64 %t6482, i64 %t6483, i64 %t6484)
  br label %L1411
L1410:
  br label %L1411
L1411:
  %t6486 = load i64, ptr %slot_1
  %t6487 = add i64 0, 1
  %t6488 = icmp eq i64 %t6486, %t6487
  %t6489 = zext i1 %t6488 to i64
  ret i64 %t6489
}

define i64 @s1_fn_is_term(i64 %arg_0) {
L1412:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6490 = load i64, ptr %slot_0
  %t6491 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6490)
  %t6492 = load i64, ptr %t6491
  store i64 %t6492, ptr %slot_1
  %t6493 = load i64, ptr %slot_1
  %t6494 = add i64 0, 3
  %t6495 = icmp eq i64 %t6493, %t6494
  %t6496 = zext i1 %t6495 to i64
  %t6497 = icmp ne i64 %t6496, 0
  br i1 %t6497, label %L1413, label %L1414
L1413:
  %t6498 = load i64, ptr %slot_0
  %t6499 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6498)
  %t6500 = load i64, ptr %t6499
  %t6501 = call i64 @s1_fn_is_term(i64 %t6500)
  %t6502 = icmp ne i64 %t6501, 0
  br i1 %t6502, label %L1416, label %L1417
L1416:
  %t6503 = load i64, ptr %slot_0
  %t6504 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t6503)
  %t6505 = load i64, ptr %t6504
  %t6506 = call i64 @s1_fn_is_term(i64 %t6505)
  br label %L1417
L1417:
  %t6507 = phi i64 [ %t6501, %L1413 ], [ %t6506, %L1416 ]
  ret i64 %t6507
L1414:
  br label %L1415
L1415:
  %t6508 = load i64, ptr %slot_1
  %t6509 = add i64 0, 6
  %t6510 = icmp eq i64 %t6508, %t6509
  %t6511 = zext i1 %t6510 to i64
  %t6512 = icmp ne i64 %t6511, 0
  br i1 %t6512, label %L1418, label %L1419
L1418:
  %t6513 = load i64, ptr %slot_0
  %t6514 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6513)
  %t6515 = load i64, ptr %t6514
  %t6516 = call i64 @s1_fn_is_term(i64 %t6515)
  ret i64 %t6516
L1419:
  br label %L1420
L1420:
  %t6517 = load i64, ptr %slot_1
  %t6518 = add i64 0, 1
  %t6519 = icmp eq i64 %t6517, %t6518
  %t6520 = zext i1 %t6519 to i64
  %t6521 = icmp ne i64 %t6520, 0
  br i1 %t6521, label %L1422, label %L1421
L1421:
  %t6522 = load i64, ptr %slot_1
  %t6523 = add i64 0, 9
  %t6524 = icmp eq i64 %t6522, %t6523
  %t6525 = zext i1 %t6524 to i64
  br label %L1422
L1422:
  %t6526 = phi i64 [ %t6520, %L1420 ], [ %t6525, %L1421 ]
  %t6527 = icmp ne i64 %t6526, 0
  br i1 %t6527, label %L1424, label %L1423
L1423:
  %t6528 = load i64, ptr %slot_1
  %t6529 = add i64 0, 2
  %t6530 = icmp eq i64 %t6528, %t6529
  %t6531 = zext i1 %t6530 to i64
  %t6532 = icmp ne i64 %t6531, 0
  br i1 %t6532, label %L1425, label %L1426
L1425:
  %t6533 = load i64, ptr %slot_0
  %t6534 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6533)
  %t6535 = load i64, ptr %t6534
  %t6536 = add i64 0, 2
  %t6537 = icmp eq i64 %t6535, %t6536
  %t6538 = zext i1 %t6537 to i64
  %t6539 = icmp ne i64 %t6538, 0
  br i1 %t6539, label %L1428, label %L1427
L1427:
  %t6540 = load i64, ptr %slot_0
  %t6541 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t6540)
  %t6542 = load i64, ptr %t6541
  %t6543 = add i64 0, 3
  %t6544 = icmp eq i64 %t6542, %t6543
  %t6545 = zext i1 %t6544 to i64
  br label %L1428
L1428:
  %t6546 = phi i64 [ %t6538, %L1425 ], [ %t6545, %L1427 ]
  br label %L1426
L1426:
  %t6547 = phi i64 [ %t6531, %L1423 ], [ %t6546, %L1428 ]
  br label %L1424
L1424:
  %t6548 = phi i64 [ %t6526, %L1422 ], [ %t6547, %L1426 ]
  ret i64 %t6548
}

define i64 @s1_fn_solve(i64 %arg_0) {
L1429:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6549 = load i64, ptr %slot_0
  %t6550 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t6549)
  %t6551 = load i64, ptr %t6550
  %t6552 = add i64 0, 0
  %t6553 = icmp ne i64 %t6551, %t6552
  %t6554 = zext i1 %t6553 to i64
  %t6555 = icmp ne i64 %t6554, 0
  br i1 %t6555, label %L1430, label %L1431
L1430:
  %t6556 = load i64, ptr %slot_0
  %t6557 = call i64 @s1_fn_has_input(i64 %t6556)
  %t6558 = xor i64 %t6557, 1
  br label %L1431
L1431:
  %t6559 = phi i64 [ %t6554, %L1429 ], [ %t6558, %L1430 ]
  %t6560 = icmp ne i64 %t6559, 0
  br i1 %t6560, label %L1432, label %L1433
L1432:
  %t6561 = add i64 0, 2
  ret i64 %t6561
L1433:
  br label %L1434
L1434:
  store i64 0, ptr @tbl.Conts.len
  %t6562 = add i64 0, 0
  %t6563 = add i64 0, 0
  %t6564 = add i64 0, 0
  %t6565 = call i64 @tbl.Conts.insert(i64 %t6562, i64 %t6563, i64 %t6564)
  store i64 %t6565, ptr %slot_1
  %t6566 = load i64, ptr %slot_0
  %t6567 = call i64 @s1_fn_smt_header(i64 %t6566)
  %t6568 = ptrtoint ptr @.str.562 to i64
  %t6569 = inttoptr i64 %t6568 to ptr
  call void @axiom_out_str(ptr %t6569)
  %t6570 = load i64, ptr %slot_0
  %t6571 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t6570)
  %t6572 = load i64, ptr %t6571
  store i64 %t6572, ptr %slot_2
  %t6573 = load i64, ptr %slot_0
  %t6574 = load i64, ptr %slot_2
  %t6575 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6574)
  %t6576 = load i64, ptr %t6575
  %t6577 = load i64, ptr %slot_2
  %t6578 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t6577)
  %t6579 = load i64, ptr %t6578
  %t6580 = add i64 0, 0
  %t6581 = call i64 @s1_fn_vc_stmts(i64 %t6573, i64 %t6576, i64 %t6579, i64 %t6580)
  %t6582 = ptrtoint ptr @.str.563 to i64
  %t6583 = inttoptr i64 %t6582 to ptr
  call void @axiom_out_str(ptr %t6583)
  %t6584 = call i64 @axiom_io_check_z3_buf()
  ret i64 %t6584
}

define i64 @s1_fn_prove(i64 %arg_0) {
L1435:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6585 = load i64, ptr %slot_0
  %t6586 = call i64 @s1_fn_check_provable(i64 %t6585)
  store i64 %t6586, ptr %slot_1
  %t6587 = load i64, ptr %slot_0
  %t6588 = call i64 @s1_fn_solve(i64 %t6587)
  store i64 %t6588, ptr %slot_2
  %t6589 = load i64, ptr %slot_2
  %t6590 = add i64 0, 1
  %t6591 = icmp eq i64 %t6589, %t6590
  %t6592 = zext i1 %t6591 to i64
  %t6593 = icmp ne i64 %t6592, 0
  br i1 %t6593, label %L1436, label %L1437
L1436:
  %t6594 = load i64, ptr %slot_1
  %t6595 = xor i64 %t6594, 1
  br label %L1437
L1437:
  %t6596 = phi i64 [ %t6592, %L1435 ], [ %t6595, %L1436 ]
  %t6597 = icmp ne i64 %t6596, 0
  br i1 %t6597, label %L1438, label %L1439
L1438:
  %t6598 = load i64, ptr %slot_0
  %t6599 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t6598)
  %t6600 = load i64, ptr %t6599
  %t6601 = ptrtoint ptr @.str.564 to i64
  %t6602 = ptrtoint ptr @.str.565 to i64
  %t6603 = call i64 @s1_fn_refuse_name(i64 %t6600, i64 %t6601, i64 %t6602)
  br label %L1440
L1439:
  %t6604 = load i64, ptr %slot_2
  %t6605 = add i64 0, 1
  %t6606 = icmp eq i64 %t6604, %t6605
  %t6607 = zext i1 %t6606 to i64
  %t6608 = icmp ne i64 %t6607, 0
  br i1 %t6608, label %L1441, label %L1442
L1441:
  %t6609 = load i64, ptr %slot_0
  %t6610 = ptrtoint ptr @.str.566 to i64
  %t6611 = call i64 @s1_fn_unproven(i64 %t6609, i64 %t6610)
  br label %L1443
L1442:
  %t6612 = load i64, ptr %slot_2
  %t6613 = add i64 0, 0
  %t6614 = icmp ne i64 %t6612, %t6613
  %t6615 = zext i1 %t6614 to i64
  %t6616 = icmp ne i64 %t6615, 0
  br i1 %t6616, label %L1444, label %L1445
L1444:
  %t6617 = load i64, ptr %slot_0
  %t6618 = ptrtoint ptr @.str.567 to i64
  %t6619 = call i64 @s1_fn_unproven(i64 %t6617, i64 %t6618)
  br label %L1446
L1445:
  br label %L1446
L1446:
  br label %L1443
L1443:
  br label %L1440
L1440:
  ret i64 0
}

define i64 @s1_fn_prove_all() {
L1447:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %t6620 = add i64 0, 0
  store i64 %t6620, ptr %slot_0
  %t6621 = add i64 0, 0
  store i64 %t6621, ptr %slot_1
  br label %L1448
L1448:
  %t6622 = load i64, ptr %slot_1
  %t6623 = load i64, ptr @tbl.Fns.len
  %t6624 = icmp ult i64 %t6622, %t6623
  %t6625 = zext i1 %t6624 to i64
  %t6626 = icmp ne i64 %t6625, 0
  br i1 %t6626, label %L1449, label %L1450
L1449:
  %t6627 = load i64, ptr %slot_1
  %t6628 = call ptr @ax.cell(ptr @tbl.Fns.col6, ptr @tbl.Fns.len, i64 %t6627)
  %t6629 = load i64, ptr %t6628
  %t6630 = add i64 0, 0
  %t6631 = icmp ne i64 %t6629, %t6630
  %t6632 = zext i1 %t6631 to i64
  %t6633 = icmp ne i64 %t6632, 0
  br i1 %t6633, label %L1451, label %L1452
L1451:
  %t6634 = load i64, ptr %slot_1
  %t6635 = add i64 0, 1
  %t6636 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6634)
  store i64 %t6635, ptr %t6636
  %t6637 = load i64, ptr %slot_0
  %t6638 = add i64 0, 1
  %t6639 = call i64 @ax.add(i64 %t6637, i64 %t6638)
  store i64 %t6639, ptr %slot_0
  br label %L1453
L1452:
  br label %L1453
L1453:
  %t6640 = load i64, ptr %slot_1
  %t6641 = add i64 0, 1
  %t6642 = call i64 @ax.add(i64 %t6640, i64 %t6641)
  store i64 %t6642, ptr %slot_1
  br label %L1448
L1450:
  %t6643 = load i64, ptr %slot_0
  %t6644 = add i64 0, 0
  %t6645 = icmp ugt i64 %t6643, %t6644
  %t6646 = zext i1 %t6645 to i64
  store i64 %t6646, ptr %slot_2
  br label %L1454
L1454:
  %t6647 = load i64, ptr %slot_2
  %t6648 = icmp ne i64 %t6647, 0
  br i1 %t6648, label %L1455, label %L1456
L1455:
  %t6649 = add i64 0, 0
  store i64 %t6649, ptr %slot_2
  %t6650 = add i64 0, 0
  store i64 %t6650, ptr %slot_1
  br label %L1457
L1457:
  %t6651 = load i64, ptr %slot_1
  %t6652 = load i64, ptr @tbl.Fns.len
  %t6653 = icmp ult i64 %t6651, %t6652
  %t6654 = zext i1 %t6653 to i64
  %t6655 = icmp ne i64 %t6654, 0
  br i1 %t6655, label %L1458, label %L1459
L1458:
  %t6656 = load i64, ptr %slot_1
  %t6657 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6656)
  %t6658 = load i64, ptr %t6657
  %t6659 = add i64 0, 1
  %t6660 = icmp eq i64 %t6658, %t6659
  %t6661 = zext i1 %t6660 to i64
  %t6662 = icmp ne i64 %t6661, 0
  br i1 %t6662, label %L1460, label %L1461
L1460:
  %t6663 = load i64, ptr %slot_1
  %t6664 = add i64 0, 2
  %t6665 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6663)
  store i64 %t6664, ptr %t6665
  %t6666 = load i64, ptr %slot_1
  %t6667 = call i64 @s1_fn_prove(i64 %t6666)
  %t6668 = add i64 0, 1
  store i64 %t6668, ptr %slot_2
  br label %L1462
L1461:
  br label %L1462
L1462:
  %t6669 = load i64, ptr %slot_1
  %t6670 = add i64 0, 1
  %t6671 = call i64 @ax.add(i64 %t6669, i64 %t6670)
  store i64 %t6671, ptr %slot_1
  br label %L1457
L1459:
  br label %L1454
L1456:
  %t6672 = call i64 @s1_fn_check_inputs()
  %t6673 = load i64, ptr %slot_0
  ret i64 %t6673
}

define i64 @s1_fn_check_inputs() {
L1463:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %t6674 = add i64 0, 0
  store i64 %t6674, ptr %slot_0
  br label %L1464
L1464:
  %t6675 = load i64, ptr %slot_0
  %t6676 = load i64, ptr @tbl.Fns.len
  %t6677 = icmp ult i64 %t6675, %t6676
  %t6678 = zext i1 %t6677 to i64
  %t6679 = icmp ne i64 %t6678, 0
  br i1 %t6679, label %L1465, label %L1466
L1465:
  %t6680 = load i64, ptr %slot_0
  %t6681 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6680)
  %t6682 = load i64, ptr %t6681
  %t6683 = add i64 0, 0
  %t6684 = icmp eq i64 %t6682, %t6683
  %t6685 = zext i1 %t6684 to i64
  %t6686 = icmp ne i64 %t6685, 0
  br i1 %t6686, label %L1467, label %L1468
L1467:
  %t6687 = load i64, ptr %slot_0
  %t6688 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t6687)
  %t6689 = load i64, ptr %t6688
  %t6690 = add i64 0, 0
  %t6691 = icmp ne i64 %t6689, %t6690
  %t6692 = zext i1 %t6691 to i64
  br label %L1468
L1468:
  %t6693 = phi i64 [ %t6685, %L1465 ], [ %t6692, %L1467 ]
  %t6694 = icmp ne i64 %t6693, 0
  br i1 %t6694, label %L1469, label %L1470
L1469:
  %t6695 = add i64 0, 1
  store i64 %t6695, ptr %slot_1
  %t6696 = load i64, ptr %slot_0
  %t6697 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t6696)
  %t6698 = load i64, ptr %t6697
  store i64 %t6698, ptr %slot_2
  br label %L1472
L1472:
  %t6699 = load i64, ptr %slot_2
  %t6700 = add i64 0, 0
  %t6701 = icmp ne i64 %t6699, %t6700
  %t6702 = zext i1 %t6701 to i64
  %t6703 = icmp ne i64 %t6702, 0
  br i1 %t6703, label %L1473, label %L1474
L1473:
  %t6704 = load i64, ptr %slot_2
  %t6705 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t6704)
  %t6706 = load i64, ptr %t6705
  %t6707 = call i64 @s1_fn_is_term(i64 %t6706)
  %t6708 = xor i64 %t6707, 1
  %t6709 = icmp ne i64 %t6708, 0
  br i1 %t6709, label %L1475, label %L1476
L1475:
  %t6710 = add i64 0, 0
  store i64 %t6710, ptr %slot_1
  br label %L1477
L1476:
  br label %L1477
L1477:
  %t6711 = load i64, ptr %slot_2
  %t6712 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t6711)
  %t6713 = load i64, ptr %t6712
  store i64 %t6713, ptr %slot_2
  br label %L1472
L1474:
  %t6714 = load i64, ptr %slot_1
  %t6715 = icmp ne i64 %t6714, 0
  br i1 %t6715, label %L1478, label %L1479
L1478:
  %t6716 = load i64, ptr %slot_0
  %t6717 = call i64 @s1_fn_has_input(i64 %t6716)
  store i64 %t6717, ptr %slot_3
  br label %L1480
L1479:
  br label %L1480
L1480:
  br label %L1471
L1470:
  br label %L1471
L1471:
  %t6718 = load i64, ptr %slot_0
  %t6719 = add i64 0, 1
  %t6720 = call i64 @ax.add(i64 %t6718, i64 %t6719)
  store i64 %t6720, ptr %slot_0
  br label %L1464
L1466:
  ret i64 0
}

define i64 @s1_fn_report_proofs(i64 %arg_0, i64 %arg_1) {
L1481:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t6721 = add i64 0, 0
  store i64 %t6721, ptr %slot_2
  %t6722 = add i64 0, 0
  store i64 %t6722, ptr %slot_3
  br label %L1482
L1482:
  %t6723 = load i64, ptr %slot_3
  %t6724 = load i64, ptr @tbl.Fns.len
  %t6725 = icmp ult i64 %t6723, %t6724
  %t6726 = zext i1 %t6725 to i64
  %t6727 = icmp ne i64 %t6726, 0
  br i1 %t6727, label %L1483, label %L1484
L1483:
  %t6728 = load i64, ptr %slot_3
  %t6729 = call ptr @ax.cell(ptr @tbl.Fns.col12, ptr @tbl.Fns.len, i64 %t6728)
  %t6730 = load i64, ptr %t6729
  store i64 %t6730, ptr %slot_4
  br label %L1485
L1485:
  %t6731 = load i64, ptr %slot_3
  %t6732 = call ptr @ax.cell(ptr @tbl.Fns.col14, ptr @tbl.Fns.len, i64 %t6731)
  %t6733 = load i64, ptr %t6732
  %t6734 = add i64 0, 0
  %t6735 = icmp eq i64 %t6733, %t6734
  %t6736 = zext i1 %t6735 to i64
  %t6737 = icmp ne i64 %t6736, 0
  br i1 %t6737, label %L1488, label %L1489
L1488:
  %t6738 = load i64, ptr %slot_4
  %t6739 = load i64, ptr %slot_3
  %t6740 = call ptr @ax.cell(ptr @tbl.Fns.col13, ptr @tbl.Fns.len, i64 %t6739)
  %t6741 = load i64, ptr %t6740
  %t6742 = icmp ult i64 %t6738, %t6741
  %t6743 = zext i1 %t6742 to i64
  br label %L1489
L1489:
  %t6744 = phi i64 [ %t6736, %L1485 ], [ %t6743, %L1488 ]
  %t6745 = icmp ne i64 %t6744, 0
  br i1 %t6745, label %L1486, label %L1487
L1486:
  %t6746 = load i64, ptr %slot_4
  %t6747 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6746)
  %t6748 = load i64, ptr %t6747
  %t6749 = add i64 0, 7
  %t6750 = icmp eq i64 %t6748, %t6749
  %t6751 = zext i1 %t6750 to i64
  %t6752 = icmp ne i64 %t6751, 0
  br i1 %t6752, label %L1490, label %L1491
L1490:
  %t6753 = load i64, ptr %slot_4
  %t6754 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t6753)
  %t6755 = load i64, ptr %t6754
  %t6756 = add i64 0, 4
  %t6757 = icmp eq i64 %t6755, %t6756
  %t6758 = zext i1 %t6757 to i64
  br label %L1491
L1491:
  %t6759 = phi i64 [ %t6751, %L1486 ], [ %t6758, %L1490 ]
  store i64 %t6759, ptr %slot_5
  %t6760 = load i64, ptr %slot_5
  %t6761 = icmp ne i64 %t6760, 0
  br i1 %t6761, label %L1493, label %L1492
L1492:
  %t6762 = load i64, ptr %slot_4
  %t6763 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t6762)
  %t6764 = load i64, ptr %t6763
  %t6765 = add i64 0, 4
  %t6766 = icmp eq i64 %t6764, %t6765
  %t6767 = zext i1 %t6766 to i64
  br label %L1493
L1493:
  %t6768 = phi i64 [ %t6760, %L1491 ], [ %t6767, %L1492 ]
  %t6769 = icmp ne i64 %t6768, 0
  br i1 %t6769, label %L1494, label %L1495
L1494:
  %t6770 = load i64, ptr %slot_4
  %t6771 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t6770)
  %t6772 = load i64, ptr %t6771
  %t6773 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t6772)
  %t6774 = load i64, ptr %t6773
  %t6775 = add i64 0, 0
  %t6776 = icmp ne i64 %t6774, %t6775
  %t6777 = zext i1 %t6776 to i64
  br label %L1495
L1495:
  %t6778 = phi i64 [ %t6768, %L1493 ], [ %t6777, %L1494 ]
  %t6779 = icmp ne i64 %t6778, 0
  br i1 %t6779, label %L1496, label %L1497
L1496:
  %t6780 = load i64, ptr %slot_4
  %t6781 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t6780)
  %t6782 = load i64, ptr %t6781
  store i64 %t6782, ptr %slot_6
  %t6783 = load i64, ptr %slot_5
  %t6784 = icmp ne i64 %t6783, 0
  br i1 %t6784, label %L1499, label %L1500
L1499:
  %t6785 = load i64, ptr %slot_4
  %t6786 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t6785)
  %t6787 = load i64, ptr %t6786
  store i64 %t6787, ptr %slot_6
  br label %L1501
L1500:
  br label %L1501
L1501:
  %t6788 = load i64, ptr %slot_1
  %t6789 = icmp ne i64 %t6788, 0
  br i1 %t6789, label %L1502, label %L1503
L1502:
  %t6790 = load i64, ptr %slot_6
  %t6791 = ptrtoint ptr @.str.568 to i64
  %t6792 = ptrtoint ptr @.str.569 to i64
  %t6793 = call i64 @s1_fn_refuse_name(i64 %t6790, i64 %t6791, i64 %t6792)
  br label %L1504
L1503:
  br label %L1504
L1504:
  %t6794 = load i64, ptr %slot_2
  %t6795 = add i64 0, 1
  %t6796 = call i64 @ax.add(i64 %t6794, i64 %t6795)
  store i64 %t6796, ptr %slot_2
  br label %L1498
L1497:
  br label %L1498
L1498:
  %t6797 = load i64, ptr %slot_4
  %t6798 = add i64 0, 1
  %t6799 = call i64 @ax.add(i64 %t6797, i64 %t6798)
  store i64 %t6799, ptr %slot_4
  br label %L1485
L1487:
  %t6800 = load i64, ptr %slot_3
  %t6801 = add i64 0, 1
  %t6802 = call i64 @ax.add(i64 %t6800, i64 %t6801)
  store i64 %t6802, ptr %slot_3
  br label %L1482
L1484:
  %t6803 = load i64, ptr %slot_0
  %t6804 = add i64 0, 0
  %t6805 = icmp ugt i64 %t6803, %t6804
  %t6806 = zext i1 %t6805 to i64
  %t6807 = icmp ne i64 %t6806, 0
  br i1 %t6807, label %L1505, label %L1506
L1505:
  %t6808 = ptrtoint ptr @.str.570 to i64
  %t6809 = load i64, ptr %slot_0
  %t6810 = inttoptr i64 %t6808 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t6810)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t6809)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  br label %L1507
L1506:
  br label %L1507
L1507:
  %t6811 = load i64, ptr %slot_2
  %t6812 = add i64 0, 0
  %t6813 = icmp ugt i64 %t6811, %t6812
  %t6814 = zext i1 %t6813 to i64
  %t6815 = icmp ne i64 %t6814, 0
  br i1 %t6815, label %L1508, label %L1509
L1508:
  %t6816 = ptrtoint ptr @.str.571 to i64
  %t6817 = load i64, ptr %slot_2
  %t6818 = inttoptr i64 %t6816 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t6818)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t6817)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  br label %L1510
L1509:
  br label %L1510
L1510:
  ret i64 0
}

define i64 @s1_fn_emit_tok(i64 %arg_0) {
L1511:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6819 = add i64 0, 0
  %t6820 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t6819)
  %t6821 = load i64, ptr %t6820
  %t6822 = load i64, ptr %slot_0
  %t6823 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t6822)
  %t6824 = load i64, ptr %t6823
  %t6825 = load i64, ptr %slot_0
  %t6826 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t6825)
  %t6827 = load i64, ptr %t6826
  %t6828 = inttoptr i64 %t6821 to ptr
  call void @axiom_out_slice(ptr %t6828, i64 %t6824, i64 %t6827)
  ret i64 0
}

define i64 @s1_fn_emit_tmp(i64 %arg_0) {
L1512:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6829 = ptrtoint ptr @.str.572 to i64
  %t6830 = inttoptr i64 %t6829 to ptr
  call void @axiom_out_str(ptr %t6830)
  %t6831 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t6831)
  ret i64 0
}

define i64 @s1_fn_new_tmp() {
L1513:
  %slot_0 = alloca i64
  %t6832 = add i64 0, 0
  %t6833 = call ptr @ax.cell(ptr @tbl.State.col9, ptr @tbl.State.len, i64 %t6832)
  %t6834 = load i64, ptr %t6833
  %t6835 = add i64 0, 1
  %t6836 = call i64 @ax.add(i64 %t6834, i64 %t6835)
  store i64 %t6836, ptr %slot_0
  %t6837 = add i64 0, 0
  %t6838 = load i64, ptr %slot_0
  %t6839 = call ptr @ax.cell(ptr @tbl.State.col9, ptr @tbl.State.len, i64 %t6837)
  store i64 %t6838, ptr %t6839
  %t6840 = ptrtoint ptr @.str.573 to i64
  %t6841 = inttoptr i64 %t6840 to ptr
  call void @axiom_out_str(ptr %t6841)
  %t6842 = load i64, ptr %slot_0
  %t6843 = call i64 @s1_fn_emit_tmp(i64 %t6842)
  %t6844 = ptrtoint ptr @.str.574 to i64
  %t6845 = inttoptr i64 %t6844 to ptr
  call void @axiom_out_str(ptr %t6845)
  %t6846 = load i64, ptr %slot_0
  ret i64 %t6846
}

define i64 @s1_fn_new_label() {
L1514:
  %slot_0 = alloca i64
  %t6847 = add i64 0, 0
  %t6848 = call ptr @ax.cell(ptr @tbl.State.col10, ptr @tbl.State.len, i64 %t6847)
  %t6849 = load i64, ptr %t6848
  %t6850 = add i64 0, 1
  %t6851 = call i64 @ax.add(i64 %t6849, i64 %t6850)
  store i64 %t6851, ptr %slot_0
  %t6852 = add i64 0, 0
  %t6853 = load i64, ptr %slot_0
  %t6854 = call ptr @ax.cell(ptr @tbl.State.col10, ptr @tbl.State.len, i64 %t6852)
  store i64 %t6853, ptr %t6854
  %t6855 = load i64, ptr %slot_0
  ret i64 %t6855
}

define i64 @s1_fn_emit_label(i64 %arg_0) {
L1515:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6856 = ptrtoint ptr @.str.575 to i64
  %t6857 = inttoptr i64 %t6856 to ptr
  call void @axiom_out_str(ptr %t6857)
  %t6858 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t6858)
  %t6859 = ptrtoint ptr @.str.576 to i64
  %t6860 = inttoptr i64 %t6859 to ptr
  call void @axiom_out_str(ptr %t6860)
  %t6861 = add i64 0, 0
  %t6862 = load i64, ptr %slot_0
  %t6863 = call ptr @ax.cell(ptr @tbl.State.col11, ptr @tbl.State.len, i64 %t6861)
  store i64 %t6862, ptr %t6863
  ret i64 0
}

define i64 @s1_fn_emit_br(i64 %arg_0) {
L1516:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6864 = ptrtoint ptr @.str.577 to i64
  %t6865 = inttoptr i64 %t6864 to ptr
  call void @axiom_out_str(ptr %t6865)
  %t6866 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t6866)
  %t6867 = ptrtoint ptr @.str.578 to i64
  %t6868 = inttoptr i64 %t6867 to ptr
  call void @axiom_out_str(ptr %t6868)
  ret i64 0
}

define i64 @s1_fn_emit_br_if(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1517:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t6869 = call i64 @s1_fn_new_tmp()
  store i64 %t6869, ptr %slot_3
  %t6870 = ptrtoint ptr @.str.579 to i64
  %t6871 = inttoptr i64 %t6870 to ptr
  call void @axiom_out_str(ptr %t6871)
  %t6872 = load i64, ptr %slot_0
  %t6873 = call i64 @s1_fn_emit_tmp(i64 %t6872)
  %t6874 = ptrtoint ptr @.str.580 to i64
  %t6875 = inttoptr i64 %t6874 to ptr
  call void @axiom_out_str(ptr %t6875)
  %t6876 = load i64, ptr %slot_3
  %t6877 = call i64 @s1_fn_emit_tmp(i64 %t6876)
  %t6878 = ptrtoint ptr @.str.581 to i64
  %t6879 = inttoptr i64 %t6878 to ptr
  call void @axiom_out_str(ptr %t6879)
  %t6880 = load i64, ptr %slot_1
  call void @axiom_out_u64(i64 %t6880)
  %t6881 = ptrtoint ptr @.str.582 to i64
  %t6882 = inttoptr i64 %t6881 to ptr
  call void @axiom_out_str(ptr %t6882)
  %t6883 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t6883)
  %t6884 = ptrtoint ptr @.str.583 to i64
  %t6885 = inttoptr i64 %t6884 to ptr
  call void @axiom_out_str(ptr %t6885)
  ret i64 0
}

define i64 @s1_fn_emit_cast(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1518:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t6886 = call i64 @s1_fn_new_tmp()
  store i64 %t6886, ptr %slot_3
  %t6887 = load i64, ptr %slot_0
  %t6888 = inttoptr i64 %t6887 to ptr
  call void @axiom_out_str(ptr %t6888)
  %t6889 = load i64, ptr %slot_1
  %t6890 = call i64 @s1_fn_emit_tmp(i64 %t6889)
  %t6891 = load i64, ptr %slot_2
  %t6892 = inttoptr i64 %t6891 to ptr
  call void @axiom_out_str(ptr %t6892)
  %t6893 = load i64, ptr %slot_3
  ret i64 %t6893
}

define i64 @s1_fn_emit_ptr(i64 %arg_0) {
L1519:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6894 = ptrtoint ptr @.str.584 to i64
  %t6895 = load i64, ptr %slot_0
  %t6896 = ptrtoint ptr @.str.585 to i64
  %t6897 = call i64 @s1_fn_emit_cast(i64 %t6894, i64 %t6895, i64 %t6896)
  ret i64 %t6897
}

define i64 @s1_fn_hex_digit(i64 %arg_0) {
L1520:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t6898 = load i64, ptr %slot_0
  %t6899 = add i64 0, 10
  %t6900 = icmp ult i64 %t6898, %t6899
  %t6901 = zext i1 %t6900 to i64
  %t6902 = icmp ne i64 %t6901, 0
  br i1 %t6902, label %L1521, label %L1522
L1521:
  %t6903 = add i64 0, 48
  %t6904 = load i64, ptr %slot_0
  %t6905 = call i64 @ax.add(i64 %t6903, i64 %t6904)
  ret i64 %t6905
L1522:
  br label %L1523
L1523:
  %t6906 = add i64 0, 55
  %t6907 = load i64, ptr %slot_0
  %t6908 = call i64 @ax.add(i64 %t6906, i64 %t6907)
  ret i64 %t6908
}

define i64 @s1_fn_emit_str_const(i64 %arg_0, i64 %arg_1) {
L1524:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t6909 = add i64 0, 0
  %t6910 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t6909)
  %t6911 = load i64, ptr %t6910
  store i64 %t6911, ptr %slot_2
  %t6912 = load i64, ptr %slot_1
  %t6913 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t6912)
  %t6914 = load i64, ptr %t6913
  store i64 %t6914, ptr %slot_3
  %t6915 = load i64, ptr %slot_3
  %t6916 = load i64, ptr %slot_1
  %t6917 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t6916)
  %t6918 = load i64, ptr %t6917
  %t6919 = call i64 @ax.add(i64 %t6915, i64 %t6918)
  store i64 %t6919, ptr %slot_4
  %t6920 = add i64 0, 1
  store i64 %t6920, ptr %slot_5
  %t6921 = load i64, ptr %slot_3
  store i64 %t6921, ptr %slot_6
  br label %L1525
L1525:
  %t6922 = load i64, ptr %slot_6
  %t6923 = load i64, ptr %slot_4
  %t6924 = icmp ult i64 %t6922, %t6923
  %t6925 = zext i1 %t6924 to i64
  %t6926 = icmp ne i64 %t6925, 0
  br i1 %t6926, label %L1526, label %L1527
L1526:
  %t6927 = load i64, ptr %slot_2
  %t6928 = load i64, ptr %slot_6
  %t6929 = inttoptr i64 %t6927 to ptr
  %t6930 = call i64 @axiom_str_byte_at(ptr %t6929, i64 %t6928)
  %t6931 = add i64 0, 92
  %t6932 = icmp eq i64 %t6930, %t6931
  %t6933 = zext i1 %t6932 to i64
  %t6934 = icmp ne i64 %t6933, 0
  br i1 %t6934, label %L1528, label %L1529
L1528:
  %t6935 = load i64, ptr %slot_6
  %t6936 = add i64 0, 1
  %t6937 = call i64 @ax.add(i64 %t6935, i64 %t6936)
  store i64 %t6937, ptr %slot_6
  br label %L1530
L1529:
  br label %L1530
L1530:
  %t6938 = load i64, ptr %slot_6
  %t6939 = add i64 0, 1
  %t6940 = call i64 @ax.add(i64 %t6938, i64 %t6939)
  store i64 %t6940, ptr %slot_6
  %t6941 = load i64, ptr %slot_5
  %t6942 = add i64 0, 1
  %t6943 = call i64 @ax.add(i64 %t6941, i64 %t6942)
  store i64 %t6943, ptr %slot_5
  br label %L1525
L1527:
  %t6944 = ptrtoint ptr @.str.586 to i64
  %t6945 = inttoptr i64 %t6944 to ptr
  call void @axiom_out_str(ptr %t6945)
  %t6946 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t6946)
  %t6947 = ptrtoint ptr @.str.587 to i64
  %t6948 = inttoptr i64 %t6947 to ptr
  call void @axiom_out_str(ptr %t6948)
  %t6949 = load i64, ptr %slot_5
  call void @axiom_out_u64(i64 %t6949)
  %t6950 = ptrtoint ptr @.str.588 to i64
  %t6951 = inttoptr i64 %t6950 to ptr
  call void @axiom_out_str(ptr %t6951)
  %t6952 = load i64, ptr %slot_3
  store i64 %t6952, ptr %slot_6
  br label %L1531
L1531:
  %t6953 = load i64, ptr %slot_6
  %t6954 = load i64, ptr %slot_4
  %t6955 = icmp ult i64 %t6953, %t6954
  %t6956 = zext i1 %t6955 to i64
  %t6957 = icmp ne i64 %t6956, 0
  br i1 %t6957, label %L1532, label %L1533
L1532:
  %t6958 = load i64, ptr %slot_2
  %t6959 = load i64, ptr %slot_6
  %t6960 = inttoptr i64 %t6958 to ptr
  %t6961 = call i64 @axiom_str_byte_at(ptr %t6960, i64 %t6959)
  store i64 %t6961, ptr %slot_7
  %t6962 = load i64, ptr %slot_7
  %t6963 = add i64 0, 92
  %t6964 = icmp eq i64 %t6962, %t6963
  %t6965 = zext i1 %t6964 to i64
  %t6966 = icmp ne i64 %t6965, 0
  br i1 %t6966, label %L1534, label %L1535
L1534:
  %t6967 = load i64, ptr %slot_6
  %t6968 = add i64 0, 1
  %t6969 = call i64 @ax.add(i64 %t6967, i64 %t6968)
  store i64 %t6969, ptr %slot_6
  %t6970 = load i64, ptr %slot_2
  %t6971 = load i64, ptr %slot_6
  %t6972 = inttoptr i64 %t6970 to ptr
  %t6973 = call i64 @axiom_str_byte_at(ptr %t6972, i64 %t6971)
  store i64 %t6973, ptr %slot_7
  %t6974 = load i64, ptr %slot_7
  %t6975 = add i64 0, 110
  %t6976 = icmp eq i64 %t6974, %t6975
  %t6977 = zext i1 %t6976 to i64
  %t6978 = icmp ne i64 %t6977, 0
  br i1 %t6978, label %L1537, label %L1538
L1537:
  %t6979 = add i64 0, 10
  store i64 %t6979, ptr %slot_7
  br label %L1539
L1538:
  %t6980 = load i64, ptr %slot_7
  %t6981 = add i64 0, 116
  %t6982 = icmp eq i64 %t6980, %t6981
  %t6983 = zext i1 %t6982 to i64
  %t6984 = icmp ne i64 %t6983, 0
  br i1 %t6984, label %L1540, label %L1541
L1540:
  %t6985 = add i64 0, 9
  store i64 %t6985, ptr %slot_7
  br label %L1542
L1541:
  %t6986 = load i64, ptr %slot_7
  %t6987 = add i64 0, 114
  %t6988 = icmp eq i64 %t6986, %t6987
  %t6989 = zext i1 %t6988 to i64
  %t6990 = icmp ne i64 %t6989, 0
  br i1 %t6990, label %L1543, label %L1544
L1543:
  %t6991 = add i64 0, 13
  store i64 %t6991, ptr %slot_7
  br label %L1545
L1544:
  br label %L1545
L1545:
  br label %L1542
L1542:
  br label %L1539
L1539:
  br label %L1536
L1535:
  br label %L1536
L1536:
  %t6992 = load i64, ptr %slot_7
  %t6993 = add i64 0, 32
  %t6994 = icmp ult i64 %t6992, %t6993
  %t6995 = zext i1 %t6994 to i64
  %t6996 = icmp ne i64 %t6995, 0
  br i1 %t6996, label %L1547, label %L1546
L1546:
  %t6997 = load i64, ptr %slot_7
  %t6998 = add i64 0, 126
  %t6999 = icmp ugt i64 %t6997, %t6998
  %t7000 = zext i1 %t6999 to i64
  br label %L1547
L1547:
  %t7001 = phi i64 [ %t6995, %L1536 ], [ %t7000, %L1546 ]
  %t7002 = icmp ne i64 %t7001, 0
  br i1 %t7002, label %L1549, label %L1548
L1548:
  %t7003 = load i64, ptr %slot_7
  %t7004 = add i64 0, 34
  %t7005 = icmp eq i64 %t7003, %t7004
  %t7006 = zext i1 %t7005 to i64
  br label %L1549
L1549:
  %t7007 = phi i64 [ %t7001, %L1547 ], [ %t7006, %L1548 ]
  %t7008 = icmp ne i64 %t7007, 0
  br i1 %t7008, label %L1551, label %L1550
L1550:
  %t7009 = load i64, ptr %slot_7
  %t7010 = add i64 0, 92
  %t7011 = icmp eq i64 %t7009, %t7010
  %t7012 = zext i1 %t7011 to i64
  br label %L1551
L1551:
  %t7013 = phi i64 [ %t7007, %L1549 ], [ %t7012, %L1550 ]
  %t7014 = icmp ne i64 %t7013, 0
  br i1 %t7014, label %L1552, label %L1553
L1552:
  %t7015 = add i64 0, 92
  call void @axiom_out_byte(i64 %t7015)
  %t7016 = load i64, ptr %slot_7
  %t7017 = add i64 0, 16
  %t7018 = call i64 @ax.div(i64 %t7016, i64 %t7017)
  %t7019 = call i64 @s1_fn_hex_digit(i64 %t7018)
  call void @axiom_out_byte(i64 %t7019)
  %t7020 = load i64, ptr %slot_7
  %t7021 = add i64 0, 16
  %t7022 = call i64 @ax.rem(i64 %t7020, i64 %t7021)
  %t7023 = call i64 @s1_fn_hex_digit(i64 %t7022)
  call void @axiom_out_byte(i64 %t7023)
  br label %L1554
L1553:
  %t7024 = load i64, ptr %slot_7
  call void @axiom_out_byte(i64 %t7024)
  br label %L1554
L1554:
  %t7025 = load i64, ptr %slot_6
  %t7026 = add i64 0, 1
  %t7027 = call i64 @ax.add(i64 %t7025, i64 %t7026)
  store i64 %t7027, ptr %slot_6
  br label %L1531
L1533:
  %t7028 = ptrtoint ptr @.str.589 to i64
  %t7029 = inttoptr i64 %t7028 to ptr
  call void @axiom_out_str(ptr %t7029)
  ret i64 0
}

define i64 @s1_fn_emit_table_name(i64 %arg_0, i64 %arg_1) {
L1555:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t7030 = ptrtoint ptr @.str.590 to i64
  %t7031 = inttoptr i64 %t7030 to ptr
  call void @axiom_out_str(ptr %t7031)
  %t7032 = load i64, ptr %slot_0
  %t7033 = call ptr @ax.cell(ptr @tbl.Tables.col0, ptr @tbl.Tables.len, i64 %t7032)
  %t7034 = load i64, ptr %t7033
  %t7035 = call i64 @s1_fn_emit_tok(i64 %t7034)
  %t7036 = load i64, ptr %slot_1
  %t7037 = inttoptr i64 %t7036 to ptr
  call void @axiom_out_str(ptr %t7037)
  ret i64 0
}

define i64 @s1_fn_emit_table_col(i64 %arg_0, i64 %arg_1) {
L1556:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t7038 = load i64, ptr %slot_0
  %t7039 = ptrtoint ptr @.str.591 to i64
  %t7040 = call i64 @s1_fn_emit_table_name(i64 %t7038, i64 %t7039)
  %t7041 = load i64, ptr %slot_1
  call void @axiom_out_u64(i64 %t7041)
  ret i64 0
}

define i64 @s1_fn_emit_table(i64 %arg_0) {
L1557:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7042 = load i64, ptr %slot_0
  %t7043 = call ptr @ax.cell(ptr @tbl.Tables.col2, ptr @tbl.Tables.len, i64 %t7042)
  %t7044 = load i64, ptr %t7043
  store i64 %t7044, ptr %slot_1
  %t7045 = load i64, ptr %slot_0
  %t7046 = ptrtoint ptr @.str.592 to i64
  %t7047 = call i64 @s1_fn_emit_table_name(i64 %t7045, i64 %t7046)
  %t7048 = load i64, ptr %slot_0
  %t7049 = ptrtoint ptr @.str.593 to i64
  %t7050 = call i64 @s1_fn_emit_table_name(i64 %t7048, i64 %t7049)
  %t7051 = add i64 0, 0
  store i64 %t7051, ptr %slot_2
  br label %L1558
L1558:
  %t7052 = load i64, ptr %slot_2
  %t7053 = load i64, ptr %slot_1
  %t7054 = icmp ult i64 %t7052, %t7053
  %t7055 = zext i1 %t7054 to i64
  %t7056 = icmp ne i64 %t7055, 0
  br i1 %t7056, label %L1559, label %L1560
L1559:
  %t7057 = load i64, ptr %slot_0
  %t7058 = load i64, ptr %slot_2
  %t7059 = call i64 @s1_fn_emit_table_col(i64 %t7057, i64 %t7058)
  %t7060 = ptrtoint ptr @.str.594 to i64
  %t7061 = inttoptr i64 %t7060 to ptr
  call void @axiom_out_str(ptr %t7061)
  %t7062 = load i64, ptr %slot_2
  %t7063 = add i64 0, 1
  %t7064 = call i64 @ax.add(i64 %t7062, i64 %t7063)
  store i64 %t7064, ptr %slot_2
  br label %L1558
L1560:
  %t7065 = ptrtoint ptr @.str.595 to i64
  %t7066 = inttoptr i64 %t7065 to ptr
  call void @axiom_out_str(ptr %t7066)
  %t7067 = load i64, ptr %slot_0
  %t7068 = ptrtoint ptr @.str.596 to i64
  %t7069 = call i64 @s1_fn_emit_table_name(i64 %t7067, i64 %t7068)
  %t7070 = add i64 0, 0
  store i64 %t7070, ptr %slot_2
  br label %L1561
L1561:
  %t7071 = load i64, ptr %slot_2
  %t7072 = load i64, ptr %slot_1
  %t7073 = icmp ult i64 %t7071, %t7072
  %t7074 = zext i1 %t7073 to i64
  %t7075 = icmp ne i64 %t7074, 0
  br i1 %t7075, label %L1562, label %L1563
L1562:
  %t7076 = load i64, ptr %slot_2
  %t7077 = add i64 0, 0
  %t7078 = icmp ugt i64 %t7076, %t7077
  %t7079 = zext i1 %t7078 to i64
  %t7080 = icmp ne i64 %t7079, 0
  br i1 %t7080, label %L1564, label %L1565
L1564:
  %t7081 = ptrtoint ptr @.str.597 to i64
  %t7082 = inttoptr i64 %t7081 to ptr
  call void @axiom_out_str(ptr %t7082)
  br label %L1566
L1565:
  br label %L1566
L1566:
  %t7083 = ptrtoint ptr @.str.598 to i64
  %t7084 = inttoptr i64 %t7083 to ptr
  call void @axiom_out_str(ptr %t7084)
  %t7085 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7085)
  %t7086 = load i64, ptr %slot_2
  %t7087 = add i64 0, 1
  %t7088 = call i64 @ax.add(i64 %t7086, i64 %t7087)
  store i64 %t7088, ptr %slot_2
  br label %L1561
L1563:
  %t7089 = ptrtoint ptr @.str.599 to i64
  %t7090 = inttoptr i64 %t7089 to ptr
  call void @axiom_out_str(ptr %t7090)
  %t7091 = load i64, ptr %slot_0
  %t7092 = ptrtoint ptr @.str.600 to i64
  %t7093 = call i64 @s1_fn_emit_table_name(i64 %t7091, i64 %t7092)
  %t7094 = load i64, ptr %slot_0
  %t7095 = ptrtoint ptr @.str.601 to i64
  %t7096 = call i64 @s1_fn_emit_table_name(i64 %t7094, i64 %t7095)
  %t7097 = ptrtoint ptr @.str.602 to i64
  %t7098 = inttoptr i64 %t7097 to ptr
  call void @axiom_out_str(ptr %t7098)
  %t7099 = ptrtoint ptr @.str.603 to i64
  %t7100 = inttoptr i64 %t7099 to ptr
  call void @axiom_out_str(ptr %t7100)
  %t7101 = add i64 0, 0
  store i64 %t7101, ptr %slot_2
  br label %L1567
L1567:
  %t7102 = load i64, ptr %slot_2
  %t7103 = load i64, ptr %slot_1
  %t7104 = icmp ult i64 %t7102, %t7103
  %t7105 = zext i1 %t7104 to i64
  %t7106 = icmp ne i64 %t7105, 0
  br i1 %t7106, label %L1568, label %L1569
L1568:
  %t7107 = ptrtoint ptr @.str.604 to i64
  %t7108 = inttoptr i64 %t7107 to ptr
  call void @axiom_out_str(ptr %t7108)
  %t7109 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7109)
  %t7110 = ptrtoint ptr @.str.605 to i64
  %t7111 = inttoptr i64 %t7110 to ptr
  call void @axiom_out_str(ptr %t7111)
  %t7112 = load i64, ptr %slot_0
  %t7113 = load i64, ptr %slot_2
  %t7114 = call i64 @s1_fn_emit_table_col(i64 %t7112, i64 %t7113)
  %t7115 = ptrtoint ptr @.str.606 to i64
  %t7116 = inttoptr i64 %t7115 to ptr
  call void @axiom_out_str(ptr %t7116)
  %t7117 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7117)
  %t7118 = ptrtoint ptr @.str.607 to i64
  %t7119 = inttoptr i64 %t7118 to ptr
  call void @axiom_out_str(ptr %t7119)
  %t7120 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7120)
  %t7121 = ptrtoint ptr @.str.608 to i64
  %t7122 = inttoptr i64 %t7121 to ptr
  call void @axiom_out_str(ptr %t7122)
  %t7123 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7123)
  %t7124 = ptrtoint ptr @.str.609 to i64
  %t7125 = inttoptr i64 %t7124 to ptr
  call void @axiom_out_str(ptr %t7125)
  %t7126 = load i64, ptr %slot_0
  %t7127 = load i64, ptr %slot_2
  %t7128 = call i64 @s1_fn_emit_table_col(i64 %t7126, i64 %t7127)
  %t7129 = ptrtoint ptr @.str.610 to i64
  %t7130 = inttoptr i64 %t7129 to ptr
  call void @axiom_out_str(ptr %t7130)
  %t7131 = load i64, ptr %slot_2
  %t7132 = add i64 0, 1
  %t7133 = call i64 @ax.add(i64 %t7131, i64 %t7132)
  store i64 %t7133, ptr %slot_2
  br label %L1567
L1569:
  %t7134 = ptrtoint ptr @.str.611 to i64
  %t7135 = inttoptr i64 %t7134 to ptr
  call void @axiom_out_str(ptr %t7135)
  %t7136 = load i64, ptr %slot_0
  %t7137 = ptrtoint ptr @.str.612 to i64
  %t7138 = call i64 @s1_fn_emit_table_name(i64 %t7136, i64 %t7137)
  %t7139 = add i64 0, 0
  store i64 %t7139, ptr %slot_2
  br label %L1570
L1570:
  %t7140 = load i64, ptr %slot_2
  %t7141 = load i64, ptr %slot_1
  %t7142 = icmp ult i64 %t7140, %t7141
  %t7143 = zext i1 %t7142 to i64
  %t7144 = icmp ne i64 %t7143, 0
  br i1 %t7144, label %L1571, label %L1572
L1571:
  %t7145 = ptrtoint ptr @.str.613 to i64
  %t7146 = inttoptr i64 %t7145 to ptr
  call void @axiom_out_str(ptr %t7146)
  %t7147 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7147)
  %t7148 = ptrtoint ptr @.str.614 to i64
  %t7149 = inttoptr i64 %t7148 to ptr
  call void @axiom_out_str(ptr %t7149)
  %t7150 = load i64, ptr %slot_0
  %t7151 = load i64, ptr %slot_2
  %t7152 = call i64 @s1_fn_emit_table_col(i64 %t7150, i64 %t7151)
  %t7153 = ptrtoint ptr @.str.615 to i64
  %t7154 = inttoptr i64 %t7153 to ptr
  call void @axiom_out_str(ptr %t7154)
  %t7155 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7155)
  %t7156 = ptrtoint ptr @.str.616 to i64
  %t7157 = inttoptr i64 %t7156 to ptr
  call void @axiom_out_str(ptr %t7157)
  %t7158 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7158)
  %t7159 = ptrtoint ptr @.str.617 to i64
  %t7160 = inttoptr i64 %t7159 to ptr
  call void @axiom_out_str(ptr %t7160)
  %t7161 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7161)
  %t7162 = ptrtoint ptr @.str.618 to i64
  %t7163 = inttoptr i64 %t7162 to ptr
  call void @axiom_out_str(ptr %t7163)
  %t7164 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t7164)
  %t7165 = ptrtoint ptr @.str.619 to i64
  %t7166 = inttoptr i64 %t7165 to ptr
  call void @axiom_out_str(ptr %t7166)
  %t7167 = load i64, ptr %slot_2
  %t7168 = add i64 0, 1
  %t7169 = call i64 @ax.add(i64 %t7167, i64 %t7168)
  store i64 %t7169, ptr %slot_2
  br label %L1570
L1572:
  %t7170 = ptrtoint ptr @.str.620 to i64
  %t7171 = inttoptr i64 %t7170 to ptr
  call void @axiom_out_str(ptr %t7171)
  %t7172 = load i64, ptr %slot_0
  %t7173 = ptrtoint ptr @.str.621 to i64
  %t7174 = call i64 @s1_fn_emit_table_name(i64 %t7172, i64 %t7173)
  ret i64 0
}

define i64 @s1_fn_emit_args(i64 %arg_0) {
L1573:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7175 = add i64 0, 0
  store i64 %t7175, ptr %slot_1
  %t7176 = add i64 0, 0
  store i64 %t7176, ptr %slot_2
  %t7177 = load i64, ptr %slot_0
  store i64 %t7177, ptr %slot_3
  br label %L1574
L1574:
  %t7178 = load i64, ptr %slot_3
  %t7179 = add i64 0, 0
  %t7180 = icmp ne i64 %t7178, %t7179
  %t7181 = zext i1 %t7180 to i64
  %t7182 = icmp ne i64 %t7181, 0
  br i1 %t7182, label %L1575, label %L1576
L1575:
  %t7183 = load i64, ptr %slot_3
  %t7184 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t7183)
  %t7185 = load i64, ptr %t7184
  %t7186 = call i64 @s1_fn_emit_expr(i64 %t7185)
  store i64 %t7186, ptr %slot_4
  %t7187 = load i64, ptr @tbl.CallTmps.len
  store i64 %t7187, ptr %slot_5
  %t7188 = load i64, ptr %slot_4
  %t7189 = add i64 0, 0
  %t7190 = call i64 @tbl.CallTmps.insert(i64 %t7188, i64 %t7189)
  store i64 %t7190, ptr %slot_6
  %t7191 = load i64, ptr %slot_1
  %t7192 = add i64 0, 0
  %t7193 = icmp eq i64 %t7191, %t7192
  %t7194 = zext i1 %t7193 to i64
  %t7195 = icmp ne i64 %t7194, 0
  br i1 %t7195, label %L1577, label %L1578
L1577:
  %t7196 = load i64, ptr %slot_5
  store i64 %t7196, ptr %slot_1
  br label %L1579
L1578:
  %t7197 = load i64, ptr %slot_2
  %t7198 = load i64, ptr %slot_5
  %t7199 = call ptr @ax.cell(ptr @tbl.CallTmps.col1, ptr @tbl.CallTmps.len, i64 %t7197)
  store i64 %t7198, ptr %t7199
  br label %L1579
L1579:
  %t7200 = load i64, ptr %slot_5
  store i64 %t7200, ptr %slot_2
  %t7201 = load i64, ptr %slot_3
  %t7202 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t7201)
  %t7203 = load i64, ptr %t7202
  store i64 %t7203, ptr %slot_3
  br label %L1574
L1576:
  %t7204 = load i64, ptr %slot_1
  ret i64 %t7204
}

define i64 @s1_fn_emit_i64_list(i64 %arg_0) {
L1580:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7205 = load i64, ptr %slot_0
  store i64 %t7205, ptr %slot_1
  br label %L1581
L1581:
  %t7206 = load i64, ptr %slot_1
  %t7207 = add i64 0, 0
  %t7208 = icmp ne i64 %t7206, %t7207
  %t7209 = zext i1 %t7208 to i64
  %t7210 = icmp ne i64 %t7209, 0
  br i1 %t7210, label %L1582, label %L1583
L1582:
  %t7211 = load i64, ptr %slot_1
  %t7212 = load i64, ptr %slot_0
  %t7213 = icmp ne i64 %t7211, %t7212
  %t7214 = zext i1 %t7213 to i64
  %t7215 = icmp ne i64 %t7214, 0
  br i1 %t7215, label %L1584, label %L1585
L1584:
  %t7216 = ptrtoint ptr @.str.622 to i64
  %t7217 = inttoptr i64 %t7216 to ptr
  call void @axiom_out_str(ptr %t7217)
  br label %L1586
L1585:
  br label %L1586
L1586:
  %t7218 = ptrtoint ptr @.str.623 to i64
  %t7219 = inttoptr i64 %t7218 to ptr
  call void @axiom_out_str(ptr %t7219)
  %t7220 = load i64, ptr %slot_1
  %t7221 = call ptr @ax.cell(ptr @tbl.CallTmps.col0, ptr @tbl.CallTmps.len, i64 %t7220)
  %t7222 = load i64, ptr %t7221
  %t7223 = call i64 @s1_fn_emit_tmp(i64 %t7222)
  %t7224 = load i64, ptr %slot_1
  %t7225 = call ptr @ax.cell(ptr @tbl.CallTmps.col1, ptr @tbl.CallTmps.len, i64 %t7224)
  %t7226 = load i64, ptr %t7225
  store i64 %t7226, ptr %slot_1
  br label %L1581
L1583:
  %t7227 = ptrtoint ptr @.str.624 to i64
  %t7228 = inttoptr i64 %t7227 to ptr
  call void @axiom_out_str(ptr %t7228)
  ret i64 0
}

define i64 @s1_fn_emit_fn_name(i64 %arg_0) {
L1587:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7229 = load i64, ptr %slot_0
  %t7230 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t7229)
  %t7231 = load i64, ptr %t7230
  %t7232 = add i64 0, 0
  %t7233 = icmp ne i64 %t7231, %t7232
  %t7234 = zext i1 %t7233 to i64
  %t7235 = icmp ne i64 %t7234, 0
  br i1 %t7235, label %L1588, label %L1589
L1588:
  %t7236 = ptrtoint ptr @.str.625 to i64
  %t7237 = inttoptr i64 %t7236 to ptr
  call void @axiom_out_str(ptr %t7237)
  %t7238 = load i64, ptr %slot_0
  %t7239 = call ptr @ax.cell(ptr @tbl.Fns.col9, ptr @tbl.Fns.len, i64 %t7238)
  %t7240 = load i64, ptr %t7239
  %t7241 = call i64 @s1_fn_type_name(i64 %t7240)
  %t7242 = inttoptr i64 %t7241 to ptr
  call void @axiom_out_str(ptr %t7242)
  %t7243 = ptrtoint ptr @.str.626 to i64
  %t7244 = inttoptr i64 %t7243 to ptr
  call void @axiom_out_str(ptr %t7244)
  br label %L1590
L1589:
  %t7245 = ptrtoint ptr @.str.627 to i64
  %t7246 = inttoptr i64 %t7245 to ptr
  call void @axiom_out_str(ptr %t7246)
  br label %L1590
L1590:
  %t7247 = load i64, ptr %slot_0
  %t7248 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t7247)
  %t7249 = load i64, ptr %t7248
  %t7250 = call i64 @s1_fn_emit_tok(i64 %t7249)
  ret i64 0
}

define i64 @s1_fn_llvm_type(i64 %arg_0) {
L1591:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7251 = load i64, ptr %slot_0
  %t7252 = add i64 0, 1
  %t7253 = icmp eq i64 %t7251, %t7252
  %t7254 = zext i1 %t7253 to i64
  %t7255 = icmp ne i64 %t7254, 0
  br i1 %t7255, label %L1592, label %L1593
L1592:
  %t7256 = ptrtoint ptr @.str.628 to i64
  ret i64 %t7256
L1593:
  br label %L1594
L1594:
  %t7257 = load i64, ptr %slot_0
  %t7258 = add i64 0, 2
  %t7259 = icmp eq i64 %t7257, %t7258
  %t7260 = zext i1 %t7259 to i64
  %t7261 = icmp ne i64 %t7260, 0
  br i1 %t7261, label %L1595, label %L1596
L1595:
  %t7262 = ptrtoint ptr @.str.629 to i64
  ret i64 %t7262
L1596:
  br label %L1597
L1597:
  %t7263 = load i64, ptr %slot_0
  %t7264 = add i64 0, 3
  %t7265 = icmp eq i64 %t7263, %t7264
  %t7266 = zext i1 %t7265 to i64
  %t7267 = icmp ne i64 %t7266, 0
  br i1 %t7267, label %L1598, label %L1599
L1598:
  %t7268 = ptrtoint ptr @.str.630 to i64
  ret i64 %t7268
L1599:
  br label %L1600
L1600:
  %t7269 = ptrtoint ptr @.str.631 to i64
  ret i64 %t7269
}

define i64 @s1_fn_emit_runtime_call(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1601:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t7270 = load i64, ptr %slot_0
  %t7271 = call ptr @ax.cell(ptr @tbl.Methods.col2, ptr @tbl.Methods.len, i64 %t7270)
  %t7272 = load i64, ptr %t7271
  store i64 %t7272, ptr %slot_3
  %t7273 = load i64, ptr %slot_0
  %t7274 = call ptr @ax.cell(ptr @tbl.Methods.col3, ptr @tbl.Methods.len, i64 %t7273)
  %t7275 = load i64, ptr %t7274
  store i64 %t7275, ptr %slot_4
  %t7276 = load i64, ptr %slot_2
  store i64 %t7276, ptr %slot_5
  %t7277 = add i64 0, 0
  store i64 %t7277, ptr %slot_6
  br label %L1602
L1602:
  %t7278 = load i64, ptr %slot_5
  %t7279 = add i64 0, 0
  %t7280 = icmp ne i64 %t7278, %t7279
  %t7281 = zext i1 %t7280 to i64
  %t7282 = icmp ne i64 %t7281, 0
  br i1 %t7282, label %L1603, label %L1604
L1603:
  %t7283 = load i64, ptr %slot_3
  %t7284 = load i64, ptr %slot_6
  %t7285 = inttoptr i64 %t7283 to ptr
  %t7286 = call i64 @axiom_str_byte_at(ptr %t7285, i64 %t7284)
  %t7287 = add i64 0, 115
  %t7288 = icmp eq i64 %t7286, %t7287
  %t7289 = zext i1 %t7288 to i64
  %t7290 = icmp ne i64 %t7289, 0
  br i1 %t7290, label %L1605, label %L1606
L1605:
  %t7291 = load i64, ptr %slot_5
  %t7292 = load i64, ptr %slot_5
  %t7293 = call ptr @ax.cell(ptr @tbl.CallTmps.col0, ptr @tbl.CallTmps.len, i64 %t7292)
  %t7294 = load i64, ptr %t7293
  %t7295 = call i64 @s1_fn_emit_ptr(i64 %t7294)
  %t7296 = call ptr @ax.cell(ptr @tbl.CallTmps.col0, ptr @tbl.CallTmps.len, i64 %t7291)
  store i64 %t7295, ptr %t7296
  br label %L1607
L1606:
  br label %L1607
L1607:
  %t7297 = load i64, ptr %slot_5
  %t7298 = call ptr @ax.cell(ptr @tbl.CallTmps.col1, ptr @tbl.CallTmps.len, i64 %t7297)
  %t7299 = load i64, ptr %t7298
  store i64 %t7299, ptr %slot_5
  %t7300 = load i64, ptr %slot_6
  %t7301 = add i64 0, 1
  %t7302 = call i64 @ax.add(i64 %t7300, i64 %t7301)
  store i64 %t7302, ptr %slot_6
  br label %L1602
L1604:
  %t7303 = add i64 0, 0
  store i64 %t7303, ptr %slot_7
  %t7304 = load i64, ptr %slot_4
  %t7305 = add i64 0, 1
  %t7306 = icmp eq i64 %t7304, %t7305
  %t7307 = zext i1 %t7306 to i64
  %t7308 = icmp ne i64 %t7307, 0
  br i1 %t7308, label %L1608, label %L1609
L1608:
  %t7309 = ptrtoint ptr @.str.632 to i64
  %t7310 = inttoptr i64 %t7309 to ptr
  call void @axiom_out_str(ptr %t7310)
  br label %L1610
L1609:
  %t7311 = call i64 @s1_fn_new_tmp()
  store i64 %t7311, ptr %slot_7
  br label %L1610
L1610:
  %t7312 = ptrtoint ptr @.str.633 to i64
  %t7313 = inttoptr i64 %t7312 to ptr
  call void @axiom_out_str(ptr %t7313)
  %t7314 = load i64, ptr %slot_4
  %t7315 = call i64 @s1_fn_llvm_type(i64 %t7314)
  %t7316 = inttoptr i64 %t7315 to ptr
  call void @axiom_out_str(ptr %t7316)
  %t7317 = ptrtoint ptr @.str.634 to i64
  %t7318 = inttoptr i64 %t7317 to ptr
  call void @axiom_out_str(ptr %t7318)
  %t7319 = load i64, ptr %slot_0
  %t7320 = call ptr @ax.cell(ptr @tbl.Methods.col6, ptr @tbl.Methods.len, i64 %t7319)
  %t7321 = load i64, ptr %t7320
  %t7322 = inttoptr i64 %t7321 to ptr
  call void @axiom_out_str(ptr %t7322)
  %t7323 = ptrtoint ptr @.str.635 to i64
  %t7324 = inttoptr i64 %t7323 to ptr
  call void @axiom_out_str(ptr %t7324)
  %t7325 = load i64, ptr %slot_1
  %t7326 = add i64 0, 0
  %t7327 = icmp ne i64 %t7325, %t7326
  %t7328 = zext i1 %t7327 to i64
  %t7329 = icmp ne i64 %t7328, 0
  br i1 %t7329, label %L1611, label %L1612
L1611:
  %t7330 = ptrtoint ptr @.str.636 to i64
  %t7331 = inttoptr i64 %t7330 to ptr
  call void @axiom_out_str(ptr %t7331)
  %t7332 = load i64, ptr %slot_1
  %t7333 = call i64 @s1_fn_emit_tmp(i64 %t7332)
  br label %L1613
L1612:
  br label %L1613
L1613:
  %t7334 = load i64, ptr %slot_2
  store i64 %t7334, ptr %slot_5
  %t7335 = add i64 0, 0
  store i64 %t7335, ptr %slot_6
  br label %L1614
L1614:
  %t7336 = load i64, ptr %slot_5
  %t7337 = add i64 0, 0
  %t7338 = icmp ne i64 %t7336, %t7337
  %t7339 = zext i1 %t7338 to i64
  %t7340 = icmp ne i64 %t7339, 0
  br i1 %t7340, label %L1615, label %L1616
L1615:
  %t7341 = load i64, ptr %slot_6
  %t7342 = add i64 0, 0
  %t7343 = icmp ugt i64 %t7341, %t7342
  %t7344 = zext i1 %t7343 to i64
  %t7345 = icmp ne i64 %t7344, 0
  br i1 %t7345, label %L1618, label %L1617
L1617:
  %t7346 = load i64, ptr %slot_1
  %t7347 = add i64 0, 0
  %t7348 = icmp ne i64 %t7346, %t7347
  %t7349 = zext i1 %t7348 to i64
  br label %L1618
L1618:
  %t7350 = phi i64 [ %t7344, %L1615 ], [ %t7349, %L1617 ]
  %t7351 = icmp ne i64 %t7350, 0
  br i1 %t7351, label %L1619, label %L1620
L1619:
  %t7352 = ptrtoint ptr @.str.637 to i64
  %t7353 = inttoptr i64 %t7352 to ptr
  call void @axiom_out_str(ptr %t7353)
  br label %L1621
L1620:
  br label %L1621
L1621:
  %t7354 = load i64, ptr %slot_3
  %t7355 = load i64, ptr %slot_6
  %t7356 = inttoptr i64 %t7354 to ptr
  %t7357 = call i64 @axiom_str_byte_at(ptr %t7356, i64 %t7355)
  %t7358 = add i64 0, 115
  %t7359 = icmp eq i64 %t7357, %t7358
  %t7360 = zext i1 %t7359 to i64
  %t7361 = icmp ne i64 %t7360, 0
  br i1 %t7361, label %L1622, label %L1623
L1622:
  %t7362 = ptrtoint ptr @.str.638 to i64
  %t7363 = inttoptr i64 %t7362 to ptr
  call void @axiom_out_str(ptr %t7363)
  br label %L1624
L1623:
  %t7364 = ptrtoint ptr @.str.639 to i64
  %t7365 = inttoptr i64 %t7364 to ptr
  call void @axiom_out_str(ptr %t7365)
  br label %L1624
L1624:
  %t7366 = load i64, ptr %slot_5
  %t7367 = call ptr @ax.cell(ptr @tbl.CallTmps.col0, ptr @tbl.CallTmps.len, i64 %t7366)
  %t7368 = load i64, ptr %t7367
  %t7369 = call i64 @s1_fn_emit_tmp(i64 %t7368)
  %t7370 = load i64, ptr %slot_5
  %t7371 = call ptr @ax.cell(ptr @tbl.CallTmps.col1, ptr @tbl.CallTmps.len, i64 %t7370)
  %t7372 = load i64, ptr %t7371
  store i64 %t7372, ptr %slot_5
  %t7373 = load i64, ptr %slot_6
  %t7374 = add i64 0, 1
  %t7375 = call i64 @ax.add(i64 %t7373, i64 %t7374)
  store i64 %t7375, ptr %slot_6
  br label %L1614
L1616:
  %t7376 = ptrtoint ptr @.str.640 to i64
  %t7377 = inttoptr i64 %t7376 to ptr
  call void @axiom_out_str(ptr %t7377)
  %t7378 = load i64, ptr %slot_4
  %t7379 = add i64 0, 3
  %t7380 = icmp eq i64 %t7378, %t7379
  %t7381 = zext i1 %t7380 to i64
  %t7382 = icmp ne i64 %t7381, 0
  br i1 %t7382, label %L1625, label %L1626
L1625:
  %t7383 = ptrtoint ptr @.str.641 to i64
  %t7384 = load i64, ptr %slot_7
  %t7385 = ptrtoint ptr @.str.642 to i64
  %t7386 = call i64 @s1_fn_emit_cast(i64 %t7383, i64 %t7384, i64 %t7385)
  ret i64 %t7386
L1626:
  br label %L1627
L1627:
  %t7387 = load i64, ptr %slot_4
  %t7388 = add i64 0, 3
  %t7389 = icmp ugt i64 %t7387, %t7388
  %t7390 = zext i1 %t7389 to i64
  %t7391 = icmp ne i64 %t7390, 0
  br i1 %t7391, label %L1628, label %L1629
L1628:
  %t7392 = ptrtoint ptr @.str.643 to i64
  %t7393 = load i64, ptr %slot_7
  %t7394 = ptrtoint ptr @.str.644 to i64
  %t7395 = call i64 @s1_fn_emit_cast(i64 %t7392, i64 %t7393, i64 %t7394)
  ret i64 %t7395
L1629:
  br label %L1630
L1630:
  %t7396 = load i64, ptr %slot_7
  ret i64 %t7396
}

define i64 @s1_fn_emit_print(i64 %arg_0) {
L1631:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7397 = load i64, ptr %slot_0
  %t7398 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7397)
  %t7399 = load i64, ptr %t7398
  store i64 %t7399, ptr %slot_1
  %t7400 = load i64, ptr %slot_1
  %t7401 = call i64 @s1_fn_emit_args(i64 %t7400)
  store i64 %t7401, ptr %slot_2
  %t7402 = add i64 0, 1
  store i64 %t7402, ptr %slot_3
  br label %L1632
L1632:
  %t7403 = load i64, ptr %slot_2
  %t7404 = add i64 0, 0
  %t7405 = icmp ne i64 %t7403, %t7404
  %t7406 = zext i1 %t7405 to i64
  %t7407 = icmp ne i64 %t7406, 0
  br i1 %t7407, label %L1633, label %L1634
L1633:
  %t7408 = load i64, ptr %slot_3
  %t7409 = xor i64 %t7408, 1
  %t7410 = icmp ne i64 %t7409, 0
  br i1 %t7410, label %L1635, label %L1636
L1635:
  %t7411 = ptrtoint ptr @.str.645 to i64
  %t7412 = inttoptr i64 %t7411 to ptr
  call void @axiom_out_str(ptr %t7412)
  br label %L1637
L1636:
  br label %L1637
L1637:
  %t7413 = add i64 0, 0
  store i64 %t7413, ptr %slot_3
  %t7414 = load i64, ptr %slot_1
  %t7415 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t7414)
  %t7416 = load i64, ptr %t7415
  %t7417 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t7416)
  %t7418 = load i64, ptr %t7417
  store i64 %t7418, ptr %slot_4
  %t7419 = load i64, ptr %slot_2
  %t7420 = call ptr @ax.cell(ptr @tbl.CallTmps.col0, ptr @tbl.CallTmps.len, i64 %t7419)
  %t7421 = load i64, ptr %t7420
  store i64 %t7421, ptr %slot_5
  %t7422 = load i64, ptr %slot_4
  %t7423 = add i64 0, 2
  %t7424 = icmp eq i64 %t7422, %t7423
  %t7425 = zext i1 %t7424 to i64
  %t7426 = icmp ne i64 %t7425, 0
  br i1 %t7426, label %L1638, label %L1639
L1638:
  %t7427 = ptrtoint ptr @.str.646 to i64
  %t7428 = inttoptr i64 %t7427 to ptr
  call void @axiom_out_str(ptr %t7428)
  %t7429 = load i64, ptr %slot_5
  %t7430 = call i64 @s1_fn_emit_tmp(i64 %t7429)
  %t7431 = ptrtoint ptr @.str.647 to i64
  %t7432 = inttoptr i64 %t7431 to ptr
  call void @axiom_out_str(ptr %t7432)
  br label %L1640
L1639:
  %t7433 = add i64 0, 0
  store i64 %t7433, ptr %slot_6
  %t7434 = load i64, ptr %slot_4
  %t7435 = add i64 0, 3
  %t7436 = icmp eq i64 %t7434, %t7435
  %t7437 = zext i1 %t7436 to i64
  %t7438 = icmp ne i64 %t7437, 0
  br i1 %t7438, label %L1641, label %L1642
L1641:
  %t7439 = ptrtoint ptr @.str.648 to i64
  %t7440 = load i64, ptr %slot_5
  %t7441 = ptrtoint ptr @.str.649 to i64
  %t7442 = call i64 @s1_fn_emit_cast(i64 %t7439, i64 %t7440, i64 %t7441)
  store i64 %t7442, ptr %slot_7
  %t7443 = ptrtoint ptr @.str.650 to i64
  %t7444 = load i64, ptr %slot_7
  %t7445 = ptrtoint ptr @.str.651 to i64
  %t7446 = call i64 @s1_fn_emit_cast(i64 %t7443, i64 %t7444, i64 %t7445)
  store i64 %t7446, ptr %slot_6
  br label %L1643
L1642:
  %t7447 = load i64, ptr %slot_5
  %t7448 = call i64 @s1_fn_emit_ptr(i64 %t7447)
  store i64 %t7448, ptr %slot_6
  br label %L1643
L1643:
  %t7449 = ptrtoint ptr @.str.652 to i64
  %t7450 = inttoptr i64 %t7449 to ptr
  call void @axiom_out_str(ptr %t7450)
  %t7451 = load i64, ptr %slot_6
  %t7452 = call i64 @s1_fn_emit_tmp(i64 %t7451)
  %t7453 = ptrtoint ptr @.str.653 to i64
  %t7454 = inttoptr i64 %t7453 to ptr
  call void @axiom_out_str(ptr %t7454)
  br label %L1640
L1640:
  %t7455 = load i64, ptr %slot_2
  %t7456 = call ptr @ax.cell(ptr @tbl.CallTmps.col1, ptr @tbl.CallTmps.len, i64 %t7455)
  %t7457 = load i64, ptr %t7456
  store i64 %t7457, ptr %slot_2
  %t7458 = load i64, ptr %slot_1
  %t7459 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t7458)
  %t7460 = load i64, ptr %t7459
  store i64 %t7460, ptr %slot_1
  br label %L1632
L1634:
  %t7461 = ptrtoint ptr @.str.654 to i64
  %t7462 = inttoptr i64 %t7461 to ptr
  call void @axiom_out_str(ptr %t7462)
  ret i64 0
}

define i64 @s1_fn_emit_load_slot(i64 %arg_0) {
L1644:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7463 = call i64 @s1_fn_new_tmp()
  store i64 %t7463, ptr %slot_1
  %t7464 = ptrtoint ptr @.str.655 to i64
  %t7465 = inttoptr i64 %t7464 to ptr
  call void @axiom_out_str(ptr %t7465)
  %t7466 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t7466)
  %t7467 = ptrtoint ptr @.str.656 to i64
  %t7468 = inttoptr i64 %t7467 to ptr
  call void @axiom_out_str(ptr %t7468)
  %t7469 = load i64, ptr %slot_1
  ret i64 %t7469
}

define i64 @s1_fn_emit_store_slot(i64 %arg_0, i64 %arg_1) {
L1645:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t7470 = ptrtoint ptr @.str.657 to i64
  %t7471 = inttoptr i64 %t7470 to ptr
  call void @axiom_out_str(ptr %t7471)
  %t7472 = load i64, ptr %slot_1
  %t7473 = call i64 @s1_fn_emit_tmp(i64 %t7472)
  %t7474 = ptrtoint ptr @.str.658 to i64
  %t7475 = inttoptr i64 %t7474 to ptr
  call void @axiom_out_str(ptr %t7475)
  %t7476 = load i64, ptr %slot_0
  call void @axiom_out_u64(i64 %t7476)
  %t7477 = ptrtoint ptr @.str.659 to i64
  %t7478 = inttoptr i64 %t7477 to ptr
  call void @axiom_out_str(ptr %t7478)
  ret i64 0
}

define i64 @s1_fn_emit_method_call(i64 %arg_0) {
L1646:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7479 = load i64, ptr %slot_0
  %t7480 = call ptr @ax.cell(ptr @tbl.AstNodes.col5, ptr @tbl.AstNodes.len, i64 %t7479)
  %t7481 = load i64, ptr %t7480
  store i64 %t7481, ptr %slot_1
  %t7482 = load i64, ptr %slot_0
  %t7483 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t7482)
  %t7484 = load i64, ptr %t7483
  store i64 %t7484, ptr %slot_2
  %t7485 = load i64, ptr %slot_0
  %t7486 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t7485)
  %t7487 = load i64, ptr %t7486
  store i64 %t7487, ptr %slot_3
  %t7488 = load i64, ptr %slot_1
  %t7489 = add i64 0, 5
  %t7490 = icmp eq i64 %t7488, %t7489
  %t7491 = zext i1 %t7490 to i64
  %t7492 = icmp ne i64 %t7491, 0
  br i1 %t7492, label %L1647, label %L1648
L1647:
  %t7493 = load i64, ptr %slot_0
  %t7494 = call i64 @s1_fn_emit_print(i64 %t7493)
  %t7495 = add i64 0, 0
  ret i64 %t7495
L1648:
  br label %L1649
L1649:
  %t7496 = load i64, ptr %slot_0
  %t7497 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7496)
  %t7498 = load i64, ptr %t7497
  %t7499 = call i64 @s1_fn_emit_args(i64 %t7498)
  store i64 %t7499, ptr %slot_4
  %t7500 = load i64, ptr %slot_1
  %t7501 = add i64 0, 1
  %t7502 = icmp eq i64 %t7500, %t7501
  %t7503 = zext i1 %t7502 to i64
  %t7504 = icmp ne i64 %t7503, 0
  br i1 %t7504, label %L1650, label %L1651
L1650:
  %t7505 = load i64, ptr %slot_2
  %t7506 = add i64 0, 0
  %t7507 = load i64, ptr %slot_4
  %t7508 = call i64 @s1_fn_emit_runtime_call(i64 %t7505, i64 %t7506, i64 %t7507)
  ret i64 %t7508
L1651:
  br label %L1652
L1652:
  %t7509 = load i64, ptr %slot_1
  %t7510 = add i64 0, 2
  %t7511 = icmp eq i64 %t7509, %t7510
  %t7512 = zext i1 %t7511 to i64
  %t7513 = icmp ne i64 %t7512, 0
  br i1 %t7513, label %L1653, label %L1654
L1653:
  %t7514 = load i64, ptr %slot_0
  %t7515 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t7514)
  %t7516 = load i64, ptr %t7515
  %t7517 = call i64 @s1_fn_emit_load_slot(i64 %t7516)
  %t7518 = call i64 @s1_fn_emit_ptr(i64 %t7517)
  store i64 %t7518, ptr %slot_5
  %t7519 = load i64, ptr %slot_2
  %t7520 = load i64, ptr %slot_5
  %t7521 = load i64, ptr %slot_4
  %t7522 = call i64 @s1_fn_emit_runtime_call(i64 %t7519, i64 %t7520, i64 %t7521)
  ret i64 %t7522
L1654:
  br label %L1655
L1655:
  %t7523 = load i64, ptr %slot_1
  %t7524 = add i64 0, 4
  %t7525 = icmp eq i64 %t7523, %t7524
  %t7526 = zext i1 %t7525 to i64
  %t7527 = icmp ne i64 %t7526, 0
  br i1 %t7527, label %L1656, label %L1657
L1656:
  %t7528 = load i64, ptr @tbl.CallTmps.len
  store i64 %t7528, ptr %slot_6
  %t7529 = load i64, ptr %slot_0
  %t7530 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t7529)
  %t7531 = load i64, ptr %t7530
  %t7532 = call i64 @s1_fn_emit_load_slot(i64 %t7531)
  %t7533 = load i64, ptr %slot_4
  %t7534 = call i64 @tbl.CallTmps.insert(i64 %t7532, i64 %t7533)
  store i64 %t7534, ptr %slot_7
  %t7535 = call i64 @s1_fn_new_tmp()
  store i64 %t7535, ptr %slot_8
  %t7536 = ptrtoint ptr @.str.660 to i64
  %t7537 = inttoptr i64 %t7536 to ptr
  call void @axiom_out_str(ptr %t7537)
  %t7538 = load i64, ptr %slot_2
  %t7539 = call i64 @s1_fn_emit_fn_name(i64 %t7538)
  %t7540 = ptrtoint ptr @.str.661 to i64
  %t7541 = inttoptr i64 %t7540 to ptr
  call void @axiom_out_str(ptr %t7541)
  %t7542 = load i64, ptr %slot_6
  %t7543 = call i64 @s1_fn_emit_i64_list(i64 %t7542)
  %t7544 = load i64, ptr %slot_8
  ret i64 %t7544
L1657:
  br label %L1658
L1658:
  %t7545 = load i64, ptr %slot_2
  %t7546 = add i64 0, 0
  %t7547 = icmp eq i64 %t7545, %t7546
  %t7548 = zext i1 %t7547 to i64
  %t7549 = icmp ne i64 %t7548, 0
  br i1 %t7549, label %L1659, label %L1660
L1659:
  %t7550 = ptrtoint ptr @.str.662 to i64
  %t7551 = inttoptr i64 %t7550 to ptr
  call void @axiom_out_str(ptr %t7551)
  %t7552 = load i64, ptr %slot_3
  %t7553 = ptrtoint ptr @.str.663 to i64
  %t7554 = call i64 @s1_fn_emit_table_name(i64 %t7552, i64 %t7553)
  %t7555 = add i64 0, 0
  ret i64 %t7555
L1660:
  br label %L1661
L1661:
  %t7556 = call i64 @s1_fn_new_tmp()
  store i64 %t7556, ptr %slot_9
  %t7557 = load i64, ptr %slot_2
  %t7558 = add i64 0, 1
  %t7559 = icmp eq i64 %t7557, %t7558
  %t7560 = zext i1 %t7559 to i64
  %t7561 = icmp ne i64 %t7560, 0
  br i1 %t7561, label %L1662, label %L1663
L1662:
  %t7562 = ptrtoint ptr @.str.664 to i64
  %t7563 = inttoptr i64 %t7562 to ptr
  call void @axiom_out_str(ptr %t7563)
  %t7564 = load i64, ptr %slot_3
  %t7565 = ptrtoint ptr @.str.665 to i64
  %t7566 = call i64 @s1_fn_emit_table_name(i64 %t7564, i64 %t7565)
  %t7567 = load i64, ptr %slot_9
  ret i64 %t7567
L1663:
  br label %L1664
L1664:
  %t7568 = ptrtoint ptr @.str.666 to i64
  %t7569 = inttoptr i64 %t7568 to ptr
  call void @axiom_out_str(ptr %t7569)
  %t7570 = load i64, ptr %slot_3
  %t7571 = ptrtoint ptr @.str.667 to i64
  %t7572 = call i64 @s1_fn_emit_table_name(i64 %t7570, i64 %t7571)
  %t7573 = load i64, ptr %slot_4
  %t7574 = call i64 @s1_fn_emit_i64_list(i64 %t7573)
  %t7575 = load i64, ptr %slot_9
  ret i64 %t7575
}

define i64 @s1_fn_emit_binary(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1665:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t7576 = call i64 @s1_fn_new_tmp()
  store i64 %t7576, ptr %slot_3
  %t7577 = load i64, ptr %slot_0
  %t7578 = inttoptr i64 %t7577 to ptr
  call void @axiom_out_str(ptr %t7578)
  %t7579 = load i64, ptr %slot_1
  %t7580 = call i64 @s1_fn_emit_tmp(i64 %t7579)
  %t7581 = ptrtoint ptr @.str.668 to i64
  %t7582 = inttoptr i64 %t7581 to ptr
  call void @axiom_out_str(ptr %t7582)
  %t7583 = load i64, ptr %slot_2
  %t7584 = call i64 @s1_fn_emit_tmp(i64 %t7583)
  %t7585 = ptrtoint ptr @.str.669 to i64
  %t7586 = inttoptr i64 %t7585 to ptr
  call void @axiom_out_str(ptr %t7586)
  %t7587 = load i64, ptr %slot_3
  ret i64 %t7587
}

define i64 @s1_fn_emit_arith(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1666:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t7588 = load i64, ptr %slot_0
  %t7589 = add i64 0, 40
  %t7590 = icmp eq i64 %t7588, %t7589
  %t7591 = zext i1 %t7590 to i64
  %t7592 = icmp ne i64 %t7591, 0
  br i1 %t7592, label %L1667, label %L1668
L1667:
  %t7593 = ptrtoint ptr @.str.670 to i64
  %t7594 = load i64, ptr %slot_1
  %t7595 = load i64, ptr %slot_2
  %t7596 = call i64 @s1_fn_emit_binary(i64 %t7593, i64 %t7594, i64 %t7595)
  ret i64 %t7596
L1668:
  br label %L1669
L1669:
  %t7597 = load i64, ptr %slot_0
  %t7598 = add i64 0, 41
  %t7599 = icmp eq i64 %t7597, %t7598
  %t7600 = zext i1 %t7599 to i64
  %t7601 = icmp ne i64 %t7600, 0
  br i1 %t7601, label %L1670, label %L1671
L1670:
  %t7602 = ptrtoint ptr @.str.671 to i64
  %t7603 = load i64, ptr %slot_1
  %t7604 = load i64, ptr %slot_2
  %t7605 = call i64 @s1_fn_emit_binary(i64 %t7602, i64 %t7603, i64 %t7604)
  ret i64 %t7605
L1671:
  br label %L1672
L1672:
  %t7606 = load i64, ptr %slot_0
  %t7607 = add i64 0, 42
  %t7608 = icmp eq i64 %t7606, %t7607
  %t7609 = zext i1 %t7608 to i64
  %t7610 = icmp ne i64 %t7609, 0
  br i1 %t7610, label %L1673, label %L1674
L1673:
  %t7611 = ptrtoint ptr @.str.672 to i64
  %t7612 = load i64, ptr %slot_1
  %t7613 = load i64, ptr %slot_2
  %t7614 = call i64 @s1_fn_emit_binary(i64 %t7611, i64 %t7612, i64 %t7613)
  ret i64 %t7614
L1674:
  br label %L1675
L1675:
  %t7615 = load i64, ptr %slot_0
  %t7616 = add i64 0, 43
  %t7617 = icmp eq i64 %t7615, %t7616
  %t7618 = zext i1 %t7617 to i64
  %t7619 = icmp ne i64 %t7618, 0
  br i1 %t7619, label %L1676, label %L1677
L1676:
  %t7620 = ptrtoint ptr @.str.673 to i64
  %t7621 = load i64, ptr %slot_1
  %t7622 = load i64, ptr %slot_2
  %t7623 = call i64 @s1_fn_emit_binary(i64 %t7620, i64 %t7621, i64 %t7622)
  ret i64 %t7623
L1677:
  br label %L1678
L1678:
  %t7624 = ptrtoint ptr @.str.674 to i64
  %t7625 = load i64, ptr %slot_1
  %t7626 = load i64, ptr %slot_2
  %t7627 = call i64 @s1_fn_emit_binary(i64 %t7624, i64 %t7625, i64 %t7626)
  ret i64 %t7627
}

define i64 @s1_fn_llvm_compare(i64 %arg_0) {
L1679:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7628 = load i64, ptr %slot_0
  %t7629 = add i64 0, 60
  %t7630 = icmp eq i64 %t7628, %t7629
  %t7631 = zext i1 %t7630 to i64
  %t7632 = icmp ne i64 %t7631, 0
  br i1 %t7632, label %L1680, label %L1681
L1680:
  %t7633 = ptrtoint ptr @.str.675 to i64
  ret i64 %t7633
L1681:
  br label %L1682
L1682:
  %t7634 = load i64, ptr %slot_0
  %t7635 = add i64 0, 61
  %t7636 = icmp eq i64 %t7634, %t7635
  %t7637 = zext i1 %t7636 to i64
  %t7638 = icmp ne i64 %t7637, 0
  br i1 %t7638, label %L1683, label %L1684
L1683:
  %t7639 = ptrtoint ptr @.str.676 to i64
  ret i64 %t7639
L1684:
  br label %L1685
L1685:
  %t7640 = load i64, ptr %slot_0
  %t7641 = add i64 0, 62
  %t7642 = icmp eq i64 %t7640, %t7641
  %t7643 = zext i1 %t7642 to i64
  %t7644 = icmp ne i64 %t7643, 0
  br i1 %t7644, label %L1686, label %L1687
L1686:
  %t7645 = ptrtoint ptr @.str.677 to i64
  ret i64 %t7645
L1687:
  br label %L1688
L1688:
  %t7646 = load i64, ptr %slot_0
  %t7647 = add i64 0, 63
  %t7648 = icmp eq i64 %t7646, %t7647
  %t7649 = zext i1 %t7648 to i64
  %t7650 = icmp ne i64 %t7649, 0
  br i1 %t7650, label %L1689, label %L1690
L1689:
  %t7651 = ptrtoint ptr @.str.678 to i64
  ret i64 %t7651
L1690:
  br label %L1691
L1691:
  %t7652 = load i64, ptr %slot_0
  %t7653 = add i64 0, 64
  %t7654 = icmp eq i64 %t7652, %t7653
  %t7655 = zext i1 %t7654 to i64
  %t7656 = icmp ne i64 %t7655, 0
  br i1 %t7656, label %L1692, label %L1693
L1692:
  %t7657 = ptrtoint ptr @.str.679 to i64
  ret i64 %t7657
L1693:
  br label %L1694
L1694:
  %t7658 = ptrtoint ptr @.str.680 to i64
  ret i64 %t7658
}

define i64 @s1_fn_emit_operator(i64 %arg_0) {
L1695:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7659 = load i64, ptr %slot_0
  %t7660 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t7659)
  %t7661 = load i64, ptr %t7660
  store i64 %t7661, ptr %slot_1
  %t7662 = load i64, ptr %slot_0
  %t7663 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7662)
  %t7664 = load i64, ptr %t7663
  %t7665 = call i64 @s1_fn_emit_expr(i64 %t7664)
  store i64 %t7665, ptr %slot_2
  %t7666 = load i64, ptr %slot_1
  %t7667 = add i64 0, 70
  %t7668 = icmp eq i64 %t7666, %t7667
  %t7669 = zext i1 %t7668 to i64
  %t7670 = icmp ne i64 %t7669, 0
  br i1 %t7670, label %L1697, label %L1696
L1696:
  %t7671 = load i64, ptr %slot_1
  %t7672 = add i64 0, 71
  %t7673 = icmp eq i64 %t7671, %t7672
  %t7674 = zext i1 %t7673 to i64
  br label %L1697
L1697:
  %t7675 = phi i64 [ %t7669, %L1695 ], [ %t7674, %L1696 ]
  %t7676 = icmp ne i64 %t7675, 0
  br i1 %t7676, label %L1698, label %L1699
L1698:
  %t7677 = call i64 @s1_fn_new_label()
  store i64 %t7677, ptr %slot_3
  %t7678 = call i64 @s1_fn_new_label()
  store i64 %t7678, ptr %slot_4
  %t7679 = add i64 0, 0
  %t7680 = call ptr @ax.cell(ptr @tbl.State.col11, ptr @tbl.State.len, i64 %t7679)
  %t7681 = load i64, ptr %t7680
  store i64 %t7681, ptr %slot_5
  %t7682 = load i64, ptr %slot_1
  %t7683 = add i64 0, 70
  %t7684 = icmp eq i64 %t7682, %t7683
  %t7685 = zext i1 %t7684 to i64
  %t7686 = icmp ne i64 %t7685, 0
  br i1 %t7686, label %L1701, label %L1702
L1701:
  %t7687 = load i64, ptr %slot_2
  %t7688 = load i64, ptr %slot_3
  %t7689 = load i64, ptr %slot_4
  %t7690 = call i64 @s1_fn_emit_br_if(i64 %t7687, i64 %t7688, i64 %t7689)
  br label %L1703
L1702:
  %t7691 = load i64, ptr %slot_2
  %t7692 = load i64, ptr %slot_4
  %t7693 = load i64, ptr %slot_3
  %t7694 = call i64 @s1_fn_emit_br_if(i64 %t7691, i64 %t7692, i64 %t7693)
  br label %L1703
L1703:
  %t7695 = load i64, ptr %slot_3
  %t7696 = call i64 @s1_fn_emit_label(i64 %t7695)
  %t7697 = load i64, ptr %slot_0
  %t7698 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t7697)
  %t7699 = load i64, ptr %t7698
  %t7700 = call i64 @s1_fn_emit_expr(i64 %t7699)
  store i64 %t7700, ptr %slot_6
  %t7701 = add i64 0, 0
  %t7702 = call ptr @ax.cell(ptr @tbl.State.col11, ptr @tbl.State.len, i64 %t7701)
  %t7703 = load i64, ptr %t7702
  store i64 %t7703, ptr %slot_7
  %t7704 = load i64, ptr %slot_4
  %t7705 = call i64 @s1_fn_emit_br(i64 %t7704)
  %t7706 = load i64, ptr %slot_4
  %t7707 = call i64 @s1_fn_emit_label(i64 %t7706)
  %t7708 = call i64 @s1_fn_new_tmp()
  store i64 %t7708, ptr %slot_8
  %t7709 = ptrtoint ptr @.str.681 to i64
  %t7710 = inttoptr i64 %t7709 to ptr
  call void @axiom_out_str(ptr %t7710)
  %t7711 = load i64, ptr %slot_2
  %t7712 = call i64 @s1_fn_emit_tmp(i64 %t7711)
  %t7713 = ptrtoint ptr @.str.682 to i64
  %t7714 = inttoptr i64 %t7713 to ptr
  call void @axiom_out_str(ptr %t7714)
  %t7715 = load i64, ptr %slot_5
  call void @axiom_out_u64(i64 %t7715)
  %t7716 = ptrtoint ptr @.str.683 to i64
  %t7717 = inttoptr i64 %t7716 to ptr
  call void @axiom_out_str(ptr %t7717)
  %t7718 = load i64, ptr %slot_6
  %t7719 = call i64 @s1_fn_emit_tmp(i64 %t7718)
  %t7720 = ptrtoint ptr @.str.684 to i64
  %t7721 = inttoptr i64 %t7720 to ptr
  call void @axiom_out_str(ptr %t7721)
  %t7722 = load i64, ptr %slot_7
  call void @axiom_out_u64(i64 %t7722)
  %t7723 = ptrtoint ptr @.str.685 to i64
  %t7724 = inttoptr i64 %t7723 to ptr
  call void @axiom_out_str(ptr %t7724)
  %t7725 = load i64, ptr %slot_8
  ret i64 %t7725
L1699:
  br label %L1700
L1700:
  %t7726 = load i64, ptr %slot_0
  %t7727 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t7726)
  %t7728 = load i64, ptr %t7727
  %t7729 = call i64 @s1_fn_emit_expr(i64 %t7728)
  store i64 %t7729, ptr %slot_9
  %t7730 = load i64, ptr %slot_1
  %t7731 = add i64 0, 44
  %t7732 = icmp ule i64 %t7730, %t7731
  %t7733 = zext i1 %t7732 to i64
  %t7734 = icmp ne i64 %t7733, 0
  br i1 %t7734, label %L1704, label %L1705
L1704:
  %t7735 = load i64, ptr %slot_1
  %t7736 = load i64, ptr %slot_2
  %t7737 = load i64, ptr %slot_9
  %t7738 = call i64 @s1_fn_emit_arith(i64 %t7735, i64 %t7736, i64 %t7737)
  ret i64 %t7738
L1705:
  br label %L1706
L1706:
  %t7739 = call i64 @s1_fn_new_tmp()
  store i64 %t7739, ptr %slot_10
  %t7740 = load i64, ptr %slot_1
  %t7741 = call i64 @s1_fn_llvm_compare(i64 %t7740)
  %t7742 = inttoptr i64 %t7741 to ptr
  call void @axiom_out_str(ptr %t7742)
  %t7743 = load i64, ptr %slot_2
  %t7744 = call i64 @s1_fn_emit_tmp(i64 %t7743)
  %t7745 = ptrtoint ptr @.str.686 to i64
  %t7746 = inttoptr i64 %t7745 to ptr
  call void @axiom_out_str(ptr %t7746)
  %t7747 = load i64, ptr %slot_9
  %t7748 = call i64 @s1_fn_emit_tmp(i64 %t7747)
  %t7749 = ptrtoint ptr @.str.687 to i64
  %t7750 = inttoptr i64 %t7749 to ptr
  call void @axiom_out_str(ptr %t7750)
  %t7751 = ptrtoint ptr @.str.688 to i64
  %t7752 = load i64, ptr %slot_10
  %t7753 = ptrtoint ptr @.str.689 to i64
  %t7754 = call i64 @s1_fn_emit_cast(i64 %t7751, i64 %t7752, i64 %t7753)
  ret i64 %t7754
}

define i64 @s1_fn_emit_cell(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1707:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t7755 = call i64 @s1_fn_new_tmp()
  store i64 %t7755, ptr %slot_3
  %t7756 = ptrtoint ptr @.str.690 to i64
  %t7757 = inttoptr i64 %t7756 to ptr
  call void @axiom_out_str(ptr %t7757)
  %t7758 = load i64, ptr %slot_0
  %t7759 = load i64, ptr %slot_1
  %t7760 = call i64 @s1_fn_emit_table_col(i64 %t7758, i64 %t7759)
  %t7761 = ptrtoint ptr @.str.691 to i64
  %t7762 = inttoptr i64 %t7761 to ptr
  call void @axiom_out_str(ptr %t7762)
  %t7763 = load i64, ptr %slot_0
  %t7764 = ptrtoint ptr @.str.692 to i64
  %t7765 = call i64 @s1_fn_emit_table_name(i64 %t7763, i64 %t7764)
  %t7766 = load i64, ptr %slot_2
  %t7767 = call i64 @s1_fn_emit_tmp(i64 %t7766)
  %t7768 = ptrtoint ptr @.str.693 to i64
  %t7769 = inttoptr i64 %t7768 to ptr
  call void @axiom_out_str(ptr %t7769)
  %t7770 = load i64, ptr %slot_3
  ret i64 %t7770
}

define i64 @s1_fn_emit_expr(i64 %arg_0) {
L1708:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7771 = load i64, ptr %slot_0
  %t7772 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t7771)
  %t7773 = load i64, ptr %t7772
  store i64 %t7773, ptr %slot_1
  %t7774 = load i64, ptr %slot_1
  %t7775 = add i64 0, 1
  %t7776 = icmp eq i64 %t7774, %t7775
  %t7777 = zext i1 %t7776 to i64
  %t7778 = icmp ne i64 %t7777, 0
  br i1 %t7778, label %L1710, label %L1709
L1709:
  %t7779 = load i64, ptr %slot_1
  %t7780 = add i64 0, 9
  %t7781 = icmp eq i64 %t7779, %t7780
  %t7782 = zext i1 %t7781 to i64
  br label %L1710
L1710:
  %t7783 = phi i64 [ %t7777, %L1708 ], [ %t7782, %L1709 ]
  %t7784 = icmp ne i64 %t7783, 0
  br i1 %t7784, label %L1711, label %L1712
L1711:
  %t7785 = call i64 @s1_fn_new_tmp()
  store i64 %t7785, ptr %slot_2
  %t7786 = ptrtoint ptr @.str.694 to i64
  %t7787 = inttoptr i64 %t7786 to ptr
  call void @axiom_out_str(ptr %t7787)
  %t7788 = load i64, ptr %slot_0
  %t7789 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t7788)
  %t7790 = load i64, ptr %t7789
  call void @axiom_out_u64(i64 %t7790)
  %t7791 = ptrtoint ptr @.str.695 to i64
  %t7792 = inttoptr i64 %t7791 to ptr
  call void @axiom_out_str(ptr %t7792)
  %t7793 = load i64, ptr %slot_2
  ret i64 %t7793
L1712:
  br label %L1713
L1713:
  %t7794 = load i64, ptr %slot_1
  %t7795 = add i64 0, 2
  %t7796 = icmp eq i64 %t7794, %t7795
  %t7797 = zext i1 %t7796 to i64
  %t7798 = icmp ne i64 %t7797, 0
  br i1 %t7798, label %L1714, label %L1715
L1714:
  %t7799 = load i64, ptr %slot_0
  %t7800 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t7799)
  %t7801 = load i64, ptr %t7800
  %t7802 = call i64 @s1_fn_emit_load_slot(i64 %t7801)
  ret i64 %t7802
L1715:
  br label %L1716
L1716:
  %t7803 = load i64, ptr %slot_1
  %t7804 = add i64 0, 3
  %t7805 = icmp eq i64 %t7803, %t7804
  %t7806 = zext i1 %t7805 to i64
  %t7807 = icmp ne i64 %t7806, 0
  br i1 %t7807, label %L1717, label %L1718
L1717:
  %t7808 = load i64, ptr %slot_0
  %t7809 = call i64 @s1_fn_emit_operator(i64 %t7808)
  ret i64 %t7809
L1718:
  br label %L1719
L1719:
  %t7810 = load i64, ptr %slot_1
  %t7811 = add i64 0, 4
  %t7812 = icmp eq i64 %t7810, %t7811
  %t7813 = zext i1 %t7812 to i64
  %t7814 = icmp ne i64 %t7813, 0
  br i1 %t7814, label %L1720, label %L1721
L1720:
  %t7815 = load i64, ptr %slot_0
  %t7816 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7815)
  %t7817 = load i64, ptr %t7816
  %t7818 = call i64 @s1_fn_emit_args(i64 %t7817)
  store i64 %t7818, ptr %slot_3
  %t7819 = call i64 @s1_fn_new_tmp()
  store i64 %t7819, ptr %slot_4
  %t7820 = ptrtoint ptr @.str.696 to i64
  %t7821 = inttoptr i64 %t7820 to ptr
  call void @axiom_out_str(ptr %t7821)
  %t7822 = load i64, ptr %slot_0
  %t7823 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t7822)
  %t7824 = load i64, ptr %t7823
  %t7825 = call i64 @s1_fn_emit_fn_name(i64 %t7824)
  %t7826 = ptrtoint ptr @.str.697 to i64
  %t7827 = inttoptr i64 %t7826 to ptr
  call void @axiom_out_str(ptr %t7827)
  %t7828 = load i64, ptr %slot_3
  %t7829 = call i64 @s1_fn_emit_i64_list(i64 %t7828)
  %t7830 = load i64, ptr %slot_4
  ret i64 %t7830
L1721:
  br label %L1722
L1722:
  %t7831 = load i64, ptr %slot_1
  %t7832 = add i64 0, 5
  %t7833 = icmp eq i64 %t7831, %t7832
  %t7834 = zext i1 %t7833 to i64
  %t7835 = icmp ne i64 %t7834, 0
  br i1 %t7835, label %L1723, label %L1724
L1723:
  %t7836 = load i64, ptr @tbl.StrPool.len
  store i64 %t7836, ptr %slot_5
  %t7837 = load i64, ptr %slot_0
  %t7838 = call ptr @ax.cell(ptr @tbl.AstNodes.col1, ptr @tbl.AstNodes.len, i64 %t7837)
  %t7839 = load i64, ptr %t7838
  %t7840 = call i64 @tbl.StrPool.insert(i64 %t7839)
  store i64 %t7840, ptr %slot_6
  %t7841 = call i64 @s1_fn_new_tmp()
  store i64 %t7841, ptr %slot_7
  %t7842 = ptrtoint ptr @.str.698 to i64
  %t7843 = inttoptr i64 %t7842 to ptr
  call void @axiom_out_str(ptr %t7843)
  %t7844 = load i64, ptr %slot_5
  call void @axiom_out_u64(i64 %t7844)
  %t7845 = ptrtoint ptr @.str.699 to i64
  %t7846 = inttoptr i64 %t7845 to ptr
  call void @axiom_out_str(ptr %t7846)
  %t7847 = load i64, ptr %slot_7
  ret i64 %t7847
L1724:
  br label %L1725
L1725:
  %t7848 = load i64, ptr %slot_1
  %t7849 = add i64 0, 6
  %t7850 = icmp eq i64 %t7848, %t7849
  %t7851 = zext i1 %t7850 to i64
  %t7852 = icmp ne i64 %t7851, 0
  br i1 %t7852, label %L1726, label %L1727
L1726:
  %t7853 = ptrtoint ptr @.str.700 to i64
  %t7854 = load i64, ptr %slot_0
  %t7855 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t7854)
  %t7856 = load i64, ptr %t7855
  %t7857 = call i64 @s1_fn_emit_expr(i64 %t7856)
  %t7858 = ptrtoint ptr @.str.701 to i64
  %t7859 = call i64 @s1_fn_emit_cast(i64 %t7853, i64 %t7857, i64 %t7858)
  ret i64 %t7859
L1727:
  br label %L1728
L1728:
  %t7860 = load i64, ptr %slot_1
  %t7861 = add i64 0, 7
  %t7862 = icmp eq i64 %t7860, %t7861
  %t7863 = zext i1 %t7862 to i64
  %t7864 = icmp ne i64 %t7863, 0
  br i1 %t7864, label %L1729, label %L1730
L1729:
  %t7865 = load i64, ptr %slot_0
  %t7866 = call i64 @s1_fn_emit_method_call(i64 %t7865)
  ret i64 %t7866
L1730:
  br label %L1731
L1731:
  %t7867 = load i64, ptr %slot_1
  %t7868 = add i64 0, 8
  %t7869 = icmp eq i64 %t7867, %t7868
  %t7870 = zext i1 %t7869 to i64
  %t7871 = icmp ne i64 %t7870, 0
  br i1 %t7871, label %L1732, label %L1733
L1732:
  %t7872 = load i64, ptr %slot_0
  %t7873 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t7872)
  %t7874 = load i64, ptr %t7873
  %t7875 = load i64, ptr %slot_0
  %t7876 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t7875)
  %t7877 = load i64, ptr %t7876
  %t7878 = load i64, ptr %slot_0
  %t7879 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7878)
  %t7880 = load i64, ptr %t7879
  %t7881 = call i64 @s1_fn_emit_expr(i64 %t7880)
  %t7882 = call i64 @s1_fn_emit_cell(i64 %t7874, i64 %t7877, i64 %t7881)
  store i64 %t7882, ptr %slot_8
  %t7883 = ptrtoint ptr @.str.702 to i64
  %t7884 = load i64, ptr %slot_8
  %t7885 = ptrtoint ptr @.str.703 to i64
  %t7886 = call i64 @s1_fn_emit_cast(i64 %t7883, i64 %t7884, i64 %t7885)
  ret i64 %t7886
L1733:
  br label %L1734
L1734:
  %t7887 = load i64, ptr %slot_1
  %t7888 = add i64 0, 21
  %t7889 = icmp eq i64 %t7887, %t7888
  %t7890 = zext i1 %t7889 to i64
  %t7891 = icmp ne i64 %t7890, 0
  br i1 %t7891, label %L1735, label %L1736
L1735:
  %t7892 = call i64 @s1_fn_new_tmp()
  store i64 %t7892, ptr %slot_9
  %t7893 = ptrtoint ptr @.str.704 to i64
  %t7894 = inttoptr i64 %t7893 to ptr
  call void @axiom_out_str(ptr %t7894)
  %t7895 = load i64, ptr %slot_0
  %t7896 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7895)
  %t7897 = load i64, ptr %t7896
  store i64 %t7897, ptr %slot_10
  br label %L1738
L1738:
  %t7898 = load i64, ptr %slot_10
  %t7899 = add i64 0, 0
  %t7900 = icmp ne i64 %t7898, %t7899
  %t7901 = zext i1 %t7900 to i64
  %t7902 = icmp ne i64 %t7901, 0
  br i1 %t7902, label %L1739, label %L1740
L1739:
  %t7903 = load i64, ptr %slot_10
  %t7904 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t7903)
  %t7905 = load i64, ptr %t7904
  %t7906 = call i64 @s1_fn_emit_expr(i64 %t7905)
  store i64 %t7906, ptr %slot_11
  %t7907 = ptrtoint ptr @.str.705 to i64
  %t7908 = inttoptr i64 %t7907 to ptr
  call void @axiom_out_str(ptr %t7908)
  %t7909 = load i64, ptr %slot_9
  %t7910 = call i64 @s1_fn_emit_tmp(i64 %t7909)
  %t7911 = ptrtoint ptr @.str.706 to i64
  %t7912 = inttoptr i64 %t7911 to ptr
  call void @axiom_out_str(ptr %t7912)
  %t7913 = load i64, ptr %slot_11
  %t7914 = call i64 @s1_fn_emit_tmp(i64 %t7913)
  %t7915 = ptrtoint ptr @.str.707 to i64
  %t7916 = inttoptr i64 %t7915 to ptr
  call void @axiom_out_str(ptr %t7916)
  %t7917 = load i64, ptr %slot_10
  %t7918 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t7917)
  %t7919 = load i64, ptr %t7918
  store i64 %t7919, ptr %slot_10
  br label %L1738
L1740:
  %t7920 = ptrtoint ptr @.str.708 to i64
  %t7921 = load i64, ptr %slot_9
  %t7922 = ptrtoint ptr @.str.709 to i64
  %t7923 = call i64 @s1_fn_emit_cast(i64 %t7920, i64 %t7921, i64 %t7922)
  ret i64 %t7923
L1736:
  br label %L1737
L1737:
  %t7924 = load i64, ptr %slot_1
  %t7925 = add i64 0, 22
  %t7926 = icmp eq i64 %t7924, %t7925
  %t7927 = zext i1 %t7926 to i64
  %t7928 = icmp ne i64 %t7927, 0
  br i1 %t7928, label %L1741, label %L1742
L1741:
  %t7929 = load i64, ptr %slot_0
  %t7930 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7929)
  %t7931 = load i64, ptr %t7930
  %t7932 = call i64 @s1_fn_emit_expr(i64 %t7931)
  store i64 %t7932, ptr %slot_12
  %t7933 = load i64, ptr %slot_0
  %t7934 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t7933)
  %t7935 = load i64, ptr %t7934
  %t7936 = call i64 @s1_fn_emit_load_slot(i64 %t7935)
  %t7937 = call i64 @s1_fn_emit_ptr(i64 %t7936)
  store i64 %t7937, ptr %slot_13
  %t7938 = ptrtoint ptr @.str.710 to i64
  %t7939 = load i64, ptr %slot_13
  %t7940 = load i64, ptr %slot_12
  %t7941 = call i64 @s1_fn_emit_binary(i64 %t7938, i64 %t7939, i64 %t7940)
  ret i64 %t7941
L1742:
  br label %L1743
L1743:
  %t7942 = load i64, ptr %slot_0
  %t7943 = call i64 @s1_fn_refuse_node(i64 %t7942)
  %t7944 = add i64 0, 0
  ret i64 %t7944
}

define i64 @s1_fn_emit_if(i64 %arg_0) {
L1744:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7945 = load i64, ptr %slot_0
  %t7946 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t7945)
  %t7947 = load i64, ptr %t7946
  %t7948 = call i64 @s1_fn_emit_expr(i64 %t7947)
  store i64 %t7948, ptr %slot_1
  %t7949 = load i64, ptr %slot_0
  %t7950 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t7949)
  %t7951 = load i64, ptr %t7950
  store i64 %t7951, ptr %slot_2
  %t7952 = call i64 @s1_fn_new_label()
  store i64 %t7952, ptr %slot_3
  %t7953 = call i64 @s1_fn_new_label()
  store i64 %t7953, ptr %slot_4
  %t7954 = call i64 @s1_fn_new_label()
  store i64 %t7954, ptr %slot_5
  %t7955 = load i64, ptr %slot_1
  %t7956 = load i64, ptr %slot_3
  %t7957 = load i64, ptr %slot_4
  %t7958 = call i64 @s1_fn_emit_br_if(i64 %t7955, i64 %t7956, i64 %t7957)
  %t7959 = load i64, ptr %slot_3
  %t7960 = call i64 @s1_fn_emit_label(i64 %t7959)
  %t7961 = load i64, ptr %slot_0
  %t7962 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t7961)
  %t7963 = load i64, ptr %t7962
  %t7964 = call i64 @s1_fn_emit_block(i64 %t7963)
  store i64 %t7964, ptr %slot_6
  %t7965 = load i64, ptr %slot_6
  %t7966 = xor i64 %t7965, 1
  %t7967 = icmp ne i64 %t7966, 0
  br i1 %t7967, label %L1745, label %L1746
L1745:
  %t7968 = load i64, ptr %slot_5
  %t7969 = call i64 @s1_fn_emit_br(i64 %t7968)
  br label %L1747
L1746:
  br label %L1747
L1747:
  %t7970 = load i64, ptr %slot_4
  %t7971 = call i64 @s1_fn_emit_label(i64 %t7970)
  %t7972 = add i64 0, 0
  store i64 %t7972, ptr %slot_7
  %t7973 = load i64, ptr %slot_2
  %t7974 = add i64 0, 0
  %t7975 = icmp ne i64 %t7973, %t7974
  %t7976 = zext i1 %t7975 to i64
  %t7977 = icmp ne i64 %t7976, 0
  br i1 %t7977, label %L1748, label %L1749
L1748:
  %t7978 = load i64, ptr %slot_2
  %t7979 = call i64 @s1_fn_emit_block(i64 %t7978)
  store i64 %t7979, ptr %slot_7
  br label %L1750
L1749:
  br label %L1750
L1750:
  %t7980 = load i64, ptr %slot_7
  %t7981 = xor i64 %t7980, 1
  %t7982 = icmp ne i64 %t7981, 0
  br i1 %t7982, label %L1751, label %L1752
L1751:
  %t7983 = load i64, ptr %slot_5
  %t7984 = call i64 @s1_fn_emit_br(i64 %t7983)
  br label %L1753
L1752:
  br label %L1753
L1753:
  %t7985 = load i64, ptr %slot_6
  %t7986 = icmp ne i64 %t7985, 0
  br i1 %t7986, label %L1754, label %L1755
L1754:
  %t7987 = load i64, ptr %slot_7
  br label %L1755
L1755:
  %t7988 = phi i64 [ %t7985, %L1753 ], [ %t7987, %L1754 ]
  %t7989 = icmp ne i64 %t7988, 0
  br i1 %t7989, label %L1756, label %L1757
L1756:
  %t7990 = add i64 0, 1
  ret i64 %t7990
L1757:
  br label %L1758
L1758:
  %t7991 = load i64, ptr %slot_5
  %t7992 = call i64 @s1_fn_emit_label(i64 %t7991)
  %t7993 = add i64 0, 0
  ret i64 %t7993
}

define i64 @s1_fn_emit_ret(i64 %arg_0) {
L1759:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t7994 = add i64 0, 0
  store i64 %t7994, ptr %slot_1
  %t7995 = load i64, ptr %slot_0
  %t7996 = add i64 0, 0
  %t7997 = icmp ne i64 %t7995, %t7996
  %t7998 = zext i1 %t7997 to i64
  %t7999 = icmp ne i64 %t7998, 0
  br i1 %t7999, label %L1760, label %L1761
L1760:
  %t8000 = load i64, ptr %slot_0
  %t8001 = call i64 @s1_fn_emit_expr(i64 %t8000)
  store i64 %t8001, ptr %slot_1
  br label %L1762
L1761:
  br label %L1762
L1762:
  %t8002 = load i64, ptr %slot_1
  %t8003 = add i64 0, 0
  %t8004 = icmp eq i64 %t8002, %t8003
  %t8005 = zext i1 %t8004 to i64
  %t8006 = icmp ne i64 %t8005, 0
  br i1 %t8006, label %L1763, label %L1764
L1763:
  %t8007 = ptrtoint ptr @.str.711 to i64
  %t8008 = inttoptr i64 %t8007 to ptr
  call void @axiom_out_str(ptr %t8008)
  ret i64 0
L1764:
  br label %L1765
L1765:
  %t8009 = ptrtoint ptr @.str.712 to i64
  %t8010 = inttoptr i64 %t8009 to ptr
  call void @axiom_out_str(ptr %t8010)
  %t8011 = load i64, ptr %slot_1
  %t8012 = call i64 @s1_fn_emit_tmp(i64 %t8011)
  %t8013 = ptrtoint ptr @.str.713 to i64
  %t8014 = inttoptr i64 %t8013 to ptr
  call void @axiom_out_str(ptr %t8014)
  ret i64 0
}

define i64 @s1_fn_emit_block(i64 %arg_0) {
L1766:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8015 = load i64, ptr %slot_0
  %t8016 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8015)
  %t8017 = load i64, ptr %t8016
  store i64 %t8017, ptr %slot_1
  br label %L1767
L1767:
  %t8018 = load i64, ptr %slot_1
  %t8019 = add i64 0, 0
  %t8020 = icmp ne i64 %t8018, %t8019
  %t8021 = zext i1 %t8020 to i64
  %t8022 = icmp ne i64 %t8021, 0
  br i1 %t8022, label %L1768, label %L1769
L1768:
  %t8023 = load i64, ptr %slot_1
  %t8024 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t8023)
  %t8025 = load i64, ptr %t8024
  store i64 %t8025, ptr %slot_2
  %t8026 = load i64, ptr %slot_2
  %t8027 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t8026)
  %t8028 = load i64, ptr %t8027
  store i64 %t8028, ptr %slot_3
  %t8029 = load i64, ptr %slot_3
  %t8030 = add i64 0, 10
  %t8031 = icmp eq i64 %t8029, %t8030
  %t8032 = zext i1 %t8031 to i64
  %t8033 = icmp ne i64 %t8032, 0
  br i1 %t8033, label %L1771, label %L1770
L1770:
  %t8034 = load i64, ptr %slot_3
  %t8035 = add i64 0, 11
  %t8036 = icmp eq i64 %t8034, %t8035
  %t8037 = zext i1 %t8036 to i64
  br label %L1771
L1771:
  %t8038 = phi i64 [ %t8032, %L1768 ], [ %t8037, %L1770 ]
  %t8039 = icmp ne i64 %t8038, 0
  br i1 %t8039, label %L1772, label %L1773
L1772:
  %t8040 = load i64, ptr %slot_2
  %t8041 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t8040)
  %t8042 = load i64, ptr %t8041
  %t8043 = load i64, ptr %slot_2
  %t8044 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8043)
  %t8045 = load i64, ptr %t8044
  %t8046 = call i64 @s1_fn_emit_expr(i64 %t8045)
  %t8047 = call i64 @s1_fn_emit_store_slot(i64 %t8042, i64 %t8046)
  br label %L1774
L1773:
  %t8048 = load i64, ptr %slot_3
  %t8049 = add i64 0, 12
  %t8050 = icmp eq i64 %t8048, %t8049
  %t8051 = zext i1 %t8050 to i64
  %t8052 = icmp ne i64 %t8051, 0
  br i1 %t8052, label %L1775, label %L1776
L1775:
  %t8053 = load i64, ptr %slot_2
  %t8054 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8053)
  %t8055 = load i64, ptr %t8054
  %t8056 = call i64 @s1_fn_emit_ret(i64 %t8055)
  %t8057 = add i64 0, 1
  ret i64 %t8057
L1776:
  %t8058 = load i64, ptr %slot_3
  %t8059 = add i64 0, 13
  %t8060 = icmp eq i64 %t8058, %t8059
  %t8061 = zext i1 %t8060 to i64
  %t8062 = icmp ne i64 %t8061, 0
  br i1 %t8062, label %L1778, label %L1779
L1778:
  %t8063 = load i64, ptr %slot_2
  %t8064 = call i64 @s1_fn_emit_if(i64 %t8063)
  %t8065 = icmp ne i64 %t8064, 0
  br i1 %t8065, label %L1781, label %L1782
L1781:
  %t8066 = add i64 0, 1
  ret i64 %t8066
L1782:
  br label %L1783
L1783:
  br label %L1780
L1779:
  %t8067 = load i64, ptr %slot_3
  %t8068 = add i64 0, 14
  %t8069 = icmp eq i64 %t8067, %t8068
  %t8070 = zext i1 %t8069 to i64
  %t8071 = icmp ne i64 %t8070, 0
  br i1 %t8071, label %L1784, label %L1785
L1784:
  %t8072 = call i64 @s1_fn_new_label()
  store i64 %t8072, ptr %slot_4
  %t8073 = call i64 @s1_fn_new_label()
  store i64 %t8073, ptr %slot_5
  %t8074 = call i64 @s1_fn_new_label()
  store i64 %t8074, ptr %slot_6
  %t8075 = load i64, ptr %slot_4
  %t8076 = call i64 @s1_fn_emit_br(i64 %t8075)
  %t8077 = load i64, ptr %slot_4
  %t8078 = call i64 @s1_fn_emit_label(i64 %t8077)
  %t8079 = load i64, ptr %slot_2
  %t8080 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8079)
  %t8081 = load i64, ptr %t8080
  %t8082 = call i64 @s1_fn_emit_expr(i64 %t8081)
  %t8083 = load i64, ptr %slot_5
  %t8084 = load i64, ptr %slot_6
  %t8085 = call i64 @s1_fn_emit_br_if(i64 %t8082, i64 %t8083, i64 %t8084)
  %t8086 = load i64, ptr %slot_5
  %t8087 = call i64 @s1_fn_emit_label(i64 %t8086)
  %t8088 = load i64, ptr %slot_2
  %t8089 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8088)
  %t8090 = load i64, ptr %t8089
  %t8091 = call i64 @s1_fn_emit_block(i64 %t8090)
  %t8092 = xor i64 %t8091, 1
  %t8093 = icmp ne i64 %t8092, 0
  br i1 %t8093, label %L1787, label %L1788
L1787:
  %t8094 = load i64, ptr %slot_4
  %t8095 = call i64 @s1_fn_emit_br(i64 %t8094)
  br label %L1789
L1788:
  br label %L1789
L1789:
  %t8096 = load i64, ptr %slot_6
  %t8097 = call i64 @s1_fn_emit_label(i64 %t8096)
  br label %L1786
L1785:
  %t8098 = load i64, ptr %slot_3
  %t8099 = add i64 0, 15
  %t8100 = icmp eq i64 %t8098, %t8099
  %t8101 = zext i1 %t8100 to i64
  %t8102 = icmp ne i64 %t8101, 0
  br i1 %t8102, label %L1790, label %L1791
L1790:
  %t8103 = load i64, ptr %slot_2
  %t8104 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8103)
  %t8105 = load i64, ptr %t8104
  %t8106 = call i64 @s1_fn_emit_expr(i64 %t8105)
  store i64 %t8106, ptr %slot_7
  br label %L1792
L1791:
  %t8107 = load i64, ptr %slot_3
  %t8108 = add i64 0, 16
  %t8109 = icmp eq i64 %t8107, %t8108
  %t8110 = zext i1 %t8109 to i64
  %t8111 = icmp ne i64 %t8110, 0
  br i1 %t8111, label %L1793, label %L1794
L1793:
  %t8112 = load i64, ptr %slot_2
  %t8113 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8112)
  %t8114 = load i64, ptr %t8113
  %t8115 = call i64 @s1_fn_emit_expr(i64 %t8114)
  store i64 %t8115, ptr %slot_8
  %t8116 = load i64, ptr %slot_2
  %t8117 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8116)
  %t8118 = load i64, ptr %t8117
  %t8119 = call i64 @s1_fn_emit_expr(i64 %t8118)
  store i64 %t8119, ptr %slot_9
  %t8120 = load i64, ptr %slot_2
  %t8121 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t8120)
  %t8122 = load i64, ptr %t8121
  %t8123 = load i64, ptr %slot_2
  %t8124 = call ptr @ax.cell(ptr @tbl.AstNodes.col7, ptr @tbl.AstNodes.len, i64 %t8123)
  %t8125 = load i64, ptr %t8124
  %t8126 = load i64, ptr %slot_8
  %t8127 = call i64 @s1_fn_emit_cell(i64 %t8122, i64 %t8125, i64 %t8126)
  store i64 %t8127, ptr %slot_10
  %t8128 = load i64, ptr %slot_2
  %t8129 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8128)
  %t8130 = load i64, ptr %t8129
  %t8131 = add i64 0, 50
  %t8132 = icmp ne i64 %t8130, %t8131
  %t8133 = zext i1 %t8132 to i64
  %t8134 = icmp ne i64 %t8133, 0
  br i1 %t8134, label %L1796, label %L1797
L1796:
  %t8135 = ptrtoint ptr @.str.714 to i64
  %t8136 = load i64, ptr %slot_10
  %t8137 = ptrtoint ptr @.str.715 to i64
  %t8138 = call i64 @s1_fn_emit_cast(i64 %t8135, i64 %t8136, i64 %t8137)
  store i64 %t8138, ptr %slot_11
  %t8139 = load i64, ptr %slot_2
  %t8140 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8139)
  %t8141 = load i64, ptr %t8140
  %t8142 = add i64 0, 11
  %t8143 = call i64 @ax.sub(i64 %t8141, i64 %t8142)
  %t8144 = load i64, ptr %slot_11
  %t8145 = load i64, ptr %slot_9
  %t8146 = call i64 @s1_fn_emit_arith(i64 %t8143, i64 %t8144, i64 %t8145)
  store i64 %t8146, ptr %slot_9
  br label %L1798
L1797:
  br label %L1798
L1798:
  %t8147 = ptrtoint ptr @.str.716 to i64
  %t8148 = inttoptr i64 %t8147 to ptr
  call void @axiom_out_str(ptr %t8148)
  %t8149 = load i64, ptr %slot_9
  %t8150 = call i64 @s1_fn_emit_tmp(i64 %t8149)
  %t8151 = ptrtoint ptr @.str.717 to i64
  %t8152 = inttoptr i64 %t8151 to ptr
  call void @axiom_out_str(ptr %t8152)
  %t8153 = load i64, ptr %slot_10
  %t8154 = call i64 @s1_fn_emit_tmp(i64 %t8153)
  %t8155 = ptrtoint ptr @.str.718 to i64
  %t8156 = inttoptr i64 %t8155 to ptr
  call void @axiom_out_str(ptr %t8156)
  br label %L1795
L1794:
  %t8157 = load i64, ptr %slot_3
  %t8158 = add i64 0, 17
  %t8159 = icmp eq i64 %t8157, %t8158
  %t8160 = zext i1 %t8159 to i64
  %t8161 = icmp ne i64 %t8160, 0
  br i1 %t8161, label %L1799, label %L1800
L1799:
  %t8162 = ptrtoint ptr @.str.719 to i64
  %t8163 = inttoptr i64 %t8162 to ptr
  call void @axiom_out_str(ptr %t8163)
  %t8164 = load i64, ptr %slot_2
  %t8165 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8164)
  %t8166 = load i64, ptr %t8165
  %t8167 = call i64 @s1_fn_emit_block(i64 %t8166)
  store i64 %t8167, ptr %slot_12
  %t8168 = ptrtoint ptr @.str.720 to i64
  %t8169 = inttoptr i64 %t8168 to ptr
  call void @axiom_out_str(ptr %t8169)
  br label %L1801
L1800:
  %t8170 = load i64, ptr %slot_2
  %t8171 = call i64 @s1_fn_refuse_node(i64 %t8170)
  br label %L1801
L1801:
  br label %L1795
L1795:
  br label %L1792
L1792:
  br label %L1786
L1786:
  br label %L1780
L1780:
  br label %L1777
L1777:
  br label %L1774
L1774:
  %t8172 = load i64, ptr %slot_1
  %t8173 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t8172)
  %t8174 = load i64, ptr %t8173
  store i64 %t8174, ptr %slot_1
  br label %L1767
L1769:
  %t8175 = load i64, ptr %slot_0
  %t8176 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8175)
  %t8177 = load i64, ptr %t8176
  %t8178 = add i64 0, 0
  %t8179 = icmp ne i64 %t8177, %t8178
  %t8180 = zext i1 %t8179 to i64
  %t8181 = icmp ne i64 %t8180, 0
  br i1 %t8181, label %L1802, label %L1803
L1802:
  %t8182 = load i64, ptr %slot_0
  %t8183 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8182)
  %t8184 = load i64, ptr %t8183
  %t8185 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t8184)
  %t8186 = load i64, ptr %t8185
  %t8187 = add i64 0, 1
  %t8188 = icmp eq i64 %t8186, %t8187
  %t8189 = zext i1 %t8188 to i64
  br label %L1803
L1803:
  %t8190 = phi i64 [ %t8180, %L1769 ], [ %t8189, %L1802 ]
  %t8191 = icmp ne i64 %t8190, 0
  br i1 %t8191, label %L1804, label %L1805
L1804:
  %t8192 = load i64, ptr %slot_0
  %t8193 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8192)
  %t8194 = load i64, ptr %t8193
  %t8195 = call i64 @s1_fn_emit_expr(i64 %t8194)
  store i64 %t8195, ptr %slot_13
  br label %L1806
L1805:
  br label %L1806
L1806:
  %t8196 = add i64 0, 0
  ret i64 %t8196
}

define i64 @s1_fn_emit_llvm_fn(i64 %arg_0) {
L1807:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8197 = load i64, ptr %slot_0
  %t8198 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t8197)
  %t8199 = load i64, ptr %t8198
  store i64 %t8199, ptr %slot_1
  %t8200 = ptrtoint ptr @.str.721 to i64
  %t8201 = inttoptr i64 %t8200 to ptr
  call void @axiom_out_str(ptr %t8201)
  %t8202 = load i64, ptr %slot_0
  %t8203 = call i64 @s1_fn_emit_fn_name(i64 %t8202)
  %t8204 = ptrtoint ptr @.str.722 to i64
  %t8205 = inttoptr i64 %t8204 to ptr
  call void @axiom_out_str(ptr %t8205)
  %t8206 = add i64 0, 0
  store i64 %t8206, ptr %slot_2
  br label %L1808
L1808:
  %t8207 = load i64, ptr %slot_2
  %t8208 = load i64, ptr %slot_1
  %t8209 = icmp ult i64 %t8207, %t8208
  %t8210 = zext i1 %t8209 to i64
  %t8211 = icmp ne i64 %t8210, 0
  br i1 %t8211, label %L1809, label %L1810
L1809:
  %t8212 = load i64, ptr %slot_2
  %t8213 = add i64 0, 0
  %t8214 = icmp ugt i64 %t8212, %t8213
  %t8215 = zext i1 %t8214 to i64
  %t8216 = icmp ne i64 %t8215, 0
  br i1 %t8216, label %L1811, label %L1812
L1811:
  %t8217 = ptrtoint ptr @.str.723 to i64
  %t8218 = inttoptr i64 %t8217 to ptr
  call void @axiom_out_str(ptr %t8218)
  br label %L1813
L1812:
  br label %L1813
L1813:
  %t8219 = ptrtoint ptr @.str.724 to i64
  %t8220 = inttoptr i64 %t8219 to ptr
  call void @axiom_out_str(ptr %t8220)
  %t8221 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t8221)
  %t8222 = load i64, ptr %slot_2
  %t8223 = add i64 0, 1
  %t8224 = call i64 @ax.add(i64 %t8222, i64 %t8223)
  store i64 %t8224, ptr %slot_2
  br label %L1808
L1810:
  %t8225 = ptrtoint ptr @.str.725 to i64
  %t8226 = inttoptr i64 %t8225 to ptr
  call void @axiom_out_str(ptr %t8226)
  %t8227 = call i64 @s1_fn_new_label()
  %t8228 = call i64 @s1_fn_emit_label(i64 %t8227)
  %t8229 = add i64 0, 0
  store i64 %t8229, ptr %slot_2
  br label %L1814
L1814:
  %t8230 = load i64, ptr %slot_2
  %t8231 = load i64, ptr %slot_0
  %t8232 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t8231)
  %t8233 = load i64, ptr %t8232
  %t8234 = icmp ult i64 %t8230, %t8233
  %t8235 = zext i1 %t8234 to i64
  %t8236 = icmp ne i64 %t8235, 0
  br i1 %t8236, label %L1815, label %L1816
L1815:
  %t8237 = ptrtoint ptr @.str.726 to i64
  %t8238 = inttoptr i64 %t8237 to ptr
  call void @axiom_out_str(ptr %t8238)
  %t8239 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t8239)
  %t8240 = ptrtoint ptr @.str.727 to i64
  %t8241 = inttoptr i64 %t8240 to ptr
  call void @axiom_out_str(ptr %t8241)
  %t8242 = load i64, ptr %slot_2
  %t8243 = add i64 0, 1
  %t8244 = call i64 @ax.add(i64 %t8242, i64 %t8243)
  store i64 %t8244, ptr %slot_2
  br label %L1814
L1816:
  %t8245 = add i64 0, 0
  store i64 %t8245, ptr %slot_2
  br label %L1817
L1817:
  %t8246 = load i64, ptr %slot_2
  %t8247 = load i64, ptr %slot_1
  %t8248 = icmp ult i64 %t8246, %t8247
  %t8249 = zext i1 %t8248 to i64
  %t8250 = icmp ne i64 %t8249, 0
  br i1 %t8250, label %L1818, label %L1819
L1818:
  %t8251 = ptrtoint ptr @.str.728 to i64
  %t8252 = inttoptr i64 %t8251 to ptr
  call void @axiom_out_str(ptr %t8252)
  %t8253 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t8253)
  %t8254 = ptrtoint ptr @.str.729 to i64
  %t8255 = inttoptr i64 %t8254 to ptr
  call void @axiom_out_str(ptr %t8255)
  %t8256 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t8256)
  %t8257 = ptrtoint ptr @.str.730 to i64
  %t8258 = inttoptr i64 %t8257 to ptr
  call void @axiom_out_str(ptr %t8258)
  %t8259 = load i64, ptr %slot_2
  %t8260 = add i64 0, 1
  %t8261 = call i64 @ax.add(i64 %t8259, i64 %t8260)
  store i64 %t8261, ptr %slot_2
  br label %L1817
L1819:
  %t8262 = load i64, ptr %slot_0
  %t8263 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t8262)
  %t8264 = load i64, ptr %t8263
  store i64 %t8264, ptr %slot_3
  br label %L1820
L1820:
  %t8265 = load i64, ptr %slot_3
  %t8266 = add i64 0, 0
  %t8267 = icmp ne i64 %t8265, %t8266
  %t8268 = zext i1 %t8267 to i64
  %t8269 = icmp ne i64 %t8268, 0
  br i1 %t8269, label %L1821, label %L1822
L1821:
  %t8270 = call i64 @s1_fn_new_label()
  store i64 %t8270, ptr %slot_4
  %t8271 = call i64 @s1_fn_new_label()
  store i64 %t8271, ptr %slot_5
  %t8272 = load i64, ptr %slot_3
  %t8273 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t8272)
  %t8274 = load i64, ptr %t8273
  %t8275 = call i64 @s1_fn_emit_expr(i64 %t8274)
  %t8276 = load i64, ptr %slot_4
  %t8277 = load i64, ptr %slot_5
  %t8278 = call i64 @s1_fn_emit_br_if(i64 %t8275, i64 %t8276, i64 %t8277)
  %t8279 = load i64, ptr %slot_5
  %t8280 = call i64 @s1_fn_emit_label(i64 %t8279)
  %t8281 = ptrtoint ptr @.str.731 to i64
  %t8282 = inttoptr i64 %t8281 to ptr
  call void @axiom_out_str(ptr %t8282)
  %t8283 = load i64, ptr %slot_4
  %t8284 = call i64 @s1_fn_emit_label(i64 %t8283)
  %t8285 = load i64, ptr %slot_3
  %t8286 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t8285)
  %t8287 = load i64, ptr %t8286
  store i64 %t8287, ptr %slot_3
  br label %L1820
L1822:
  %t8288 = load i64, ptr %slot_0
  %t8289 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t8288)
  %t8290 = load i64, ptr %t8289
  store i64 %t8290, ptr %slot_6
  %t8291 = load i64, ptr %slot_6
  %t8292 = call i64 @s1_fn_emit_block(i64 %t8291)
  %t8293 = xor i64 %t8292, 1
  %t8294 = icmp ne i64 %t8293, 0
  br i1 %t8294, label %L1823, label %L1824
L1823:
  %t8295 = load i64, ptr %slot_0
  %t8296 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t8295)
  %t8297 = load i64, ptr %t8296
  %t8298 = add i64 0, 1
  %t8299 = icmp eq i64 %t8297, %t8298
  %t8300 = zext i1 %t8299 to i64
  %t8301 = icmp ne i64 %t8300, 0
  br i1 %t8301, label %L1826, label %L1827
L1826:
  %t8302 = ptrtoint ptr @.str.732 to i64
  %t8303 = inttoptr i64 %t8302 to ptr
  call void @axiom_out_str(ptr %t8303)
  br label %L1828
L1827:
  %t8304 = load i64, ptr %slot_6
  %t8305 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8304)
  %t8306 = load i64, ptr %t8305
  %t8307 = call i64 @s1_fn_emit_ret(i64 %t8306)
  br label %L1828
L1828:
  br label %L1825
L1824:
  br label %L1825
L1825:
  %t8308 = ptrtoint ptr @.str.733 to i64
  %t8309 = inttoptr i64 %t8308 to ptr
  call void @axiom_out_str(ptr %t8309)
  ret i64 0
}

define i64 @s1_fn_emit_checked(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1829:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t8310 = ptrtoint ptr @.str.734 to i64
  %t8311 = inttoptr i64 %t8310 to ptr
  call void @axiom_out_str(ptr %t8311)
  %t8312 = load i64, ptr %slot_1
  %t8313 = inttoptr i64 %t8312 to ptr
  call void @axiom_out_str(ptr %t8313)
  %t8314 = ptrtoint ptr @.str.735 to i64
  %t8315 = inttoptr i64 %t8314 to ptr
  call void @axiom_out_str(ptr %t8315)
  %t8316 = load i64, ptr %slot_0
  %t8317 = inttoptr i64 %t8316 to ptr
  call void @axiom_out_str(ptr %t8317)
  %t8318 = ptrtoint ptr @.str.736 to i64
  %t8319 = inttoptr i64 %t8318 to ptr
  call void @axiom_out_str(ptr %t8319)
  %t8320 = load i64, ptr %slot_1
  %t8321 = inttoptr i64 %t8320 to ptr
  call void @axiom_out_str(ptr %t8321)
  %t8322 = ptrtoint ptr @.str.737 to i64
  %t8323 = inttoptr i64 %t8322 to ptr
  call void @axiom_out_str(ptr %t8323)
  %t8324 = load i64, ptr %slot_2
  call void @axiom_out_u64(i64 %t8324)
  %t8325 = ptrtoint ptr @.str.738 to i64
  %t8326 = inttoptr i64 %t8325 to ptr
  call void @axiom_out_str(ptr %t8326)
  ret i64 0
}

define i64 @s1_fn_emit_division(i64 %arg_0, i64 %arg_1) {
L1830:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t8327 = ptrtoint ptr @.str.739 to i64
  %t8328 = inttoptr i64 %t8327 to ptr
  call void @axiom_out_str(ptr %t8328)
  %t8329 = load i64, ptr %slot_0
  %t8330 = inttoptr i64 %t8329 to ptr
  call void @axiom_out_str(ptr %t8330)
  %t8331 = ptrtoint ptr @.str.740 to i64
  %t8332 = inttoptr i64 %t8331 to ptr
  call void @axiom_out_str(ptr %t8332)
  %t8333 = load i64, ptr %slot_1
  %t8334 = inttoptr i64 %t8333 to ptr
  call void @axiom_out_str(ptr %t8334)
  %t8335 = ptrtoint ptr @.str.741 to i64
  %t8336 = inttoptr i64 %t8335 to ptr
  call void @axiom_out_str(ptr %t8336)
  ret i64 0
}

define i64 @s1_fn_emit_llvm_prelude() {
L1831:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %t8337 = ptrtoint ptr @.str.742 to i64
  %t8338 = inttoptr i64 %t8337 to ptr
  call void @axiom_out_str(ptr %t8338)
  %t8339 = add i64 0, 0
  store i64 %t8339, ptr %slot_0
  br label %L1832
L1832:
  %t8340 = load i64, ptr %slot_0
  %t8341 = load i64, ptr @tbl.Methods.len
  %t8342 = icmp ult i64 %t8340, %t8341
  %t8343 = zext i1 %t8342 to i64
  %t8344 = icmp ne i64 %t8343, 0
  br i1 %t8344, label %L1833, label %L1834
L1833:
  %t8345 = ptrtoint ptr @.str.743 to i64
  %t8346 = inttoptr i64 %t8345 to ptr
  call void @axiom_out_str(ptr %t8346)
  %t8347 = load i64, ptr %slot_0
  %t8348 = call ptr @ax.cell(ptr @tbl.Methods.col3, ptr @tbl.Methods.len, i64 %t8347)
  %t8349 = load i64, ptr %t8348
  %t8350 = call i64 @s1_fn_llvm_type(i64 %t8349)
  %t8351 = inttoptr i64 %t8350 to ptr
  call void @axiom_out_str(ptr %t8351)
  %t8352 = ptrtoint ptr @.str.744 to i64
  %t8353 = inttoptr i64 %t8352 to ptr
  call void @axiom_out_str(ptr %t8353)
  %t8354 = load i64, ptr %slot_0
  %t8355 = call ptr @ax.cell(ptr @tbl.Methods.col6, ptr @tbl.Methods.len, i64 %t8354)
  %t8356 = load i64, ptr %t8355
  %t8357 = inttoptr i64 %t8356 to ptr
  call void @axiom_out_str(ptr %t8357)
  %t8358 = ptrtoint ptr @.str.745 to i64
  %t8359 = inttoptr i64 %t8358 to ptr
  call void @axiom_out_str(ptr %t8359)
  %t8360 = load i64, ptr %slot_0
  %t8361 = call ptr @ax.cell(ptr @tbl.Methods.col2, ptr @tbl.Methods.len, i64 %t8360)
  %t8362 = load i64, ptr %t8361
  store i64 %t8362, ptr %slot_1
  %t8363 = load i64, ptr %slot_0
  %t8364 = call ptr @ax.cell(ptr @tbl.Methods.col5, ptr @tbl.Methods.len, i64 %t8363)
  %t8365 = load i64, ptr %t8364
  %t8366 = add i64 0, 0
  %t8367 = icmp ugt i64 %t8365, %t8366
  %t8368 = zext i1 %t8367 to i64
  %t8369 = icmp ne i64 %t8368, 0
  br i1 %t8369, label %L1835, label %L1836
L1835:
  %t8370 = ptrtoint ptr @.str.746 to i64
  %t8371 = inttoptr i64 %t8370 to ptr
  call void @axiom_out_str(ptr %t8371)
  br label %L1837
L1836:
  br label %L1837
L1837:
  %t8372 = add i64 0, 0
  store i64 %t8372, ptr %slot_2
  br label %L1838
L1838:
  %t8373 = load i64, ptr %slot_2
  %t8374 = load i64, ptr %slot_1
  %t8375 = inttoptr i64 %t8374 to ptr
  %t8376 = call i64 @axiom_str_len(ptr %t8375)
  %t8377 = icmp ult i64 %t8373, %t8376
  %t8378 = zext i1 %t8377 to i64
  %t8379 = icmp ne i64 %t8378, 0
  br i1 %t8379, label %L1839, label %L1840
L1839:
  %t8380 = load i64, ptr %slot_2
  %t8381 = add i64 0, 0
  %t8382 = icmp ugt i64 %t8380, %t8381
  %t8383 = zext i1 %t8382 to i64
  %t8384 = icmp ne i64 %t8383, 0
  br i1 %t8384, label %L1842, label %L1841
L1841:
  %t8385 = load i64, ptr %slot_0
  %t8386 = call ptr @ax.cell(ptr @tbl.Methods.col5, ptr @tbl.Methods.len, i64 %t8385)
  %t8387 = load i64, ptr %t8386
  %t8388 = add i64 0, 0
  %t8389 = icmp ugt i64 %t8387, %t8388
  %t8390 = zext i1 %t8389 to i64
  br label %L1842
L1842:
  %t8391 = phi i64 [ %t8383, %L1839 ], [ %t8390, %L1841 ]
  %t8392 = icmp ne i64 %t8391, 0
  br i1 %t8392, label %L1843, label %L1844
L1843:
  %t8393 = ptrtoint ptr @.str.747 to i64
  %t8394 = inttoptr i64 %t8393 to ptr
  call void @axiom_out_str(ptr %t8394)
  br label %L1845
L1844:
  br label %L1845
L1845:
  %t8395 = load i64, ptr %slot_1
  %t8396 = load i64, ptr %slot_2
  %t8397 = inttoptr i64 %t8395 to ptr
  %t8398 = call i64 @axiom_str_byte_at(ptr %t8397, i64 %t8396)
  %t8399 = add i64 0, 115
  %t8400 = icmp eq i64 %t8398, %t8399
  %t8401 = zext i1 %t8400 to i64
  %t8402 = icmp ne i64 %t8401, 0
  br i1 %t8402, label %L1846, label %L1847
L1846:
  %t8403 = ptrtoint ptr @.str.748 to i64
  %t8404 = inttoptr i64 %t8403 to ptr
  call void @axiom_out_str(ptr %t8404)
  br label %L1848
L1847:
  %t8405 = ptrtoint ptr @.str.749 to i64
  %t8406 = inttoptr i64 %t8405 to ptr
  call void @axiom_out_str(ptr %t8406)
  br label %L1848
L1848:
  %t8407 = load i64, ptr %slot_2
  %t8408 = add i64 0, 1
  %t8409 = call i64 @ax.add(i64 %t8407, i64 %t8408)
  store i64 %t8409, ptr %slot_2
  br label %L1838
L1840:
  %t8410 = ptrtoint ptr @.str.750 to i64
  %t8411 = inttoptr i64 %t8410 to ptr
  call void @axiom_out_str(ptr %t8411)
  %t8412 = load i64, ptr %slot_0
  %t8413 = add i64 0, 1
  %t8414 = call i64 @ax.add(i64 %t8412, i64 %t8413)
  store i64 %t8414, ptr %slot_0
  br label %L1832
L1834:
  %t8415 = ptrtoint ptr @.str.751 to i64
  %t8416 = inttoptr i64 %t8415 to ptr
  call void @axiom_out_str(ptr %t8416)
  %t8417 = ptrtoint ptr @.str.752 to i64
  %t8418 = inttoptr i64 %t8417 to ptr
  call void @axiom_out_str(ptr %t8418)
  %t8419 = ptrtoint ptr @.str.753 to i64
  %t8420 = inttoptr i64 %t8419 to ptr
  call void @axiom_out_str(ptr %t8420)
  %t8421 = ptrtoint ptr @.str.754 to i64
  %t8422 = inttoptr i64 %t8421 to ptr
  call void @axiom_out_str(ptr %t8422)
  %t8423 = ptrtoint ptr @.str.755 to i64
  %t8424 = inttoptr i64 %t8423 to ptr
  call void @axiom_out_str(ptr %t8424)
  %t8425 = ptrtoint ptr @.str.756 to i64
  %t8426 = inttoptr i64 %t8425 to ptr
  call void @axiom_out_str(ptr %t8426)
  %t8427 = ptrtoint ptr @.str.757 to i64
  %t8428 = inttoptr i64 %t8427 to ptr
  call void @axiom_out_str(ptr %t8428)
  %t8429 = ptrtoint ptr @.str.758 to i64
  %t8430 = inttoptr i64 %t8429 to ptr
  call void @axiom_out_str(ptr %t8430)
  %t8431 = ptrtoint ptr @.str.759 to i64
  %t8432 = inttoptr i64 %t8431 to ptr
  call void @axiom_out_str(ptr %t8432)
  %t8433 = ptrtoint ptr @.str.760 to i64
  %t8434 = inttoptr i64 %t8433 to ptr
  call void @axiom_out_str(ptr %t8434)
  %t8435 = ptrtoint ptr @.str.761 to i64
  %t8436 = inttoptr i64 %t8435 to ptr
  call void @axiom_out_str(ptr %t8436)
  %t8437 = ptrtoint ptr @.str.762 to i64
  %t8438 = inttoptr i64 %t8437 to ptr
  call void @axiom_out_str(ptr %t8438)
  %t8439 = ptrtoint ptr @.str.763 to i64
  %t8440 = inttoptr i64 %t8439 to ptr
  call void @axiom_out_str(ptr %t8440)
  %t8441 = ptrtoint ptr @.str.764 to i64
  %t8442 = ptrtoint ptr @.str.765 to i64
  %t8443 = add i64 0, 1
  %t8444 = call i64 @s1_fn_emit_checked(i64 %t8441, i64 %t8442, i64 %t8443)
  %t8445 = ptrtoint ptr @.str.766 to i64
  %t8446 = ptrtoint ptr @.str.767 to i64
  %t8447 = add i64 0, 2
  %t8448 = call i64 @s1_fn_emit_checked(i64 %t8445, i64 %t8446, i64 %t8447)
  %t8449 = ptrtoint ptr @.str.768 to i64
  %t8450 = ptrtoint ptr @.str.769 to i64
  %t8451 = add i64 0, 1
  %t8452 = call i64 @s1_fn_emit_checked(i64 %t8449, i64 %t8450, i64 %t8451)
  %t8453 = ptrtoint ptr @.str.770 to i64
  %t8454 = ptrtoint ptr @.str.771 to i64
  %t8455 = call i64 @s1_fn_emit_division(i64 %t8453, i64 %t8454)
  %t8456 = ptrtoint ptr @.str.772 to i64
  %t8457 = ptrtoint ptr @.str.773 to i64
  %t8458 = call i64 @s1_fn_emit_division(i64 %t8456, i64 %t8457)
  %t8459 = ptrtoint ptr @.str.774 to i64
  %t8460 = inttoptr i64 %t8459 to ptr
  call void @axiom_out_str(ptr %t8460)
  ret i64 0
}

define i64 @s1_fn_emit_llvm_module() {
L1849:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %t8461 = call i64 @s1_fn_find_main()
  store i64 %t8461, ptr %slot_0
  call void @axiom_out_reset()
  store i64 0, ptr @tbl.CallTmps.len
  store i64 0, ptr @tbl.StrPool.len
  %t8462 = add i64 0, 0
  %t8463 = add i64 0, 0
  %t8464 = call i64 @tbl.CallTmps.insert(i64 %t8462, i64 %t8463)
  store i64 %t8464, ptr %slot_1
  %t8465 = call i64 @s1_fn_emit_llvm_prelude()
  %t8466 = add i64 0, 0
  store i64 %t8466, ptr %slot_2
  br label %L1850
L1850:
  %t8467 = load i64, ptr %slot_2
  %t8468 = load i64, ptr @tbl.Tables.len
  %t8469 = icmp ult i64 %t8467, %t8468
  %t8470 = zext i1 %t8469 to i64
  %t8471 = icmp ne i64 %t8470, 0
  br i1 %t8471, label %L1851, label %L1852
L1851:
  %t8472 = load i64, ptr %slot_2
  %t8473 = call i64 @s1_fn_emit_table(i64 %t8472)
  %t8474 = load i64, ptr %slot_2
  %t8475 = add i64 0, 1
  %t8476 = call i64 @ax.add(i64 %t8474, i64 %t8475)
  store i64 %t8476, ptr %slot_2
  br label %L1850
L1852:
  %t8477 = add i64 0, 0
  store i64 %t8477, ptr %slot_2
  br label %L1853
L1853:
  %t8478 = load i64, ptr %slot_2
  %t8479 = load i64, ptr @tbl.Fns.len
  %t8480 = icmp ult i64 %t8478, %t8479
  %t8481 = zext i1 %t8480 to i64
  %t8482 = icmp ne i64 %t8481, 0
  br i1 %t8482, label %L1854, label %L1855
L1854:
  %t8483 = load i64, ptr %slot_2
  %t8484 = call i64 @s1_fn_emit_llvm_fn(i64 %t8483)
  %t8485 = load i64, ptr %slot_2
  %t8486 = add i64 0, 1
  %t8487 = call i64 @ax.add(i64 %t8485, i64 %t8486)
  store i64 %t8487, ptr %slot_2
  br label %L1853
L1855:
  %t8488 = ptrtoint ptr @.str.775 to i64
  %t8489 = inttoptr i64 %t8488 to ptr
  call void @axiom_out_str(ptr %t8489)
  %t8490 = load i64, ptr %slot_0
  %t8491 = call i64 @s1_fn_emit_fn_name(i64 %t8490)
  %t8492 = ptrtoint ptr @.str.776 to i64
  %t8493 = inttoptr i64 %t8492 to ptr
  call void @axiom_out_str(ptr %t8493)
  %t8494 = add i64 0, 0
  store i64 %t8494, ptr %slot_2
  br label %L1856
L1856:
  %t8495 = load i64, ptr %slot_2
  %t8496 = load i64, ptr @tbl.StrPool.len
  %t8497 = icmp ult i64 %t8495, %t8496
  %t8498 = zext i1 %t8497 to i64
  %t8499 = icmp ne i64 %t8498, 0
  br i1 %t8499, label %L1857, label %L1858
L1857:
  %t8500 = load i64, ptr %slot_2
  %t8501 = load i64, ptr %slot_2
  %t8502 = call ptr @ax.cell(ptr @tbl.StrPool.col0, ptr @tbl.StrPool.len, i64 %t8501)
  %t8503 = load i64, ptr %t8502
  %t8504 = call i64 @s1_fn_emit_str_const(i64 %t8500, i64 %t8503)
  %t8505 = load i64, ptr %slot_2
  %t8506 = add i64 0, 1
  %t8507 = call i64 @ax.add(i64 %t8505, i64 %t8506)
  store i64 %t8507, ptr %slot_2
  br label %L1856
L1858:
  %t8508 = call i64 @axiom_out_len()
  ret i64 %t8508
}

define i64 @s1_fn_put(i64 %arg_0) {
L1859:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8509 = load i64, ptr %slot_0
  %t8510 = add i64 0, 256
  %t8511 = call i64 @ax.rem(i64 %t8509, i64 %t8510)
  %t8512 = call i64 @tbl.CodeBytes.insert(i64 %t8511)
  store i64 %t8512, ptr %slot_1
  ret i64 0
}

define i64 @s1_fn_put2(i64 %arg_0, i64 %arg_1) {
L1860:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t8513 = load i64, ptr %slot_0
  %t8514 = call i64 @s1_fn_put(i64 %t8513)
  %t8515 = load i64, ptr %slot_1
  %t8516 = call i64 @s1_fn_put(i64 %t8515)
  ret i64 0
}

define i64 @s1_fn_put3(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L1861:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t8517 = load i64, ptr %slot_0
  %t8518 = call i64 @s1_fn_put(i64 %t8517)
  %t8519 = load i64, ptr %slot_1
  %t8520 = call i64 @s1_fn_put(i64 %t8519)
  %t8521 = load i64, ptr %slot_2
  %t8522 = call i64 @s1_fn_put(i64 %t8521)
  ret i64 0
}

define i64 @s1_fn_put_uleb(i64 %arg_0) {
L1862:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8523 = load i64, ptr %slot_0
  store i64 %t8523, ptr %slot_1
  br label %L1863
L1863:
  %t8524 = load i64, ptr %slot_1
  %t8525 = add i64 0, 128
  %t8526 = icmp uge i64 %t8524, %t8525
  %t8527 = zext i1 %t8526 to i64
  %t8528 = icmp ne i64 %t8527, 0
  br i1 %t8528, label %L1864, label %L1865
L1864:
  %t8529 = load i64, ptr %slot_1
  %t8530 = add i64 0, 128
  %t8531 = call i64 @ax.rem(i64 %t8529, i64 %t8530)
  %t8532 = add i64 0, 128
  %t8533 = call i64 @ax.add(i64 %t8531, i64 %t8532)
  %t8534 = call i64 @s1_fn_put(i64 %t8533)
  %t8535 = load i64, ptr %slot_1
  %t8536 = add i64 0, 128
  %t8537 = call i64 @ax.div(i64 %t8535, i64 %t8536)
  store i64 %t8537, ptr %slot_1
  br label %L1863
L1865:
  %t8538 = load i64, ptr %slot_1
  %t8539 = call i64 @s1_fn_put(i64 %t8538)
  ret i64 0
}

define i64 @s1_fn_uleb_len(i64 %arg_0) {
L1866:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8540 = add i64 0, 1
  store i64 %t8540, ptr %slot_1
  %t8541 = load i64, ptr %slot_0
  store i64 %t8541, ptr %slot_2
  br label %L1867
L1867:
  %t8542 = load i64, ptr %slot_2
  %t8543 = add i64 0, 128
  %t8544 = icmp uge i64 %t8542, %t8543
  %t8545 = zext i1 %t8544 to i64
  %t8546 = icmp ne i64 %t8545, 0
  br i1 %t8546, label %L1868, label %L1869
L1868:
  %t8547 = load i64, ptr %slot_2
  %t8548 = add i64 0, 128
  %t8549 = call i64 @ax.div(i64 %t8547, i64 %t8548)
  store i64 %t8549, ptr %slot_2
  %t8550 = load i64, ptr %slot_1
  %t8551 = add i64 0, 1
  %t8552 = call i64 @ax.add(i64 %t8550, i64 %t8551)
  store i64 %t8552, ptr %slot_1
  br label %L1867
L1869:
  %t8553 = load i64, ptr %slot_1
  ret i64 %t8553
}

define i64 @s1_fn_wasm_const(i64 %arg_0) {
L1870:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8554 = add i64 0, 66
  %t8555 = call i64 @s1_fn_put(i64 %t8554)
  %t8556 = load i64, ptr %slot_0
  store i64 %t8556, ptr %slot_1
  %t8557 = load i64, ptr %slot_0
  %t8558 = add i64 0, 9223372036854775808
  %t8559 = icmp uge i64 %t8557, %t8558
  %t8560 = zext i1 %t8559 to i64
  %t8561 = icmp ne i64 %t8560, 0
  br i1 %t8561, label %L1871, label %L1872
L1871:
  %t8562 = add i64 0, 0
  store i64 %t8562, ptr %slot_2
  br label %L1874
L1874:
  %t8563 = load i64, ptr %slot_2
  %t8564 = add i64 0, 9
  %t8565 = icmp ult i64 %t8563, %t8564
  %t8566 = zext i1 %t8565 to i64
  %t8567 = icmp ne i64 %t8566, 0
  br i1 %t8567, label %L1875, label %L1876
L1875:
  %t8568 = load i64, ptr %slot_1
  %t8569 = add i64 0, 128
  %t8570 = call i64 @ax.rem(i64 %t8568, i64 %t8569)
  %t8571 = add i64 0, 128
  %t8572 = call i64 @ax.add(i64 %t8570, i64 %t8571)
  %t8573 = call i64 @s1_fn_put(i64 %t8572)
  %t8574 = load i64, ptr %slot_1
  %t8575 = add i64 0, 128
  %t8576 = call i64 @ax.div(i64 %t8574, i64 %t8575)
  store i64 %t8576, ptr %slot_1
  %t8577 = load i64, ptr %slot_2
  %t8578 = add i64 0, 1
  %t8579 = call i64 @ax.add(i64 %t8577, i64 %t8578)
  store i64 %t8579, ptr %slot_2
  br label %L1874
L1876:
  %t8580 = add i64 0, 127
  %t8581 = call i64 @s1_fn_put(i64 %t8580)
  ret i64 0
L1872:
  br label %L1873
L1873:
  br label %L1877
L1877:
  %t8582 = load i64, ptr %slot_1
  %t8583 = add i64 0, 64
  %t8584 = icmp uge i64 %t8582, %t8583
  %t8585 = zext i1 %t8584 to i64
  %t8586 = icmp ne i64 %t8585, 0
  br i1 %t8586, label %L1878, label %L1879
L1878:
  %t8587 = load i64, ptr %slot_1
  %t8588 = add i64 0, 128
  %t8589 = call i64 @ax.rem(i64 %t8587, i64 %t8588)
  %t8590 = add i64 0, 128
  %t8591 = call i64 @ax.add(i64 %t8589, i64 %t8590)
  %t8592 = call i64 @s1_fn_put(i64 %t8591)
  %t8593 = load i64, ptr %slot_1
  %t8594 = add i64 0, 128
  %t8595 = call i64 @ax.div(i64 %t8593, i64 %t8594)
  store i64 %t8595, ptr %slot_1
  br label %L1877
L1879:
  %t8596 = load i64, ptr %slot_1
  %t8597 = call i64 @s1_fn_put(i64 %t8596)
  ret i64 0
}

define i64 @s1_fn_out_uleb(i64 %arg_0) {
L1880:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8598 = load i64, ptr %slot_0
  store i64 %t8598, ptr %slot_1
  br label %L1881
L1881:
  %t8599 = load i64, ptr %slot_1
  %t8600 = add i64 0, 128
  %t8601 = icmp uge i64 %t8599, %t8600
  %t8602 = zext i1 %t8601 to i64
  %t8603 = icmp ne i64 %t8602, 0
  br i1 %t8603, label %L1882, label %L1883
L1882:
  %t8604 = load i64, ptr %slot_1
  %t8605 = add i64 0, 128
  %t8606 = call i64 @ax.rem(i64 %t8604, i64 %t8605)
  %t8607 = add i64 0, 128
  %t8608 = call i64 @ax.add(i64 %t8606, i64 %t8607)
  call void @axiom_out_byte(i64 %t8608)
  %t8609 = load i64, ptr %slot_1
  %t8610 = add i64 0, 128
  %t8611 = call i64 @ax.div(i64 %t8609, i64 %t8610)
  store i64 %t8611, ptr %slot_1
  br label %L1881
L1883:
  %t8612 = load i64, ptr %slot_1
  call void @axiom_out_byte(i64 %t8612)
  ret i64 0
}

define i64 @s1_fn_out_code_bytes(i64 %arg_0, i64 %arg_1) {
L1884:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t8613 = load i64, ptr %slot_0
  store i64 %t8613, ptr %slot_2
  br label %L1885
L1885:
  %t8614 = load i64, ptr %slot_2
  %t8615 = load i64, ptr %slot_1
  %t8616 = icmp ult i64 %t8614, %t8615
  %t8617 = zext i1 %t8616 to i64
  %t8618 = icmp ne i64 %t8617, 0
  br i1 %t8618, label %L1886, label %L1887
L1886:
  %t8619 = load i64, ptr %slot_2
  %t8620 = call ptr @ax.cell(ptr @tbl.CodeBytes.col0, ptr @tbl.CodeBytes.len, i64 %t8619)
  %t8621 = load i64, ptr %t8620
  call void @axiom_out_byte(i64 %t8621)
  %t8622 = load i64, ptr %slot_2
  %t8623 = add i64 0, 1
  %t8624 = call i64 @ax.add(i64 %t8622, i64 %t8623)
  store i64 %t8624, ptr %slot_2
  br label %L1885
L1887:
  ret i64 0
}

define i64 @s1_fn_flush_wasm_section(i64 %arg_0) {
L1888:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8625 = load i64, ptr %slot_0
  call void @axiom_out_byte(i64 %t8625)
  %t8626 = load i64, ptr @tbl.CodeBytes.len
  %t8627 = call i64 @s1_fn_out_uleb(i64 %t8626)
  %t8628 = add i64 0, 0
  %t8629 = load i64, ptr @tbl.CodeBytes.len
  %t8630 = call i64 @s1_fn_out_code_bytes(i64 %t8628, i64 %t8629)
  store i64 0, ptr @tbl.CodeBytes.len
  ret i64 0
}

define i64 @s1_fn_wasm_operator(i64 %arg_0) {
L1889:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8631 = load i64, ptr %slot_0
  %t8632 = add i64 0, 42
  %t8633 = icmp ule i64 %t8631, %t8632
  %t8634 = zext i1 %t8633 to i64
  %t8635 = icmp ne i64 %t8634, 0
  br i1 %t8635, label %L1890, label %L1891
L1890:
  %t8636 = add i64 0, 16
  %t8637 = call i64 @s1_fn_put(i64 %t8636)
  %t8638 = load i64, ptr @tbl.Fns.len
  %t8639 = load i64, ptr %slot_0
  %t8640 = call i64 @ax.add(i64 %t8638, i64 %t8639)
  %t8641 = add i64 0, 40
  %t8642 = call i64 @ax.sub(i64 %t8640, i64 %t8641)
  %t8643 = call i64 @s1_fn_put_uleb(i64 %t8642)
  br label %L1892
L1891:
  %t8644 = load i64, ptr %slot_0
  %t8645 = add i64 0, 43
  %t8646 = icmp eq i64 %t8644, %t8645
  %t8647 = zext i1 %t8646 to i64
  %t8648 = icmp ne i64 %t8647, 0
  br i1 %t8648, label %L1893, label %L1894
L1893:
  %t8649 = add i64 0, 128
  %t8650 = call i64 @s1_fn_put(i64 %t8649)
  br label %L1895
L1894:
  %t8651 = load i64, ptr %slot_0
  %t8652 = add i64 0, 44
  %t8653 = icmp eq i64 %t8651, %t8652
  %t8654 = zext i1 %t8653 to i64
  %t8655 = icmp ne i64 %t8654, 0
  br i1 %t8655, label %L1896, label %L1897
L1896:
  %t8656 = add i64 0, 130
  %t8657 = call i64 @s1_fn_put(i64 %t8656)
  br label %L1898
L1897:
  %t8658 = load i64, ptr %slot_0
  %t8659 = add i64 0, 60
  %t8660 = icmp eq i64 %t8658, %t8659
  %t8661 = zext i1 %t8660 to i64
  %t8662 = icmp ne i64 %t8661, 0
  br i1 %t8662, label %L1899, label %L1900
L1899:
  %t8663 = add i64 0, 81
  %t8664 = call i64 @s1_fn_put(i64 %t8663)
  br label %L1901
L1900:
  %t8665 = load i64, ptr %slot_0
  %t8666 = add i64 0, 61
  %t8667 = icmp eq i64 %t8665, %t8666
  %t8668 = zext i1 %t8667 to i64
  %t8669 = icmp ne i64 %t8668, 0
  br i1 %t8669, label %L1902, label %L1903
L1902:
  %t8670 = add i64 0, 82
  %t8671 = call i64 @s1_fn_put(i64 %t8670)
  br label %L1904
L1903:
  %t8672 = load i64, ptr %slot_0
  %t8673 = add i64 0, 62
  %t8674 = icmp eq i64 %t8672, %t8673
  %t8675 = zext i1 %t8674 to i64
  %t8676 = icmp ne i64 %t8675, 0
  br i1 %t8676, label %L1905, label %L1906
L1905:
  %t8677 = add i64 0, 84
  %t8678 = call i64 @s1_fn_put(i64 %t8677)
  br label %L1907
L1906:
  %t8679 = load i64, ptr %slot_0
  %t8680 = add i64 0, 63
  %t8681 = icmp eq i64 %t8679, %t8680
  %t8682 = zext i1 %t8681 to i64
  %t8683 = icmp ne i64 %t8682, 0
  br i1 %t8683, label %L1908, label %L1909
L1908:
  %t8684 = add i64 0, 88
  %t8685 = call i64 @s1_fn_put(i64 %t8684)
  br label %L1910
L1909:
  %t8686 = load i64, ptr %slot_0
  %t8687 = add i64 0, 64
  %t8688 = icmp eq i64 %t8686, %t8687
  %t8689 = zext i1 %t8688 to i64
  %t8690 = icmp ne i64 %t8689, 0
  br i1 %t8690, label %L1911, label %L1912
L1911:
  %t8691 = add i64 0, 86
  %t8692 = call i64 @s1_fn_put(i64 %t8691)
  br label %L1913
L1912:
  %t8693 = add i64 0, 90
  %t8694 = call i64 @s1_fn_put(i64 %t8693)
  br label %L1913
L1913:
  br label %L1910
L1910:
  br label %L1907
L1907:
  br label %L1904
L1904:
  br label %L1901
L1901:
  %t8695 = add i64 0, 173
  %t8696 = call i64 @s1_fn_put(i64 %t8695)
  br label %L1898
L1898:
  br label %L1895
L1895:
  br label %L1892
L1892:
  ret i64 0
}

define i64 @s1_fn_wasm_expr(i64 %arg_0) {
L1914:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8697 = load i64, ptr %slot_0
  %t8698 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t8697)
  %t8699 = load i64, ptr %t8698
  store i64 %t8699, ptr %slot_1
  %t8700 = load i64, ptr %slot_1
  %t8701 = add i64 0, 1
  %t8702 = icmp eq i64 %t8700, %t8701
  %t8703 = zext i1 %t8702 to i64
  %t8704 = icmp ne i64 %t8703, 0
  br i1 %t8704, label %L1916, label %L1915
L1915:
  %t8705 = load i64, ptr %slot_1
  %t8706 = add i64 0, 9
  %t8707 = icmp eq i64 %t8705, %t8706
  %t8708 = zext i1 %t8707 to i64
  br label %L1916
L1916:
  %t8709 = phi i64 [ %t8703, %L1914 ], [ %t8708, %L1915 ]
  %t8710 = icmp ne i64 %t8709, 0
  br i1 %t8710, label %L1917, label %L1918
L1917:
  %t8711 = load i64, ptr %slot_0
  %t8712 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8711)
  %t8713 = load i64, ptr %t8712
  %t8714 = call i64 @s1_fn_wasm_const(i64 %t8713)
  br label %L1919
L1918:
  %t8715 = load i64, ptr %slot_1
  %t8716 = add i64 0, 2
  %t8717 = icmp eq i64 %t8715, %t8716
  %t8718 = zext i1 %t8717 to i64
  %t8719 = icmp ne i64 %t8718, 0
  br i1 %t8719, label %L1920, label %L1921
L1920:
  %t8720 = add i64 0, 32
  %t8721 = call i64 @s1_fn_put(i64 %t8720)
  %t8722 = load i64, ptr %slot_0
  %t8723 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t8722)
  %t8724 = load i64, ptr %t8723
  %t8725 = call i64 @s1_fn_put_uleb(i64 %t8724)
  br label %L1922
L1921:
  %t8726 = load i64, ptr %slot_1
  %t8727 = add i64 0, 6
  %t8728 = icmp eq i64 %t8726, %t8727
  %t8729 = zext i1 %t8728 to i64
  %t8730 = icmp ne i64 %t8729, 0
  br i1 %t8730, label %L1923, label %L1924
L1923:
  %t8731 = load i64, ptr %slot_0
  %t8732 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8731)
  %t8733 = load i64, ptr %t8732
  %t8734 = call i64 @s1_fn_wasm_expr(i64 %t8733)
  %t8735 = add i64 0, 80
  %t8736 = add i64 0, 173
  %t8737 = call i64 @s1_fn_put2(i64 %t8735, i64 %t8736)
  br label %L1925
L1924:
  %t8738 = load i64, ptr %slot_1
  %t8739 = add i64 0, 3
  %t8740 = icmp eq i64 %t8738, %t8739
  %t8741 = zext i1 %t8740 to i64
  %t8742 = icmp ne i64 %t8741, 0
  br i1 %t8742, label %L1926, label %L1927
L1926:
  %t8743 = load i64, ptr %slot_0
  %t8744 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8743)
  %t8745 = load i64, ptr %t8744
  store i64 %t8745, ptr %slot_2
  %t8746 = load i64, ptr %slot_0
  %t8747 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8746)
  %t8748 = load i64, ptr %t8747
  %t8749 = call i64 @s1_fn_wasm_expr(i64 %t8748)
  %t8750 = load i64, ptr %slot_2
  %t8751 = add i64 0, 70
  %t8752 = icmp eq i64 %t8750, %t8751
  %t8753 = zext i1 %t8752 to i64
  %t8754 = icmp ne i64 %t8753, 0
  br i1 %t8754, label %L1930, label %L1929
L1929:
  %t8755 = load i64, ptr %slot_2
  %t8756 = add i64 0, 71
  %t8757 = icmp eq i64 %t8755, %t8756
  %t8758 = zext i1 %t8757 to i64
  br label %L1930
L1930:
  %t8759 = phi i64 [ %t8753, %L1926 ], [ %t8758, %L1929 ]
  %t8760 = icmp ne i64 %t8759, 0
  br i1 %t8760, label %L1931, label %L1932
L1931:
  %t8761 = add i64 0, 167
  %t8762 = add i64 0, 4
  %t8763 = add i64 0, 126
  %t8764 = call i64 @s1_fn_put3(i64 %t8761, i64 %t8762, i64 %t8763)
  %t8765 = load i64, ptr %slot_2
  %t8766 = add i64 0, 70
  %t8767 = icmp eq i64 %t8765, %t8766
  %t8768 = zext i1 %t8767 to i64
  %t8769 = icmp ne i64 %t8768, 0
  br i1 %t8769, label %L1934, label %L1935
L1934:
  %t8770 = load i64, ptr %slot_0
  %t8771 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8770)
  %t8772 = load i64, ptr %t8771
  %t8773 = call i64 @s1_fn_wasm_expr(i64 %t8772)
  %t8774 = add i64 0, 5
  %t8775 = call i64 @s1_fn_put(i64 %t8774)
  %t8776 = add i64 0, 0
  %t8777 = call i64 @s1_fn_wasm_const(i64 %t8776)
  br label %L1936
L1935:
  %t8778 = add i64 0, 1
  %t8779 = call i64 @s1_fn_wasm_const(i64 %t8778)
  %t8780 = add i64 0, 5
  %t8781 = call i64 @s1_fn_put(i64 %t8780)
  %t8782 = load i64, ptr %slot_0
  %t8783 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8782)
  %t8784 = load i64, ptr %t8783
  %t8785 = call i64 @s1_fn_wasm_expr(i64 %t8784)
  br label %L1936
L1936:
  %t8786 = add i64 0, 11
  %t8787 = call i64 @s1_fn_put(i64 %t8786)
  br label %L1933
L1932:
  %t8788 = load i64, ptr %slot_0
  %t8789 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8788)
  %t8790 = load i64, ptr %t8789
  %t8791 = call i64 @s1_fn_wasm_expr(i64 %t8790)
  %t8792 = load i64, ptr %slot_2
  %t8793 = call i64 @s1_fn_wasm_operator(i64 %t8792)
  br label %L1933
L1933:
  br label %L1928
L1927:
  %t8794 = load i64, ptr %slot_1
  %t8795 = add i64 0, 4
  %t8796 = icmp eq i64 %t8794, %t8795
  %t8797 = zext i1 %t8796 to i64
  %t8798 = icmp ne i64 %t8797, 0
  br i1 %t8798, label %L1937, label %L1938
L1937:
  %t8799 = load i64, ptr %slot_0
  %t8800 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8799)
  %t8801 = load i64, ptr %t8800
  store i64 %t8801, ptr %slot_3
  br label %L1940
L1940:
  %t8802 = load i64, ptr %slot_3
  %t8803 = add i64 0, 0
  %t8804 = icmp ne i64 %t8802, %t8803
  %t8805 = zext i1 %t8804 to i64
  %t8806 = icmp ne i64 %t8805, 0
  br i1 %t8806, label %L1941, label %L1942
L1941:
  %t8807 = load i64, ptr %slot_3
  %t8808 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t8807)
  %t8809 = load i64, ptr %t8808
  %t8810 = call i64 @s1_fn_wasm_expr(i64 %t8809)
  %t8811 = load i64, ptr %slot_3
  %t8812 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t8811)
  %t8813 = load i64, ptr %t8812
  store i64 %t8813, ptr %slot_3
  br label %L1940
L1942:
  %t8814 = add i64 0, 16
  %t8815 = call i64 @s1_fn_put(i64 %t8814)
  %t8816 = load i64, ptr %slot_0
  %t8817 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t8816)
  %t8818 = load i64, ptr %t8817
  %t8819 = call i64 @s1_fn_put_uleb(i64 %t8818)
  br label %L1939
L1938:
  %t8820 = load i64, ptr %slot_0
  %t8821 = call i64 @s1_fn_refuse_node(i64 %t8820)
  br label %L1939
L1939:
  br label %L1928
L1928:
  br label %L1925
L1925:
  br label %L1922
L1922:
  br label %L1919
L1919:
  ret i64 0
}

define i64 @s1_fn_wasm_block(i64 %arg_0) {
L1943:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8822 = load i64, ptr %slot_0
  %t8823 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8822)
  %t8824 = load i64, ptr %t8823
  store i64 %t8824, ptr %slot_1
  br label %L1944
L1944:
  %t8825 = load i64, ptr %slot_1
  %t8826 = add i64 0, 0
  %t8827 = icmp ne i64 %t8825, %t8826
  %t8828 = zext i1 %t8827 to i64
  %t8829 = icmp ne i64 %t8828, 0
  br i1 %t8829, label %L1945, label %L1946
L1945:
  %t8830 = load i64, ptr %slot_1
  %t8831 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t8830)
  %t8832 = load i64, ptr %t8831
  store i64 %t8832, ptr %slot_2
  %t8833 = load i64, ptr %slot_2
  %t8834 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t8833)
  %t8835 = load i64, ptr %t8834
  store i64 %t8835, ptr %slot_3
  %t8836 = load i64, ptr %slot_3
  %t8837 = add i64 0, 10
  %t8838 = icmp eq i64 %t8836, %t8837
  %t8839 = zext i1 %t8838 to i64
  %t8840 = icmp ne i64 %t8839, 0
  br i1 %t8840, label %L1948, label %L1947
L1947:
  %t8841 = load i64, ptr %slot_3
  %t8842 = add i64 0, 11
  %t8843 = icmp eq i64 %t8841, %t8842
  %t8844 = zext i1 %t8843 to i64
  br label %L1948
L1948:
  %t8845 = phi i64 [ %t8839, %L1945 ], [ %t8844, %L1947 ]
  %t8846 = icmp ne i64 %t8845, 0
  br i1 %t8846, label %L1949, label %L1950
L1949:
  %t8847 = load i64, ptr %slot_2
  %t8848 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8847)
  %t8849 = load i64, ptr %t8848
  %t8850 = call i64 @s1_fn_wasm_expr(i64 %t8849)
  %t8851 = add i64 0, 33
  %t8852 = call i64 @s1_fn_put(i64 %t8851)
  %t8853 = load i64, ptr %slot_2
  %t8854 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t8853)
  %t8855 = load i64, ptr %t8854
  %t8856 = call i64 @s1_fn_put_uleb(i64 %t8855)
  br label %L1951
L1950:
  %t8857 = load i64, ptr %slot_3
  %t8858 = add i64 0, 12
  %t8859 = icmp eq i64 %t8857, %t8858
  %t8860 = zext i1 %t8859 to i64
  %t8861 = icmp ne i64 %t8860, 0
  br i1 %t8861, label %L1952, label %L1953
L1952:
  %t8862 = load i64, ptr %slot_2
  %t8863 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8862)
  %t8864 = load i64, ptr %t8863
  %t8865 = call i64 @s1_fn_wasm_value(i64 %t8864)
  %t8866 = add i64 0, 15
  %t8867 = call i64 @s1_fn_put(i64 %t8866)
  br label %L1954
L1953:
  %t8868 = load i64, ptr %slot_3
  %t8869 = add i64 0, 13
  %t8870 = icmp eq i64 %t8868, %t8869
  %t8871 = zext i1 %t8870 to i64
  %t8872 = icmp ne i64 %t8871, 0
  br i1 %t8872, label %L1955, label %L1956
L1955:
  %t8873 = load i64, ptr %slot_2
  %t8874 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8873)
  %t8875 = load i64, ptr %t8874
  %t8876 = call i64 @s1_fn_wasm_expr(i64 %t8875)
  %t8877 = add i64 0, 167
  %t8878 = add i64 0, 4
  %t8879 = add i64 0, 64
  %t8880 = call i64 @s1_fn_put3(i64 %t8877, i64 %t8878, i64 %t8879)
  %t8881 = load i64, ptr %slot_2
  %t8882 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8881)
  %t8883 = load i64, ptr %t8882
  %t8884 = call i64 @s1_fn_wasm_block(i64 %t8883)
  %t8885 = load i64, ptr %slot_2
  %t8886 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8885)
  %t8887 = load i64, ptr %t8886
  %t8888 = add i64 0, 0
  %t8889 = icmp ne i64 %t8887, %t8888
  %t8890 = zext i1 %t8889 to i64
  %t8891 = icmp ne i64 %t8890, 0
  br i1 %t8891, label %L1958, label %L1959
L1958:
  %t8892 = add i64 0, 5
  %t8893 = call i64 @s1_fn_put(i64 %t8892)
  %t8894 = load i64, ptr %slot_2
  %t8895 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t8894)
  %t8896 = load i64, ptr %t8895
  %t8897 = call i64 @s1_fn_wasm_block(i64 %t8896)
  br label %L1960
L1959:
  br label %L1960
L1960:
  %t8898 = add i64 0, 11
  %t8899 = call i64 @s1_fn_put(i64 %t8898)
  br label %L1957
L1956:
  %t8900 = load i64, ptr %slot_3
  %t8901 = add i64 0, 14
  %t8902 = icmp eq i64 %t8900, %t8901
  %t8903 = zext i1 %t8902 to i64
  %t8904 = icmp ne i64 %t8903, 0
  br i1 %t8904, label %L1961, label %L1962
L1961:
  %t8905 = add i64 0, 2
  %t8906 = add i64 0, 64
  %t8907 = call i64 @s1_fn_put2(i64 %t8905, i64 %t8906)
  %t8908 = add i64 0, 3
  %t8909 = add i64 0, 64
  %t8910 = call i64 @s1_fn_put2(i64 %t8908, i64 %t8909)
  %t8911 = load i64, ptr %slot_2
  %t8912 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8911)
  %t8913 = load i64, ptr %t8912
  %t8914 = call i64 @s1_fn_wasm_expr(i64 %t8913)
  %t8915 = add i64 0, 80
  %t8916 = add i64 0, 13
  %t8917 = add i64 0, 1
  %t8918 = call i64 @s1_fn_put3(i64 %t8915, i64 %t8916, i64 %t8917)
  %t8919 = load i64, ptr %slot_2
  %t8920 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8919)
  %t8921 = load i64, ptr %t8920
  %t8922 = call i64 @s1_fn_wasm_block(i64 %t8921)
  %t8923 = add i64 0, 12
  %t8924 = add i64 0, 0
  %t8925 = call i64 @s1_fn_put2(i64 %t8923, i64 %t8924)
  %t8926 = add i64 0, 11
  %t8927 = add i64 0, 11
  %t8928 = call i64 @s1_fn_put2(i64 %t8926, i64 %t8927)
  br label %L1963
L1962:
  %t8929 = load i64, ptr %slot_3
  %t8930 = add i64 0, 15
  %t8931 = icmp eq i64 %t8929, %t8930
  %t8932 = zext i1 %t8931 to i64
  %t8933 = icmp ne i64 %t8932, 0
  br i1 %t8933, label %L1964, label %L1965
L1964:
  %t8934 = load i64, ptr %slot_2
  %t8935 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t8934)
  %t8936 = load i64, ptr %t8935
  %t8937 = call i64 @s1_fn_wasm_expr(i64 %t8936)
  %t8938 = add i64 0, 26
  %t8939 = call i64 @s1_fn_put(i64 %t8938)
  br label %L1966
L1965:
  %t8940 = load i64, ptr %slot_2
  %t8941 = call i64 @s1_fn_refuse_node(i64 %t8940)
  br label %L1966
L1966:
  br label %L1963
L1963:
  br label %L1957
L1957:
  br label %L1954
L1954:
  br label %L1951
L1951:
  %t8942 = load i64, ptr %slot_1
  %t8943 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t8942)
  %t8944 = load i64, ptr %t8943
  store i64 %t8944, ptr %slot_1
  br label %L1944
L1946:
  %t8945 = load i64, ptr %slot_0
  %t8946 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8945)
  %t8947 = load i64, ptr %t8946
  %t8948 = add i64 0, 0
  %t8949 = icmp ne i64 %t8947, %t8948
  %t8950 = zext i1 %t8949 to i64
  %t8951 = icmp ne i64 %t8950, 0
  br i1 %t8951, label %L1967, label %L1968
L1967:
  %t8952 = load i64, ptr %slot_0
  %t8953 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8952)
  %t8954 = load i64, ptr %t8953
  %t8955 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t8954)
  %t8956 = load i64, ptr %t8955
  %t8957 = add i64 0, 1
  %t8958 = icmp eq i64 %t8956, %t8957
  %t8959 = zext i1 %t8958 to i64
  br label %L1968
L1968:
  %t8960 = phi i64 [ %t8950, %L1946 ], [ %t8959, %L1967 ]
  %t8961 = icmp ne i64 %t8960, 0
  br i1 %t8961, label %L1969, label %L1970
L1969:
  %t8962 = load i64, ptr %slot_0
  %t8963 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t8962)
  %t8964 = load i64, ptr %t8963
  %t8965 = call i64 @s1_fn_wasm_expr(i64 %t8964)
  %t8966 = add i64 0, 26
  %t8967 = call i64 @s1_fn_put(i64 %t8966)
  br label %L1971
L1970:
  br label %L1971
L1971:
  ret i64 0
}

define i64 @s1_fn_wasm_value(i64 %arg_0) {
L1972:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8968 = load i64, ptr %slot_0
  %t8969 = add i64 0, 0
  %t8970 = icmp eq i64 %t8968, %t8969
  %t8971 = zext i1 %t8970 to i64
  %t8972 = icmp ne i64 %t8971, 0
  br i1 %t8972, label %L1973, label %L1974
L1973:
  %t8973 = add i64 0, 0
  %t8974 = call i64 @s1_fn_wasm_const(i64 %t8973)
  br label %L1975
L1974:
  %t8975 = load i64, ptr %slot_0
  %t8976 = call i64 @s1_fn_wasm_expr(i64 %t8975)
  br label %L1975
L1975:
  ret i64 0
}

define i64 @s1_fn_wasm_fn(i64 %arg_0) {
L1976:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t8977 = load i64, ptr %slot_0
  %t8978 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t8977)
  %t8979 = load i64, ptr %t8978
  %t8980 = load i64, ptr %slot_0
  %t8981 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t8980)
  %t8982 = load i64, ptr %t8981
  %t8983 = call i64 @ax.sub(i64 %t8979, i64 %t8982)
  store i64 %t8983, ptr %slot_1
  %t8984 = add i64 0, 1
  %t8985 = call i64 @s1_fn_put(i64 %t8984)
  %t8986 = load i64, ptr %slot_1
  %t8987 = call i64 @s1_fn_put_uleb(i64 %t8986)
  %t8988 = add i64 0, 126
  %t8989 = call i64 @s1_fn_put(i64 %t8988)
  %t8990 = load i64, ptr %slot_0
  %t8991 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t8990)
  %t8992 = load i64, ptr %t8991
  store i64 %t8992, ptr %slot_2
  br label %L1977
L1977:
  %t8993 = load i64, ptr %slot_2
  %t8994 = add i64 0, 0
  %t8995 = icmp ne i64 %t8993, %t8994
  %t8996 = zext i1 %t8995 to i64
  %t8997 = icmp ne i64 %t8996, 0
  br i1 %t8997, label %L1978, label %L1979
L1978:
  %t8998 = load i64, ptr %slot_2
  %t8999 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t8998)
  %t9000 = load i64, ptr %t8999
  %t9001 = call i64 @s1_fn_wasm_expr(i64 %t9000)
  %t9002 = add i64 0, 80
  %t9003 = add i64 0, 4
  %t9004 = add i64 0, 64
  %t9005 = call i64 @s1_fn_put3(i64 %t9002, i64 %t9003, i64 %t9004)
  %t9006 = add i64 0, 0
  %t9007 = add i64 0, 11
  %t9008 = call i64 @s1_fn_put2(i64 %t9006, i64 %t9007)
  %t9009 = load i64, ptr %slot_2
  %t9010 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t9009)
  %t9011 = load i64, ptr %t9010
  store i64 %t9011, ptr %slot_2
  br label %L1977
L1979:
  %t9012 = load i64, ptr %slot_0
  %t9013 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t9012)
  %t9014 = load i64, ptr %t9013
  store i64 %t9014, ptr %slot_3
  %t9015 = load i64, ptr %slot_3
  %t9016 = call i64 @s1_fn_wasm_block(i64 %t9015)
  %t9017 = load i64, ptr %slot_0
  %t9018 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t9017)
  %t9019 = load i64, ptr %t9018
  %t9020 = add i64 0, 1
  %t9021 = icmp eq i64 %t9019, %t9020
  %t9022 = zext i1 %t9021 to i64
  %t9023 = icmp ne i64 %t9022, 0
  br i1 %t9023, label %L1980, label %L1981
L1980:
  %t9024 = add i64 0, 0
  %t9025 = call i64 @s1_fn_wasm_const(i64 %t9024)
  br label %L1982
L1981:
  %t9026 = load i64, ptr %slot_3
  %t9027 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t9026)
  %t9028 = load i64, ptr %t9027
  %t9029 = call i64 @s1_fn_wasm_value(i64 %t9028)
  br label %L1982
L1982:
  %t9030 = add i64 0, 11
  %t9031 = call i64 @s1_fn_put(i64 %t9030)
  ret i64 0
}

define i64 @s1_fn_wasm_checked(i64 %arg_0) {
L1983:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9032 = add i64 0, 1
  %t9033 = add i64 0, 1
  %t9034 = add i64 0, 126
  %t9035 = call i64 @s1_fn_put3(i64 %t9032, i64 %t9033, i64 %t9034)
  %t9036 = load i64, ptr %slot_0
  %t9037 = add i64 0, 40
  %t9038 = icmp eq i64 %t9036, %t9037
  %t9039 = zext i1 %t9038 to i64
  %t9040 = icmp ne i64 %t9039, 0
  br i1 %t9040, label %L1984, label %L1985
L1984:
  %t9041 = add i64 0, 32
  %t9042 = add i64 0, 0
  %t9043 = call i64 @s1_fn_put2(i64 %t9041, i64 %t9042)
  %t9044 = add i64 0, 32
  %t9045 = add i64 0, 1
  %t9046 = call i64 @s1_fn_put2(i64 %t9044, i64 %t9045)
  %t9047 = add i64 0, 124
  %t9048 = add i64 0, 34
  %t9049 = add i64 0, 2
  %t9050 = call i64 @s1_fn_put3(i64 %t9047, i64 %t9048, i64 %t9049)
  %t9051 = add i64 0, 32
  %t9052 = add i64 0, 0
  %t9053 = call i64 @s1_fn_put2(i64 %t9051, i64 %t9052)
  %t9054 = add i64 0, 84
  %t9055 = add i64 0, 4
  %t9056 = add i64 0, 64
  %t9057 = call i64 @s1_fn_put3(i64 %t9054, i64 %t9055, i64 %t9056)
  %t9058 = add i64 0, 0
  %t9059 = add i64 0, 11
  %t9060 = call i64 @s1_fn_put2(i64 %t9058, i64 %t9059)
  %t9061 = add i64 0, 32
  %t9062 = add i64 0, 2
  %t9063 = call i64 @s1_fn_put2(i64 %t9061, i64 %t9062)
  br label %L1986
L1985:
  %t9064 = load i64, ptr %slot_0
  %t9065 = add i64 0, 41
  %t9066 = icmp eq i64 %t9064, %t9065
  %t9067 = zext i1 %t9066 to i64
  %t9068 = icmp ne i64 %t9067, 0
  br i1 %t9068, label %L1987, label %L1988
L1987:
  %t9069 = add i64 0, 32
  %t9070 = add i64 0, 0
  %t9071 = call i64 @s1_fn_put2(i64 %t9069, i64 %t9070)
  %t9072 = add i64 0, 32
  %t9073 = add i64 0, 1
  %t9074 = call i64 @s1_fn_put2(i64 %t9072, i64 %t9073)
  %t9075 = add i64 0, 84
  %t9076 = add i64 0, 4
  %t9077 = add i64 0, 64
  %t9078 = call i64 @s1_fn_put3(i64 %t9075, i64 %t9076, i64 %t9077)
  %t9079 = add i64 0, 0
  %t9080 = add i64 0, 11
  %t9081 = call i64 @s1_fn_put2(i64 %t9079, i64 %t9080)
  %t9082 = add i64 0, 32
  %t9083 = add i64 0, 0
  %t9084 = call i64 @s1_fn_put2(i64 %t9082, i64 %t9083)
  %t9085 = add i64 0, 32
  %t9086 = add i64 0, 1
  %t9087 = call i64 @s1_fn_put2(i64 %t9085, i64 %t9086)
  %t9088 = add i64 0, 125
  %t9089 = call i64 @s1_fn_put(i64 %t9088)
  br label %L1989
L1988:
  %t9090 = add i64 0, 32
  %t9091 = add i64 0, 0
  %t9092 = call i64 @s1_fn_put2(i64 %t9090, i64 %t9091)
  %t9093 = add i64 0, 32
  %t9094 = add i64 0, 1
  %t9095 = call i64 @s1_fn_put2(i64 %t9093, i64 %t9094)
  %t9096 = add i64 0, 126
  %t9097 = add i64 0, 33
  %t9098 = add i64 0, 2
  %t9099 = call i64 @s1_fn_put3(i64 %t9096, i64 %t9097, i64 %t9098)
  %t9100 = add i64 0, 32
  %t9101 = add i64 0, 0
  %t9102 = call i64 @s1_fn_put2(i64 %t9100, i64 %t9101)
  %t9103 = add i64 0, 80
  %t9104 = add i64 0, 4
  %t9105 = add i64 0, 64
  %t9106 = call i64 @s1_fn_put3(i64 %t9103, i64 %t9104, i64 %t9105)
  %t9107 = add i64 0, 5
  %t9108 = call i64 @s1_fn_put(i64 %t9107)
  %t9109 = add i64 0, 32
  %t9110 = add i64 0, 2
  %t9111 = call i64 @s1_fn_put2(i64 %t9109, i64 %t9110)
  %t9112 = add i64 0, 32
  %t9113 = add i64 0, 0
  %t9114 = call i64 @s1_fn_put2(i64 %t9112, i64 %t9113)
  %t9115 = add i64 0, 128
  %t9116 = call i64 @s1_fn_put(i64 %t9115)
  %t9117 = add i64 0, 32
  %t9118 = add i64 0, 1
  %t9119 = call i64 @s1_fn_put2(i64 %t9117, i64 %t9118)
  %t9120 = add i64 0, 82
  %t9121 = add i64 0, 4
  %t9122 = add i64 0, 64
  %t9123 = call i64 @s1_fn_put3(i64 %t9120, i64 %t9121, i64 %t9122)
  %t9124 = add i64 0, 0
  %t9125 = add i64 0, 11
  %t9126 = call i64 @s1_fn_put2(i64 %t9124, i64 %t9125)
  %t9127 = add i64 0, 11
  %t9128 = call i64 @s1_fn_put(i64 %t9127)
  %t9129 = add i64 0, 32
  %t9130 = add i64 0, 2
  %t9131 = call i64 @s1_fn_put2(i64 %t9129, i64 %t9130)
  br label %L1989
L1989:
  br label %L1986
L1986:
  %t9132 = add i64 0, 11
  %t9133 = call i64 @s1_fn_put(i64 %t9132)
  ret i64 0
}

define i64 @s1_fn_emit_wasm_binary() {
L1990:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %t9134 = load i64, ptr @tbl.Fns.len
  store i64 %t9134, ptr %slot_0
  call void @axiom_out_reset()
  %t9135 = add i64 0, 0
  call void @axiom_out_byte(i64 %t9135)
  %t9136 = ptrtoint ptr @.str.777 to i64
  %t9137 = inttoptr i64 %t9136 to ptr
  call void @axiom_out_str(ptr %t9137)
  %t9138 = add i64 0, 1
  call void @axiom_out_byte(i64 %t9138)
  %t9139 = add i64 0, 0
  call void @axiom_out_byte(i64 %t9139)
  %t9140 = add i64 0, 0
  call void @axiom_out_byte(i64 %t9140)
  %t9141 = add i64 0, 0
  call void @axiom_out_byte(i64 %t9141)
  store i64 0, ptr @tbl.CodeBytes.len
  %t9142 = load i64, ptr %slot_0
  %t9143 = add i64 0, 1
  %t9144 = call i64 @ax.add(i64 %t9142, i64 %t9143)
  %t9145 = call i64 @s1_fn_put_uleb(i64 %t9144)
  %t9146 = add i64 0, 0
  store i64 %t9146, ptr %slot_1
  br label %L1991
L1991:
  %t9147 = load i64, ptr %slot_1
  %t9148 = load i64, ptr %slot_0
  %t9149 = icmp ule i64 %t9147, %t9148
  %t9150 = zext i1 %t9149 to i64
  %t9151 = icmp ne i64 %t9150, 0
  br i1 %t9151, label %L1992, label %L1993
L1992:
  %t9152 = add i64 0, 2
  store i64 %t9152, ptr %slot_2
  %t9153 = load i64, ptr %slot_1
  %t9154 = load i64, ptr %slot_0
  %t9155 = icmp ult i64 %t9153, %t9154
  %t9156 = zext i1 %t9155 to i64
  %t9157 = icmp ne i64 %t9156, 0
  br i1 %t9157, label %L1994, label %L1995
L1994:
  %t9158 = load i64, ptr %slot_1
  %t9159 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t9158)
  %t9160 = load i64, ptr %t9159
  store i64 %t9160, ptr %slot_2
  br label %L1996
L1995:
  br label %L1996
L1996:
  %t9161 = add i64 0, 96
  %t9162 = call i64 @s1_fn_put(i64 %t9161)
  %t9163 = load i64, ptr %slot_2
  %t9164 = call i64 @s1_fn_put_uleb(i64 %t9163)
  br label %L1997
L1997:
  %t9165 = load i64, ptr %slot_2
  %t9166 = add i64 0, 0
  %t9167 = icmp ugt i64 %t9165, %t9166
  %t9168 = zext i1 %t9167 to i64
  %t9169 = icmp ne i64 %t9168, 0
  br i1 %t9169, label %L1998, label %L1999
L1998:
  %t9170 = add i64 0, 126
  %t9171 = call i64 @s1_fn_put(i64 %t9170)
  %t9172 = load i64, ptr %slot_2
  %t9173 = add i64 0, 1
  %t9174 = call i64 @ax.sub(i64 %t9172, i64 %t9173)
  store i64 %t9174, ptr %slot_2
  br label %L1997
L1999:
  %t9175 = add i64 0, 1
  %t9176 = add i64 0, 126
  %t9177 = call i64 @s1_fn_put2(i64 %t9175, i64 %t9176)
  %t9178 = load i64, ptr %slot_1
  %t9179 = add i64 0, 1
  %t9180 = call i64 @ax.add(i64 %t9178, i64 %t9179)
  store i64 %t9180, ptr %slot_1
  br label %L1991
L1993:
  %t9181 = add i64 0, 1
  %t9182 = call i64 @s1_fn_flush_wasm_section(i64 %t9181)
  %t9183 = load i64, ptr %slot_0
  %t9184 = add i64 0, 3
  %t9185 = call i64 @ax.add(i64 %t9183, i64 %t9184)
  %t9186 = call i64 @s1_fn_put_uleb(i64 %t9185)
  %t9187 = add i64 0, 0
  store i64 %t9187, ptr %slot_1
  br label %L2000
L2000:
  %t9188 = load i64, ptr %slot_1
  %t9189 = load i64, ptr %slot_0
  %t9190 = icmp ult i64 %t9188, %t9189
  %t9191 = zext i1 %t9190 to i64
  %t9192 = icmp ne i64 %t9191, 0
  br i1 %t9192, label %L2001, label %L2002
L2001:
  %t9193 = load i64, ptr %slot_1
  %t9194 = call i64 @s1_fn_put_uleb(i64 %t9193)
  %t9195 = load i64, ptr %slot_1
  %t9196 = add i64 0, 1
  %t9197 = call i64 @ax.add(i64 %t9195, i64 %t9196)
  store i64 %t9197, ptr %slot_1
  br label %L2000
L2002:
  %t9198 = load i64, ptr %slot_0
  %t9199 = call i64 @s1_fn_put_uleb(i64 %t9198)
  %t9200 = load i64, ptr %slot_0
  %t9201 = call i64 @s1_fn_put_uleb(i64 %t9200)
  %t9202 = load i64, ptr %slot_0
  %t9203 = call i64 @s1_fn_put_uleb(i64 %t9202)
  %t9204 = add i64 0, 3
  %t9205 = call i64 @s1_fn_flush_wasm_section(i64 %t9204)
  %t9206 = load i64, ptr %slot_0
  %t9207 = call i64 @s1_fn_put_uleb(i64 %t9206)
  %t9208 = add i64 0, 0
  store i64 %t9208, ptr %slot_1
  br label %L2003
L2003:
  %t9209 = load i64, ptr %slot_1
  %t9210 = load i64, ptr %slot_0
  %t9211 = icmp ult i64 %t9209, %t9210
  %t9212 = zext i1 %t9211 to i64
  %t9213 = icmp ne i64 %t9212, 0
  br i1 %t9213, label %L2004, label %L2005
L2004:
  %t9214 = load i64, ptr %slot_1
  %t9215 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t9214)
  %t9216 = load i64, ptr %t9215
  %t9217 = call ptr @ax.cell(ptr @tbl.Tokens.col1, ptr @tbl.Tokens.len, i64 %t9216)
  %t9218 = load i64, ptr %t9217
  store i64 %t9218, ptr %slot_3
  %t9219 = load i64, ptr %slot_1
  %t9220 = call ptr @ax.cell(ptr @tbl.Fns.col0, ptr @tbl.Fns.len, i64 %t9219)
  %t9221 = load i64, ptr %t9220
  %t9222 = call ptr @ax.cell(ptr @tbl.Tokens.col2, ptr @tbl.Tokens.len, i64 %t9221)
  %t9223 = load i64, ptr %t9222
  store i64 %t9223, ptr %slot_4
  %t9224 = load i64, ptr %slot_4
  %t9225 = call i64 @s1_fn_put_uleb(i64 %t9224)
  %t9226 = add i64 0, 0
  store i64 %t9226, ptr %slot_5
  br label %L2006
L2006:
  %t9227 = load i64, ptr %slot_5
  %t9228 = load i64, ptr %slot_4
  %t9229 = icmp ult i64 %t9227, %t9228
  %t9230 = zext i1 %t9229 to i64
  %t9231 = icmp ne i64 %t9230, 0
  br i1 %t9231, label %L2007, label %L2008
L2007:
  %t9232 = add i64 0, 0
  %t9233 = call ptr @ax.cell(ptr @tbl.State.col0, ptr @tbl.State.len, i64 %t9232)
  %t9234 = load i64, ptr %t9233
  %t9235 = load i64, ptr %slot_3
  %t9236 = load i64, ptr %slot_5
  %t9237 = call i64 @ax.add(i64 %t9235, i64 %t9236)
  %t9238 = inttoptr i64 %t9234 to ptr
  %t9239 = call i64 @axiom_str_byte_at(ptr %t9238, i64 %t9237)
  %t9240 = call i64 @s1_fn_put(i64 %t9239)
  %t9241 = load i64, ptr %slot_5
  %t9242 = add i64 0, 1
  %t9243 = call i64 @ax.add(i64 %t9241, i64 %t9242)
  store i64 %t9243, ptr %slot_5
  br label %L2006
L2008:
  %t9244 = add i64 0, 0
  %t9245 = call i64 @s1_fn_put(i64 %t9244)
  %t9246 = load i64, ptr %slot_1
  %t9247 = call i64 @s1_fn_put_uleb(i64 %t9246)
  %t9248 = load i64, ptr %slot_1
  %t9249 = add i64 0, 1
  %t9250 = call i64 @ax.add(i64 %t9248, i64 %t9249)
  store i64 %t9250, ptr %slot_1
  br label %L2003
L2005:
  %t9251 = add i64 0, 7
  %t9252 = call i64 @s1_fn_flush_wasm_section(i64 %t9251)
  store i64 0, ptr @tbl.FnOffsets.len
  %t9253 = add i64 0, 0
  store i64 %t9253, ptr %slot_1
  br label %L2009
L2009:
  %t9254 = load i64, ptr %slot_1
  %t9255 = load i64, ptr %slot_0
  %t9256 = add i64 0, 3
  %t9257 = call i64 @ax.add(i64 %t9255, i64 %t9256)
  %t9258 = icmp ult i64 %t9254, %t9257
  %t9259 = zext i1 %t9258 to i64
  %t9260 = icmp ne i64 %t9259, 0
  br i1 %t9260, label %L2010, label %L2011
L2010:
  %t9261 = load i64, ptr @tbl.CodeBytes.len
  %t9262 = call i64 @tbl.FnOffsets.insert(i64 %t9261)
  store i64 %t9262, ptr %slot_6
  %t9263 = load i64, ptr %slot_1
  %t9264 = load i64, ptr %slot_0
  %t9265 = icmp ult i64 %t9263, %t9264
  %t9266 = zext i1 %t9265 to i64
  %t9267 = icmp ne i64 %t9266, 0
  br i1 %t9267, label %L2012, label %L2013
L2012:
  %t9268 = load i64, ptr %slot_1
  %t9269 = call i64 @s1_fn_wasm_fn(i64 %t9268)
  br label %L2014
L2013:
  %t9270 = add i64 0, 40
  %t9271 = load i64, ptr %slot_1
  %t9272 = call i64 @ax.add(i64 %t9270, i64 %t9271)
  %t9273 = load i64, ptr %slot_0
  %t9274 = call i64 @ax.sub(i64 %t9272, i64 %t9273)
  %t9275 = call i64 @s1_fn_wasm_checked(i64 %t9274)
  br label %L2014
L2014:
  %t9276 = load i64, ptr %slot_1
  %t9277 = add i64 0, 1
  %t9278 = call i64 @ax.add(i64 %t9276, i64 %t9277)
  store i64 %t9278, ptr %slot_1
  br label %L2009
L2011:
  %t9279 = load i64, ptr @tbl.CodeBytes.len
  %t9280 = call i64 @tbl.FnOffsets.insert(i64 %t9279)
  store i64 %t9280, ptr %slot_7
  %t9281 = load i64, ptr %slot_0
  %t9282 = add i64 0, 3
  %t9283 = call i64 @ax.add(i64 %t9281, i64 %t9282)
  %t9284 = call i64 @s1_fn_uleb_len(i64 %t9283)
  %t9285 = load i64, ptr @tbl.CodeBytes.len
  %t9286 = call i64 @ax.add(i64 %t9284, i64 %t9285)
  store i64 %t9286, ptr %slot_8
  %t9287 = add i64 0, 0
  store i64 %t9287, ptr %slot_1
  br label %L2015
L2015:
  %t9288 = load i64, ptr %slot_1
  %t9289 = load i64, ptr %slot_0
  %t9290 = add i64 0, 3
  %t9291 = call i64 @ax.add(i64 %t9289, i64 %t9290)
  %t9292 = icmp ult i64 %t9288, %t9291
  %t9293 = zext i1 %t9292 to i64
  %t9294 = icmp ne i64 %t9293, 0
  br i1 %t9294, label %L2016, label %L2017
L2016:
  %t9295 = load i64, ptr %slot_8
  %t9296 = load i64, ptr %slot_1
  %t9297 = add i64 0, 1
  %t9298 = call i64 @ax.add(i64 %t9296, i64 %t9297)
  %t9299 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9298)
  %t9300 = load i64, ptr %t9299
  %t9301 = load i64, ptr %slot_1
  %t9302 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9301)
  %t9303 = load i64, ptr %t9302
  %t9304 = call i64 @ax.sub(i64 %t9300, i64 %t9303)
  %t9305 = call i64 @s1_fn_uleb_len(i64 %t9304)
  %t9306 = call i64 @ax.add(i64 %t9295, i64 %t9305)
  store i64 %t9306, ptr %slot_8
  %t9307 = load i64, ptr %slot_1
  %t9308 = add i64 0, 1
  %t9309 = call i64 @ax.add(i64 %t9307, i64 %t9308)
  store i64 %t9309, ptr %slot_1
  br label %L2015
L2017:
  %t9310 = add i64 0, 10
  call void @axiom_out_byte(i64 %t9310)
  %t9311 = load i64, ptr %slot_8
  %t9312 = call i64 @s1_fn_out_uleb(i64 %t9311)
  %t9313 = load i64, ptr %slot_0
  %t9314 = add i64 0, 3
  %t9315 = call i64 @ax.add(i64 %t9313, i64 %t9314)
  %t9316 = call i64 @s1_fn_out_uleb(i64 %t9315)
  %t9317 = add i64 0, 0
  store i64 %t9317, ptr %slot_1
  br label %L2018
L2018:
  %t9318 = load i64, ptr %slot_1
  %t9319 = load i64, ptr %slot_0
  %t9320 = add i64 0, 3
  %t9321 = call i64 @ax.add(i64 %t9319, i64 %t9320)
  %t9322 = icmp ult i64 %t9318, %t9321
  %t9323 = zext i1 %t9322 to i64
  %t9324 = icmp ne i64 %t9323, 0
  br i1 %t9324, label %L2019, label %L2020
L2019:
  %t9325 = load i64, ptr %slot_1
  %t9326 = add i64 0, 1
  %t9327 = call i64 @ax.add(i64 %t9325, i64 %t9326)
  %t9328 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9327)
  %t9329 = load i64, ptr %t9328
  %t9330 = load i64, ptr %slot_1
  %t9331 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9330)
  %t9332 = load i64, ptr %t9331
  %t9333 = call i64 @ax.sub(i64 %t9329, i64 %t9332)
  %t9334 = call i64 @s1_fn_out_uleb(i64 %t9333)
  %t9335 = load i64, ptr %slot_1
  %t9336 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9335)
  %t9337 = load i64, ptr %t9336
  %t9338 = load i64, ptr %slot_1
  %t9339 = add i64 0, 1
  %t9340 = call i64 @ax.add(i64 %t9338, i64 %t9339)
  %t9341 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t9340)
  %t9342 = load i64, ptr %t9341
  %t9343 = call i64 @s1_fn_out_code_bytes(i64 %t9337, i64 %t9342)
  %t9344 = load i64, ptr %slot_1
  %t9345 = add i64 0, 1
  %t9346 = call i64 @ax.add(i64 %t9344, i64 %t9345)
  store i64 %t9346, ptr %slot_1
  br label %L2018
L2020:
  %t9347 = call i64 @axiom_out_len()
  ret i64 %t9347
}

define i64 @s1_fn_a64(i64 %arg_0) {
L2021:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9348 = load i64, ptr @tbl.A64Words.len
  store i64 %t9348, ptr %slot_1
  %t9349 = load i64, ptr %slot_0
  %t9350 = call i64 @tbl.A64Words.insert(i64 %t9349)
  store i64 %t9350, ptr %slot_2
  %t9351 = load i64, ptr %slot_1
  ret i64 %t9351
}

define i64 @s1_fn_a64_distance(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L2022:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t9352 = load i64, ptr %slot_1
  %t9353 = load i64, ptr %slot_0
  %t9354 = icmp uge i64 %t9352, %t9353
  %t9355 = zext i1 %t9354 to i64
  %t9356 = icmp ne i64 %t9355, 0
  br i1 %t9356, label %L2023, label %L2024
L2023:
  %t9357 = load i64, ptr %slot_1
  %t9358 = load i64, ptr %slot_0
  %t9359 = call i64 @ax.sub(i64 %t9357, i64 %t9358)
  ret i64 %t9359
L2024:
  br label %L2025
L2025:
  %t9360 = load i64, ptr %slot_2
  %t9361 = load i64, ptr %slot_0
  %t9362 = load i64, ptr %slot_1
  %t9363 = call i64 @ax.sub(i64 %t9361, i64 %t9362)
  %t9364 = call i64 @ax.sub(i64 %t9360, i64 %t9363)
  ret i64 %t9364
}

define i64 @s1_fn_a64_jump(i64 %arg_0) {
L2026:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9365 = load i64, ptr @tbl.A64Words.len
  store i64 %t9365, ptr %slot_1
  %t9366 = add i64 0, 335544320
  %t9367 = load i64, ptr %slot_1
  %t9368 = load i64, ptr %slot_0
  %t9369 = add i64 0, 67108864
  %t9370 = call i64 @s1_fn_a64_distance(i64 %t9367, i64 %t9368, i64 %t9369)
  %t9371 = call i64 @ax.add(i64 %t9366, i64 %t9370)
  %t9372 = call i64 @s1_fn_a64(i64 %t9371)
  store i64 %t9372, ptr %slot_2
  ret i64 0
}

define i64 @s1_fn_a64_patch(i64 %arg_0) {
L2027:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9373 = load i64, ptr %slot_0
  %t9374 = load i64, ptr %slot_0
  %t9375 = load i64, ptr @tbl.A64Words.len
  %t9376 = add i64 0, 524288
  %t9377 = call i64 @s1_fn_a64_distance(i64 %t9374, i64 %t9375, i64 %t9376)
  %t9378 = add i64 0, 32
  %t9379 = call i64 @ax.mul(i64 %t9377, i64 %t9378)
  %t9380 = call ptr @ax.cell(ptr @tbl.A64Words.col0, ptr @tbl.A64Words.len, i64 %t9373)
  %t9381 = load i64, ptr %t9380
  %t9382 = call i64 @ax.add(i64 %t9381, i64 %t9379)
  store i64 %t9382, ptr %t9380
  ret i64 0
}

define i64 @s1_fn_a64_fault_unless(i64 %arg_0, i64 %arg_1) {
L2028:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t9383 = load i64, ptr %slot_0
  %t9384 = add i64 0, 64
  %t9385 = call i64 @ax.add(i64 %t9383, i64 %t9384)
  %t9386 = call i64 @s1_fn_a64(i64 %t9385)
  store i64 %t9386, ptr %slot_2
  %t9387 = add i64 0, 0
  %t9388 = call i64 @s1_fn_a64(i64 %t9387)
  %t9389 = load i64, ptr @tbl.Fns.len
  %t9390 = load i64, ptr %slot_1
  %t9391 = call i64 @ax.add(i64 %t9389, i64 %t9390)
  %t9392 = call i64 @tbl.CallSites.insert(i64 %t9388, i64 %t9391)
  store i64 %t9392, ptr %slot_3
  ret i64 0
}

define i64 @s1_fn_a64_imm(i64 %arg_0) {
L2029:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9393 = add i64 0, 3531603968
  %t9394 = load i64, ptr %slot_0
  %t9395 = add i64 0, 65536
  %t9396 = call i64 @ax.rem(i64 %t9394, i64 %t9395)
  %t9397 = add i64 0, 32
  %t9398 = call i64 @ax.mul(i64 %t9396, i64 %t9397)
  %t9399 = call i64 @ax.add(i64 %t9393, i64 %t9398)
  %t9400 = call i64 @s1_fn_a64(i64 %t9399)
  store i64 %t9400, ptr %slot_1
  %t9401 = load i64, ptr %slot_0
  %t9402 = add i64 0, 65536
  %t9403 = call i64 @ax.div(i64 %t9401, i64 %t9402)
  %t9404 = add i64 0, 0
  %t9405 = icmp ugt i64 %t9403, %t9404
  %t9406 = zext i1 %t9405 to i64
  %t9407 = icmp ne i64 %t9406, 0
  br i1 %t9407, label %L2030, label %L2031
L2030:
  %t9408 = add i64 0, 4070572032
  %t9409 = load i64, ptr %slot_0
  %t9410 = add i64 0, 65536
  %t9411 = call i64 @ax.div(i64 %t9409, i64 %t9410)
  %t9412 = add i64 0, 65536
  %t9413 = call i64 @ax.rem(i64 %t9411, i64 %t9412)
  %t9414 = add i64 0, 32
  %t9415 = call i64 @ax.mul(i64 %t9413, i64 %t9414)
  %t9416 = call i64 @ax.add(i64 %t9408, i64 %t9415)
  %t9417 = call i64 @s1_fn_a64(i64 %t9416)
  store i64 %t9417, ptr %slot_2
  br label %L2032
L2031:
  br label %L2032
L2032:
  %t9418 = load i64, ptr %slot_0
  %t9419 = add i64 0, 4294967296
  %t9420 = call i64 @ax.div(i64 %t9418, i64 %t9419)
  %t9421 = add i64 0, 0
  %t9422 = icmp ugt i64 %t9420, %t9421
  %t9423 = zext i1 %t9422 to i64
  %t9424 = icmp ne i64 %t9423, 0
  br i1 %t9424, label %L2033, label %L2034
L2033:
  %t9425 = add i64 0, 4072669184
  %t9426 = load i64, ptr %slot_0
  %t9427 = add i64 0, 4294967296
  %t9428 = call i64 @ax.div(i64 %t9426, i64 %t9427)
  %t9429 = add i64 0, 65536
  %t9430 = call i64 @ax.rem(i64 %t9428, i64 %t9429)
  %t9431 = add i64 0, 32
  %t9432 = call i64 @ax.mul(i64 %t9430, i64 %t9431)
  %t9433 = call i64 @ax.add(i64 %t9425, i64 %t9432)
  %t9434 = call i64 @s1_fn_a64(i64 %t9433)
  store i64 %t9434, ptr %slot_3
  br label %L2035
L2034:
  br label %L2035
L2035:
  %t9435 = load i64, ptr %slot_0
  %t9436 = add i64 0, 281474976710656
  %t9437 = call i64 @ax.div(i64 %t9435, i64 %t9436)
  %t9438 = add i64 0, 0
  %t9439 = icmp ugt i64 %t9437, %t9438
  %t9440 = zext i1 %t9439 to i64
  %t9441 = icmp ne i64 %t9440, 0
  br i1 %t9441, label %L2036, label %L2037
L2036:
  %t9442 = add i64 0, 4074766336
  %t9443 = load i64, ptr %slot_0
  %t9444 = add i64 0, 281474976710656
  %t9445 = call i64 @ax.div(i64 %t9443, i64 %t9444)
  %t9446 = add i64 0, 32
  %t9447 = call i64 @ax.mul(i64 %t9445, i64 %t9446)
  %t9448 = call i64 @ax.add(i64 %t9442, i64 %t9447)
  %t9449 = call i64 @s1_fn_a64(i64 %t9448)
  store i64 %t9449, ptr %slot_4
  br label %L2038
L2037:
  br label %L2038
L2038:
  ret i64 0
}

define i64 @s1_fn_a64_load_slot(i64 %arg_0) {
L2039:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9450 = load i64, ptr %slot_0
  %t9451 = add i64 0, 8
  %t9452 = icmp ult i64 %t9450, %t9451
  %t9453 = zext i1 %t9452 to i64
  %t9454 = icmp ne i64 %t9453, 0
  br i1 %t9454, label %L2040, label %L2041
L2040:
  %t9455 = add i64 0, 2852127712
  %t9456 = add i64 0, 19
  %t9457 = load i64, ptr %slot_0
  %t9458 = call i64 @ax.add(i64 %t9456, i64 %t9457)
  %t9459 = add i64 0, 65536
  %t9460 = call i64 @ax.mul(i64 %t9458, i64 %t9459)
  %t9461 = call i64 @ax.add(i64 %t9455, i64 %t9460)
  %t9462 = call i64 @s1_fn_a64(i64 %t9461)
  store i64 %t9462, ptr %slot_1
  ret i64 0
L2041:
  br label %L2042
L2042:
  %t9463 = add i64 0, 3506439081
  %t9464 = load i64, ptr %slot_0
  %t9465 = add i64 0, 7
  %t9466 = call i64 @ax.sub(i64 %t9464, i64 %t9465)
  %t9467 = add i64 0, 8
  %t9468 = call i64 @ax.mul(i64 %t9466, i64 %t9467)
  %t9469 = add i64 0, 1024
  %t9470 = call i64 @ax.mul(i64 %t9468, i64 %t9469)
  %t9471 = call i64 @ax.add(i64 %t9463, i64 %t9470)
  %t9472 = call i64 @s1_fn_a64(i64 %t9471)
  store i64 %t9472, ptr %slot_2
  %t9473 = add i64 0, 4181721376
  %t9474 = call i64 @s1_fn_a64(i64 %t9473)
  store i64 %t9474, ptr %slot_3
  ret i64 0
}

define i64 @s1_fn_a64_store_slot(i64 %arg_0, i64 %arg_1) {
L2043:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t9475 = load i64, ptr %slot_0
  %t9476 = add i64 0, 8
  %t9477 = icmp ult i64 %t9475, %t9476
  %t9478 = zext i1 %t9477 to i64
  %t9479 = icmp ne i64 %t9478, 0
  br i1 %t9479, label %L2044, label %L2045
L2044:
  %t9480 = add i64 0, 2852127712
  %t9481 = load i64, ptr %slot_1
  %t9482 = add i64 0, 65536
  %t9483 = call i64 @ax.mul(i64 %t9481, i64 %t9482)
  %t9484 = call i64 @ax.add(i64 %t9480, i64 %t9483)
  %t9485 = add i64 0, 19
  %t9486 = call i64 @ax.add(i64 %t9484, i64 %t9485)
  %t9487 = load i64, ptr %slot_0
  %t9488 = call i64 @ax.add(i64 %t9486, i64 %t9487)
  %t9489 = call i64 @s1_fn_a64(i64 %t9488)
  store i64 %t9489, ptr %slot_2
  ret i64 0
L2045:
  br label %L2046
L2046:
  %t9490 = add i64 0, 3506439081
  %t9491 = load i64, ptr %slot_0
  %t9492 = add i64 0, 7
  %t9493 = call i64 @ax.sub(i64 %t9491, i64 %t9492)
  %t9494 = add i64 0, 8
  %t9495 = call i64 @ax.mul(i64 %t9493, i64 %t9494)
  %t9496 = add i64 0, 1024
  %t9497 = call i64 @ax.mul(i64 %t9495, i64 %t9496)
  %t9498 = call i64 @ax.add(i64 %t9490, i64 %t9497)
  %t9499 = call i64 @s1_fn_a64(i64 %t9498)
  store i64 %t9499, ptr %slot_3
  %t9500 = add i64 0, 4177527072
  %t9501 = load i64, ptr %slot_1
  %t9502 = call i64 @ax.add(i64 %t9500, i64 %t9501)
  %t9503 = call i64 @s1_fn_a64(i64 %t9502)
  store i64 %t9503, ptr %slot_4
  ret i64 0
}

define i64 @s1_fn_a64_condition(i64 %arg_0, i64 %arg_1) {
L2047:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t9504 = add i64 0, 0
  store i64 %t9504, ptr %slot_2
  %t9505 = load i64, ptr %slot_0
  %t9506 = add i64 0, 62
  %t9507 = icmp eq i64 %t9505, %t9506
  %t9508 = zext i1 %t9507 to i64
  %t9509 = icmp ne i64 %t9508, 0
  br i1 %t9509, label %L2048, label %L2049
L2048:
  %t9510 = add i64 0, 3
  store i64 %t9510, ptr %slot_2
  br label %L2050
L2049:
  %t9511 = load i64, ptr %slot_0
  %t9512 = add i64 0, 63
  %t9513 = icmp eq i64 %t9511, %t9512
  %t9514 = zext i1 %t9513 to i64
  %t9515 = icmp ne i64 %t9514, 0
  br i1 %t9515, label %L2051, label %L2052
L2051:
  %t9516 = add i64 0, 9
  store i64 %t9516, ptr %slot_2
  br label %L2053
L2052:
  %t9517 = load i64, ptr %slot_0
  %t9518 = add i64 0, 64
  %t9519 = icmp eq i64 %t9517, %t9518
  %t9520 = zext i1 %t9519 to i64
  %t9521 = icmp ne i64 %t9520, 0
  br i1 %t9521, label %L2054, label %L2055
L2054:
  %t9522 = add i64 0, 8
  store i64 %t9522, ptr %slot_2
  br label %L2056
L2055:
  %t9523 = load i64, ptr %slot_0
  %t9524 = add i64 0, 65
  %t9525 = icmp eq i64 %t9523, %t9524
  %t9526 = zext i1 %t9525 to i64
  %t9527 = icmp ne i64 %t9526, 0
  br i1 %t9527, label %L2057, label %L2058
L2057:
  %t9528 = add i64 0, 2
  store i64 %t9528, ptr %slot_2
  br label %L2059
L2058:
  %t9529 = load i64, ptr %slot_0
  %t9530 = add i64 0, 61
  %t9531 = icmp eq i64 %t9529, %t9530
  %t9532 = zext i1 %t9531 to i64
  %t9533 = icmp ne i64 %t9532, 0
  br i1 %t9533, label %L2060, label %L2061
L2060:
  %t9534 = add i64 0, 1
  store i64 %t9534, ptr %slot_2
  br label %L2062
L2061:
  br label %L2062
L2062:
  br label %L2059
L2059:
  br label %L2056
L2056:
  br label %L2053
L2053:
  br label %L2050
L2050:
  %t9535 = load i64, ptr %slot_1
  %t9536 = icmp ne i64 %t9535, 0
  br i1 %t9536, label %L2063, label %L2064
L2063:
  %t9537 = load i64, ptr %slot_2
  %t9538 = add i64 0, 2
  %t9539 = call i64 @ax.rem(i64 %t9537, i64 %t9538)
  %t9540 = add i64 0, 0
  %t9541 = icmp eq i64 %t9539, %t9540
  %t9542 = zext i1 %t9541 to i64
  %t9543 = icmp ne i64 %t9542, 0
  br i1 %t9543, label %L2066, label %L2067
L2066:
  %t9544 = load i64, ptr %slot_2
  %t9545 = add i64 0, 1
  %t9546 = call i64 @ax.add(i64 %t9544, i64 %t9545)
  ret i64 %t9546
L2067:
  br label %L2068
L2068:
  %t9547 = load i64, ptr %slot_2
  %t9548 = add i64 0, 1
  %t9549 = call i64 @ax.sub(i64 %t9547, i64 %t9548)
  ret i64 %t9549
L2064:
  br label %L2065
L2065:
  %t9550 = load i64, ptr %slot_2
  ret i64 %t9550
}

define i64 @s1_fn_a64_is_leaf(i64 %arg_0) {
L2069:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9551 = load i64, ptr %slot_0
  %t9552 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9551)
  %t9553 = load i64, ptr %t9552
  %t9554 = add i64 0, 1
  %t9555 = icmp eq i64 %t9553, %t9554
  %t9556 = zext i1 %t9555 to i64
  %t9557 = icmp ne i64 %t9556, 0
  br i1 %t9557, label %L2071, label %L2070
L2070:
  %t9558 = load i64, ptr %slot_0
  %t9559 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9558)
  %t9560 = load i64, ptr %t9559
  %t9561 = add i64 0, 9
  %t9562 = icmp eq i64 %t9560, %t9561
  %t9563 = zext i1 %t9562 to i64
  br label %L2071
L2071:
  %t9564 = phi i64 [ %t9556, %L2069 ], [ %t9563, %L2070 ]
  %t9565 = icmp ne i64 %t9564, 0
  br i1 %t9565, label %L2073, label %L2072
L2072:
  %t9566 = load i64, ptr %slot_0
  %t9567 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9566)
  %t9568 = load i64, ptr %t9567
  %t9569 = add i64 0, 2
  %t9570 = icmp eq i64 %t9568, %t9569
  %t9571 = zext i1 %t9570 to i64
  br label %L2073
L2073:
  %t9572 = phi i64 [ %t9564, %L2071 ], [ %t9571, %L2072 ]
  ret i64 %t9572
}

define i64 @s1_fn_a64_reg_of(i64 %arg_0) {
L2074:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9573 = load i64, ptr %slot_0
  %t9574 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9573)
  %t9575 = load i64, ptr %t9574
  %t9576 = add i64 0, 2
  %t9577 = icmp eq i64 %t9575, %t9576
  %t9578 = zext i1 %t9577 to i64
  %t9579 = icmp ne i64 %t9578, 0
  br i1 %t9579, label %L2075, label %L2076
L2075:
  %t9580 = load i64, ptr %slot_0
  %t9581 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t9580)
  %t9582 = load i64, ptr %t9581
  %t9583 = add i64 0, 8
  %t9584 = icmp ult i64 %t9582, %t9583
  %t9585 = zext i1 %t9584 to i64
  br label %L2076
L2076:
  %t9586 = phi i64 [ %t9578, %L2074 ], [ %t9585, %L2075 ]
  %t9587 = icmp ne i64 %t9586, 0
  br i1 %t9587, label %L2077, label %L2078
L2077:
  %t9588 = add i64 0, 19
  %t9589 = load i64, ptr %slot_0
  %t9590 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t9589)
  %t9591 = load i64, ptr %t9590
  %t9592 = call i64 @ax.add(i64 %t9588, i64 %t9591)
  ret i64 %t9592
L2078:
  br label %L2079
L2079:
  %t9593 = add i64 0, 0
  ret i64 %t9593
}

define i64 @s1_fn_a64_operands(i64 %arg_0, i64 %arg_1) {
L2080:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t9594 = load i64, ptr %slot_0
  %t9595 = call i64 @s1_fn_a64_reg_of(i64 %t9594)
  store i64 %t9595, ptr %slot_2
  %t9596 = load i64, ptr %slot_1
  %t9597 = call i64 @s1_fn_a64_reg_of(i64 %t9596)
  store i64 %t9597, ptr %slot_3
  %t9598 = load i64, ptr %slot_3
  %t9599 = add i64 0, 0
  %t9600 = icmp ne i64 %t9598, %t9599
  %t9601 = zext i1 %t9600 to i64
  %t9602 = icmp ne i64 %t9601, 0
  br i1 %t9602, label %L2081, label %L2082
L2081:
  %t9603 = load i64, ptr %slot_2
  %t9604 = add i64 0, 0
  %t9605 = icmp eq i64 %t9603, %t9604
  %t9606 = zext i1 %t9605 to i64
  %t9607 = icmp ne i64 %t9606, 0
  br i1 %t9607, label %L2084, label %L2085
L2084:
  %t9608 = load i64, ptr %slot_0
  %t9609 = call i64 @s1_fn_a64_expr(i64 %t9608)
  br label %L2086
L2085:
  br label %L2086
L2086:
  %t9610 = load i64, ptr %slot_2
  %t9611 = add i64 0, 32
  %t9612 = call i64 @ax.mul(i64 %t9610, i64 %t9611)
  %t9613 = load i64, ptr %slot_3
  %t9614 = call i64 @ax.add(i64 %t9612, i64 %t9613)
  ret i64 %t9614
L2082:
  br label %L2083
L2083:
  %t9615 = load i64, ptr %slot_2
  %t9616 = add i64 0, 0
  %t9617 = icmp ne i64 %t9615, %t9616
  %t9618 = zext i1 %t9617 to i64
  %t9619 = icmp ne i64 %t9618, 0
  br i1 %t9619, label %L2087, label %L2088
L2087:
  %t9620 = load i64, ptr %slot_1
  %t9621 = call i64 @s1_fn_a64_expr(i64 %t9620)
  %t9622 = load i64, ptr %slot_2
  %t9623 = add i64 0, 32
  %t9624 = call i64 @ax.mul(i64 %t9622, i64 %t9623)
  ret i64 %t9624
L2088:
  br label %L2089
L2089:
  %t9625 = load i64, ptr %slot_0
  %t9626 = call i64 @s1_fn_a64_expr(i64 %t9625)
  %t9627 = load i64, ptr %slot_1
  %t9628 = call i64 @s1_fn_a64_is_leaf(i64 %t9627)
  %t9629 = icmp ne i64 %t9628, 0
  br i1 %t9629, label %L2090, label %L2091
L2090:
  %t9630 = add i64 0, 2852127713
  %t9631 = call i64 @s1_fn_a64(i64 %t9630)
  store i64 %t9631, ptr %slot_4
  %t9632 = load i64, ptr %slot_1
  %t9633 = call i64 @s1_fn_a64_expr(i64 %t9632)
  br label %L2092
L2091:
  %t9634 = add i64 0, 4162785248
  %t9635 = call i64 @s1_fn_a64(i64 %t9634)
  store i64 %t9635, ptr %slot_5
  %t9636 = load i64, ptr %slot_1
  %t9637 = call i64 @s1_fn_a64_expr(i64 %t9636)
  %t9638 = add i64 0, 4165011425
  %t9639 = call i64 @s1_fn_a64(i64 %t9638)
  store i64 %t9639, ptr %slot_6
  br label %L2092
L2092:
  %t9640 = add i64 0, 32
  ret i64 %t9640
}

define i64 @s1_fn_a64_compare(i64 %arg_0) {
L2093:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9641 = load i64, ptr %slot_0
  %t9642 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t9641)
  %t9643 = load i64, ptr %t9642
  store i64 %t9643, ptr %slot_1
  %t9644 = load i64, ptr %slot_0
  %t9645 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t9644)
  %t9646 = load i64, ptr %t9645
  store i64 %t9646, ptr %slot_2
  %t9647 = load i64, ptr %slot_2
  %t9648 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9647)
  %t9649 = load i64, ptr %t9648
  %t9650 = add i64 0, 1
  %t9651 = icmp eq i64 %t9649, %t9650
  %t9652 = zext i1 %t9651 to i64
  %t9653 = icmp ne i64 %t9652, 0
  br i1 %t9653, label %L2094, label %L2095
L2094:
  %t9654 = load i64, ptr %slot_2
  %t9655 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9654)
  %t9656 = load i64, ptr %t9655
  %t9657 = add i64 0, 4096
  %t9658 = icmp ult i64 %t9656, %t9657
  %t9659 = zext i1 %t9658 to i64
  br label %L2095
L2095:
  %t9660 = phi i64 [ %t9652, %L2093 ], [ %t9659, %L2094 ]
  %t9661 = icmp ne i64 %t9660, 0
  br i1 %t9661, label %L2096, label %L2097
L2096:
  %t9662 = load i64, ptr %slot_1
  %t9663 = call i64 @s1_fn_a64_reg_of(i64 %t9662)
  store i64 %t9663, ptr %slot_3
  %t9664 = load i64, ptr %slot_3
  %t9665 = add i64 0, 0
  %t9666 = icmp eq i64 %t9664, %t9665
  %t9667 = zext i1 %t9666 to i64
  %t9668 = icmp ne i64 %t9667, 0
  br i1 %t9668, label %L2099, label %L2100
L2099:
  %t9669 = load i64, ptr %slot_1
  %t9670 = call i64 @s1_fn_a64_expr(i64 %t9669)
  br label %L2101
L2100:
  br label %L2101
L2101:
  %t9671 = add i64 0, 4043309087
  %t9672 = load i64, ptr %slot_3
  %t9673 = add i64 0, 32
  %t9674 = call i64 @ax.mul(i64 %t9672, i64 %t9673)
  %t9675 = call i64 @ax.add(i64 %t9671, i64 %t9674)
  %t9676 = load i64, ptr %slot_2
  %t9677 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9676)
  %t9678 = load i64, ptr %t9677
  %t9679 = add i64 0, 1024
  %t9680 = call i64 @ax.mul(i64 %t9678, i64 %t9679)
  %t9681 = call i64 @ax.add(i64 %t9675, i64 %t9680)
  %t9682 = call i64 @s1_fn_a64(i64 %t9681)
  store i64 %t9682, ptr %slot_4
  ret i64 0
L2097:
  br label %L2098
L2098:
  %t9683 = load i64, ptr %slot_1
  %t9684 = load i64, ptr %slot_2
  %t9685 = call i64 @s1_fn_a64_operands(i64 %t9683, i64 %t9684)
  store i64 %t9685, ptr %slot_5
  %t9686 = add i64 0, 3942645791
  %t9687 = load i64, ptr %slot_5
  %t9688 = add i64 0, 32
  %t9689 = call i64 @ax.div(i64 %t9687, i64 %t9688)
  %t9690 = add i64 0, 32
  %t9691 = call i64 @ax.mul(i64 %t9689, i64 %t9690)
  %t9692 = call i64 @ax.add(i64 %t9686, i64 %t9691)
  %t9693 = load i64, ptr %slot_5
  %t9694 = add i64 0, 32
  %t9695 = call i64 @ax.rem(i64 %t9693, i64 %t9694)
  %t9696 = add i64 0, 65536
  %t9697 = call i64 @ax.mul(i64 %t9695, i64 %t9696)
  %t9698 = call i64 @ax.add(i64 %t9692, i64 %t9697)
  %t9699 = call i64 @s1_fn_a64(i64 %t9698)
  store i64 %t9699, ptr %slot_6
  ret i64 0
}

define i64 @s1_fn_a64_arith(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L2102:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  %slot_14 = alloca i64
  %slot_15 = alloca i64
  %slot_16 = alloca i64
  %slot_17 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  %t9700 = load i64, ptr %slot_0
  %t9701 = add i64 0, 41
  %t9702 = icmp ule i64 %t9700, %t9701
  %t9703 = zext i1 %t9702 to i64
  %t9704 = icmp ne i64 %t9703, 0
  br i1 %t9704, label %L2103, label %L2104
L2103:
  %t9705 = load i64, ptr %slot_2
  %t9706 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9705)
  %t9707 = load i64, ptr %t9706
  %t9708 = add i64 0, 1
  %t9709 = icmp eq i64 %t9707, %t9708
  %t9710 = zext i1 %t9709 to i64
  br label %L2104
L2104:
  %t9711 = phi i64 [ %t9703, %L2102 ], [ %t9710, %L2103 ]
  %t9712 = icmp ne i64 %t9711, 0
  br i1 %t9712, label %L2105, label %L2106
L2105:
  %t9713 = load i64, ptr %slot_2
  %t9714 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9713)
  %t9715 = load i64, ptr %t9714
  %t9716 = add i64 0, 4096
  %t9717 = icmp ult i64 %t9715, %t9716
  %t9718 = zext i1 %t9717 to i64
  br label %L2106
L2106:
  %t9719 = phi i64 [ %t9711, %L2104 ], [ %t9718, %L2105 ]
  %t9720 = icmp ne i64 %t9719, 0
  br i1 %t9720, label %L2107, label %L2108
L2107:
  %t9721 = load i64, ptr %slot_1
  %t9722 = call i64 @s1_fn_a64_reg_of(i64 %t9721)
  store i64 %t9722, ptr %slot_3
  %t9723 = load i64, ptr %slot_3
  %t9724 = add i64 0, 0
  %t9725 = icmp eq i64 %t9723, %t9724
  %t9726 = zext i1 %t9725 to i64
  %t9727 = icmp ne i64 %t9726, 0
  br i1 %t9727, label %L2110, label %L2111
L2110:
  %t9728 = load i64, ptr %slot_1
  %t9729 = call i64 @s1_fn_a64_expr(i64 %t9728)
  br label %L2112
L2111:
  br label %L2112
L2112:
  %t9730 = load i64, ptr %slot_3
  %t9731 = add i64 0, 32
  %t9732 = call i64 @ax.mul(i64 %t9730, i64 %t9731)
  %t9733 = load i64, ptr %slot_2
  %t9734 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9733)
  %t9735 = load i64, ptr %t9734
  %t9736 = add i64 0, 1024
  %t9737 = call i64 @ax.mul(i64 %t9735, i64 %t9736)
  %t9738 = call i64 @ax.add(i64 %t9732, i64 %t9737)
  store i64 %t9738, ptr %slot_4
  %t9739 = load i64, ptr %slot_0
  %t9740 = add i64 0, 40
  %t9741 = icmp eq i64 %t9739, %t9740
  %t9742 = zext i1 %t9741 to i64
  %t9743 = icmp ne i64 %t9742, 0
  br i1 %t9743, label %L2113, label %L2114
L2113:
  %t9744 = add i64 0, 2969567232
  %t9745 = load i64, ptr %slot_4
  %t9746 = call i64 @ax.add(i64 %t9744, i64 %t9745)
  %t9747 = call i64 @s1_fn_a64(i64 %t9746)
  store i64 %t9747, ptr %slot_5
  %t9748 = add i64 0, 1409286147
  %t9749 = add i64 0, 0
  %t9750 = call i64 @s1_fn_a64_fault_unless(i64 %t9748, i64 %t9749)
  br label %L2115
L2114:
  %t9751 = add i64 0, 4043309056
  %t9752 = load i64, ptr %slot_4
  %t9753 = call i64 @ax.add(i64 %t9751, i64 %t9752)
  %t9754 = call i64 @s1_fn_a64(i64 %t9753)
  store i64 %t9754, ptr %slot_6
  %t9755 = add i64 0, 1409286146
  %t9756 = add i64 0, 1
  %t9757 = call i64 @s1_fn_a64_fault_unless(i64 %t9755, i64 %t9756)
  br label %L2115
L2115:
  ret i64 0
L2108:
  br label %L2109
L2109:
  %t9758 = load i64, ptr %slot_1
  %t9759 = load i64, ptr %slot_2
  %t9760 = call i64 @s1_fn_a64_operands(i64 %t9758, i64 %t9759)
  store i64 %t9760, ptr %slot_7
  %t9761 = load i64, ptr %slot_7
  %t9762 = add i64 0, 32
  %t9763 = call i64 @ax.div(i64 %t9761, i64 %t9762)
  store i64 %t9763, ptr %slot_8
  %t9764 = load i64, ptr %slot_7
  %t9765 = add i64 0, 32
  %t9766 = call i64 @ax.rem(i64 %t9764, i64 %t9765)
  store i64 %t9766, ptr %slot_9
  %t9767 = load i64, ptr %slot_8
  %t9768 = add i64 0, 32
  %t9769 = call i64 @ax.mul(i64 %t9767, i64 %t9768)
  %t9770 = load i64, ptr %slot_9
  %t9771 = add i64 0, 65536
  %t9772 = call i64 @ax.mul(i64 %t9770, i64 %t9771)
  %t9773 = call i64 @ax.add(i64 %t9769, i64 %t9772)
  store i64 %t9773, ptr %slot_10
  %t9774 = load i64, ptr %slot_0
  %t9775 = add i64 0, 40
  %t9776 = icmp eq i64 %t9774, %t9775
  %t9777 = zext i1 %t9776 to i64
  %t9778 = icmp ne i64 %t9777, 0
  br i1 %t9778, label %L2116, label %L2117
L2116:
  %t9779 = add i64 0, 2868903936
  %t9780 = load i64, ptr %slot_10
  %t9781 = call i64 @ax.add(i64 %t9779, i64 %t9780)
  %t9782 = call i64 @s1_fn_a64(i64 %t9781)
  store i64 %t9782, ptr %slot_11
  %t9783 = add i64 0, 1409286147
  %t9784 = add i64 0, 0
  %t9785 = call i64 @s1_fn_a64_fault_unless(i64 %t9783, i64 %t9784)
  br label %L2118
L2117:
  %t9786 = load i64, ptr %slot_0
  %t9787 = add i64 0, 41
  %t9788 = icmp eq i64 %t9786, %t9787
  %t9789 = zext i1 %t9788 to i64
  %t9790 = icmp ne i64 %t9789, 0
  br i1 %t9790, label %L2119, label %L2120
L2119:
  %t9791 = add i64 0, 3942645760
  %t9792 = load i64, ptr %slot_10
  %t9793 = call i64 @ax.add(i64 %t9791, i64 %t9792)
  %t9794 = call i64 @s1_fn_a64(i64 %t9793)
  store i64 %t9794, ptr %slot_12
  %t9795 = add i64 0, 1409286146
  %t9796 = add i64 0, 1
  %t9797 = call i64 @s1_fn_a64_fault_unless(i64 %t9795, i64 %t9796)
  br label %L2121
L2120:
  %t9798 = load i64, ptr %slot_0
  %t9799 = add i64 0, 42
  %t9800 = icmp eq i64 %t9798, %t9799
  %t9801 = zext i1 %t9800 to i64
  %t9802 = icmp ne i64 %t9801, 0
  br i1 %t9802, label %L2122, label %L2123
L2122:
  %t9803 = add i64 0, 2613083138
  %t9804 = load i64, ptr %slot_10
  %t9805 = call i64 @ax.add(i64 %t9803, i64 %t9804)
  %t9806 = call i64 @s1_fn_a64(i64 %t9805)
  store i64 %t9806, ptr %slot_13
  %t9807 = add i64 0, 2600500224
  %t9808 = load i64, ptr %slot_10
  %t9809 = call i64 @ax.add(i64 %t9807, i64 %t9808)
  %t9810 = call i64 @s1_fn_a64(i64 %t9809)
  store i64 %t9810, ptr %slot_14
  %t9811 = add i64 0, 3019898882
  %t9812 = add i64 0, 0
  %t9813 = call i64 @s1_fn_a64_fault_unless(i64 %t9811, i64 %t9812)
  br label %L2124
L2123:
  %t9814 = add i64 0, 3036676096
  %t9815 = load i64, ptr %slot_9
  %t9816 = call i64 @ax.add(i64 %t9814, i64 %t9815)
  %t9817 = add i64 0, 2
  %t9818 = call i64 @s1_fn_a64_fault_unless(i64 %t9816, i64 %t9817)
  %t9819 = load i64, ptr %slot_0
  %t9820 = add i64 0, 43
  %t9821 = icmp eq i64 %t9819, %t9820
  %t9822 = zext i1 %t9821 to i64
  %t9823 = icmp ne i64 %t9822, 0
  br i1 %t9823, label %L2125, label %L2126
L2125:
  %t9824 = add i64 0, 2596276224
  %t9825 = load i64, ptr %slot_10
  %t9826 = call i64 @ax.add(i64 %t9824, i64 %t9825)
  %t9827 = call i64 @s1_fn_a64(i64 %t9826)
  store i64 %t9827, ptr %slot_15
  br label %L2127
L2126:
  %t9828 = add i64 0, 2596276226
  %t9829 = load i64, ptr %slot_10
  %t9830 = call i64 @ax.add(i64 %t9828, i64 %t9829)
  %t9831 = call i64 @s1_fn_a64(i64 %t9830)
  store i64 %t9831, ptr %slot_16
  %t9832 = add i64 0, 2600501248
  %t9833 = load i64, ptr %slot_9
  %t9834 = add i64 0, 65536
  %t9835 = call i64 @ax.mul(i64 %t9833, i64 %t9834)
  %t9836 = call i64 @ax.add(i64 %t9832, i64 %t9835)
  %t9837 = load i64, ptr %slot_8
  %t9838 = add i64 0, 1024
  %t9839 = call i64 @ax.mul(i64 %t9837, i64 %t9838)
  %t9840 = call i64 @ax.add(i64 %t9836, i64 %t9839)
  %t9841 = add i64 0, 64
  %t9842 = call i64 @ax.add(i64 %t9840, i64 %t9841)
  %t9843 = call i64 @s1_fn_a64(i64 %t9842)
  store i64 %t9843, ptr %slot_17
  br label %L2127
L2127:
  br label %L2124
L2124:
  br label %L2121
L2121:
  br label %L2118
L2118:
  ret i64 0
}

define i64 @s1_fn_a64_args(i64 %arg_0) {
L2128:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9844 = load i64, ptr %slot_0
  %t9845 = call i64 @s1_fn_list_len(i64 %t9844)
  store i64 %t9845, ptr %slot_1
  %t9846 = load i64, ptr %slot_0
  store i64 %t9846, ptr %slot_2
  br label %L2129
L2129:
  %t9847 = load i64, ptr %slot_2
  %t9848 = add i64 0, 0
  %t9849 = icmp ne i64 %t9847, %t9848
  %t9850 = zext i1 %t9849 to i64
  %t9851 = icmp ne i64 %t9850, 0
  br i1 %t9851, label %L2130, label %L2131
L2130:
  %t9852 = load i64, ptr %slot_2
  %t9853 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t9852)
  %t9854 = load i64, ptr %t9853
  %t9855 = call i64 @s1_fn_a64_expr(i64 %t9854)
  %t9856 = load i64, ptr %slot_1
  %t9857 = add i64 0, 1
  %t9858 = icmp ugt i64 %t9856, %t9857
  %t9859 = zext i1 %t9858 to i64
  %t9860 = icmp ne i64 %t9859, 0
  br i1 %t9860, label %L2132, label %L2133
L2132:
  %t9861 = add i64 0, 4162785248
  %t9862 = call i64 @s1_fn_a64(i64 %t9861)
  store i64 %t9862, ptr %slot_3
  br label %L2134
L2133:
  br label %L2134
L2134:
  %t9863 = load i64, ptr %slot_2
  %t9864 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t9863)
  %t9865 = load i64, ptr %t9864
  store i64 %t9865, ptr %slot_2
  br label %L2129
L2131:
  %t9866 = load i64, ptr %slot_1
  store i64 %t9866, ptr %slot_4
  br label %L2135
L2135:
  %t9867 = load i64, ptr %slot_1
  %t9868 = add i64 0, 1
  %t9869 = icmp ugt i64 %t9867, %t9868
  %t9870 = zext i1 %t9869 to i64
  %t9871 = icmp ne i64 %t9870, 0
  br i1 %t9871, label %L2138, label %L2139
L2138:
  %t9872 = load i64, ptr %slot_4
  %t9873 = add i64 0, 0
  %t9874 = icmp ugt i64 %t9872, %t9873
  %t9875 = zext i1 %t9874 to i64
  br label %L2139
L2139:
  %t9876 = phi i64 [ %t9870, %L2135 ], [ %t9875, %L2138 ]
  %t9877 = icmp ne i64 %t9876, 0
  br i1 %t9877, label %L2136, label %L2137
L2136:
  %t9878 = load i64, ptr %slot_4
  %t9879 = add i64 0, 1
  %t9880 = call i64 @ax.sub(i64 %t9878, i64 %t9879)
  store i64 %t9880, ptr %slot_4
  %t9881 = add i64 0, 4165011424
  %t9882 = load i64, ptr %slot_4
  %t9883 = call i64 @ax.add(i64 %t9881, i64 %t9882)
  %t9884 = call i64 @s1_fn_a64(i64 %t9883)
  store i64 %t9884, ptr %slot_5
  br label %L2135
L2137:
  ret i64 0
}

define i64 @s1_fn_a64_expr(i64 %arg_0) {
L2140:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t9885 = load i64, ptr %slot_0
  %t9886 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t9885)
  %t9887 = load i64, ptr %t9886
  store i64 %t9887, ptr %slot_1
  %t9888 = load i64, ptr %slot_1
  %t9889 = add i64 0, 1
  %t9890 = icmp eq i64 %t9888, %t9889
  %t9891 = zext i1 %t9890 to i64
  %t9892 = icmp ne i64 %t9891, 0
  br i1 %t9892, label %L2142, label %L2141
L2141:
  %t9893 = load i64, ptr %slot_1
  %t9894 = add i64 0, 9
  %t9895 = icmp eq i64 %t9893, %t9894
  %t9896 = zext i1 %t9895 to i64
  br label %L2142
L2142:
  %t9897 = phi i64 [ %t9891, %L2140 ], [ %t9896, %L2141 ]
  %t9898 = icmp ne i64 %t9897, 0
  br i1 %t9898, label %L2143, label %L2144
L2143:
  %t9899 = load i64, ptr %slot_0
  %t9900 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9899)
  %t9901 = load i64, ptr %t9900
  %t9902 = call i64 @s1_fn_a64_imm(i64 %t9901)
  br label %L2145
L2144:
  %t9903 = load i64, ptr %slot_1
  %t9904 = add i64 0, 2
  %t9905 = icmp eq i64 %t9903, %t9904
  %t9906 = zext i1 %t9905 to i64
  %t9907 = icmp ne i64 %t9906, 0
  br i1 %t9907, label %L2146, label %L2147
L2146:
  %t9908 = load i64, ptr %slot_0
  %t9909 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t9908)
  %t9910 = load i64, ptr %t9909
  %t9911 = call i64 @s1_fn_a64_load_slot(i64 %t9910)
  br label %L2148
L2147:
  %t9912 = load i64, ptr %slot_1
  %t9913 = add i64 0, 6
  %t9914 = icmp eq i64 %t9912, %t9913
  %t9915 = zext i1 %t9914 to i64
  %t9916 = icmp ne i64 %t9915, 0
  br i1 %t9916, label %L2149, label %L2150
L2149:
  %t9917 = load i64, ptr %slot_0
  %t9918 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9917)
  %t9919 = load i64, ptr %t9918
  %t9920 = call i64 @s1_fn_a64_expr(i64 %t9919)
  %t9921 = add i64 0, 3527409664
  %t9922 = call i64 @s1_fn_a64(i64 %t9921)
  store i64 %t9922, ptr %slot_2
  br label %L2151
L2150:
  %t9923 = load i64, ptr %slot_1
  %t9924 = add i64 0, 3
  %t9925 = icmp eq i64 %t9923, %t9924
  %t9926 = zext i1 %t9925 to i64
  %t9927 = icmp ne i64 %t9926, 0
  br i1 %t9927, label %L2152, label %L2153
L2152:
  %t9928 = load i64, ptr %slot_0
  %t9929 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t9928)
  %t9930 = load i64, ptr %t9929
  store i64 %t9930, ptr %slot_3
  %t9931 = load i64, ptr %slot_3
  %t9932 = add i64 0, 70
  %t9933 = icmp eq i64 %t9931, %t9932
  %t9934 = zext i1 %t9933 to i64
  %t9935 = icmp ne i64 %t9934, 0
  br i1 %t9935, label %L2156, label %L2155
L2155:
  %t9936 = load i64, ptr %slot_3
  %t9937 = add i64 0, 71
  %t9938 = icmp eq i64 %t9936, %t9937
  %t9939 = zext i1 %t9938 to i64
  br label %L2156
L2156:
  %t9940 = phi i64 [ %t9934, %L2152 ], [ %t9939, %L2155 ]
  %t9941 = icmp ne i64 %t9940, 0
  br i1 %t9941, label %L2157, label %L2158
L2157:
  %t9942 = load i64, ptr %slot_0
  %t9943 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t9942)
  %t9944 = load i64, ptr %t9943
  %t9945 = call i64 @s1_fn_a64_expr(i64 %t9944)
  %t9946 = add i64 0, 3019898880
  store i64 %t9946, ptr %slot_4
  %t9947 = load i64, ptr %slot_3
  %t9948 = add i64 0, 71
  %t9949 = icmp eq i64 %t9947, %t9948
  %t9950 = zext i1 %t9949 to i64
  %t9951 = icmp ne i64 %t9950, 0
  br i1 %t9951, label %L2160, label %L2161
L2160:
  %t9952 = add i64 0, 3036676096
  store i64 %t9952, ptr %slot_4
  br label %L2162
L2161:
  br label %L2162
L2162:
  %t9953 = load i64, ptr %slot_4
  %t9954 = call i64 @s1_fn_a64(i64 %t9953)
  store i64 %t9954, ptr %slot_5
  %t9955 = load i64, ptr %slot_0
  %t9956 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t9955)
  %t9957 = load i64, ptr %t9956
  %t9958 = call i64 @s1_fn_a64_expr(i64 %t9957)
  %t9959 = load i64, ptr %slot_5
  %t9960 = call i64 @s1_fn_a64_patch(i64 %t9959)
  br label %L2159
L2158:
  %t9961 = load i64, ptr %slot_3
  %t9962 = add i64 0, 44
  %t9963 = icmp ule i64 %t9961, %t9962
  %t9964 = zext i1 %t9963 to i64
  %t9965 = icmp ne i64 %t9964, 0
  br i1 %t9965, label %L2163, label %L2164
L2163:
  %t9966 = load i64, ptr %slot_3
  %t9967 = load i64, ptr %slot_0
  %t9968 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t9967)
  %t9969 = load i64, ptr %t9968
  %t9970 = load i64, ptr %slot_0
  %t9971 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t9970)
  %t9972 = load i64, ptr %t9971
  %t9973 = call i64 @s1_fn_a64_arith(i64 %t9966, i64 %t9969, i64 %t9972)
  br label %L2165
L2164:
  %t9974 = load i64, ptr %slot_0
  %t9975 = call i64 @s1_fn_a64_compare(i64 %t9974)
  %t9976 = add i64 0, 2594113504
  %t9977 = load i64, ptr %slot_3
  %t9978 = add i64 0, 1
  %t9979 = call i64 @s1_fn_a64_condition(i64 %t9977, i64 %t9978)
  %t9980 = add i64 0, 4096
  %t9981 = call i64 @ax.mul(i64 %t9979, i64 %t9980)
  %t9982 = call i64 @ax.add(i64 %t9976, i64 %t9981)
  %t9983 = call i64 @s1_fn_a64(i64 %t9982)
  store i64 %t9983, ptr %slot_6
  br label %L2165
L2165:
  br label %L2159
L2159:
  br label %L2154
L2153:
  %t9984 = load i64, ptr %slot_1
  %t9985 = add i64 0, 4
  %t9986 = icmp eq i64 %t9984, %t9985
  %t9987 = zext i1 %t9986 to i64
  %t9988 = icmp ne i64 %t9987, 0
  br i1 %t9988, label %L2166, label %L2167
L2166:
  %t9989 = load i64, ptr %slot_0
  %t9990 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t9989)
  %t9991 = load i64, ptr %t9990
  %t9992 = call i64 @s1_fn_a64_args(i64 %t9991)
  %t9993 = add i64 0, 0
  %t9994 = call i64 @s1_fn_a64(i64 %t9993)
  %t9995 = load i64, ptr %slot_0
  %t9996 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t9995)
  %t9997 = load i64, ptr %t9996
  %t9998 = call i64 @tbl.CallSites.insert(i64 %t9994, i64 %t9997)
  store i64 %t9998, ptr %slot_7
  br label %L2168
L2167:
  %t9999 = load i64, ptr %slot_0
  %t10000 = call i64 @s1_fn_refuse_node(i64 %t9999)
  br label %L2168
L2168:
  br label %L2154
L2154:
  br label %L2151
L2151:
  br label %L2148
L2148:
  br label %L2145
L2145:
  ret i64 0
}

define i64 @s1_fn_a64_branch_false(i64 %arg_0) {
L2169:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10001 = load i64, ptr %slot_0
  %t10002 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10001)
  %t10003 = load i64, ptr %t10002
  store i64 %t10003, ptr %slot_1
  %t10004 = load i64, ptr %slot_0
  %t10005 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t10004)
  %t10006 = load i64, ptr %t10005
  %t10007 = add i64 0, 3
  %t10008 = icmp eq i64 %t10006, %t10007
  %t10009 = zext i1 %t10008 to i64
  %t10010 = icmp ne i64 %t10009, 0
  br i1 %t10010, label %L2170, label %L2171
L2170:
  %t10011 = load i64, ptr %slot_1
  %t10012 = add i64 0, 60
  %t10013 = icmp uge i64 %t10011, %t10012
  %t10014 = zext i1 %t10013 to i64
  br label %L2171
L2171:
  %t10015 = phi i64 [ %t10009, %L2169 ], [ %t10014, %L2170 ]
  %t10016 = icmp ne i64 %t10015, 0
  br i1 %t10016, label %L2172, label %L2173
L2172:
  %t10017 = load i64, ptr %slot_1
  %t10018 = add i64 0, 65
  %t10019 = icmp ule i64 %t10017, %t10018
  %t10020 = zext i1 %t10019 to i64
  br label %L2173
L2173:
  %t10021 = phi i64 [ %t10015, %L2171 ], [ %t10020, %L2172 ]
  %t10022 = icmp ne i64 %t10021, 0
  br i1 %t10022, label %L2174, label %L2175
L2174:
  %t10023 = load i64, ptr %slot_0
  %t10024 = call i64 @s1_fn_a64_compare(i64 %t10023)
  %t10025 = add i64 0, 1409286144
  %t10026 = load i64, ptr %slot_1
  %t10027 = add i64 0, 1
  %t10028 = call i64 @s1_fn_a64_condition(i64 %t10026, i64 %t10027)
  %t10029 = call i64 @ax.add(i64 %t10025, i64 %t10028)
  %t10030 = call i64 @s1_fn_a64(i64 %t10029)
  ret i64 %t10030
L2175:
  br label %L2176
L2176:
  %t10031 = load i64, ptr %slot_0
  %t10032 = call i64 @s1_fn_a64_expr(i64 %t10031)
  %t10033 = add i64 0, 3019898880
  %t10034 = call i64 @s1_fn_a64(i64 %t10033)
  ret i64 %t10034
}

define i64 @s1_fn_a64_epilogue() {
L2177:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %t10035 = add i64 0, 0
  %t10036 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t10035)
  %t10037 = load i64, ptr %t10036
  %t10038 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t10037)
  %t10039 = load i64, ptr %t10038
  store i64 %t10039, ptr %slot_0
  %t10040 = add i64 0, 2432697279
  %t10041 = call i64 @s1_fn_a64(i64 %t10040)
  store i64 %t10041, ptr %slot_1
  %t10042 = load i64, ptr %slot_0
  %t10043 = add i64 0, 6
  %t10044 = icmp ugt i64 %t10042, %t10043
  %t10045 = zext i1 %t10044 to i64
  %t10046 = icmp ne i64 %t10045, 0
  br i1 %t10046, label %L2178, label %L2179
L2178:
  %t10047 = add i64 0, 2831248377
  %t10048 = call i64 @s1_fn_a64(i64 %t10047)
  store i64 %t10048, ptr %slot_2
  br label %L2180
L2179:
  br label %L2180
L2180:
  %t10049 = load i64, ptr %slot_0
  %t10050 = add i64 0, 4
  %t10051 = icmp ugt i64 %t10049, %t10050
  %t10052 = zext i1 %t10051 to i64
  %t10053 = icmp ne i64 %t10052, 0
  br i1 %t10053, label %L2181, label %L2182
L2181:
  %t10054 = add i64 0, 2831246327
  %t10055 = call i64 @s1_fn_a64(i64 %t10054)
  store i64 %t10055, ptr %slot_3
  br label %L2183
L2182:
  br label %L2183
L2183:
  %t10056 = load i64, ptr %slot_0
  %t10057 = add i64 0, 2
  %t10058 = icmp ugt i64 %t10056, %t10057
  %t10059 = zext i1 %t10058 to i64
  %t10060 = icmp ne i64 %t10059, 0
  br i1 %t10060, label %L2184, label %L2185
L2184:
  %t10061 = add i64 0, 2831244277
  %t10062 = call i64 @s1_fn_a64(i64 %t10061)
  store i64 %t10062, ptr %slot_4
  br label %L2186
L2185:
  br label %L2186
L2186:
  %t10063 = load i64, ptr %slot_0
  %t10064 = add i64 0, 0
  %t10065 = icmp ugt i64 %t10063, %t10064
  %t10066 = zext i1 %t10065 to i64
  %t10067 = icmp ne i64 %t10066, 0
  br i1 %t10067, label %L2187, label %L2188
L2187:
  %t10068 = add i64 0, 2831242227
  %t10069 = call i64 @s1_fn_a64(i64 %t10068)
  store i64 %t10069, ptr %slot_5
  br label %L2189
L2188:
  br label %L2189
L2189:
  %t10070 = add i64 0, 2831252477
  %t10071 = call i64 @s1_fn_a64(i64 %t10070)
  store i64 %t10071, ptr %slot_6
  %t10072 = add i64 0, 3596551104
  %t10073 = call i64 @s1_fn_a64(i64 %t10072)
  store i64 %t10073, ptr %slot_7
  ret i64 0
}

define i64 @s1_fn_a64_return(i64 %arg_0) {
L2190:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10074 = load i64, ptr %slot_0
  %t10075 = add i64 0, 0
  %t10076 = icmp ne i64 %t10074, %t10075
  %t10077 = zext i1 %t10076 to i64
  %t10078 = icmp ne i64 %t10077, 0
  br i1 %t10078, label %L2191, label %L2192
L2191:
  %t10079 = load i64, ptr %slot_0
  %t10080 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t10079)
  %t10081 = load i64, ptr %t10080
  %t10082 = add i64 0, 4
  %t10083 = icmp eq i64 %t10081, %t10082
  %t10084 = zext i1 %t10083 to i64
  br label %L2192
L2192:
  %t10085 = phi i64 [ %t10077, %L2190 ], [ %t10084, %L2191 ]
  %t10086 = icmp ne i64 %t10085, 0
  br i1 %t10086, label %L2193, label %L2194
L2193:
  %t10087 = load i64, ptr %slot_0
  %t10088 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t10087)
  %t10089 = load i64, ptr %t10088
  %t10090 = add i64 0, 0
  %t10091 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t10090)
  %t10092 = load i64, ptr %t10091
  %t10093 = icmp eq i64 %t10089, %t10092
  %t10094 = zext i1 %t10093 to i64
  br label %L2194
L2194:
  %t10095 = phi i64 [ %t10085, %L2192 ], [ %t10094, %L2193 ]
  %t10096 = icmp ne i64 %t10095, 0
  br i1 %t10096, label %L2195, label %L2196
L2195:
  %t10097 = load i64, ptr %slot_0
  %t10098 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10097)
  %t10099 = load i64, ptr %t10098
  %t10100 = call i64 @s1_fn_a64_args(i64 %t10099)
  %t10101 = add i64 0, 0
  store i64 %t10101, ptr %slot_1
  br label %L2198
L2198:
  %t10102 = load i64, ptr %slot_1
  %t10103 = load i64, ptr %slot_0
  %t10104 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t10103)
  %t10105 = load i64, ptr %t10104
  %t10106 = icmp ult i64 %t10102, %t10105
  %t10107 = zext i1 %t10106 to i64
  %t10108 = icmp ne i64 %t10107, 0
  br i1 %t10108, label %L2199, label %L2200
L2199:
  %t10109 = load i64, ptr %slot_1
  %t10110 = load i64, ptr %slot_1
  %t10111 = call i64 @s1_fn_a64_store_slot(i64 %t10109, i64 %t10110)
  %t10112 = load i64, ptr %slot_1
  %t10113 = add i64 0, 1
  %t10114 = call i64 @ax.add(i64 %t10112, i64 %t10113)
  store i64 %t10114, ptr %slot_1
  br label %L2198
L2200:
  %t10115 = add i64 0, 0
  %t10116 = call ptr @ax.cell(ptr @tbl.State.col12, ptr @tbl.State.len, i64 %t10115)
  %t10117 = load i64, ptr %t10116
  %t10118 = call i64 @s1_fn_a64_jump(i64 %t10117)
  ret i64 0
L2196:
  br label %L2197
L2197:
  %t10119 = load i64, ptr %slot_0
  %t10120 = add i64 0, 0
  %t10121 = icmp ne i64 %t10119, %t10120
  %t10122 = zext i1 %t10121 to i64
  %t10123 = icmp ne i64 %t10122, 0
  br i1 %t10123, label %L2201, label %L2202
L2201:
  %t10124 = load i64, ptr %slot_0
  %t10125 = call i64 @s1_fn_a64_expr(i64 %t10124)
  br label %L2203
L2202:
  %t10126 = add i64 0, 0
  %t10127 = call i64 @s1_fn_a64_imm(i64 %t10126)
  br label %L2203
L2203:
  %t10128 = call i64 @s1_fn_a64_epilogue()
  ret i64 0
}

define i64 @s1_fn_a64_block(i64 %arg_0) {
L2204:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10129 = load i64, ptr %slot_0
  %t10130 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10129)
  %t10131 = load i64, ptr %t10130
  store i64 %t10131, ptr %slot_1
  br label %L2205
L2205:
  %t10132 = load i64, ptr %slot_1
  %t10133 = add i64 0, 0
  %t10134 = icmp ne i64 %t10132, %t10133
  %t10135 = zext i1 %t10134 to i64
  %t10136 = icmp ne i64 %t10135, 0
  br i1 %t10136, label %L2206, label %L2207
L2206:
  %t10137 = load i64, ptr %slot_1
  %t10138 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t10137)
  %t10139 = load i64, ptr %t10138
  store i64 %t10139, ptr %slot_2
  %t10140 = load i64, ptr %slot_2
  %t10141 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t10140)
  %t10142 = load i64, ptr %t10141
  store i64 %t10142, ptr %slot_3
  %t10143 = load i64, ptr %slot_3
  %t10144 = add i64 0, 10
  %t10145 = icmp eq i64 %t10143, %t10144
  %t10146 = zext i1 %t10145 to i64
  %t10147 = icmp ne i64 %t10146, 0
  br i1 %t10147, label %L2209, label %L2208
L2208:
  %t10148 = load i64, ptr %slot_3
  %t10149 = add i64 0, 11
  %t10150 = icmp eq i64 %t10148, %t10149
  %t10151 = zext i1 %t10150 to i64
  br label %L2209
L2209:
  %t10152 = phi i64 [ %t10146, %L2206 ], [ %t10151, %L2208 ]
  %t10153 = icmp ne i64 %t10152, 0
  br i1 %t10153, label %L2210, label %L2211
L2210:
  %t10154 = load i64, ptr %slot_2
  %t10155 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t10154)
  %t10156 = load i64, ptr %t10155
  %t10157 = call i64 @s1_fn_a64_expr(i64 %t10156)
  %t10158 = load i64, ptr %slot_2
  %t10159 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t10158)
  %t10160 = load i64, ptr %t10159
  %t10161 = add i64 0, 0
  %t10162 = call i64 @s1_fn_a64_store_slot(i64 %t10160, i64 %t10161)
  br label %L2212
L2211:
  %t10163 = load i64, ptr %slot_3
  %t10164 = add i64 0, 12
  %t10165 = icmp eq i64 %t10163, %t10164
  %t10166 = zext i1 %t10165 to i64
  %t10167 = icmp ne i64 %t10166, 0
  br i1 %t10167, label %L2213, label %L2214
L2213:
  %t10168 = load i64, ptr %slot_2
  %t10169 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10168)
  %t10170 = load i64, ptr %t10169
  %t10171 = call i64 @s1_fn_a64_return(i64 %t10170)
  br label %L2215
L2214:
  %t10172 = load i64, ptr %slot_3
  %t10173 = add i64 0, 13
  %t10174 = icmp eq i64 %t10172, %t10173
  %t10175 = zext i1 %t10174 to i64
  %t10176 = icmp ne i64 %t10175, 0
  br i1 %t10176, label %L2216, label %L2217
L2216:
  %t10177 = load i64, ptr %slot_2
  %t10178 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10177)
  %t10179 = load i64, ptr %t10178
  %t10180 = call i64 @s1_fn_a64_branch_false(i64 %t10179)
  store i64 %t10180, ptr %slot_4
  %t10181 = load i64, ptr %slot_2
  %t10182 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10181)
  %t10183 = load i64, ptr %t10182
  %t10184 = call i64 @s1_fn_a64_block(i64 %t10183)
  %t10185 = load i64, ptr %slot_2
  %t10186 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t10185)
  %t10187 = load i64, ptr %t10186
  %t10188 = add i64 0, 0
  %t10189 = icmp ne i64 %t10187, %t10188
  %t10190 = zext i1 %t10189 to i64
  %t10191 = icmp ne i64 %t10190, 0
  br i1 %t10191, label %L2219, label %L2220
L2219:
  %t10192 = add i64 0, 335544320
  %t10193 = call i64 @s1_fn_a64(i64 %t10192)
  store i64 %t10193, ptr %slot_5
  %t10194 = load i64, ptr %slot_4
  %t10195 = call i64 @s1_fn_a64_patch(i64 %t10194)
  %t10196 = load i64, ptr %slot_2
  %t10197 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t10196)
  %t10198 = load i64, ptr %t10197
  %t10199 = call i64 @s1_fn_a64_block(i64 %t10198)
  %t10200 = load i64, ptr %slot_5
  %t10201 = load i64, ptr @tbl.A64Words.len
  %t10202 = load i64, ptr %slot_5
  %t10203 = call i64 @ax.sub(i64 %t10201, i64 %t10202)
  %t10204 = call ptr @ax.cell(ptr @tbl.A64Words.col0, ptr @tbl.A64Words.len, i64 %t10200)
  %t10205 = load i64, ptr %t10204
  %t10206 = call i64 @ax.add(i64 %t10205, i64 %t10203)
  store i64 %t10206, ptr %t10204
  br label %L2221
L2220:
  %t10207 = load i64, ptr %slot_4
  %t10208 = call i64 @s1_fn_a64_patch(i64 %t10207)
  br label %L2221
L2221:
  br label %L2218
L2217:
  %t10209 = load i64, ptr %slot_3
  %t10210 = add i64 0, 14
  %t10211 = icmp eq i64 %t10209, %t10210
  %t10212 = zext i1 %t10211 to i64
  %t10213 = icmp ne i64 %t10212, 0
  br i1 %t10213, label %L2222, label %L2223
L2222:
  %t10214 = load i64, ptr @tbl.A64Words.len
  store i64 %t10214, ptr %slot_6
  %t10215 = load i64, ptr %slot_2
  %t10216 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10215)
  %t10217 = load i64, ptr %t10216
  %t10218 = call i64 @s1_fn_a64_branch_false(i64 %t10217)
  store i64 %t10218, ptr %slot_7
  %t10219 = load i64, ptr %slot_2
  %t10220 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10219)
  %t10221 = load i64, ptr %t10220
  %t10222 = call i64 @s1_fn_a64_block(i64 %t10221)
  %t10223 = load i64, ptr %slot_6
  %t10224 = call i64 @s1_fn_a64_jump(i64 %t10223)
  %t10225 = load i64, ptr %slot_7
  %t10226 = call i64 @s1_fn_a64_patch(i64 %t10225)
  br label %L2224
L2223:
  %t10227 = load i64, ptr %slot_3
  %t10228 = add i64 0, 15
  %t10229 = icmp eq i64 %t10227, %t10228
  %t10230 = zext i1 %t10229 to i64
  %t10231 = icmp ne i64 %t10230, 0
  br i1 %t10231, label %L2225, label %L2226
L2225:
  %t10232 = load i64, ptr %slot_2
  %t10233 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t10232)
  %t10234 = load i64, ptr %t10233
  %t10235 = call i64 @s1_fn_a64_expr(i64 %t10234)
  br label %L2227
L2226:
  %t10236 = load i64, ptr %slot_2
  %t10237 = call i64 @s1_fn_refuse_node(i64 %t10236)
  br label %L2227
L2227:
  br label %L2224
L2224:
  br label %L2218
L2218:
  br label %L2215
L2215:
  br label %L2212
L2212:
  %t10238 = load i64, ptr %slot_1
  %t10239 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t10238)
  %t10240 = load i64, ptr %t10239
  store i64 %t10240, ptr %slot_1
  br label %L2205
L2207:
  %t10241 = load i64, ptr %slot_0
  %t10242 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10241)
  %t10243 = load i64, ptr %t10242
  %t10244 = add i64 0, 0
  %t10245 = icmp ne i64 %t10243, %t10244
  %t10246 = zext i1 %t10245 to i64
  %t10247 = icmp ne i64 %t10246, 0
  br i1 %t10247, label %L2228, label %L2229
L2228:
  %t10248 = load i64, ptr %slot_0
  %t10249 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10248)
  %t10250 = load i64, ptr %t10249
  %t10251 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t10250)
  %t10252 = load i64, ptr %t10251
  %t10253 = add i64 0, 1
  %t10254 = icmp eq i64 %t10252, %t10253
  %t10255 = zext i1 %t10254 to i64
  br label %L2229
L2229:
  %t10256 = phi i64 [ %t10246, %L2207 ], [ %t10255, %L2228 ]
  %t10257 = icmp ne i64 %t10256, 0
  br i1 %t10257, label %L2230, label %L2231
L2230:
  %t10258 = load i64, ptr %slot_0
  %t10259 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10258)
  %t10260 = load i64, ptr %t10259
  %t10261 = call i64 @s1_fn_a64_expr(i64 %t10260)
  br label %L2232
L2231:
  br label %L2232
L2232:
  ret i64 0
}

define i64 @s1_fn_a64_fn(i64 %arg_0) {
L2233:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10262 = load i64, ptr %slot_0
  %t10263 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t10262)
  %t10264 = load i64, ptr %t10263
  store i64 %t10264, ptr %slot_1
  %t10265 = add i64 0, 0
  %t10266 = load i64, ptr %slot_0
  %t10267 = call ptr @ax.cell(ptr @tbl.State.col4, ptr @tbl.State.len, i64 %t10265)
  store i64 %t10266, ptr %t10267
  %t10268 = add i64 0, 2847898621
  %t10269 = call i64 @s1_fn_a64(i64 %t10268)
  store i64 %t10269, ptr %slot_2
  %t10270 = load i64, ptr %slot_1
  %t10271 = add i64 0, 0
  %t10272 = icmp ugt i64 %t10270, %t10271
  %t10273 = zext i1 %t10272 to i64
  %t10274 = icmp ne i64 %t10273, 0
  br i1 %t10274, label %L2234, label %L2235
L2234:
  %t10275 = add i64 0, 2847888371
  %t10276 = call i64 @s1_fn_a64(i64 %t10275)
  store i64 %t10276, ptr %slot_3
  br label %L2236
L2235:
  br label %L2236
L2236:
  %t10277 = load i64, ptr %slot_1
  %t10278 = add i64 0, 2
  %t10279 = icmp ugt i64 %t10277, %t10278
  %t10280 = zext i1 %t10279 to i64
  %t10281 = icmp ne i64 %t10280, 0
  br i1 %t10281, label %L2237, label %L2238
L2237:
  %t10282 = add i64 0, 2847890421
  %t10283 = call i64 @s1_fn_a64(i64 %t10282)
  store i64 %t10283, ptr %slot_4
  br label %L2239
L2238:
  br label %L2239
L2239:
  %t10284 = load i64, ptr %slot_1
  %t10285 = add i64 0, 4
  %t10286 = icmp ugt i64 %t10284, %t10285
  %t10287 = zext i1 %t10286 to i64
  %t10288 = icmp ne i64 %t10287, 0
  br i1 %t10288, label %L2240, label %L2241
L2240:
  %t10289 = add i64 0, 2847892471
  %t10290 = call i64 @s1_fn_a64(i64 %t10289)
  store i64 %t10290, ptr %slot_5
  br label %L2242
L2241:
  br label %L2242
L2242:
  %t10291 = load i64, ptr %slot_1
  %t10292 = add i64 0, 6
  %t10293 = icmp ugt i64 %t10291, %t10292
  %t10294 = zext i1 %t10293 to i64
  %t10295 = icmp ne i64 %t10294, 0
  br i1 %t10295, label %L2243, label %L2244
L2243:
  %t10296 = add i64 0, 2847894521
  %t10297 = call i64 @s1_fn_a64(i64 %t10296)
  store i64 %t10297, ptr %slot_6
  br label %L2245
L2244:
  br label %L2245
L2245:
  %t10298 = add i64 0, 2432697341
  %t10299 = call i64 @s1_fn_a64(i64 %t10298)
  store i64 %t10299, ptr %slot_7
  %t10300 = load i64, ptr %slot_1
  %t10301 = add i64 0, 8
  %t10302 = icmp ugt i64 %t10300, %t10301
  %t10303 = zext i1 %t10302 to i64
  %t10304 = icmp ne i64 %t10303, 0
  br i1 %t10304, label %L2246, label %L2247
L2246:
  %t10305 = add i64 0, 3506439167
  %t10306 = load i64, ptr %slot_1
  %t10307 = add i64 0, 8
  %t10308 = call i64 @ax.sub(i64 %t10306, i64 %t10307)
  %t10309 = add i64 0, 8
  %t10310 = call i64 @ax.mul(i64 %t10308, i64 %t10309)
  %t10311 = add i64 0, 15
  %t10312 = call i64 @ax.add(i64 %t10310, i64 %t10311)
  %t10313 = add i64 0, 16
  %t10314 = call i64 @ax.div(i64 %t10312, i64 %t10313)
  %t10315 = add i64 0, 16
  %t10316 = call i64 @ax.mul(i64 %t10314, i64 %t10315)
  %t10317 = add i64 0, 1024
  %t10318 = call i64 @ax.mul(i64 %t10316, i64 %t10317)
  %t10319 = call i64 @ax.add(i64 %t10305, i64 %t10318)
  %t10320 = call i64 @s1_fn_a64(i64 %t10319)
  store i64 %t10320, ptr %slot_8
  br label %L2248
L2247:
  br label %L2248
L2248:
  %t10321 = add i64 0, 0
  store i64 %t10321, ptr %slot_9
  br label %L2249
L2249:
  %t10322 = load i64, ptr %slot_9
  %t10323 = load i64, ptr %slot_0
  %t10324 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t10323)
  %t10325 = load i64, ptr %t10324
  %t10326 = icmp ult i64 %t10322, %t10325
  %t10327 = zext i1 %t10326 to i64
  %t10328 = icmp ne i64 %t10327, 0
  br i1 %t10328, label %L2250, label %L2251
L2250:
  %t10329 = load i64, ptr %slot_9
  %t10330 = load i64, ptr %slot_9
  %t10331 = call i64 @s1_fn_a64_store_slot(i64 %t10329, i64 %t10330)
  %t10332 = load i64, ptr %slot_9
  %t10333 = add i64 0, 1
  %t10334 = call i64 @ax.add(i64 %t10332, i64 %t10333)
  store i64 %t10334, ptr %slot_9
  br label %L2249
L2251:
  %t10335 = add i64 0, 0
  %t10336 = load i64, ptr @tbl.A64Words.len
  %t10337 = call ptr @ax.cell(ptr @tbl.State.col12, ptr @tbl.State.len, i64 %t10335)
  store i64 %t10336, ptr %t10337
  %t10338 = load i64, ptr %slot_0
  %t10339 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t10338)
  %t10340 = load i64, ptr %t10339
  store i64 %t10340, ptr %slot_10
  br label %L2252
L2252:
  %t10341 = load i64, ptr %slot_10
  %t10342 = add i64 0, 0
  %t10343 = icmp ne i64 %t10341, %t10342
  %t10344 = zext i1 %t10343 to i64
  %t10345 = icmp ne i64 %t10344, 0
  br i1 %t10345, label %L2253, label %L2254
L2253:
  %t10346 = load i64, ptr %slot_10
  %t10347 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t10346)
  %t10348 = load i64, ptr %t10347
  %t10349 = call i64 @s1_fn_a64_expr(i64 %t10348)
  %t10350 = add i64 0, 3036676096
  %t10351 = add i64 0, 3
  %t10352 = call i64 @s1_fn_a64_fault_unless(i64 %t10350, i64 %t10351)
  %t10353 = load i64, ptr %slot_10
  %t10354 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t10353)
  %t10355 = load i64, ptr %t10354
  store i64 %t10355, ptr %slot_10
  br label %L2252
L2254:
  %t10356 = load i64, ptr %slot_0
  %t10357 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t10356)
  %t10358 = load i64, ptr %t10357
  store i64 %t10358, ptr %slot_11
  %t10359 = load i64, ptr %slot_11
  %t10360 = call i64 @s1_fn_a64_block(i64 %t10359)
  %t10361 = load i64, ptr %slot_0
  %t10362 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t10361)
  %t10363 = load i64, ptr %t10362
  %t10364 = add i64 0, 1
  %t10365 = icmp eq i64 %t10363, %t10364
  %t10366 = zext i1 %t10365 to i64
  %t10367 = icmp ne i64 %t10366, 0
  br i1 %t10367, label %L2255, label %L2256
L2255:
  %t10368 = add i64 0, 0
  %t10369 = call i64 @s1_fn_a64_return(i64 %t10368)
  br label %L2257
L2256:
  %t10370 = load i64, ptr %slot_11
  %t10371 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t10370)
  %t10372 = load i64, ptr %t10371
  %t10373 = call i64 @s1_fn_a64_return(i64 %t10372)
  br label %L2257
L2257:
  ret i64 0
}

define i64 @s1_fn_fault_message(i64 %arg_0) {
L2258:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10374 = load i64, ptr %slot_0
  %t10375 = add i64 0, 0
  %t10376 = icmp eq i64 %t10374, %t10375
  %t10377 = zext i1 %t10376 to i64
  %t10378 = icmp ne i64 %t10377, 0
  br i1 %t10378, label %L2259, label %L2260
L2259:
  %t10379 = ptrtoint ptr @.str.778 to i64
  ret i64 %t10379
L2260:
  br label %L2261
L2261:
  %t10380 = load i64, ptr %slot_0
  %t10381 = add i64 0, 1
  %t10382 = icmp eq i64 %t10380, %t10381
  %t10383 = zext i1 %t10382 to i64
  %t10384 = icmp ne i64 %t10383, 0
  br i1 %t10384, label %L2262, label %L2263
L2262:
  %t10385 = ptrtoint ptr @.str.779 to i64
  ret i64 %t10385
L2263:
  br label %L2264
L2264:
  %t10386 = load i64, ptr %slot_0
  %t10387 = add i64 0, 2
  %t10388 = icmp eq i64 %t10386, %t10387
  %t10389 = zext i1 %t10388 to i64
  %t10390 = icmp ne i64 %t10389, 0
  br i1 %t10390, label %L2265, label %L2266
L2265:
  %t10391 = ptrtoint ptr @.str.780 to i64
  ret i64 %t10391
L2266:
  br label %L2267
L2267:
  %t10392 = ptrtoint ptr @.str.781 to i64
  ret i64 %t10392
}

define i64 @s1_fn_fault_status(i64 %arg_0) {
L2268:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10393 = load i64, ptr %slot_0
  %t10394 = add i64 0, 3
  %t10395 = icmp eq i64 %t10393, %t10394
  %t10396 = zext i1 %t10395 to i64
  %t10397 = icmp ne i64 %t10396, 0
  br i1 %t10397, label %L2269, label %L2270
L2269:
  %t10398 = add i64 0, 102
  ret i64 %t10398
L2270:
  br label %L2271
L2271:
  %t10399 = add i64 0, 101
  ret i64 %t10399
}

define i64 @s1_fn_a64_text(i64 %arg_0) {
L2272:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10400 = add i64 0, 0
  store i64 %t10400, ptr %slot_1
  br label %L2273
L2273:
  %t10401 = load i64, ptr %slot_1
  %t10402 = load i64, ptr %slot_0
  %t10403 = inttoptr i64 %t10402 to ptr
  %t10404 = call i64 @axiom_str_len(ptr %t10403)
  %t10405 = icmp ult i64 %t10401, %t10404
  %t10406 = zext i1 %t10405 to i64
  %t10407 = icmp ne i64 %t10406, 0
  br i1 %t10407, label %L2274, label %L2275
L2274:
  %t10408 = load i64, ptr %slot_0
  %t10409 = load i64, ptr %slot_1
  %t10410 = inttoptr i64 %t10408 to ptr
  %t10411 = call i64 @axiom_str_byte_at(ptr %t10410, i64 %t10409)
  %t10412 = load i64, ptr %slot_0
  %t10413 = load i64, ptr %slot_1
  %t10414 = add i64 0, 1
  %t10415 = call i64 @ax.add(i64 %t10413, i64 %t10414)
  %t10416 = inttoptr i64 %t10412 to ptr
  %t10417 = call i64 @axiom_str_byte_at(ptr %t10416, i64 %t10415)
  %t10418 = add i64 0, 256
  %t10419 = call i64 @ax.mul(i64 %t10417, i64 %t10418)
  %t10420 = call i64 @ax.add(i64 %t10411, i64 %t10419)
  %t10421 = load i64, ptr %slot_0
  %t10422 = load i64, ptr %slot_1
  %t10423 = add i64 0, 2
  %t10424 = call i64 @ax.add(i64 %t10422, i64 %t10423)
  %t10425 = inttoptr i64 %t10421 to ptr
  %t10426 = call i64 @axiom_str_byte_at(ptr %t10425, i64 %t10424)
  %t10427 = add i64 0, 65536
  %t10428 = call i64 @ax.mul(i64 %t10426, i64 %t10427)
  %t10429 = call i64 @ax.add(i64 %t10420, i64 %t10428)
  %t10430 = load i64, ptr %slot_0
  %t10431 = load i64, ptr %slot_1
  %t10432 = add i64 0, 3
  %t10433 = call i64 @ax.add(i64 %t10431, i64 %t10432)
  %t10434 = inttoptr i64 %t10430 to ptr
  %t10435 = call i64 @axiom_str_byte_at(ptr %t10434, i64 %t10433)
  %t10436 = add i64 0, 16777216
  %t10437 = call i64 @ax.mul(i64 %t10435, i64 %t10436)
  %t10438 = call i64 @ax.add(i64 %t10429, i64 %t10437)
  %t10439 = call i64 @s1_fn_a64(i64 %t10438)
  store i64 %t10439, ptr %slot_2
  %t10440 = load i64, ptr %slot_1
  %t10441 = add i64 0, 4
  %t10442 = call i64 @ax.add(i64 %t10440, i64 %t10441)
  store i64 %t10442, ptr %slot_1
  br label %L2273
L2275:
  ret i64 0
}

define i64 @s1_fn_a64_fault_stub(i64 %arg_0) {
L2276:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10443 = load i64, ptr %slot_0
  %t10444 = call i64 @s1_fn_fault_message(i64 %t10443)
  store i64 %t10444, ptr %slot_1
  %t10445 = add i64 0, 268435457
  %t10446 = add i64 0, 8
  %t10447 = add i64 0, 32
  %t10448 = call i64 @ax.mul(i64 %t10446, i64 %t10447)
  %t10449 = call i64 @ax.add(i64 %t10445, i64 %t10448)
  %t10450 = call i64 @s1_fn_a64(i64 %t10449)
  store i64 %t10450, ptr %slot_2
  %t10451 = add i64 0, 3531603970
  %t10452 = load i64, ptr %slot_1
  %t10453 = inttoptr i64 %t10452 to ptr
  %t10454 = call i64 @axiom_str_len(ptr %t10453)
  %t10455 = add i64 0, 32
  %t10456 = call i64 @ax.mul(i64 %t10454, i64 %t10455)
  %t10457 = call i64 @ax.add(i64 %t10451, i64 %t10456)
  %t10458 = call i64 @s1_fn_a64(i64 %t10457)
  store i64 %t10458, ptr %slot_3
  %t10459 = add i64 0, 3531603968
  %t10460 = add i64 0, 2
  %t10461 = add i64 0, 32
  %t10462 = call i64 @ax.mul(i64 %t10460, i64 %t10461)
  %t10463 = call i64 @ax.add(i64 %t10459, i64 %t10462)
  %t10464 = call i64 @s1_fn_a64(i64 %t10463)
  store i64 %t10464, ptr %slot_4
  %t10465 = add i64 0, 3531604112
  %t10466 = call i64 @s1_fn_a64(i64 %t10465)
  store i64 %t10466, ptr %slot_5
  %t10467 = add i64 0, 3556773889
  %t10468 = call i64 @s1_fn_a64(i64 %t10467)
  store i64 %t10468, ptr %slot_6
  %t10469 = add i64 0, 3531603968
  %t10470 = load i64, ptr %slot_0
  %t10471 = call i64 @s1_fn_fault_status(i64 %t10470)
  %t10472 = add i64 0, 32
  %t10473 = call i64 @ax.mul(i64 %t10471, i64 %t10472)
  %t10474 = call i64 @ax.add(i64 %t10469, i64 %t10473)
  %t10475 = call i64 @s1_fn_a64(i64 %t10474)
  store i64 %t10475, ptr %slot_7
  %t10476 = add i64 0, 3531604016
  %t10477 = call i64 @s1_fn_a64(i64 %t10476)
  store i64 %t10477, ptr %slot_8
  %t10478 = add i64 0, 3556773889
  %t10479 = call i64 @s1_fn_a64(i64 %t10478)
  store i64 %t10479, ptr %slot_9
  %t10480 = load i64, ptr %slot_1
  %t10481 = call i64 @s1_fn_a64_text(i64 %t10480)
  ret i64 0
}

define i64 @s1_fn_out_u32le(i64 %arg_0) {
L2277:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10482 = load i64, ptr %slot_0
  %t10483 = add i64 0, 256
  %t10484 = call i64 @ax.rem(i64 %t10482, i64 %t10483)
  call void @axiom_out_byte(i64 %t10484)
  %t10485 = load i64, ptr %slot_0
  %t10486 = add i64 0, 256
  %t10487 = call i64 @ax.div(i64 %t10485, i64 %t10486)
  %t10488 = add i64 0, 256
  %t10489 = call i64 @ax.rem(i64 %t10487, i64 %t10488)
  call void @axiom_out_byte(i64 %t10489)
  %t10490 = load i64, ptr %slot_0
  %t10491 = add i64 0, 65536
  %t10492 = call i64 @ax.div(i64 %t10490, i64 %t10491)
  %t10493 = add i64 0, 256
  %t10494 = call i64 @ax.rem(i64 %t10492, i64 %t10493)
  call void @axiom_out_byte(i64 %t10494)
  %t10495 = load i64, ptr %slot_0
  %t10496 = add i64 0, 16777216
  %t10497 = call i64 @ax.div(i64 %t10495, i64 %t10496)
  %t10498 = add i64 0, 256
  %t10499 = call i64 @ax.rem(i64 %t10497, i64 %t10498)
  call void @axiom_out_byte(i64 %t10499)
  ret i64 0
}

define i64 @s1_fn_out_u64le(i64 %arg_0) {
L2278:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10500 = load i64, ptr %slot_0
  %t10501 = add i64 0, 4294967296
  %t10502 = call i64 @ax.rem(i64 %t10500, i64 %t10501)
  %t10503 = call i64 @s1_fn_out_u32le(i64 %t10502)
  %t10504 = load i64, ptr %slot_0
  %t10505 = add i64 0, 4294967296
  %t10506 = call i64 @ax.div(i64 %t10504, i64 %t10505)
  %t10507 = call i64 @s1_fn_out_u32le(i64 %t10506)
  ret i64 0
}

define i64 @s1_fn_out_padded_str(i64 %arg_0, i64 %arg_1) {
L2279:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t10508 = load i64, ptr %slot_0
  %t10509 = inttoptr i64 %t10508 to ptr
  call void @axiom_out_str(ptr %t10509)
  %t10510 = load i64, ptr %slot_0
  %t10511 = inttoptr i64 %t10510 to ptr
  %t10512 = call i64 @axiom_str_len(ptr %t10511)
  store i64 %t10512, ptr %slot_2
  br label %L2280
L2280:
  %t10513 = load i64, ptr %slot_2
  %t10514 = load i64, ptr %slot_1
  %t10515 = icmp ult i64 %t10513, %t10514
  %t10516 = zext i1 %t10515 to i64
  %t10517 = icmp ne i64 %t10516, 0
  br i1 %t10517, label %L2281, label %L2282
L2281:
  %t10518 = add i64 0, 0
  call void @axiom_out_byte(i64 %t10518)
  %t10519 = load i64, ptr %slot_2
  %t10520 = add i64 0, 1
  %t10521 = call i64 @ax.add(i64 %t10519, i64 %t10520)
  store i64 %t10521, ptr %slot_2
  br label %L2280
L2282:
  ret i64 0
}

define i64 @s1_fn_a64_code() {
L2283:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  %slot_10 = alloca i64
  %slot_11 = alloca i64
  %slot_12 = alloca i64
  %slot_13 = alloca i64
  %slot_14 = alloca i64
  %slot_15 = alloca i64
  %slot_16 = alloca i64
  %slot_17 = alloca i64
  %slot_18 = alloca i64
  %slot_19 = alloca i64
  %slot_20 = alloca i64
  %slot_21 = alloca i64
  %slot_22 = alloca i64
  %slot_23 = alloca i64
  %slot_24 = alloca i64
  %slot_25 = alloca i64
  %slot_26 = alloca i64
  %slot_27 = alloca i64
  %slot_28 = alloca i64
  %slot_29 = alloca i64
  %slot_30 = alloca i64
  %slot_31 = alloca i64
  %slot_32 = alloca i64
  store i64 0, ptr @tbl.A64Words.len
  store i64 0, ptr @tbl.FnOffsets.len
  store i64 0, ptr @tbl.CallSites.len
  %t10522 = add i64 0, 0
  %t10523 = call i64 @s1_fn_a64(i64 %t10522)
  %t10524 = call i64 @s1_fn_find_main()
  %t10525 = call i64 @tbl.CallSites.insert(i64 %t10523, i64 %t10524)
  store i64 %t10525, ptr %slot_0
  %t10526 = add i64 0, 2852127731
  %t10527 = call i64 @s1_fn_a64(i64 %t10526)
  store i64 %t10527, ptr %slot_1
  %t10528 = add i64 0, 3506471935
  %t10529 = call i64 @s1_fn_a64(i64 %t10528)
  store i64 %t10529, ptr %slot_2
  %t10530 = add i64 0, 3531604000
  %t10531 = call i64 @s1_fn_a64(i64 %t10530)
  store i64 %t10531, ptr %slot_3
  %t10532 = add i64 0, 268435457
  %t10533 = add i64 0, 23
  %t10534 = add i64 0, 32
  %t10535 = call i64 @ax.mul(i64 %t10533, i64 %t10534)
  %t10536 = call i64 @ax.add(i64 %t10532, i64 %t10535)
  %t10537 = call i64 @s1_fn_a64(i64 %t10536)
  store i64 %t10537, ptr %slot_4
  %t10538 = add i64 0, 3531603970
  %t10539 = add i64 0, 21
  %t10540 = add i64 0, 32
  %t10541 = call i64 @ax.mul(i64 %t10539, i64 %t10540)
  %t10542 = call i64 @ax.add(i64 %t10538, i64 %t10541)
  %t10543 = call i64 @s1_fn_a64(i64 %t10542)
  store i64 %t10543, ptr %slot_5
  %t10544 = add i64 0, 3531604112
  %t10545 = call i64 @s1_fn_a64(i64 %t10544)
  store i64 %t10545, ptr %slot_6
  %t10546 = add i64 0, 3556773889
  %t10547 = call i64 @s1_fn_a64(i64 %t10546)
  store i64 %t10547, ptr %slot_7
  %t10548 = add i64 0, 2432730103
  %t10549 = call i64 @s1_fn_a64(i64 %t10548)
  store i64 %t10549, ptr %slot_8
  %t10550 = add i64 0, 2853635064
  %t10551 = call i64 @s1_fn_a64(i64 %t10550)
  store i64 %t10551, ptr %slot_9
  %t10552 = add i64 0, 3531604310
  %t10553 = call i64 @s1_fn_a64(i64 %t10552)
  store i64 %t10553, ptr %slot_10
  %t10554 = add i64 0, 941620982
  %t10555 = call i64 @s1_fn_a64(i64 %t10554)
  store i64 %t10555, ptr %slot_11
  %t10556 = add i64 0, 3531604308
  %t10557 = call i64 @s1_fn_a64(i64 %t10556)
  store i64 %t10557, ptr %slot_12
  %t10558 = add i64 0, 2597587573
  %t10559 = call i64 @s1_fn_a64(i64 %t10558)
  store i64 %t10559, ptr %slot_13
  %t10560 = add i64 0, 2601832118
  %t10561 = call i64 @s1_fn_a64(i64 %t10560)
  store i64 %t10561, ptr %slot_14
  %t10562 = add i64 0, 2432746198
  %t10563 = call i64 @s1_fn_a64(i64 %t10562)
  store i64 %t10563, ptr %slot_15
  %t10564 = add i64 0, 941620982
  %t10565 = call i64 @s1_fn_a64(i64 %t10564)
  store i64 %t10565, ptr %slot_16
  %t10566 = add i64 0, 2853503987
  %t10567 = call i64 @s1_fn_a64(i64 %t10566)
  store i64 %t10567, ptr %slot_17
  %t10568 = add i64 0, 3053453171
  %t10569 = call i64 @s1_fn_a64(i64 %t10568)
  store i64 %t10569, ptr %slot_18
  %t10570 = add i64 0, 3531604000
  %t10571 = call i64 @s1_fn_a64(i64 %t10570)
  store i64 %t10571, ptr %slot_19
  %t10572 = add i64 0, 2853635041
  %t10573 = call i64 @s1_fn_a64(i64 %t10572)
  store i64 %t10573, ptr %slot_20
  %t10574 = add i64 0, 3407282946
  %t10575 = call i64 @s1_fn_a64(i64 %t10574)
  store i64 %t10575, ptr %slot_21
  %t10576 = add i64 0, 3531604112
  %t10577 = call i64 @s1_fn_a64(i64 %t10576)
  store i64 %t10577, ptr %slot_22
  %t10578 = add i64 0, 3556773889
  %t10579 = call i64 @s1_fn_a64(i64 %t10578)
  store i64 %t10579, ptr %slot_23
  %t10580 = add i64 0, 3531603968
  %t10581 = call i64 @s1_fn_a64(i64 %t10580)
  store i64 %t10581, ptr %slot_24
  %t10582 = add i64 0, 3531604016
  %t10583 = call i64 @s1_fn_a64(i64 %t10582)
  store i64 %t10583, ptr %slot_25
  %t10584 = add i64 0, 3556773889
  %t10585 = call i64 @s1_fn_a64(i64 %t10584)
  store i64 %t10585, ptr %slot_26
  %t10586 = ptrtoint ptr @.str.782 to i64
  %t10587 = call i64 @s1_fn_a64_text(i64 %t10586)
  %t10588 = add i64 0, 0
  store i64 %t10588, ptr %slot_27
  br label %L2284
L2284:
  %t10589 = load i64, ptr %slot_27
  %t10590 = load i64, ptr @tbl.Fns.len
  %t10591 = icmp ult i64 %t10589, %t10590
  %t10592 = zext i1 %t10591 to i64
  %t10593 = icmp ne i64 %t10592, 0
  br i1 %t10593, label %L2285, label %L2286
L2285:
  %t10594 = load i64, ptr @tbl.A64Words.len
  %t10595 = call i64 @tbl.FnOffsets.insert(i64 %t10594)
  store i64 %t10595, ptr %slot_28
  %t10596 = load i64, ptr %slot_27
  %t10597 = call i64 @s1_fn_a64_fn(i64 %t10596)
  %t10598 = load i64, ptr %slot_27
  %t10599 = add i64 0, 1
  %t10600 = call i64 @ax.add(i64 %t10598, i64 %t10599)
  store i64 %t10600, ptr %slot_27
  br label %L2284
L2286:
  %t10601 = add i64 0, 0
  store i64 %t10601, ptr %slot_29
  br label %L2287
L2287:
  %t10602 = load i64, ptr %slot_29
  %t10603 = add i64 0, 4
  %t10604 = icmp ult i64 %t10602, %t10603
  %t10605 = zext i1 %t10604 to i64
  %t10606 = icmp ne i64 %t10605, 0
  br i1 %t10606, label %L2288, label %L2289
L2288:
  %t10607 = load i64, ptr @tbl.A64Words.len
  %t10608 = call i64 @tbl.FnOffsets.insert(i64 %t10607)
  store i64 %t10608, ptr %slot_30
  %t10609 = load i64, ptr %slot_29
  %t10610 = call i64 @s1_fn_a64_fault_stub(i64 %t10609)
  %t10611 = load i64, ptr %slot_29
  %t10612 = add i64 0, 1
  %t10613 = call i64 @ax.add(i64 %t10611, i64 %t10612)
  store i64 %t10613, ptr %slot_29
  br label %L2287
L2289:
  %t10614 = load i64, ptr @tbl.A64Words.len
  %t10615 = add i64 0, 262000
  %t10616 = icmp ugt i64 %t10614, %t10615
  %t10617 = zext i1 %t10616 to i64
  %t10618 = icmp ne i64 %t10617, 0
  br i1 %t10618, label %L2290, label %L2291
L2290:
  %t10619 = add i64 0, 0
  %t10620 = ptrtoint ptr @.str.783 to i64
  %t10621 = call i64 @s1_fn_refuse_at(i64 %t10619, i64 %t10620)
  br label %L2292
L2291:
  br label %L2292
L2292:
  %t10622 = add i64 0, 0
  store i64 %t10622, ptr %slot_31
  br label %L2293
L2293:
  %t10623 = load i64, ptr %slot_31
  %t10624 = load i64, ptr @tbl.CallSites.len
  %t10625 = icmp ult i64 %t10623, %t10624
  %t10626 = zext i1 %t10625 to i64
  %t10627 = icmp ne i64 %t10626, 0
  br i1 %t10627, label %L2294, label %L2295
L2294:
  %t10628 = load i64, ptr %slot_31
  %t10629 = call ptr @ax.cell(ptr @tbl.CallSites.col0, ptr @tbl.CallSites.len, i64 %t10628)
  %t10630 = load i64, ptr %t10629
  store i64 %t10630, ptr %slot_32
  %t10631 = load i64, ptr %slot_32
  %t10632 = add i64 0, 2483027968
  %t10633 = load i64, ptr %slot_32
  %t10634 = load i64, ptr %slot_31
  %t10635 = call ptr @ax.cell(ptr @tbl.CallSites.col1, ptr @tbl.CallSites.len, i64 %t10634)
  %t10636 = load i64, ptr %t10635
  %t10637 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t10636)
  %t10638 = load i64, ptr %t10637
  %t10639 = add i64 0, 67108864
  %t10640 = call i64 @s1_fn_a64_distance(i64 %t10633, i64 %t10638, i64 %t10639)
  %t10641 = call i64 @ax.add(i64 %t10632, i64 %t10640)
  %t10642 = call ptr @ax.cell(ptr @tbl.A64Words.col0, ptr @tbl.A64Words.len, i64 %t10631)
  store i64 %t10641, ptr %t10642
  %t10643 = load i64, ptr %slot_31
  %t10644 = add i64 0, 1
  %t10645 = call i64 @ax.add(i64 %t10643, i64 %t10644)
  store i64 %t10645, ptr %slot_31
  br label %L2293
L2295:
  ret i64 0
}

define i64 @s1_fn_emit_arm64_macho() {
L2296:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %t10646 = call i64 @s1_fn_a64_code()
  %t10647 = load i64, ptr @tbl.A64Words.len
  %t10648 = add i64 0, 4
  %t10649 = call i64 @ax.mul(i64 %t10647, i64 %t10648)
  store i64 %t10649, ptr %slot_0
  %t10650 = add i64 0, 1024
  store i64 %t10650, ptr %slot_1
  %t10651 = add i64 0, 4294967296
  store i64 %t10651, ptr %slot_2
  %t10652 = add i64 0, 16384
  store i64 %t10652, ptr %slot_3
  %t10653 = load i64, ptr %slot_1
  %t10654 = load i64, ptr %slot_0
  %t10655 = call i64 @ax.add(i64 %t10653, i64 %t10654)
  %t10656 = load i64, ptr %slot_3
  %t10657 = call i64 @ax.add(i64 %t10655, i64 %t10656)
  %t10658 = add i64 0, 1
  %t10659 = call i64 @ax.sub(i64 %t10657, i64 %t10658)
  %t10660 = load i64, ptr %slot_3
  %t10661 = call i64 @ax.div(i64 %t10659, i64 %t10660)
  %t10662 = load i64, ptr %slot_3
  %t10663 = call i64 @ax.mul(i64 %t10661, i64 %t10662)
  store i64 %t10663, ptr %slot_4
  %t10664 = load i64, ptr %slot_4
  %t10665 = add i64 0, 4096
  %t10666 = call i64 @ax.div(i64 %t10664, i64 %t10665)
  store i64 %t10666, ptr %slot_5
  %t10667 = add i64 0, 118
  %t10668 = load i64, ptr %slot_5
  %t10669 = add i64 0, 32
  %t10670 = call i64 @ax.mul(i64 %t10668, i64 %t10669)
  %t10671 = call i64 @ax.add(i64 %t10667, i64 %t10670)
  store i64 %t10671, ptr %slot_6
  call void @axiom_out_reset()
  %t10672 = add i64 0, 4277009103
  %t10673 = call i64 @s1_fn_out_u32le(i64 %t10672)
  %t10674 = add i64 0, 16777228
  %t10675 = call i64 @s1_fn_out_u32le(i64 %t10674)
  %t10676 = add i64 0, 0
  %t10677 = call i64 @s1_fn_out_u32le(i64 %t10676)
  %t10678 = add i64 0, 2
  %t10679 = call i64 @s1_fn_out_u32le(i64 %t10678)
  %t10680 = add i64 0, 8
  %t10681 = call i64 @s1_fn_out_u32le(i64 %t10680)
  %t10682 = add i64 0, 448
  %t10683 = call i64 @s1_fn_out_u32le(i64 %t10682)
  %t10684 = add i64 0, 2097285
  %t10685 = call i64 @s1_fn_out_u32le(i64 %t10684)
  %t10686 = add i64 0, 0
  %t10687 = call i64 @s1_fn_out_u32le(i64 %t10686)
  %t10688 = add i64 0, 25
  %t10689 = call i64 @s1_fn_out_u32le(i64 %t10688)
  %t10690 = add i64 0, 72
  %t10691 = call i64 @s1_fn_out_u32le(i64 %t10690)
  %t10692 = ptrtoint ptr @.str.784 to i64
  %t10693 = add i64 0, 16
  %t10694 = call i64 @s1_fn_out_padded_str(i64 %t10692, i64 %t10693)
  %t10695 = add i64 0, 0
  %t10696 = call i64 @s1_fn_out_u64le(i64 %t10695)
  %t10697 = load i64, ptr %slot_2
  %t10698 = call i64 @s1_fn_out_u64le(i64 %t10697)
  %t10699 = add i64 0, 0
  %t10700 = call i64 @s1_fn_out_u64le(i64 %t10699)
  %t10701 = add i64 0, 0
  %t10702 = call i64 @s1_fn_out_u64le(i64 %t10701)
  %t10703 = add i64 0, 0
  %t10704 = call i64 @s1_fn_out_u32le(i64 %t10703)
  %t10705 = add i64 0, 0
  %t10706 = call i64 @s1_fn_out_u32le(i64 %t10705)
  %t10707 = add i64 0, 0
  %t10708 = call i64 @s1_fn_out_u32le(i64 %t10707)
  %t10709 = add i64 0, 0
  %t10710 = call i64 @s1_fn_out_u32le(i64 %t10709)
  %t10711 = add i64 0, 25
  %t10712 = call i64 @s1_fn_out_u32le(i64 %t10711)
  %t10713 = add i64 0, 152
  %t10714 = call i64 @s1_fn_out_u32le(i64 %t10713)
  %t10715 = ptrtoint ptr @.str.785 to i64
  %t10716 = add i64 0, 16
  %t10717 = call i64 @s1_fn_out_padded_str(i64 %t10715, i64 %t10716)
  %t10718 = load i64, ptr %slot_2
  %t10719 = call i64 @s1_fn_out_u64le(i64 %t10718)
  %t10720 = load i64, ptr %slot_4
  %t10721 = call i64 @s1_fn_out_u64le(i64 %t10720)
  %t10722 = add i64 0, 0
  %t10723 = call i64 @s1_fn_out_u64le(i64 %t10722)
  %t10724 = load i64, ptr %slot_4
  %t10725 = call i64 @s1_fn_out_u64le(i64 %t10724)
  %t10726 = add i64 0, 5
  %t10727 = call i64 @s1_fn_out_u32le(i64 %t10726)
  %t10728 = add i64 0, 5
  %t10729 = call i64 @s1_fn_out_u32le(i64 %t10728)
  %t10730 = add i64 0, 1
  %t10731 = call i64 @s1_fn_out_u32le(i64 %t10730)
  %t10732 = add i64 0, 0
  %t10733 = call i64 @s1_fn_out_u32le(i64 %t10732)
  %t10734 = ptrtoint ptr @.str.786 to i64
  %t10735 = add i64 0, 16
  %t10736 = call i64 @s1_fn_out_padded_str(i64 %t10734, i64 %t10735)
  %t10737 = ptrtoint ptr @.str.787 to i64
  %t10738 = add i64 0, 16
  %t10739 = call i64 @s1_fn_out_padded_str(i64 %t10737, i64 %t10738)
  %t10740 = load i64, ptr %slot_2
  %t10741 = load i64, ptr %slot_1
  %t10742 = call i64 @ax.add(i64 %t10740, i64 %t10741)
  %t10743 = call i64 @s1_fn_out_u64le(i64 %t10742)
  %t10744 = load i64, ptr %slot_0
  %t10745 = call i64 @s1_fn_out_u64le(i64 %t10744)
  %t10746 = load i64, ptr %slot_1
  %t10747 = call i64 @s1_fn_out_u32le(i64 %t10746)
  %t10748 = add i64 0, 2
  %t10749 = call i64 @s1_fn_out_u32le(i64 %t10748)
  %t10750 = add i64 0, 0
  %t10751 = call i64 @s1_fn_out_u32le(i64 %t10750)
  %t10752 = add i64 0, 0
  %t10753 = call i64 @s1_fn_out_u32le(i64 %t10752)
  %t10754 = add i64 0, 2147484672
  %t10755 = call i64 @s1_fn_out_u32le(i64 %t10754)
  %t10756 = add i64 0, 0
  %t10757 = call i64 @s1_fn_out_u32le(i64 %t10756)
  %t10758 = add i64 0, 0
  %t10759 = call i64 @s1_fn_out_u32le(i64 %t10758)
  %t10760 = add i64 0, 0
  %t10761 = call i64 @s1_fn_out_u32le(i64 %t10760)
  %t10762 = add i64 0, 25
  %t10763 = call i64 @s1_fn_out_u32le(i64 %t10762)
  %t10764 = add i64 0, 72
  %t10765 = call i64 @s1_fn_out_u32le(i64 %t10764)
  %t10766 = ptrtoint ptr @.str.788 to i64
  %t10767 = add i64 0, 16
  %t10768 = call i64 @s1_fn_out_padded_str(i64 %t10766, i64 %t10767)
  %t10769 = load i64, ptr %slot_2
  %t10770 = load i64, ptr %slot_4
  %t10771 = call i64 @ax.add(i64 %t10769, i64 %t10770)
  %t10772 = call i64 @s1_fn_out_u64le(i64 %t10771)
  %t10773 = load i64, ptr %slot_6
  %t10774 = load i64, ptr %slot_3
  %t10775 = call i64 @ax.add(i64 %t10773, i64 %t10774)
  %t10776 = add i64 0, 1
  %t10777 = call i64 @ax.sub(i64 %t10775, i64 %t10776)
  %t10778 = load i64, ptr %slot_3
  %t10779 = call i64 @ax.div(i64 %t10777, i64 %t10778)
  %t10780 = load i64, ptr %slot_3
  %t10781 = call i64 @ax.mul(i64 %t10779, i64 %t10780)
  %t10782 = call i64 @s1_fn_out_u64le(i64 %t10781)
  %t10783 = load i64, ptr %slot_4
  %t10784 = call i64 @s1_fn_out_u64le(i64 %t10783)
  %t10785 = load i64, ptr %slot_6
  %t10786 = call i64 @s1_fn_out_u64le(i64 %t10785)
  %t10787 = add i64 0, 1
  %t10788 = call i64 @s1_fn_out_u32le(i64 %t10787)
  %t10789 = add i64 0, 1
  %t10790 = call i64 @s1_fn_out_u32le(i64 %t10789)
  %t10791 = add i64 0, 0
  %t10792 = call i64 @s1_fn_out_u32le(i64 %t10791)
  %t10793 = add i64 0, 0
  %t10794 = call i64 @s1_fn_out_u32le(i64 %t10793)
  %t10795 = add i64 0, 14
  %t10796 = call i64 @s1_fn_out_u32le(i64 %t10795)
  %t10797 = add i64 0, 32
  %t10798 = call i64 @s1_fn_out_u32le(i64 %t10797)
  %t10799 = add i64 0, 12
  %t10800 = call i64 @s1_fn_out_u32le(i64 %t10799)
  %t10801 = ptrtoint ptr @.str.789 to i64
  %t10802 = add i64 0, 20
  %t10803 = call i64 @s1_fn_out_padded_str(i64 %t10801, i64 %t10802)
  %t10804 = add i64 0, 12
  %t10805 = call i64 @s1_fn_out_u32le(i64 %t10804)
  %t10806 = add i64 0, 56
  %t10807 = call i64 @s1_fn_out_u32le(i64 %t10806)
  %t10808 = add i64 0, 24
  %t10809 = call i64 @s1_fn_out_u32le(i64 %t10808)
  %t10810 = add i64 0, 2
  %t10811 = call i64 @s1_fn_out_u32le(i64 %t10810)
  %t10812 = add i64 0, 86441984
  %t10813 = call i64 @s1_fn_out_u32le(i64 %t10812)
  %t10814 = add i64 0, 65536
  %t10815 = call i64 @s1_fn_out_u32le(i64 %t10814)
  %t10816 = ptrtoint ptr @.str.790 to i64
  %t10817 = add i64 0, 32
  %t10818 = call i64 @s1_fn_out_padded_str(i64 %t10816, i64 %t10817)
  %t10819 = add i64 0, 2147483688
  %t10820 = call i64 @s1_fn_out_u32le(i64 %t10819)
  %t10821 = add i64 0, 24
  %t10822 = call i64 @s1_fn_out_u32le(i64 %t10821)
  %t10823 = load i64, ptr %slot_1
  %t10824 = call i64 @s1_fn_out_u64le(i64 %t10823)
  %t10825 = add i64 0, 0
  %t10826 = call i64 @s1_fn_out_u64le(i64 %t10825)
  %t10827 = add i64 0, 50
  %t10828 = call i64 @s1_fn_out_u32le(i64 %t10827)
  %t10829 = add i64 0, 24
  %t10830 = call i64 @s1_fn_out_u32le(i64 %t10829)
  %t10831 = add i64 0, 1
  %t10832 = call i64 @s1_fn_out_u32le(i64 %t10831)
  %t10833 = add i64 0, 917504
  %t10834 = call i64 @s1_fn_out_u32le(i64 %t10833)
  %t10835 = add i64 0, 917504
  %t10836 = call i64 @s1_fn_out_u32le(i64 %t10835)
  %t10837 = add i64 0, 0
  %t10838 = call i64 @s1_fn_out_u32le(i64 %t10837)
  %t10839 = add i64 0, 29
  %t10840 = call i64 @s1_fn_out_u32le(i64 %t10839)
  %t10841 = add i64 0, 16
  %t10842 = call i64 @s1_fn_out_u32le(i64 %t10841)
  %t10843 = load i64, ptr %slot_4
  %t10844 = call i64 @s1_fn_out_u32le(i64 %t10843)
  %t10845 = load i64, ptr %slot_6
  %t10846 = call i64 @s1_fn_out_u32le(i64 %t10845)
  br label %L2297
L2297:
  %t10847 = call i64 @axiom_out_len()
  %t10848 = load i64, ptr %slot_1
  %t10849 = icmp ult i64 %t10847, %t10848
  %t10850 = zext i1 %t10849 to i64
  %t10851 = icmp ne i64 %t10850, 0
  br i1 %t10851, label %L2298, label %L2299
L2298:
  %t10852 = add i64 0, 0
  call void @axiom_out_byte(i64 %t10852)
  br label %L2297
L2299:
  %t10853 = add i64 0, 0
  store i64 %t10853, ptr %slot_7
  br label %L2300
L2300:
  %t10854 = load i64, ptr %slot_7
  %t10855 = load i64, ptr @tbl.A64Words.len
  %t10856 = icmp ult i64 %t10854, %t10855
  %t10857 = zext i1 %t10856 to i64
  %t10858 = icmp ne i64 %t10857, 0
  br i1 %t10858, label %L2301, label %L2302
L2301:
  %t10859 = load i64, ptr %slot_7
  %t10860 = call ptr @ax.cell(ptr @tbl.A64Words.col0, ptr @tbl.A64Words.len, i64 %t10859)
  %t10861 = load i64, ptr %t10860
  %t10862 = call i64 @s1_fn_out_u32le(i64 %t10861)
  %t10863 = load i64, ptr %slot_7
  %t10864 = add i64 0, 1
  %t10865 = call i64 @ax.add(i64 %t10863, i64 %t10864)
  store i64 %t10865, ptr %slot_7
  br label %L2300
L2302:
  br label %L2303
L2303:
  %t10866 = call i64 @axiom_out_len()
  %t10867 = load i64, ptr %slot_4
  %t10868 = icmp ult i64 %t10866, %t10867
  %t10869 = zext i1 %t10868 to i64
  %t10870 = icmp ne i64 %t10869, 0
  br i1 %t10870, label %L2304, label %L2305
L2304:
  %t10871 = add i64 0, 0
  call void @axiom_out_byte(i64 %t10871)
  br label %L2303
L2305:
  %t10872 = load i64, ptr %slot_4
  call void @axiom_out_sign_macho(i64 %t10872)
  %t10873 = call i64 @axiom_out_len()
  ret i64 %t10873
}

define i64 @s1_fn_x64_u32(i64 %arg_0) {
L2306:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10874 = load i64, ptr %slot_0
  %t10875 = call i64 @s1_fn_put(i64 %t10874)
  %t10876 = load i64, ptr %slot_0
  %t10877 = add i64 0, 256
  %t10878 = call i64 @ax.div(i64 %t10876, i64 %t10877)
  %t10879 = call i64 @s1_fn_put(i64 %t10878)
  %t10880 = load i64, ptr %slot_0
  %t10881 = add i64 0, 65536
  %t10882 = call i64 @ax.div(i64 %t10880, i64 %t10881)
  %t10883 = call i64 @s1_fn_put(i64 %t10882)
  %t10884 = load i64, ptr %slot_0
  %t10885 = add i64 0, 16777216
  %t10886 = call i64 @ax.div(i64 %t10884, i64 %t10885)
  %t10887 = call i64 @s1_fn_put(i64 %t10886)
  ret i64 0
}

define i64 @s1_fn_x64_patch(i64 %arg_0, i64 %arg_1) {
L2307:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t10888 = add i64 0, 0
  store i64 %t10888, ptr %slot_2
  %t10889 = load i64, ptr %slot_1
  %t10890 = load i64, ptr %slot_0
  %t10891 = add i64 0, 4
  %t10892 = call i64 @ax.add(i64 %t10890, i64 %t10891)
  %t10893 = icmp uge i64 %t10889, %t10892
  %t10894 = zext i1 %t10893 to i64
  %t10895 = icmp ne i64 %t10894, 0
  br i1 %t10895, label %L2308, label %L2309
L2308:
  %t10896 = load i64, ptr %slot_1
  %t10897 = load i64, ptr %slot_0
  %t10898 = add i64 0, 4
  %t10899 = call i64 @ax.add(i64 %t10897, i64 %t10898)
  %t10900 = call i64 @ax.sub(i64 %t10896, i64 %t10899)
  store i64 %t10900, ptr %slot_2
  br label %L2310
L2309:
  %t10901 = add i64 0, 4294967296
  %t10902 = load i64, ptr %slot_0
  %t10903 = add i64 0, 4
  %t10904 = call i64 @ax.add(i64 %t10902, i64 %t10903)
  %t10905 = load i64, ptr %slot_1
  %t10906 = call i64 @ax.sub(i64 %t10904, i64 %t10905)
  %t10907 = call i64 @ax.sub(i64 %t10901, i64 %t10906)
  store i64 %t10907, ptr %slot_2
  br label %L2310
L2310:
  %t10908 = load i64, ptr %slot_0
  %t10909 = load i64, ptr %slot_2
  %t10910 = add i64 0, 256
  %t10911 = call i64 @ax.rem(i64 %t10909, i64 %t10910)
  %t10912 = call ptr @ax.cell(ptr @tbl.CodeBytes.col0, ptr @tbl.CodeBytes.len, i64 %t10908)
  store i64 %t10911, ptr %t10912
  %t10913 = load i64, ptr %slot_0
  %t10914 = add i64 0, 1
  %t10915 = call i64 @ax.add(i64 %t10913, i64 %t10914)
  %t10916 = load i64, ptr %slot_2
  %t10917 = add i64 0, 256
  %t10918 = call i64 @ax.div(i64 %t10916, i64 %t10917)
  %t10919 = add i64 0, 256
  %t10920 = call i64 @ax.rem(i64 %t10918, i64 %t10919)
  %t10921 = call ptr @ax.cell(ptr @tbl.CodeBytes.col0, ptr @tbl.CodeBytes.len, i64 %t10915)
  store i64 %t10920, ptr %t10921
  %t10922 = load i64, ptr %slot_0
  %t10923 = add i64 0, 2
  %t10924 = call i64 @ax.add(i64 %t10922, i64 %t10923)
  %t10925 = load i64, ptr %slot_2
  %t10926 = add i64 0, 65536
  %t10927 = call i64 @ax.div(i64 %t10925, i64 %t10926)
  %t10928 = add i64 0, 256
  %t10929 = call i64 @ax.rem(i64 %t10927, i64 %t10928)
  %t10930 = call ptr @ax.cell(ptr @tbl.CodeBytes.col0, ptr @tbl.CodeBytes.len, i64 %t10924)
  store i64 %t10929, ptr %t10930
  %t10931 = load i64, ptr %slot_0
  %t10932 = add i64 0, 3
  %t10933 = call i64 @ax.add(i64 %t10931, i64 %t10932)
  %t10934 = load i64, ptr %slot_2
  %t10935 = add i64 0, 16777216
  %t10936 = call i64 @ax.div(i64 %t10934, i64 %t10935)
  %t10937 = add i64 0, 256
  %t10938 = call i64 @ax.rem(i64 %t10936, i64 %t10937)
  %t10939 = call ptr @ax.cell(ptr @tbl.CodeBytes.col0, ptr @tbl.CodeBytes.len, i64 %t10933)
  store i64 %t10938, ptr %t10939
  ret i64 0
}

define i64 @s1_fn_x64_patch_here(i64 %arg_0) {
L2311:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10940 = load i64, ptr %slot_0
  %t10941 = load i64, ptr @tbl.CodeBytes.len
  %t10942 = call i64 @s1_fn_x64_patch(i64 %t10940, i64 %t10941)
  ret i64 0
}

define i64 @s1_fn_x64_hole() {
L2312:
  %slot_0 = alloca i64
  %t10943 = load i64, ptr @tbl.CodeBytes.len
  store i64 %t10943, ptr %slot_0
  %t10944 = add i64 0, 0
  %t10945 = call i64 @s1_fn_x64_u32(i64 %t10944)
  %t10946 = load i64, ptr %slot_0
  ret i64 %t10946
}

define i64 @s1_fn_x64_call(i64 %arg_0) {
L2313:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10947 = add i64 0, 232
  %t10948 = call i64 @s1_fn_put(i64 %t10947)
  %t10949 = call i64 @s1_fn_x64_hole()
  %t10950 = load i64, ptr %slot_0
  %t10951 = call i64 @tbl.CallSites.insert(i64 %t10949, i64 %t10950)
  store i64 %t10951, ptr %slot_1
  ret i64 0
}

define i64 @s1_fn_x64_fault_unless(i64 %arg_0, i64 %arg_1) {
L2314:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t10952 = load i64, ptr %slot_0
  %t10953 = add i64 0, 5
  %t10954 = call i64 @s1_fn_put2(i64 %t10952, i64 %t10953)
  %t10955 = load i64, ptr @tbl.Fns.len
  %t10956 = load i64, ptr %slot_1
  %t10957 = call i64 @ax.add(i64 %t10955, i64 %t10956)
  %t10958 = call i64 @s1_fn_x64_call(i64 %t10957)
  ret i64 0
}

define i64 @s1_fn_x64_imm(i64 %arg_0) {
L2315:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t10959 = load i64, ptr %slot_0
  %t10960 = add i64 0, 4294967296
  %t10961 = icmp ult i64 %t10959, %t10960
  %t10962 = zext i1 %t10961 to i64
  %t10963 = icmp ne i64 %t10962, 0
  br i1 %t10963, label %L2316, label %L2317
L2316:
  %t10964 = add i64 0, 184
  %t10965 = call i64 @s1_fn_put(i64 %t10964)
  %t10966 = load i64, ptr %slot_0
  %t10967 = call i64 @s1_fn_x64_u32(i64 %t10966)
  ret i64 0
L2317:
  br label %L2318
L2318:
  %t10968 = add i64 0, 72
  %t10969 = add i64 0, 184
  %t10970 = call i64 @s1_fn_put2(i64 %t10968, i64 %t10969)
  %t10971 = load i64, ptr %slot_0
  %t10972 = add i64 0, 4294967296
  %t10973 = call i64 @ax.rem(i64 %t10971, i64 %t10972)
  %t10974 = call i64 @s1_fn_x64_u32(i64 %t10973)
  %t10975 = load i64, ptr %slot_0
  %t10976 = add i64 0, 4294967296
  %t10977 = call i64 @ax.div(i64 %t10975, i64 %t10976)
  %t10978 = call i64 @s1_fn_x64_u32(i64 %t10977)
  ret i64 0
}

define i64 @s1_fn_x64_slot(i64 %arg_0, i64 %arg_1) {
L2319:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t10979 = add i64 0, 72
  %t10980 = load i64, ptr %slot_0
  %t10981 = add i64 0, 133
  %t10982 = call i64 @s1_fn_put3(i64 %t10979, i64 %t10980, i64 %t10981)
  %t10983 = add i64 0, 4294967296
  %t10984 = load i64, ptr %slot_1
  %t10985 = add i64 0, 1
  %t10986 = call i64 @ax.add(i64 %t10984, i64 %t10985)
  %t10987 = add i64 0, 8
  %t10988 = call i64 @ax.mul(i64 %t10986, i64 %t10987)
  %t10989 = call i64 @ax.sub(i64 %t10983, i64 %t10988)
  %t10990 = call i64 @s1_fn_x64_u32(i64 %t10989)
  ret i64 0
}

define i64 @s1_fn_x64_push() {
L2320:
  %t10991 = add i64 0, 72
  %t10992 = add i64 0, 131
  %t10993 = call i64 @s1_fn_put2(i64 %t10991, i64 %t10992)
  %t10994 = add i64 0, 236
  %t10995 = add i64 0, 8
  %t10996 = add i64 0, 80
  %t10997 = call i64 @s1_fn_put3(i64 %t10994, i64 %t10995, i64 %t10996)
  ret i64 0
}

define i64 @s1_fn_x64_drop8() {
L2321:
  %t10998 = add i64 0, 72
  %t10999 = add i64 0, 131
  %t11000 = call i64 @s1_fn_put2(i64 %t10998, i64 %t10999)
  %t11001 = add i64 0, 196
  %t11002 = add i64 0, 8
  %t11003 = call i64 @s1_fn_put2(i64 %t11001, i64 %t11002)
  ret i64 0
}

define i64 @s1_fn_x64_test_rax() {
L2322:
  %t11004 = add i64 0, 72
  %t11005 = add i64 0, 133
  %t11006 = add i64 0, 192
  %t11007 = call i64 @s1_fn_put3(i64 %t11004, i64 %t11005, i64 %t11006)
  ret i64 0
}

define i64 @s1_fn_x64_jump_if(i64 %arg_0) {
L2323:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11008 = call i64 @s1_fn_x64_test_rax()
  %t11009 = add i64 0, 15
  %t11010 = load i64, ptr %slot_0
  %t11011 = call i64 @s1_fn_put2(i64 %t11009, i64 %t11010)
  %t11012 = call i64 @s1_fn_x64_hole()
  ret i64 %t11012
}

define i64 @s1_fn_x64_operator(i64 %arg_0) {
L2324:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11013 = load i64, ptr %slot_0
  %t11014 = add i64 0, 40
  %t11015 = icmp eq i64 %t11013, %t11014
  %t11016 = zext i1 %t11015 to i64
  %t11017 = icmp ne i64 %t11016, 0
  br i1 %t11017, label %L2325, label %L2326
L2325:
  %t11018 = add i64 0, 72
  %t11019 = add i64 0, 1
  %t11020 = add i64 0, 200
  %t11021 = call i64 @s1_fn_put3(i64 %t11018, i64 %t11019, i64 %t11020)
  %t11022 = add i64 0, 115
  %t11023 = add i64 0, 0
  %t11024 = call i64 @s1_fn_x64_fault_unless(i64 %t11022, i64 %t11023)
  br label %L2327
L2326:
  %t11025 = load i64, ptr %slot_0
  %t11026 = add i64 0, 41
  %t11027 = icmp eq i64 %t11025, %t11026
  %t11028 = zext i1 %t11027 to i64
  %t11029 = icmp ne i64 %t11028, 0
  br i1 %t11029, label %L2328, label %L2329
L2328:
  %t11030 = add i64 0, 72
  %t11031 = add i64 0, 41
  %t11032 = add i64 0, 193
  %t11033 = call i64 @s1_fn_put3(i64 %t11030, i64 %t11031, i64 %t11032)
  %t11034 = add i64 0, 115
  %t11035 = add i64 0, 1
  %t11036 = call i64 @s1_fn_x64_fault_unless(i64 %t11034, i64 %t11035)
  %t11037 = add i64 0, 72
  %t11038 = add i64 0, 137
  %t11039 = add i64 0, 200
  %t11040 = call i64 @s1_fn_put3(i64 %t11037, i64 %t11038, i64 %t11039)
  br label %L2330
L2329:
  %t11041 = load i64, ptr %slot_0
  %t11042 = add i64 0, 42
  %t11043 = icmp eq i64 %t11041, %t11042
  %t11044 = zext i1 %t11043 to i64
  %t11045 = icmp ne i64 %t11044, 0
  br i1 %t11045, label %L2331, label %L2332
L2331:
  %t11046 = add i64 0, 72
  %t11047 = add i64 0, 247
  %t11048 = add i64 0, 225
  %t11049 = call i64 @s1_fn_put3(i64 %t11046, i64 %t11047, i64 %t11048)
  %t11050 = add i64 0, 115
  %t11051 = add i64 0, 0
  %t11052 = call i64 @s1_fn_x64_fault_unless(i64 %t11050, i64 %t11051)
  br label %L2333
L2332:
  %t11053 = load i64, ptr %slot_0
  %t11054 = add i64 0, 44
  %t11055 = icmp ule i64 %t11053, %t11054
  %t11056 = zext i1 %t11055 to i64
  %t11057 = icmp ne i64 %t11056, 0
  br i1 %t11057, label %L2334, label %L2335
L2334:
  %t11058 = call i64 @s1_fn_x64_test_rax()
  %t11059 = add i64 0, 117
  %t11060 = add i64 0, 2
  %t11061 = call i64 @s1_fn_x64_fault_unless(i64 %t11059, i64 %t11060)
  %t11062 = add i64 0, 73
  %t11063 = add i64 0, 137
  %t11064 = add i64 0, 194
  %t11065 = call i64 @s1_fn_put3(i64 %t11062, i64 %t11063, i64 %t11064)
  %t11066 = add i64 0, 72
  %t11067 = add i64 0, 137
  %t11068 = add i64 0, 200
  %t11069 = call i64 @s1_fn_put3(i64 %t11066, i64 %t11067, i64 %t11068)
  %t11070 = add i64 0, 49
  %t11071 = add i64 0, 210
  %t11072 = call i64 @s1_fn_put2(i64 %t11070, i64 %t11071)
  %t11073 = add i64 0, 73
  %t11074 = add i64 0, 247
  %t11075 = add i64 0, 242
  %t11076 = call i64 @s1_fn_put3(i64 %t11073, i64 %t11074, i64 %t11075)
  %t11077 = load i64, ptr %slot_0
  %t11078 = add i64 0, 44
  %t11079 = icmp eq i64 %t11077, %t11078
  %t11080 = zext i1 %t11079 to i64
  %t11081 = icmp ne i64 %t11080, 0
  br i1 %t11081, label %L2337, label %L2338
L2337:
  %t11082 = add i64 0, 72
  %t11083 = add i64 0, 137
  %t11084 = add i64 0, 208
  %t11085 = call i64 @s1_fn_put3(i64 %t11082, i64 %t11083, i64 %t11084)
  br label %L2339
L2338:
  br label %L2339
L2339:
  br label %L2336
L2335:
  %t11086 = add i64 0, 72
  %t11087 = add i64 0, 57
  %t11088 = add i64 0, 193
  %t11089 = call i64 @s1_fn_put3(i64 %t11086, i64 %t11087, i64 %t11088)
  %t11090 = add i64 0, 15
  %t11091 = call i64 @s1_fn_put(i64 %t11090)
  %t11092 = load i64, ptr %slot_0
  %t11093 = add i64 0, 60
  %t11094 = icmp eq i64 %t11092, %t11093
  %t11095 = zext i1 %t11094 to i64
  %t11096 = icmp ne i64 %t11095, 0
  br i1 %t11096, label %L2340, label %L2341
L2340:
  %t11097 = add i64 0, 148
  %t11098 = call i64 @s1_fn_put(i64 %t11097)
  br label %L2342
L2341:
  %t11099 = load i64, ptr %slot_0
  %t11100 = add i64 0, 61
  %t11101 = icmp eq i64 %t11099, %t11100
  %t11102 = zext i1 %t11101 to i64
  %t11103 = icmp ne i64 %t11102, 0
  br i1 %t11103, label %L2343, label %L2344
L2343:
  %t11104 = add i64 0, 149
  %t11105 = call i64 @s1_fn_put(i64 %t11104)
  br label %L2345
L2344:
  %t11106 = load i64, ptr %slot_0
  %t11107 = add i64 0, 62
  %t11108 = icmp eq i64 %t11106, %t11107
  %t11109 = zext i1 %t11108 to i64
  %t11110 = icmp ne i64 %t11109, 0
  br i1 %t11110, label %L2346, label %L2347
L2346:
  %t11111 = add i64 0, 146
  %t11112 = call i64 @s1_fn_put(i64 %t11111)
  br label %L2348
L2347:
  %t11113 = load i64, ptr %slot_0
  %t11114 = add i64 0, 63
  %t11115 = icmp eq i64 %t11113, %t11114
  %t11116 = zext i1 %t11115 to i64
  %t11117 = icmp ne i64 %t11116, 0
  br i1 %t11117, label %L2349, label %L2350
L2349:
  %t11118 = add i64 0, 150
  %t11119 = call i64 @s1_fn_put(i64 %t11118)
  br label %L2351
L2350:
  %t11120 = load i64, ptr %slot_0
  %t11121 = add i64 0, 64
  %t11122 = icmp eq i64 %t11120, %t11121
  %t11123 = zext i1 %t11122 to i64
  %t11124 = icmp ne i64 %t11123, 0
  br i1 %t11124, label %L2352, label %L2353
L2352:
  %t11125 = add i64 0, 151
  %t11126 = call i64 @s1_fn_put(i64 %t11125)
  br label %L2354
L2353:
  %t11127 = add i64 0, 147
  %t11128 = call i64 @s1_fn_put(i64 %t11127)
  br label %L2354
L2354:
  br label %L2351
L2351:
  br label %L2348
L2348:
  br label %L2345
L2345:
  br label %L2342
L2342:
  %t11129 = add i64 0, 192
  %t11130 = call i64 @s1_fn_put(i64 %t11129)
  %t11131 = add i64 0, 72
  %t11132 = add i64 0, 15
  %t11133 = call i64 @s1_fn_put2(i64 %t11131, i64 %t11132)
  %t11134 = add i64 0, 182
  %t11135 = add i64 0, 192
  %t11136 = call i64 @s1_fn_put2(i64 %t11134, i64 %t11135)
  br label %L2336
L2336:
  br label %L2333
L2333:
  br label %L2330
L2330:
  br label %L2327
L2327:
  ret i64 0
}

define i64 @s1_fn_x64_pop_arg(i64 %arg_0) {
L2355:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11137 = load i64, ptr %slot_0
  %t11138 = add i64 0, 0
  %t11139 = icmp eq i64 %t11137, %t11138
  %t11140 = zext i1 %t11139 to i64
  %t11141 = icmp ne i64 %t11140, 0
  br i1 %t11141, label %L2356, label %L2357
L2356:
  %t11142 = add i64 0, 95
  %t11143 = call i64 @s1_fn_put(i64 %t11142)
  br label %L2358
L2357:
  %t11144 = load i64, ptr %slot_0
  %t11145 = add i64 0, 1
  %t11146 = icmp eq i64 %t11144, %t11145
  %t11147 = zext i1 %t11146 to i64
  %t11148 = icmp ne i64 %t11147, 0
  br i1 %t11148, label %L2359, label %L2360
L2359:
  %t11149 = add i64 0, 94
  %t11150 = call i64 @s1_fn_put(i64 %t11149)
  br label %L2361
L2360:
  %t11151 = load i64, ptr %slot_0
  %t11152 = add i64 0, 2
  %t11153 = icmp eq i64 %t11151, %t11152
  %t11154 = zext i1 %t11153 to i64
  %t11155 = icmp ne i64 %t11154, 0
  br i1 %t11155, label %L2362, label %L2363
L2362:
  %t11156 = add i64 0, 90
  %t11157 = call i64 @s1_fn_put(i64 %t11156)
  br label %L2364
L2363:
  %t11158 = load i64, ptr %slot_0
  %t11159 = add i64 0, 3
  %t11160 = icmp eq i64 %t11158, %t11159
  %t11161 = zext i1 %t11160 to i64
  %t11162 = icmp ne i64 %t11161, 0
  br i1 %t11162, label %L2365, label %L2366
L2365:
  %t11163 = add i64 0, 89
  %t11164 = call i64 @s1_fn_put(i64 %t11163)
  br label %L2367
L2366:
  %t11165 = load i64, ptr %slot_0
  %t11166 = add i64 0, 4
  %t11167 = icmp eq i64 %t11165, %t11166
  %t11168 = zext i1 %t11167 to i64
  %t11169 = icmp ne i64 %t11168, 0
  br i1 %t11169, label %L2368, label %L2369
L2368:
  %t11170 = add i64 0, 65
  %t11171 = add i64 0, 88
  %t11172 = call i64 @s1_fn_put2(i64 %t11170, i64 %t11171)
  br label %L2370
L2369:
  %t11173 = add i64 0, 65
  %t11174 = add i64 0, 89
  %t11175 = call i64 @s1_fn_put2(i64 %t11173, i64 %t11174)
  br label %L2370
L2370:
  br label %L2367
L2367:
  br label %L2364
L2364:
  br label %L2361
L2361:
  br label %L2358
L2358:
  %t11176 = call i64 @s1_fn_x64_drop8()
  ret i64 0
}

define i64 @s1_fn_x64_expr(i64 %arg_0) {
L2371:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11177 = load i64, ptr %slot_0
  %t11178 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t11177)
  %t11179 = load i64, ptr %t11178
  store i64 %t11179, ptr %slot_1
  %t11180 = load i64, ptr %slot_1
  %t11181 = add i64 0, 1
  %t11182 = icmp eq i64 %t11180, %t11181
  %t11183 = zext i1 %t11182 to i64
  %t11184 = icmp ne i64 %t11183, 0
  br i1 %t11184, label %L2373, label %L2372
L2372:
  %t11185 = load i64, ptr %slot_1
  %t11186 = add i64 0, 9
  %t11187 = icmp eq i64 %t11185, %t11186
  %t11188 = zext i1 %t11187 to i64
  br label %L2373
L2373:
  %t11189 = phi i64 [ %t11183, %L2371 ], [ %t11188, %L2372 ]
  %t11190 = icmp ne i64 %t11189, 0
  br i1 %t11190, label %L2374, label %L2375
L2374:
  %t11191 = load i64, ptr %slot_0
  %t11192 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11191)
  %t11193 = load i64, ptr %t11192
  %t11194 = call i64 @s1_fn_x64_imm(i64 %t11193)
  br label %L2376
L2375:
  %t11195 = load i64, ptr %slot_1
  %t11196 = add i64 0, 2
  %t11197 = icmp eq i64 %t11195, %t11196
  %t11198 = zext i1 %t11197 to i64
  %t11199 = icmp ne i64 %t11198, 0
  br i1 %t11199, label %L2377, label %L2378
L2377:
  %t11200 = add i64 0, 139
  %t11201 = load i64, ptr %slot_0
  %t11202 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t11201)
  %t11203 = load i64, ptr %t11202
  %t11204 = call i64 @s1_fn_x64_slot(i64 %t11200, i64 %t11203)
  br label %L2379
L2378:
  %t11205 = load i64, ptr %slot_1
  %t11206 = add i64 0, 6
  %t11207 = icmp eq i64 %t11205, %t11206
  %t11208 = zext i1 %t11207 to i64
  %t11209 = icmp ne i64 %t11208, 0
  br i1 %t11209, label %L2380, label %L2381
L2380:
  %t11210 = load i64, ptr %slot_0
  %t11211 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11210)
  %t11212 = load i64, ptr %t11211
  %t11213 = call i64 @s1_fn_x64_expr(i64 %t11212)
  %t11214 = add i64 0, 72
  %t11215 = add i64 0, 131
  %t11216 = call i64 @s1_fn_put2(i64 %t11214, i64 %t11215)
  %t11217 = add i64 0, 240
  %t11218 = add i64 0, 1
  %t11219 = call i64 @s1_fn_put2(i64 %t11217, i64 %t11218)
  br label %L2382
L2381:
  %t11220 = load i64, ptr %slot_1
  %t11221 = add i64 0, 3
  %t11222 = icmp eq i64 %t11220, %t11221
  %t11223 = zext i1 %t11222 to i64
  %t11224 = icmp ne i64 %t11223, 0
  br i1 %t11224, label %L2383, label %L2384
L2383:
  %t11225 = load i64, ptr %slot_0
  %t11226 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11225)
  %t11227 = load i64, ptr %t11226
  store i64 %t11227, ptr %slot_2
  %t11228 = load i64, ptr %slot_0
  %t11229 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11228)
  %t11230 = load i64, ptr %t11229
  %t11231 = call i64 @s1_fn_x64_expr(i64 %t11230)
  %t11232 = load i64, ptr %slot_2
  %t11233 = add i64 0, 70
  %t11234 = icmp eq i64 %t11232, %t11233
  %t11235 = zext i1 %t11234 to i64
  %t11236 = icmp ne i64 %t11235, 0
  br i1 %t11236, label %L2387, label %L2386
L2386:
  %t11237 = load i64, ptr %slot_2
  %t11238 = add i64 0, 71
  %t11239 = icmp eq i64 %t11237, %t11238
  %t11240 = zext i1 %t11239 to i64
  br label %L2387
L2387:
  %t11241 = phi i64 [ %t11235, %L2383 ], [ %t11240, %L2386 ]
  %t11242 = icmp ne i64 %t11241, 0
  br i1 %t11242, label %L2388, label %L2389
L2388:
  %t11243 = add i64 0, 132
  store i64 %t11243, ptr %slot_3
  %t11244 = load i64, ptr %slot_2
  %t11245 = add i64 0, 71
  %t11246 = icmp eq i64 %t11244, %t11245
  %t11247 = zext i1 %t11246 to i64
  %t11248 = icmp ne i64 %t11247, 0
  br i1 %t11248, label %L2391, label %L2392
L2391:
  %t11249 = add i64 0, 133
  store i64 %t11249, ptr %slot_3
  br label %L2393
L2392:
  br label %L2393
L2393:
  %t11250 = load i64, ptr %slot_3
  %t11251 = call i64 @s1_fn_x64_jump_if(i64 %t11250)
  store i64 %t11251, ptr %slot_4
  %t11252 = load i64, ptr %slot_0
  %t11253 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11252)
  %t11254 = load i64, ptr %t11253
  %t11255 = call i64 @s1_fn_x64_expr(i64 %t11254)
  %t11256 = load i64, ptr %slot_4
  %t11257 = call i64 @s1_fn_x64_patch_here(i64 %t11256)
  br label %L2390
L2389:
  %t11258 = call i64 @s1_fn_x64_push()
  %t11259 = load i64, ptr %slot_0
  %t11260 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11259)
  %t11261 = load i64, ptr %t11260
  %t11262 = call i64 @s1_fn_x64_expr(i64 %t11261)
  %t11263 = add i64 0, 89
  %t11264 = call i64 @s1_fn_put(i64 %t11263)
  %t11265 = call i64 @s1_fn_x64_drop8()
  %t11266 = load i64, ptr %slot_2
  %t11267 = call i64 @s1_fn_x64_operator(i64 %t11266)
  br label %L2390
L2390:
  br label %L2385
L2384:
  %t11268 = load i64, ptr %slot_1
  %t11269 = add i64 0, 4
  %t11270 = icmp eq i64 %t11268, %t11269
  %t11271 = zext i1 %t11270 to i64
  %t11272 = icmp ne i64 %t11271, 0
  br i1 %t11272, label %L2394, label %L2395
L2394:
  %t11273 = load i64, ptr %slot_0
  %t11274 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11273)
  %t11275 = load i64, ptr %t11274
  store i64 %t11275, ptr %slot_5
  br label %L2397
L2397:
  %t11276 = load i64, ptr %slot_5
  %t11277 = add i64 0, 0
  %t11278 = icmp ne i64 %t11276, %t11277
  %t11279 = zext i1 %t11278 to i64
  %t11280 = icmp ne i64 %t11279, 0
  br i1 %t11280, label %L2398, label %L2399
L2398:
  %t11281 = load i64, ptr %slot_5
  %t11282 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t11281)
  %t11283 = load i64, ptr %t11282
  %t11284 = call i64 @s1_fn_x64_expr(i64 %t11283)
  %t11285 = call i64 @s1_fn_x64_push()
  %t11286 = load i64, ptr %slot_5
  %t11287 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t11286)
  %t11288 = load i64, ptr %t11287
  store i64 %t11288, ptr %slot_5
  br label %L2397
L2399:
  %t11289 = load i64, ptr %slot_0
  %t11290 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11289)
  %t11291 = load i64, ptr %t11290
  store i64 %t11291, ptr %slot_6
  br label %L2400
L2400:
  %t11292 = load i64, ptr %slot_6
  %t11293 = add i64 0, 0
  %t11294 = icmp ugt i64 %t11292, %t11293
  %t11295 = zext i1 %t11294 to i64
  %t11296 = icmp ne i64 %t11295, 0
  br i1 %t11296, label %L2401, label %L2402
L2401:
  %t11297 = load i64, ptr %slot_6
  %t11298 = add i64 0, 1
  %t11299 = call i64 @ax.sub(i64 %t11297, i64 %t11298)
  store i64 %t11299, ptr %slot_6
  %t11300 = load i64, ptr %slot_6
  %t11301 = call i64 @s1_fn_x64_pop_arg(i64 %t11300)
  br label %L2400
L2402:
  %t11302 = load i64, ptr %slot_0
  %t11303 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t11302)
  %t11304 = load i64, ptr %t11303
  %t11305 = call i64 @s1_fn_x64_call(i64 %t11304)
  br label %L2396
L2395:
  %t11306 = load i64, ptr %slot_0
  %t11307 = call i64 @s1_fn_refuse_node(i64 %t11306)
  br label %L2396
L2396:
  br label %L2385
L2385:
  br label %L2382
L2382:
  br label %L2379
L2379:
  br label %L2376
L2376:
  ret i64 0
}

define i64 @s1_fn_x64_return(i64 %arg_0) {
L2403:
  %slot_0 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11308 = load i64, ptr %slot_0
  %t11309 = add i64 0, 0
  %t11310 = icmp ne i64 %t11308, %t11309
  %t11311 = zext i1 %t11310 to i64
  %t11312 = icmp ne i64 %t11311, 0
  br i1 %t11312, label %L2404, label %L2405
L2404:
  %t11313 = load i64, ptr %slot_0
  %t11314 = call i64 @s1_fn_x64_expr(i64 %t11313)
  br label %L2406
L2405:
  %t11315 = add i64 0, 0
  %t11316 = call i64 @s1_fn_x64_imm(i64 %t11315)
  br label %L2406
L2406:
  %t11317 = add i64 0, 72
  %t11318 = add i64 0, 137
  %t11319 = add i64 0, 236
  %t11320 = call i64 @s1_fn_put3(i64 %t11317, i64 %t11318, i64 %t11319)
  %t11321 = add i64 0, 93
  %t11322 = add i64 0, 195
  %t11323 = call i64 @s1_fn_put2(i64 %t11321, i64 %t11322)
  ret i64 0
}

define i64 @s1_fn_x64_block(i64 %arg_0) {
L2407:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11324 = load i64, ptr %slot_0
  %t11325 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11324)
  %t11326 = load i64, ptr %t11325
  store i64 %t11326, ptr %slot_1
  br label %L2408
L2408:
  %t11327 = load i64, ptr %slot_1
  %t11328 = add i64 0, 0
  %t11329 = icmp ne i64 %t11327, %t11328
  %t11330 = zext i1 %t11329 to i64
  %t11331 = icmp ne i64 %t11330, 0
  br i1 %t11331, label %L2409, label %L2410
L2409:
  %t11332 = load i64, ptr %slot_1
  %t11333 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t11332)
  %t11334 = load i64, ptr %t11333
  store i64 %t11334, ptr %slot_2
  %t11335 = load i64, ptr %slot_2
  %t11336 = call ptr @ax.cell(ptr @tbl.AstNodes.col0, ptr @tbl.AstNodes.len, i64 %t11335)
  %t11337 = load i64, ptr %t11336
  store i64 %t11337, ptr %slot_3
  %t11338 = load i64, ptr %slot_3
  %t11339 = add i64 0, 10
  %t11340 = icmp eq i64 %t11338, %t11339
  %t11341 = zext i1 %t11340 to i64
  %t11342 = icmp ne i64 %t11341, 0
  br i1 %t11342, label %L2412, label %L2411
L2411:
  %t11343 = load i64, ptr %slot_3
  %t11344 = add i64 0, 11
  %t11345 = icmp eq i64 %t11343, %t11344
  %t11346 = zext i1 %t11345 to i64
  br label %L2412
L2412:
  %t11347 = phi i64 [ %t11341, %L2409 ], [ %t11346, %L2411 ]
  %t11348 = icmp ne i64 %t11347, 0
  br i1 %t11348, label %L2413, label %L2414
L2413:
  %t11349 = load i64, ptr %slot_2
  %t11350 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11349)
  %t11351 = load i64, ptr %t11350
  %t11352 = call i64 @s1_fn_x64_expr(i64 %t11351)
  %t11353 = add i64 0, 137
  %t11354 = load i64, ptr %slot_2
  %t11355 = call ptr @ax.cell(ptr @tbl.AstNodes.col6, ptr @tbl.AstNodes.len, i64 %t11354)
  %t11356 = load i64, ptr %t11355
  %t11357 = call i64 @s1_fn_x64_slot(i64 %t11353, i64 %t11356)
  br label %L2415
L2414:
  %t11358 = load i64, ptr %slot_3
  %t11359 = add i64 0, 12
  %t11360 = icmp eq i64 %t11358, %t11359
  %t11361 = zext i1 %t11360 to i64
  %t11362 = icmp ne i64 %t11361, 0
  br i1 %t11362, label %L2416, label %L2417
L2416:
  %t11363 = load i64, ptr %slot_2
  %t11364 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11363)
  %t11365 = load i64, ptr %t11364
  %t11366 = call i64 @s1_fn_x64_return(i64 %t11365)
  br label %L2418
L2417:
  %t11367 = load i64, ptr %slot_3
  %t11368 = add i64 0, 13
  %t11369 = icmp eq i64 %t11367, %t11368
  %t11370 = zext i1 %t11369 to i64
  %t11371 = icmp ne i64 %t11370, 0
  br i1 %t11371, label %L2419, label %L2420
L2419:
  %t11372 = load i64, ptr %slot_2
  %t11373 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11372)
  %t11374 = load i64, ptr %t11373
  %t11375 = call i64 @s1_fn_x64_expr(i64 %t11374)
  %t11376 = add i64 0, 132
  %t11377 = call i64 @s1_fn_x64_jump_if(i64 %t11376)
  store i64 %t11377, ptr %slot_4
  %t11378 = load i64, ptr %slot_2
  %t11379 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11378)
  %t11380 = load i64, ptr %t11379
  %t11381 = call i64 @s1_fn_x64_block(i64 %t11380)
  %t11382 = load i64, ptr %slot_2
  %t11383 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11382)
  %t11384 = load i64, ptr %t11383
  %t11385 = add i64 0, 0
  %t11386 = icmp ne i64 %t11384, %t11385
  %t11387 = zext i1 %t11386 to i64
  %t11388 = icmp ne i64 %t11387, 0
  br i1 %t11388, label %L2422, label %L2423
L2422:
  %t11389 = add i64 0, 233
  %t11390 = call i64 @s1_fn_put(i64 %t11389)
  %t11391 = call i64 @s1_fn_x64_hole()
  store i64 %t11391, ptr %slot_5
  %t11392 = load i64, ptr %slot_4
  %t11393 = call i64 @s1_fn_x64_patch_here(i64 %t11392)
  %t11394 = load i64, ptr %slot_2
  %t11395 = call ptr @ax.cell(ptr @tbl.AstNodes.col4, ptr @tbl.AstNodes.len, i64 %t11394)
  %t11396 = load i64, ptr %t11395
  %t11397 = call i64 @s1_fn_x64_block(i64 %t11396)
  %t11398 = load i64, ptr %slot_5
  %t11399 = call i64 @s1_fn_x64_patch_here(i64 %t11398)
  br label %L2424
L2423:
  %t11400 = load i64, ptr %slot_4
  %t11401 = call i64 @s1_fn_x64_patch_here(i64 %t11400)
  br label %L2424
L2424:
  br label %L2421
L2420:
  %t11402 = load i64, ptr %slot_3
  %t11403 = add i64 0, 14
  %t11404 = icmp eq i64 %t11402, %t11403
  %t11405 = zext i1 %t11404 to i64
  %t11406 = icmp ne i64 %t11405, 0
  br i1 %t11406, label %L2425, label %L2426
L2425:
  %t11407 = load i64, ptr @tbl.CodeBytes.len
  store i64 %t11407, ptr %slot_6
  %t11408 = load i64, ptr %slot_2
  %t11409 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11408)
  %t11410 = load i64, ptr %t11409
  %t11411 = call i64 @s1_fn_x64_expr(i64 %t11410)
  %t11412 = add i64 0, 132
  %t11413 = call i64 @s1_fn_x64_jump_if(i64 %t11412)
  store i64 %t11413, ptr %slot_7
  %t11414 = load i64, ptr %slot_2
  %t11415 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11414)
  %t11416 = load i64, ptr %t11415
  %t11417 = call i64 @s1_fn_x64_block(i64 %t11416)
  %t11418 = add i64 0, 233
  %t11419 = call i64 @s1_fn_put(i64 %t11418)
  %t11420 = call i64 @s1_fn_x64_hole()
  %t11421 = load i64, ptr %slot_6
  %t11422 = call i64 @s1_fn_x64_patch(i64 %t11420, i64 %t11421)
  %t11423 = load i64, ptr %slot_7
  %t11424 = call i64 @s1_fn_x64_patch_here(i64 %t11423)
  br label %L2427
L2426:
  %t11425 = load i64, ptr %slot_3
  %t11426 = add i64 0, 15
  %t11427 = icmp eq i64 %t11425, %t11426
  %t11428 = zext i1 %t11427 to i64
  %t11429 = icmp ne i64 %t11428, 0
  br i1 %t11429, label %L2428, label %L2429
L2428:
  %t11430 = load i64, ptr %slot_2
  %t11431 = call ptr @ax.cell(ptr @tbl.AstNodes.col2, ptr @tbl.AstNodes.len, i64 %t11430)
  %t11432 = load i64, ptr %t11431
  %t11433 = call i64 @s1_fn_x64_expr(i64 %t11432)
  br label %L2430
L2429:
  %t11434 = load i64, ptr %slot_2
  %t11435 = call i64 @s1_fn_refuse_node(i64 %t11434)
  br label %L2430
L2430:
  br label %L2427
L2427:
  br label %L2421
L2421:
  br label %L2418
L2418:
  br label %L2415
L2415:
  %t11436 = load i64, ptr %slot_1
  %t11437 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t11436)
  %t11438 = load i64, ptr %t11437
  store i64 %t11438, ptr %slot_1
  br label %L2408
L2410:
  %t11439 = load i64, ptr %slot_0
  %t11440 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11439)
  %t11441 = load i64, ptr %t11440
  %t11442 = add i64 0, 0
  %t11443 = icmp ne i64 %t11441, %t11442
  %t11444 = zext i1 %t11443 to i64
  %t11445 = icmp ne i64 %t11444, 0
  br i1 %t11445, label %L2431, label %L2432
L2431:
  %t11446 = load i64, ptr %slot_0
  %t11447 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11446)
  %t11448 = load i64, ptr %t11447
  %t11449 = call ptr @ax.cell(ptr @tbl.AstNodes.col8, ptr @tbl.AstNodes.len, i64 %t11448)
  %t11450 = load i64, ptr %t11449
  %t11451 = add i64 0, 1
  %t11452 = icmp eq i64 %t11450, %t11451
  %t11453 = zext i1 %t11452 to i64
  br label %L2432
L2432:
  %t11454 = phi i64 [ %t11444, %L2410 ], [ %t11453, %L2431 ]
  %t11455 = icmp ne i64 %t11454, 0
  br i1 %t11455, label %L2433, label %L2434
L2433:
  %t11456 = load i64, ptr %slot_0
  %t11457 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11456)
  %t11458 = load i64, ptr %t11457
  %t11459 = call i64 @s1_fn_x64_expr(i64 %t11458)
  br label %L2435
L2434:
  br label %L2435
L2435:
  ret i64 0
}

define i64 @s1_fn_x64_fn(i64 %arg_0) {
L2436:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11460 = add i64 0, 85
  %t11461 = call i64 @s1_fn_put(i64 %t11460)
  %t11462 = add i64 0, 72
  %t11463 = add i64 0, 137
  %t11464 = add i64 0, 229
  %t11465 = call i64 @s1_fn_put3(i64 %t11462, i64 %t11463, i64 %t11464)
  %t11466 = add i64 0, 72
  %t11467 = add i64 0, 129
  %t11468 = add i64 0, 236
  %t11469 = call i64 @s1_fn_put3(i64 %t11466, i64 %t11467, i64 %t11468)
  %t11470 = load i64, ptr %slot_0
  %t11471 = call ptr @ax.cell(ptr @tbl.Fns.col11, ptr @tbl.Fns.len, i64 %t11470)
  %t11472 = load i64, ptr %t11471
  %t11473 = add i64 0, 8
  %t11474 = call i64 @ax.mul(i64 %t11472, i64 %t11473)
  %t11475 = add i64 0, 15
  %t11476 = call i64 @ax.add(i64 %t11474, i64 %t11475)
  %t11477 = add i64 0, 16
  %t11478 = call i64 @ax.div(i64 %t11476, i64 %t11477)
  %t11479 = add i64 0, 16
  %t11480 = call i64 @ax.mul(i64 %t11478, i64 %t11479)
  %t11481 = call i64 @s1_fn_x64_u32(i64 %t11480)
  %t11482 = add i64 0, 0
  store i64 %t11482, ptr %slot_1
  br label %L2437
L2437:
  %t11483 = load i64, ptr %slot_1
  %t11484 = load i64, ptr %slot_0
  %t11485 = call ptr @ax.cell(ptr @tbl.Fns.col2, ptr @tbl.Fns.len, i64 %t11484)
  %t11486 = load i64, ptr %t11485
  %t11487 = icmp ult i64 %t11483, %t11486
  %t11488 = zext i1 %t11487 to i64
  %t11489 = icmp ne i64 %t11488, 0
  br i1 %t11489, label %L2438, label %L2439
L2438:
  %t11490 = load i64, ptr %slot_1
  %t11491 = add i64 0, 0
  %t11492 = icmp eq i64 %t11490, %t11491
  %t11493 = zext i1 %t11492 to i64
  %t11494 = icmp ne i64 %t11493, 0
  br i1 %t11494, label %L2440, label %L2441
L2440:
  %t11495 = add i64 0, 72
  %t11496 = add i64 0, 137
  %t11497 = add i64 0, 248
  %t11498 = call i64 @s1_fn_put3(i64 %t11495, i64 %t11496, i64 %t11497)
  br label %L2442
L2441:
  %t11499 = load i64, ptr %slot_1
  %t11500 = add i64 0, 1
  %t11501 = icmp eq i64 %t11499, %t11500
  %t11502 = zext i1 %t11501 to i64
  %t11503 = icmp ne i64 %t11502, 0
  br i1 %t11503, label %L2443, label %L2444
L2443:
  %t11504 = add i64 0, 72
  %t11505 = add i64 0, 137
  %t11506 = add i64 0, 240
  %t11507 = call i64 @s1_fn_put3(i64 %t11504, i64 %t11505, i64 %t11506)
  br label %L2445
L2444:
  %t11508 = load i64, ptr %slot_1
  %t11509 = add i64 0, 2
  %t11510 = icmp eq i64 %t11508, %t11509
  %t11511 = zext i1 %t11510 to i64
  %t11512 = icmp ne i64 %t11511, 0
  br i1 %t11512, label %L2446, label %L2447
L2446:
  %t11513 = add i64 0, 72
  %t11514 = add i64 0, 137
  %t11515 = add i64 0, 208
  %t11516 = call i64 @s1_fn_put3(i64 %t11513, i64 %t11514, i64 %t11515)
  br label %L2448
L2447:
  %t11517 = load i64, ptr %slot_1
  %t11518 = add i64 0, 3
  %t11519 = icmp eq i64 %t11517, %t11518
  %t11520 = zext i1 %t11519 to i64
  %t11521 = icmp ne i64 %t11520, 0
  br i1 %t11521, label %L2449, label %L2450
L2449:
  %t11522 = add i64 0, 72
  %t11523 = add i64 0, 137
  %t11524 = add i64 0, 200
  %t11525 = call i64 @s1_fn_put3(i64 %t11522, i64 %t11523, i64 %t11524)
  br label %L2451
L2450:
  %t11526 = load i64, ptr %slot_1
  %t11527 = add i64 0, 4
  %t11528 = icmp eq i64 %t11526, %t11527
  %t11529 = zext i1 %t11528 to i64
  %t11530 = icmp ne i64 %t11529, 0
  br i1 %t11530, label %L2452, label %L2453
L2452:
  %t11531 = add i64 0, 76
  %t11532 = add i64 0, 137
  %t11533 = add i64 0, 192
  %t11534 = call i64 @s1_fn_put3(i64 %t11531, i64 %t11532, i64 %t11533)
  br label %L2454
L2453:
  %t11535 = add i64 0, 76
  %t11536 = add i64 0, 137
  %t11537 = add i64 0, 200
  %t11538 = call i64 @s1_fn_put3(i64 %t11535, i64 %t11536, i64 %t11537)
  br label %L2454
L2454:
  br label %L2451
L2451:
  br label %L2448
L2448:
  br label %L2445
L2445:
  br label %L2442
L2442:
  %t11539 = add i64 0, 137
  %t11540 = load i64, ptr %slot_1
  %t11541 = call i64 @s1_fn_x64_slot(i64 %t11539, i64 %t11540)
  %t11542 = load i64, ptr %slot_1
  %t11543 = add i64 0, 1
  %t11544 = call i64 @ax.add(i64 %t11542, i64 %t11543)
  store i64 %t11544, ptr %slot_1
  br label %L2437
L2439:
  %t11545 = load i64, ptr %slot_0
  %t11546 = call ptr @ax.cell(ptr @tbl.Fns.col5, ptr @tbl.Fns.len, i64 %t11545)
  %t11547 = load i64, ptr %t11546
  store i64 %t11547, ptr %slot_2
  br label %L2455
L2455:
  %t11548 = load i64, ptr %slot_2
  %t11549 = add i64 0, 0
  %t11550 = icmp ne i64 %t11548, %t11549
  %t11551 = zext i1 %t11550 to i64
  %t11552 = icmp ne i64 %t11551, 0
  br i1 %t11552, label %L2456, label %L2457
L2456:
  %t11553 = load i64, ptr %slot_2
  %t11554 = call ptr @ax.cell(ptr @tbl.ListItems.col0, ptr @tbl.ListItems.len, i64 %t11553)
  %t11555 = load i64, ptr %t11554
  %t11556 = call i64 @s1_fn_x64_expr(i64 %t11555)
  %t11557 = call i64 @s1_fn_x64_test_rax()
  %t11558 = add i64 0, 117
  %t11559 = add i64 0, 3
  %t11560 = call i64 @s1_fn_x64_fault_unless(i64 %t11558, i64 %t11559)
  %t11561 = load i64, ptr %slot_2
  %t11562 = call ptr @ax.cell(ptr @tbl.ListItems.col1, ptr @tbl.ListItems.len, i64 %t11561)
  %t11563 = load i64, ptr %t11562
  store i64 %t11563, ptr %slot_2
  br label %L2455
L2457:
  %t11564 = load i64, ptr %slot_0
  %t11565 = call ptr @ax.cell(ptr @tbl.Fns.col3, ptr @tbl.Fns.len, i64 %t11564)
  %t11566 = load i64, ptr %t11565
  store i64 %t11566, ptr %slot_3
  %t11567 = load i64, ptr %slot_3
  %t11568 = call i64 @s1_fn_x64_block(i64 %t11567)
  %t11569 = load i64, ptr %slot_0
  %t11570 = call ptr @ax.cell(ptr @tbl.Fns.col4, ptr @tbl.Fns.len, i64 %t11569)
  %t11571 = load i64, ptr %t11570
  %t11572 = add i64 0, 1
  %t11573 = icmp eq i64 %t11571, %t11572
  %t11574 = zext i1 %t11573 to i64
  %t11575 = icmp ne i64 %t11574, 0
  br i1 %t11575, label %L2458, label %L2459
L2458:
  %t11576 = add i64 0, 0
  %t11577 = call i64 @s1_fn_x64_return(i64 %t11576)
  br label %L2460
L2459:
  %t11578 = load i64, ptr %slot_3
  %t11579 = call ptr @ax.cell(ptr @tbl.AstNodes.col3, ptr @tbl.AstNodes.len, i64 %t11578)
  %t11580 = load i64, ptr %t11579
  %t11581 = call i64 @s1_fn_x64_return(i64 %t11580)
  br label %L2460
L2460:
  ret i64 0
}

define i64 @s1_fn_x64_text(i64 %arg_0) {
L2461:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11582 = add i64 0, 0
  store i64 %t11582, ptr %slot_1
  br label %L2462
L2462:
  %t11583 = load i64, ptr %slot_1
  %t11584 = load i64, ptr %slot_0
  %t11585 = inttoptr i64 %t11584 to ptr
  %t11586 = call i64 @axiom_str_len(ptr %t11585)
  %t11587 = icmp ult i64 %t11583, %t11586
  %t11588 = zext i1 %t11587 to i64
  %t11589 = icmp ne i64 %t11588, 0
  br i1 %t11589, label %L2463, label %L2464
L2463:
  %t11590 = load i64, ptr %slot_0
  %t11591 = load i64, ptr %slot_1
  %t11592 = inttoptr i64 %t11590 to ptr
  %t11593 = call i64 @axiom_str_byte_at(ptr %t11592, i64 %t11591)
  %t11594 = call i64 @s1_fn_put(i64 %t11593)
  %t11595 = load i64, ptr %slot_1
  %t11596 = add i64 0, 1
  %t11597 = call i64 @ax.add(i64 %t11595, i64 %t11596)
  store i64 %t11597, ptr %slot_1
  br label %L2462
L2464:
  ret i64 0
}

define i64 @s1_fn_x64_fault_stub(i64 %arg_0) {
L2465:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  %t11598 = load i64, ptr %slot_0
  %t11599 = call i64 @s1_fn_fault_message(i64 %t11598)
  store i64 %t11599, ptr %slot_1
  %t11600 = add i64 0, 184
  %t11601 = call i64 @s1_fn_put(i64 %t11600)
  %t11602 = add i64 0, 1
  %t11603 = call i64 @s1_fn_x64_u32(i64 %t11602)
  %t11604 = add i64 0, 191
  %t11605 = call i64 @s1_fn_put(i64 %t11604)
  %t11606 = add i64 0, 2
  %t11607 = call i64 @s1_fn_x64_u32(i64 %t11606)
  %t11608 = add i64 0, 72
  %t11609 = add i64 0, 141
  %t11610 = add i64 0, 53
  %t11611 = call i64 @s1_fn_put3(i64 %t11608, i64 %t11609, i64 %t11610)
  %t11612 = add i64 0, 19
  %t11613 = call i64 @s1_fn_x64_u32(i64 %t11612)
  %t11614 = add i64 0, 186
  %t11615 = call i64 @s1_fn_put(i64 %t11614)
  %t11616 = load i64, ptr %slot_1
  %t11617 = inttoptr i64 %t11616 to ptr
  %t11618 = call i64 @axiom_str_len(ptr %t11617)
  %t11619 = call i64 @s1_fn_x64_u32(i64 %t11618)
  %t11620 = add i64 0, 15
  %t11621 = add i64 0, 5
  %t11622 = call i64 @s1_fn_put2(i64 %t11620, i64 %t11621)
  %t11623 = add i64 0, 191
  %t11624 = call i64 @s1_fn_put(i64 %t11623)
  %t11625 = load i64, ptr %slot_0
  %t11626 = call i64 @s1_fn_fault_status(i64 %t11625)
  %t11627 = call i64 @s1_fn_x64_u32(i64 %t11626)
  %t11628 = add i64 0, 184
  %t11629 = call i64 @s1_fn_put(i64 %t11628)
  %t11630 = add i64 0, 60
  %t11631 = call i64 @s1_fn_x64_u32(i64 %t11630)
  %t11632 = add i64 0, 15
  %t11633 = add i64 0, 5
  %t11634 = call i64 @s1_fn_put2(i64 %t11632, i64 %t11633)
  %t11635 = load i64, ptr %slot_1
  %t11636 = call i64 @s1_fn_x64_text(i64 %t11635)
  ret i64 0
}

define i64 @s1_fn_x64_code() {
L2466:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  store i64 0, ptr @tbl.CodeBytes.len
  store i64 0, ptr @tbl.FnOffsets.len
  store i64 0, ptr @tbl.CallSites.len
  %t11637 = add i64 0, 72
  %t11638 = add i64 0, 131
  %t11639 = call i64 @s1_fn_put2(i64 %t11637, i64 %t11638)
  %t11640 = add i64 0, 228
  %t11641 = add i64 0, 240
  %t11642 = call i64 @s1_fn_put2(i64 %t11640, i64 %t11641)
  %t11643 = call i64 @s1_fn_find_main()
  %t11644 = call i64 @s1_fn_x64_call(i64 %t11643)
  %t11645 = add i64 0, 72
  %t11646 = add i64 0, 137
  %t11647 = add i64 0, 195
  %t11648 = call i64 @s1_fn_put3(i64 %t11645, i64 %t11646, i64 %t11647)
  %t11649 = add i64 0, 184
  %t11650 = call i64 @s1_fn_put(i64 %t11649)
  %t11651 = add i64 0, 1
  %t11652 = call i64 @s1_fn_x64_u32(i64 %t11651)
  %t11653 = add i64 0, 191
  %t11654 = call i64 @s1_fn_put(i64 %t11653)
  %t11655 = add i64 0, 1
  %t11656 = call i64 @s1_fn_x64_u32(i64 %t11655)
  %t11657 = add i64 0, 72
  %t11658 = add i64 0, 141
  %t11659 = add i64 0, 53
  %t11660 = call i64 @s1_fn_put3(i64 %t11657, i64 %t11658, i64 %t11659)
  %t11661 = call i64 @s1_fn_x64_hole()
  store i64 %t11661, ptr %slot_0
  %t11662 = add i64 0, 186
  %t11663 = call i64 @s1_fn_put(i64 %t11662)
  %t11664 = add i64 0, 20
  %t11665 = call i64 @s1_fn_x64_u32(i64 %t11664)
  %t11666 = add i64 0, 15
  %t11667 = add i64 0, 5
  %t11668 = call i64 @s1_fn_put2(i64 %t11666, i64 %t11667)
  %t11669 = add i64 0, 72
  %t11670 = add i64 0, 131
  %t11671 = call i64 @s1_fn_put2(i64 %t11669, i64 %t11670)
  %t11672 = add i64 0, 236
  %t11673 = add i64 0, 32
  %t11674 = call i64 @s1_fn_put2(i64 %t11672, i64 %t11673)
  %t11675 = add i64 0, 76
  %t11676 = add i64 0, 141
  %t11677 = call i64 @s1_fn_put2(i64 %t11675, i64 %t11676)
  %t11678 = add i64 0, 68
  %t11679 = add i64 0, 36
  %t11680 = add i64 0, 32
  %t11681 = call i64 @s1_fn_put3(i64 %t11678, i64 %t11679, i64 %t11680)
  %t11682 = add i64 0, 77
  %t11683 = add i64 0, 137
  %t11684 = add i64 0, 193
  %t11685 = call i64 @s1_fn_put3(i64 %t11682, i64 %t11683, i64 %t11684)
  %t11686 = add i64 0, 73
  %t11687 = add i64 0, 255
  %t11688 = add i64 0, 200
  %t11689 = call i64 @s1_fn_put3(i64 %t11686, i64 %t11687, i64 %t11688)
  %t11690 = add i64 0, 65
  %t11691 = add i64 0, 198
  %t11692 = call i64 @s1_fn_put2(i64 %t11690, i64 %t11691)
  %t11693 = add i64 0, 0
  %t11694 = add i64 0, 10
  %t11695 = call i64 @s1_fn_put2(i64 %t11693, i64 %t11694)
  %t11696 = add i64 0, 72
  %t11697 = add i64 0, 137
  %t11698 = add i64 0, 216
  %t11699 = call i64 @s1_fn_put3(i64 %t11696, i64 %t11697, i64 %t11698)
  %t11700 = add i64 0, 65
  %t11701 = add i64 0, 186
  %t11702 = call i64 @s1_fn_put2(i64 %t11700, i64 %t11701)
  %t11703 = add i64 0, 10
  %t11704 = call i64 @s1_fn_x64_u32(i64 %t11703)
  %t11705 = load i64, ptr @tbl.CodeBytes.len
  store i64 %t11705, ptr %slot_1
  %t11706 = add i64 0, 49
  %t11707 = add i64 0, 210
  %t11708 = call i64 @s1_fn_put2(i64 %t11706, i64 %t11707)
  %t11709 = add i64 0, 73
  %t11710 = add i64 0, 247
  %t11711 = add i64 0, 242
  %t11712 = call i64 @s1_fn_put3(i64 %t11709, i64 %t11710, i64 %t11711)
  %t11713 = add i64 0, 128
  %t11714 = add i64 0, 194
  %t11715 = add i64 0, 48
  %t11716 = call i64 @s1_fn_put3(i64 %t11713, i64 %t11714, i64 %t11715)
  %t11717 = add i64 0, 73
  %t11718 = add i64 0, 255
  %t11719 = add i64 0, 200
  %t11720 = call i64 @s1_fn_put3(i64 %t11717, i64 %t11718, i64 %t11719)
  %t11721 = add i64 0, 65
  %t11722 = add i64 0, 136
  %t11723 = add i64 0, 16
  %t11724 = call i64 @s1_fn_put3(i64 %t11721, i64 %t11722, i64 %t11723)
  %t11725 = add i64 0, 133
  %t11726 = call i64 @s1_fn_x64_jump_if(i64 %t11725)
  %t11727 = load i64, ptr %slot_1
  %t11728 = call i64 @s1_fn_x64_patch(i64 %t11726, i64 %t11727)
  %t11729 = add i64 0, 184
  %t11730 = call i64 @s1_fn_put(i64 %t11729)
  %t11731 = add i64 0, 1
  %t11732 = call i64 @s1_fn_x64_u32(i64 %t11731)
  %t11733 = add i64 0, 191
  %t11734 = call i64 @s1_fn_put(i64 %t11733)
  %t11735 = add i64 0, 1
  %t11736 = call i64 @s1_fn_x64_u32(i64 %t11735)
  %t11737 = add i64 0, 76
  %t11738 = add i64 0, 137
  %t11739 = add i64 0, 198
  %t11740 = call i64 @s1_fn_put3(i64 %t11737, i64 %t11738, i64 %t11739)
  %t11741 = add i64 0, 76
  %t11742 = add i64 0, 137
  %t11743 = add i64 0, 202
  %t11744 = call i64 @s1_fn_put3(i64 %t11741, i64 %t11742, i64 %t11743)
  %t11745 = add i64 0, 76
  %t11746 = add i64 0, 41
  %t11747 = add i64 0, 194
  %t11748 = call i64 @s1_fn_put3(i64 %t11745, i64 %t11746, i64 %t11747)
  %t11749 = add i64 0, 15
  %t11750 = add i64 0, 5
  %t11751 = call i64 @s1_fn_put2(i64 %t11749, i64 %t11750)
  %t11752 = add i64 0, 184
  %t11753 = call i64 @s1_fn_put(i64 %t11752)
  %t11754 = add i64 0, 60
  %t11755 = call i64 @s1_fn_x64_u32(i64 %t11754)
  %t11756 = add i64 0, 49
  %t11757 = add i64 0, 255
  %t11758 = call i64 @s1_fn_put2(i64 %t11756, i64 %t11757)
  %t11759 = add i64 0, 15
  %t11760 = add i64 0, 5
  %t11761 = call i64 @s1_fn_put2(i64 %t11759, i64 %t11760)
  %t11762 = add i64 0, 0
  store i64 %t11762, ptr %slot_2
  br label %L2467
L2467:
  %t11763 = load i64, ptr %slot_2
  %t11764 = load i64, ptr @tbl.Fns.len
  %t11765 = icmp ult i64 %t11763, %t11764
  %t11766 = zext i1 %t11765 to i64
  %t11767 = icmp ne i64 %t11766, 0
  br i1 %t11767, label %L2468, label %L2469
L2468:
  %t11768 = load i64, ptr @tbl.CodeBytes.len
  %t11769 = call i64 @tbl.FnOffsets.insert(i64 %t11768)
  store i64 %t11769, ptr %slot_3
  %t11770 = load i64, ptr %slot_2
  %t11771 = call i64 @s1_fn_x64_fn(i64 %t11770)
  %t11772 = load i64, ptr %slot_2
  %t11773 = add i64 0, 1
  %t11774 = call i64 @ax.add(i64 %t11772, i64 %t11773)
  store i64 %t11774, ptr %slot_2
  br label %L2467
L2469:
  %t11775 = add i64 0, 0
  store i64 %t11775, ptr %slot_4
  br label %L2470
L2470:
  %t11776 = load i64, ptr %slot_4
  %t11777 = add i64 0, 4
  %t11778 = icmp ult i64 %t11776, %t11777
  %t11779 = zext i1 %t11778 to i64
  %t11780 = icmp ne i64 %t11779, 0
  br i1 %t11780, label %L2471, label %L2472
L2471:
  %t11781 = load i64, ptr @tbl.CodeBytes.len
  %t11782 = call i64 @tbl.FnOffsets.insert(i64 %t11781)
  store i64 %t11782, ptr %slot_5
  %t11783 = load i64, ptr %slot_4
  %t11784 = call i64 @s1_fn_x64_fault_stub(i64 %t11783)
  %t11785 = load i64, ptr %slot_4
  %t11786 = add i64 0, 1
  %t11787 = call i64 @ax.add(i64 %t11785, i64 %t11786)
  store i64 %t11787, ptr %slot_4
  br label %L2470
L2472:
  %t11788 = load i64, ptr %slot_0
  %t11789 = call i64 @s1_fn_x64_patch_here(i64 %t11788)
  %t11790 = ptrtoint ptr @.str.791 to i64
  %t11791 = call i64 @s1_fn_x64_text(i64 %t11790)
  %t11792 = add i64 0, 0
  store i64 %t11792, ptr %slot_6
  br label %L2473
L2473:
  %t11793 = load i64, ptr %slot_6
  %t11794 = load i64, ptr @tbl.CallSites.len
  %t11795 = icmp ult i64 %t11793, %t11794
  %t11796 = zext i1 %t11795 to i64
  %t11797 = icmp ne i64 %t11796, 0
  br i1 %t11797, label %L2474, label %L2475
L2474:
  %t11798 = load i64, ptr %slot_6
  %t11799 = call ptr @ax.cell(ptr @tbl.CallSites.col0, ptr @tbl.CallSites.len, i64 %t11798)
  %t11800 = load i64, ptr %t11799
  %t11801 = load i64, ptr %slot_6
  %t11802 = call ptr @ax.cell(ptr @tbl.CallSites.col1, ptr @tbl.CallSites.len, i64 %t11801)
  %t11803 = load i64, ptr %t11802
  %t11804 = call ptr @ax.cell(ptr @tbl.FnOffsets.col0, ptr @tbl.FnOffsets.len, i64 %t11803)
  %t11805 = load i64, ptr %t11804
  %t11806 = call i64 @s1_fn_x64_patch(i64 %t11800, i64 %t11805)
  %t11807 = load i64, ptr %slot_6
  %t11808 = add i64 0, 1
  %t11809 = call i64 @ax.add(i64 %t11807, i64 %t11808)
  store i64 %t11809, ptr %slot_6
  br label %L2473
L2475:
  ret i64 0
}

define i64 @s1_fn_emit_x86_64_elf() {
L2476:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %t11810 = call i64 @s1_fn_x64_code()
  %t11811 = add i64 0, 4194304
  store i64 %t11811, ptr %slot_0
  %t11812 = add i64 0, 120
  store i64 %t11812, ptr %slot_1
  %t11813 = load i64, ptr %slot_1
  %t11814 = load i64, ptr @tbl.CodeBytes.len
  %t11815 = call i64 @ax.add(i64 %t11813, i64 %t11814)
  store i64 %t11815, ptr %slot_2
  call void @axiom_out_reset()
  %t11816 = add i64 0, 127
  call void @axiom_out_byte(i64 %t11816)
  %t11817 = ptrtoint ptr @.str.792 to i64
  %t11818 = inttoptr i64 %t11817 to ptr
  call void @axiom_out_str(ptr %t11818)
  %t11819 = add i64 0, 65794
  %t11820 = call i64 @s1_fn_out_u32le(i64 %t11819)
  %t11821 = add i64 0, 0
  %t11822 = call i64 @s1_fn_out_u64le(i64 %t11821)
  %t11823 = add i64 0, 4063234
  %t11824 = call i64 @s1_fn_out_u32le(i64 %t11823)
  %t11825 = add i64 0, 1
  %t11826 = call i64 @s1_fn_out_u32le(i64 %t11825)
  %t11827 = load i64, ptr %slot_0
  %t11828 = load i64, ptr %slot_1
  %t11829 = call i64 @ax.add(i64 %t11827, i64 %t11828)
  %t11830 = call i64 @s1_fn_out_u64le(i64 %t11829)
  %t11831 = add i64 0, 64
  %t11832 = call i64 @s1_fn_out_u64le(i64 %t11831)
  %t11833 = add i64 0, 0
  %t11834 = call i64 @s1_fn_out_u64le(i64 %t11833)
  %t11835 = add i64 0, 0
  %t11836 = call i64 @s1_fn_out_u32le(i64 %t11835)
  %t11837 = add i64 0, 3670080
  %t11838 = call i64 @s1_fn_out_u32le(i64 %t11837)
  %t11839 = add i64 0, 1
  %t11840 = call i64 @s1_fn_out_u32le(i64 %t11839)
  %t11841 = add i64 0, 0
  %t11842 = call i64 @s1_fn_out_u32le(i64 %t11841)
  %t11843 = add i64 0, 1
  %t11844 = call i64 @s1_fn_out_u32le(i64 %t11843)
  %t11845 = add i64 0, 5
  %t11846 = call i64 @s1_fn_out_u32le(i64 %t11845)
  %t11847 = add i64 0, 0
  %t11848 = call i64 @s1_fn_out_u64le(i64 %t11847)
  %t11849 = load i64, ptr %slot_0
  %t11850 = call i64 @s1_fn_out_u64le(i64 %t11849)
  %t11851 = load i64, ptr %slot_0
  %t11852 = call i64 @s1_fn_out_u64le(i64 %t11851)
  %t11853 = load i64, ptr %slot_2
  %t11854 = call i64 @s1_fn_out_u64le(i64 %t11853)
  %t11855 = load i64, ptr %slot_2
  %t11856 = call i64 @s1_fn_out_u64le(i64 %t11855)
  %t11857 = add i64 0, 4096
  %t11858 = call i64 @s1_fn_out_u64le(i64 %t11857)
  %t11859 = add i64 0, 0
  %t11860 = load i64, ptr @tbl.CodeBytes.len
  %t11861 = call i64 @s1_fn_out_code_bytes(i64 %t11859, i64 %t11860)
  %t11862 = call i64 @axiom_out_len()
  ret i64 %t11862
}

define i64 @s1_fn_compile(i64 %arg_0, i64 %arg_1, i64 %arg_2) {
L2477:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %slot_2 = alloca i64
  %slot_3 = alloca i64
  %slot_4 = alloca i64
  %slot_5 = alloca i64
  %slot_6 = alloca i64
  %slot_7 = alloca i64
  %slot_8 = alloca i64
  %slot_9 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  store i64 %arg_2, ptr %slot_2
  store i64 0, ptr @tbl.State.len
  %t11863 = ptrtoint ptr @.str.793 to i64
  %t11864 = add i64 0, 1
  %t11865 = add i64 0, 0
  %t11866 = add i64 0, 0
  %t11867 = add i64 0, 0
  %t11868 = add i64 0, 0
  %t11869 = add i64 0, 0
  %t11870 = add i64 0, 0
  %t11871 = add i64 0, 0
  %t11872 = add i64 0, 0
  %t11873 = add i64 0, 0
  %t11874 = add i64 0, 0
  %t11875 = add i64 0, 0
  %t11876 = call i64 @tbl.State.insert(i64 %t11863, i64 %t11864, i64 %t11865, i64 %t11866, i64 %t11867, i64 %t11868, i64 %t11869, i64 %t11870, i64 %t11871, i64 %t11872, i64 %t11873, i64 %t11874, i64 %t11875)
  store i64 %t11876, ptr %slot_3
  %t11877 = call i64 @s1_fn_build_words()
  %t11878 = call i64 @s1_fn_build_symbols()
  %t11879 = call i64 @s1_fn_build_types()
  %t11880 = call i64 @s1_fn_build_methods()
  %t11881 = call i64 @s1_fn_build_constructs()
  %t11882 = load i64, ptr %slot_1
  %t11883 = call i64 @s1_fn_load_workspace(i64 %t11882)
  %t11884 = add i64 0, 0
  %t11885 = add i64 0, 2
  %t11886 = call ptr @ax.cell(ptr @tbl.State.col1, ptr @tbl.State.len, i64 %t11884)
  store i64 %t11885, ptr %t11886
  %t11887 = call i64 @s1_fn_lex_source()
  store i64 %t11887, ptr %slot_4
  %t11888 = call i64 @s1_fn_parse_all()
  %t11889 = add i64 0, 0
  %t11890 = add i64 0, 3
  %t11891 = call ptr @ax.cell(ptr @tbl.State.col1, ptr @tbl.State.len, i64 %t11889)
  store i64 %t11890, ptr %t11891
  %t11892 = call i64 @s1_fn_check_all()
  %t11893 = add i64 0, 0
  %t11894 = add i64 0, 5
  %t11895 = call ptr @ax.cell(ptr @tbl.State.col1, ptr @tbl.State.len, i64 %t11893)
  store i64 %t11894, ptr %t11895
  %t11896 = call i64 @s1_fn_prove_all()
  store i64 %t11896, ptr %slot_5
  %t11897 = load i64, ptr %slot_5
  %t11898 = load i64, ptr %slot_0
  %t11899 = ptrtoint ptr @.str.794 to i64
  %t11900 = call i64 @s1_fn_is_mode(i64 %t11898, i64 %t11899)
  %t11901 = call i64 @s1_fn_report_proofs(i64 %t11897, i64 %t11900)
  %t11902 = load i64, ptr %slot_0
  %t11903 = ptrtoint ptr @.str.795 to i64
  %t11904 = call i64 @s1_fn_is_mode(i64 %t11902, i64 %t11903)
  %t11905 = icmp ne i64 %t11904, 0
  br i1 %t11905, label %L2478, label %L2479
L2478:
  %t11906 = ptrtoint ptr @.str.796 to i64
  %t11907 = load i64, ptr @tbl.LoadedMods.len
  %t11908 = ptrtoint ptr @.str.797 to i64
  %t11909 = load i64, ptr %slot_4
  %t11910 = ptrtoint ptr @.str.798 to i64
  %t11911 = load i64, ptr @tbl.Fns.len
  %t11912 = inttoptr i64 %t11906 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11912)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11907)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11913 = inttoptr i64 %t11908 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11913)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11909)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11914 = inttoptr i64 %t11910 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11914)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11911)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  ret i64 0
L2479:
  br label %L2480
L2480:
  %t11915 = load i64, ptr %slot_0
  %t11916 = ptrtoint ptr @.str.799 to i64
  %t11917 = call i64 @s1_fn_is_mode(i64 %t11915, i64 %t11916)
  %t11918 = icmp ne i64 %t11917, 0
  br i1 %t11918, label %L2481, label %L2482
L2481:
  %t11919 = add i64 0, 1
  %t11920 = call i64 @s1_fn_check_backend(i64 %t11919)
  %t11921 = call i64 @s1_fn_emit_wasm_binary()
  store i64 %t11921, ptr %slot_6
  %t11922 = load i64, ptr %slot_2
  %t11923 = inttoptr i64 %t11922 to ptr
  %t11924 = call i8 @axiom_out_write_file(ptr %t11923)
  %t11925 = zext i8 %t11924 to i64
  %t11926 = xor i64 %t11925, 1
  %t11927 = icmp ne i64 %t11926, 0
  br i1 %t11927, label %L2484, label %L2485
L2484:
  %t11928 = load i64, ptr %slot_2
  %t11929 = call i64 @s1_fn_output_failed(i64 %t11928)
  br label %L2486
L2485:
  br label %L2486
L2486:
  %t11930 = ptrtoint ptr @.str.800 to i64
  %t11931 = load i64, ptr @tbl.LoadedMods.len
  %t11932 = ptrtoint ptr @.str.801 to i64
  %t11933 = load i64, ptr @tbl.Fns.len
  %t11934 = ptrtoint ptr @.str.802 to i64
  %t11935 = load i64, ptr %slot_6
  %t11936 = inttoptr i64 %t11930 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11936)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11931)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11937 = inttoptr i64 %t11932 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11937)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11933)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11938 = inttoptr i64 %t11934 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11938)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11935)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  ret i64 0
L2482:
  br label %L2483
L2483:
  %t11939 = load i64, ptr %slot_0
  %t11940 = ptrtoint ptr @.str.803 to i64
  %t11941 = call i64 @s1_fn_is_mode(i64 %t11939, i64 %t11940)
  %t11942 = icmp ne i64 %t11941, 0
  br i1 %t11942, label %L2488, label %L2487
L2487:
  %t11943 = load i64, ptr %slot_0
  %t11944 = ptrtoint ptr @.str.804 to i64
  %t11945 = call i64 @s1_fn_is_mode(i64 %t11943, i64 %t11944)
  br label %L2488
L2488:
  %t11946 = phi i64 [ %t11941, %L2483 ], [ %t11945, %L2487 ]
  %t11947 = icmp ne i64 %t11946, 0
  br i1 %t11947, label %L2489, label %L2490
L2489:
  %t11948 = add i64 0, 2
  %t11949 = call i64 @s1_fn_check_backend(i64 %t11948)
  %t11950 = call i64 @s1_fn_emit_arm64_macho()
  store i64 %t11950, ptr %slot_7
  %t11951 = load i64, ptr %slot_0
  %t11952 = ptrtoint ptr @.str.805 to i64
  %t11953 = call i64 @s1_fn_is_mode(i64 %t11951, i64 %t11952)
  %t11954 = icmp ne i64 %t11953, 0
  br i1 %t11954, label %L2492, label %L2493
L2492:
  %t11955 = ptrtoint ptr @.str.806 to i64
  %t11956 = load i64, ptr %slot_5
  %t11957 = inttoptr i64 %t11955 to ptr
  call void @axiom_out_append_cert(ptr %t11957, i64 %t11956)
  br label %L2494
L2493:
  br label %L2494
L2494:
  %t11958 = load i64, ptr %slot_2
  %t11959 = inttoptr i64 %t11958 to ptr
  %t11960 = call i8 @axiom_out_write_exec_file(ptr %t11959)
  %t11961 = zext i8 %t11960 to i64
  %t11962 = xor i64 %t11961, 1
  %t11963 = icmp ne i64 %t11962, 0
  br i1 %t11963, label %L2495, label %L2496
L2495:
  %t11964 = load i64, ptr %slot_2
  %t11965 = call i64 @s1_fn_output_failed(i64 %t11964)
  br label %L2497
L2496:
  br label %L2497
L2497:
  %t11966 = ptrtoint ptr @.str.807 to i64
  %t11967 = load i64, ptr @tbl.LoadedMods.len
  %t11968 = ptrtoint ptr @.str.808 to i64
  %t11969 = load i64, ptr @tbl.Fns.len
  %t11970 = ptrtoint ptr @.str.809 to i64
  %t11971 = load i64, ptr @tbl.A64Words.len
  %t11972 = ptrtoint ptr @.str.810 to i64
  %t11973 = load i64, ptr %slot_7
  %t11974 = inttoptr i64 %t11966 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11974)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11967)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11975 = inttoptr i64 %t11968 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11975)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11969)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11976 = inttoptr i64 %t11970 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11976)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11971)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t11977 = inttoptr i64 %t11972 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t11977)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t11973)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  ret i64 0
L2490:
  br label %L2491
L2491:
  %t11978 = load i64, ptr %slot_0
  %t11979 = ptrtoint ptr @.str.811 to i64
  %t11980 = call i64 @s1_fn_is_mode(i64 %t11978, i64 %t11979)
  %t11981 = icmp ne i64 %t11980, 0
  br i1 %t11981, label %L2499, label %L2498
L2498:
  %t11982 = load i64, ptr %slot_0
  %t11983 = ptrtoint ptr @.str.812 to i64
  %t11984 = call i64 @s1_fn_is_mode(i64 %t11982, i64 %t11983)
  br label %L2499
L2499:
  %t11985 = phi i64 [ %t11980, %L2491 ], [ %t11984, %L2498 ]
  %t11986 = icmp ne i64 %t11985, 0
  br i1 %t11986, label %L2500, label %L2501
L2500:
  %t11987 = add i64 0, 3
  %t11988 = call i64 @s1_fn_check_backend(i64 %t11987)
  %t11989 = call i64 @s1_fn_emit_x86_64_elf()
  store i64 %t11989, ptr %slot_8
  %t11990 = load i64, ptr %slot_0
  %t11991 = ptrtoint ptr @.str.813 to i64
  %t11992 = call i64 @s1_fn_is_mode(i64 %t11990, i64 %t11991)
  %t11993 = icmp ne i64 %t11992, 0
  br i1 %t11993, label %L2503, label %L2504
L2503:
  %t11994 = ptrtoint ptr @.str.814 to i64
  %t11995 = load i64, ptr %slot_5
  %t11996 = inttoptr i64 %t11994 to ptr
  call void @axiom_out_append_cert(ptr %t11996, i64 %t11995)
  br label %L2505
L2504:
  br label %L2505
L2505:
  %t11997 = load i64, ptr %slot_2
  %t11998 = inttoptr i64 %t11997 to ptr
  %t11999 = call i8 @axiom_out_write_exec_file(ptr %t11998)
  %t12000 = zext i8 %t11999 to i64
  %t12001 = xor i64 %t12000, 1
  %t12002 = icmp ne i64 %t12001, 0
  br i1 %t12002, label %L2506, label %L2507
L2506:
  %t12003 = load i64, ptr %slot_2
  %t12004 = call i64 @s1_fn_output_failed(i64 %t12003)
  br label %L2508
L2507:
  br label %L2508
L2508:
  %t12005 = ptrtoint ptr @.str.815 to i64
  %t12006 = load i64, ptr @tbl.LoadedMods.len
  %t12007 = ptrtoint ptr @.str.816 to i64
  %t12008 = load i64, ptr @tbl.Fns.len
  %t12009 = ptrtoint ptr @.str.817 to i64
  %t12010 = load i64, ptr @tbl.CodeBytes.len
  %t12011 = ptrtoint ptr @.str.818 to i64
  %t12012 = load i64, ptr %slot_8
  %t12013 = inttoptr i64 %t12005 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12013)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12006)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12014 = inttoptr i64 %t12007 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12014)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12008)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12015 = inttoptr i64 %t12009 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12015)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12010)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12016 = inttoptr i64 %t12011 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12016)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12012)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  ret i64 0
L2501:
  br label %L2502
L2502:
  %t12017 = add i64 0, 0
  %t12018 = call i64 @s1_fn_check_backend(i64 %t12017)
  %t12019 = call i64 @s1_fn_emit_llvm_module()
  store i64 %t12019, ptr %slot_9
  %t12020 = load i64, ptr %slot_2
  %t12021 = inttoptr i64 %t12020 to ptr
  %t12022 = call i8 @axiom_out_write_file(ptr %t12021)
  %t12023 = zext i8 %t12022 to i64
  %t12024 = xor i64 %t12023, 1
  %t12025 = icmp ne i64 %t12024, 0
  br i1 %t12025, label %L2509, label %L2510
L2509:
  %t12026 = load i64, ptr %slot_2
  %t12027 = call i64 @s1_fn_output_failed(i64 %t12026)
  br label %L2511
L2510:
  br label %L2511
L2511:
  %t12028 = ptrtoint ptr @.str.819 to i64
  %t12029 = load i64, ptr %slot_4
  %t12030 = ptrtoint ptr @.str.820 to i64
  %t12031 = load i64, ptr @tbl.Tables.len
  %t12032 = ptrtoint ptr @.str.821 to i64
  %t12033 = load i64, ptr @tbl.Fns.len
  %t12034 = ptrtoint ptr @.str.822 to i64
  %t12035 = load i64, ptr @tbl.AstNodes.len
  %t12036 = ptrtoint ptr @.str.823 to i64
  %t12037 = load i64, ptr %slot_9
  %t12038 = inttoptr i64 %t12028 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12038)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12029)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12039 = inttoptr i64 %t12030 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12039)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12031)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12040 = inttoptr i64 %t12032 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12040)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12033)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12041 = inttoptr i64 %t12034 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12041)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12035)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  %t12042 = inttoptr i64 %t12036 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12042)
  call i32 (ptr, ...) @printf(ptr @.s1_sp)
  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 %t12037)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  ret i64 0
}

define i64 @s1_fn_is_mode(i64 %arg_0, i64 %arg_1) {
L2512:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  store i64 %arg_0, ptr %slot_0
  store i64 %arg_1, ptr %slot_1
  %t12043 = load i64, ptr %slot_0
  %t12044 = add i64 0, 0
  %t12045 = load i64, ptr %slot_0
  %t12046 = inttoptr i64 %t12045 to ptr
  %t12047 = call i64 @axiom_str_len(ptr %t12046)
  %t12048 = load i64, ptr %slot_1
  %t12049 = inttoptr i64 %t12043 to ptr
  %t12050 = inttoptr i64 %t12048 to ptr
  %t12051 = call i8 @axiom_str_eq_slice(ptr %t12049, i64 %t12044, i64 %t12047, ptr %t12050)
  %t12052 = zext i8 %t12051 to i64
  ret i64 %t12052
}

define i64 @s1_fn_main() {
L2513:
  %slot_0 = alloca i64
  %slot_1 = alloca i64
  %t12053 = call i64 @axiom_io_argc()
  store i64 %t12053, ptr %slot_0
  %t12054 = add i64 0, 1
  %t12055 = call ptr @axiom_io_arg(i64 %t12054)
  %t12056 = ptrtoint ptr %t12055 to i64
  store i64 %t12056, ptr %slot_1
  %t12057 = load i64, ptr %slot_0
  %t12058 = add i64 0, 3
  %t12059 = icmp eq i64 %t12057, %t12058
  %t12060 = zext i1 %t12059 to i64
  %t12061 = icmp ne i64 %t12060, 0
  br i1 %t12061, label %L2514, label %L2515
L2514:
  %t12062 = load i64, ptr %slot_1
  %t12063 = ptrtoint ptr @.str.824 to i64
  %t12064 = call i64 @s1_fn_is_mode(i64 %t12062, i64 %t12063)
  br label %L2515
L2515:
  %t12065 = phi i64 [ %t12060, %L2513 ], [ %t12064, %L2514 ]
  %t12066 = icmp ne i64 %t12065, 0
  br i1 %t12066, label %L2516, label %L2517
L2516:
  %t12067 = load i64, ptr %slot_1
  %t12068 = add i64 0, 2
  %t12069 = call ptr @axiom_io_arg(i64 %t12068)
  %t12070 = ptrtoint ptr %t12069 to i64
  %t12071 = ptrtoint ptr @.str.825 to i64
  %t12072 = call i64 @s1_fn_compile(i64 %t12067, i64 %t12070, i64 %t12071)
  %t12073 = add i64 0, 0
  ret i64 %t12073
L2517:
  br label %L2518
L2518:
  %t12074 = load i64, ptr %slot_0
  %t12075 = add i64 0, 3
  %t12076 = icmp eq i64 %t12074, %t12075
  %t12077 = zext i1 %t12076 to i64
  %t12078 = icmp ne i64 %t12077, 0
  br i1 %t12078, label %L2519, label %L2520
L2519:
  %t12079 = load i64, ptr %slot_1
  %t12080 = add i64 0, 0
  %t12081 = inttoptr i64 %t12079 to ptr
  %t12082 = call i64 @axiom_str_byte_at(ptr %t12081, i64 %t12080)
  %t12083 = add i64 0, 45
  %t12084 = icmp eq i64 %t12082, %t12083
  %t12085 = zext i1 %t12084 to i64
  %t12086 = icmp ne i64 %t12085, 0
  br i1 %t12086, label %L2521, label %L2522
L2521:
  %t12087 = load i64, ptr %slot_1
  %t12088 = add i64 0, 1
  %t12089 = inttoptr i64 %t12087 to ptr
  %t12090 = call i64 @axiom_str_byte_at(ptr %t12089, i64 %t12088)
  %t12091 = add i64 0, 45
  %t12092 = icmp eq i64 %t12090, %t12091
  %t12093 = zext i1 %t12092 to i64
  br label %L2522
L2522:
  %t12094 = phi i64 [ %t12085, %L2519 ], [ %t12093, %L2521 ]
  %t12095 = xor i64 %t12094, 1
  br label %L2520
L2520:
  %t12096 = phi i64 [ %t12077, %L2518 ], [ %t12095, %L2522 ]
  %t12097 = icmp ne i64 %t12096, 0
  br i1 %t12097, label %L2523, label %L2524
L2523:
  %t12098 = ptrtoint ptr @.str.826 to i64
  %t12099 = load i64, ptr %slot_1
  %t12100 = add i64 0, 2
  %t12101 = call ptr @axiom_io_arg(i64 %t12100)
  %t12102 = ptrtoint ptr %t12101 to i64
  %t12103 = call i64 @s1_fn_compile(i64 %t12098, i64 %t12099, i64 %t12102)
  %t12104 = add i64 0, 0
  ret i64 %t12104
L2524:
  br label %L2525
L2525:
  %t12105 = load i64, ptr %slot_0
  %t12106 = add i64 0, 4
  %t12107 = icmp eq i64 %t12105, %t12106
  %t12108 = zext i1 %t12107 to i64
  %t12109 = icmp ne i64 %t12108, 0
  br i1 %t12109, label %L2526, label %L2527
L2526:
  %t12110 = load i64, ptr %slot_1
  %t12111 = ptrtoint ptr @.str.827 to i64
  %t12112 = call i64 @s1_fn_is_mode(i64 %t12110, i64 %t12111)
  %t12113 = icmp ne i64 %t12112, 0
  br i1 %t12113, label %L2529, label %L2528
L2528:
  %t12114 = load i64, ptr %slot_1
  %t12115 = ptrtoint ptr @.str.828 to i64
  %t12116 = call i64 @s1_fn_is_mode(i64 %t12114, i64 %t12115)
  br label %L2529
L2529:
  %t12117 = phi i64 [ %t12112, %L2526 ], [ %t12116, %L2528 ]
  %t12118 = icmp ne i64 %t12117, 0
  br i1 %t12118, label %L2531, label %L2530
L2530:
  %t12119 = load i64, ptr %slot_1
  %t12120 = ptrtoint ptr @.str.829 to i64
  %t12121 = call i64 @s1_fn_is_mode(i64 %t12119, i64 %t12120)
  br label %L2531
L2531:
  %t12122 = phi i64 [ %t12117, %L2529 ], [ %t12121, %L2530 ]
  %t12123 = icmp ne i64 %t12122, 0
  br i1 %t12123, label %L2533, label %L2532
L2532:
  %t12124 = load i64, ptr %slot_1
  %t12125 = ptrtoint ptr @.str.830 to i64
  %t12126 = call i64 @s1_fn_is_mode(i64 %t12124, i64 %t12125)
  br label %L2533
L2533:
  %t12127 = phi i64 [ %t12122, %L2531 ], [ %t12126, %L2532 ]
  %t12128 = icmp ne i64 %t12127, 0
  br i1 %t12128, label %L2535, label %L2534
L2534:
  %t12129 = load i64, ptr %slot_1
  %t12130 = ptrtoint ptr @.str.831 to i64
  %t12131 = call i64 @s1_fn_is_mode(i64 %t12129, i64 %t12130)
  br label %L2535
L2535:
  %t12132 = phi i64 [ %t12127, %L2533 ], [ %t12131, %L2534 ]
  %t12133 = icmp ne i64 %t12132, 0
  br i1 %t12133, label %L2537, label %L2536
L2536:
  %t12134 = load i64, ptr %slot_1
  %t12135 = ptrtoint ptr @.str.832 to i64
  %t12136 = call i64 @s1_fn_is_mode(i64 %t12134, i64 %t12135)
  br label %L2537
L2537:
  %t12137 = phi i64 [ %t12132, %L2535 ], [ %t12136, %L2536 ]
  br label %L2527
L2527:
  %t12138 = phi i64 [ %t12108, %L2525 ], [ %t12137, %L2537 ]
  %t12139 = icmp ne i64 %t12138, 0
  br i1 %t12139, label %L2538, label %L2539
L2538:
  %t12140 = load i64, ptr %slot_1
  %t12141 = add i64 0, 2
  %t12142 = call ptr @axiom_io_arg(i64 %t12141)
  %t12143 = ptrtoint ptr %t12142 to i64
  %t12144 = add i64 0, 3
  %t12145 = call ptr @axiom_io_arg(i64 %t12144)
  %t12146 = ptrtoint ptr %t12145 to i64
  %t12147 = call i64 @s1_fn_compile(i64 %t12140, i64 %t12143, i64 %t12146)
  %t12148 = add i64 0, 0
  ret i64 %t12148
L2539:
  br label %L2540
L2540:
  %t12149 = ptrtoint ptr @.str.833 to i64
  %t12150 = inttoptr i64 %t12149 to ptr
  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr %t12150)
  call i32 (ptr, ...) @printf(ptr @.s1_nl)
  %t12151 = add i64 0, 1
  call void @axiom_io_exit(i64 %t12151)
  %t12152 = add i64 0, 1
  ret i64 %t12152
}

define i32 @main(i32 %argc, ptr %argv) {
entry:
  call void @axiom_io_set_args(i32 %argc, ptr %argv)
  %res = call i64 @s1_fn_main()
  call i32 (ptr, ...) @printf(ptr @.s1_fmt, i64 %res)
  ret i32 0
}

@.str.0 = private unnamed_addr constant [7 x i8] c"module\00"
@.str.1 = private unnamed_addr constant [3 x i8] c"fn\00"
@.str.2 = private unnamed_addr constant [4 x i8] c"let\00"
@.str.3 = private unnamed_addr constant [4 x i8] c"mut\00"
@.str.4 = private unnamed_addr constant [3 x i8] c"if\00"
@.str.5 = private unnamed_addr constant [5 x i8] c"else\00"
@.str.6 = private unnamed_addr constant [6 x i8] c"while\00"
@.str.7 = private unnamed_addr constant [7 x i8] c"return\00"
@.str.8 = private unnamed_addr constant [5 x i8] c"true\00"
@.str.9 = private unnamed_addr constant [6 x i8] c"false\00"
@.str.10 = private unnamed_addr constant [7 x i8] c"import\00"
@.str.11 = private unnamed_addr constant [6 x i8] c"table\00"
@.str.12 = private unnamed_addr constant [5 x i8] c"uses\00"
@.str.13 = private unnamed_addr constant [9 x i8] c"requires\00"
@.str.14 = private unnamed_addr constant [8 x i8] c"ensures\00"
@.str.15 = private unnamed_addr constant [6 x i8] c"trait\00"
@.str.16 = private unnamed_addr constant [5 x i8] c"impl\00"
@.str.17 = private unnamed_addr constant [4 x i8] c"for\00"
@.str.18 = private unnamed_addr constant [9 x i8] c"comptime\00"
@.str.19 = private unnamed_addr constant [6 x i8] c"arena\00"
@.str.20 = private unnamed_addr constant [7 x i8] c"struct\00"
@.str.21 = private unnamed_addr constant [8 x i8] c"durable\00"
@.str.22 = private unnamed_addr constant [10 x i8] c"typestate\00"
@.str.23 = private unnamed_addr constant [5 x i8] c"enum\00"
@.str.24 = private unnamed_addr constant [7 x i8] c"effect\00"
@.str.25 = private unnamed_addr constant [7 x i8] c"handle\00"
@.str.26 = private unnamed_addr constant [5 x i8] c"with\00"
@.str.27 = private unnamed_addr constant [5 x i8] c"test\00"
@.str.28 = private unnamed_addr constant [7 x i8] c"extern\00"
@.str.29 = private unnamed_addr constant [9 x i8] c"reactive\00"
@.str.30 = private unnamed_addr constant [5 x i8] c"take\00"
@.str.31 = private unnamed_addr constant [6 x i8] c"fails\00"
@.str.32 = private unnamed_addr constant [10 x i8] c"invariant\00"
@.str.33 = private unnamed_addr constant [10 x i8] c"decreases\00"
@.str.34 = private unnamed_addr constant [4 x i8] c"old\00"
@.str.35 = private unnamed_addr constant [3 x i8] c"in\00"
@.str.36 = private unnamed_addr constant [6 x i8] c"break\00"
@.str.37 = private unnamed_addr constant [9 x i8] c"continue\00"
@.str.38 = private unnamed_addr constant [6 x i8] c"match\00"
@.str.39 = private unnamed_addr constant [5 x i8] c"fail\00"
@.str.40 = private unnamed_addr constant [6 x i8] c"audit\00"
@.str.41 = private unnamed_addr constant [11 x i8] c"declassify\00"
@.str.42 = private unnamed_addr constant [9 x i8] c"sanitize\00"
@.str.43 = private unnamed_addr constant [2 x i8] c"_\00"
@.str.44 = private unnamed_addr constant [4 x i8] c"+%=\00"
@.str.45 = private unnamed_addr constant [4 x i8] c"..=\00"
@.str.46 = private unnamed_addr constant [3 x i8] c"->\00"
@.str.47 = private unnamed_addr constant [3 x i8] c"==\00"
@.str.48 = private unnamed_addr constant [3 x i8] c"!=\00"
@.str.49 = private unnamed_addr constant [3 x i8] c"<=\00"
@.str.50 = private unnamed_addr constant [3 x i8] c">=\00"
@.str.51 = private unnamed_addr constant [3 x i8] c"+=\00"
@.str.52 = private unnamed_addr constant [3 x i8] c"-=\00"
@.str.53 = private unnamed_addr constant [3 x i8] c"&&\00"
@.str.54 = private unnamed_addr constant [3 x i8] c"||\00"
@.str.55 = private unnamed_addr constant [3 x i8] c"::\00"
@.str.56 = private unnamed_addr constant [3 x i8] c"..\00"
@.str.57 = private unnamed_addr constant [3 x i8] c"=>\00"
@.str.58 = private unnamed_addr constant [3 x i8] c"+%\00"
@.str.59 = private unnamed_addr constant [3 x i8] c"-%\00"
@.str.60 = private unnamed_addr constant [3 x i8] c"*%\00"
@.str.61 = private unnamed_addr constant [3 x i8] c"*=\00"
@.str.62 = private unnamed_addr constant [3 x i8] c"/=\00"
@.str.63 = private unnamed_addr constant [3 x i8] c"/*\00"
@.str.64 = private unnamed_addr constant [3 x i8] c"<<\00"
@.str.65 = private unnamed_addr constant [3 x i8] c">>\00"
@.str.66 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.67 = private unnamed_addr constant [2 x i8] c")\00"
@.str.68 = private unnamed_addr constant [2 x i8] c"{\00"
@.str.69 = private unnamed_addr constant [2 x i8] c"}\00"
@.str.70 = private unnamed_addr constant [2 x i8] c",\00"
@.str.71 = private unnamed_addr constant [2 x i8] c":\00"
@.str.72 = private unnamed_addr constant [2 x i8] c";\00"
@.str.73 = private unnamed_addr constant [2 x i8] c".\00"
@.str.74 = private unnamed_addr constant [2 x i8] c"[\00"
@.str.75 = private unnamed_addr constant [2 x i8] c"]\00"
@.str.76 = private unnamed_addr constant [2 x i8] c"+\00"
@.str.77 = private unnamed_addr constant [2 x i8] c"-\00"
@.str.78 = private unnamed_addr constant [2 x i8] c"*\00"
@.str.79 = private unnamed_addr constant [2 x i8] c"/\00"
@.str.80 = private unnamed_addr constant [2 x i8] c"%\00"
@.str.81 = private unnamed_addr constant [2 x i8] c"!\00"
@.str.82 = private unnamed_addr constant [2 x i8] c"|\00"
@.str.83 = private unnamed_addr constant [2 x i8] c"=\00"
@.str.84 = private unnamed_addr constant [2 x i8] c"<\00"
@.str.85 = private unnamed_addr constant [2 x i8] c">\00"
@.str.86 = private unnamed_addr constant [2 x i8] c"&\00"
@.str.87 = private unnamed_addr constant [2 x i8] c"^\00"
@.str.88 = private unnamed_addr constant [2 x i8] c"?\00"
@.str.89 = private unnamed_addr constant [2 x i8] c"@\00"
@.str.90 = private unnamed_addr constant [4 x i8] c"u64\00"
@.str.91 = private unnamed_addr constant [5 x i8] c"bool\00"
@.str.92 = private unnamed_addr constant [4 x i8] c"str\00"
@.str.93 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.94 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.95 = private unnamed_addr constant [4 x i8] c"Str\00"
@.str.96 = private unnamed_addr constant [4 x i8] c"len\00"
@.str.97 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.98 = private unnamed_addr constant [1 x i8] c"\00"
@.str.99 = private unnamed_addr constant [14 x i8] c"axiom_str_len\00"
@.str.100 = private unnamed_addr constant [4 x i8] c"Str\00"
@.str.101 = private unnamed_addr constant [8 x i8] c"byte_at\00"
@.str.102 = private unnamed_addr constant [3 x i8] c"su\00"
@.str.103 = private unnamed_addr constant [1 x i8] c"\00"
@.str.104 = private unnamed_addr constant [18 x i8] c"axiom_str_byte_at\00"
@.str.105 = private unnamed_addr constant [4 x i8] c"Str\00"
@.str.106 = private unnamed_addr constant [9 x i8] c"eq_slice\00"
@.str.107 = private unnamed_addr constant [5 x i8] c"suus\00"
@.str.108 = private unnamed_addr constant [1 x i8] c"\00"
@.str.109 = private unnamed_addr constant [19 x i8] c"axiom_str_eq_slice\00"
@.str.110 = private unnamed_addr constant [4 x i8] c"Str\00"
@.str.111 = private unnamed_addr constant [9 x i8] c"slice_eq\00"
@.str.112 = private unnamed_addr constant [6 x i8] c"suuuu\00"
@.str.113 = private unnamed_addr constant [1 x i8] c"\00"
@.str.114 = private unnamed_addr constant [19 x i8] c"axiom_str_slice_eq\00"
@.str.115 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.116 = private unnamed_addr constant [5 x i8] c"argc\00"
@.str.117 = private unnamed_addr constant [1 x i8] c"\00"
@.str.118 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.119 = private unnamed_addr constant [14 x i8] c"axiom_io_argc\00"
@.str.120 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.121 = private unnamed_addr constant [4 x i8] c"arg\00"
@.str.122 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.123 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.124 = private unnamed_addr constant [13 x i8] c"axiom_io_arg\00"
@.str.125 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.126 = private unnamed_addr constant [10 x i8] c"read_file\00"
@.str.127 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.128 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.129 = private unnamed_addr constant [19 x i8] c"axiom_io_read_file\00"
@.str.130 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.131 = private unnamed_addr constant [13 x i8] c"read_sibling\00"
@.str.132 = private unnamed_addr constant [5 x i8] c"ssuu\00"
@.str.133 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.134 = private unnamed_addr constant [22 x i8] c"axiom_io_read_sibling\00"
@.str.135 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.136 = private unnamed_addr constant [13 x i8] c"check_z3_buf\00"
@.str.137 = private unnamed_addr constant [1 x i8] c"\00"
@.str.138 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.139 = private unnamed_addr constant [22 x i8] c"axiom_io_check_z3_buf\00"
@.str.140 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.141 = private unnamed_addr constant [5 x i8] c"exit\00"
@.str.142 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.143 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.144 = private unnamed_addr constant [14 x i8] c"axiom_io_exit\00"
@.str.145 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.146 = private unnamed_addr constant [6 x i8] c"reset\00"
@.str.147 = private unnamed_addr constant [1 x i8] c"\00"
@.str.148 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.149 = private unnamed_addr constant [16 x i8] c"axiom_out_reset\00"
@.str.150 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.151 = private unnamed_addr constant [4 x i8] c"len\00"
@.str.152 = private unnamed_addr constant [1 x i8] c"\00"
@.str.153 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.154 = private unnamed_addr constant [14 x i8] c"axiom_out_len\00"
@.str.155 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.156 = private unnamed_addr constant [9 x i8] c"snapshot\00"
@.str.157 = private unnamed_addr constant [1 x i8] c"\00"
@.str.158 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.159 = private unnamed_addr constant [19 x i8] c"axiom_out_snapshot\00"
@.str.160 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.161 = private unnamed_addr constant [4 x i8] c"str\00"
@.str.162 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.163 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.164 = private unnamed_addr constant [14 x i8] c"axiom_out_str\00"
@.str.165 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.166 = private unnamed_addr constant [4 x i8] c"u64\00"
@.str.167 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.168 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.169 = private unnamed_addr constant [14 x i8] c"axiom_out_u64\00"
@.str.170 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.171 = private unnamed_addr constant [5 x i8] c"byte\00"
@.str.172 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.173 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.174 = private unnamed_addr constant [15 x i8] c"axiom_out_byte\00"
@.str.175 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.176 = private unnamed_addr constant [6 x i8] c"slice\00"
@.str.177 = private unnamed_addr constant [4 x i8] c"suu\00"
@.str.178 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.179 = private unnamed_addr constant [16 x i8] c"axiom_out_slice\00"
@.str.180 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.181 = private unnamed_addr constant [11 x i8] c"sign_macho\00"
@.str.182 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.183 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.184 = private unnamed_addr constant [21 x i8] c"axiom_out_sign_macho\00"
@.str.185 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.186 = private unnamed_addr constant [12 x i8] c"append_cert\00"
@.str.187 = private unnamed_addr constant [3 x i8] c"su\00"
@.str.188 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.189 = private unnamed_addr constant [22 x i8] c"axiom_out_append_cert\00"
@.str.190 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.191 = private unnamed_addr constant [11 x i8] c"write_file\00"
@.str.192 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.193 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.194 = private unnamed_addr constant [21 x i8] c"axiom_out_write_file\00"
@.str.195 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.196 = private unnamed_addr constant [16 x i8] c"write_exec_file\00"
@.str.197 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.198 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.199 = private unnamed_addr constant [26 x i8] c"axiom_out_write_exec_file\00"
@.str.200 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.201 = private unnamed_addr constant [4 x i8] c"new\00"
@.str.202 = private unnamed_addr constant [1 x i8] c"\00"
@.str.203 = private unnamed_addr constant [1 x i8] c"\00"
@.str.204 = private unnamed_addr constant [14 x i8] c"axiom_vec_new\00"
@.str.205 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.206 = private unnamed_addr constant [5 x i8] c"push\00"
@.str.207 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.208 = private unnamed_addr constant [1 x i8] c"\00"
@.str.209 = private unnamed_addr constant [15 x i8] c"axiom_vec_push\00"
@.str.210 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.211 = private unnamed_addr constant [4 x i8] c"get\00"
@.str.212 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.213 = private unnamed_addr constant [1 x i8] c"\00"
@.str.214 = private unnamed_addr constant [14 x i8] c"axiom_vec_get\00"
@.str.215 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.216 = private unnamed_addr constant [4 x i8] c"set\00"
@.str.217 = private unnamed_addr constant [3 x i8] c"uu\00"
@.str.218 = private unnamed_addr constant [1 x i8] c"\00"
@.str.219 = private unnamed_addr constant [14 x i8] c"axiom_vec_set\00"
@.str.220 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.221 = private unnamed_addr constant [4 x i8] c"len\00"
@.str.222 = private unnamed_addr constant [1 x i8] c"\00"
@.str.223 = private unnamed_addr constant [1 x i8] c"\00"
@.str.224 = private unnamed_addr constant [14 x i8] c"axiom_vec_len\00"
@.str.225 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.226 = private unnamed_addr constant [4 x i8] c"pop\00"
@.str.227 = private unnamed_addr constant [1 x i8] c"\00"
@.str.228 = private unnamed_addr constant [1 x i8] c"\00"
@.str.229 = private unnamed_addr constant [14 x i8] c"axiom_vec_pop\00"
@.str.230 = private unnamed_addr constant [4 x i8] c"Vec\00"
@.str.231 = private unnamed_addr constant [13 x i8] c"wrapping_sum\00"
@.str.232 = private unnamed_addr constant [1 x i8] c"\00"
@.str.233 = private unnamed_addr constant [1 x i8] c"\00"
@.str.234 = private unnamed_addr constant [14 x i8] c"axiom_vec_sum\00"
@.str.235 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.236 = private unnamed_addr constant [4 x i8] c"new\00"
@.str.237 = private unnamed_addr constant [1 x i8] c"\00"
@.str.238 = private unnamed_addr constant [1 x i8] c"\00"
@.str.239 = private unnamed_addr constant [14 x i8] c"axiom_map_new\00"
@.str.240 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.241 = private unnamed_addr constant [4 x i8] c"set\00"
@.str.242 = private unnamed_addr constant [3 x i8] c"uu\00"
@.str.243 = private unnamed_addr constant [1 x i8] c"\00"
@.str.244 = private unnamed_addr constant [14 x i8] c"axiom_map_set\00"
@.str.245 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.246 = private unnamed_addr constant [4 x i8] c"get\00"
@.str.247 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.248 = private unnamed_addr constant [1 x i8] c"\00"
@.str.249 = private unnamed_addr constant [14 x i8] c"axiom_map_get\00"
@.str.250 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.251 = private unnamed_addr constant [4 x i8] c"has\00"
@.str.252 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.253 = private unnamed_addr constant [1 x i8] c"\00"
@.str.254 = private unnamed_addr constant [14 x i8] c"axiom_map_has\00"
@.str.255 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.256 = private unnamed_addr constant [4 x i8] c"len\00"
@.str.257 = private unnamed_addr constant [1 x i8] c"\00"
@.str.258 = private unnamed_addr constant [1 x i8] c"\00"
@.str.259 = private unnamed_addr constant [14 x i8] c"axiom_map_len\00"
@.str.260 = private unnamed_addr constant [4 x i8] c"Map\00"
@.str.261 = private unnamed_addr constant [7 x i8] c"remove\00"
@.str.262 = private unnamed_addr constant [2 x i8] c"u\00"
@.str.263 = private unnamed_addr constant [1 x i8] c"\00"
@.str.264 = private unnamed_addr constant [17 x i8] c"axiom_map_remove\00"
@.str.265 = private unnamed_addr constant [11 x i8] c"an integer\00"
@.str.266 = private unnamed_addr constant [7 x i8] c"a bool\00"
@.str.267 = private unnamed_addr constant [11 x i8] c"a variable\00"
@.str.268 = private unnamed_addr constant [12 x i8] c"an operator\00"
@.str.269 = private unnamed_addr constant [7 x i8] c"a call\00"
@.str.270 = private unnamed_addr constant [9 x i8] c"a string\00"
@.str.271 = private unnamed_addr constant [4 x i8] c"`!`\00"
@.str.272 = private unnamed_addr constant [11 x i8] c"`comptime`\00"
@.str.273 = private unnamed_addr constant [14 x i8] c"a method call\00"
@.str.274 = private unnamed_addr constant [15 x i8] c"a table column\00"
@.str.275 = private unnamed_addr constant [9 x i8] c"a vector\00"
@.str.276 = private unnamed_addr constant [9 x i8] c"an index\00"
@.str.277 = private unnamed_addr constant [6 x i8] c"`let`\00"
@.str.278 = private unnamed_addr constant [14 x i8] c"an assignment\00"
@.str.279 = private unnamed_addr constant [9 x i8] c"`return`\00"
@.str.280 = private unnamed_addr constant [5 x i8] c"`if`\00"
@.str.281 = private unnamed_addr constant [8 x i8] c"`while`\00"
@.str.282 = private unnamed_addr constant [14 x i8] c"an expression\00"
@.str.283 = private unnamed_addr constant [32 x i8] c"an assignment to a table column\00"
@.str.284 = private unnamed_addr constant [8 x i8] c"`arena`\00"
@.str.285 = private unnamed_addr constant [8 x i8] c"a block\00"
@.str.286 = private unnamed_addr constant [8 x i8] c"a table\00"
@.str.287 = private unnamed_addr constant [10 x i8] c"an `impl`\00"
@.str.288 = private unnamed_addr constant [2 x i8] c":\00"
@.str.289 = private unnamed_addr constant [2 x i8] c":\00"
@.str.290 = private unnamed_addr constant [3 x i8] c": \00"
@.str.291 = private unnamed_addr constant [21 x i8] c"[axiomc-self] error:\00"
@.str.292 = private unnamed_addr constant [2 x i8] c"`\00"
@.str.293 = private unnamed_addr constant [2 x i8] c"`\00"
@.str.294 = private unnamed_addr constant [13 x i8] c"syntax node \00"
@.str.295 = private unnamed_addr constant [34 x i8] c"[axiomc-self] error: cannot write\00"
@.str.296 = private unnamed_addr constant [46 x i8] c"cannot read this module, or its file is empty\00"
@.str.297 = private unnamed_addr constant [40 x i8] c"the file of this module has a zero byte\00"
@.str.298 = private unnamed_addr constant [7 x i8] c"module\00"
@.str.299 = private unnamed_addr constant [25 x i8] c"expected `module <name>`\00"
@.str.300 = private unnamed_addr constant [44 x i8] c"the module has another name than its import\00"
@.str.301 = private unnamed_addr constant [7 x i8] c"import\00"
@.str.302 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.303 = private unnamed_addr constant [39 x i8] c"[axiomc-self] error: cannot read input\00"
@.str.304 = private unnamed_addr constant [1 x i8] c"\00"
@.str.305 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.306 = private unnamed_addr constant [46 x i8] c"a string must end in the line where it starts\00"
@.str.307 = private unnamed_addr constant [53 x i8] c"unknown escape in a string: use \5Cn, \5Ct, \5Cr, \5C\22 or \5C\5C\00"
@.str.308 = private unnamed_addr constant [32 x i8] c"the integer does not fit in u64\00"
@.str.309 = private unnamed_addr constant [52 x i8] c"only decimal integers are in the self-hosted subset\00"
@.str.310 = private unnamed_addr constant [18 x i8] c"unknown character\00"
@.str.311 = private unnamed_addr constant [10 x i8] c"expected \00"
@.str.312 = private unnamed_addr constant [28 x i8] c", found the end of the file\00"
@.str.313 = private unnamed_addr constant [9 x i8] c", found \00"
@.str.314 = private unnamed_addr constant [1 x i8] c"\00"
@.str.315 = private unnamed_addr constant [42 x i8] c"the program nests deeper than 1000 levels\00"
@.str.316 = private unnamed_addr constant [21 x i8] c"the name of a method\00"
@.str.317 = private unnamed_addr constant [4 x i8] c"`(`\00"
@.str.318 = private unnamed_addr constant [11 x i8] c"`,` or `)`\00"
@.str.319 = private unnamed_addr constant [4 x i8] c"`]`\00"
@.str.320 = private unnamed_addr constant [21 x i8] c"the name of a column\00"
@.str.321 = private unnamed_addr constant [11 x i8] c"`,` or `)`\00"
@.str.322 = private unnamed_addr constant [14 x i8] c"an expression\00"
@.str.323 = private unnamed_addr constant [4 x i8] c"`(`\00"
@.str.324 = private unnamed_addr constant [4 x i8] c"`)`\00"
@.str.325 = private unnamed_addr constant [11 x i8] c"`,` or `]`\00"
@.str.326 = private unnamed_addr constant [4 x i8] c"`)`\00"
@.str.327 = private unnamed_addr constant [19 x i8] c"the key of a table\00"
@.str.328 = private unnamed_addr constant [9 x i8] c"no value\00"
@.str.329 = private unnamed_addr constant [7 x i8] c"a type\00"
@.str.330 = private unnamed_addr constant [1 x i8] c"\00"
@.str.331 = private unnamed_addr constant [84 x i8] c" may not be the type of a parameter, a result or a column in the self-hosted subset\00"
@.str.332 = private unnamed_addr constant [6 x i8] c"type \00"
@.str.333 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.334 = private unnamed_addr constant [5 x i8] c"`if`\00"
@.str.335 = private unnamed_addr constant [7 x i8] c"a name\00"
@.str.336 = private unnamed_addr constant [4 x i8] c"`=`\00"
@.str.337 = private unnamed_addr constant [4 x i8] c"`;`\00"
@.str.338 = private unnamed_addr constant [76 x i8] c"only a variable or a table column can be assigned in the self-hosted subset\00"
@.str.339 = private unnamed_addr constant [4 x i8] c"`;`\00"
@.str.340 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.341 = private unnamed_addr constant [4 x i8] c"`;`\00"
@.str.342 = private unnamed_addr constant [11 x i8] c"`;` or `}`\00"
@.str.343 = private unnamed_addr constant [20 x i8] c"the name of a table\00"
@.str.344 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.345 = private unnamed_addr constant [21 x i8] c"the name of a column\00"
@.str.346 = private unnamed_addr constant [4 x i8] c"`:`\00"
@.str.347 = private unnamed_addr constant [11 x i8] c"`,` or `}`\00"
@.str.348 = private unnamed_addr constant [57 x i8] c"a table without columns is not in the self-hosted subset\00"
@.str.349 = private unnamed_addr constant [1 x i8] c"\00"
@.str.350 = private unnamed_addr constant [18 x i8] c" is defined twice\00"
@.str.351 = private unnamed_addr constant [4 x i8] c"`(`\00"
@.str.352 = private unnamed_addr constant [24 x i8] c"the name of a parameter\00"
@.str.353 = private unnamed_addr constant [5 x i8] c"self\00"
@.str.354 = private unnamed_addr constant [42 x i8] c"a method starts with the parameter `self`\00"
@.str.355 = private unnamed_addr constant [4 x i8] c"`:`\00"
@.str.356 = private unnamed_addr constant [11 x i8] c"`,` or `)`\00"
@.str.357 = private unnamed_addr constant [21 x i8] c"the parameter `self`\00"
@.str.358 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.359 = private unnamed_addr constant [22 x i8] c"the name of an effect\00"
@.str.360 = private unnamed_addr constant [11 x i8] c"`,` or `}`\00"
@.str.361 = private unnamed_addr constant [5 x i8] c"`fn`\00"
@.str.362 = private unnamed_addr constant [23 x i8] c"the name of a function\00"
@.str.363 = private unnamed_addr constant [10 x i8] c"a second \00"
@.str.364 = private unnamed_addr constant [41 x i8] c" clause is not in the self-hosted subset\00"
@.str.365 = private unnamed_addr constant [22 x i8] c"a name for the result\00"
@.str.366 = private unnamed_addr constant [4 x i8] c"`|`\00"
@.str.367 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.368 = private unnamed_addr constant [11 x i8] c"`,` or `}`\00"
@.str.369 = private unnamed_addr constant [20 x i8] c"the name of a trait\00"
@.str.370 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.371 = private unnamed_addr constant [12 x i8] c"`fn` or `}`\00"
@.str.372 = private unnamed_addr constant [21 x i8] c"the name of a method\00"
@.str.373 = private unnamed_addr constant [1 x i8] c"\00"
@.str.374 = private unnamed_addr constant [18 x i8] c" is defined twice\00"
@.str.375 = private unnamed_addr constant [54 x i8] c"`;`, as only a signature is in the self-hosted subset\00"
@.str.376 = private unnamed_addr constant [20 x i8] c"the name of a trait\00"
@.str.377 = private unnamed_addr constant [6 x i8] c"`for`\00"
@.str.378 = private unnamed_addr constant [4 x i8] c"`{`\00"
@.str.379 = private unnamed_addr constant [38 x i8] c"a file has one `module`, at its start\00"
@.str.380 = private unnamed_addr constant [23 x i8] c"the name of the module\00"
@.str.381 = private unnamed_addr constant [21 x i8] c"the name of a module\00"
@.str.382 = private unnamed_addr constant [47 x i8] c"an `import` comes before the items of a module\00"
@.str.383 = private unnamed_addr constant [33 x i8] c"`fn`, `table`, `trait` or `impl`\00"
@.str.384 = private unnamed_addr constant [8 x i8] c"Console\00"
@.str.385 = private unnamed_addr constant [1 x i8] c"\00"
@.str.386 = private unnamed_addr constant [19 x i8] c" is a builtin name\00"
@.str.387 = private unnamed_addr constant [1 x i8] c"\00"
@.str.388 = private unnamed_addr constant [29 x i8] c" is also the name of a table\00"
@.str.389 = private unnamed_addr constant [10 x i8] c"expected \00"
@.str.390 = private unnamed_addr constant [9 x i8] c", found \00"
@.str.391 = private unnamed_addr constant [1 x i8] c"\00"
@.str.392 = private unnamed_addr constant [62 x i8] c" needs an effect that the function does not declare in `uses`\00"
@.str.393 = private unnamed_addr constant [1 x i8] c"\00"
@.str.394 = private unnamed_addr constant [72 x i8] c" uses a table inside of `arena`, which is not in the self-hosted subset\00"
@.str.395 = private unnamed_addr constant [1 x i8] c"\00"
@.str.396 = private unnamed_addr constant [62 x i8] c" needs an effect that the function does not declare in `uses`\00"
@.str.397 = private unnamed_addr constant [1 x i8] c"\00"
@.str.398 = private unnamed_addr constant [67 x i8] c" is called with another number of arguments than it has parameters\00"
@.str.399 = private unnamed_addr constant [1 x i8] c"\00"
@.str.400 = private unnamed_addr constant [67 x i8] c" is called with another number of arguments than it has parameters\00"
@.str.401 = private unnamed_addr constant [8 x i8] c"method \00"
@.str.402 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.403 = private unnamed_addr constant [52 x i8] c"Stage-1 MVS Error: cannot mutate immutable binding \00"
@.str.404 = private unnamed_addr constant [1 x i8] c"\00"
@.str.405 = private unnamed_addr constant [1 x i8] c"\00"
@.str.406 = private unnamed_addr constant [88 x i8] c" is from outside of the `arena` that changes it, which is not in the self-hosted subset\00"
@.str.407 = private unnamed_addr constant [40 x i8] c"no `impl` in this program has a method \00"
@.str.408 = private unnamed_addr constant [30 x i8] c" for the type of the variable\00"
@.str.409 = private unnamed_addr constant [7 x i8] c"insert\00"
@.str.410 = private unnamed_addr constant [4 x i8] c"len\00"
@.str.411 = private unnamed_addr constant [6 x i8] c"clear\00"
@.str.412 = private unnamed_addr constant [14 x i8] c"table method \00"
@.str.413 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.414 = private unnamed_addr constant [6 x i8] c"print\00"
@.str.415 = private unnamed_addr constant [8 x i8] c"method \00"
@.str.416 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.417 = private unnamed_addr constant [8 x i8] c"Console\00"
@.str.418 = private unnamed_addr constant [65 x i8] c"`Console.print` without a value is not in the self-hosted subset\00"
@.str.419 = private unnamed_addr constant [67 x i8] c"`Console.print` prints u64, bool and str in the self-hosted subset\00"
@.str.420 = private unnamed_addr constant [8 x i8] c"Console\00"
@.str.421 = private unnamed_addr constant [16 x i8] c"undefined name \00"
@.str.422 = private unnamed_addr constant [1 x i8] c"\00"
@.str.423 = private unnamed_addr constant [1 x i8] c"\00"
@.str.424 = private unnamed_addr constant [16 x i8] c" is not a table\00"
@.str.425 = private unnamed_addr constant [25 x i8] c"the table has no column \00"
@.str.426 = private unnamed_addr constant [1 x i8] c"\00"
@.str.427 = private unnamed_addr constant [61 x i8] c"`==` and `!=` compare u64 and bool in the self-hosted subset\00"
@.str.428 = private unnamed_addr constant [48 x i8] c" in a contract is not in the self-hosted subset\00"
@.str.429 = private unnamed_addr constant [48 x i8] c" in `comptime` is not in the self-hosted subset\00"
@.str.430 = private unnamed_addr constant [20 x i8] c"undefined function \00"
@.str.431 = private unnamed_addr constant [1 x i8] c"\00"
@.str.432 = private unnamed_addr constant [13 x i8] c" has no type\00"
@.str.433 = private unnamed_addr constant [20 x i8] c"undefined variable \00"
@.str.434 = private unnamed_addr constant [1 x i8] c"\00"
@.str.435 = private unnamed_addr constant [34 x i8] c"arithmetic overflow in `comptime`\00"
@.str.436 = private unnamed_addr constant [31 x i8] c"division by zero in `comptime`\00"
@.str.437 = private unnamed_addr constant [1 x i8] c"\00"
@.str.438 = private unnamed_addr constant [15 x i8] c" gets no value\00"
@.str.439 = private unnamed_addr constant [1 x i8] c"\00"
@.str.440 = private unnamed_addr constant [66 x i8] c" is a copy of a container, which is not in the self-hosted subset\00"
@.str.441 = private unnamed_addr constant [20 x i8] c"undefined variable \00"
@.str.442 = private unnamed_addr constant [1 x i8] c"\00"
@.str.443 = private unnamed_addr constant [52 x i8] c"Stage-1 MVS Error: cannot mutate immutable binding \00"
@.str.444 = private unnamed_addr constant [1 x i8] c"\00"
@.str.445 = private unnamed_addr constant [1 x i8] c"\00"
@.str.446 = private unnamed_addr constant [68 x i8] c" is a container, and assigning one is not in the self-hosted subset\00"
@.str.447 = private unnamed_addr constant [1 x i8] c"\00"
@.str.448 = private unnamed_addr constant [74 x i8] c" would keep a str from an `arena`, which is not in the self-hosted subset\00"
@.str.449 = private unnamed_addr constant [60 x i8] c"`return` inside of `arena` is not in the self-hosted subset\00"
@.str.450 = private unnamed_addr constant [27 x i8] c"the function has no result\00"
@.str.451 = private unnamed_addr constant [20 x i8] c" is not a statement\00"
@.str.452 = private unnamed_addr constant [31 x i8] c"no path reaches this statement\00"
@.str.453 = private unnamed_addr constant [32 x i8] c"no path reaches this expression\00"
@.str.454 = private unnamed_addr constant [86 x i8] c"a block with a value, such as `if` as an expression, is not in the self-hosted subset\00"
@.str.455 = private unnamed_addr constant [1 x i8] c"\00"
@.str.456 = private unnamed_addr constant [85 x i8] c" can end without a result, and an `if` with a value is not in the self-hosted subset\00"
@.str.457 = private unnamed_addr constant [1 x i8] c"\00"
@.str.458 = private unnamed_addr constant [18 x i8] c" is defined twice\00"
@.str.459 = private unnamed_addr constant [3 x i8] c"Io\00"
@.str.460 = private unnamed_addr constant [4 x i8] c"Out\00"
@.str.461 = private unnamed_addr constant [8 x i8] c"Console\00"
@.str.462 = private unnamed_addr constant [8 x i8] c"effect \00"
@.str.463 = private unnamed_addr constant [34 x i8] c" is not in the self-hosted subset\00"
@.str.464 = private unnamed_addr constant [35 x i8] c"the function has no result to name\00"
@.str.465 = private unnamed_addr constant [1 x i8] c"\00"
@.str.466 = private unnamed_addr constant [33 x i8] c" is also the name of a parameter\00"
@.str.467 = private unnamed_addr constant [17 x i8] c"undefined trait \00"
@.str.468 = private unnamed_addr constant [1 x i8] c"\00"
@.str.469 = private unnamed_addr constant [40 x i8] c"the `impl` lacks a method of the trait \00"
@.str.470 = private unnamed_addr constant [1 x i8] c"\00"
@.str.471 = private unnamed_addr constant [1 x i8] c"\00"
@.str.472 = private unnamed_addr constant [41 x i8] c" has another signature than in the trait\00"
@.str.473 = private unnamed_addr constant [50 x i8] c"the `impl` has a method that is not in the trait \00"
@.str.474 = private unnamed_addr constant [1 x i8] c"\00"
@.str.475 = private unnamed_addr constant [1 x i8] c"\00"
@.str.476 = private unnamed_addr constant [18 x i8] c" is defined twice\00"
@.str.477 = private unnamed_addr constant [5 x i8] c"main\00"
@.str.478 = private unnamed_addr constant [51 x i8] c"the self-hosted subset has only `fn main() -> u64`\00"
@.str.479 = private unnamed_addr constant [38 x i8] c"the program has no `fn main() -> u64`\00"
@.str.480 = private unnamed_addr constant [50 x i8] c" is not in the subset of this backend: use --llvm\00"
@.str.481 = private unnamed_addr constant [1 x i8] c"\00"
@.str.482 = private unnamed_addr constant [60 x i8] c" has more parameters than this backend can pass: use --llvm\00"
@.str.483 = private unnamed_addr constant [1 x i8] c"\00"
@.str.484 = private unnamed_addr constant [29 x i8] c" has more than 500 variables\00"
@.str.485 = private unnamed_addr constant [29 x i8] c" has no code in this backend\00"
@.str.486 = private unnamed_addr constant [4 x i8] c"(+ \00"
@.str.487 = private unnamed_addr constant [4 x i8] c"(- \00"
@.str.488 = private unnamed_addr constant [4 x i8] c"(* \00"
@.str.489 = private unnamed_addr constant [6 x i8] c"(div \00"
@.str.490 = private unnamed_addr constant [6 x i8] c"(mod \00"
@.str.491 = private unnamed_addr constant [4 x i8] c"(= \00"
@.str.492 = private unnamed_addr constant [11 x i8] c"(distinct \00"
@.str.493 = private unnamed_addr constant [4 x i8] c"(< \00"
@.str.494 = private unnamed_addr constant [5 x i8] c"(<= \00"
@.str.495 = private unnamed_addr constant [4 x i8] c"(> \00"
@.str.496 = private unnamed_addr constant [5 x i8] c"(>= \00"
@.str.497 = private unnamed_addr constant [6 x i8] c"(and \00"
@.str.498 = private unnamed_addr constant [5 x i8] c"(or \00"
@.str.499 = private unnamed_addr constant [5 x i8] c"true\00"
@.str.500 = private unnamed_addr constant [6 x i8] c"false\00"
@.str.501 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.502 = private unnamed_addr constant [2 x i8] c"c\00"
@.str.503 = private unnamed_addr constant [6 x i8] c"(not \00"
@.str.504 = private unnamed_addr constant [2 x i8] c")\00"
@.str.505 = private unnamed_addr constant [2 x i8] c" \00"
@.str.506 = private unnamed_addr constant [2 x i8] c")\00"
@.str.507 = private unnamed_addr constant [14 x i8] c"(=> (and true\00"
@.str.508 = private unnamed_addr constant [2 x i8] c" \00"
@.str.509 = private unnamed_addr constant [7 x i8] c" (not \00"
@.str.510 = private unnamed_addr constant [2 x i8] c")\00"
@.str.511 = private unnamed_addr constant [3 x i8] c") \00"
@.str.512 = private unnamed_addr constant [7 x i8] c"(let (\00"
@.str.513 = private unnamed_addr constant [3 x i8] c"(s\00"
@.str.514 = private unnamed_addr constant [2 x i8] c" \00"
@.str.515 = private unnamed_addr constant [2 x i8] c")\00"
@.str.516 = private unnamed_addr constant [3 x i8] c"(s\00"
@.str.517 = private unnamed_addr constant [3 x i8] c" c\00"
@.str.518 = private unnamed_addr constant [2 x i8] c")\00"
@.str.519 = private unnamed_addr constant [3 x i8] c") \00"
@.str.520 = private unnamed_addr constant [2 x i8] c")\00"
@.str.521 = private unnamed_addr constant [6 x i8] c"(and \00"
@.str.522 = private unnamed_addr constant [2 x i8] c" \00"
@.str.523 = private unnamed_addr constant [5 x i8] c"true\00"
@.str.524 = private unnamed_addr constant [6 x i8] c"(and \00"
@.str.525 = private unnamed_addr constant [5 x i8] c"(<= \00"
@.str.526 = private unnamed_addr constant [23 x i8] c" 18446744073709551615)\00"
@.str.527 = private unnamed_addr constant [5 x i8] c"(>= \00"
@.str.528 = private unnamed_addr constant [4 x i8] c" 0)\00"
@.str.529 = private unnamed_addr constant [11 x i8] c"(distinct \00"
@.str.530 = private unnamed_addr constant [4 x i8] c" 0)\00"
@.str.531 = private unnamed_addr constant [3 x i8] c") \00"
@.str.532 = private unnamed_addr constant [6 x i8] c"(and \00"
@.str.533 = private unnamed_addr constant [7 x i8] c") (=> \00"
@.str.534 = private unnamed_addr constant [3 x i8] c") \00"
@.str.535 = private unnamed_addr constant [2 x i8] c")\00"
@.str.536 = private unnamed_addr constant [9 x i8] c"(let ((s\00"
@.str.537 = private unnamed_addr constant [2 x i8] c" \00"
@.str.538 = private unnamed_addr constant [4 x i8] c")) \00"
@.str.539 = private unnamed_addr constant [48 x i8] c": the function has too many statements or paths\00"
@.str.540 = private unnamed_addr constant [9 x i8] c"(let ((s\00"
@.str.541 = private unnamed_addr constant [2 x i8] c" \00"
@.str.542 = private unnamed_addr constant [4 x i8] c")) \00"
@.str.543 = private unnamed_addr constant [6 x i8] c"(ite \00"
@.str.544 = private unnamed_addr constant [2 x i8] c" \00"
@.str.545 = private unnamed_addr constant [2 x i8] c" \00"
@.str.546 = private unnamed_addr constant [10 x i8] c"UNPROVEN \00"
@.str.547 = private unnamed_addr constant [16 x i8] c"(declare-const \00"
@.str.548 = private unnamed_addr constant [8 x i8] c" Bool)\0A\00"
@.str.549 = private unnamed_addr constant [21 x i8] c" Int)\0A(assert (<= 0 \00"
@.str.550 = private unnamed_addr constant [25 x i8] c" 18446744073709551615))\0A\00"
@.str.551 = private unnamed_addr constant [37 x i8] c": the self-hosted prover cannot use \00"
@.str.552 = private unnamed_addr constant [59 x i8] c": the self-hosted prover knows only u64 and bool variables\00"
@.str.553 = private unnamed_addr constant [56 x i8] c": it calls a function with effects or with a str result\00"
@.str.554 = private unnamed_addr constant [45 x i8] c"(set-option :timeout 10000)\0A(set-logic ALL)\0A\00"
@.str.555 = private unnamed_addr constant [2 x i8] c"s\00"
@.str.556 = private unnamed_addr constant [2 x i8] c"c\00"
@.str.557 = private unnamed_addr constant [9 x i8] c"(assert \00"
@.str.558 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.559 = private unnamed_addr constant [13 x i8] c"(check-sat)\0A\00"
@.str.560 = private unnamed_addr constant [61 x i8] c"Stage-2 Z3 Proof FAILED (no input satisfies `requires`) for \00"
@.str.561 = private unnamed_addr constant [1 x i8] c"\00"
@.str.562 = private unnamed_addr constant [14 x i8] c"(assert (not \00"
@.str.563 = private unnamed_addr constant [16 x i8] c"))\0A(check-sat)\0A\00"
@.str.564 = private unnamed_addr constant [52 x i8] c"Stage-2 Z3 Proof FAILED (counterexample found) for \00"
@.str.565 = private unnamed_addr constant [1 x i8] c"\00"
@.str.566 = private unnamed_addr constant [63 x i8] c": the contracts of the functions that it calls do not imply it\00"
@.str.567 = private unnamed_addr constant [60 x i8] c": no answer from Z3 (not installed, unknown or out of time)\00"
@.str.568 = private unnamed_addr constant [24 x i8] c"UNPROVEN `requires` of \00"
@.str.569 = private unnamed_addr constant [55 x i8] c": the caller has no `ensures`, so only a run checks it\00"
@.str.570 = private unnamed_addr constant [56 x i8] c"[axiomc-self] Z3 Formal Verification: PROVEN functions:\00"
@.str.571 = private unnamed_addr constant [108 x i8] c"[axiomc-self] UNPROVEN `requires` at calls from functions without `ensures`, checked when the program runs:\00"
@.str.572 = private unnamed_addr constant [3 x i8] c"%t\00"
@.str.573 = private unnamed_addr constant [3 x i8] c"  \00"
@.str.574 = private unnamed_addr constant [4 x i8] c" = \00"
@.str.575 = private unnamed_addr constant [2 x i8] c"L\00"
@.str.576 = private unnamed_addr constant [3 x i8] c":\0A\00"
@.str.577 = private unnamed_addr constant [14 x i8] c"  br label %L\00"
@.str.578 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.579 = private unnamed_addr constant [13 x i8] c"icmp ne i64 \00"
@.str.580 = private unnamed_addr constant [13 x i8] c", 0\0A  br i1 \00"
@.str.581 = private unnamed_addr constant [11 x i8] c", label %L\00"
@.str.582 = private unnamed_addr constant [11 x i8] c", label %L\00"
@.str.583 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.584 = private unnamed_addr constant [14 x i8] c"inttoptr i64 \00"
@.str.585 = private unnamed_addr constant [9 x i8] c" to ptr\0A\00"
@.str.586 = private unnamed_addr constant [7 x i8] c"@.str.\00"
@.str.587 = private unnamed_addr constant [35 x i8] c" = private unnamed_addr constant [\00"
@.str.588 = private unnamed_addr constant [10 x i8] c" x i8] c\22\00"
@.str.589 = private unnamed_addr constant [6 x i8] c"\5C00\22\0A\00"
@.str.590 = private unnamed_addr constant [6 x i8] c"@tbl.\00"
@.str.591 = private unnamed_addr constant [5 x i8] c".col\00"
@.str.592 = private unnamed_addr constant [30 x i8] c".len = internal global i64 0\0A\00"
@.str.593 = private unnamed_addr constant [30 x i8] c".cap = internal global i64 0\0A\00"
@.str.594 = private unnamed_addr constant [29 x i8] c" = internal global ptr null\0A\00"
@.str.595 = private unnamed_addr constant [21 x i8] c"define internal i64 \00"
@.str.596 = private unnamed_addr constant [9 x i8] c".insert(\00"
@.str.597 = private unnamed_addr constant [3 x i8] c", \00"
@.str.598 = private unnamed_addr constant [7 x i8] c"i64 %c\00"
@.str.599 = private unnamed_addr constant [35 x i8] c") {\0Aentry:\0A  %len = load i64, ptr \00"
@.str.600 = private unnamed_addr constant [29 x i8] c".len\0A  %cap = load i64, ptr \00"
@.str.601 = private unnamed_addr constant [86 x i8] c".cap\0A  %full = icmp eq i64 %len, %cap\0A  br i1 %full, label %grow, label %write\0Agrow:\0A\00"
@.str.602 = private unnamed_addr constant [105 x i8] c"  %none = icmp eq i64 %cap, 0\0A  %twice = mul i64 %cap, 2\0A  %new = select i1 %none, i64 1024, i64 %twice\0A\00"
@.str.603 = private unnamed_addr constant [49 x i8] c"  %ob = mul i64 %cap, 8\0A  %nb = mul i64 %new, 8\0A\00"
@.str.604 = private unnamed_addr constant [5 x i8] c"  %o\00"
@.str.605 = private unnamed_addr constant [18 x i8] c" = load ptr, ptr \00"
@.str.606 = private unnamed_addr constant [6 x i8] c"\0A  %n\00"
@.str.607 = private unnamed_addr constant [42 x i8] c" = call ptr @axiom_realloc_aligned(ptr %o\00"
@.str.608 = private unnamed_addr constant [35 x i8] c", i64 %ob, i64 %nb)\0A  store ptr %n\00"
@.str.609 = private unnamed_addr constant [7 x i8] c", ptr \00"
@.str.610 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.611 = private unnamed_addr constant [23 x i8] c"  store i64 %new, ptr \00"
@.str.612 = private unnamed_addr constant [31 x i8] c".cap\0A  br label %write\0Awrite:\0A\00"
@.str.613 = private unnamed_addr constant [5 x i8] c"  %p\00"
@.str.614 = private unnamed_addr constant [18 x i8] c" = load ptr, ptr \00"
@.str.615 = private unnamed_addr constant [6 x i8] c"\0A  %g\00"
@.str.616 = private unnamed_addr constant [38 x i8] c" = getelementptr inbounds i64, ptr %p\00"
@.str.617 = private unnamed_addr constant [26 x i8] c", i64 %len\0A  store i64 %c\00"
@.str.618 = private unnamed_addr constant [9 x i8] c", ptr %g\00"
@.str.619 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.620 = private unnamed_addr constant [50 x i8] c"  %next = add i64 %len, 1\0A  store i64 %next, ptr \00"
@.str.621 = private unnamed_addr constant [24 x i8] c".len\0A  ret i64 %len\0A}\0A\0A\00"
@.str.622 = private unnamed_addr constant [3 x i8] c", \00"
@.str.623 = private unnamed_addr constant [5 x i8] c"i64 \00"
@.str.624 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.625 = private unnamed_addr constant [10 x i8] c"@s1_impl_\00"
@.str.626 = private unnamed_addr constant [2 x i8] c"_\00"
@.str.627 = private unnamed_addr constant [8 x i8] c"@s1_fn_\00"
@.str.628 = private unnamed_addr constant [6 x i8] c"void \00"
@.str.629 = private unnamed_addr constant [5 x i8] c"i64 \00"
@.str.630 = private unnamed_addr constant [4 x i8] c"i8 \00"
@.str.631 = private unnamed_addr constant [5 x i8] c"ptr \00"
@.str.632 = private unnamed_addr constant [3 x i8] c"  \00"
@.str.633 = private unnamed_addr constant [6 x i8] c"call \00"
@.str.634 = private unnamed_addr constant [2 x i8] c"@\00"
@.str.635 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.636 = private unnamed_addr constant [5 x i8] c"ptr \00"
@.str.637 = private unnamed_addr constant [3 x i8] c", \00"
@.str.638 = private unnamed_addr constant [5 x i8] c"ptr \00"
@.str.639 = private unnamed_addr constant [5 x i8] c"i64 \00"
@.str.640 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.641 = private unnamed_addr constant [9 x i8] c"zext i8 \00"
@.str.642 = private unnamed_addr constant [9 x i8] c" to i64\0A\00"
@.str.643 = private unnamed_addr constant [14 x i8] c"ptrtoint ptr \00"
@.str.644 = private unnamed_addr constant [9 x i8] c" to i64\0A\00"
@.str.645 = private unnamed_addr constant [44 x i8] c"  call i32 (ptr, ...) @printf(ptr @.s1_sp)\0A\00"
@.str.646 = private unnamed_addr constant [49 x i8] c"  call i32 (ptr, ...) @printf(ptr @.s1_u64, i64 \00"
@.str.647 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.648 = private unnamed_addr constant [13 x i8] c"icmp ne i64 \00"
@.str.649 = private unnamed_addr constant [5 x i8] c", 0\0A\00"
@.str.650 = private unnamed_addr constant [11 x i8] c"select i1 \00"
@.str.651 = private unnamed_addr constant [33 x i8] c", ptr @.s1_true, ptr @.s1_false\0A\00"
@.str.652 = private unnamed_addr constant [49 x i8] c"  call i32 (ptr, ...) @printf(ptr @.s1_str, ptr \00"
@.str.653 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.654 = private unnamed_addr constant [44 x i8] c"  call i32 (ptr, ...) @printf(ptr @.s1_nl)\0A\00"
@.str.655 = private unnamed_addr constant [21 x i8] c"load i64, ptr %slot_\00"
@.str.656 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.657 = private unnamed_addr constant [13 x i8] c"  store i64 \00"
@.str.658 = private unnamed_addr constant [13 x i8] c", ptr %slot_\00"
@.str.659 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.660 = private unnamed_addr constant [10 x i8] c"call i64 \00"
@.str.661 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.662 = private unnamed_addr constant [20 x i8] c"  store i64 0, ptr \00"
@.str.663 = private unnamed_addr constant [6 x i8] c".len\0A\00"
@.str.664 = private unnamed_addr constant [15 x i8] c"load i64, ptr \00"
@.str.665 = private unnamed_addr constant [6 x i8] c".len\0A\00"
@.str.666 = private unnamed_addr constant [10 x i8] c"call i64 \00"
@.str.667 = private unnamed_addr constant [9 x i8] c".insert(\00"
@.str.668 = private unnamed_addr constant [7 x i8] c", i64 \00"
@.str.669 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.670 = private unnamed_addr constant [22 x i8] c"call i64 @ax.add(i64 \00"
@.str.671 = private unnamed_addr constant [22 x i8] c"call i64 @ax.sub(i64 \00"
@.str.672 = private unnamed_addr constant [22 x i8] c"call i64 @ax.mul(i64 \00"
@.str.673 = private unnamed_addr constant [22 x i8] c"call i64 @ax.div(i64 \00"
@.str.674 = private unnamed_addr constant [22 x i8] c"call i64 @ax.rem(i64 \00"
@.str.675 = private unnamed_addr constant [13 x i8] c"icmp eq i64 \00"
@.str.676 = private unnamed_addr constant [13 x i8] c"icmp ne i64 \00"
@.str.677 = private unnamed_addr constant [14 x i8] c"icmp ult i64 \00"
@.str.678 = private unnamed_addr constant [14 x i8] c"icmp ule i64 \00"
@.str.679 = private unnamed_addr constant [14 x i8] c"icmp ugt i64 \00"
@.str.680 = private unnamed_addr constant [14 x i8] c"icmp uge i64 \00"
@.str.681 = private unnamed_addr constant [11 x i8] c"phi i64 [ \00"
@.str.682 = private unnamed_addr constant [5 x i8] c", %L\00"
@.str.683 = private unnamed_addr constant [7 x i8] c" ], [ \00"
@.str.684 = private unnamed_addr constant [5 x i8] c", %L\00"
@.str.685 = private unnamed_addr constant [4 x i8] c" ]\0A\00"
@.str.686 = private unnamed_addr constant [3 x i8] c", \00"
@.str.687 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.688 = private unnamed_addr constant [9 x i8] c"zext i1 \00"
@.str.689 = private unnamed_addr constant [9 x i8] c" to i64\0A\00"
@.str.690 = private unnamed_addr constant [23 x i8] c"call ptr @ax.cell(ptr \00"
@.str.691 = private unnamed_addr constant [7 x i8] c", ptr \00"
@.str.692 = private unnamed_addr constant [11 x i8] c".len, i64 \00"
@.str.693 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.694 = private unnamed_addr constant [12 x i8] c"add i64 0, \00"
@.str.695 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.696 = private unnamed_addr constant [10 x i8] c"call i64 \00"
@.str.697 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.698 = private unnamed_addr constant [20 x i8] c"ptrtoint ptr @.str.\00"
@.str.699 = private unnamed_addr constant [9 x i8] c" to i64\0A\00"
@.str.700 = private unnamed_addr constant [9 x i8] c"xor i64 \00"
@.str.701 = private unnamed_addr constant [5 x i8] c", 1\0A\00"
@.str.702 = private unnamed_addr constant [15 x i8] c"load i64, ptr \00"
@.str.703 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.704 = private unnamed_addr constant [27 x i8] c"call ptr @axiom_vec_new()\0A\00"
@.str.705 = private unnamed_addr constant [33 x i8] c"  call void @axiom_vec_push(ptr \00"
@.str.706 = private unnamed_addr constant [7 x i8] c", i64 \00"
@.str.707 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.708 = private unnamed_addr constant [14 x i8] c"ptrtoint ptr \00"
@.str.709 = private unnamed_addr constant [9 x i8] c" to i64\0A\00"
@.str.710 = private unnamed_addr constant [29 x i8] c"call i64 @axiom_vec_get(ptr \00"
@.str.711 = private unnamed_addr constant [13 x i8] c"  ret i64 0\0A\00"
@.str.712 = private unnamed_addr constant [11 x i8] c"  ret i64 \00"
@.str.713 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.714 = private unnamed_addr constant [15 x i8] c"load i64, ptr \00"
@.str.715 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.716 = private unnamed_addr constant [13 x i8] c"  store i64 \00"
@.str.717 = private unnamed_addr constant [7 x i8] c", ptr \00"
@.str.718 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.719 = private unnamed_addr constant [34 x i8] c"  call void @axiom_arena_enter()\0A\00"
@.str.720 = private unnamed_addr constant [33 x i8] c"  call void @axiom_arena_exit()\0A\00"
@.str.721 = private unnamed_addr constant [12 x i8] c"define i64 \00"
@.str.722 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.723 = private unnamed_addr constant [3 x i8] c", \00"
@.str.724 = private unnamed_addr constant [10 x i8] c"i64 %arg_\00"
@.str.725 = private unnamed_addr constant [5 x i8] c") {\0A\00"
@.str.726 = private unnamed_addr constant [9 x i8] c"  %slot_\00"
@.str.727 = private unnamed_addr constant [15 x i8] c" = alloca i64\0A\00"
@.str.728 = private unnamed_addr constant [18 x i8] c"  store i64 %arg_\00"
@.str.729 = private unnamed_addr constant [13 x i8] c", ptr %slot_\00"
@.str.730 = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str.731 = private unnamed_addr constant [47 x i8] c"  call void @axiom_fault(i32 6)\0A  unreachable\0A\00"
@.str.732 = private unnamed_addr constant [13 x i8] c"  ret i64 0\0A\00"
@.str.733 = private unnamed_addr constant [4 x i8] c"}\0A\0A\00"
@.str.734 = private unnamed_addr constant [27 x i8] c"declare { i64, i1 } @llvm.\00"
@.str.735 = private unnamed_addr constant [54 x i8] c".with.overflow.i64(i64, i64)\0Adefine internal i64 @ax.\00"
@.str.736 = private unnamed_addr constant [63 x i8] c"(i64 %a, i64 %b) alwaysinline {\0A  %p = call { i64, i1 } @llvm.\00"
@.str.737 = private unnamed_addr constant [180 x i8] c".with.overflow.i64(i64 %a, i64 %b)\0A  %v = extractvalue { i64, i1 } %p, 0\0A  %o = extractvalue { i64, i1 } %p, 1\0A  br i1 %o, label %bad, label %ok\0Abad:\0A  call void @axiom_fault(i32 \00"
@.str.738 = private unnamed_addr constant [36 x i8] c")\0A  unreachable\0Aok:\0A  ret i64 %v\0A}\0A\00"
@.str.739 = private unnamed_addr constant [25 x i8] c"define internal i64 @ax.\00"
@.str.740 = private unnamed_addr constant [154 x i8] c"(i64 %a, i64 %b) alwaysinline {\0A  %z = icmp eq i64 %b, 0\0A  br i1 %z, label %bad, label %ok\0Abad:\0A  call void @axiom_fault(i32 3)\0A  unreachable\0Aok:\0A  %v = \00"
@.str.741 = private unnamed_addr constant [28 x i8] c" i64 %a, %b\0A  ret i64 %v\0A}\0A\00"
@.str.742 = private unnamed_addr constant [59 x i8] c"; Emitted by Axiom Self-Hosting Compiler (axiomc_self.ax)\0A\00"
@.str.743 = private unnamed_addr constant [9 x i8] c"declare \00"
@.str.744 = private unnamed_addr constant [2 x i8] c"@\00"
@.str.745 = private unnamed_addr constant [2 x i8] c"(\00"
@.str.746 = private unnamed_addr constant [4 x i8] c"ptr\00"
@.str.747 = private unnamed_addr constant [3 x i8] c", \00"
@.str.748 = private unnamed_addr constant [4 x i8] c"ptr\00"
@.str.749 = private unnamed_addr constant [4 x i8] c"i64\00"
@.str.750 = private unnamed_addr constant [3 x i8] c")\0A\00"
@.str.751 = private unnamed_addr constant [31 x i8] c"declare i32 @printf(ptr, ...)\0A\00"
@.str.752 = private unnamed_addr constant [51 x i8] c"declare ptr @axiom_realloc_aligned(ptr, i64, i64)\0A\00"
@.str.753 = private unnamed_addr constant [43 x i8] c"declare void @axiom_io_set_args(i32, ptr)\0A\00"
@.str.754 = private unnamed_addr constant [35 x i8] c"declare void @axiom_arena_enter()\0A\00"
@.str.755 = private unnamed_addr constant [34 x i8] c"declare void @axiom_arena_exit()\0A\00"
@.str.756 = private unnamed_addr constant [41 x i8] c"declare void @axiom_fault(i32) noreturn\0A\00"
@.str.757 = private unnamed_addr constant [89 x i8] c"@.s1_fmt = private unnamed_addr constant [29 x i8] c\22[Axiom Stage-1 Native] %llu\5C0A\5C00\22\0A\00"
@.str.758 = private unnamed_addr constant [62 x i8] c"@.s1_u64 = private unnamed_addr constant [5 x i8] c\22%llu\5C00\22\0A\00"
@.str.759 = private unnamed_addr constant [60 x i8] c"@.s1_str = private unnamed_addr constant [3 x i8] c\22%s\5C00\22\0A\00"
@.str.760 = private unnamed_addr constant [63 x i8] c"@.s1_true = private unnamed_addr constant [5 x i8] c\22true\5C00\22\0A\00"
@.str.761 = private unnamed_addr constant [65 x i8] c"@.s1_false = private unnamed_addr constant [6 x i8] c\22false\5C00\22\0A\00"
@.str.762 = private unnamed_addr constant [58 x i8] c"@.s1_sp = private unnamed_addr constant [2 x i8] c\22 \5C00\22\0A\00"
@.str.763 = private unnamed_addr constant [61 x i8] c"@.s1_nl = private unnamed_addr constant [2 x i8] c\22\5C0A\5C00\22\0A\0A\00"
@.str.764 = private unnamed_addr constant [4 x i8] c"add\00"
@.str.765 = private unnamed_addr constant [5 x i8] c"uadd\00"
@.str.766 = private unnamed_addr constant [4 x i8] c"sub\00"
@.str.767 = private unnamed_addr constant [5 x i8] c"usub\00"
@.str.768 = private unnamed_addr constant [4 x i8] c"mul\00"
@.str.769 = private unnamed_addr constant [5 x i8] c"umul\00"
@.str.770 = private unnamed_addr constant [4 x i8] c"div\00"
@.str.771 = private unnamed_addr constant [5 x i8] c"udiv\00"
@.str.772 = private unnamed_addr constant [4 x i8] c"rem\00"
@.str.773 = private unnamed_addr constant [5 x i8] c"urem\00"
@.str.774 = private unnamed_addr constant [309 x i8] c"define internal ptr @ax.cell(ptr %col, ptr %len, i64 %i) alwaysinline {\0A  %n = load i64, ptr %len\0A  %in = icmp ult i64 %i, %n\0A  br i1 %in, label %ok, label %bad\0Abad:\0A  call void @axiom_fault(i32 4)\0A  unreachable\0Aok:\0A  %b = load ptr, ptr %col\0A  %g = getelementptr inbounds i64, ptr %b, i64 %i\0A  ret ptr %g\0A}\0A\0A\00"
@.str.775 = private unnamed_addr constant [120 x i8] c"define i32 @main(i32 %argc, ptr %argv) {\0Aentry:\0A  call void @axiom_io_set_args(i32 %argc, ptr %argv)\0A  %res = call i64 \00"
@.str.776 = private unnamed_addr constant [73 x i8] c"()\0A  call i32 (ptr, ...) @printf(ptr @.s1_fmt, i64 %res)\0A  ret i32 0\0A}\0A\0A\00"
@.str.777 = private unnamed_addr constant [4 x i8] c"asm\00"
@.str.778 = private unnamed_addr constant [35 x i8] c"[Axiom Panic] arithmetic overflow\0A\00"
@.str.779 = private unnamed_addr constant [36 x i8] c"[Axiom Panic] arithmetic underflow\0A\00"
@.str.780 = private unnamed_addr constant [32 x i8] c"[Axiom Panic] division by zero\0A\00"
@.str.781 = private unnamed_addr constant [32 x i8] c"[Axiom Panic] assertion failed\0A\00"
@.str.782 = private unnamed_addr constant [22 x i8] c"[Axiom ARM64 Direct] \00"
@.str.783 = private unnamed_addr constant [54 x i8] c"the program is too large for this backend: use --llvm\00"
@.str.784 = private unnamed_addr constant [11 x i8] c"__PAGEZERO\00"
@.str.785 = private unnamed_addr constant [7 x i8] c"__TEXT\00"
@.str.786 = private unnamed_addr constant [7 x i8] c"__text\00"
@.str.787 = private unnamed_addr constant [7 x i8] c"__TEXT\00"
@.str.788 = private unnamed_addr constant [11 x i8] c"__LINKEDIT\00"
@.str.789 = private unnamed_addr constant [14 x i8] c"/usr/lib/dyld\00"
@.str.790 = private unnamed_addr constant [27 x i8] c"/usr/lib/libSystem.B.dylib\00"
@.str.791 = private unnamed_addr constant [21 x i8] c"[Axiom x86_64 Self] \00"
@.str.792 = private unnamed_addr constant [4 x i8] c"ELF\00"
@.str.793 = private unnamed_addr constant [1 x i8] c"\00"
@.str.794 = private unnamed_addr constant [14 x i8] c"--verify-only\00"
@.str.795 = private unnamed_addr constant [14 x i8] c"--verify-only\00"
@.str.796 = private unnamed_addr constant [35 x i8] c"[axiomc-self] VERIFY OK | modules:\00"
@.str.797 = private unnamed_addr constant [10 x i8] c"| tokens:\00"
@.str.798 = private unnamed_addr constant [7 x i8] c"| fns:\00"
@.str.799 = private unnamed_addr constant [7 x i8] c"--wasm\00"
@.str.800 = private unnamed_addr constant [33 x i8] c"[axiomc-self] WASM OK | modules:\00"
@.str.801 = private unnamed_addr constant [7 x i8] c"| fns:\00"
@.str.802 = private unnamed_addr constant [14 x i8] c"| wasm_bytes:\00"
@.str.803 = private unnamed_addr constant [8 x i8] c"--arm64\00"
@.str.804 = private unnamed_addr constant [13 x i8] c"--arm64-cert\00"
@.str.805 = private unnamed_addr constant [13 x i8] c"--arm64-cert\00"
@.str.806 = private unnamed_addr constant [18 x i8] c"self-hosted-arm64\00"
@.str.807 = private unnamed_addr constant [41 x i8] c"[axiomc-self] ARM64 DIRECT OK | modules:\00"
@.str.808 = private unnamed_addr constant [7 x i8] c"| fns:\00"
@.str.809 = private unnamed_addr constant [9 x i8] c"| insns:\00"
@.str.810 = private unnamed_addr constant [15 x i8] c"| macho_bytes:\00"
@.str.811 = private unnamed_addr constant [9 x i8] c"--x86_64\00"
@.str.812 = private unnamed_addr constant [14 x i8] c"--x86_64-cert\00"
@.str.813 = private unnamed_addr constant [14 x i8] c"--x86_64-cert\00"
@.str.814 = private unnamed_addr constant [19 x i8] c"self-hosted-x86_64\00"
@.str.815 = private unnamed_addr constant [42 x i8] c"[axiomc-self] X86_64 DIRECT OK | modules:\00"
@.str.816 = private unnamed_addr constant [7 x i8] c"| fns:\00"
@.str.817 = private unnamed_addr constant [14 x i8] c"| code_bytes:\00"
@.str.818 = private unnamed_addr constant [15 x i8] c"| elf64_bytes:\00"
@.str.819 = private unnamed_addr constant [27 x i8] c"[axiomc-self] OK | tokens:\00"
@.str.820 = private unnamed_addr constant [10 x i8] c"| tables:\00"
@.str.821 = private unnamed_addr constant [7 x i8] c"| fns:\00"
@.str.822 = private unnamed_addr constant [13 x i8] c"| ast_nodes:\00"
@.str.823 = private unnamed_addr constant [17 x i8] c"| llvm_ir_bytes:\00"
@.str.824 = private unnamed_addr constant [14 x i8] c"--verify-only\00"
@.str.825 = private unnamed_addr constant [1 x i8] c"\00"
@.str.826 = private unnamed_addr constant [7 x i8] c"--llvm\00"
@.str.827 = private unnamed_addr constant [7 x i8] c"--llvm\00"
@.str.828 = private unnamed_addr constant [7 x i8] c"--wasm\00"
@.str.829 = private unnamed_addr constant [8 x i8] c"--arm64\00"
@.str.830 = private unnamed_addr constant [13 x i8] c"--arm64-cert\00"
@.str.831 = private unnamed_addr constant [9 x i8] c"--x86_64\00"
@.str.832 = private unnamed_addr constant [14 x i8] c"--x86_64-cert\00"
@.str.833 = private unnamed_addr constant [115 x i8] c"Usage: axiomc_self [--llvm|--wasm|--arm64[-cert]|--x86_64[-cert]] <input.ax> <output>, or --verify-only <input.ax>\00"
