//! System V runtime arguments are already staged. Keep the call itself in
//! each emitter so its JIT cache and object relocations use the normal path.

pub(crate) enum Tail {
    None,
    MapHit(usize),
    Scan,
    ParseU64,
}

pub(crate) fn begin<'a>(code: &mut Vec<u8>, name: &'a str, argc: usize) -> (Option<&'a str>, Tail) {
    match (name, argc) {
        ("axiom_map_at", 2) => (Some(name), Tail::MapHit(map_probe(code))),
        ("axiom_str_find_byte", 3) => {
            // Preserve s, byte and from across str_len with 16-byte stack alignment.
            code.extend([0x57, 0x56, 0x52, 0x50]);
            (Some("axiom_str_len"), Tail::Scan)
        }
        ("axiom_str_parse_u64_at", 2) => {
            // Preserve s and pos across str_len with 16-byte stack alignment.
            code.extend([0x57, 0x56]);
            (Some("axiom_str_len"), Tail::ParseU64)
        }
        _ => (Some(name), Tail::None),
    }
}

impl Tail {
    pub(crate) fn finish(self, code: &mut Vec<u8>) {
        match self {
            Self::None => {}
            Self::MapHit(jump) => bind(code, jump),
            Self::Scan => scan(code),
            Self::ParseU64 => parse(code),
        }
    }
}

fn branch(c: &mut Vec<u8>, op: u8) -> usize {
    if op == 0xeb {
        c.push(0xe9);
    } else {
        c.extend([0x0f, op + 0x10]);
    }
    c.extend([0; 4]);
    c.len() - 4
}

fn bind(c: &mut [u8], site: usize) {
    let offset = (c.len() - site - 4) as i32;
    c[site..site + 4].copy_from_slice(&offset.to_le_bytes());
}

fn back(c: &mut Vec<u8>, op: u8, target: usize) {
    let distance = i8::try_from(target as isize - c.len() as isize - 2).unwrap();
    c.extend([op, distance as u8]);
}

// Broadcast AL using only baseline SSE2.
fn splat(c: &mut Vec<u8>) {
    c.extend([0x0f, 0xb6, 0xc0]); // movzx eax, al
    c.extend([0x69, 0xc0, 1, 1, 1, 1]); // imul eax, 0x01010101
    c.extend([0x66, 0x0f, 0x6e, 0xc0]); // movd xmm0, eax
    c.extend([0x66, 0x0f, 0x70, 0xc0, 0]); // pshufd xmm0, xmm0, 0
}

fn matches_mask(c: &mut Vec<u8>) {
    c.extend([0x66, 0x0f, 0x74, 0xc1]); // pcmpeqb xmm0, xmm1
    c.extend([0x66, 0x0f, 0xd7, 0xc8]); // pmovmskb ecx, xmm0
    c.extend([0x85, 0xc9]);
}

// AxMap and ax_swiss_hash_u64 in axiom_core.c. Leave RDI/RSI intact for
// the runtime on an empty map, a group with no empty byte or a full-key mismatch.
fn map_probe(c: &mut Vec<u8>) -> usize {
    c.extend([0x48, 0x85, 0xff]);
    let null = branch(c, 0x74);
    c.extend([0x4c, 0x8b, 0x47, 32]); // r8 = cap
    c.extend([0x4d, 0x85, 0xc0]);
    let empty = branch(c, 0x74);
    c.extend([0x49, 0xff, 0xc8]); // mask
    c.extend([0x48, 0x89, 0xf0, 0x48, 0xc1, 0xe8, 33, 0x48, 0x31, 0xf0]);
    c.extend([0x48, 0xba]);
    c.extend(0xff51_afd7_ed55_8ccdu64.to_le_bytes());
    c.extend([0x48, 0x0f, 0xaf, 0xc2]);
    c.extend([0x48, 0x89, 0xc2, 0x48, 0xc1, 0xea, 33, 0x48, 0x31, 0xd0]);
    c.extend([0x49, 0x89, 0xc1, 0x49, 0xc1, 0xe9, 7, 0x4d, 0x21, 0xc1]); // r9 = pos
    c.extend([0x48, 0x8b, 0x17, 0xf3, 0x42, 0x0f, 0x6f, 0x0c, 0x0a]); // ctrl + pos (mirrored)
    c.extend([0x24, 127]);
    splat(c);
    matches_mask(c);
    let miss = branch(c, 0x74);
    c.extend([0x0f, 0xbc, 0xc9, 0x4c, 0x01, 0xc9, 0x4c, 0x21, 0xc1]); // (bsf + pos) & mask
    c.extend([0x48, 0x8b, 0x57, 40]); // rdx = slots
    c.extend([0x41, 0xf7, 0xc0, 0, 0, 1, 0]); // test r8d, 65536 (cap - 1)
    let wide = branch(c, 0x75);
    c.extend([0x0f, 0xb7, 0x0c, 0x4a]); // movzx ecx, word [rdx + rcx*2]
    let loaded = branch(c, 0xeb);
    bind(c, wide);
    c.extend([0x8b, 0x0c, 0x8a]); // mov ecx, [rdx + rcx*4]
    bind(c, loaded);
    c.extend([0x48, 0xc1, 0xe1, 4, 0x48, 0x8b, 0x57, 8, 0x48, 0x01, 0xca]);
    c.extend([0x48, 0x39, 0x32]);
    let collision = branch(c, 0x75);
    c.extend([0x48, 0x8d, 0x42, 8]); // rax = the address of the value
    let end = c.len();
    let hit = branch(c, 0xeb);
    // No key has the tag, and an empty byte ends the search.
    bind(c, miss);
    c.extend([0xb0, 0x80]); // mov al, AX_CTRL_EMPTY
    splat(c);
    matches_mask(c);
    let full = branch(c, 0x74);
    c.extend([0x31, 0xc0]); // xor eax, eax
    back(c, 0xeb, end);
    for site in [null, empty, full, collision] {
        bind(c, site);
    }
    hit
}

fn scan(c: &mut Vec<u8>) {
    c.extend([0x59, 0x5a, 0x5e, 0x5f]); // discard padding, restore args
    c.extend([0x48, 0x39, 0xc2]); // from >= len (also null)
    let past = branch(c, 0x73);
    c.extend([0x48, 0x29, 0xd0, 0x49, 0x89, 0xc0]); // r8 = remaining
    c.extend([0x49, 0x83, 0xf8, 16]);
    let short = branch(c, 0x72);
    c.extend([0x89, 0xf0]);
    splat(c);
    c.extend([0x66, 0x0f, 0x6f, 0xd0]); // save needle in xmm2
    let group = c.len();
    c.extend([0xf3, 0x0f, 0x6f, 0x0c, 0x17]); // movdqu xmm1, [rdi+rdx]
    c.extend([0x66, 0x0f, 0x6f, 0xc2]);
    matches_mask(c);
    let found = branch(c, 0x75);
    c.extend([0x48, 0x83, 0xc2, 16, 0x49, 0x83, 0xe8, 16]);
    c.extend([0x49, 0x83, 0xf8, 16]);
    back(c, 0x73, group);
    c.extend([0x4d, 0x85, 0xc0]);
    let exhausted = branch(c, 0x74);
    bind(c, short);
    let byte = c.len();
    c.extend([0x40, 0x38, 0x34, 0x17]); // cmp [rdi+rdx], sil
    let single = branch(c, 0x74);
    c.extend([0x48, 0xff, 0xc2, 0x49, 0xff, 0xc8]);
    back(c, 0x75, byte);
    bind(c, exhausted);
    bind(c, past);
    c.extend([0x48, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff]);
    let done = branch(c, 0xeb);
    bind(c, found);
    c.extend([0x0f, 0xbc, 0xc9, 0x48, 0x01, 0xca]);
    bind(c, single);
    c.extend([0x48, 0x89, 0xd0]);
    bind(c, done);
}

// RAX holds axiom_str_len(s) (0 when s is null). Return 0 for pos >= len;
// otherwise parse decimal digits strictly within [pos, len) modulo 2^64.
fn parse(c: &mut Vec<u8>) {
    c.extend([0x5e, 0x5f]); // pop rsi (pos); pop rdi (s)
    c.extend([0x48, 0x39, 0xc6]); // cmp rsi, rax (pos >= len)
    let past = branch(c, 0x73);
    c.extend([0x4c, 0x8d, 0x04, 0x07]); // lea r8, [rdi + rax] (end)
    c.extend([0x48, 0x01, 0xf7]); // add rdi, rsi (p = s + pos)
    c.extend([0x31, 0xc0]); // xor eax, eax (acc = 0)
    let digit = c.len();
    c.extend([0x4c, 0x39, 0xc7]); // cmp rdi, r8 (p >= end)
    let at_end = branch(c, 0x73);
    c.extend([0x0f, 0xb6, 0x0f, 0x83, 0xe9, 48, 0x83, 0xf9, 9]);
    let stop = branch(c, 0x77);
    c.extend([0x48, 0x8d, 0x04, 0x80, 0x48, 0x8d, 0x04, 0x41]); // acc * 10 + digit
    c.extend([0x48, 0xff, 0xc7]); // inc rdi
    back(c, 0xeb, digit);
    bind(c, past);
    c.extend([0x31, 0xc0]); // xor eax, eax
    bind(c, at_end);
    bind(c, stop);
}
