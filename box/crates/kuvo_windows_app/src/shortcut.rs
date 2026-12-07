//! Kuvo in the Start menu: your account's own shortcut to the launcher, carrying the app's ID, so
//! its taskbar button and its notifications are the same app's.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, StructuredStorage::PROPVARIANT},
        UI::Shell::{IShellItem, IShellLinkW, IStartMenuPinnedList, PropertiesSystem::IPropertyStore, SHCreateItemFromParsingName, ShellLink, StartMenuPin},
    },
    core::{HSTRING, Interface as _},
};

use crate::{APP_ID, App, NAME, known};

/// COM on this thread, for as long as this is kept.
struct Com(bool);

impl Com {
    fn start() -> Self {
        // SAFETY: balanced by `CoUninitialize` where it was initialized here.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: initialized by this on this thread, which dropped what it made first.
            unsafe { CoUninitialize() };
        }
    }
}

/// Where the Start menu entry is.
pub fn path() -> io::Result<PathBuf> {
    Ok(known::programs()?.join(format!("{NAME}.lnk")))
}

/// Puts `app` in the Start menu, or points its entry there.
pub fn write(app: &App) -> io::Result<()> {
    let at = path()?;
    if let Some(folder) = at.parent() {
        fs::create_dir_all(folder)?;
    }
    let _com = Com::start();
    // SAFETY: plain COM calls on objects made here, with strings that live through each.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(app.launcher().as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(app.launcher().as_os_str()), 0)?;
        let store: IPropertyStore = link.cast()?;
        store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(APP_ID))?;
        store.Commit()?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(at.as_os_str()), true)?;
    }
    Ok(())
}

/// Takes Kuvo out of the Start menu, and off the taskbar and Start where it was pinned. Whether
/// its entry was there.
pub fn remove() -> io::Result<bool> {
    let at = path()?;
    if !at.is_file() {
        return Ok(false);
    }
    unpin(&at);
    fs::remove_file(&at)?;
    Ok(true)
}

/// (Windows keeps its pins itself: one that can't be taken off is only a pin that opens nothing.)
fn unpin(shortcut: &Path) {
    let _com = Com::start();
    // SAFETY: plain COM calls on objects made here, with a string that lives through them.
    let _ = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(shortcut.as_os_str()), None)
            .and_then(|item| CoCreateInstance::<_, IStartMenuPinnedList>(&StartMenuPin, None, CLSCTX_INPROC_SERVER)?.RemoveFromList(&item))
    };
}
