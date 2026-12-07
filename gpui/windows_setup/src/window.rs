//! The setup's one small window: Kuvo's icon, what it's doing, and a bar; or what happened, and what
//! to do. Windows' own controls, so a keyboard and a screen reader use it as any other window, drawn
//! as Windows 11 draws its own: light or dark with the account's apps, sharp at any scale, with its
//! accent colour, and in the account's contrast theme where it has one.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, AtomicU8, AtomicU32, Ordering},
    },
};

use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::*,
            GdiPlus::{FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen, GdipDrawPath, GdipFillPath, GdipSetSmoothingMode, GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, SmoothingModeAntiAlias, UnitPixel},
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW},
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::*,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::{EnableWindow, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};

const CLASS: PCWSTR = w!("run.kuvo.code.setup");
/// The window's width, and the space inside its edges, at 100%.
const WIDTH: i32 = 440;
const EDGE: i32 = 24;
const ICON: i32 = 48;
/// The bar's whole, as its control counts.
const WHOLE: u32 = 1000;

/// `STATIC`'s style for words with an `&` in them.
const SS_NOPREFIX: u32 = 0x80;

const WM_FOLLOW: u32 = WM_APP + 1;

/// What the window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shows {
    /// It's at work: what it's doing, and a quieter line. Closing the window cancels it, until it
    /// can't be any more (`Follower::settle`); where it's `done` already, it only closes.
    Work { title: String, line: String, done: bool },
    /// What happened and what to do, with the buttons that do it: the first is the one Return
    /// presses.
    Said { title: String, body: String, buttons: Vec<(String, u16)> },
    /// Nothing more: the window goes.
    Gone,
}

/// What a button, or the window's close button, asks for.
pub trait Answers {
    fn pressed(&mut self, button: u16);
}

/// The window, as the setup's own thread talks to it.
#[derive(Clone)]
pub struct Follower(Arc<Told>);

struct Told {
    window: AtomicIsize,
    part: AtomicU32,
    shows: Mutex<Option<Shows>>,
    stands: AtomicU8,
}

/// Where the work stands: it can be cancelled, it was, or it can't be any more. One follows the
/// other, so a click is never both.
const GOING: u8 = 0;
const CANCELLED: u8 = 1;
const SETTLED: u8 = 2;

impl Follower {
    /// Before there's a window to follow with.
    pub fn new() -> Self {
        Self(Arc::new(Told { window: AtomicIsize::new(0), part: AtomicU32::new(0), shows: Mutex::new(None), stands: AtomicU8::new(GOING) }))
    }

    /// How far the work is, from 0 to 1.
    pub fn at(&self, part: f64) {
        let part = (part.clamp(0., 1.) * f64::from(WHOLE)) as u32;
        if self.0.part.swap(part, Ordering::Relaxed) != part {
            self.wake();
        }
    }

    pub fn show(&self, shows: Shows) {
        *self.0.shows.lock().unwrap_or_else(|error| error.into_inner()) = Some(shows);
        self.wake();
    }

    /// Cancels the work; whether it still can be.
    fn cancel(&self) -> bool {
        self.0.stands.compare_exchange(GOING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    pub fn cancelled(&self) -> bool {
        self.0.stands.load(Ordering::SeqCst) == CANCELLED
    }

    /// From here it can't be cancelled; whether it wasn't already.
    pub fn settle(&self) -> bool {
        let settled = self.0.stands.compare_exchange(GOING, SETTLED, Ordering::SeqCst, Ordering::SeqCst).is_ok();
        self.wake();
        settled
    }

    fn settled(&self) -> bool {
        self.0.stands.load(Ordering::SeqCst) == SETTLED
    }

    /// Ready to work again, from the start.
    pub fn again(&self) {
        self.0.stands.store(GOING, Ordering::SeqCst);
        self.0.part.store(0, Ordering::Relaxed);
    }

    fn wake(&self) {
        let window = self.0.window.load(Ordering::Relaxed);
        if window != 0 {
            // SAFETY: a message to this program's own window; one that has gone is fine.
            let _ = unsafe { PostMessageW(Some(HWND(window as _)), WM_FOLLOW, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl Default for Follower {
    fn default() -> Self {
        Self::new()
    }
}

/// Brings the window of a setup that's open already to the front; whether there's one.
pub fn bring_open_one() -> bool {
    // SAFETY: finding a window by its class, and plain calls with it.
    unsafe {
        let Ok(window) = FindWindowW(CLASS, None) else { return false };
        let _ = ShowWindow(window, SW_RESTORE);
        let _ = SetForegroundWindow(window);
        true
    }
}

/// The colours of what's drawn.
#[derive(Clone, Copy)]
struct Colours {
    dark: bool,
    back: u32,
    text: u32,
    quiet: u32,
    track: u32,
    accent: u32,
    on_accent: u32,
    button: u32,
    button_over: u32,
    button_edge: u32,
}

impl Colours {
    /// As the account has Windows now (0xRRGGBB each).
    fn now() -> Self {
        let mut contrast = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
        // SAFETY: the structure says its size.
        let asked = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, Some((&raw mut contrast).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
        if asked.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
            // SAFETY: plain questions. (Windows keeps them as 0xBBGGRR.)
            let system = |index| swapped(unsafe { GetSysColor(index) });
            let (back, text) = (system(COLOR_WINDOW), system(COLOR_WINDOWTEXT));
            let button = system(COLOR_BTNFACE);
            return Self { dark: false, back, text, quiet: text, track: system(COLOR_GRAYTEXT), accent: system(COLOR_HIGHLIGHT), on_accent: system(COLOR_HIGHLIGHTTEXT), button, button_over: button, button_edge: system(COLOR_BTNTEXT) };
        }
        let dark = kuvo_installed_app::registry::get_number(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme") == Some(0);
        if dark {
            Self { dark, back: 0x202020, text: 0xffffff, quiet: 0xcfcfcf, track: 0x9d9d9d, accent: accent(1).unwrap_or(0x4cc2ff), on_accent: 0x000000, button: 0x2d2d2d, button_over: 0x323232, button_edge: 0x3d3d3d }
        } else {
            Self { dark, back: 0xf3f3f3, text: 0x1a1a1a, quiet: 0x5d5d5d, track: 0x868686, accent: accent(4).unwrap_or(0x005fb8), on_accent: 0xffffff, button: 0xfbfbfb, button_over: 0xf6f6f6, button_edge: 0xd2d2d2 }
        }
    }
}

/// One of the shades of the account's accent colour, as Windows keeps them from light to dark (the
/// second is what its own dark windows use, the fifth its light ones).
fn accent(shade: usize) -> Option<u32> {
    let (mut shades, mut size) = ([0u8; 32], 32u32);
    // SAFETY: names ending in a NUL, and room of the size given.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"), w!("AccentPalette"), RRF_RT_REG_BINARY, None, Some(shades.as_mut_ptr().cast()), Some(&mut size)) };
    let [red, green, blue, _] = *shades.as_chunks::<4>().0.get(shade)?;
    (read.is_ok() && size as usize == shades.len()).then_some(u32::from(red) << 16 | u32::from(green) << 8 | u32::from(blue))
}

/// 0xRRGGBB as Windows' drawing takes it (0xBBGGRR), and back.
fn swapped(colour: u32) -> u32 {
    (colour & 0xff) << 16 | colour & 0xff00 | colour >> 16 & 0xff
}

/// The window's state. Windows calls back in from most of what's done to a window (the bar moves, so
/// everything is drawn, at once), so nothing holds it alone: each part is read and set in a moment.
struct Window {
    window: HWND,
    instance: HINSTANCE,
    title: HWND,
    line: HWND,
    bar: HWND,
    buttons: [HWND; 2],
    /// The button the pointer's over.
    over: Cell<Option<HWND>>,
    fonts: Cell<[HFONT; 2]>,
    icon: Cell<HICON>,
    back: Cell<HBRUSH>,
    colours: Cell<Colours>,
    dpi: Cell<i32>,
    shows: RefCell<Shows>,
    /// It was asked to cancel: the window goes once it has.
    cancelling: Cell<bool>,
    follower: Follower,
    answers: RefCell<Box<dyn Answers>>,
}

thread_local! {
    static WINDOW: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) };
}

/// What to do once a message is heard.
enum Then {
    Nothing,
    Press(u16),
    Close,
}

/// Opens the window and runs it until it's gone. `answers` hears its buttons, on this thread.
pub fn run(shows: Shows, follower: Follower, answers: Box<dyn Answers>) -> windows::core::Result<()> {
    // SAFETY: a window's whole life on this thread: each handle is this thread's own, used while it's
    // open, and the strings live through each call.
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES }).ok()?;
        let mut gdiplus = 0usize;
        GdiplusStartup(&mut gdiplus, &GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() }, std::ptr::null_mut());
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(heard),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _))?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        // (Drawn whole before it's shown: words that change never blink.)
        let window = CreateWindowExW(WS_EX_COMPOSITED, CLASS, w!("Kuvo Setup"), WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(instance), None)?;
        let child = |class: PCWSTR, style: u32, id: usize| CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR::null(), WS_CHILD | WINDOW_STYLE(style), 0, 0, 0, 0, Some(window), Some(HMENU(id as _)), Some(instance), None);
        let title = child(w!("STATIC"), SS_NOPREFIX, 10)?;
        let line = child(w!("STATIC"), SS_NOPREFIX, 11)?;
        let bar = child(PROGRESS_CLASSW, 0, 12)?;
        let buttons = [0, 1].map(|ix| child(w!("BUTTON"), BS_OWNERDRAW as u32 | WS_TABSTOP.0, 20 + ix));
        let [first, second] = buttons;
        let buttons = [first?, second?];
        SendMessageW(bar, PBM_SETRANGE32, None, Some(LPARAM(WHOLE as isize)));
        for control in [bar, buttons[0], buttons[1]] {
            SetWindowSubclass(control, Some(drawn), 1, 0).ok()?;
        }
        let dpi = GetDpiForWindow(window) as i32;
        WINDOW.set(Some(Rc::new(Window { window, instance, title, line, bar, buttons, over: Cell::default(), fonts: Cell::default(), icon: Cell::default(), back: Cell::default(), colours: Cell::new(Colours::now()), dpi: Cell::new(dpi), shows: RefCell::new(shows), cancelling: Cell::new(false), follower: follower.clone(), answers: RefCell::new(answers) })));
        with(|state| {
            state.dressed();
            state.laid_out(true);
        });
        follower.0.window.store(window.0 as isize, Ordering::Relaxed);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
        // (What was said before there was a window to say it to.)
        follower.wake();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        follower.0.window.store(0, Ordering::Relaxed);
        WINDOW.set(None);
        GdiplusShutdown(gdiplus);
        Ok(())
    }
}

/// Uses the window's state, also in a call that came back in while it's used; none before there's a
/// window.
fn with<T>(act: impl FnOnce(&Window) -> T) -> Option<T> {
    let window = WINDOW.with_borrow(Clone::clone);
    window.as_deref().map(act)
}

impl Window {
    fn px(&self, size: i32) -> i32 {
        (size * self.dpi.get() + 48) / 96
    }

    /// The fonts, icon and colours for how the window's shown now.
    fn dressed(&self) {
        let colours = self.colours.get();
        // SAFETY: this window's own objects, each let go once another has taken its place.
        unsafe {
            let font = |size: i32, weight: FONT_WEIGHT, face: PCWSTR| CreateFontW(-self.px(size), 0, 0, 0, weight.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, u32::from(DEFAULT_PITCH.0), face);
            let fonts = [font(20, FW_SEMIBOLD, w!("Segoe UI Variable Display")), font(14, FW_NORMAL, w!("Segoe UI Variable Text"))];
            let size = self.px(ICON);
            let icon = LoadImageW(Some(self.instance), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).map(|icon| HICON(icon.0)).unwrap_or_default();
            let back = self.back.replace(CreateSolidBrush(COLORREF(swapped(colours.back))));
            let (fonts_before, icon_before) = (self.fonts.replace(fonts), self.icon.replace(icon));
            for (control, font) in [(self.title, 0), (self.line, 1), (self.buttons[0], 1), (self.buttons[1], 1)] {
                SendMessageW(control, WM_SETFONT, Some(WPARAM(fonts[font].0 as usize)), Some(LPARAM(1)));
            }
            for font in fonts_before {
                let _ = DeleteObject(font.into());
            }
            let _ = DeleteObject(back.into());
            if !icon_before.is_invalid() {
                let _ = DestroyIcon(icon_before);
            }
            let dark = BOOL::from(colours.dark);
            let _ = DwmSetWindowAttribute(self.window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), size_of::<BOOL>() as u32);
            for (what, colour) in [(DWMWA_CAPTION_COLOR, colours.back), (DWMWA_TEXT_COLOR, colours.text)] {
                let colour = COLORREF(swapped(colour));
                let _ = DwmSetWindowAttribute(self.window, what, (&raw const colour).cast(), size_of::<COLORREF>() as u32);
            }
        }
    }

    /// How tall `words` are in the window's font `font`, no wider than `width`; and how wide.
    fn measured(&self, words: &str, font: usize, width: i32) -> (i32, i32) {
        // SAFETY: the window's own drawing, borrowed and given back.
        unsafe {
            let dc = GetDC(Some(self.window));
            let was = SelectObject(dc, self.fonts.get()[font].into());
            let mut room = RECT { right: width, ..Default::default() };
            let mut words: Vec<u16> = words.encode_utf16().collect();
            DrawTextW(dc, &mut words, &mut room, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, was);
            ReleaseDC(Some(self.window), dc);
            (room.bottom, room.right)
        }
    }

    /// Puts what it shows in its place, and the window round it. `first`: in the middle of the
    /// screen; after that it stays round its own middle.
    fn laid_out(&self, first: bool) {
        let shows = self.shows.borrow().clone();
        let (title, line, buttons): (&str, &str, &[(String, u16)]) = match &shows {
            Shows::Work { title, line, .. } => (title, line, &[]),
            Shows::Said { title, body, buttons } => (title, body, buttons),
            Shows::Gone => return,
        };
        let at_work = matches!(shows, Shows::Work { .. });
        let (width, edge) = (self.px(WIDTH), self.px(EDGE));
        let left = edge + self.px(ICON + 16);
        let room = width - left - edge;
        let (title_height, _) = self.measured(title, 0, room);
        let (line_height, _) = self.measured(line, 1, room);
        // (A title and one line sit in the middle beside the icon; more goes on down from its top.)
        let gap = self.px(if at_work { 2 } else { 8 });
        let block = title_height + gap + line_height;
        let top = edge + (self.px(ICON) - block).max(0) / 2;
        let below = edge + self.px(ICON).max(block);
        // SAFETY: this window's own controls, with strings that live through each call.
        unsafe {
            let place = |control: HWND, x: i32, y: i32, w: i32, h: i32| {
                let _ = SetWindowPos(control, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = ShowWindow(control, SW_SHOWNA);
            };
            let _ = SetWindowTextW(self.title, &HSTRING::from(title));
            let _ = SetWindowTextW(self.line, &HSTRING::from(line));
            place(self.title, left, top, room, title_height);
            place(self.line, left, top + title_height + gap, room, line_height);
            let height = if at_work {
                // (Its name, for a screen reader.)
                let _ = SetWindowTextW(self.bar, &HSTRING::from(title));
                place(self.bar, edge, below + edge, width - 2 * edge, self.px(4));
                below + 2 * edge + self.px(4)
            } else {
                let _ = ShowWindow(self.bar, SW_HIDE);
                below + edge + if buttons.is_empty() { 0 } else { self.px(32) + edge }
            };
            let mut right = width - edge;
            for (ix, control) in self.buttons.into_iter().enumerate() {
                // (The one Return presses is at the left of the two, as Windows 11 has them.)
                let Some((label, _)) = buttons.len().checked_sub(ix + 1).map(|from_right| &buttons[from_right]) else {
                    let _ = ShowWindow(control, SW_HIDE);
                    continue;
                };
                let _ = SetWindowTextW(control, &HSTRING::from(label.as_str()));
                let wide = (self.measured(label, 1, width).1 + self.px(24)).max(self.px(104));
                place(control, right - wide, below + edge, wide, self.px(32));
                right -= wide + self.px(8);
            }
            let mut outer = RECT { right: width, bottom: height, ..Default::default() };
            let _ = AdjustWindowRectExForDpi(&mut outer, WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, false, WINDOW_EX_STYLE(0), self.dpi.get() as u32);
            let (wide, high) = (outer.right - outer.left, outer.bottom - outer.top);
            let mut around = RECT::default();
            if first {
                let mut pointer = POINT::default();
                let _ = GetCursorPos(&mut pointer);
                let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST), &mut screen);
                around = screen.rcWork;
            } else {
                let _ = GetWindowRect(self.window, &mut around);
            }
            let _ = SetWindowPos(self.window, None, (around.left + around.right - wide) / 2, (around.top + around.bottom - high) / 2, wide, high, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = RedrawWindow(Some(self.window), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
        }
    }

    /// The button Return presses.
    fn first_button(&self) -> Option<HWND> {
        match &*self.shows.borrow() {
            Shows::Said { buttons, .. } => buttons.len().checked_sub(1).map(|ix| self.buttons[ix]),
            _ => None,
        }
    }

    /// What the button `control` asks for.
    fn asked(&self, control: HWND) -> Option<u16> {
        let shows = self.shows.borrow();
        let Shows::Said { buttons, .. } = &*shows else { return None };
        let ix = self.buttons.iter().position(|each| *each == control)?;
        buttons.get(buttons.len().checked_sub(ix + 1)?).map(|(_, asks)| *asks)
    }

    /// Takes in what the setup's thread says.
    fn followed(&self) -> Then {
        let said = self.follower.0.shows.lock().unwrap_or_else(|error| error.into_inner()).take();
        // SAFETY: this window's own bar.
        unsafe {
            SendMessageW(self.bar, PBM_SETPOS, Some(WPARAM(self.follower.0.part.load(Ordering::Relaxed) as usize)), None);
            let _ = InvalidateRect(Some(self.bar), None, false);
        }
        let Some(shows) = said else {
            if matches!(*self.shows.borrow(), Shows::Work { done: false, .. }) && self.follower.settled() {
                self.close_button(false);
            }
            return Then::Nothing;
        };
        if shows == Shows::Gone {
            return Then::Close;
        }
        self.shows.replace(shows);
        self.cancelling.set(false);
        self.laid_out(false);
        self.close_button(true);
        self.bar_on(true);
        if let Some(first) = self.first_button() {
            // SAFETY: this window's own button, shown.
            let _ = unsafe { SetFocus(Some(first)) };
        }
        Then::Nothing
    }

    /// Whether the window's close button can be pressed.
    fn close_button(&self, on: bool) {
        // SAFETY: this window's own menu.
        let _ = unsafe { EnableMenuItem(GetSystemMenu(self.window, false), SC_CLOSE, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED }) };
    }

    /// Whether the bar still goes on.
    fn bar_on(&self, on: bool) {
        // SAFETY: this window's own bar.
        let _ = unsafe { EnableWindow(self.bar, on) };
    }

    /// Closing it cancels what's at work, and the window stays until everything is put back. What
    /// can't be cancelled any more takes a moment, and goes on.
    fn closing(&self) -> Then {
        match &mut *self.shows.borrow_mut() {
            Shows::Work { title, line, done: false } => {
                if self.cancelling.get() || !self.follower.cancel() {
                    return Then::Nothing;
                }
                self.cancelling.set(true);
                (*title, *line) = ("Cancelling…".into(), "Putting everything back as it was.".into());
            }
            _ => return Then::Close,
        }
        self.laid_out(false);
        self.close_button(false);
        self.bar_on(false);
        Then::Nothing
    }

    fn paint(&self) {
        // SAFETY: painting as it's asked for, begun and ended once.
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(self.window, &mut paint);
            FillRect(dc, &paint.rcPaint, self.back.get());
            let size = self.px(ICON);
            let _ = DrawIconEx(dc, self.px(EDGE), self.px(EDGE), self.icon.get(), size, size, 0, None, DI_NORMAL);
            let _ = EndPaint(self.window, &paint);
        }
    }

    fn paint_bar(&self) {
        let colours = self.colours.get();
        // SAFETY: as above, for the bar's own window.
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(self.bar, &mut paint);
            let mut all = RECT::default();
            let _ = GetClientRect(self.bar, &mut all);
            let at = SendMessageW(self.bar, PBM_GETPOS, None, None).0 as i32;
            buffered(dc, all, |dc| {
                FillRect(dc, &all, self.back.get());
                let (wide, high) = (all.right as f32, all.bottom as f32);
                let thin = self.px(1) as f32;
                rounded(dc, 0., (high - thin) / 2., wide, thin, thin / 2., colours.track, None);
                let done = wide * at as f32 / WHOLE as f32;
                if done >= high {
                    rounded(dc, 0., 0., done, high, high / 2., colours.accent, None);
                }
            });
            let _ = EndPaint(self.bar, &paint);
        }
    }

    fn paint_button(&self, item: &DRAWITEMSTRUCT) {
        let first = self.first_button() == Some(item.hwndItem);
        let is = |state: ODS_FLAGS| item.itemState.0 & state.0 != 0;
        let (pressed, over) = (is(ODS_SELECTED), self.over.get() == Some(item.hwndItem));
        let c = self.colours.get();
        let (mut fill, edge, text) = if first { (c.accent, c.accent, c.on_accent) } else { (if over { c.button_over } else { c.button }, c.button_edge, c.text) };
        // (Windows' own buttons fade toward what's behind them: a little under the pointer, more pressed.)
        if first && (pressed || over) {
            fill = mixed(fill, c.back, if pressed { 20 } else { 10 });
        } else if pressed {
            fill = c.back;
        }
        // SAFETY: drawing the button Windows asks for, in the room it gives, with strings and objects
        // that live through it.
        unsafe {
            let all = item.rcItem;
            buffered(item.hDC, all, |dc| {
                FillRect(dc, &all, self.back.get());
                let (wide, high, round) = (all.right as f32, all.bottom as f32, self.px(4) as f32);
                rounded(dc, 0., 0., wide, high, round, fill, Some(edge));
                // (The ring shows where the keyboard is, once it's used.)
                if is(ODS_FOCUS) && !is(ODS_NOFOCUSRECT) {
                    let inset = self.px(2) as f32;
                    rounded(dc, inset, inset, wide - 2. * inset, high - 2. * inset, round - 1., fill, Some(text));
                }
                let mut label = [0u16; 128];
                let length = GetWindowTextW(item.hwndItem, &mut label) as usize;
                let was = SelectObject(dc, self.fonts.get()[1].into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(swapped(text)));
                let mut room = all;
                DrawTextW(dc, &mut label[..length], &mut room, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(dc, was);
            });
        }
    }
}

/// `a` with some (of 100) of `b` in it.
fn mixed(a: u32, b: u32, some: u32) -> u32 {
    let part = |shift: u32| (((a >> shift & 0xff) * (100 - some) + (b >> shift & 0xff) * some) / 100) << shift;
    part(16) | part(8) | part(0)
}

/// Draws off screen, then shows it at once.
///
/// # Safety
/// `dc` can be drawn on, in the room `all`.
unsafe fn buffered(dc: HDC, all: RECT, draw: impl FnOnce(HDC)) {
    // SAFETY: made, used and let go here.
    unsafe {
        let off = CreateCompatibleDC(Some(dc));
        let sheet = CreateCompatibleBitmap(dc, all.right, all.bottom);
        let was = SelectObject(off, sheet.into());
        draw(off);
        let _ = BitBlt(dc, 0, 0, all.right, all.bottom, Some(off), 0, 0, SRCCOPY);
        SelectObject(off, was);
        let _ = DeleteObject(sheet.into());
        let _ = DeleteDC(off);
    }
}

/// A smooth rounded shape, filled, with a line round it where `edge` gives one.
#[allow(clippy::too_many_arguments, reason = "a shape's place and looks")]
fn rounded(dc: HDC, x: f32, y: f32, wide: f32, high: f32, round: f32, fill: u32, edge: Option<u32>) {
    // (Half a pixel in, so the line falls on whole ones.)
    let (x, y, wide, high) = if edge.is_some() { (x + 0.5, y + 0.5, wide - 1., high - 1.) } else { (x - 0.5, y - 0.5, wide, high) };
    let d = (round * 2.).min(wide).min(high).max(0.1);
    // SAFETY: GDI+ is started; its objects are made, used and let go here.
    unsafe {
        let (mut graphics, mut path, mut brush) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        GdipCreateFromHDC(dc, &mut graphics);
        GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
        GdipCreatePath(FillModeAlternate, &mut path);
        for (at_x, at_y, from) in [(x, y, 180.), (x + wide - d, y, 270.), (x + wide - d, y + high - d, 0.), (x, y + high - d, 90.)] {
            GdipAddPathArc(path, at_x, at_y, d, d, from, 90.);
        }
        GdipClosePathFigure(path);
        GdipCreateSolidFill(0xff00_0000 | fill, &mut brush);
        GdipFillPath(graphics, brush.cast(), path);
        GdipDeleteBrush(brush.cast());
        if let Some(edge) = edge {
            let mut pen = std::ptr::null_mut();
            GdipCreatePen1(0xff00_0000 | edge, 1., UnitPixel, &mut pen);
            GdipDrawPath(graphics, pen, path);
            GdipDeletePen(pen);
        }
        GdipDeletePath(path);
        GdipDeleteGraphics(graphics);
    }
}

/// The bar, drawn as Windows 11's own, and the buttons, which light up under the pointer.
unsafe extern "system" fn drawn(control: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let bar = with(|state| state.bar == control).unwrap_or_default();
    match message {
        WM_PAINT if bar => {
            with(|state| state.paint_bar());
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE | WM_MOUSELEAVE if !bar => {
            let over = (message == WM_MOUSEMOVE).then_some(control);
            if with(|state| state.over.replace(over) != over).unwrap_or_default() {
                // SAFETY: this window's own button.
                unsafe {
                    let _ = InvalidateRect(Some(control), None, false);
                    if over.is_some() {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: control, dwHoverTime: 0 });
                    }
                }
            }
        }
        _ => {}
    }
    // SAFETY: handed on as it came.
    unsafe { DefSubclassProc(control, message, w, l) }
}

unsafe extern "system" fn heard(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let mut answer = None;
    let then = match message {
        WM_FOLLOW => with(Window::followed),
        WM_PAINT => with(|state| {
            state.paint();
            answer = Some(LRESULT(0));
            Then::Nothing
        }),
        WM_ERASEBKGND => {
            answer = Some(LRESULT(1));
            None
        }
        WM_CTLCOLORSTATIC => with(|state| {
            let colours = state.colours.get();
            let colour = if l.0 == state.title.0 as isize || matches!(*state.shows.borrow(), Shows::Said { .. }) { colours.text } else { colours.quiet };
            // SAFETY: the text's own drawing, as Windows asks for its colours.
            unsafe {
                SetTextColor(HDC(w.0 as _), COLORREF(swapped(colour)));
                SetBkColor(HDC(w.0 as _), COLORREF(swapped(colours.back)));
            }
            answer = Some(LRESULT(state.back.get().0 as isize));
            Then::Nothing
        }),
        WM_DRAWITEM => with(|state| {
            // SAFETY: what Windows gives with this message, alive until it's answered.
            state.paint_button(unsafe { &*(l.0 as *const DRAWITEMSTRUCT) });
            answer = Some(LRESULT(1));
            Then::Nothing
        }),
        // (Return presses the first button; Escape closes, as the close button does.)
        DM_GETDEFID => with(|state| {
            let id = state.first_button().map_or(0, |button| {
                // SAFETY: this window's own button.
                unsafe { GetDlgCtrlID(button) }
            });
            answer = (id != 0).then_some(LRESULT((DC_HASDEFID as isize) << 16 | id as isize));
            Then::Nothing
        }),
        WM_COMMAND if l.0 == 0 && w.0 & 0xffff == IDCANCEL.0 as usize => with(Window::closing),
        WM_COMMAND => with(|state| {
            let button = if l.0 == 0 {
                state.buttons.into_iter().find(|button| {
                    // SAFETY: this window's own buttons.
                    (unsafe { GetDlgCtrlID(*button) }) as usize == w.0 & 0xffff
                })
            } else {
                (w.0 >> 16 == BN_CLICKED as usize).then_some(HWND(l.0 as _))
            };
            button.and_then(|button| state.asked(button)).map_or(Then::Nothing, Then::Press)
        }),
        WM_CLOSE => {
            answer = Some(LRESULT(0));
            with(Window::closing)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => with(|state| {
            state.colours.set(Colours::now());
            state.dressed();
            state.laid_out(false);
            Then::Nothing
        }),
        WM_DPICHANGED => with(|state| {
            state.dpi.set((w.0 & 0xffff) as i32);
            // SAFETY: where Windows wants the window at its new scale, alive until this is answered.
            let at = unsafe { *(l.0 as *const RECT) };
            // SAFETY: this window's own place.
            let _ = unsafe { SetWindowPos(state.window, None, at.left, at.top, at.right - at.left, at.bottom - at.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            state.dressed();
            state.laid_out(false);
            answer = Some(LRESULT(0));
            Then::Nothing
        }),
        WM_DESTROY => {
            // SAFETY: ends this thread's loop.
            unsafe { PostQuitMessage(0) };
            None
        }
        _ => None,
    };
    // (What's asked for comes last: it may show something at once.)
    match then {
        Some(Then::Press(asks)) => {
            let answers = with(|state| state.answers.replace(Box::new(Nobody)));
            if let Some(mut answers) = answers {
                answers.pressed(asks);
                with(|state| state.answers.replace(answers));
            }
        }
        Some(Then::Close) => {
            // SAFETY: this thread's own window.
            let _ = unsafe { DestroyWindow(window) };
        }
        Some(Then::Nothing) | None => {}
    }
    // SAFETY: what isn't answered here is Windows' own to answer.
    answer.unwrap_or_else(|| unsafe { DefWindowProcW(window, message, w, l) })
}

/// Stands in while the window's own answers are being asked.
struct Nobody;

impl Answers for Nobody {
    fn pressed(&mut self, _: u16) {}
}
