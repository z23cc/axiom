use super::*;
use crate::backend::native_obj::sign;
use crate::sha256::sha256_bytes;

const BASIC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos-basic"));
const SMALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos-small"));
const MAC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos"));
const METAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-metal"));
const PAGE: usize = 16384;
const SEGMENT: u32 = 0x19;
const SYMTAB: u32 = 2;
const SIGNATURE: u32 = 0x1d;

struct Mach<'a> {
    data: &'a [u8],
    commands: Vec<(u32, usize)>,
}

impl<'a> Mach<'a> {
    fn read(data: &'a [u8], kind: u32) -> Result<Self> {
        if u32_at(data, 0)? != 0xfeed_facf
            || u32_at(data, 4)? != 0x0100_000c
            || u32_at(data, 12)? != kind
        {
            return Err("expected ARM64 Mach-O".into());
        }
        let cmds = bytes(data, 32, u32_at(data, 20)? as usize)?;
        let mut pos = 0;
        let mut commands = Vec::new();
        for _ in 0..u32_at(data, 16)? {
            let tag = u32_at(cmds, pos)?;
            let len = u32_at(cmds, pos + 4)? as usize;
            if len < 8 || len % 8 != 0 {
                return Err("bad Mach-O load command size".into());
            }
            bytes(cmds, pos, len)?;
            commands.push((tag, pos + 32));
            pos += len;
        }
        if pos != cmds.len() {
            return Err("inconsistent Mach-O command table".into());
        }
        Ok(Self { data, commands })
    }

    fn command(&self, tag: u32) -> Result<usize> {
        self.commands
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, p)| *p)
            .ok_or_else(|| format!("missing Mach-O command {tag:#x}"))
    }

    fn segment(&self, name: &str) -> Result<usize> {
        for &(tag, p) in &self.commands {
            if tag == SEGMENT && string(bytes(self.data, p + 8, 16)?, 0)? == name {
                return Ok(p);
            }
        }
        Err(format!("missing Mach-O segment {name}"))
    }

    fn symbols(&self) -> Result<(&'a [u8], &'a [u8])> {
        let p = self.command(SYMTAB)?;
        let table = bytes(
            self.data,
            u32_at(self.data, p + 8)? as usize,
            u32_at(self.data, p + 12)? as usize * 16,
        )?;
        let names = bytes(
            self.data,
            u32_at(self.data, p + 16)? as usize,
            u32_at(self.data, p + 20)? as usize,
        )?;
        Ok((table, names))
    }

    fn exports(&self) -> Result<Symbols<'a>> {
        let (table, names) = self.symbols()?;
        let mut symbols = Symbols::new();
        for sym in table.as_chunks::<16>().0 {
            if sym[4] != 0x0f || sym[5] != 1 {
                continue;
            } // external, defined in __TEXT,__text
            let name = string(names, u32_at(sym, 0)?)?;
            let name = name.strip_prefix('_').unwrap_or(name);
            symbols.insert(
                name.strip_prefix("axiom_link_").unwrap_or(name),
                u64_at(sym, 8)?,
            );
        }
        Ok(symbols)
    }

    fn relocate(&self, base: u64, symbols: &Symbols<'_>) -> Result<Vec<u8>> {
        let obj = self.data;
        let seg = self.command(SEGMENT)?;
        let sec = seg + 72;
        if self.commands.iter().filter(|&&(t, _)| t == SEGMENT).count() != 1
            || u32_at(obj, seg + 4)? != 152
            || u32_at(obj, seg + 64)? != 1
            || string(bytes(obj, sec, 16)?, 0)? != "__text"
            || u64_at(obj, sec + 32)? != 0
        {
            return Err("expected a single Mach-O text section".into());
        }
        let len = offset(obj, sec + 40)?;
        if len == 0 || len % 4 != 0 {
            return Err("invalid ARM64 text size".into());
        }
        let mut text = bytes(obj, u32_at(obj, sec + 48)? as usize, len)?.to_vec();
        let relocs = bytes(
            obj,
            u32_at(obj, sec + 56)? as usize,
            u32_at(obj, sec + 60)? as usize * 8,
        )?;
        let (table, names) = self.symbols()?;
        if bytes(table, 4, 2)? != [0x0f, 1]
            || u64_at(table, 8)? != 0
            || string(names, u32_at(table, 0)?)? != "_main"
        {
            return Err("expected _main at offset zero".into());
        }
        for rel in relocs.as_chunks::<8>().0 {
            let at = u32_at(rel, 0)? as usize;
            let info = u32_at(rel, 4)?;
            let sym = bytes(table, (info as usize & 0xff_ffff) * 16, 16)?;
            if info >> 24 != 0x2d || sym[4] != 1 || at % 4 != 0 || u32_at(&text, at)? != 0x9400_0000
            {
                return Err(format!("expected ARM64_RELOC_BRANCH26 on BL at {at:#x}"));
            }
            let name = string(names, u32_at(sym, 0)?)?;
            let target = resolve(symbols, name.strip_prefix('_').unwrap_or(name))?;
            let delta = target as i128 - (base as i128 + at as i128);
            if delta % 4 != 0 || !(-(1 << 27)..(1 << 27)).contains(&delta) {
                return Err(format!("ARM64_RELOC_BRANCH26 out of range: {name}"));
            }
            write32(
                &mut text,
                at,
                0x9400_0000 | ((delta >> 2) as u32 & 0x03ff_ffff),
            );
        }
        Ok(text)
    }
}

// These fields are absolute file offsets into __LINKEDIT. All internal offsets
// within the blobs are relative and remain valid when the segment moves.
fn move_tables(header: &mut [u8], commands: &[(u32, usize)], shift: u32) -> Result<()> {
    for &(tag, p) in commands {
        let fields: &[usize] = match tag {
            SYMTAB => &[8, 16],
            0xb => &[32, 40, 48, 56, 64, 72], // LC_DYSYMTAB
            0x22 | 0x8000_0022 => &[8, 16, 24, 32, 40], // LC_DYLD_INFO[_ONLY]
            SIGNATURE | 0x1e | 0x26 | 0x29 | 0x2b | 0x2e | 0x8000_0033 | 0x8000_0034 | 0x36
            | 0x37 | 0x38 => &[8], // linkedit_data_command
            _ => continue,
        };
        for &field in fields {
            let old = u32_at(header, p + field)?;
            if old != 0 {
                write32(
                    header,
                    p + field,
                    old.checked_add(shift)
                        .ok_or("Mach-O table offset overflow")?,
                );
            }
        }
    }
    Ok(())
}

fn select_runtime(object: &Mach<'_>, metal: bool) -> Result<(Mach<'static>, Symbols<'static>)> {
    let (table, names) = object.symbols()?;
    'pick: for data in [BASIC, SMALL] {
        let image = Mach::read(data, 2)?;
        let exports = image.exports()?;
        for sym in table.as_chunks::<16>().0 {
            if sym[4] == 1 {
                let name = string(names, u32_at(sym, 0)?)?;
                if !exports.contains_key(name.strip_prefix('_').unwrap_or(name)) {
                    continue 'pick;
                }
            }
        }
        return Ok((image, exports));
    }
    // The full runtime's relocation step reports any unresolved symbol.
    let image = Mach::read(if metal { METAL } else { MAC }, 2)?;
    let exports = image.exports()?;
    Ok((image, exports))
}

pub(super) fn main_address(image: &[u8]) -> Result<u64> {
    Mach::read(image, 2)?
        .exports()?
        .get("main")
        .copied()
        .ok_or_else(|| "missing linked main symbol".into())
}

pub(super) fn link(obj: &[u8], metal: bool) -> Result<(Vec<u8>, u64)> {
    let object = Mach::read(obj, 1)?;
    if MAC.is_empty() {
        return Err("ARM64 runtime linking requires a macOS arm64 compiler build".into());
    }
    let (image, exports) = select_runtime(&object, metal)?;
    let runtime = image.data;
    let text = image.segment("__TEXT")?;
    let payload = image.segment("__AXIOM")?;
    let edit = image.segment("__LINKEDIT")?;
    let sig = image.command(SIGNATURE)?;
    let start = offset(runtime, payload + 40)?;
    let addr = u64_at(runtime, payload + 24)?;
    let old_edit = offset(runtime, edit + 40)?;
    let old_sig = u32_at(runtime, sig + 8)? as usize;
    if u32_at(runtime, payload + 60)? != 5
        || u32_at(runtime, payload + 64)? != 1
        || u32_at(runtime, payload + 72 + 48)? as usize != start
        || u64_at(runtime, payload + 72 + 32)? != addr
        || old_edit != start + PAGE
        || u64_at(runtime, edit + 24)? != addr + PAGE as u64
        || old_sig < old_edit
        || old_sig > runtime.len()
    {
        return Err("unexpected __AXIOM or __LINKEDIT layout in runtime".into());
    }

    let code = object.relocate(addr, &exports)?;
    let size = code.len().next_multiple_of(PAGE);
    let shift = size - PAGE;
    let limit = old_sig + shift;
    let signature_len = sign::size(limit)?;
    let edit_len = old_sig - old_edit + signature_len as usize;
    let mut out = Vec::with_capacity(limit + signature_len as usize);
    out.extend_from_slice(&runtime[..start]);
    out.extend_from_slice(&code);
    out.resize(start + size, 0);
    out.extend_from_slice(&runtime[old_edit..old_sig]);

    write64(&mut out, payload + 32, size as u64);
    write64(&mut out, payload + 48, size as u64);
    write64(&mut out, payload + 72 + 40, code.len() as u64);
    write64(&mut out, edit + 24, addr + size as u64);
    write64(&mut out, edit + 32, edit_len.next_multiple_of(PAGE) as u64);
    write64(&mut out, edit + 40, (start + size) as u64);
    write64(&mut out, edit + 48, edit_len as u64);
    move_tables(&mut out, &image.commands, shift as u32)?;
    write32(&mut out, sig + 12, signature_len);
    if let Ok(uuid) = image.command(0x1b) {
        // Include the runtime UUID so a runtime update also changes the identity.
        let mut id = sha256_bytes(
            &out[uuid + 8..uuid + 24]
                .iter()
                .chain(&code)
                .copied()
                .collect::<Vec<_>>(),
        );
        id[6] = (id[6] & 0x0f) | 0x50;
        id[8] = (id[8] & 0x3f) | 0x80;
        out[uuid + 8..uuid + 24].copy_from_slice(&id[..16]);
    }
    sign::append(&mut out, u64_at(runtime, text + 48)?)?;
    Ok((out, addr))
}
