//! macOS linker-signed ad-hoc SuperBlob. All CodeDirectory fields are big
//! endian. The hash page size (4 KiB) is independent of VM alignment (16 KiB).
use crate::sha256::sha256_bytes;

const IDENT: &[u8] = b"axiom_a64\0";
const HEADER: u32 = 88;
const HASH_OFFSET: u32 = HEADER + IDENT.len() as u32;
const PAGE: usize = 4096;

pub(crate) fn size(limit: usize) -> Result<u32, String> {
    let limit = u32::try_from(limit).map_err(|_| "Mach-O exceeds 32-bit signature limit")?;
    Ok(20 + HASH_OFFSET + 32 * limit.div_ceil(PAGE as u32))
}

pub(crate) fn append(image: &mut Vec<u8>, text_size: u64) -> Result<(), String> {
    let limit = image.len();
    let len = size(limit)?;
    let pages = limit.div_ceil(PAGE);
    image.reserve(len as usize);
    for field in [
        0xfade_0cc0,
        len,
        1,
        0,
        20, // SuperBlob containing just the CodeDirectory
        0xfade_0c02,
        len - 20,
        0x20400,
        0x20002, // CS_ADHOC | CS_LINKER_SIGNED
        HASH_OFFSET,
        HEADER,
        0,
        pages as u32,
        limit as u32,
    ] {
        image.extend_from_slice(&field.to_be_bytes());
    }
    image.extend([32, 2, 0, 12]); // SHA-256, log2(page size)
    image.extend([0; 24]); // spare, scatter, team ID and unused 64-bit code limit
    for field in [0, text_size, 1] {
        image.extend_from_slice(&field.to_be_bytes());
    }
    image.extend_from_slice(IDENT);
    for start in (0..limit).step_by(PAGE) {
        let digest = sha256_bytes(&image[start..(start + PAGE).min(limit)]);
        image.extend_from_slice(&digest);
    }
    debug_assert_eq!(image.len() - limit, len as usize);
    Ok(())
}
