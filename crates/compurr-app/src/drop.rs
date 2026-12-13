//! The OLE drop target on Loaf, and the shell data object the test hook builds for its own drops.
//!
//! Paths come from `CF_HDROP`; the shell cannot build that format for paths longer than
//! `MAX_PATH`, so the shell item array is the fallback (feasibility-ui.md, gotcha 6). Virtual
//! files (Outlook, browsers) carry only `FileGroupDescriptorW`; they are refused with a line.

use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::Foundation::POINTL;
use windows::Win32::System::Com::{
    CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
    ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, CFSTR_FILEDESCRIPTORW, DragQueryFileW, HDROP, IShellItemArray,
    SHCreateShellItemArrayFromDataObject, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
    SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, Ref, Result, implement};

/// What a drag carries.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    Files(Vec<PathBuf>, usize),
    /// Only virtual files (no file system path).
    Virtual,
    /// Text, a link, anything that is not a file.
    Nothing,
}

fn format(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn hdrop_paths(data: &IDataObject) -> Option<Vec<PathBuf>> {
    unsafe {
        let mut medium = data.GetData(&format(CF_HDROP.0)).ok()?;
        let hdrop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        let mut out = Vec::with_capacity(count as usize);
        let mut buf = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            buf.resize(len + 1, 0);
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])));
        }
        ReleaseStgMedium(&mut medium);
        Some(out)
    }
}

fn shell_item_paths(data: &IDataObject, hdrop: Vec<PathBuf>) -> Payload {
    unsafe {
        let items: windows::core::Result<IShellItemArray> =
            SHCreateShellItemArrayFromDataObject(data);
        let Ok(items) = items else { return selection(hdrop, 0) };
        let count = items.GetCount().unwrap_or(0);
        if hdrop.len() >= count as usize {
            return selection(hdrop, 0);
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            // Fails for virtual items, which are skipped.
            if let Ok(name) =
                items.GetItemAt(i).and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH))
            {
                out.push(PathBuf::from(std::ffi::OsString::from_wide(name.as_wide())));
                CoTaskMemFree(Some(name.0 as *const _));
            }
        }
        let files = if out.len() >= hdrop.len() { out } else { hdrop };
        selection(files, count as usize)
    }
}

fn selection(files: Vec<PathBuf>, total: usize) -> Payload {
    let skipped = total.saturating_sub(files.len());
    if !files.is_empty() {
        Payload::Files(files, skipped)
    } else if skipped > 0 {
        Payload::Virtual
    } else {
        Payload::Nothing
    }
}

#[test]
fn mixed_shell_selection() {
    let file = PathBuf::from("notes.txt");
    assert_eq!(selection(vec![file.clone()], 2), Payload::Files(vec![file], 1));
    assert_eq!(selection(vec![], 2), Payload::Virtual);
    assert_eq!(selection(vec![], 0), Payload::Nothing);
}

/// Reads what a data object carries.
pub fn read(data: &IDataObject) -> Payload {
    let payload = shell_item_paths(data, hdrop_paths(data).unwrap_or_default());
    if payload != Payload::Nothing {
        return payload;
    }
    let descriptor = unsafe { RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) } as u16;
    if descriptor != 0 && unsafe { data.QueryGetData(&format(descriptor)) }.is_ok() {
        Payload::Virtual
    } else {
        Payload::Nothing
    }
}

/// The shell's own data object for `paths` (the object Explorer hands out for a selection).
pub fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    let mut pidls: Vec<*const ITEMIDLIST> = Vec::new();
    let result = (|| unsafe {
        for p in paths {
            let mut pidl = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(p.as_path()), None, &mut pidl, 0, None)?;
            pidls.push(pidl);
        }
        let array = SHCreateShellItemArrayFromIDLists(&pidls)?;
        array.BindToHandler::<_, IDataObject>(None, &BHID_DataObject)
    })();
    for p in pidls {
        unsafe { CoTaskMemFree(Some(p.cast())) };
    }
    result
}

/// The effects the source allows (the in value of `effect`).
fn allowed(effect: *mut DROPEFFECT) -> DROPEFFECT {
    if effect.is_null() { DROPEFFECT_NONE } else { unsafe { *effect } }
}

/// What a drag carries, as far as Compurr may take it: the files stay where they are, so a source
/// that does not allow a copy offers nothing.
fn offered(data: Ref<IDataObject>, effect: *mut DROPEFFECT) -> Payload {
    if allowed(effect) & DROPEFFECT_COPY != DROPEFFECT_COPY {
        return Payload::Nothing;
    }
    data.ok().map(read).unwrap_or(Payload::Nothing)
}

/// Answers with `ours` (copy or none) limited to what the source allows.
fn answer(effect: *mut DROPEFFECT, ours: DROPEFFECT) {
    if !effect.is_null() {
        unsafe { *effect = ours & *effect };
    }
}

/// The `IDropTarget` registered on the widget. Each call goes straight to the app.
#[implement(IDropTarget)]
pub struct Target;

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let payload = offered(data, effect);
        answer(effect, crate::app::drag_enter(payload, pt.x, pt.y));
        Ok(())
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        answer(effect, crate::app::drag_over(pt.x, pt.y));
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        crate::app::drag_leave();
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let payload = offered(data, effect);
        answer(effect, crate::app::drop(payload));
        Ok(())
    }
}

pub fn new_target() -> IDropTarget {
    Target.into()
}
