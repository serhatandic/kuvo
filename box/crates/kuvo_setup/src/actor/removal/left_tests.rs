use super::*;
use crate::SetupRuntime;

const DAY: u64 = 24 * 60 * 60_000;

struct Fixture {
    _root: tempfile::TempDir,
    files: Files,
    /// The main's, once it removed Attic.
    main: Link,
    own: Identity,
    /// Attic's, from before.
    attic: Link,
    attic_own: Identity,
    record: Removal,
}

fn identity(n: u8) -> Identity {
    let mut link = Link::default();
    link.key = Some(encode(&[n; 32]));
    link.sign = Some(encode(&[n + 50; 32]));
    link.secret = Some(encode(&[n + 100; 32]));
    Identity::read(&link).unwrap()
}

fn members(link: &mut Link) -> &mut crate::model::Entry {
    link.shared.get_mut(&SharedKind::MembershipAndAccess).unwrap()
}

async fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("box");
    SetupRuntime::prepare(&home, "Studio".into(), false, None).await.unwrap();
    let files = Files::new(home);
    let mut both: Link = files.link().unwrap().unwrap();
    let (own, attic_own) = (Identity::read(&both).unwrap(), identity(1));
    let peer = attic_own.self_peer(ComputerKind::Machine, "Attic");
    members(&mut both).value["boxes"].as_array_mut().unwrap().push(json!(peer));
    let mut attic = both.clone();
    attic.setup.as_mut().unwrap().role = Role::Member;
    let mut main = both;
    let record = Removal { peer, operation: "o".repeat(22), wipe: true, delivered: false, extra: Default::default() };
    let mut roster = main.member_list().unwrap();
    roster.boxes.retain(|peer| peer.key == own.public);
    roster.left.push(attic_own.public.clone());
    insert_removal(&mut roster, &record).unwrap();
    let entry = members(&mut main);
    (entry.value, entry.sequence) = (json!(roster), entry.sequence + 1);
    Fixture { _root: root, files, main, own, attic, attic_own, record }
}

impl Fixture {
    fn left(&self) -> Left {
        let removal = make(&self.files, &self.main, &self.own, 3, &self.record, 100 * DAY).unwrap();
        Left { holder: self.own.public.clone(), sign: self.own.sign.clone(), term: 3, removal }
    }

    fn heard(&self, link: &Link, left: &Left) -> Option<Accepted> {
        read(link, &self.attic_own, 3, left, DAY)
    }
}

#[tokio::test]
async fn a_removal_left_with_the_relay_counts_as_long_as_its_setup_says_nothing_newer() {
    let mut f = fixture().await;
    let left = f.left();
    let heard = f.heard(&f.attic, &left).unwrap();
    assert_eq!((heard.wipe, heard.left, heard.operation.as_str(), heard.sign.as_str()), (true, true, f.record.operation.as_str(), f.own.sign.as_str()));
    assert_eq!(heard.position, f.main.setup().unwrap().position);
    assert!(kuvo_wire::keys::decode(&left.removal).unwrap().len() < 1600, "{} bytes", left.removal.len());

    // Held for a year, and never by the relay's word: that's in what was signed.
    assert!(read(&f.attic, &f.attic_own, 3, &left, 100 * DAY - 1).is_some());
    assert!(read(&f.attic, &f.attic_own, 3, &left, 100 * DAY).is_none());
    // Attic followed a later turn since.
    assert!(read(&f.attic, &f.attic_own, 4, &left, DAY).is_none());
    // The relay says an earlier turn than the one it was left in.
    assert!(f.heard(&f.attic, &Left { term: 2, ..f.left() }).is_none());
    assert!(f.heard(&f.attic, &Left { term: 9, ..f.left() }).is_some(), "the same main, in a later turn");
    // In the setup by a later list of that main; in none, it's out all the same.
    let mut again = f.attic.clone();
    members(&mut again).sequence += 1;
    assert!(f.heard(&again, &left).is_none());
    let mut knows = f.main.clone();
    knows.setup.as_mut().unwrap().role = Role::Member;
    assert!(f.heard(&knows, &left).is_some());

    // A removal that isn't to erase says so.
    f.record.wipe = false;
    assert!(!f.heard(&f.attic, &f.left()).unwrap().wipe);
}

#[tokio::test]
async fn a_removal_counts_only_from_the_main_the_setup_itself_names() {
    let f = fixture().await;
    // Another leads by now: that one says it anew.
    let other = identity(2);
    assert!(f.heard(&f.attic, &Left { holder: other.public.clone(), sign: other.sign.clone(), ..f.left() }).is_none());
    assert!(f.heard(&f.attic, &Left { sign: other.sign.clone(), ..f.left() }).is_none());

    // A stranger the relay calls the main, in Studio's own name or its own.
    for named in [&other, &f.own] {
        let stranger = Identity { key: other.key, seed: other.seed, secret: other.secret, public: other.public.clone(), sign: other.sign.clone() };
        let mut link = f.main.clone();
        let position = Position { primary: named.public.clone(), ..link.setup().unwrap().position.clone() };
        link.setup = Some(crate::actor::new_setup(position, stranger.sign.clone(), Role::Primary));
        members(&mut link).value["boxes"] = json!([{"key": named.public, "address": encode(&[7; 16]), "sign": stranger.sign, "kind": "machine", "name": "Studio"}]);
        let forged = make(&f.files, &link, &Identity { public: named.public.clone(), ..stranger }, 3, &f.record, 100 * DAY).unwrap();
        assert!(f.heard(&f.attic, &Left { holder: named.public.clone(), sign: other.sign.clone(), term: 3, removal: forged }).is_none());
    }

    // Of another computer, or of another setup.
    let bolt = identity(3);
    let other_record = Removal { peer: bolt.self_peer(ComputerKind::Machine, "Bolt"), operation: "o".repeat(22), wipe: true, delivered: false, extra: Default::default() };
    let to_bolt = make(&f.files, &f.main, &f.own, 3, &other_record, 100 * DAY).unwrap();
    assert!(f.heard(&f.attic, &Left { removal: to_bolt.clone(), ..f.left() }).is_none());
    assert!(read(&f.attic, &bolt, 3, &Left { removal: to_bolt, ..f.left() }, DAY).is_some(), "whoever it's for");
    let mut elsewhere = f.attic.clone();
    elsewhere.setup.as_mut().unwrap().position.id = "set_AAAAAAAAAAAAAAAAAAAAAA".into();
    elsewhere.shared_setup = Some("set_AAAAAAAAAAAAAAAAAAAAAA".into());
    assert!(f.heard(&elsewhere, &f.left()).is_none());
}

#[tokio::test]
async fn a_main_added_since_is_known_by_the_lists_that_come_with_the_removal() {
    let mut f = fixture().await;
    // Attic led, added Studio and was off since: what it has names nobody but itself.
    let position = Position { primary: f.attic_own.public.clone(), ..f.attic.setup().unwrap().position.clone() };
    f.attic.setup = Some(crate::actor::new_setup(position.clone(), f.attic_own.sign.clone(), Role::Primary));
    let (attic, studio) = (members(&mut f.attic).value["boxes"][1].clone(), members(&mut f.attic).value["boxes"][0].clone());
    members(&mut f.attic).value["boxes"] = json!([attic]);
    assert!(f.heard(&f.attic, &f.left()).is_none());
    let list = documents::sign(&f.attic_own.seed, Kind::Peers, 1, object(json!({"boxes": [attic, studio], "left": [], "setup": position}))).unwrap();
    let left = f.left();
    let (_, mut mail) = open(&left.removal, &f.attic_own).unwrap();
    mail.0.insert("introduced".into(), json!([list]));
    let to = f.record.host().unwrap().key;
    let removal = encode(&mail.seal_removal(&f.own.key, &to).unwrap());
    let heard = f.heard(&f.attic, &Left { removal, ..left }).unwrap();

    // And it follows that one out, whose list it never had.
    f.attic.follow_out(&heard.position, &heard.sign, &heard.primary).unwrap();
    assert_eq!(f.attic.setup().unwrap().role, Role::Member);
    assert_eq!(f.attic.member_list().unwrap().boxes.len(), 2);
}

/// Said by the computer itself, not left with the relay, which takes one only from who leads.
#[tokio::test]
async fn a_main_lets_go_only_for_one_that_led_before_it() {
    let f = fixture().await;
    let position = |epoch, by: &Identity| Position { epoch, primary: by.public.clone(), ..f.attic.setup().unwrap().position.clone() };
    let tip = |epoch, by: &Identity, previous: Option<&Identity>| {
        let cert = checkpoint::Certificate {
            setup: position(epoch, by), previous: previous.map(|by| by.public.clone()), relay_term: epoch, checkpoint: encode(&[7; 32]),
        };
        documents::sign(&by.seed, Kind::Leadership, epoch, object(json!(cert))).unwrap()
    };
    let member = identity(2);
    for known in [[(1, tip(1, &f.own, None))].into(), [(2, tip(2, &f.attic_own, Some(&f.own)))].into()] {
        let mut attic = f.attic.clone();
        attic.leadership = known;
        assert!(led(&attic, &f.own.public, &f.own.sign, 1));
        assert!(!led(&attic, &member.public, &member.sign, 1) && !led(&attic, &member.public, &member.sign, 2), "it never led");
        assert!(!led(&attic, &f.own.public, &f.own.sign, 3));
    }
}

/// A main that's alone has nothing else that wakes it.
#[tokio::test]
async fn a_main_alone_wakes_as_the_time_ends_that_it_stays_connected_for_a_removed_computer() {
    let root = tempfile::tempdir().unwrap();
    let main = SetupRuntime::prepare(root.path(), "Studio".into(), false, None).await.unwrap();
    let (mut main, task) = main.owner(None).unwrap();
    let mut watching = main.watching();
    let until = lease::wall() + 3_000;
    main.link.extra.insert(UNHEARD.into(), json!({encode(&[7; 32]): until, encode(&[8; 32]): until - 1_000}));
    assert_eq!(main.unheard_until(), Some(until));
    tokio::time::timeout(Duration::from_secs(30), async {
        while main.unheard_until().is_some() {
            assert!(main.step(&mut watching).await);
        }
    }).await.expect("nothing woke it");
    task.abort();
}
