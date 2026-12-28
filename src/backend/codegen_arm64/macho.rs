use super::*;

impl Arm64Emitter {
    pub(super) fn package_macho(&mut self) -> Result<Vec<u8>, String> {
        self.finalize_code()?;

        let code_bytes = (self.words.len() * 4) as u64;
        let code_off: u64 = 1024;
        let text_vmaddr: u64 = 0x1_0000_0000;
        let page_sz: u64 = 16384;
        let code_limit = (code_off + code_bytes).div_ceil(page_sz) * page_sz;
        let has_data = self.memo_fn_count > 0;
        let data_vmaddr = text_vmaddr + code_limit;
        let data_vmsize = (self.memo_fn_count as u64) * 65536;

        // Patch all ADRP instructions for @memo caches
        for &(word_idx, memo_idx) in &self.adrp_patches {
            let pc = text_vmaddr + code_off + (word_idx as u64) * 4;
            let target = data_vmaddr + (memo_idx as u64) * 65536;
            let delta_4k = ((target as i64) - ((pc & !0xfff) as i64)) >> 12;
            self.words[word_idx] = enc_adrp(9, delta_4k);
        }

        let n_slots = code_limit.div_ceil(4096);
        let ident = b"axiom_a64\0";
        let ident_off: u32 = 88;
        let hash_off: u32 = ident_off + ident.len() as u32;
        let cd_len: u32 = hash_off + (n_slots as u32) * 32;
        let super_len: u32 = 12 + 8 + cd_len;

        let ncmds: u32 = if has_data { 9 } else { 8 };
        let sizeofcmds: u32 = if has_data { 448 + 152 } else { 448 };

        let mut buf = Vec::with_capacity(code_limit as usize + super_len as usize);

        // 1. mach_header_64 (32 bytes)
        put_u32le(&mut buf, 0xfeed_facf);
        put_u32le(&mut buf, 0x0100_000c);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, ncmds);
        put_u32le(&mut buf, sizeofcmds);
        put_u32le(&mut buf, 0x0020_0085);
        put_u32le(&mut buf, 0);

        // 2. LC_SEGMENT_64 __PAGEZERO (72 bytes)
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 72);
        put_padded(&mut buf, b"__PAGEZERO", 16);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, text_vmaddr);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 3. LC_SEGMENT_64 __TEXT + __text section (152 bytes)
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 152);
        put_padded(&mut buf, b"__TEXT", 16);
        put_u64le(&mut buf, text_vmaddr);
        put_u64le(&mut buf, code_limit);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, code_limit);
        put_u32le(&mut buf, 5);
        put_u32le(&mut buf, 5);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0);
        put_padded(&mut buf, b"__text", 16);
        put_padded(&mut buf, b"__TEXT", 16);
        put_u64le(&mut buf, text_vmaddr + code_off);
        put_u64le(&mut buf, code_bytes);
        put_u32le(&mut buf, code_off as u32);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0x8000_0400);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 3b. Optional zero-fill LC_SEGMENT_64 __DATA + __bss for @memo L1 caches
        if has_data {
            put_u32le(&mut buf, 25);
            put_u32le(&mut buf, 152);
            put_padded(&mut buf, b"__DATA", 16);
            put_u64le(&mut buf, data_vmaddr);
            put_u64le(&mut buf, data_vmsize);
            put_u64le(&mut buf, code_limit);
            put_u64le(&mut buf, 0);
            put_u32le(&mut buf, 3);
            put_u32le(&mut buf, 3);
            put_u32le(&mut buf, 1);
            put_u32le(&mut buf, 0);
            put_padded(&mut buf, b"__bss", 16);
            put_padded(&mut buf, b"__DATA", 16);
            put_u64le(&mut buf, data_vmaddr);
            put_u64le(&mut buf, data_vmsize);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 4);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 1);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
        }

        // 4. LC_SEGMENT_64 __LINKEDIT (72 bytes)
        let linkedit_vmsize = (super_len as u64).div_ceil(page_sz).max(1) * page_sz;
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 72);
        put_padded(&mut buf, b"__LINKEDIT", 16);
        put_u64le(&mut buf, data_vmaddr + data_vmsize);
        put_u64le(&mut buf, linkedit_vmsize);
        put_u64le(&mut buf, code_limit);
        put_u64le(&mut buf, super_len as u64);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 5. LC_LOAD_DYLINKER (32 bytes)
        put_u32le(&mut buf, 14);
        put_u32le(&mut buf, 32);
        put_u32le(&mut buf, 12);
        put_padded(&mut buf, b"/usr/lib/dyld", 20);

        // 6. LC_LOAD_DYLIB /usr/lib/libSystem.B.dylib (56 bytes)
        put_u32le(&mut buf, 12);
        put_u32le(&mut buf, 56);
        put_u32le(&mut buf, 24);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, 86_441_984);
        put_u32le(&mut buf, 65_536);
        put_padded(&mut buf, b"/usr/lib/libSystem.B.dylib", 32);

        // 7. LC_MAIN (24 bytes)
        put_u32le(&mut buf, 0x8000_0028);
        put_u32le(&mut buf, 24);
        put_u64le(&mut buf, code_off);
        put_u64le(&mut buf, 0);

        // 8. LC_BUILD_VERSION (24 bytes: macOS 14.0)
        put_u32le(&mut buf, 50);
        put_u32le(&mut buf, 24);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0x000e_0000);
        put_u32le(&mut buf, 0x000e_0000);
        put_u32le(&mut buf, 0);

        // 9. LC_CODE_SIGNATURE (16 bytes)
        put_u32le(&mut buf, 29);
        put_u32le(&mut buf, 16);
        put_u32le(&mut buf, code_limit as u32);
        put_u32le(&mut buf, super_len);

        buf.resize(code_off as usize, 0);
        for &w in &self.words {
            put_u32le(&mut buf, w);
        }
        buf.resize(code_limit as usize, 0);

        let mut hashes = Vec::with_capacity((n_slots as usize) * 32);
        for s in 0..n_slots {
            let off = (s as usize) * 4096;
            let end = (off + 4096).min(code_limit as usize);
            hashes.extend_from_slice(&sha256_bytes(&buf[off..end]));
        }

        // SuperBlob + CodeDirectory v0x20400 (CS_ADHOC | CS_LINKER_SIGNED)
        put_u32be(&mut buf, 0xfade_0cc0);
        put_u32be(&mut buf, super_len);
        put_u32be(&mut buf, 1);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 20);

        put_u32be(&mut buf, 0xfade_0c02);
        put_u32be(&mut buf, cd_len);
        put_u32be(&mut buf, 0x0002_0400);
        put_u32be(&mut buf, 0x0002_0002);
        put_u32be(&mut buf, hash_off);
        put_u32be(&mut buf, ident_off);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, n_slots as u32);
        put_u32be(&mut buf, code_limit as u32);
        buf.push(32);
        buf.push(2);
        buf.push(0);
        buf.push(12);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u64be(&mut buf, 0);
        put_u64be(&mut buf, 0);
        put_u64be(&mut buf, code_limit);
        put_u64be(&mut buf, 1);
        buf.extend_from_slice(ident);
        buf.extend_from_slice(&hashes);

        Ok(buf)
    }
}
