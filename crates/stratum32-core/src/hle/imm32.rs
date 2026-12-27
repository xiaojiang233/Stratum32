//! Clean-room imm32.dll stub subset (no IME composition active).
use crate::{Machine, Result};

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "ImmGetContext" => 1,
        "ImmReleaseContext" | "ImmSetOpenStatus" => 2,
        "ImmNotifyIME" | "ImmGetCompositionStringA" | "ImmGetCompositionStringW" => 4,
        "ImmGetCandidateListA" | "ImmGetCandidateListW" => 4,
        _ => return None,
    })
}

pub(super) fn invoke(_m: &mut Machine, n: &str, _a: &[u32]) -> Result<u32> {
    match n {
        "ImmGetContext" => Ok(0),
        "ImmReleaseContext" | "ImmSetOpenStatus" | "ImmNotifyIME" => Ok(0),
        "ImmGetCompositionStringA"
        | "ImmGetCompositionStringW"
        | "ImmGetCandidateListA"
        | "ImmGetCandidateListW" => Ok(0),
        _ => Err(format!("unimplemented API imm32.dll!{n}")),
    }
}
