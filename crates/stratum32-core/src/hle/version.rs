//! Minimal clean-room version.dll implementation for Win2000+ binaries.
use crate::{win::fail, Machine, Result};

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "GetFileVersionInfoSizeA" | "GetFileVersionInfoSizeW" => 2,
        "GetFileVersionInfoA" | "GetFileVersionInfoW" | "VerQueryValueA" | "VerQueryValueW" => 4,
        _ => return None,
    })
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "GetFileVersionInfoSizeA" | "GetFileVersionInfoSizeW" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            // No guest PE VS_VERSIONINFO resource parser wired yet; report honest NT error.
            fail(m, 1812, 0) // ERROR_RESOURCE_DATA_NOT_FOUND
        }
        "GetFileVersionInfoA" | "GetFileVersionInfoW" => fail(m, 1812, 0),
        "VerQueryValueA" | "VerQueryValueW" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            if a[3] != 0 {
                m.memory.write_u32(a[3], 0)?;
            }
            Ok(0)
        }
        _ => Err(format!("unimplemented API version.dll!{n}")),
    }
}
