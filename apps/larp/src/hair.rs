//! Include strand hair in the sun shadow tile list even with local shadows at Low.

/// `cmp byte [rip+...], 0 ; je ; mov cl, [..c29] ; or cl, [..c28] ; mov eax, [rbp-10h] ;
/// movzx ecx, cl ; and ecx, 1 ; shl ecx, 1Ch ; jmp +5`: bit 28 of the hair's draw flags from
/// the three boot bytes. The flags-off path (`mov eax, [rbp-10h] ; xor ecx, ecx`) follows at
/// +0x3b10c8, and both meet at +0x3b10cd (`and eax, 0xefffffff ; ... ; or eax, ecx`).
const BIT28_AT: usize = 0x3b_10a5;
const BIT28: [u8; 35] = [
    0x80, 0x3d, 0x34, 0x9a, 0x9c, 0x08, 0x00, 0x74, 0x1a, 0x8a, 0x0d, 0x75, 0x8b, 0x9a, 0x08, 0x0a,
    0x0d, 0x6e, 0x8b, 0x9a, 0x08, 0x8b, 0x45, 0xf0, 0x0f, 0xb6, 0xc9, 0x83, 0xe1, 0x01, 0xc1, 0xe1,
    0x1c, 0xeb, 0x05,
];
/// `mov eax, [rbp-10h] ; mov ecx, 10000000h ; jmp +3b10cd ; nop5`: over the first fifteen
/// bytes, the `cmp`, `je` and `mov cl` they replace, so whole instructions give way to whole
/// instructions. The rest of the block is left in place, never reached.
const SET_BIT28: [u8; 15] = [
    0x8b, 0x45, 0xf0, 0xb9, 0x00, 0x00, 0x00, 0x10, 0xeb, 0x1e, 0x0f, 0x1f, 0x44, 0x00, 0x00,
];

/// The image's bytes at `at`, if they are `bytes`.
fn matches(base: usize, size: usize, at: usize, bytes: &[u8]) -> bool {
    if at.checked_add(bytes.len()).is_none_or(|end| end > size) {
        return false;
    }
    // SAFETY: inside the mapped image (checked against its size).
    unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) == bytes }
}

/// Called once before title entry, with the mapped image.
pub(crate) fn install(base: usize, size: usize) -> Result<(), String> {
    let msg = hair_tile_shadows(base, size)?;
    tracing::info!("title patch: {msg}");
    Ok(())
}

fn classify_hair_patch_result(res: Result<(), larp_loader::DetourError>) -> Result<String, String> {
    match res {
        Ok(()) => Ok("hair tile shadows enabled".into()),
        Err(e) if e.is_uncertain_write() => Err(format!(
            "hair tile shadows: title+{BIT28_AT:#x} left uncertain executable state: {e}"
        )),
        Err(e) => Ok(format!("hair tile shadows: title+{BIT28_AT:#x} not patched: {e}")),
    }
}

fn hair_tile_shadows(base: usize, size: usize) -> Result<String, String> {
    if !matches(base, size, BIT28_AT, &BIT28) {
        return Ok("hair tile shadows left out: the title's bytes are not the ones expected (another build?)".into());
    }
    // SAFETY: the start of a block of this image, compared above, that the title enters only at
    // its first byte (a `jmp` from +0x3b10a1 and the fall-through; nothing else in the image
    // branches into it). The fifteen bytes replaced are three whole instructions, and those
    // written are whole instructions ending in a jump to where the block ends (and a `nop` never
    // reached); no title code runs yet.
    let res = unsafe { larp_loader::patch(base + BIT28_AT, &BIT28[..SET_BIT28.len()], &SET_BIT28) };
    classify_hair_patch_result(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hair_patch_jump_lands_at_block_end_and_matches_original_len() {
        assert_eq!(SET_BIT28.len(), 15);
        // `jmp rel8` at +8 of the patch: the next instruction's address plus its operand.
        let after_jmp = BIT28_AT + 10;
        assert_eq!(SET_BIT28[8], 0xeb);
        assert_eq!(after_jmp + SET_BIT28[9] as usize, 0x3b_10cd);
        // The title's own `jmp +5` at the end of the block lands there too.
        assert_eq!(BIT28[33], 0xeb);
        assert_eq!(BIT28_AT + BIT28.len() + BIT28[34] as usize, 0x3b_10cd);
    }

    #[test]
    fn the_bytes_replaced_are_whole_instructions() {
        // `cmp byte [rip+d32], 0` (7), `je rel8` (2), `mov cl, [rip+d32]` (6).
        assert_eq!(&BIT28[..2], &[0x80, 0x3d]);
        assert_eq!(BIT28[7], 0x74);
        assert_eq!(&BIT28[9..11], &[0x8a, 0x0d]);
        assert_eq!(SET_BIT28.len(), 7 + 2 + 6);
        // `mov ecx, imm32`: bit 28 alone.
        assert_eq!(SET_BIT28[3], 0xb9);
        assert_eq!(
            u32::from_le_bytes(SET_BIT28[4..8].try_into().unwrap()),
            1 << 28
        );
    }

    #[test]
    fn s4_hair_patch_propagates_uncertain_writes_and_allows_clean_refusals() {
        use larp_loader::DetourError;
        assert!(hair_tile_shadows(0, 0).is_ok());
        assert!(classify_hair_patch_result(Ok(())).is_ok());
        assert!(classify_hair_patch_result(Err(DetourError::OtherCode(BIT28_AT))).is_ok());
        assert!(classify_hair_patch_result(Err(DetourError::Protect(BIT28_AT))).is_ok());
        assert!(classify_hair_patch_result(Err(DetourError::RestoreProtect(BIT28_AT))).is_err());
        assert!(classify_hair_patch_result(Err(DetourError::Flush(BIT28_AT))).is_err());
    }

    #[test]
    fn other_bytes_are_left_alone() {
        let image = vec![0xccu8; 0x40_0000];
        let base = image.as_ptr() as usize;
        assert!(hair_tile_shadows(base, image.len()).unwrap().contains("left out"));
        assert!(hair_tile_shadows(base, 0x3b_10c0).unwrap().contains("left out"));
    }
}
