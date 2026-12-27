//! Folders and files in a request's address: every route that declares one, through the real
//! dispatcher, as this computer's app and as another of the person's computers.
use http_body_util::BodyExt;
use kuvo_protocol::routes::ROUTES;

use super::*;

const PLACES: &[&str] = &[
    r"C:\Users\Some One\project",
    r"\\server\share\Some One\project",
    r"C:\Users\Zoë\C++ & more\100% done",
    "D:/work/shop",
    "/home/some one/project+1",
];

fn callers() -> [(&'static str, Caller); 2] {
    let pairing = Pairing::verified([7; 32], "key_other".into(), "Other".into(), true, || true);
    [
        ("this computer", Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false })),
        ("another computer", Caller::Paired { transport: Transport::Relay, pairing }),
    ]
}

/// The routes, each answering with the address it was handed.
fn dispatcher(routes: impl IntoIterator<Item = &'static Route>) -> Dispatcher {
    let mut registry = Registry::new();
    registry.entries.extend(routes.into_iter().map(|route| Entry {
        route,
        method_only: false,
        access: Access::Any,
        handler: Box::new(|request, _, _, _, _| Box::pin(std::future::ready(Reply::json(StatusCode::OK, request.path)))),
    }));
    Dispatcher::from_registry(Arc::new(registry))
}

async fn ask(dispatcher: &Dispatcher, caller: &Caller, method: &str, path: String) -> (u16, String) {
    let request = DispatchRequest {
        method: method.parse().unwrap(),
        path,
        headers: HeaderMap::new(),
        body: Bytes::new(),
        caller: caller.clone(),
    };
    let reply = dispatcher.dispatch(request, CancellationToken::new()).await;
    let body = reply.body.collect().await.unwrap().to_bytes();
    (reply.status.as_u16(), String::from_utf8(body.to_vec()).unwrap())
}

/// A route's address with something in each of its segments.
fn address(route: &Route) -> String {
    route.path.split('/').map(|part| if part.starts_with(':') { "one" } else { part }).collect::<Vec<_>>().join("/")
}

fn query(name: &str, value: &str) -> String {
    form_urlencoded::Serializer::new(String::new()).append_pair(name, value).finish()
}

#[tokio::test]
async fn every_route_that_declares_a_folder_takes_a_windows_one_from_any_computer() {
    let dispatcher = dispatcher(ROUTES);
    let mut checked = 0;
    for route in ROUTES {
        for (name, names) in route.paths {
            for (who, caller) in callers() {
                for place in PLACES {
                    let keys = [(*place).to_owned(), format!("key_other:{place}")];
                    for place in keys.iter().take(if *names == PathValue::ProjectKey { 2 } else { 1 }) {
                        let asked = format!("{}?x=1&{}", address(route), query(name, place));
                        let (status, said) = ask(&dispatcher, &caller, route.method, asked).await;
                        assert_eq!(status, 200, "{} {} {name}={place}, {who}: {said}", route.method, route.path);
                        let path: String = serde_json::from_str(&said).unwrap();
                        let given = form_urlencoded::parse(path.split_once('?').unwrap().1.as_bytes())
                            .find(|(key, _)| key == name).unwrap().1.into_owned();
                        assert_eq!(&given, place, "{} {}", route.method, route.path);
                        // The address passed on (the local server's, the engine's) says the same one.
                        assert_eq!(dispatcher.canonical(&path).and_then(|path| dispatcher.canonical(&path)), dispatcher.canonical(&path));
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked >= 16 * 2 * PLACES.len(), "{checked}");
}

#[tokio::test]
async fn what_the_path_check_refuses_it_still_refuses() {
    let dispatcher = dispatcher(ROUTES);
    for (who, caller) in callers() {
        for route in ROUTES.iter().filter(|route| !route.paths.is_empty()) {
            let at = address(route);
            let (name, names) = route.paths[0];
            for refused in [
                // `..` between either separator, however it's written.
                format!("{at}?{name}=C%3A%5Cwork%5C..%5Cother"),
                format!("{at}?{name}=C%3A%5Cwork/..%5Cother"),
                format!("{at}?{name}=/work/../other"),
                format!("{at}?{name}=%5C%5Cserver%5Cshare%5C%2E%2E"),
                format!("{at}?{name}=/work/%C3%A9..%5Cother"),
            ] {
                // (The page of a project's sessions checks its key itself.)
                let expected = if names == PathValue::ProjectKey { 200 } else { 403 };
                assert_eq!(ask(&dispatcher, &caller, route.method, refused.clone()).await.0, expected, "{refused}, {who}");
            }
            for refused in [
                // Control characters and bad escapes.
                format!("{at}?{name}=C%3A%5Cwork%0Aother"),
                format!("{at}?{name}=C%3A%5Cwork%00"),
                format!("{at}?{name}=C%3A%5Cwork%5"),
                format!("{at}?{name}=C%3A%5Cwork%zz"),
                format!("{at}?{name}=C%3A%5Cwork%ff"),
                // A backslash anywhere but in the value declared.
                format!("{at}?other=C%3A%5Cwork"),
                format!("{at}?{name}=C%3A%5Cwork&other=a%5Cb"),
                format!("{at}?{name}%5C=/work"),
                format!("{at}?{name}s=C%3A%5Cwork"),
                format!("{at}%5Cx?{name}=C%3A%5Cwork"),
                format!("{at}/..?{name}=C%3A%5Cwork"),
            ] {
                assert_eq!(ask(&dispatcher, &caller, route.method, refused.clone()).await.0, 403, "{refused}, {who}");
            }
        }
        // A route that declares none, and OpenCode's own.
        for refused in ["kuvo/info?folder=C%3A%5Cwork", "api/session?directory=C%3A%5Cwork"] {
            assert_eq!(ask(&dispatcher, &caller, "GET", refused.into()).await.0, 403, "{refused}, {who}");
        }
    }
}

#[tokio::test]
async fn a_route_this_computer_doesnt_have_is_missing_whatever_folder_its_asked_with() {
    let dispatcher = dispatcher(ROUTES);
    for (who, caller) in callers() {
        for place in PLACES {
            let asked = format!("kuvo/from-a-newer-kuvo/events?{}", query("folder", place));
            assert_eq!(ask(&dispatcher, &caller, "GET", asked).await, (404, "{}".into()), "{place}, {who}");
        }
        for refused in ["kuvo/from-a-newer-kuvo?folder=C%3A%5Cwork%5C..%5Cx", "kuvo//info", "kuvo%5Cinfo"] {
            assert_eq!(ask(&dispatcher, &caller, "GET", refused.into()).await.0, 403, "{refused}, {who}");
        }
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_route_that_takes_a_folder_without_declaring_it_fails_on_every_system() {
    static FORGOTTEN: Route = Route {
        method: "GET",
        path: "kuvo/forgotten/:id/events",
        feature: "",
        relay: kuvo_protocol::RelaySize::Bytes(1024),
        paths: &[],
        answers: &[],
        body: None,
    };
    let dispatcher = dispatcher([&FORGOTTEN]);
    for (who, caller) in callers() {
        for place in ["/work/shop", "D:/work/shop"] {
            let (status, said) = ask(&dispatcher, &caller, "GET", format!("kuvo/forgotten/one/events?{}", query("folder", place))).await;
            assert_eq!(status, 500, "{place}, {who}");
            assert!(said.contains("kuvo/forgotten/:id/events") && said.contains("`folder`"), "{said}");
        }
        for fine in ["folder=shop", "session=ses_one&limit=5", "q=/work/shop", ""] {
            assert_eq!(ask(&dispatcher, &caller, "GET", format!("kuvo/forgotten/one/events?{fine}")).await.0, 200, "{fine}, {who}");
        }
    }
}
