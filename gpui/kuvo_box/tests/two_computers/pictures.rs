//! Real clients, files and two residents. Count answer bodies on the paired connection,
//! separately from the setup traffic and relay framing. Only the pictures are synthetic.
use super::*;
use kuvo_box::pictures::{PICTURE_MOST, file_uri};
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Count(Arc<dyn Transport>, Arc<AtomicUsize>);
impl Transport for Count {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let answer = self.0.send(request)?;
        if request.route().starts_with("kuvo/file") && answer.is_success() {
            self.1.fetch_add(answer.body.len(), Ordering::Relaxed);
        }
        Ok(answer)
    }
    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.0.open(request, hold)
    }
    fn picture_copies(&self) -> Option<kuvo_pictures::Copies> {
        self.0.picture_copies()
    }
    fn streams(&self) -> bool {
        self.0.streams()
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
}

fn photo(seed: u32) -> Vec<u8> {
    let mut state = seed;
    let image = image::GrayImage::from_fn(2000, 1200, |_, _| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        image::Luma([(state >> 24) as u8])
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 60)
        .encode_image(&image)
        .unwrap();
    assert!(
        (500_000..=1_500_000).contains(&bytes.len()),
        "{}",
        bytes.len()
    );
    bytes
}

fn in_chat(client: &BoxClient, uri: &str) -> Vec<u8> {
    client.picture_preview(uri, PICTURE_MOST).unwrap().bytes
}

#[test]
fn pictures_of_a_chat_travel_once_at_chat_size() {
    let two = TwoComputers::start();
    let files: Vec<_> = (1..=8)
        .map(|n| {
            let path = two.b.home.join(format!("made-{n}.jpg"));
            let bytes = photo(n);
            fs::write(&path, &bytes).unwrap();
            (file_uri(path.to_str().unwrap()), bytes)
        })
        .collect();
    let session = "ses_chatphotos";
    let mut messages = Vec::new();
    for n in 0..1000 {
        messages.extend([
            json!({"type":"user", "text":format!("Draft {n}")}),
            json!({"type":"assistant", "content":[{"type":"text","text":format!("Revision {n}")}]}),
            json!({"type":"idle","outcome":"succeeded"}),
        ]);
    }
    let calls = (1..=8).map(|n| json!({
        "type":"tool","id":format!("show_{n}"), "name":"kuvo_show_file",
        "state":{"status":"completed","input":{"path":two.b.home.join(format!("made-{n}.jpg"))},"content":[]}
    })).collect::<Vec<_>>();
    messages.extend([
        json!({"type":"user","text":"Show the pictures"}),
        json!({"type":"assistant","content":calls}),
        json!({"type":"idle","outcome":"succeeded"}),
    ]);
    two.agents(
        "B",
        "agents.seed",
        json!([session,{
            "title":"Pictures", "messages":messages
        }]),
    );
    until("the seeded session on B", Duration::from_secs(30), || {
        two.app().where_is(session).ok()
    });
    let total: usize = files.iter().map(|f| f.1.len()).sum();
    let bytes = Arc::new(AtomicUsize::new(0));
    let counted = |client: BoxClient| {
        BoxClient::new(Count(client.transport(), bytes.clone())).for_pictures(Some(session))
    };
    let look = |client: &BoxClient| {
        let page = until("the seeded page", Duration::from_secs(30), || {
            client.open_conversation(session, 100).ok()
        })
        .page;
        let shown: Vec<_> = page
            .data
            .iter()
            .filter_map(|message| match message {
                Message::Assistant(step) => Some(step),
                _ => None,
            })
            .flat_map(|step| kuvo_box::shown_files::of_step(step))
            .collect();
        assert_eq!(shown.len(), files.len());
        let before = two.relayed();
        let pictures = shown
            .iter()
            .zip(&files)
            .map(|(file, (uri, original))| {
                assert_eq!(file.uri, *uri);
                let picture = client.picture_preview(&file.uri, PICTURE_MOST).unwrap();
                if std::env::var_os("KUVO_TEST_BOX_B").is_some()
                    && !client.advertises(kuvo_pictures::FEATURE)
                {
                    assert!(picture.bytes == *original && picture.source.is_none());
                    return picture.bytes;
                }
                let source = picture.source.expect("scaled for the chat");
                assert_eq!(
                    (source.width, source.height, source.size),
                    (2000, 1200, original.len() as u64)
                );
                picture.bytes
            })
            .collect::<Vec<_>>();
        let relayed = two.relayed() - before;
        eprintln!("relay during picture reads including framing {relayed}");
        if bytes.load(Ordering::Relaxed) == 0 {
            assert!(relayed < 128 * 1024, "only checks should travel");
        }
        (bytes.swap(0, Ordering::Relaxed), pictures)
    };
    let b = counted(two.b_from_a());
    let (first, pictures) = look(&b);
    let (again, reopened) = look(&counted(two.b_from_a()));
    let (scroll, back) = look(&b);
    two.boxes.stop();
    let app = two.app_again();
    app.start();
    let b = until("the new app's connection", Duration::from_secs(60), || {
        let row = app.rows().into_iter().find(|r| r.key() == two.b.key)?;
        (row.reach == kuvo_box::boxes::Reach::Connected).then(|| app.nearest()?.peer(&two.b.key))?
    });
    let b = counted(b);
    let (restart, restored) = look(&b);
    eprintln!(
        "pictures: originals {total}, first {first}, reopen {again}, scroll {scroll}, restart {restart}"
    );
    assert!(pictures == reopened && pictures == back && pictures == restored);
    let (uri, original) = &files[0];
    assert!(b.picture_original(uri, PICTURE_MOST).unwrap() == *original);
    let opened = bytes.swap(0, Ordering::Relaxed);
    assert!(b.file_for_open(uri).unwrap().0 == *original);
    assert!(b.file_bytes(uri, PICTURE_MOST).unwrap().0 == *original);
    let download = bytes.swap(0, Ordering::Relaxed);
    eprintln!("opened {opened}, two further downloads {download}");
    if std::env::var_os("KUVO_TEST_BOX_B").is_some() && !b.advertises(kuvo_pictures::FEATURE) {
        assert_eq!([first, again, scroll, restart], [total; 4]);
        assert_eq!([opened, download], [original.len(), 2 * original.len()]);
        app.stop();
        return;
    }
    assert_eq!([again, scroll, restart, download], [0; 4]);
    assert!(first < total / 2);
    assert_eq!(opened, original.len());
    let tile = b
        .attachment_tile(&two.b.home.join("made-1.jpg"), &[])
        .unwrap();
    let address = tile.preview.picture.unwrap();
    bytes.store(0, Ordering::Relaxed);
    let (tile, _) = b.attachment_picture(&address).unwrap();
    assert_eq!(bytes.swap(0, Ordering::Relaxed), tile.len());
    let decoded = image::load_from_memory(&tile).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (176, 120));
    assert_eq!(b.attachment_picture(&address).unwrap().0, tile);
    assert_eq!(bytes.swap(0, Ordering::Relaxed), 0);
    // Replace a large picture with a tiny one. Neither the old full file nor its preview
    // may win, even when both were kept and several reads follow.
    let replacement = b"<svg><rect fill='tan'/></svg>";
    fs::write(two.b.home.join("made-1.jpg"), replacement).unwrap();
    assert_eq!(in_chat(&b, uri), replacement);
    bytes.store(0, Ordering::Relaxed);
    assert_eq!(in_chat(&b, uri), replacement);
    assert_eq!(b.file_for_open(uri).unwrap().0, replacement);
    assert_eq!(bytes.load(Ordering::Relaxed), 0);
    for picture in pictures {
        let small = image::load_from_memory(&picture).unwrap();
        assert_eq!((small.width(), small.height()), (1120, 672));
    }
    app.stop();
}

#[test]
fn pictures_replaced_with_the_same_time_and_size_or_removed_are_never_stale() {
    let two = TwoComputers::start();
    let bytes = Arc::new(AtomicUsize::new(0));
    let b = BoxClient::new(Count(two.b_from_a().transport(), bytes.clone()));
    let path = two.b.home.join("plot.svg");
    let uri = file_uri(path.to_str().unwrap());
    let plot = b"<svg><rect fill='red'/></svg>";
    fs::write(&path, plot).unwrap();
    let when = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(in_chat(&b, &uri), plot);
    bytes.store(0, Ordering::Relaxed);
    assert_eq!(b.file_bytes(&uri, PICTURE_MOST).unwrap().0, plot);
    let second = bytes.swap(0, Ordering::Relaxed);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (mode, executable) in [(0o700, true), (0o600, false)] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                b.file_for_open(&uri).unwrap(),
                (plot.to_vec(), Some(executable))
            );
            assert_eq!(bytes.swap(0, Ordering::Relaxed), 0);
        }
    }
    let changed = b"<svg><rect fill='tan'/></svg>";
    fs::write(&path, changed).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(when)
        .unwrap();
    assert_eq!(in_chat(&b, &uri), changed);
    assert_eq!(b.file_bytes(&uri, 1).unwrap_err().status(), Some(413));
    fs::remove_file(&path).unwrap();
    assert_eq!(
        b.file_bytes(&uri, PICTURE_MOST),
        Err(kuvo_box::Error::NotFound)
    );
    assert_eq!(
        second, 0,
        "a small original already travelled with the chat"
    );
}

#[test]
fn pictures_belong_to_the_remote_computer_and_conversation() {
    use kuvo_box::models::{StartHow, StartIn};
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let app = two.app();
    let model = kuvo_box::typed::ModelRef {
        provider_id: "antigravity".into(),
        id: "acp-test".into(),
        variant: None,
    };
    b.models_offered(kuvo_box::models::OfferedFor {
        wanted: Some(&model),
        refresh: true,
        ..Default::default()
    })
    .unwrap();
    let session = b
        .start_session(&StartIn::Chat, Some(&model), &StartHow::default())
        .unwrap()
        .session;
    until(
        "A to list the conversation",
        Duration::from_secs(30),
        || app.where_is(&session).ok(),
    );
    let path = two.b.home.join("plot.svg");
    let plot = b"<svg><rect fill='red'/></svg>";
    fs::write(&path, plot).unwrap();
    let uri = file_uri(path.to_str().unwrap());
    let folder = two
        .a
        .home
        .join("run/peers")
        .join(&two.b.key)
        .join("pictures-v1");
    let contents = || {
        fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|dir| fs::read_dir(dir.path()).into_iter().flatten().flatten())
            .map(|e| e.path())
    };
    let copies = || contents().count();
    assert_eq!(in_chat(&two.on_b(), &uri), plot);
    assert!(
        !two.b
            .home
            .join("run/peers")
            .join(&two.a.key)
            .join("pictures-v1")
            .exists()
    );
    assert_eq!(in_chat(&b.for_pictures(Some(&session)), &uri), plot);
    assert_eq!(copies(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [folder.clone(), contents().next().unwrap()] {
            assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o077, 0);
        }
    }
    two.on_b().delete_session(&session, None).unwrap();
    until(
        "deletion on B to evict A's picture",
        Duration::from_secs(30),
        || (copies() == 0).then_some(()),
    );
    assert_eq!(in_chat(&b, &uri), plot);
    assert_eq!(copies(), 1);
    let unlink = Request::post(
        format!("kuvo/computers/{}/unlink", two.b.key),
        json!({"operation":"AAAAAAAAAAAAAAAAAAAAAA"}),
    );
    assert!(app.send(&unlink).unwrap().is_success());
    until(
        "removal to evict B's pictures",
        Duration::from_secs(30),
        || (!folder.exists()).then_some(()),
    );
}

#[test]
fn pictures_asked_the_old_way_still_arrive_whole() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let path = two.b.home.join("saved.jpg");
    let original = photo(1);
    fs::write(&path, &original).unwrap();
    let uri = file_uri(path.to_str().unwrap());
    let old = Request::get(format!(
        "kuvo/file?uri={}&max={PICTURE_MOST}",
        kuvo_box::paths::query_value(&uri)
    ));
    let response = b.send(&old).unwrap();
    assert_eq!(response.content_type.as_deref(), Some("image/jpeg"));
    assert!(response.body == original);
    let with_mode = b
        .send(&Request::get(format!(
            "kuvo/file?uri={}&max={PICTURE_MOST}&withMode=1",
            kuvo_box::paths::query_value(&uri)
        )))
        .unwrap();
    assert!(with_mode.body == original);
    assert_eq!(
        with_mode.content_type.as_deref(),
        Some("application/vnd.kuvo.file; executable=0")
    );
    let data = in_chat(&b, &uri);
    if std::env::var_os("KUVO_TEST_BOX_B").is_some() && !b.advertises(kuvo_pictures::FEATURE) {
        assert!(data == original);
    } else {
        assert!(data.len() < original.len());
    }
}

#[test]
fn pictures_retained_for_a_peer_have_a_limit_even_for_tiny_files() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let plot = b"<svg><rect fill='red'/></svg>";
    let folder = two
        .a
        .home
        .join("run/peers")
        .join(&two.b.key)
        .join("pictures-v1");
    for n in 0..132 {
        let path = two.b.home.join(format!("plot-{n}.svg"));
        fs::write(&path, plot).unwrap();
        let uri = file_uri(path.to_str().unwrap());
        assert_eq!(in_chat(&b, &uri), plot);
    }
    assert_eq!(
        fs::read_dir(folder.join("files"))
            .expect("private copies")
            .count(),
        128
    );
}
