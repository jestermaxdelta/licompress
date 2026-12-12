//! Test hooks of CONTRACTS.md 10, compiled always and answered only when `COMPURR_TEST` is set
//! (the app registers the `Compurr.Test` message only then).

use std::path::PathBuf;

use windows::Win32::Foundation::POINTL;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
use windows::Win32::System::SystemServices::MK_LBUTTON;

use crate::app;

pub const OP_QUERY: usize = 1;
pub const OP_DPI: usize = 2;
pub const OP_TASKBAR: usize = 3;
pub const OP_FULLSCREEN: usize = 4;

/// One `Compurr.Test` message: `op` is `wParam`, `arg` is `lParam`.
pub fn handle(op: usize, arg: isize) -> isize {
    match op {
        OP_QUERY => app::query(arg),
        OP_DPI => app::hook_dpi(arg as u32),
        OP_TASKBAR => {
            app::taskbar_created();
            app::query(11)
        }
        OP_FULLSCREEN => {
            app::fullscreen(arg != 0, true);
            app::query(6)
        }
        _ => -1,
    }
}

/// The test drop: the shell's data object for `paths`, through the app's own `IDropTarget` at the
/// centre of Loaf. Returns the drop effect (1 copy, 0 refused), or -1 when it could not run.
pub fn drop(paths: Vec<PathBuf>) -> isize {
    // The shell parses only full paths with backslashes, which is what Explorer hands out.
    let paths: Vec<PathBuf> =
        paths.into_iter().map(|p| std::path::absolute(&p).unwrap_or(p)).collect();
    let (Some(target), Ok(data)) = (app::target(), crate::drop::data_object(&paths)) else {
        return -1;
    };
    let (x, y) = app::loaf_centre();
    let pt = POINTL { x, y };
    let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    unsafe {
        let mut effect: DROPEFFECT = all;
        if target.DragEnter(&data, MK_LBUTTON, pt, &mut effect).is_err() {
            return -1;
        }
        effect = all;
        if target.DragOver(MK_LBUTTON, pt, &mut effect).is_err() {
            return -1;
        }
        if effect == windows::Win32::System::Ole::DROPEFFECT_NONE {
            let _ = target.DragLeave();
            return 0;
        }
        effect = all;
        if target.Drop(&data, MK_LBUTTON, pt, &mut effect).is_err() {
            return -1;
        }
        effect.0 as isize
    }
}
