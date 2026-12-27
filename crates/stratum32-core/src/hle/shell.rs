//! Minimal Windows 2000 shell32.dll, comctl32.dll, and comdlg32.dll services.
use crate::{
    win::{ansi, copy_a},
    Machine, Output, Result,
};

fn copy_w(m: &mut Machine, s: &str, p: u32, cap: u32) -> Result<u32> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let n = units.len() as u32;
    if cap == 0 || cap <= n {
        return Ok(n + 1);
    }
    for (i, &u) in units.iter().enumerate() {
        m.memory.write_u16(p + i as u32 * 2, u)?;
    }
    m.memory.write_u16(p + n * 2, 0)?;
    Ok(n)
}

pub(crate) fn comctl_argc(n: &str) -> Option<u32> {
    Some(match n {
        "InitCommonControls" | "#17" | "ImageList_EndDrag" => 0,
        "InitCommonControlsEx"
        | "ImageList_Destroy"
        | "ImageList_GetImageCount"
        | "ImageList_DragShowNolock"
        | "DllGetVersion"
        | "MakeDragList" => 1,
        "ImageList_SetBkColor" | "ImageList_DragMove" => 2,
        "ImageList_ReplaceIcon"
        | "ImageList_GetIconSize"
        | "ImageList_Add"
        | "ImageList_AddMasked"
        | "ImageList_DragEnter"
        | "DrawInsert"
        | "#4" => 3,
        "CreateStatusWindowA" | "CreateStatusWindowW" | "LBItemFromPt" | "ImageList_BeginDrag" => 4,
        "ImageList_Create" => 5,
        "#2" | "ImageList_LoadImageA" | "ImageList_LoadImageW" => 7,
        _ => return None,
    })
}

pub(crate) fn comctl_invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "InitCommonControls" | "#17" => Ok(0),
        "DllGetVersion" => {
            if a[0] == 0 {
                return Ok(0x8007_0057);
            }
            let cb = m.memory.read_u32(a[0])?;
            if cb >= 20 {
                m.memory.write_u32(a[0] + 4, 5)?; // Windows 2000 SP4 ComCtl32 5.81.4916
                m.memory.write_u32(a[0] + 8, 81)?;
                m.memory.write_u32(a[0] + 12, 4916)?;
                m.memory.write_u32(a[0] + 16, 2)?; // DLLVER_PLATFORM_NT
            }
            Ok(0)
        }
        "MakeDragList"
        | "ImageList_BeginDrag"
        | "ImageList_DragEnter"
        | "ImageList_DragMove"
        | "ImageList_DragShowNolock" => Ok(1),
        "ImageList_EndDrag" => Ok(0),
        "LBItemFromPt" => Ok(u32::MAX),
        "DrawInsert" => Ok(0),
        "InitCommonControlsEx" => {
            if a[0] != 0 {
                m.memory.bytes(a[0], 8)?;
            }
            Ok(1)
        }
        "ImageList_Create" => {
            let id = 0x5500_0001 + m.win.imagelists.len() as u32;
            m.win.imagelists.insert(
                id,
                crate::win::ImageList {
                    cx: (a[0] as i32).max(1),
                    cy: (a[1] as i32).max(1),
                    bk: 0xffff_ffff,
                    count: 0,
                },
            );
            Ok(id)
        }
        "ImageList_Destroy" => Ok(m.win.imagelists.remove(&a[0]).is_some() as u32),
        "ImageList_GetImageCount" => {
            Ok(m.win.imagelists.get(&a[0]).map_or(0, |il| il.count as u32))
        }
        "ImageList_SetBkColor" => {
            let Some(il) = m.win.imagelists.get_mut(&a[0]) else {
                return Ok(0xffff_ffff);
            };
            Ok(std::mem::replace(&mut il.bk, a[1]))
        }
        "ImageList_GetIconSize" => {
            let Some(il) = m.win.imagelists.get(&a[0]) else {
                return Ok(0);
            };
            if a[1] != 0 {
                m.memory.write_u32(a[1], il.cx as u32)?;
            }
            if a[2] != 0 {
                m.memory.write_u32(a[2], il.cy as u32)?;
            }
            Ok(1)
        }
        "ImageList_ReplaceIcon" => {
            let Some(il) = m.win.imagelists.get_mut(&a[0]) else {
                return Ok(u32::MAX);
            };
            let idx = a[1] as i32;
            if idx < 0 || idx as usize >= il.count {
                let out = il.count as u32;
                il.count += 1;
                Ok(out)
            } else {
                Ok(idx as u32)
            }
        }
        "ImageList_Add" | "ImageList_AddMasked" => {
            let Some(il) = m.win.imagelists.get_mut(&a[0]) else {
                return Ok(u32::MAX);
            };
            let out = il.count as u32;
            il.count += 1;
            Ok(out)
        }
        "ImageList_LoadImageA" | "ImageList_LoadImageW" => {
            let id = 0x5500_0001 + m.win.imagelists.len() as u32;
            m.win.imagelists.insert(
                id,
                crate::win::ImageList {
                    cx: (a[2] as i32).max(1),
                    cy: (a[2] as i32).max(1),
                    bk: a[4],
                    count: (a[3] as usize).max(1),
                },
            );
            Ok(id)
        }
        "CreateStatusWindowA" | "CreateStatusWindowW" => {
            let wide = n.ends_with('W');
            let class_str = "msctls_statusbar32";
            let cls = m.heap.alloc(&mut m.memory, 64, true)?;
            if wide {
                copy_w(m, class_str, cls, 32)?;
            } else {
                copy_a(m, class_str, cls, 64)?;
            }
            let args = [
                0,
                cls,
                a[1],
                a[0] | 0x4000_0000,
                0,
                0,
                320,
                20,
                a[2],
                a[3],
                0,
                0,
            ];
            let h = super::controls::create(m, &args, wide)?;
            m.heap.free(cls);
            Ok(h)
        }
        "#2" => Ok(0), // MenuHelp
        "#4" => {
            // GetEffectiveClientRect(hWnd, lprc, lpInfo)
            if a[1] != 0 {
                let r = if m.gui.is_primary(a[0]) {
                    m.classic.client()
                } else if let Ok(w) = m.gui.window(a[0]) {
                    crate::classic::secondary_rects(w).2
                } else {
                    crate::gdi::Rect::default()
                };
                crate::gdi::Rect::new(0, 0, r.w(), r.h()).write(&mut m.memory, a[1])?;
            }
            Ok(0)
        }
        _ => Err(format!("unimplemented API comctl32.dll!{n}")),
    }
}

pub(crate) fn comdlg_argc(n: &str) -> Option<u32> {
    Some(match n {
        "CommDlgExtendedError" => 0,
        "GetOpenFileNameA" | "GetOpenFileNameW" | "GetSaveFileNameA" | "GetSaveFileNameW"
        | "ChooseColorA" => 1,
        _ => return None,
    })
}

pub(crate) fn comdlg_invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "CommDlgExtendedError" => Ok(0),
        "GetOpenFileNameA" | "GetOpenFileNameW" | "GetSaveFileNameA" | "GetSaveFileNameW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            m.memory.bytes(a[0], 76)?;
            let wide = n.ends_with('W');
            let file_ptr = m.memory.read_u32(a[0] + 28)?;
            if file_ptr == 0 {
                return Ok(0);
            }
            let raw = if wide {
                m.memory.string(file_ptr, true)?
            } else {
                ansi(m, file_ptr)?
            };
            if raw.is_empty() {
                // No host modal file picker active — return Cancel cleanly.
                return Ok(0);
            }
            let resolved = m.vfs.resolve(&raw);
            if n.starts_with("GetSave") || m.vfs.files.contains_key(&resolved) {
                Ok(1)
            } else {
                Ok(0)
            }
        }
        "ChooseColorA" => Ok(0),
        _ => Err(format!("unimplemented API comdlg32.dll!{n}")),
    }
}

pub(crate) fn shell_argc(n: &str) -> Option<u32> {
    Some(match n {
        "DragFinish" => 1,
        "DragAcceptFiles" | "SHGetPathFromIDListA" | "Shell_NotifyIconA" => 2,
        "ExtractIconA" | "ExtractIconW" | "FindExecutableA" => 3,
        "SHGetSpecialFolderPathA"
        | "SHGetSpecialFolderPathW"
        | "DragQueryFileA"
        | "DragQueryFileW"
        | "ShellAboutA"
        | "ShellAboutW" => 4,
        "ShellExecuteA" | "ShellExecuteW" => 6,
        _ => return None,
    })
}

pub(crate) fn shell_invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "DragAcceptFiles" | "DragFinish" => Ok(0),
        "DragQueryFileA" | "DragQueryFileW" => Ok(0),
        "Shell_NotifyIconA" => Ok(1),
        "ShellAboutA" | "ShellAboutW" => Ok(1),
        "ExtractIconA" | "ExtractIconW" => Ok(0x5200_0001),
        "FindExecutableA" => {
            if a[2] != 0 {
                m.memory.write_u8(a[2], 0)?;
            }
            if a[0] != 0 {
                let target = ansi(m, a[0])?;
                let resolved = m.vfs.resolve(&target);
                if resolved.ends_with(".exe") && m.vfs.exists(&resolved) {
                    if a[2] != 0 {
                        copy_a(m, &target, a[2], 260)?;
                    }
                    return Ok(33);
                }
            }
            Ok(31) // SE_ERR_NOASSOC
        }
        "SHGetPathFromIDListA" => {
            if a[1] != 0 {
                copy_a(m, r"C:\Users\Default", a[1], 260)?;
            }
            Ok(1)
        }
        "SHGetSpecialFolderPathA" | "SHGetSpecialFolderPathW" => {
            let folder = match a[2] & 0xff {
                0 | 0x10 => r"C:\Desktop",
                5 => r"C:\Documents",
                0x1a | 0x1c => r"C:\AppData",
                0x24 => r"C:\WINDOWS",
                0x25 => r"C:\WINDOWS\system32",
                0x26 => r"C:\Program Files",
                _ => r"C:\",
            };
            if n.ends_with('W') {
                copy_w(m, folder, a[1], 260)?;
            } else {
                copy_a(m, folder, a[1], 260)?;
            }
            Ok(1)
        }
        "ShellExecuteA" | "ShellExecuteW" => {
            let wide = n.ends_with('W');
            let target = if a[2] != 0 {
                if wide {
                    m.memory.string(a[2], true)?
                } else {
                    ansi(m, a[2])?
                }
            } else {
                String::new()
            };
            if m.trace {
                m.output
                    .push(Output::Trace(format!("ShellExecute({target})")));
            }
            Ok(33) // > 32 indicates success without launching host OS processes
        }
        _ => Err(format!("unimplemented API shell32.dll!{n}")),
    }
}
