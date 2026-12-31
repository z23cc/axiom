use super::*;

const BASIC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux-basic"));
const SMALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux-small"));
const LINUX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux"));
const SECTION: usize = 64;
const SYMBOL: usize = 24;
const PROGRAM: usize = 56;

struct Elf<'a> {
    data: &'a [u8],
    sections: &'a [u8],
}

impl<'a> Elf<'a> {
    fn read(data: &'a [u8]) -> Result<Self> {
        if bytes(data, 0, 7)? != b"\x7fELF\x02\x01\x01"
            || u16_at(data, 18)? != 62
            || u16_at(data, 58)? as usize != SECTION
        {
            return Err("expected little-endian x86-64 ELF".into());
        }
        let sections = bytes(
            data,
            offset(data, 40)?,
            u16_at(data, 60)? as usize * SECTION,
        )?;
        Ok(Self { data, sections })
    }

    fn section(&self, index: usize) -> Result<&'a [u8]> {
        bytes(
            self.sections,
            index.checked_mul(SECTION).ok_or("invalid ELF section")?,
            SECTION,
        )
    }

    fn contents(&self, section: &[u8]) -> Result<&'a [u8]> {
        bytes(self.data, offset(section, 24)?, offset(section, 32)?)
    }

    fn find(&self, name: &str) -> Result<usize> {
        let names = self.contents(self.section(u16_at(self.data, 62)? as usize)?)?;
        for (id, sec) in self.sections.as_chunks::<SECTION>().0.iter().enumerate() {
            if string(names, u32_at(sec, 0)?)? == name {
                return Ok(id);
            }
        }
        Err(format!("missing ELF section {name}"))
    }

    fn symbols(&self) -> Result<(&'a [u8], &'a [u8])> {
        let sec = self.section(self.find(".symtab")?)?;
        let strings = self.section(u32_at(sec, 40)? as usize)?;
        if u32_at(sec, 4)? != 2 || u64_at(sec, 56)? != 24 || u32_at(strings, 4)? != 3 {
            return Err("bad ELF symbol table".into());
        }
        let table = self.contents(sec)?;
        if table.len() % SYMBOL != 0 {
            return Err("incomplete ELF symbol".into());
        }
        Ok((table, self.contents(strings)?))
    }

    fn exports(&self) -> Result<Symbols<'a>> {
        let (table, strings) = self.symbols()?;
        let mut symbols = Symbols::new();
        for sym in table.as_chunks::<SYMBOL>().0 {
            if sym[4] != 0x12 || u16_at(sym, 6)? == 0 {
                continue;
            } // defined STB_GLOBAL STT_FUNC
            let name = string(strings, u32_at(sym, 0)?)?;
            if name.starts_with("axiom_") || name == "main" {
                symbols.insert(
                    name.strip_prefix("axiom_link_").unwrap_or(name),
                    u64_at(sym, 8)?,
                );
            }
        }
        Ok(symbols)
    }

    fn relocate(&self, base: u64, symbols: &Symbols<'_>) -> Result<Vec<u8>> {
        let text_id = self.find(".text")?;
        let code = self.section(text_id)?;
        let rela = self.section(self.find(".rela.text")?)?;
        if u16_at(self.data, 16)? != 1
            || u32_at(code, 4)? != 1
            || u64_at(code, 8)? != 6
            || u32_at(rela, 4)? != 4
            || u64_at(rela, 56)? != 24
            || u32_at(rela, 40)? as usize != self.find(".symtab")?
            || u32_at(rela, 44)? as usize != text_id
        {
            return Err("expected Axiom ET_REL text and RELA sections".into());
        }
        let mut text = self.contents(code)?.to_vec();
        let (table, names) = self.symbols()?;
        let main = bytes(table, SYMBOL, SYMBOL)?;
        if text.is_empty()
            || u16_at(main, 6)? as usize != text_id
            || u64_at(main, 8)? != 0
            || string(names, u32_at(main, 0)?)? != "main"
        {
            return Err("expected ELF main at offset zero".into());
        }
        let relocs = self.contents(rela)?;
        if relocs.len() % 24 != 0 {
            return Err("incomplete ELF relocation".into());
        }
        for rel in relocs.as_chunks::<24>().0 {
            let at = offset(rel, 0)?;
            let sym = bytes(table, u32_at(rel, 12)? as usize * SYMBOL, SYMBOL)?;
            let addend = u64_at(rel, 16)? as i64;
            if u32_at(rel, 8)? != 4
                || addend != -4
                || u16_at(sym, 6)? != 0
                || at == 0
                || text.get(at - 1) != Some(&0xe8)
                || u32_at(&text, at)? != 0
            {
                return Err(format!("expected R_X86_64_PLT32 on CALL at {at:#x}"));
            }
            let name = string(names, u32_at(sym, 0)?)?;
            let target = resolve(symbols, name)?;
            let delta = target as i128 + addend as i128 - (base as i128 + at as i128);
            let disp =
                i32::try_from(delta).map_err(|_| format!("x86 call out of range: {name}"))?;
            write32(&mut text, at, disp as u32);
        }
        Ok(text)
    }

    fn payload_segment(&self, sec: &[u8]) -> Result<usize> {
        let start = offset(self.data, 32)?;
        let count = u16_at(self.data, 56)? as usize;
        if u16_at(self.data, 54)? as usize != PROGRAM || !matches!(u16_at(self.data, 16)?, 2 | 3) {
            return Err("expected Linux executable runtime".into());
        }
        let phdrs = bytes(self.data, start, count * PROGRAM)?;
        let last = phdrs
            .as_chunks::<PROGRAM>()
            .0
            .iter()
            .rposition(|p| p[..4] == 1u32.to_le_bytes())
            .ok_or("missing ELF PT_LOAD")?;
        let p = start + last * PROGRAM;
        if u32_at(self.data, p + 4)? != 5
            || u64_at(self.data, p + 8)? != u64_at(sec, 24)?
            || u64_at(self.data, p + 16)? != u64_at(sec, 16)?
            || u64_at(self.data, p + 32)? != u64_at(sec, 32)?
            || u64_at(self.data, p + 40)? != u64_at(sec, 32)?
        {
            return Err("expected .axiom in a dedicated final RX PT_LOAD".into());
        }
        Ok(p)
    }
}

pub(super) fn main_address(image: &[u8]) -> Result<u64> {
    Elf::read(image)?
        .exports()?
        .get("main")
        .copied()
        .ok_or_else(|| "missing linked main symbol".into())
}

pub(super) fn link(obj: &[u8]) -> Result<(Vec<u8>, u64)> {
    let object = Elf::read(obj)?;
    if LINUX.is_empty() {
        return Err("missing Linux x86-64 runtime: build Axiom on Linux x86-64 or package with AXIOM_BUNDLE_LINUX_X86_64=1".into());
    }
    let (table, names) = object.symbols()?;
    let mut candidates = [BASIC, SMALL].into_iter();
    let (runtime, exports) = 'pick: loop {
        let candidate = candidates.next();
        let runtime = Elf::read(candidate.unwrap_or(LINUX))?;
        let exports = runtime.exports()?;
        // The full image reports unresolved symbols during relocation.
        if candidate.is_some() {
            for sym in table.as_chunks::<SYMBOL>().0.iter().skip(1) {
                if u16_at(sym, 6)? == 0 && !exports.contains_key(string(names, u32_at(sym, 0)?)?) {
                    continue 'pick;
                }
            }
        }
        break (runtime, exports);
    };
    let image = runtime.data;
    let id = runtime.find(".axiom")?;
    let sec = runtime.section(id)?;
    let ph = runtime.payload_segment(sec)?;
    let addr = u64_at(sec, 16)?;
    if resolve(&exports, "main")? != addr {
        return Err("ELF main is not at the payload start".into());
    }
    let code = object.relocate(addr, &exports)?;

    // Keep the CRT and all section tables in place. Only the payload's file
    // mapping moves. PT_LOAD requires p_offset == p_vaddr (mod p_align).
    let align = offset(image, ph + 48)?;
    if !align.is_power_of_two() || !(4096..=2 * 1024 * 1024).contains(&align) {
        return Err("bad ELF segment alignment".into());
    }
    let pos = image.len().next_multiple_of(align) + addr as usize % align;
    let sh = offset(image, 40)? + id * SECTION;
    let mut out = Vec::with_capacity(pos + code.len());
    out.extend_from_slice(image);
    out.resize(pos, 0);
    out.extend_from_slice(&code);
    write64(&mut out, ph + 8, pos as u64);
    write64(&mut out, ph + 32, code.len() as u64);
    write64(&mut out, ph + 40, code.len() as u64);
    write64(&mut out, sh + 24, pos as u64);
    write64(&mut out, sh + 32, code.len() as u64);
    Ok((out, addr))
}
