//! Recovery codes in the app (spike 17), over Tauri's IPC as the window
//! calls them, with real communities on this computer: from the first code
//! to a computer that starts with an empty folder, and what is told
//! meanwhile. The shapes are compared with `src/lib/types.ts`.
//!
//! Everything that was said on the way (errors, events, debug output) and
//! every file is searched for the codes at the end.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pooch_client::{ConnectionStatus, EndedHow, Event, Typed};
use pooch_desktop::backend::{Backend, Sink, UiEvent};
use pooch_desktop::recovering::Begun;
use serde_json::{Value, json};
use tauri::async_runtime::block_on;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindow};

const WAIT: Duration = Duration::from_secs(30);

type Heard = Arc<Mutex<Vec<UiEvent>>>;

fn recorder() -> (Sink, Heard) {
    let heard = Heard::default();
    let to = heard.clone();
    (Arc::new(move |e| to.lock().unwrap().push(e)), heard)
}

/// One computer with the app on it.
struct Computer {
    app: tauri::App<MockRuntime>,
    w: WebviewWindow<MockRuntime>,
    heard: Heard,
    /// Every error the window got.
    errors: Mutex<Vec<String>>,
}

impl Computer {
    fn new(dir: &Path) -> Computer {
        let (sink, heard) = recorder();
        let app = mock_builder()
            .manage(Backend::new(Some(dir), true, sink).unwrap())
            .invoke_handler(pooch_desktop::pooch_handler!())
            .build(tauri::generate_context!())
            .unwrap();
        let w = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Computer {
            app,
            w,
            heard,
            errors: Mutex::default(),
        }
    }

    fn backend(&self) -> tauri::State<'_, Backend> {
        self.app.state::<Backend>()
    }

    fn call(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        let r = get_ipc_response(
            &self.w,
            InvokeRequest {
                cmd: cmd.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: pooch_desktop::DEV_URL.parse().unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        r.map(|b| b.deserialize::<Value>().unwrap())
            .inspect_err(|e| {
                self.errors.lock().unwrap().push(e.to_string());
            })
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.call(cmd, args)
            .unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }

    fn refused(&self, cmd: &str, args: Value, code: &str) {
        let e = self.call(cmd, args).expect_err(cmd);
        assert_eq!(e["code"], code, "{cmd}: {e}");
        assert!(!e["message"].as_str().unwrap().is_empty(), "{e}");
        assert!(!e["action"].as_str().unwrap().contains('`'), "{e}");
    }

    /// Everything this window was told, as text.
    fn said(&self) -> String {
        let heard = self.heard.lock().unwrap();
        let events: Vec<String> = heard
            .iter()
            .map(|e| format!("{e:?} {}", serde_json::to_string(e).unwrap()))
            .collect();
        format!(
            "{events:?} {:?} {:?}",
            self.errors.lock().unwrap(),
            *self.backend()
        )
    }
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + WAIT;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < limit, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The fields of an interface in the window's `types.ts`, in order.
fn fields(interface: &str) -> Vec<String> {
    let ts = include_str!("../../src/lib/types.ts").replace("\r\n", "\n");
    let start = format!("export interface {interface} {{\n");
    let body = ts.split_once(&start).unwrap().1;
    let body = body.split_once("\n}").unwrap().0;
    let mut out: Vec<String> = body
        .lines()
        .filter_map(|l| {
            let name = l.strip_prefix("  ")?.split_once(':')?.0;
            let name = name.trim_end_matches('?');
            let plain = name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            (plain && !name.is_empty()).then(|| name.to_string())
        })
        .collect();
    out.sort();
    out
}

#[track_caller]
fn has_shape(v: &Value, interface: &str) {
    let mut got: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    got.sort();
    assert_eq!(got, fields(interface), "{interface}: {v}");
}

fn text(v: &Value) -> String {
    v.as_str().unwrap().to_string()
}

/// The two parts that are asked back.
fn answers(sheet: &Value) -> Value {
    let code = text(&sheet["code"]);
    let part = |i: usize| {
        let n = sheet["ask"][i].as_u64().unwrap();
        // As somebody might type it.
        let typed = code.split('-').nth(n as usize).unwrap().to_lowercase();
        json!([n, format!(" {typed}")])
    };
    json!([part(0), part(1)])
}

/// The files under `dir` with `needle` in them.
fn files_holding(dir: &Path, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let bytes = std::fs::read(&path).unwrap_or_default();
            if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                out.push(path.display().to_string());
            }
        }
    }
    out
}

#[test]
fn a_code_from_the_first_to_the_last_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let mut codes: Vec<String> = Vec::new();

    // The owner: no invite before the code is saved, and one right after.
    let ana = Computer::new(&at("ana"));
    let made = ana.ok(
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    let id = text(&made["community"]["info"]["id"]);
    let c = json!({"community": id});
    let info = ana.ok("code_info", c.clone());
    has_shape(&info, "CodeInfo");
    assert_eq!(
        (&info["status"], &info["must"], &info["replacing"]),
        (&json!("waiting"), &json!(true), &Value::Null)
    );
    let invite = json!({"community": id, "days": 1, "uses": null});
    ana.refused("create_invite", invite.clone(), "invite.save_code_first");
    ana.refused("skip_code", c.clone(), "input.cannot");
    let sheet = ana.ok("code_sheet", c.clone());
    has_shape(&sheet, "CodeSheet");
    codes.push(text(&sheet["code"]));
    ana.refused(
        "confirm_code",
        json!({"community": id, "answers": [[0, "0000"], [1, "0000"]]}),
        "recovery.wrong_parts",
    );

    // As a file that is for this person only.
    let downloads = at("Downloads");
    std::fs::create_dir(&downloads).unwrap();
    let saved = block_on(ana.backend().save_code_sheet(&id, &downloads)).unwrap();
    assert_eq!(saved.name, "Pooch recovery code for Pack.txt");
    let file = downloads.join(&saved.name);
    let words = std::fs::read_to_string(&file).unwrap();
    assert!(words.contains(&codes[0]) && words.contains(sheet["address"].as_str().unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let right = json!({"community": id, "answers": answers(&sheet)});
    let info = ana.ok("confirm_code", right);
    assert_eq!(
        (&info["status"], &info["heard"]),
        (&json!("saved"), &json!(true)),
        "{info}"
    );
    let link = ana.ok("create_invite", invite)["link"].clone();
    ana.refused("code_sheet", c.clone(), "input.cannot");
    let told = ana.heard.lock().unwrap().iter().any(|e| {
        matches!(e, UiEvent::Community { event, .. }
            if matches!(&**event, Event::Code { code } if code.heard && code.must))
    });
    assert!(told, "no event about the saved code");

    // A member, who becomes an admin and renames a channel.
    let old = Computer::new(&at("old"));
    let joined = old.ok("join_community", json!({"link": link, "yourName": "Mo"}));
    let mo = text(&joined["me"]["person"]["id"]);
    // (Until this device has caught up, the code is on its way, and the
    // window waits for the event.)
    let status = old.ok("code_info", c.clone())["status"].clone();
    assert!(status == "waiting" || status == "on_its_way", "{status}");
    let sheet = until("Mo's code", || {
        let now = old.ok("code_info", c.clone());
        (now["status"] == "waiting").then(|| old.ok("code_sheet", c.clone()))
    });
    codes.push(text(&sheet["code"]));
    let address = text(&sheet["address"]);
    assert_eq!(old.ok("community_address", c.clone()), json!(address));
    old.ok(
        "confirm_code",
        json!({"community": id, "answers": answers(&sheet)}),
    );
    let admin = json!({"community": id, "member": mo, "role": "admin"});
    until("Mo to be known", || {
        ana.call("set_role", admin.clone()).ok()
    });
    let plans = json!({"community": id, "name": "plans", "restricted": false});
    let plans = until("Mo to be an admin", || {
        old.call("create_channel", plans.clone()).ok()
    });
    old.ok(
        "rename_channel",
        json!({"community": id, "channel": plans["id"], "name": "free-stuff"}),
    );
    let named = |who: &Computer, name: &str| {
        let all = who.ok("channels", c.clone());
        let found = all.as_array().unwrap().iter().any(|c| c["name"] == name);
        found.then_some(())
    };
    until("the new name", || named(&ana, "free-stuff"));

    // Another computer, with nothing on it.
    let new = Computer::new(&at("new"));
    let code = codes[1].clone();
    new.ok("check_code", json!({"code": code.to_lowercase()}));
    let mut typo = code.clone();
    typo.replace_range(..1, if code.starts_with('7') { "8" } else { "7" });
    new.refused("check_code", json!({"code": typo}), "recovery.typo");
    let begin = |code: &str| json!({"address": address, "code": code});
    new.refused("recover_begin", begin(&typo), "recovery.typo");
    let nowhere = json!({"address": "pooch-at:abc", "code": code});
    new.refused("recover_begin", nowhere, "recovery.bad_address");
    let stranger = pooch_client::recovery::RecoveryCode::generate().unwrap();
    let stranger = stranger.text().as_str().to_string();
    new.refused("recover_begin", begin(&stranger), "recovery.unknown");
    new.refused("recover_finish", json!({}), "app.nothing_to_recover");
    let found = new.ok("recover_begin", begin(&code));
    assert_eq!(found["state"], "ready");
    let o = &found["outlook"];
    has_shape(o, "Outlook");
    assert_eq!(
        (&o["community"], &o["name"], &o["role"]),
        (&json!("Pack"), &json!("Mo"), &json!("admin"))
    );
    assert_eq!(o["devices"].as_array().unwrap().len(), 1);
    has_shape(&o["changes"][0], "OwnChange");
    // Cancelled: nothing has changed, and there is nothing to go on with.
    new.ok("recover_cancel", json!({}));
    new.refused("recover_finish", json!({}), "app.nothing_to_recover");
    assert_eq!(new.ok("list_communities", json!({})), json!([]));
    assert_eq!(old.ok("connection", c.clone())["state"], "online");

    let all = ana.ok("channels", c.clone());
    let all = all.as_array().unwrap().iter();
    let gid = text(&all.clone().find(|c| c["name"] == "general").unwrap()["id"]);
    let first_page = json!({"community": id, "channel": gid, "before": null, "limit": 50});
    new.ok("recover_begin", begin(&code));
    let back = new.ok("recover_finish", json!({}));
    let mut seen = new.call("messages", first_page.clone()).ok();
    let mut told = 0;
    assert_eq!(
        (&back["me"]["person"]["id"], &back["me"]["role"]),
        (&json!(mo), &json!("admin"))
    );
    until("the old device to hear of it", || {
        let now = old.ok("connection", c.clone());
        (now["state"] == "ended" && now["how"] == "recovered").then_some(())
    });
    let general = until("#general on the new computer", || {
        let all = new.ok("channels", c.clone());
        let mut all = all.as_array().unwrap().iter();
        all.find(|c| c["name"] == "general" && c["keys_ready"] == true)
            .cloned()
    });
    // The window was told so too: by the snapshot, or by an event since.
    // (Found in the real app: it went on waiting for keys it had.)
    until("the window to hear that the keys are here", || {
        let heard = new.heard.lock().unwrap();
        let told = heard.iter().rev().find_map(|e| match e {
            UiEvent::Community { event, .. } => match &**event {
                Event::ChannelChanged { channel } if json!(channel.id) == general["id"] => {
                    Some(channel.keys_ready)
                }
                _ => None,
            },
            _ => None,
        });
        let first = back["channels"].as_array().unwrap().iter();
        let mut first = first.filter(|c| c["id"] == general["id"]);
        let ready = told.unwrap_or_else(|| first.any(|c| c["keys_ready"] == true));
        ready.then_some(())
    });
    // The window loads #general at once and looks again when it is told to.
    // (Found in the real app: it went on saying that the earlier messages
    // can't be shown, although they could.)
    until("the window to show the earlier messages", || {
        let heard = new.heard.lock().unwrap();
        let news = heard.iter().filter(|e| match e {
            UiEvent::Community { event, .. } => {
                matches!(&**event, Event::Unlocked { channel } if *channel == gid)
            }
            _ => false,
        });
        let news = news.count();
        drop(heard);
        if news > told {
            told = news;
            seen = new.call("messages", first_page.clone()).ok();
        }
        let seen = seen.as_ref()?;
        let shown = !seen["messages"].as_array().unwrap().is_empty();
        (seen["hidden"] == 0 && shown).then_some(())
    });
    let post = json!({"community": id, "channel": general["id"], "message": {"text": "back"}});
    new.ok("post", post);
    let page = json!({"community": id, "channel": general["id"], "before": null, "limit": 50});
    until("the owner to read it", || {
        let page = ana.ok("messages", page.clone());
        let mut all = page["messages"].as_array().unwrap().iter();
        all.any(|m| m["text"] == "back" && m["author"]["id"] == json!(mo))
            .then_some(())
    });

    // What the devices changed, and one of it undone.
    let changes = new.ok("my_changes", c.clone());
    has_shape(&changes[0], "MyChange");
    let renamed = changes.as_array().unwrap().iter();
    let renamed = renamed.clone().find(|m| {
        m["undo"]["state"] == "can" && m["change"]["what"].as_str().unwrap().contains("free-stuff")
    });
    let renamed = &renamed.unwrap()["change"]["id"];
    new.ok("undo_change", json!({"community": id, "change": renamed}));
    until("the old name", || named(&ana, "plans"));
    new.refused(
        "undo_change",
        json!({"community": id, "change": "nonsense"}),
        "not_found",
    );

    // The code is used up. The next one can be replaced in its turn.
    let third = Computer::new(&at("third"));
    third.refused("recover_begin", begin(&code), "recovery.used");
    let sheet = until("the next code", || new.call("code_sheet", c.clone()).ok());
    codes.push(text(&sheet["code"]));
    new.ok(
        "confirm_code",
        json!({"community": id, "answers": answers(&sheet)}),
    );
    let replace = |old: &str| json!({"community": id, "old": old});
    new.refused("replace_code", replace(&typo), "recovery.typo");
    new.refused("replace_code", replace(&code), "recovery.not_current");
    let info = new.ok("replace_code", replace(&codes[2]));
    has_shape(&info, "CodeInfo");
    let sheet = until("the new code to be taken", || {
        let now = new.ok("code_info", c.clone());
        let done = now["replacing"].is_null() && now["status"] == "waiting";
        done.then(|| new.ok("code_sheet", c.clone()))
    });
    codes.push(text(&sheet["code"]));
    third.refused("recover_begin", begin(&codes[2]), "recovery.used");
    // The last word about it is the last one, by its number.
    let last = new
        .heard
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|e| match e {
            UiEvent::Community { event, .. } => match &**event {
                Event::Code { code } => Some(serde_json::to_value(code).unwrap()),
                _ => None,
            },
            _ => None,
        });
    assert_eq!(last.unwrap(), new.ok("code_info", c.clone()));

    // On the old computer the community is open and signed out. It is
    // closed while its folder is used, and open again when that is stopped.
    let read = |who: &Computer| {
        let page = who.call("messages", page.clone()).ok()?;
        Some(page["messages"].as_array().unwrap().len())
    };
    let before = read(&old).unwrap();
    let found = old.ok("recover_begin", begin(&codes[3]));
    assert_eq!(found["state"], "ready");
    // The device that goes got in with a code: it isn't the first one.
    assert!(found["outlook"]["devices"][0]["added"].is_u64(), "{found}");
    old.refused("open_community", c.clone(), "app.getting_back_in");
    old.heard.lock().unwrap().clear();
    old.ok("recover_cancel", json!({}));
    assert_eq!(read(&old), Some(before));
    assert!(matches!(
        &old.heard.lock().unwrap()[..],
        [.., UiEvent::Resync { .. }] | [UiEvent::Resync { .. }, ..]
    ));
    // Refused: open again too, without being told to.
    old.refused("recover_begin", begin(&stranger), "recovery.unknown");
    assert_eq!(read(&old), Some(before));
    old.ok("recover_begin", begin(&codes[3]));
    old.ok("recover_finish", json!({}));
    until("the old computer to be in again", || {
        (old.ok("connection", c.clone())["state"] == "online").then_some(())
    });
    until("the other one to be out", || {
        (new.ok("connection", c.clone())["how"] == "recovered").then_some(())
    });
    codes.push(text(&old.ok("code_sheet", c.clone())["code"]));

    // No code, and no half of one, was said or written down anywhere but
    // in the file it was saved to.
    std::fs::remove_file(&file).unwrap();
    for code in &codes {
        for half in [&code[..19], &code[20..], &code.replace('-', "")] {
            for who in [&ana, &old, &new, &third] {
                assert!(!who.said().contains(half), "a code was said");
            }
            assert_eq!(files_holding(dir.path(), half), Vec::<String>::new());
        }
    }
    for who in [&ana, &old, &new, &third] {
        block_on(who.backend().shutdown());
    }
}

struct Pack {
    dir: tempfile::TempDir,
    ana: Backend,
    ana_heard: Heard,
    mo: Backend,
    mo_heard: Heard,
    id: String,
    code: String,
    address: String,
}

fn sheet_of(b: &Begun) -> &str {
    match b {
        Begun::Ready { .. } => "ready",
        Begun::Done { .. } => "done",
    }
}

async fn save(b: &Backend, id: &str) -> (String, String) {
    let start = Instant::now();
    while b.code_info(id).await.unwrap().status != pooch_client::CodeStanding::Waiting {
        assert!(start.elapsed() < WAIT, "the code never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sheet = serde_json::to_value(b.code_sheet(id).await.unwrap()).unwrap();
    let typed: Vec<(usize, Typed)> = serde_json::from_value(answers(&sheet)).unwrap();
    b.confirm_code(id, typed).await.unwrap();
    (text(&sheet["code"]), text(&sheet["address"]))
}

/// Ana's community, which she hosts, and Mo in it with a saved code.
async fn pack() -> Pack {
    let dir = tempfile::tempdir().unwrap();
    let ((a, ana_heard), (m, mo_heard)) = (recorder(), recorder());
    let ana = Backend::new(Some(&dir.path().join("ana")), true, a).unwrap();
    let made = ana.create_community("Pack", true, None).await.unwrap();
    let id = made.community.info.id;
    save(&ana, &id).await;
    let link = ana.create_invite(&id, 1, None).await.unwrap().link;
    let mo = Backend::new(Some(&dir.path().join("mo")), true, m).unwrap();
    mo.join(&link, Some("Mo")).await.unwrap();
    let (code, address) = save(&mo, &id).await;
    Pack {
        dir,
        ana,
        ana_heard,
        mo,
        mo_heard,
        id,
        code,
        address,
    }
}

/// Nobody answers: it can be stopped at once, another try takes its place,
/// and the community that was open is open again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asking_a_community_that_is_away_can_be_stopped_at_any_time() {
    let p = pack().await;
    p.ana.shutdown().await;
    let code = Typed::from(p.code.clone());
    let begin = || p.mo.recover_begin(&p.address, &code);
    let soon = Duration::from_secs(3);

    let stop = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let start = Instant::now();
        p.mo.recover_cancel().await;
        start.elapsed()
    };
    let (asked, took) = tokio::join!(begin(), stop);
    assert_eq!(asked.unwrap_err().code, "app.stopped");
    assert!(took < soon, "{took:?}");
    p.mo.channels(&p.id).await.unwrap();
    let again = |e: &UiEvent| matches!(e, UiEvent::Resync { community } if *community == p.id);
    assert!(p.mo_heard.lock().unwrap().iter().any(again));

    // A second try ends the first one.
    let second = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let stop = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            p.mo.recover_cancel().await;
        };
        tokio::join!(begin(), stop).0
    };
    let (first, second) = tokio::join!(begin(), second);
    assert_eq!(first.unwrap_err().code, "app.stopped");
    assert_eq!(second.unwrap_err().code, "app.stopped");
    p.mo.channels(&p.id).await.unwrap();

    // Quitting doesn't wait for it either.
    let quit = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let start = Instant::now();
        p.mo.shutdown().await;
        start.elapsed()
    };
    let (asked, took) = tokio::join!(begin(), quit);
    assert_eq!(asked.unwrap_err().code, "app.stopped");
    assert!(took < Duration::from_secs(8), "{took:?}");
}

/// What was found and not used is dropped when the app quits: the folder is
/// free, and the code still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quitting_drops_what_wasnt_decided() {
    let p = pack().await;
    let new = p.dir.path().join("new");
    let code = Typed::from(p.code.clone());
    for _ in 0..2 {
        let b = Backend::new(Some(&new), true, Arc::new(|_| {})).unwrap();
        let found = b.recover_begin(&p.address, &code).await.unwrap();
        assert_eq!(sheet_of(&found), "ready");
        b.shutdown().await;
        assert_eq!(
            b.recover_finish().await.unwrap_err().code,
            "app.nothing_to_recover"
        );
        assert_eq!(b.communities().unwrap(), []);
    }
    assert_ne!(
        p.mo.connection(&p.id).await.unwrap(),
        ConnectionStatus::Offline { no_network: true }
    );
    let b = Backend::new(Some(&new), true, Arc::new(|_| {})).unwrap();
    b.recover_begin(&p.address, &code).await.unwrap();
    b.recover_finish().await.unwrap();
    let start = Instant::now();
    while !matches!(
        p.mo.connection(&p.id).await.unwrap(),
        ConnectionStatus::Ended {
            how: EndedHow::Recovered,
            ..
        }
    ) {
        assert!(start.elapsed() < WAIT, "the old device wasn't told");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for b in [&b, &p.mo, &p.ana] {
        b.shutdown().await;
    }
}

/// The owner saves the code while the community isn't running: that is
/// said, and so is the moment in which it hears of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_whose_community_is_off_is_told_when_it_has_heard() {
    let dir = tempfile::tempdir().unwrap();
    let (sink, heard) = recorder();
    let b = Backend::new(Some(dir.path()), true, sink).unwrap();
    let made = b.create_community("Pack", true, None).await.unwrap();
    let id = made.community.info.id;
    b.stop_hosting(&id).await.unwrap();
    let start = Instant::now();
    while b.connection(&id).await.unwrap() == ConnectionStatus::Online {
        assert!(start.elapsed() < WAIT);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sheet = serde_json::to_value(b.code_sheet(&id).await.unwrap()).unwrap();
    let typed: Vec<(usize, Typed)> = serde_json::from_value(answers(&sheet)).unwrap();
    let start = Instant::now();
    let info = b.confirm_code(&id, typed).await.unwrap();
    assert!(!info.heard, "{info:?}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "waited for nobody"
    );

    heard.lock().unwrap().clear();
    b.start_hosting(&id).await.unwrap();
    let start = Instant::now();
    let is = |e: &UiEvent| {
        matches!(e, UiEvent::Community { event, .. }
            if matches!(&**event, Event::Code { code } if code.heard && code.turn > info.turn))
    };
    while !heard.lock().unwrap().iter().any(is) {
        assert!(start.elapsed() < WAIT, "nobody said that it was heard");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    b.create_invite(&id, 1, None).await.unwrap();
    b.shutdown().await;
}

/// While the community isn't there, a new code that was asked for waits, and
/// the old one is the one that counts. Once it is back, that is said.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replacement_waits_for_the_community_and_is_told_about() {
    let p = pack().await;
    assert!(!p.ana_heard.lock().unwrap().is_empty());
    let old = Typed::from(p.code.clone());
    // (Asked for in the last moment before it goes.)
    let c = p.mo.community(&p.id).await.unwrap();
    let (asked, _) = tokio::join!(p.mo.replace_code(&p.id, &old), p.ana.stop_hosting(&p.id));
    drop(c);
    let start = Instant::now();
    match asked {
        Ok(asked) => {
            if asked.replacing.is_some() {
                let e = p.mo.replace_code(&p.id, &old).await;
                assert!(e.is_err(), "asked twice");
            }
            p.ana.start_hosting(&p.id).await.unwrap();
        }
        // It was gone first. Nothing was asked for then, so it works once
        // the community is back.
        Err(e) => {
            assert_eq!(e.code, "recovery.offline");
            p.ana.start_hosting(&p.id).await.unwrap();
            while let Err(e) = p.mo.replace_code(&p.id, &old).await {
                assert_eq!(e.code, "recovery.offline");
                assert!(start.elapsed() < Duration::from_secs(60), "{e:?}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    let start = Instant::now();
    loop {
        let now = p.mo.code_info(&p.id).await.unwrap();
        if now.replacing.is_none() && now.status == pooch_client::CodeStanding::Waiting {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{now:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let third = Backend::new(Some(&p.dir.path().join("third")), true, Arc::new(|_| {})).unwrap();
    let e = third.recover_begin(&p.address, &old).await.unwrap_err();
    assert_eq!(e.code, "recovery.used");
    p.mo.shutdown().await;
    p.ana.shutdown().await;
}
