//! Explorer sends notifications to a hidden top-level window on a dedicated
//! message thread. TaskbarCreated is broadcast only to top-level windows.
use super::{Menu, Question, Row, Target, icon, mpsc, watch};
use std::{
    cell::{Cell, OnceCell},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{CreateBitmap, DeleteObject},
        System::{LibraryLoader::GetModuleHandleW, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CLICK: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT + 1;

struct Item {
    menus: watch::Receiver<Option<Menu>>,
    actions: mpsc::Sender<Target>,
    available: watch::Sender<Option<bool>>,
    created: u32,
    added: Cell<bool>,
    tracking: Cell<bool>,
}
thread_local! {static ITEM: OnceCell<Item> = const { OnceCell::new() };}

fn dark_taskbar() -> bool {
    let mut light = 0u32;
    let mut bytes = 4;
    // SAFETY: the requested DWORD fits light, both names are nul terminated.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut bytes,
        );
    }
    light == 0
}

fn picture(menu: &Menu) -> HICON {
    // SAFETY: no pointer arguments.
    let edge = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 48);
    let mut pixels = icon::rgba(menu.mark, dark_taskbar(), edge as usize);
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        let alpha = pixel[3] as u16;
        for channel in &mut pixel[..3] {
            *channel = (*channel as u16 * alpha / 255) as u8;
        }
    }
    // SAFETY: the buffer holds edge squared BGRA pixels. CreateIconIndirect
    // copies both bitmaps, which we release here. The caller owns the icon.
    unsafe {
        let color = CreateBitmap(edge, edge, 1, 32, pixels.as_ptr().cast());
        let mask = CreateBitmap(edge, edge, 1, 1, null());
        let icon = if color.is_null() || mask.is_null() {
            null_mut()
        } else {
            CreateIconIndirect(&ICONINFO {
                fIcon: 1,
                hbmMask: mask,
                hbmColor: color,
                ..Default::default()
            })
        };
        if !color.is_null() {
            DeleteObject(color);
        }
        if !mask.is_null() {
            DeleteObject(mask);
        }
        icon
    }
}

/// Asks in a dialog of Windows' own, over what's open. Cancel is what Return presses.
fn agreed(hwnd: HWND, question: &Question) -> bool {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let (title, text) = (wide(&question.title), wide(&question.lines.join("\n\n")));
    // SAFETY: the window is this thread's, and both texts end in a nul and outlive the call.
    unsafe {
        MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND) == IDOK
    }
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

impl Item {
    fn hide(&self, hwnd: HWND) {
        // SAFETY: this window and any tracking menu belong to the calling thread.
        unsafe {
            if self.tracking.get() {
                EndMenu();
            }
            if self.added.replace(false) {
                Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
            }
        }
        self.available.send_replace(None);
    }

    fn refresh(&self, hwnd: HWND) {
        let Some(menu) = self.menus.borrow().clone() else {
            return self.hide(hwnd);
        };
        let mut entry = data(hwnd);
        entry.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
        entry.uCallbackMessage = CLICK;
        entry.hIcon = picture(&menu);
        for (out, unit) in entry
            .szTip
            .iter_mut()
            .take(127)
            .zip(menu.tooltip.encode_utf16())
        {
            *out = unit;
        }
        // SAFETY: initialized notification record and icon stay alive through
        // every call. Explorer copies the icon. Version 4 includes keyboard activation.
        unsafe {
            if !self.added.get() || Shell_NotifyIconW(NIM_MODIFY, &entry) == 0 {
                self.added.set(Shell_NotifyIconW(NIM_ADD, &entry) != 0);
                if self.added.get() {
                    entry.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    Shell_NotifyIconW(NIM_SETVERSION, &entry);
                }
            }
            if !entry.hIcon.is_null() {
                DestroyIcon(entry.hIcon);
            }
        }
        self.available.send_replace(Some(self.added.get()));
    }

    fn popup(&self, hwnd: HWND, position: WPARAM) {
        let Some(menu) = self.menus.borrow().clone() else {
            return;
        };
        if self.tracking.replace(true) {
            return;
        }
        // SAFETY: the menu and window are local to this thread. AppendMenuW
        // copies each string. Keep the snapshot through the nested message loop.
        unsafe {
            let popup = CreatePopupMenu();
            if !popup.is_null() {
                for (i, row) in menu.rows.iter().enumerate() {
                    let (flags, label) = match row {
                        Row::Separator => (MF_SEPARATOR, String::new()),
                        Row::Header(label) => (MF_STRING | MF_GRAYED, label.clone()),
                        Row::Entry(label, _) => (MF_STRING, label.clone()),
                        Row::Ask(label, ..) => (MF_STRING, format!("{label}…")),
                    };
                    let wide: Vec<_> = label.replace('&', "&&").encode_utf16().chain([0]).collect();
                    AppendMenuW(popup, flags, i + 1, wide.as_ptr());
                }
                let mut point = POINT {
                    x: position as i16 as i32,
                    y: (position >> 16) as i16 as i32,
                };
                if point.x == -1 && point.y == -1 {
                    GetCursorPos(&mut point);
                }
                SetForegroundWindow(hwnd);
                let selected = TrackPopupMenu(
                    popup,
                    TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                    point.x,
                    point.y,
                    0,
                    hwnd,
                    null(),
                );
                DestroyMenu(popup);
                PostMessageW(hwnd, WM_NULL, 0, 0);
                let chosen = match menu.rows.get((selected as usize).wrapping_sub(1)) {
                    Some(Row::Entry(_, target)) => Some(target),
                    Some(Row::Ask(_, question, target)) => agreed(hwnd, question).then_some(target),
                    _ => None,
                };
                if let Some(target) = chosen {
                    let _ = self.actions.try_send(target.clone());
                }
            }
        }
        self.tracking.set(false);
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    ITEM.with(|cell| {
        if let Some(item) = cell.get() {
            match msg {
                REFRESH | WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DPICHANGED => item.refresh(hwnd),
                m if m != 0 && m == item.created => {
                    item.added.set(false);
                    item.refresh(hwnd);
                }
                CLICK => match l as u32 & 0xffff {
                    NIN_SELECT | KEY_SELECT => {
                        let _ = item.actions.try_send(Target::App);
                    }
                    WM_CONTEXTMENU => item.popup(hwnd, w),
                    _ => {}
                },
                WM_DESTROY => {
                    item.hide(hwnd);
                    // SAFETY: quit our own message loop.
                    unsafe {
                        PostQuitMessage(0);
                    }
                }
                // SAFETY: forward unchanged parameters from Windows.
                _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
            }
            return 0;
        }
        // SAFETY: messages before initialization belong to the default procedure.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    })
}

struct Window(usize);
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: ask the owning thread to destroy its window, including on cancellation.
        unsafe {
            PostMessageW(self.0 as HWND, WM_CLOSE, 0, 0);
        }
    }
}

pub async fn run(
    mut menus: watch::Receiver<Option<Menu>>,
    actions: mpsc::Sender<Target>,
    available: watch::Sender<Option<bool>>,
) {
    let source = menus.clone();
    let (ready, started) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("Kuvo tray".into())
        .spawn(move || {
            // SAFETY: a single thread registers, creates, dispatches and releases
            // this window. The callback uses only thread-local state.
            unsafe {
                let class = w!("KuvoTray");
                let instance = GetModuleHandleW(null());
                let wc = WNDCLASSW {
                    hInstance: instance,
                    lpszClassName: class,
                    lpfnWndProc: Some(window),
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    return;
                }
                let hwnd = CreateWindowExW(
                    0,
                    class,
                    class,
                    0,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                if !hwnd.is_null() {
                    ITEM.with(|cell| {
                        let _ = cell.set(Item {
                            menus: source,
                            actions,
                            available,
                            created: RegisterWindowMessageW(w!("TaskbarCreated")),
                            added: Cell::new(false),
                            tracking: Cell::new(false),
                        });
                    });
                    let _ = ready.send(Window(hwnd as usize));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                UnregisterClassW(class, instance);
            }
        });
    if thread.is_err() {
        return;
    }
    let Ok(window) = started.await else { return };
    loop {
        // SAFETY: no pointers in this message. Only the owning thread accesses the data.
        if unsafe { PostMessageW(window.0 as HWND, REFRESH, 0, 0) } == 0 {
            break;
        }
        if menus.changed().await.is_err() {
            break;
        }
    }
}
