//! The same Chrome on B seen locally and from A over the relay. Check the controls in the actual
//! JPEG and send input at their pictured positions. The advertised viewport and even clicks sent
//! directly to known CSS positions can both be right while the picture is cropped.
use super::harness::{TwoComputers, until};
use kuvo_box::browser_view::{
    BrowserViewConnection, Command, Frame, Go, Input, Mouse, MouseAction, MouseButton, ViewMessage, Viewport, Wheel, Zoom,
};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const MAIL: &str = r#"<!doctype html><title>Mail</title><link rel=icon href=data:,>
<style>
body{margin:0;overflow:hidden;font:16px Arial}
header{position:fixed;z-index:1;inset:0 0 auto;height:60px;background:#eee}
button{position:absolute;top:0;right:0;width:100px;height:60px;border:0;background:red}
section{height:100vh;position:relative}
aside{position:absolute;inset:60px auto 0 0;width:120px;background:#ddd}
main{position:absolute;inset:60px 0 0 120px;overflow:auto}
article{height:9000px;padding:20px;font:20px monospace}
span{display:block;position:sticky;top:20px;background:white}
#pin{position:fixed;left:158px;top:130px;width:20px;height:20px;background:blue}
</style>
<header>Message<button>Reply</button></header><section><aside>Inbox</aside>
<main><article><span>Plan</span><div id=pin></div></article></main></section>
<script>
const reports = new WebSocket("ws://REPORTS");
const send = (...data) => reports.send(JSON.stringify(data));
reports.onmessage = () => { document.querySelector("section").style.minWidth = "800px"; send("wide"); };
onmouseup = e => send("up", e.clientX, e.clientY, e.target.id || e.target.tagName, String(getSelection()));
onmousemove = e => send(e.buttons ? "drag" : "hover", e.clientX, e.clientY, e.target.tagName);
onwheel = e => send("wheel", e.clientX, e.clientY, e.target.tagName);
document.querySelector("main").onscroll = e => send("read", Math.round(e.target.scrollTop));
</script>"#;

struct Mail(tungstenite::WebSocket<TcpStream>);

impl Mail {
    fn open(view: &Viewer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let reports = TcpListener::bind("127.0.0.1:0").unwrap();
        let body = MAIL.replace("REPORTS", &reports.local_addr().unwrap().to_string());
        let url = format!("http://{}/", listener.local_addr().unwrap());
        view.send(Command::Go { target_id: view.target.clone(), go: Go::Address(url) });
        let connection = |listener: TcpListener| {
            listener.set_nonblocking(true).unwrap();
            let stream = until("the mail page", Duration::from_secs(15), || listener.accept().ok()).0;
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            stream
        };
        let mut stream = connection(listener);
        let _ = stream.read(&mut [0; 4096]).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            .unwrap();
        drop(stream);
        Self(tungstenite::accept(connection(reports)).unwrap())
    }

    fn event(&mut self, kind: &str) -> serde_json::Value {
        loop {
            let message = self.0.read().unwrap();
            let event: serde_json::Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            if event[0] == kind {
                return event;
            }
        }
    }

    fn at(&mut self, kind: &str, x: f64, y: f64) -> serde_json::Value {
        let event = self.event(kind);
        for (axis, wanted) in [(1, x), (2, y)] {
            assert!((event[axis].as_f64().unwrap() - wanted).abs() <= 1.1, "expected {kind} at ({x},{y}), got {event}");
        }
        event
    }
}

struct Viewer {
    socket: BrowserViewConnection,
    target: String,
    viewport: Option<Viewport>,
}

impl Viewer {
    fn open(socket: BrowserViewConnection) -> Self {
        let mut view = Self { socket, target: String::new(), viewport: None };
        view.wait("the browser's tab", |v, _| !v.target.is_empty());
        view
    }

    fn send(&self, command: Command) {
        self.socket.ask(&command).unwrap();
    }

    fn wait(&mut self, what: &str, mut check: impl FnMut(&Self, Option<Frame>) -> bool) {
        until(what, Duration::from_secs(15), || {
            while let Some(messages) = self.socket.try_next() {
                let mut picture = None;
                for message in messages {
                    match message {
                        ViewMessage::Frame(frame) => {
                            self.socket.send(&Command::FrameAck(frame.frame_id)).unwrap();
                            picture = Some(frame);
                        }
                        ViewMessage::Viewport(view) => self.viewport = Some(view),
                        ViewMessage::Pages(pages) => self.target = pages.active.unwrap_or_default(),
                        ViewMessage::Answer { refused: Some(why), .. } => panic!("{why}"),
                        ViewMessage::Ended(why) => panic!("view closed: {why:?}"),
                        _ => {}
                    }
                }
                if check(self, picture) {
                    return Some(());
                }
            }
            None
        });
    }

    fn show(&mut self, width: u32, height: u32, scale: f32) {
        self.send(Command::View { target_id: self.target.clone(), width, height, scale });
    }

    fn mouse(&self, action: MouseAction, button: MouseButton, x: f64, y: f64) {
        let input = Input::Mouse(Mouse { action, x, y, button, click_count: 1, modifiers: Default::default() });
        self.send(Command::Input { target_id: self.target.clone(), input });
    }

    fn click(&self, mail: &mut Mail, x: f64, y: f64) -> serde_json::Value {
        for action in [MouseAction::Pressed, MouseAction::Released] {
            self.mouse(action, MouseButton::Left, x, y);
        }
        mail.at("up", x, y)
    }

    fn picture(&mut self, width: u32, height: u32, percent: u32, mail: &mut Mail) -> usize {
        let css = (width * 100 / percent, height * 100 / percent);
        let mut bytes = 0;
        self.wait(&format!("the whole message at {percent}% ({css:?})"), |v, frame| {
            let (Some(frame), Some(port)) = (frame, &v.viewport) else { return false };
            if port.percent != Some(percent) || (port.width as u32, port.height as u32) != css {
                return false;
            }
            // Decode separate-scan JPEGs as the app does (browser_view::page_image).
            let mut decoder = jpeg_decoder::Decoder::new(frame.jpeg.as_slice());
            let pixels = decoder.decode().unwrap();
            let info = decoder.info().unwrap();
            assert_eq!((u32::from(info.width), u32::from(info.height)), (frame.width, frame.height));
            assert_eq!(info.pixel_format, jpeg_decoder::PixelFormat::RGB24);
            // Eight CSS pixels down, above the label: Reply reaches the right edge and occupies
            // 100 CSS pixels even if the relay had to reduce the resolution.
            let rows = pixels.chunks_exact(frame.width as usize * 3);
            let row = rows.clone().nth((8 * frame.height / css.1) as usize).unwrap().chunks_exact(3);
            let red = |p: &[u8]| p[0] > 180 && p[1] < 80 && p[2] < 80;
            let measured = row.clone().filter(|p| red(p)).count() as u32;
            let expected = 100 * frame.width / css.0;
            eprintln!("{percent}% {}x{} {} bytes, Reply {measured}px, expected {expected}px", frame.width, frame.height, frame.jpeg.len());
            let whole = measured.abs_diff(expected) <= 3 && row.rev().take(6).any(red);
            // Find the small blue control in the actual frame and map it as the panel does.
            let mut blue = (0u64, 0u64, 0u64);
            for (y, row) in rows.enumerate() {
                for (x, p) in row.chunks_exact(3).enumerate() {
                    if p[2] > 160 && p[0] < 90 && p[1] < 90 {
                        blue.0 += x as u64;
                        blue.1 += y as u64;
                        blue.2 += 1;
                    }
                }
            }
            if blue.2 == 0 {
                return false;
            }
            let x = blue.0 as f64 / blue.2 as f64 * port.width / f64::from(frame.width);
            let y = blue.1 as f64 / blue.2 as f64 * port.height / f64::from(frame.height);
            let hit = v.click(mail, x, y);
            // Even the first picture following a viewport change must belong to that viewport.
            assert!(
                whole,
                "Reply was {measured}px at {percent}%, expected {expected}px. The pictured pin mapped to ({x:.1},{y:.1}) and hit {}",
                hit[3]
            );
            assert_eq!(hit[3], "pin", "click on the blue control at {percent}%");
            bytes = frame.jpeg.len();
            true
        });
        bytes
    }

    fn steps(&mut self, mail: &mut Mail, relay_at_100: Option<usize>) {
        let mut scroll = 0u64;
        for (to, steps) in [
            (Zoom::Out, &[90, 80, 75, 67, 50, 33][..]),
            (Zoom::In, &[50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200][..]),
            (Zoom::Actual, &[100][..]),
            (Zoom::Out, &[90][..]),
            (Zoom::Fit, &[100][..]),
        ] {
            for &percent in steps {
                self.send(Command::Zoom { target_id: self.target.clone(), to });
                // Click the pin in the still-displayed picture before reading the zoom reply.
                assert_eq!(self.click(mail, 168., 140.)[3], "pin");
                self.wait("zoom", |v, _| v.viewport.as_ref().is_some_and(|p| p.percent == Some(percent) && p.chosen == (to != Zoom::Fit)));
                let port = self.viewport.as_ref().unwrap();
                let (w, h) = (port.width, port.height);
                // As soon as the zoom is known, before decoding or drawing its picture.
                assert_eq!(self.click(mail, w - 50., 30.)[3], "BUTTON");
                let bytes = self.picture(600, 400, percent, mail);
                if let Some(budget) = relay_at_100.filter(|_| percent != 100) {
                    assert!(bytes <= budget, "relay JPEG at {percent}% was {bytes} bytes, at 100% it was {budget}");
                }
                for (x, y) in [(5., 5.), (w - 5., 5.), (5., h - 5.), (w - 5., h - 5.), (w / 2., h / 2.)] {
                    self.click(mail, x, y);
                }
                self.mouse(MouseAction::Moved, MouseButton::None, w - 40., 20.);
                assert_eq!(mail.at("hover", w - 40., 20.)[3], "BUTTON");
                self.mouse(MouseAction::Pressed, MouseButton::Left, 141., 91.);
                self.mouse(MouseAction::Moved, MouseButton::Left, 195., 91.);
                mail.at("drag", 195., 91.);
                self.mouse(MouseAction::Released, MouseButton::Left, 195., 91.);
                assert_eq!(mail.at("up", 195., 91.)[4], "Plan");
                let input = Input::Wheel(Wheel {
                    x: w - 40.,
                    y: h - 30.,
                    delta_x: 0.,
                    delta_y: if scroll == 0 { 100. } else { -100. },
                    modifiers: Default::default(),
                });
                self.send(Command::Input { target_id: self.target.clone(), input });
                mail.at("wheel", w - 40., h - 30.);
                scroll = 100 - scroll;
                let read = mail.event("read")[1].as_u64().unwrap();
                assert!(read.abs_diff(scroll) <= 2, "at {percent}% the message scrolled to {read} instead of {scroll}");
            }
        }
    }
}

#[test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn zoom_shows_the_whole_message_locally_and_on_another_computer() {
    let chrome = std::env::var_os("KUVO_TEST_CHROME_BUILD").unwrap();
    let two = TwoComputers::with_browser(Path::new(&chrome));
    let mut remote = Viewer::open(two.b_from_a().open_browser_view().unwrap());
    let mut mail = Mail::open(&remote);
    remote.show(600, 400, 2.);
    let budget = remote.picture(600, 400, 100, &mut mail);
    remote.steps(&mut mail, Some(budget));
    let mut local = Viewer::open(two.on_b().open_browser_view().unwrap());
    local.show(600, 400, 1.);
    local.picture(600, 400, 100, &mut mail);
    local.steps(&mut mail, None);

    // Resize after a zoom. B drives the viewport, A fits the same page in a smaller panel.
    local.send(Command::Zoom { target_id: local.target.clone(), to: Zoom::Out });
    local.show(720, 480, 3.);
    local.picture(720, 480, 90, &mut mail);
    remote.picture(720, 480, 90, &mut mail);

    // Fit the wide layout on B (90%), then zoom from A, where it would fit at 75%.
    mail.0.send("wide".into()).unwrap();
    mail.event("wide");
    local.send(Command::Zoom { target_id: local.target.clone(), to: Zoom::Fit });
    local.wait("the wider layout fitted on B", |v, _| v.viewport.as_ref().is_some_and(|p| p.percent == Some(90) && !p.chosen));
    local.picture(720, 480, 90, &mut mail);
    remote.send(Command::Zoom { target_id: remote.target.clone(), to: Zoom::Out });
    remote.picture(720, 480, 80, &mut mail);
    local.picture(720, 480, 80, &mut mail);
}
