//! The primary desktop in logical pixels. A service may have no desktop session.

#[derive(Clone, Copy, Debug)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl Display {
    fn from_work_area(
        width: u32,
        height: u32,
        left: u32,
        top: u32,
        w: u32,
        h: u32,
    ) -> Option<Self> {
        if w == 0 || h == 0 || width > 32768 || height > 32768 {
            return None;
        }
        Some(Self {
            width,
            height,
            left,
            top,
            right: width.checked_sub(w)?.checked_sub(left)?,
            bottom: height.checked_sub(h)?.checked_sub(top)?,
        })
    }
}

#[cfg(unix)]
async fn read(program: &str, args: &[&str]) -> Option<String> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "macos")]
pub async fn primary() -> Option<Display> {
    // NSScreen uses a bottom-left origin. Query AppKit on the helper's main thread.
    let script = r#"
        ObjC.import('AppKit')
        const screen = $.NSScreen.screens.firstObject
        const full = screen.frame.size, area = screen.visibleFrame
        ;[full.width, full.height, area.origin.x, full.height - area.origin.y - area.size.height,
          area.size.width, area.size.height].map(Math.round).join(' ')
    "#;
    let output = read("/usr/bin/osascript", &["-l", "JavaScript", "-e", script]).await?;
    let mut numbers = output.split_whitespace().map(|n| n.parse().ok());
    Display::from_work_area(
        numbers.next()??,
        numbers.next()??,
        numbers.next()??,
        numbers.next()??,
        numbers.next()??,
        numbers.next()??,
    )
}

#[cfg(windows)]
pub async fn primary() -> Option<Display> {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SystemParametersInfoW,
        },
    };
    let mut area = RECT::default();
    // SAFETY: SPI_GETWORKAREA writes a RECT to the supplied address.
    unsafe {
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) == 0 {
            return None;
        }
        Display::from_work_area(
            GetSystemMetrics(SM_CXSCREEN) as u32,
            GetSystemMetrics(SM_CYSCREEN) as u32,
            area.left as u32,
            area.top as u32,
            (area.right - area.left) as u32,
            (area.bottom - area.top) as u32,
        )
    }
}

#[cfg(target_os = "linux")]
pub async fn primary() -> Option<Display> {
    std::env::var_os("DISPLAY")?;
    let monitors = read("/usr/bin/xrandr", &["--listactivemonitors"]).await?;
    let mut rows = monitors.lines().skip(1);
    let row = rows
        .clone()
        .find(|line| line.contains('*'))
        .or_else(|| rows.next())?;
    // 0: +*eDP-1 1920/310x1080/170+0+0 eDP-1
    let geometry = row.split_whitespace().nth(2)?;
    let (width, height) = geometry.split_once('x')?;
    let width = width.split_once('/')?.0.parse().ok()?;
    let (height, position) = height.split_once('/')?;
    let height = height.parse().ok()?;
    let full = Display::from_work_area(width, height, 0, 0, width, height)?;
    // X11's work area covers all monitors. Intersect it with the primary.
    let Some(work) = read("/usr/bin/xprop", &["-root", "_NET_WORKAREA"]).await else {
        return Some(full);
    };
    let area = || {
        let mut origin = position.split('+').skip(1).map(|n| n.parse::<u32>().ok());
        let (x, y) = (origin.next()??, origin.next()??);
        let mut values = work
            .split_once('=')?
            .1
            .split(',')
            .map(|n| n.trim().parse::<u32>().ok());
        let (left, top, w, h) = (
            values.next()??,
            values.next()??,
            values.next()??,
            values.next()??,
        );
        let right = left.checked_add(w)?.saturating_sub(x).min(width);
        let bottom = top.checked_add(h)?.saturating_sub(y).min(height);
        let (left, top) = (left.saturating_sub(x), top.saturating_sub(y));
        Display::from_work_area(
            width,
            height,
            left,
            top,
            right.checked_sub(left)?,
            bottom.checked_sub(top)?,
        )
    };
    Some(area().unwrap_or(full))
}
