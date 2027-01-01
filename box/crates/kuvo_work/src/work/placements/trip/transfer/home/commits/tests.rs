//! Real Git and transfer records. Interrupt the return at its durable boundaries.
use super::*;
use crate::work::placements::trip::tests::{git, long_history, repo};

#[test]
fn refused_offers_back_off_across_restarts_but_new_work_can_go_now() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let at = temp.path();
    let retry = |time| attempt(at, "same".into(), time);
    let first = retry(100)?.unwrap();
    // Crash before a reply: no delay.
    assert!(retry(101)?.is_some());
    write(&at.join("commits-retry"), &first)?;
    assert!(retry(159)?.is_none());
    let second = retry(160)?.unwrap();
    assert_eq!(second.after, 280);
    write(&at.join("commits-retry"), &second)?;
    assert!(retry(279)?.is_none());
    assert_eq!(attempt(at, "new".into(), 161)?.unwrap().delay, 60);
    Ok(())
}

#[test]
fn onward_history_starts_at_home_even_if_the_last_checkout_goes_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let at = temp.path();
    let folder = repo(at);
    let original = capture(&folder, &at.join("cache"), &Disk::default())?;
    write(&at.join("original.json"), &original)?;
    git(
        &folder,
        &["commit", "--allow-empty", "-qm", "On the middle computer"],
    );
    let middle = git(&folder, &["rev-parse", "HEAD"]);
    let arrival = capture(&folder, &at.join("cache"), &Disk::default())?;
    write(&at.join("base.json"), &arrival)?;
    git(&folder, &["checkout", "-qb", "older", "HEAD^"]);
    write(&returned(at, "mov_back"), &original)?;
    let tips = inventory(&folder, &comparison(at, arrival.git.as_ref().unwrap())?)?;
    assert_eq!(tips, Tips::from([(middle, Kind::Branch)]));
    assert!(pending(&folder, true)?);
    Ok(())
}

#[test]
fn only_the_side_commit_travels_and_replays_until_confirmed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let origin = Origin {
        trip: format!("mov_{}", "x".repeat(16)),
        ..Origin::example()
    };
    let back = format!("mov_{}", "y".repeat(16));
    let at = root(home, &origin.trip)?;
    files::create_private_dirs(&at)?;
    let work = at.join("work");
    let folder = long_history(home);
    let cache = home.join("cache");
    let archive = home.join("first");
    let base = capture(&folder, &cache, &Disk::default())?;
    base.pack(&folder, &cache, None, &archive)?;
    receive(&archive, &work, None)?;
    write(&at.join("base.json"), &base)?;
    write(&returned(&at, &back), &base)?;
    write(&at.join("visitor"), &Point::Returned(back.clone()))?;
    let row = Record {
        version: 1,
        origin: Some(origin.clone()),
        source: false,
        ready: true,
        home: false,
        from: String::new(),
        peer: origin.computer.clone(),
        folder: work.clone(),
        identity: identity(&work)?,
        sessions: vec![],
        stays: None,
        created: now(),
    };
    write(&at.with_extension("json"), &row)?;
    let mut unchanged = json!({});
    notice::describe(&mut unchanged, &work, true)?;
    assert_eq!(unchanged, json!({}));
    git(&work, &["checkout", "-qb", "other"]);
    fs::write(work.join("page"), "side")?;
    git(&work, &["commit", "-qam", "Away"]);
    let id = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["checkout", "-q", "main"]);
    let tips = inventory(&work, base.git.as_ref().unwrap())?;
    assert_eq!(tips, Tips::from([(id.clone(), Kind::Branch)]));
    let retained = || -> io::Result<()> {
        assert!(retire_copy(home, &origin.trip, &row)?.is_none());
        assert_eq!(git(&work, &["rev-parse", "other"]), id);
        Ok(())
    };
    retained()?;
    let built = offer(home, &at, &back, &tips, &origin.computer)?.unwrap();
    let mut request = Request {
        trip: origin.trip.clone(),
        visit: origin.trip.clone(),
        proof: origin.proof,
        back: back.clone(),
        tips: tips.clone(),
        pack: Some(built.clone()),
    };
    let proof = digest(&request.visit, &back, &tips)?;
    let size = |value: Value| serde_json::to_vec(&value).unwrap().len();
    let mut ask = json!({});
    notice::describe(&mut ask, &work, true)?;
    assert_eq!(ask, json!({"visit":request.visit}));
    let marker = size(ask.clone()) - 1;
    let next = root(home, "mov_next")?;
    files::create_private_dirs(&next)?;
    notice::record_offer(
        &next,
        &Record {
            from: "Lab".into(),
            ..record(&at)?
        },
        &ask,
    )?;
    let earlier = size(
        json!({"earlierVisits":files::read_json::<Value>(&next.join("commits-left"))?.unwrap()["earlier"]}),
    ) - 1;
    let late = size(json!({"tripAccepted":back})) + size(json!(true));
    assert!(earlier < 70 && late < 56);
    eprintln!("Onward marker {earlier}, delayed acceptance including reply {late}");
    let ask = size(json!({"tripCommits":request}));
    let reply = size(json!({"confirmed":proof}));
    eprintln!(
        "2500 files, 1001 commits: visit {marker}, offer {ask}, proof {reply}, Git pack {}",
        built.size
    );
    assert!(marker < 40 && ask < 512 && reply < 96 && built.size < 1024);
    let path = pack::pack_path(home, &built.id);
    // Project link JSON in both directions, including one chunk request
    // and the base64 response. The relay's own frames are separate.
    let message = "e".repeat(24);
    let chunk = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"chunk":{"pack":built.id,"offset":0,"len":built.size}}}),
    );
    let bytes = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"bytes": "x".repeat(built.size.div_ceil(3) as usize * 4)}}),
    );
    let sent = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"ask":{"tripCommits":request}}}),
    );
    request.pack = None;
    let selected = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"ask":{"tripCommits":request}}}),
    );
    let response = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"answer":{"confirmed":proof}}}),
    );
    let total = marker + sent + response + chunk + bytes;
    assert_eq!(selected + marker + response, 476);
    request.tips.clear();
    let staged = size(
        json!({"at":1_800_000_000_000u64,"projectLink":{"id":message,"ask":{"tripCommits":request}}}),
    ) + response;
    assert_eq!(staged, 394);
    assert_eq!(size(json!(crate::work::placements::TRIP_COMMITS)) + 1, 23);
    eprintln!("With project link envelopes and base64: {total} bytes");
    assert!(total < 1400);
    // Stop after packing, during delivery, after private import, after
    // publication, after a lost reply, then with an earlier receipt.
    retained()?;
    assert!(publish(&folder, &cache, &tips, Some(&at.join("visitor"))).is_err());
    retained()?;
    Git::scratch(&folder, &cache)?.import(&path)?;
    retained()?;
    publish(&folder, &cache, &tips, None)?;
    retained()?;
    publish(&folder, &cache, &tips, None)?;
    let name = Kind::Branch.reference(&id);
    assert_eq!(git(&folder, &["show", &format!("{name}:page")]), "side");
    assert_eq!(git(&folder, &["reflog", "show", "--format=%H", &name]), id);
    let file = at.join("commits.json");
    write(
        &file,
        &Receipt {
            version: 1,
            back: "mov_previous".into(),
            digest: proof.clone(),
        },
    )?;
    retained()?;
    write(
        &file,
        &Receipt {
            version: 1,
            back,
            digest: proof,
        },
    )?;
    let retired = retire_copy(home, &origin.trip, &row)?.unwrap();
    assert!(!outstanding(&at, &retired, base.git.as_ref().unwrap())?);
    git(
        &retired,
        &["commit", "--allow-empty", "-qm", "After the return"],
    );
    assert!(outstanding(&at, &retired, base.git.as_ref().unwrap())?);
    Ok(())
}

#[test]
fn side_histories_with_lfs_submodules_or_stashed_settings_stay_on_the_visit() -> io::Result<()> {
    for kind in ["filter", "link", "settings"] {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let at = root(home, "mov_visit")?;
        files::create_private_dirs(&at)?;
        let work = at.join("work");
        fs::rename(repo(home), &work)?;
        let base = capture(&work, &at.join("base"), &Disk::default())?;
        write(&at.join("base.json"), &base)?;
        write(&returned(&at, "mov_back"), &base)?;
        git(&work, &["checkout", "-qb", "side"]);
        match kind {
            "filter" => {
                fs::write(work.join(".gitattributes"), "page filter=lfs\n")?;
                git(&work, &["add", ".gitattributes"]);
            }
            "link" => {
                let head = git(&work, &["rev-parse", "HEAD"]);
                git(
                    &work,
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("160000,{head},child"),
                    ],
                );
            }
            _ => {
                fs::write(work.join(".env"), "local setting")?;
                git(&work, &["stash", "push", "-u"]);
            }
        }
        if kind != "settings" {
            git(&work, &["commit", "-qm", "Only here"]);
        }
        git(&work, &["checkout", "-q", "main"]);
        let tips = inventory(&work, base.git.as_ref().unwrap())?;
        assert!(!tips.is_empty());
        assert!(
            offer(home, &at, "mov_back", &tips, "peer").is_err(),
            "{kind}"
        );
        assert!(outstanding(&at, &work, base.git.as_ref().unwrap())?);
    }
    Ok(())
}
